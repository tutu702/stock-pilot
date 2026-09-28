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
-- 002: watchlist + watchlist_group
-- Source: SPEC §3.2, PRD §7.3 + §7.4.
-- ============================================================================

-- ---------- watchlist_group ------------------------------------------------

CREATE TABLE watchlist_group (
    id          uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id     uuid            NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name        varchar(64)     NOT NULL,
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
    group_name  varchar(64)     NOT NULL DEFAULT '默认分组',
    code        varchar(8)      NOT NULL REFERENCES stock_basic (code) ON DELETE RESTRICT,
    remark      varchar(100),
    created_at  timestamptz     NOT NULL DEFAULT now(),
    -- SPEC §3.2: 同一分组下同一股票只能存在一条
    UNIQUE (user_id, code, group_name)
);

CREATE INDEX idx_watchlist_user_group ON watchlist (user_id, group_name);
CREATE INDEX idx_watchlist_user_code  ON watchlist (user_id, code);

-- updated_at trigger helper for users + watchlist_group + others.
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

-- ============================================================================
-- 003: strategy
-- Source: SPEC §3.2 strategy, PRD §7.5. Built-ins have owner_id = NULL.
-- ============================================================================

CREATE TABLE strategy (
    id              uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    owner_id        uuid            REFERENCES users (id) ON DELETE CASCADE,
    name            varchar(100)    NOT NULL,
    description     text,
    type            varchar(16)     NOT NULL CHECK (type IN ('visual', 'python')),
    is_public       boolean         NOT NULL DEFAULT false,
    definition      jsonb           NOT NULL,
    params_schema   jsonb           NOT NULL DEFAULT '{}'::jsonb,
    version         varchar(16)     NOT NULL DEFAULT '0.1.0',
    tags            text[]          NOT NULL DEFAULT '{}',
    star_count      int             NOT NULL DEFAULT 0,
    created_at      timestamptz     NOT NULL DEFAULT now(),
    updated_at      timestamptz     NOT NULL DEFAULT now()
);

CREATE INDEX idx_strategy_owner     ON strategy (owner_id);
CREATE INDEX idx_strategy_public    ON strategy (is_public, updated_at DESC);
CREATE INDEX idx_strategy_tags      ON strategy USING GIN (tags);
CREATE INDEX idx_strategy_recent    ON strategy (updated_at DESC);

CREATE TRIGGER strategy_touch
    BEFORE UPDATE ON strategy
    FOR EACH ROW EXECUTE FUNCTION touch_updated_at();

-- ---------- strategy_star --------------------------------------------------

CREATE TABLE strategy_star (
    user_id     uuid    NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    strategy_id uuid    NOT NULL REFERENCES strategy (id) ON DELETE CASCADE,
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
-- 005: conversations + messages
-- Source: SPEC §3.2, PRD §7.8 + §7.9.
-- ============================================================================

CREATE TABLE conversations (
    id              uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    user_id         uuid            NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    title           varchar(100)    NOT NULL DEFAULT '新会话',
    scene           varchar(16)     NOT NULL
        CHECK (scene IN ('market', 'stock', 'industry', 'free')),
    stock_context   varchar(8)[]    NOT NULL DEFAULT '{}',
    starred         boolean         NOT NULL DEFAULT false,
    created_at      timestamptz     NOT NULL DEFAULT now(),
    updated_at      timestamptz     NOT NULL DEFAULT now()
);

CREATE INDEX idx_conversations_user_updated
    ON conversations (user_id, updated_at DESC);

CREATE TRIGGER conversations_touch
    BEFORE UPDATE ON conversations
    FOR EACH ROW EXECUTE FUNCTION touch_updated_at();

-- ---------- messages -------------------------------------------------------

CREATE TABLE messages (
    id              uuid            PRIMARY KEY DEFAULT uuid_generate_v4(),
    conversation_id uuid            NOT NULL REFERENCES conversations (id) ON DELETE CASCADE,
    role            varchar(16)     NOT NULL
        CHECK (role IN ('user', 'assistant', 'tool', 'system')),
    content         text            NOT NULL DEFAULT '',
    -- "references" is a reserved SQL keyword; quoted here so we keep the
    -- SPEC §3.2 / PRD §7.9 column name without renaming.
    "references"    jsonb           NOT NULL DEFAULT '[]'::jsonb,
    status          varchar(16)     NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'streaming', 'done', 'error')),
    created_at      timestamptz     NOT NULL DEFAULT now()
);

CREATE INDEX idx_messages_conv_created ON messages (conversation_id, created_at);

-- ============================================================================
-- 006: settings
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
    data_source_primary     varchar(32)   NOT NULL DEFAULT 'tickflow',
    data_source_fallback    varchar(32),
    data_source_rate_limit_rpm int,
    risk_acknowledged_at    timestamptz,
    updated_at              timestamptz   NOT NULL DEFAULT now()
);

CREATE TRIGGER settings_touch
    BEFORE UPDATE ON settings
    FOR EACH ROW EXECUTE FUNCTION touch_updated_at();

-- ============================================================================
-- 007: market_snapshots (intraday / daily cache table)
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
-- 008: messages (notification center) + news
-- Source: SPEC §3.3, SPEC §4.10, PRD §7.10 (messages module), §5.8 (news).
--
-- Renamed plan note: SPEC §3.3 bullet 8 is `008_messages_center.sql`,
-- which holds the user-facing notification center. The `messages` table
-- for AI chat conversation history was created in 005. We disambiguate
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