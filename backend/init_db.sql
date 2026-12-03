-- Stock Pilot — single bootstrap script.
--
-- Consolidates the previous 8-version migration chain into one file,
-- executed at backend boot in dev/test and via `make migrate` in
-- production. Order matters: tables are listed in the order sqlx used
-- to apply them (001 → 008).

-- ============================================================================
-- 001: users + stock_basic
-- Source: SPEC §3.2 (users), §3.2 (stock_basic), PRD §7.1 + §7.2.
-- ============================================================================

CREATE EXTENSION IF NOT EXISTS "uuid-ossp";
CREATE EXTENSION IF NOT EXISTS "citext";

-- ---------- users ----------------------------------------------------------

CREATE TABLE users (
    id              uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    email           citext          UNIQUE NOT NULL,
    password_hash   text            NOT NULL,
    nickname        varchar(20)     NOT NULL DEFAULT '股友',
    avatar          text,
    status          varchar(16)     NOT NULL DEFAULT 'active'
        CHECK (status IN ('active', 'disabled')),
    created_at      timestamptz     NOT NULL DEFAULT now(),
    updated_at      timestamptz     NOT NULL DEFAULT now()
);

CREATE INDEX idx_users_created_at ON users (created_at DESC);

-- ---------- stock_basic ----------------------------------------------------

CREATE TABLE stock_basic (
    code            varchar(8)      PRIMARY KEY,
    name            varchar(64)     NOT NULL,
    market          varchar(2)      NOT NULL CHECK (market IN ('SH', 'SZ')),
    industry        varchar(64),
    list_date       date,
    status          varchar(16)     NOT NULL DEFAULT 'listed'
        CHECK (status IN ('listed', 'suspended', 'delisted')),
    updated_at      timestamptz     NOT NULL DEFAULT now()
);

-- Search support: prefix lookups on code and trigram on name would normally
-- require `pg_trgm`; for MVP we rely on simple ILIKE searches from the
-- application layer (see Issue #8).
CREATE INDEX idx_stock_basic_name ON stock_basic (name);
CREATE INDEX idx_stock_basic_market ON stock_basic (market);

-- ============================================================================
-- 002: watchlist + watchlist_group (v2 — 多组并存 + enriched 字段)
-- Source: SPEC §3.1, PRD §7.3 + §7.4 (Issue #028 重构).
--
-- 完全重构后的 schema：旧的 `group_name varchar(64)` 反范式字段废弃，
-- 改为 `group_ids uuid[]` 多组并存；symbol/name/asset_type 冗余存，
-- 避免 enriched 时回查 stock_basic。
-- 单股单行：UNIQUE (user_id, code) — 多组通过 group_ids[] 实现。
-- ============================================================================

-- ---------- watchlist_group ------------------------------------------------

CREATE TABLE watchlist_group (
    id          uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id     uuid            NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name        varchar(64)     NOT NULL,
    color       varchar(16),                               -- '#RRGGBB' 形式
    sort        int             NOT NULL DEFAULT 0,
    created_at  timestamptz     NOT NULL DEFAULT now(),
    updated_at  timestamptz     NOT NULL DEFAULT now(),
    UNIQUE (user_id, name)
);

CREATE INDEX idx_watchlist_group_user ON watchlist_group (user_id, sort);

-- ---------- watchlist ------------------------------------------------------

CREATE TABLE watchlist (
    id          uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id     uuid            NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    code        varchar(8)      NOT NULL,                  -- e.g. '600519'
    symbol      varchar(16)     NOT NULL,                  -- e.g. 'SH600519'
    name        varchar(64)     NOT NULL,                  -- 冗余,避免 enriched 时回查
    asset_type  varchar(16)     NOT NULL DEFAULT 'stock',  -- stock | etf | index
    group_ids   uuid[]          NOT NULL DEFAULT '{}',     -- 多组并存,数组顺序即 UI 顺序
    note        varchar(200),
    starred     boolean         NOT NULL DEFAULT false,
    added_at    timestamptz     NOT NULL DEFAULT now(),
    created_at  timestamptz     NOT NULL DEFAULT now(),
    updated_at  timestamptz     NOT NULL DEFAULT now(),
    -- 单股票单行 — 多组通过 group_ids[] 实现并存
    UNIQUE (user_id, code)
);

CREATE INDEX idx_watchlist_user_group_ids ON watchlist (user_id, group_ids);
CREATE INDEX idx_watchlist_user_added_at  ON watchlist (user_id, added_at DESC, id DESC);

-- ---------- stock_basic.asset_type 列(若缺) ------------------------------

ALTER TABLE stock_basic ADD COLUMN IF NOT EXISTS asset_type varchar(16) NOT NULL DEFAULT 'stock';

-- ---------- updated_at trigger helper --------------------------------------

CREATE OR REPLACE FUNCTION touch_updated_at()
RETURNS trigger AS $$
BEGIN
    NEW.updated_at = now();
    RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER users_touch
    BEFORE UPDATE ON users
    FOR EACH ROW EXECUTE FUNCTION touch_updated_at();

CREATE TRIGGER watchlist_group_touch
    BEFORE UPDATE ON watchlist_group
    FOR EACH ROW EXECUTE FUNCTION touch_updated_at();

CREATE TRIGGER watchlist_touch
    BEFORE UPDATE ON watchlist
    FOR EACH ROW EXECUTE FUNCTION touch_updated_at();

-- ============================================================================
-- 003: strategy
-- Source: SPEC §3.2 strategy, PRD §7.5. Built-ins have owner_id = NULL.
-- ============================================================================

CREATE TABLE strategy (
    id              uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    owner_id        uuid            REFERENCES users (id) ON DELETE CASCADE,
    -- The slug is the id the strategy engine and the API use.
    slug            varchar(64),
    name            varchar(100)    NOT NULL,
    description     text,
    type            varchar(16)     NOT NULL DEFAULT 'custom'
                        CHECK (type IN ('visual', 'python', 'technical', 'pattern', 'custom')),
    is_public       boolean         NOT NULL DEFAULT false,
    -- The engine part of the strategy document (conditions, scoring, ...).
    definition      jsonb           NOT NULL,
    params_schema   jsonb           NOT NULL DEFAULT '[]'::jsonb,
    version         varchar(16)     NOT NULL DEFAULT '0.1.0',
    tags            text[]          NOT NULL DEFAULT '{}',
    created_at      timestamptz     NOT NULL DEFAULT now(),
    updated_at      timestamptz     NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX idx_strategy_slug     ON strategy (slug) WHERE slug IS NOT NULL;
CREATE INDEX idx_strategy_owner     ON strategy (owner_id);
CREATE INDEX idx_strategy_public    ON strategy (is_public, updated_at DESC);
CREATE INDEX idx_strategy_tags      ON strategy USING GIN (tags);
CREATE INDEX idx_strategy_recent    ON strategy (updated_at DESC);

CREATE TRIGGER strategy_touch
    BEFORE UPDATE ON strategy
    FOR EACH ROW EXECUTE FUNCTION touch_updated_at();

-- ---------- strategy_star --------------------------------------------------

-- The starred strategy may live in the file registry, so the id is a
-- slug instead of a row reference.
CREATE TABLE strategy_star (
    user_id     uuid        NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    strategy_id varchar(64) NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, strategy_id)
);

CREATE INDEX idx_strategy_star_strategy ON strategy_star (strategy_id);

-- ============================================================================
-- 004: backtest_tasks + backtest_reports
-- Source: SPEC §3.2, PRD §7.6 + §7.7.
-- ============================================================================

CREATE TABLE backtest_tasks (
    id              uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id         uuid            NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    strategy_id     uuid            NOT NULL REFERENCES strategy (id) ON DELETE RESTRICT,
    params          jsonb           NOT NULL,
    cost            jsonb           NOT NULL,  -- { commission, stamp_tax, slippage }
    start_date      date            NOT NULL,
    end_date        date            NOT NULL,
    initial_cash    numeric(20,4)   NOT NULL,
    benchmark       varchar(16)     NOT NULL DEFAULT 'SH000300',
    rebalance       varchar(16)     NOT NULL DEFAULT 'daily',
    weight_method   varchar(16)     NOT NULL DEFAULT 'equal',
    max_position_pct numeric(6,4),
    stop_loss_pct   numeric(6,4),
    take_profit_pct numeric(6,4),
    max_holdings    int             NOT NULL DEFAULT 20,
    status          varchar(16)     NOT NULL DEFAULT 'queued'
        CHECK (status IN ('queued', 'running', 'success', 'failed', 'cancelled')),
    progress        int             NOT NULL DEFAULT 0
        CHECK (progress BETWEEN 0 AND 100),
    error           text,
    created_at      timestamptz     NOT NULL DEFAULT now(),
    started_at      timestamptz,
    finished_at     timestamptz,
    CONSTRAINT chk_date_range CHECK (start_date < end_date),
    CONSTRAINT chk_cash      CHECK (initial_cash >= 10000)
);

CREATE INDEX idx_backtest_tasks_user     ON backtest_tasks (user_id, created_at DESC);
CREATE INDEX idx_backtest_tasks_status   ON backtest_tasks (status)
    WHERE status IN ('queued', 'running');
CREATE INDEX idx_backtest_tasks_strategy ON backtest_tasks (strategy_id);

-- ---------- backtest_reports -----------------------------------------------

CREATE TABLE backtest_reports (
    id                uuid          PRIMARY KEY DEFAULT uuid_generate_v4(),
    task_id           uuid          NOT NULL UNIQUE REFERENCES backtest_tasks (id) ON DELETE CASCADE,
    metrics           jsonb         NOT NULL,
    equity_curve      jsonb         NOT NULL,
    holdings_summary  jsonb         NOT NULL DEFAULT '{}'::jsonb,
    trades            jsonb         NOT NULL DEFAULT '[]'::jsonb,
    heatmap           jsonb         NOT NULL DEFAULT '{}'::jsonb,
    created_at        timestamptz   NOT NULL DEFAULT now()
);

CREATE INDEX idx_backtest_reports_created ON backtest_reports (created_at DESC);

-- ============================================================================
-- 005: settings
-- Source: SPEC §3.2 settings, PRD §7.10. Per-user one row, primary key is user_id.
-- ============================================================================

CREATE TABLE settings (
    user_id                 uuid          PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    theme                   varchar(16)   NOT NULL DEFAULT 'system'
        CHECK (theme IN ('light', 'dark', 'system')),
    language                varchar(8)    NOT NULL DEFAULT 'zh-CN',
    refresh_interval        int           NOT NULL DEFAULT 3
        CHECK (refresh_interval BETWEEN 1 AND 60),
    -- Issue #5: per-user default group for new watchlist inserts.
    default_watchlist_group varchar(64),
    -- AES-256-GCM encrypted API key material
    ai_provider             varchar(32),
    ai_api_key_cipher       bytea,
    ai_api_key_iv           bytea,
    ai_base_url             text,
    ai_model                varchar(128),
    ai_temperature          numeric(4,2)  DEFAULT 0.70,
    ai_max_tokens           int           DEFAULT 2048,
    ai_system_prompt        text,
    -- Optional User-Agent override for upstream LLM requests; null falls
    -- back to reqwest's default UA header.
    ai_user_agent           varchar(512),
    -- Provider-declared context window (input tokens); informational, not
    -- enforced server-side. Stored so the UI can show the model's limit.
    ai_context_window       int           CHECK (ai_context_window IS NULL OR ai_context_window BETWEEN 1 AND 2000000),

    risk_acknowledged_at    timestamptz,
    updated_at              timestamptz   NOT NULL DEFAULT now()
);

CREATE TRIGGER settings_touch
    BEFORE UPDATE ON settings
    FOR EACH ROW EXECUTE FUNCTION touch_updated_at();

-- ============================================================================
-- 006: market_snapshots (intraday / daily cache table)
-- Source: SPEC §3.3 + §3.2 (state.metric).
--
-- Live in-memory cache (DashMap) is authoritative; this table is a
-- daily/weekly persisted summary for history queries beyond Redis TTL.
-- ============================================================================

CREATE TABLE market_snapshots (
    code            varchar(8)      NOT NULL REFERENCES stock_basic (code) ON DELETE CASCADE,
    as_of           timestamptz     NOT NULL,
    open            numeric(12,4),
    high            numeric(12,4),
    low             numeric(12,4),
    close           numeric(12,4),
    prev_close      numeric(12,4),
    volume          bigint,
    amount          numeric(20,4),
    turnover_pct    numeric(8,4),
    pe_ttm          numeric(10,4),
    pb              numeric(10,4),
    source          varchar(32)     NOT NULL DEFAULT 'tickflow',
    ingested_at     timestamptz     NOT NULL DEFAULT now(),
    PRIMARY KEY (code, as_of)
);

-- Time-series queries: latest quote per code, range scans.
CREATE INDEX idx_market_snapshots_code_asof ON market_snapshots (code, as_of DESC);
CREATE INDEX idx_market_snapshots_asof     ON market_snapshots (as_of DESC);

-- Daily summary view (used by Issue #7 rankings).
CREATE MATERIALIZED VIEW IF NOT EXISTS mv_daily_market_summary AS
SELECT
    code,
    (as_of AT TIME ZONE 'Asia/Shanghai')::date AS trade_date,
    MAX(high)             AS high,
    MIN(low)              AS low,
    SUM(volume)           AS volume,
    SUM(amount)           AS amount,
    AVG(turnover_pct)     AS avg_turnover_pct,
    (SELECT close FROM market_snapshots ms2
       WHERE ms2.code = market_snapshots.code
         AND (ms2.as_of AT TIME ZONE 'Asia/Shanghai')::date =
             (as_of AT TIME ZONE 'Asia/Shanghai')::date
       ORDER BY ms2.as_of DESC LIMIT 1) AS close
FROM market_snapshots
WHERE (as_of AT TIME ZONE 'Asia/Shanghai')::time >= '09:30:00'
   OR (as_of AT TIME ZONE 'Asia/Shanghai')::time <= '15:00:00'
GROUP BY code, (as_of AT TIME ZONE 'Asia/Shanghai')::date;

CREATE UNIQUE INDEX IF NOT EXISTS idx_mv_daily_summary_pk
    ON mv_daily_market_summary (code, trade_date);

-- ============================================================================
-- 007: messages (notification center) + news
-- Source: SPEC §3.3, SPEC §4.10, PRD §7.10 (messages module), §5.8 (news).
--
-- Renamed plan note: SPEC §3.3 bullet 8 is `008_messages_center.sql`,
-- which holds the user-facing notification center. The `messages` table
-- for AI chat conversation history was retired with the AI chat module.
-- here by using `notifications` + `news` to avoid the name clash.
-- ============================================================================

-- ---------- notifications (in-app inbox) -----------------------------------

CREATE TABLE notifications (
    id          uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id     uuid            NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    category    varchar(32)     NOT NULL
        CHECK (category IN ('price_alert', 'backtest_done', 'system_error', 'news_hit')),
    title       varchar(200)    NOT NULL,
    body        text,
    link        text,
    is_read     boolean         NOT NULL DEFAULT false,
    created_at  timestamptz     NOT NULL DEFAULT now()
);

CREATE INDEX idx_notifications_user_created
    ON notifications (user_id, created_at DESC);
CREATE INDEX idx_notifications_user_unread
    ON notifications (user_id, is_read, created_at DESC)
    WHERE is_read = false;

-- ---------- news ------------------------------------------------------------

CREATE TABLE news (
    id              uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    category        varchar(16)     NOT NULL
        CHECK (category IN ('flash', 'almanac', 'report')),
    title           varchar(300)    NOT NULL,
    body            text,
    source          varchar(64),
    url             text,
    linked_codes    varchar(8)[]    NOT NULL DEFAULT '{}',
    published_at    timestamptz     NOT NULL,
    ingested_at     timestamptz     NOT NULL DEFAULT now()
);

CREATE INDEX idx_news_published ON news (published_at DESC);
CREATE INDEX idx_news_category  ON news (category, published_at DESC);
CREATE INDEX idx_news_codes     ON news USING GIN (linked_codes);

CREATE TABLE news_subscriptions (
    id          uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id     uuid            NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    keyword     varchar(64)     NOT NULL,
    categories  varchar(16)[]   NOT NULL DEFAULT '{}',
    created_at  timestamptz     NOT NULL DEFAULT now(),
    UNIQUE (user_id, keyword)
);

CREATE INDEX idx_news_subs_user ON news_subscriptions (user_id);
-- ============================================================================
-- 008: watchlist v2 — user_preference + import_log + 数据迁移
-- Source: SPEC §3.1, Issue #028.
--
-- 本 block 仅在 init_db.sql 首次执行(fresh install)时生效。
-- 已有 dev DB 的数据迁移逻辑放在 backend/src/state.rs SCHEMA_PATCHES 里
-- (每次启动跑一次,幂等)。
-- ============================================================================

-- ---------- user_preference — 用户偏好 KV (列自定义 / 视图配置) ----------

CREATE TABLE user_preference (
    user_id    uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    key        varchar(64)  NOT NULL,
    value      jsonb        NOT NULL,
    updated_at timestamptz  NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, key)
);

CREATE INDEX idx_user_pref_user ON user_preference (user_id);

-- ---------- watchlist_import_log — 导入幂等记录 ------------------------

CREATE TABLE watchlist_import_log (
    id         uuid         PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id    uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    provider   varchar(32)  NOT NULL,    -- 'tesseract' | 'paddle' | 'baidu' | 'csv' | 'text'
    source     varchar(16)  NOT NULL,    -- 'image' | 'csv' | 'codes'
    candidates jsonb        NOT NULL,
    accepted   int          NOT NULL DEFAULT 0,
    created_at timestamptz  NOT NULL DEFAULT now()
);

CREATE INDEX idx_import_log_user_created ON watchlist_import_log (user_id, created_at DESC);

-- ============================================================================
-- 009: 策略引擎 (strategy engine)
-- 策略定义是磁盘上的 JSON 文档；这里只存行情宽表、基础资料、用户覆盖与
-- 结果缓存。
-- ============================================================================

-- ---------- daily_bars — 日线宽表 (策略选股 / 回测的数据源) -------------

CREATE TABLE daily_bars (
    code        varchar(8)      NOT NULL,
    trade_date  date            NOT NULL,
    open        numeric(12,4),
    high        numeric(12,4),
    low         numeric(12,4),
    close       numeric(12,4),
    volume      bigint,                     -- 手 (100 股)
    amount      numeric(20,4),              -- 元
    PRIMARY KEY (code, trade_date)
);

CREATE INDEX idx_daily_bars_date ON daily_bars (trade_date, code);

-- ---------- instrument_profile — 基础资料 (名称 / 股本 / ST 标记) ----------

CREATE TABLE instrument_profile (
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

CREATE INDEX idx_instrument_profile_asset ON instrument_profile (asset_type);

-- ---------- data_source_route -------------------------------------------
-- 数据源路由偏好(部署级)。capability 是能力 id, 共 7 档:
-- daily | adj_factor | realtime | minute | depth5 | financial | full_minute
-- (与能力矩阵的 id、PUT /data-sources/routes 的 body 键同名同值)
CREATE TABLE data_source_route (
    capability varchar(32)  PRIMARY KEY,
    provider   varchar(32)  NOT NULL,
    updated_at timestamptz  NOT NULL DEFAULT now()
);

-- ---------- data_source_credential ---------------------------------------
-- 数据源凭据(部署级)。API Key 用 AES-256-GCM 加密落库, 永不存明文。
CREATE TABLE data_source_credential (
    name          varchar(32) PRIMARY KEY,
    api_key_cipher bytea,
    api_key_iv     bytea,
    updated_at    timestamptz  NOT NULL DEFAULT now()
);
-- ---------- strategy_overrides — 每个用户的策略参数覆盖 --------------------

CREATE TABLE strategy_overrides (
    user_id      uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    strategy_id  varchar(64)  NOT NULL,
    payload      jsonb        NOT NULL,
    updated_at   timestamptz  NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, strategy_id)
);

-- ---------- strategy_cache — 选股结果缓存 --------------------------------

CREATE TABLE strategy_cache (
    user_id      uuid         NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    strategy_id  varchar(64)  NOT NULL,
    trade_date   date         NOT NULL,
    as_of        timestamptz  NOT NULL DEFAULT now(),
    total        int          NOT NULL DEFAULT 0,
    rows         jsonb        NOT NULL DEFAULT '[]'::jsonb,
    elapsed_ms   int          NOT NULL DEFAULT 0,
    PRIMARY KEY (user_id, strategy_id, trade_date)
);

CREATE INDEX idx_strategy_cache_user_date ON strategy_cache (user_id, trade_date DESC);

-- ============================================================================
-- AI 研究能力：大盘复盘 / 个股分析
--   daily_metrics            — 日线指标宽表（大盘复盘的市场宽度口径来源）
--   recap_reports            — AI 大盘复盘报告归档（按用户隔离）
--   stock_analysis_reports   — AI 个股分析报告归档（按用户隔离）
-- ============================================================================

-- ---------- daily_metrics — 日线指标宽表 ----------------------------------
-- 由 jobs/daily_metrics.rs 在日线同步之后计算并回填。
-- daily_bars 保持「原始行情宽表」语义（策略引擎与回测直接消费），
-- 指标列单独落表，避免两种语义耦合。

CREATE TABLE daily_metrics (
    code                varchar(8)      NOT NULL,
    trade_date          date            NOT NULL,
    open                numeric(12,4),
    high                numeric(12,4),
    low                 numeric(12,4),
    close               numeric(12,4),
    prev_close          numeric(12,4),
    volume              bigint,
    amount              numeric(20,4),
    -- 涨跌幅是百分数（2.36 = +2.36%），与 Quote.change_pct / IndexQuote.change_pct 同口径
    change_pct          numeric(8,6),
    -- 换手率是百分数（5.74 = 5.74%）
    turnover_pct        numeric(8,4),
    ma5                 numeric(12,4),
    ma20                numeric(12,4),
    ma60                numeric(12,4),
    vol_ratio_5d        numeric(8,4),
    high_60d            numeric(12,4),
    low_60d             numeric(12,4),
    limit_up            boolean         NOT NULL DEFAULT false,
    limit_down          boolean         NOT NULL DEFAULT false,
    -- 曾触及涨停价但收盘未封住
    broken_limit_up     boolean         NOT NULL DEFAULT false,
    consecutive_limit_ups int           NOT NULL DEFAULT 0,
    PRIMARY KEY (code, trade_date)
);

CREATE INDEX idx_daily_metrics_date ON daily_metrics (trade_date);

-- ---------- recap_reports — AI 大盘复盘报告归档 ----------------------------

CREATE TABLE recap_reports (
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

CREATE INDEX idx_recap_reports_user ON recap_reports (user_id, created_at DESC);

-- ---------- stock_analysis_reports — AI 个股分析报告归档 -------------------

CREATE TABLE stock_analysis_reports (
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

CREATE INDEX idx_stock_analysis_reports_user ON stock_analysis_reports (user_id, created_at DESC);
