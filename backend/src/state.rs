//! Shared application state.
//!
//! Cloned cheaply (`Arc` everywhere) and threaded through every handler via
//! `axum::extract::State`.

use std::sync::Arc;

use redis::aio::ConnectionManager;
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;

use crate::adapters::llm::{LlmProvider, OpenAiCompatProvider};
use crate::adapters::tickflow::TickflowClient;
use crate::config::AppConfig;
use crate::jobs::market_sampler::{AtomicMarketHealth, QuoteCache};
use crate::services::instruments::InstrumentsService;
use crate::services::kline::CacheMetrics;
use crate::services::stocks::{load_profiles, StockProfile};

/// Single bootstrap SQL — embedded at compile time so the runtime image
/// does not need to carry a migrations directory. See `backend/init_db.sql`
/// for the full schema (was previously split into 8 sqlx migrations).
const INIT_SQL: &str = include_str!("../init_db.sql");

/// Idempotent ALTERs applied AFTER the schema bootstrap. These cover
/// columns that were appended to `init_db.sql` after the live DB was
/// first initialised. Postgres' `ADD COLUMN IF NOT EXISTS` (>= 9.6)
/// makes every entry a no-op when the column already exists — safe to
/// run on every boot.
///
/// Production envs should bypass this and run `make migrate` instead.
const SCHEMA_PATCHES: &str = r#"
ALTER TABLE settings ADD COLUMN IF NOT EXISTS default_watchlist_group varchar(64);
ALTER TABLE settings ADD COLUMN IF NOT EXISTS ai_user_agent varchar(512);
ALTER TABLE settings ADD COLUMN IF NOT EXISTS ai_context_window int;
ALTER TABLE news      ADD COLUMN IF NOT EXISTS url text;
ALTER TABLE notifications ADD COLUMN IF NOT EXISTS link text;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS weight_method varchar(16) NOT NULL DEFAULT 'equal';
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS rebalance varchar(16) NOT NULL DEFAULT 'daily';
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS benchmark varchar(16) NOT NULL DEFAULT 'SH000300';
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS started_at timestamptz;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS finished_at timestamptz;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS error text;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS progress int NOT NULL DEFAULT 0;

-- 方案 §8.9 的「修复 ③」+ §8.3.2 的列口径：
--   ① backtest_tasks.strategy_id 放开 NOT NULL —— 文件注册表的 builtin 策略
--      在 strategy 表里没有行，不放开就建不了任务。FK 保留（NULL 不触发）。
--   ② strategy_ref jsonb —— {kind: "file"| "db", id}，文件策略的 id 是 .py 的 META.id。
--   ③ daily_metrics 的 limit_up_price / limit_down_price —— AKQuant 的
--      enforce_price_limit 从 bar 的额外**数值**列读涨跌停价，而库里同名的
--      limit_up / limit_down 是**布尔**（「是否触及」）。语义不同、必须另起列。
ALTER TABLE backtest_tasks ALTER COLUMN strategy_id DROP NOT NULL;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS strategy_ref jsonb;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS error_code varchar(48);
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS cancel_requested boolean NOT NULL DEFAULT false;
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS engine_id varchar(32) NOT NULL DEFAULT 'akquant';
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS lock_hash varchar(64);
-- 方案 §8.10：参数优化 / 滚动样本外**共用** backtest_tasks 队列，靠 kind 区分；
-- optimize_spec 存「搜了什么」（网格 / 目标 / 折）—— 少了它就无法复现。
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS kind varchar(16) NOT NULL DEFAULT 'backtest';
ALTER TABLE backtest_tasks ADD COLUMN IF NOT EXISTS optimize_spec jsonb;
ALTER TABLE daily_metrics ADD COLUMN IF NOT EXISTS limit_up_price numeric(12,4);
ALTER TABLE daily_metrics ADD COLUMN IF NOT EXISTS limit_down_price numeric(12,4);
ALTER TABLE backtest_reports ADD COLUMN IF NOT EXISTS spec_json jsonb;
ALTER TABLE backtest_reports ADD COLUMN IF NOT EXISTS evidence_json jsonb;
-- 因子归因（方案 §3.8 / §11.3）：盈利单与亏损单的入场信号日因子均值对比。
--   NULL = 没算（历史结果没有这列）—— 前端据此显示「未接入」。
ALTER TABLE backtest_reports ADD COLUMN IF NOT EXISTS attribution jsonb;
-- 语义版本形如 `sp.cn.daily.v1+polars0.49.1-rust+polars1.x-python`（48 字符）
-- —— varchar(32) 装不下，会在落库时炸。
-- ★ `ADD COLUMN IF NOT EXISTS` 对**已存在**的列是空操作 —— 早先建过
--   varchar(32) 的库必须再改一次列宽，否则补丁「跑了」但列还是窄的。
ALTER TABLE backtest_reports ADD COLUMN IF NOT EXISTS semantics_version varchar(64);
ALTER TABLE backtest_reports ALTER COLUMN semantics_version TYPE varchar(64);
ALTER TABLE backtest_reports ADD COLUMN IF NOT EXISTS engine_id varchar(32) NOT NULL DEFAULT 'akquant';
ALTER TABLE strategy   ADD COLUMN IF NOT EXISTS tags varchar(32)[] NOT NULL DEFAULT '{}';

-- 数据源路由偏好(部署级)。dataset 是 Dataset 的 snake_case id, 共 10 档:
-- realtime | indices | kline | daily_bars | intraday | financials | stats |
-- rank | boards | instruments
CREATE TABLE IF NOT EXISTS data_source_route (
    capability varchar(32)  PRIMARY KEY,
    provider   varchar(32)  NOT NULL,
    updated_at timestamptz  NOT NULL DEFAULT now()
);

-- 老库把路由键存成了 Dataset id —— 改名成能力 id。存量行是旧数据集 id,
-- 解析时按「未知能力」忽略, 恒回退默认源, 不做数据迁移。
DO $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public'
          AND table_name = 'data_source_route'
          AND column_name = 'dataset'
    ) THEN
        ALTER TABLE data_source_route RENAME COLUMN dataset TO capability;
    END IF;
END $$;

-- 数据源凭据(部署级)。API Key 用 AES-256-GCM 加密落库, 永不存明文。
CREATE TABLE IF NOT EXISTS data_source_credential (
    name          varchar(32) PRIMARY KEY,
    api_key_cipher bytea,
    api_key_iv     bytea,
    updated_at    timestamptz  NOT NULL DEFAULT now()
);

-- 移除旧的占位配置(这三列从没有任何路由链路消费)。
ALTER TABLE settings DROP COLUMN IF EXISTS data_source_primary;
ALTER TABLE settings DROP COLUMN IF EXISTS data_source_fallback;
ALTER TABLE settings DROP COLUMN IF EXISTS data_source_rate_limit_rpm;

-- watchlist full refactor — idempotent ALTER columns + trigger
ALTER TABLE watchlist_group  ADD COLUMN IF NOT EXISTS color varchar(16);
ALTER TABLE stock_basic      ADD COLUMN IF NOT EXISTS asset_type varchar(16) NOT NULL DEFAULT 'stock';

-- watchlist v2 new tables (if missing), idempotent
CREATE TABLE IF NOT EXISTS user_preference (
    user_id    uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    key        varchar(64)  NOT NULL,
    value      jsonb        NOT NULL,
    updated_at timestamptz  NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, key)
);
CREATE INDEX IF NOT EXISTS idx_user_pref_user ON user_preference (user_id);

CREATE TABLE IF NOT EXISTS watchlist_import_log (
    id         uuid         PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id    uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider   varchar(32)  NOT NULL,
    source     varchar(16)  NOT NULL,
    candidates jsonb        NOT NULL,
    accepted   int          NOT NULL DEFAULT 0,
    created_at timestamptz  NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_import_log_user_created ON watchlist_import_log (user_id, created_at DESC);

-- 信号库(方案 §7.1)—— 用户作用域的信号定义。内置信号是**文件**
-- (data/signals/builtin/*.json), 不进表; 这里只建用户信号那张表。
CREATE TABLE IF NOT EXISTS signal_defs (
    user_id     uuid        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    signal_id   varchar(48) NOT NULL,
    label       varchar(64) NOT NULL,
    kind        varchar(16) NOT NULL DEFAULT 'both'
                    CHECK (kind IN ('entry','exit','both')),
    enabled     boolean     NOT NULL DEFAULT true,
    expression  text        NOT NULL,
    archived_at timestamptz,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, signal_id)
);
CREATE INDEX IF NOT EXISTS idx_signal_defs_user ON signal_defs (user_id, updated_at DESC);

-- strategy pool columns (idempotent — the pool grew tags, a slug and
-- a wider set of categories)
ALTER TABLE strategy DROP CONSTRAINT IF EXISTS strategy_type_check;
ALTER TABLE strategy ADD CONSTRAINT strategy_type_check
    CHECK (type IN ('visual', 'python', 'technical', 'pattern', 'custom'));
ALTER TABLE strategy ALTER COLUMN type SET DEFAULT 'custom';
ALTER TABLE strategy ALTER COLUMN params_schema SET DEFAULT '[]'::jsonb;
ALTER TABLE strategy ADD COLUMN IF NOT EXISTS slug varchar(64);
ALTER TABLE strategy DROP COLUMN IF EXISTS star_count;
CREATE UNIQUE INDEX IF NOT EXISTS idx_strategy_slug ON strategy (slug) WHERE slug IS NOT NULL;
ALTER TABLE strategy_star DROP CONSTRAINT IF EXISTS strategy_star_strategy_id_fkey;
ALTER TABLE strategy_star ALTER COLUMN strategy_id TYPE varchar(64) USING strategy_id::text;

ALTER TABLE instrument_profile ADD COLUMN IF NOT EXISTS pe_ttm numeric(10,4);
ALTER TABLE instrument_profile ADD COLUMN IF NOT EXISTS pb numeric(10,4);

-- strategy engine tables (idempotent — picked up by existing dev DBs)
CREATE TABLE IF NOT EXISTS daily_bars (
    code        varchar(8)      NOT NULL,
    trade_date  date            NOT NULL,
    open        numeric(12,4),
    high        numeric(12,4),
    low         numeric(12,4),
    close       numeric(12,4),
    volume      bigint,
    amount      numeric(20,4),
    PRIMARY KEY (code, trade_date)
);
CREATE INDEX IF NOT EXISTS idx_daily_bars_date ON daily_bars (trade_date, code);

CREATE TABLE IF NOT EXISTS instrument_profile (
    code          varchar(8)      PRIMARY KEY,
    name          varchar(64)     NOT NULL DEFAULT '',
    asset_type    varchar(16)     NOT NULL DEFAULT 'stock',
    board         varchar(16),
    total_shares  numeric(20,4),
    float_shares  numeric(20,4),
    listing_date  date,
    is_st         boolean         NOT NULL DEFAULT false,
    pe_ttm        numeric(10,4),
    pb            numeric(10,4),
    updated_at    timestamptz     NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_instrument_profile_asset ON instrument_profile (asset_type);

CREATE TABLE IF NOT EXISTS strategy_overrides (
    user_id      uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    strategy_id  varchar(64)  NOT NULL,
    payload      jsonb        NOT NULL,
    updated_at   timestamptz  NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, strategy_id)
);

CREATE TABLE IF NOT EXISTS strategy_cache (
    user_id      uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    strategy_id  varchar(64)  NOT NULL,
    trade_date   date         NOT NULL,
    as_of        timestamptz  NOT NULL DEFAULT now(),
    total        int          NOT NULL DEFAULT 0,
    rows         jsonb        NOT NULL DEFAULT '[]'::jsonb,
    elapsed_ms   int          NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, strategy_id, trade_date)
);
CREATE INDEX IF NOT EXISTS idx_strategy_cache_user_date ON strategy_cache (user_id, trade_date DESC);

-- AI research tables (market recap / stock analysis) — idempotent.
-- Mirrors the tail of init_db.sql so an existing dev DB picks them up
-- without a manual migration.
CREATE TABLE IF NOT EXISTS daily_metrics (
    code                varchar(8)      NOT NULL,
    trade_date          date            NOT NULL,
    open                numeric(12,4),
    high                numeric(12,4),
    low                 numeric(12,4),
    close               numeric(12,4),
    prev_close          numeric(12,4),
    volume              bigint,
    amount              numeric(20,4),
    -- 涨跌幅是百分数（2.36 = +2.36%），与 Quote.change_pct 同口径
    change_pct          numeric(8,6),
    turnover_pct        numeric(8,4),
    ma5                 numeric(12,4),
    ma20                numeric(12,4),
    ma60                numeric(12,4),
    vol_ratio_5d        numeric(8,4),
    high_60d            numeric(12,4),
    low_60d             numeric(12,4),
    limit_up            boolean         NOT NULL DEFAULT false,
    limit_down          boolean         NOT NULL DEFAULT false,
    broken_limit_up     boolean         NOT NULL DEFAULT false,
    consecutive_limit_ups int           NOT NULL DEFAULT 0,
    PRIMARY KEY (code, trade_date)
);
CREATE INDEX IF NOT EXISTS idx_daily_metrics_date ON daily_metrics (trade_date);

CREATE TABLE IF NOT EXISTS recap_reports (
    id            uuid             PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id       uuid             NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    as_of         date             NOT NULL,
    focus         text             NOT NULL DEFAULT '',
    content       text             NOT NULL,
    summary       text             NOT NULL DEFAULT '',
    emotion_score int,
    emotion_label varchar(16)      NOT NULL DEFAULT '',
    created_at    timestamptz      NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_recap_reports_user ON recap_reports (user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS stock_analysis_reports (
    id         uuid             PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id    uuid             NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    code       varchar(8)       NOT NULL,
    name       varchar(64)      NOT NULL DEFAULT '',
    focus      text             NOT NULL DEFAULT '',
    content    text             NOT NULL,
    summary    text             NOT NULL DEFAULT '',
    close      numeric(12,4),
    levels     jsonb,
    created_at timestamptz      NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_stock_analysis_reports_user ON stock_analysis_reports (user_id, created_at DESC);

-- touch_updated_at helper is built in block 002, but if the upgrade path
-- skips init_db.sql (production only runs `make migrate`), create it here
-- as a CREATE OR REPLACE fallback.
CREATE OR REPLACE FUNCTION touch_updated_at()
RETURNS trigger AS $$
BEGIN
    NEW.updated_at = now();
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS watchlist_touch ON watchlist;
CREATE TRIGGER watchlist_touch
    BEFORE UPDATE ON watchlist
    FOR EACH ROW EXECUTE FUNCTION touch_updated_at();

-- ---------- adj_factor — 除权事件 + 后复权累积因子 (M1 数据地基) --------
-- provider 契约给的是**单事件比值** ex_factor,累积链由消费方连乘后写回。
CREATE TABLE IF NOT EXISTS adj_factor (
    code        varchar(8)     NOT NULL,
    trade_date  date           NOT NULL,
    ex_factor   numeric(20,10) NOT NULL,
    cum_factor  numeric(20,10) NOT NULL,
    source      varchar(32)    NOT NULL DEFAULT 'tickflow',
    updated_at  timestamptz    NOT NULL DEFAULT now(),
    PRIMARY KEY (code, trade_date)
);
CREATE INDEX IF NOT EXISTS idx_adj_factor_date ON adj_factor (trade_date);

-- 回填审计:provider 会**静默丢弃**推不出的除权事件 —— 丢事件 != 缺行,
-- 累积链少乘一段,qfq 价错但库里看起来有数据。
CREATE TABLE IF NOT EXISTS adj_factor_sync_log (
    id              bigserial   PRIMARY KEY,
    code            varchar(8)  NOT NULL,
    events_total    int         NOT NULL,
    events_emitted  int         NOT NULL,
    events_dropped  int         NOT NULL,
    dropped_reasons jsonb       NOT NULL DEFAULT '[]'::jsonb,
    source          varchar(32) NOT NULL,
    created_at      timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_adj_factor_sync_log_code
    ON adj_factor_sync_log (code, created_at DESC);

-- ---------- dataset_revision — 数据代次 (缓存键 / 单飞键 / lock_hash) ------
CREATE TABLE IF NOT EXISTS dataset_revision (
    table_name  varchar(32) PRIMARY KEY,
    revision    bigint      NOT NULL DEFAULT 1,
    bumped_at   timestamptz NOT NULL DEFAULT now(),
    bumped_by   varchar(64) NOT NULL DEFAULT ''
);
INSERT INTO dataset_revision (table_name) VALUES ('daily_bars'), ('daily_metrics'), ('adj_factor')
    ON CONFLICT (table_name) DO NOTHING;

-- ---------- factor_defs — 用户因子 (M3 表达式内核) -------------------------
-- 与 init_db.sql 的 011 段同款(幂等)。内置目录因子不进表；用户因子一律
-- custom/composite，formula_text 是 Polars 表达式子集的文本。
CREATE TABLE IF NOT EXISTS factor_defs (
    user_id        uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    factor_id      varchar(48)  NOT NULL,
    version        int          NOT NULL DEFAULT 1,
    label          varchar(64)  NOT NULL,
    group_key      varchar(32)  NOT NULL,
    kind           varchar(16)  NOT NULL DEFAULT 'custom'
                       CHECK (kind IN ('composite','custom')),
    formula_text   text         NOT NULL,
    lang           varchar(8)   NOT NULL DEFAULT 'polars' CHECK (lang = 'polars'),
    direction      varchar(8)   NOT NULL DEFAULT 'unknown'
                       CHECK (direction IN ('high','low','unknown')),
    unit           varchar(16)  NOT NULL DEFAULT 'none',
    status         varchar(16)  NOT NULL DEFAULT 'draft'
                       CHECK (status IN ('draft','active','watch','retired')),
    asset_types    text[]       NOT NULL DEFAULT '{stock}',
    dependencies   text[]       NOT NULL DEFAULT '{}',
    warmup_bars    int          NOT NULL DEFAULT 1,
    pit            varchar(16)  NOT NULL DEFAULT 'none' CHECK (pit IN ('none','announce')),
    components     jsonb,
    tags           text[]       NOT NULL DEFAULT '{}',
    archived_at    timestamptz,
    created_at     timestamptz  NOT NULL DEFAULT now(),
    updated_at     timestamptz  NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, factor_id)
);
CREATE INDEX IF NOT EXISTS idx_factor_defs_status ON factor_defs (user_id, status);

-- 因子定义的历史版本 —— 公式变更留痕。
CREATE TABLE IF NOT EXISTS factor_def_revisions (
    id          bigserial   PRIMARY KEY,
    user_id     uuid        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    factor_id   varchar(48) NOT NULL,
    version     int         NOT NULL,
    definition  jsonb       NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_factor_def_revisions
    ON factor_def_revisions (user_id, factor_id, version DESC);

-- ---------- factor_reports — 因子检验结论 (M6) ------------------------------
-- 与 init_db.sql 同款(幂等)。只存**结论**(payload jsonb)，不存因子值。
-- limitations 承载口径分歧：nw_lag: 1、horizon、executable_short: false。
CREATE TABLE IF NOT EXISTS factor_reports (
    id             uuid        PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id        uuid        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    factor_id      varchar(48) NOT NULL,
    factor_version int         NOT NULL DEFAULT 1,
    asset_type     varchar(8)  NOT NULL DEFAULT 'stock',
    start_date     date        NOT NULL,
    end_date       date        NOT NULL,
    horizon        int         NOT NULL DEFAULT 1,
    rebalance      varchar(8)  NOT NULL DEFAULT 'daily',
    n_groups       smallint    NOT NULL DEFAULT 5,
    weighting      varchar(8)  NOT NULL DEFAULT 'equal',
    payload        jsonb       NOT NULL,
    fingerprint    varchar(64) NOT NULL,
    limitations    text[]      NOT NULL DEFAULT '{}',
    created_at     timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_factor_reports_user
    ON factor_reports (user_id, factor_id, created_at DESC);

-- ---------- factor_report_tasks — 因子检验的异步任务队列 (M6) -----------
-- 与 init_db.sql 同款(幂等)。状态机与 backtest_tasks 同构。
CREATE TABLE IF NOT EXISTS factor_report_tasks (
    id          uuid        PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id     uuid        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind        varchar(32) NOT NULL DEFAULT 'factor_report',
    status      varchar(16) NOT NULL DEFAULT 'queued'
                    CHECK (status IN ('queued','running','success','failed','cancelled')),
    progress    int         NOT NULL DEFAULT 0 CHECK (progress BETWEEN 0 AND 100),
    request     jsonb       NOT NULL DEFAULT '{}'::jsonb,
    result      jsonb,
    error_code  varchar(48),
    error       text,
    created_at  timestamptz NOT NULL DEFAULT now(),
    started_at  timestamptz,
    finished_at timestamptz
);
CREATE INDEX IF NOT EXISTS idx_factor_report_tasks_user
    ON factor_report_tasks (user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_factor_report_tasks_status
    ON factor_report_tasks (status) WHERE status IN ('queued', 'running');


-- ---------- strategy -- the .py carrier (M4) --------------------------------
-- 与 init_db.sql 同款(幂等)。载体是 .py 文件:code_path 是相对 STRATEGY_DIR
-- 的路径,code_sha256 是内容地址,execution_backend 决定入口函数。
ALTER TABLE strategy ADD COLUMN IF NOT EXISTS code_path varchar(255);
ALTER TABLE strategy ADD COLUMN IF NOT EXISTS code_sha256 varchar(64);
ALTER TABLE strategy ADD COLUMN IF NOT EXISTS execution_backend varchar(16)
    NOT NULL DEFAULT 'polars_expr';

CREATE TABLE IF NOT EXISTS strategy_code_revisions (
    id          bigserial   PRIMARY KEY,
    strategy_id uuid        NOT NULL REFERENCES strategy (id) ON DELETE CASCADE,
    version     int         NOT NULL,
    code_sha256 varchar(64) NOT NULL,
    code        text        NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS idx_strategy_code_revisions
    ON strategy_code_revisions (strategy_id, version DESC);

"#;

/// watchlist v2 data migration (do_once_block function).
///
/// Migrates the old `watchlist` table (with `group_name` denormalized) to
/// the new schema (`group_ids[]` multi-group coexistence):
///   1. Rename old table to `watchlist_v1_backup` (cold backup, manual
///      DROP after 30 days)
///   2. Recreate `watchlist` table (if missing)
///   3. INSERT data with transformations:
///        - group_name → group_ids (lookup watchlist_group.name → id)
///        - code → symbol (prepend SH/SZ/BJ)
///        - stock_basic.name → name (if present)
///        - asset_type inferred from instruments/stock_basic
///
/// Idempotent: only executes when ALL of the following hold:
///   - watchlist table exists
///   - watchlist has a `group_name` column (old-schema signature)
///   - watchlist_v1_backup table does not exist (avoid duplicate migrations)
const WATCHLIST_V2_MIGRATION: &str = r#"
DO $$
DECLARE
    has_old_schema boolean;
    has_backup     boolean;
    cnt            int;
BEGIN
    SELECT EXISTS (
        SELECT 1 FROM information_schema.columns
        WHERE table_schema = 'public'
          AND table_name = 'watchlist'
          AND column_name = 'group_name'
    ) INTO has_old_schema;

    SELECT EXISTS (
        SELECT 1 FROM information_schema.tables
        WHERE table_schema = 'public'
          AND table_name = 'watchlist_v1_backup'
    ) INTO has_backup;

    IF has_old_schema AND NOT has_backup THEN
        -- 1) Back up old table
        ALTER TABLE watchlist RENAME TO watchlist_v1_backup;

        -- 2) Recreate new table (if missing)
        CREATE TABLE IF NOT EXISTS watchlist (
            id          uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
            user_id     uuid            NOT NULL REFERENCES users (id) ON DELETE CASCADE,
            code        varchar(8)      NOT NULL,
            symbol      varchar(16)     NOT NULL,
            name        varchar(64)     NOT NULL,
            asset_type  varchar(16)     NOT NULL DEFAULT 'stock',
            group_ids   uuid[]          NOT NULL DEFAULT '{}',
            note        varchar(200),
            starred     boolean         NOT NULL DEFAULT false,
            added_at    timestamptz     NOT NULL DEFAULT now(),
            created_at  timestamptz     NOT NULL DEFAULT now(),
            updated_at  timestamptz     NOT NULL DEFAULT now(),
            UNIQUE (user_id, code)
        );
        CREATE INDEX IF NOT EXISTS idx_watchlist_user_group_ids ON watchlist (user_id, group_ids);
        CREATE INDEX IF NOT EXISTS idx_watchlist_user_added_at  ON watchlist (user_id, added_at DESC, id DESC);

        -- 3) Migrate data — copy from old table
        --    Note: old table had a FK to stock_basic.code; the new schema
        --    drops that reference to avoid coupling with cold data.
        INSERT INTO watchlist (user_id, code, symbol, name, asset_type, group_ids, note, starred, added_at, created_at)
        SELECT
            w.user_id,
            w.code,
            CASE
                WHEN w.code ~ '^(60|68|90)' THEN 'SH' || w.code
                WHEN w.code ~ '^(00|30|20)' THEN 'SZ' || w.code
                WHEN w.code ~ '^(43|83|87)' THEN 'BJ' || w.code
                ELSE w.code
            END AS symbol,
            COALESCE(sb.name, '')             AS name,
            COALESCE(sb.asset_type, 'stock')  AS asset_type,
            COALESCE(ARRAY[g.id], ARRAY[]::uuid[]) AS group_ids,
            w.remark,
            false,
            w.created_at,
            w.created_at
        FROM watchlist_v1_backup w
        LEFT JOIN watchlist_group g ON g.user_id = w.user_id AND g.name = w.group_name
        LEFT JOIN stock_basic sb     ON sb.code = w.code
        ON CONFLICT (user_id, code) DO NOTHING;

        GET DIAGNOSTICS cnt = ROW_COUNT;
        RAISE NOTICE 'watchlist v2 migration: % rows migrated from watchlist_v1_backup', cnt;
    END IF;
END $$;
"#;

#[derive(Clone)]
pub struct AppState {
    inner: Arc<AppStateInner>,
}

pub struct AppStateInner {
    pub config: AppConfig,
    pub db: PgPool,
    /// Redis connection manager used by the rate-limit middleware and the
    /// auth refresh-token blacklist. ConnectionManager is
    /// cheap to clone and auto-reconnects on failure.
    ///
    /// `None` in tests (`AppState::dummy`) so the rate-limit middleware
    /// can skip cleanly without needing a live Redis instance.
    pub redis: Option<ConnectionManager>,
    /// Every market data source, indexed by name. TickFlow is the default;
    /// other sources (e.g. 扶摇) are registered alongside it.
    pub providers: Arc<crate::adapters::registry::ProviderRegistry>,
    /// Resolves the source that serves each dataset. Routing lives in the
    /// `data_source_route` table; the resolver keeps an in-process snapshot.
    pub data_sources: Arc<crate::services::data_source::DataSourceResolver>,
    /// Authoritative in-memory quote cache populated by the market sampler
    /// job.
    pub quotes: QuoteCache,
    /// Shared health flag toggled by the sampler.
    pub market_health: Arc<AtomicMarketHealth>,
    /// Startup-loaded stock profile cache.
    pub profiles: Arc<dashmap::DashMap<String, StockProfile>>,
    /// Startup-loaded instruments search index.
    pub instruments: Arc<crate::services::instruments::InstrumentsService>,
    /// Watchlist import service — OCR + CSV + codes three channels
    pub watchlist_import: Arc<crate::services::watchlist_import::WatchlistImportService>,
    /// Broadcast bus for live market events.
    pub market_bus: crate::routes::ws::MarketBroadcaster,
    /// 「有人在看」的代码登记表 —— 采样器额外刷新它们并推进实时总线。
    ///
    /// ★ 全市场快照只覆盖 TOP_N(按涨跌幅排序) —— 自选股、冷门票进不去。
    ///   个股分析页不再轮询个股详情接口 ⇒ 这些票的实时价只能靠这里补上。
    pub hot_codes: crate::jobs::market_sampler::HotCodes,
    /// Per-user active connection registry for the WS gateway.
    pub ws_active: Arc<crate::routes::ws::ActiveConnections>,
    /// K-line cache hit/miss counters.
    pub kline_metrics: Arc<CacheMetrics>,
    /// LLM provider behind a trait. Selected from `LLM_PROVIDER` env var at boot.
    pub llm: Arc<dyn LlmProvider>,
    /// The strategy registry — rebuilt from the strategy directory at boot
    /// and on demand through the reload endpoint.
    pub strategies: Arc<tokio::sync::RwLock<crate::services::strategy::registry::Registry>>,
    /// Directory the strategy documents are loaded from.
    pub strategy_dir: std::path::PathBuf,
    /// Directory the **signal library** is loaded from (方案 §7.1).
    ///
    /// ★ 内置信号是**文件**（`builtin/*.json`）；用户信号在 `signal_defs`
    ///   表里，不在这个目录。
    pub signal_dir: std::path::PathBuf,
    /// The Python runtime that evaluates the `.py` strategy masks (§7.9).
    ///
    /// `DisabledRuntime` in tests and in deployments that have not enabled
    /// the Python sidecar — every call then fails loudly with
    /// `upstream.strategy_runtime` instead of silently matching nothing.
    pub strategy_runtime: Arc<dyn crate::adapters::strategy_runtime::StrategyRuntime>,
    /// The AKQuant backtest engine (方案 §8.3).
    ///
    /// The engine core is only reachable through Python, so the backtest
    /// runs in a **Python sidecar** next to the strategy runtime. A missing
    /// interpreter or a missing `akquant` install fails loudly — an empty
    /// report would read as "the strategy did not trade".
    /// The backtest engine — the **trait**, not the concrete adapter.
    ///
    /// ★ 契约的所有者是业务层（`services/backtest/engine.rs`，方案 §8.1）；
    ///   `AppState` 只持有 trait object，换引擎不动任何调用方。
    pub backtest_engine: Arc<dyn crate::services::backtest::engine::BacktestEngine>,
    /// The in-process task orchestration (方案 §8.6): the **cancel**
    /// registry and the **single-flight** registry.
    ///
    /// ★ 单体服务 ⇒ 进程内共享就够了（§7.5 的同款纪律：**不引入
    ///   分布式锁**）。
    pub backtest_orchestration: Arc<crate::services::backtest::flight::Orchestration>,
    /// The in-memory store of the parameter-optimization results (§8.10).
    ///
    /// ★ 结果**只存内存**（TTL 5 分钟）+ 导出 CSV，**不落**
    ///   backtest_reports —— 一次网格搜索几百行「结果」，落库就是污染。
    pub optimize_store: Arc<crate::services::backtest::optimize_store::OptimizeStore>,
}

impl AppState {
    pub async fn new(config: AppConfig) -> anyhow::Result<Self> {
        let db = PgPoolOptions::new()
            .max_connections(config.database_max_connections)
            .connect(&config.database_url)
            .await?;

        // Apply the schema bootstrap once at boot in dev. Production applies
        // it explicitly via `make migrate` so the operator controls timing.
        // We skip the second-run case via a cheap `users`-table probe so a
        // populated database doesn't fail on every restart.
        if config.env != "production" && !schema_initialized(&db).await? {
            sqlx::raw_sql(INIT_SQL).execute(&db).await?;
        }

        // Schema patches — idempotent `ADD COLUMN IF NOT EXISTS` for any
        // column added to `init_db.sql` after the live DB was first
        // initialised. Skipped in production where migrations are
        // operator-controlled via `make migrate`.
        if config.env != "production" && schema_initialized(&db).await? {
            // Split with the dollar-quote aware splitter — a naive
            // `split(';')` shreds the PL/pgSQL body of
            // `CREATE FUNCTION touch_updated_at()` into unparseable
            // fragments ("unterminated dollar-quoted string", "syntax
            // error at or near RETURN").
            for trimmed in crate::sql::split_statements(SCHEMA_PATCHES) {
                if let Err(e) = sqlx::query(&trimmed).execute(&db).await {
                    // Patches must NEVER block boot — log and continue.
                    // Most likely cause for an error is "column already
                    // exists with a different type", which is benign in
                    // dev sandboxes.
                    tracing::warn!(
                        err = %e,
                        stmt = trimmed,
                        "schema patch failed (continuing)"
                    );
                }
            }

            // watchlist v2 data migration (idempotent DO block).
            // Migrate old watchlist (group_name denormalized) to the new
            // schema (group_ids[]). Operators manually DROP TABLE
            // watchlist_v1_backup after 30 days.
            if let Err(e) = sqlx::raw_sql(WATCHLIST_V2_MIGRATION).execute(&db).await {
                tracing::warn!(
                    err = %e,
                    "watchlist v2 migration failed (continuing)"
                );
            }
        }

        // Redis. ConnectionManager wraps a single multiplexed connection
        // and is `Clone`. Errors here fail fast — the service refuses to
        // boot without its hard dependency on Redis.
        let redis_client = redis::Client::open(config.redis_url.clone())?;
        let redis = ConnectionManager::new(redis_client).await?;

        // Data sources. The registry is the single index of every source;
        // the resolver routes each dataset to the source that serves it.
        //
        // TickFlow is the default source — when `TICKFLOW_BASE_URL` is unset
        // we register a disabled client (every call → 502) so the routing
        // table still has a valid default entry.
        let providers = Arc::new(crate::adapters::registry::ProviderRegistry::new());
        crate::services::data_source::register_builtin_sources(&providers, &config, &db)
            .await
            .map_err(|e| anyhow::anyhow!("register data sources: {e}"))?;
        let data_sources = Arc::new(crate::services::data_source::DataSourceResolver::new(
            Arc::clone(&providers),
            db.clone(),
            config.clone(),
        ));
        data_sources.reload_routes().await;

        // Load `stock_basic` rows once at startup so the profile lookup in
        // /stocks/:code never hits Postgres.
        let profiles = load_profiles(&db)
            .await
            .map_err(|e| anyhow::anyhow!("load_profiles: {e}"))?;

        // Load instruments search index — three-layer matching
        // (prefix / pinyin / contains) on top of in-memory Vec<InstrumentHit>.
        let instruments = Arc::new(
            InstrumentsService::load(&db)
                .await
                .map_err(|e| anyhow::anyhow!("instruments load: {e}"))?,
        );

        // Watchlist import service — OCR + CSV + codes three channels
        let watchlist_import = Arc::new(
            crate::services::watchlist_import::WatchlistImportService::new(
                db.clone(),
                Arc::clone(&instruments),
            ),
        );

        // Strategy documents live on disk — load them once at boot.
        let strategy_dir = config.strategy_dir.clone();
        let strategies = Arc::new(tokio::sync::RwLock::new(
            crate::services::strategy::registry::Registry::load(&strategy_dir),
        ));

        // The signal library lives on disk too (§7.1) — the **builtin**
        // signals are files; the user's own signals live in `signal_defs`.
        let signal_dir = config.signal_dir.clone();
        crate::services::strategy::signal::init_builtin(&signal_dir);

        // The Python runtime that evaluates the `.py` strategy masks (§7.9).
        let strategy_runtime: Arc<dyn crate::adapters::strategy_runtime::StrategyRuntime> =
            Arc::new(
                crate::adapters::strategy_runtime::SubprocessRuntime::new(
                    config.strategy_runtime_python.clone(),
                    config.strategy_runtime_script.clone(),
                )
                .with_timeout(std::time::Duration::from_secs(
                    config.strategy_runtime_timeout_secs,
                )),
            );

        // The AKQuant backtest engine (§8.3) — a Python sidecar next to
        // the strategy runtime. The engine core can only be driven from
        // Python, so this is the same kind of subprocess boundary.
        let backtest_engine = Arc::new(
            crate::adapters::akquant::AkquantEngine::new(
                config.backtest_engine_python.clone(),
                config.backtest_engine_script.clone(),
            )
            .with_timeout(std::time::Duration::from_secs(
                config.backtest_engine_timeout_secs,
            )),
        );

        Ok(Self {
            inner: Arc::new(AppStateInner {
                config,
                db,
                redis: Some(redis),
                providers,
                data_sources,
                quotes: crate::jobs::market_sampler::new_quote_cache(),
                hot_codes: crate::jobs::market_sampler::new_hot_codes(),
                market_health: Arc::new(AtomicMarketHealth::new()),
                profiles,
                instruments,
                watchlist_import,
                market_bus: crate::routes::ws::MarketBroadcaster::new(),
                ws_active: Arc::new(crate::routes::ws::ActiveConnections::new()),
                kline_metrics: Arc::new(CacheMetrics::default()),
                llm: crate::adapters::llm::provider_from_env(),
                strategies,
                strategy_dir,
                signal_dir,
                strategy_runtime,
                backtest_engine,
                // ★ 优化结果只存内存（TTL 5 分钟）—— 进程级共享（§8.10）。
                backtest_orchestration: Arc::new(
                    crate::services::backtest::flight::Orchestration::default(),
                ),
                optimize_store: Arc::new(
                    crate::services::backtest::optimize_store::OptimizeStore::new(),
                ),
            }),
        })
    }

    /// Stub used by integration tests that don't need a real DB / Redis.
    /// `redis` is `None` so the rate-limit middleware safely short-circuits.
    #[allow(dead_code)]
    pub fn dummy() -> Self {
        // 一个注册表同时喂给 `providers` 与解析器 —— 与 `AppState::new`
        // 的拓扑一致(解析器持有的是同一个注册表)。
        let providers = Arc::new(crate::adapters::registry::ProviderRegistry::new());
        // The stub registry carries a disabled TickFlow so the resolver still
        // finds a default source in tests.
        providers.register_sync(
            Arc::new(TickflowClient::disabled())
                as Arc<dyn crate::adapters::provider::MarketSource>,
            crate::adapters::provider::ProviderManifest {
                name: "tickflow",
                display_name: "TickFlow",
                datasets: &crate::adapters::provider::Dataset::ALL,
                api_key_env: None,
                homepage: None,
                description: "",
                install_hint: "",
                billing: None,
                kind: "builtin",
                available: true,
                status: "ok".to_string(),
                refresh_interval: None,
            },
        );
        let data_sources = Arc::new(crate::services::data_source::DataSourceResolver::new(
            Arc::clone(&providers),
            dummy_pool(),
            AppConfig::dummy(),
        ));
        Self {
            inner: Arc::new(AppStateInner {
                config: AppConfig::dummy(),
                db: dummy_pool(),
                redis: None,
                providers,
                data_sources,
                quotes: crate::jobs::market_sampler::new_quote_cache(),
                hot_codes: crate::jobs::market_sampler::new_hot_codes(),

                market_health: Arc::new(AtomicMarketHealth::new()),
                profiles: Arc::new(dashmap::DashMap::new()),
                instruments: {
                    // Empty service — test stub; real queries use real `load`.
                    let all = vec![];
                    let pinyin_index = std::collections::HashMap::new();
                    let by_symbol = std::collections::HashMap::new();
                    let by_code = std::collections::HashMap::new();
                    Arc::new(crate::services::instruments::InstrumentsService {
                        all,
                        pinyin_index,
                        by_symbol,
                        by_code,
                    })
                },
                watchlist_import: {
                    // Empty instruments + placeholder OCR provider; tests that
                    // call build_result fall through to the unmatched branch
                    // because all unique_codes are unmatched.
                    let svc = crate::services::watchlist_import::WatchlistImportService::new(
                        dummy_pool(),
                        std::sync::Arc::new(crate::services::instruments::InstrumentsService {
                            all: vec![],
                            pinyin_index: std::collections::HashMap::new(),
                            by_symbol: std::collections::HashMap::new(),
                            by_code: std::collections::HashMap::new(),
                        }),
                    );
                    std::sync::Arc::new(svc)
                },
                market_bus: crate::routes::ws::MarketBroadcaster::new(),
                ws_active: Arc::new(crate::routes::ws::ActiveConnections::new()),
                kline_metrics: Arc::new(CacheMetrics::default()),
                llm: Arc::new(OpenAiCompatProvider::new()),
                strategies: Arc::new(tokio::sync::RwLock::new(
                    crate::services::strategy::registry::Registry::default(),
                )),
                strategy_dir: std::path::PathBuf::from("data/strategies"),
                signal_dir: std::path::PathBuf::from("data/signals"),
                strategy_runtime: Arc::new(crate::adapters::strategy_runtime::DisabledRuntime),
                backtest_orchestration: Arc::new(
                    crate::services::backtest::flight::Orchestration::default(),
                ),
                optimize_store: Arc::new(
                    crate::services::backtest::optimize_store::OptimizeStore::new(),
                ),
                backtest_engine: Arc::new(crate::adapters::akquant::AkquantEngine::new(
                    "python3",
                    "strategy_runtime/akquant_engine.py",
                )),
            }),
        }
    }

    /// Test-only — install a mock LLM provider so e2e tests can
    /// drive the streaming endpoint without a real upstream. The
    /// function is `#[allow(dead_code)]` because production builds
    /// never call it; integration tests in `tests/` do.
    #[allow(dead_code)]
    pub fn set_llm_for_testing(&mut self, provider: Arc<dyn LlmProvider>) {
        Arc::get_mut(&mut self.inner)
            .expect("AppState must be the sole owner to swap llm")
            .llm = provider;
    }
}

impl std::ops::Deref for AppState {
    type Target = AppStateInner;
    fn deref(&self) -> &AppStateInner {
        &self.inner
    }
}

impl AppConfig {
    /// Used only by `AppState::dummy` in tests.
    #[allow(dead_code)]
    pub fn dummy() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 0,
            database_url: "postgres://test".into(),
            database_max_connections: 1,
            redis_url: "redis://test".into(),
            jwt_secret: "a".repeat(64),
            jwt_access_ttl: std::time::Duration::from_secs(900),
            jwt_refresh_ttl: std::time::Duration::from_secs(604800),
            encryption_key_hex: "0".repeat(64),
            cors_allowed_origins: vec!["http://localhost:5173".into()],
            tickflow_base_url: None,
            tickflow_api_key: None,
            tickflow_proxy: None,
            fuyao_api_key: None,
            fuyao_base_url: None,
            feature_ai: true,
            feature_backtest: true,
            feature_recap: true,
            backtest_lookahead_audit: true,
            strategy_dir: std::path::PathBuf::from("data/strategies"),
            signal_dir: std::path::PathBuf::from("data/signals"),
            strategy_runtime_python: "python3".to_string(),
            strategy_runtime_script: std::path::PathBuf::from("strategy_runtime/runtime.py"),
            strategy_runtime_timeout_secs: 30,
            backtest_engine_python: "python3".to_string(),
            backtest_engine_script: std::path::PathBuf::from("strategy_runtime/akquant_engine.py"),
            backtest_engine_timeout_secs: 300,
            backtest_task_timeout_secs: 900,
            backtest_max_trading_days: 500,
            backtest_max_universe: 5_200,
            factor_panel_max_rows: 2_600_000,
            factor_cache_mb: 256,
            factor_warm_enabled: false,
            factor_warm_days: 180,
            env: "test".into(),
        }
    }
}

#[allow(dead_code)]
pub(crate) fn dummy_pool() -> PgPool {
    PgPool::connect_lazy("postgres://test@127.0.0.1:0/test").expect("lazy pool")
}

#[allow(dead_code)]
fn dummy_redis() {}

/// Returns true once the public schema has been applied. Used by the dev
/// bootstrap path to avoid re-running `init_db.sql` on every restart.
async fn schema_initialized(pool: &PgPool) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM information_schema.tables
             WHERE table_schema = 'public' AND table_name = 'users'
         )",
    )
    .fetch_one(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::SCHEMA_PATCHES;

    /// The patch script must split into statements that each parse on
    /// their own — in particular the PL/pgSQL trigger helper must stay in
    /// one piece instead of being shredded at its internal semicolons.
    #[test]
    fn schema_patches_split_into_balanced_statements() {
        let stmts = crate::sql::split_statements(SCHEMA_PATCHES);
        assert!(stmts.len() > 20, "expected many patch statements");

        for stmt in &stmts {
            assert_eq!(
                stmt.matches("$$").count() % 2,
                0,
                "unbalanced dollar quoting in: {stmt}"
            );
            // No fragment may be a bare PL/pgSQL body line.
            assert!(
                !stmt.starts_with("RETURN NEW") && !stmt.starts_with("END"),
                "statement body leaked out of its dollar quote: {stmt}"
            );
        }

        let fn_stmt = stmts
            .iter()
            .find(|s| s.contains("CREATE OR REPLACE FUNCTION touch_updated_at()"))
            .expect("trigger helper function statement");
        assert!(fn_stmt.contains("NEW.updated_at = now();"));
        assert!(fn_stmt.contains("RETURN NEW;"));
        assert!(fn_stmt.ends_with("$$ LANGUAGE plpgsql"));
    }
}
