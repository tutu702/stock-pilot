//! Market board (板块) ranking.
//!
//! The upstream publishes the 申万 industry classification as *universes*
//! (`CN_Equity_SW1_*` / `SW2` / `SW3`), each carrying its constituents.
//! This service turns that into the board ranking the market page shows:
//! every board's equal-weighted average change plus its strongest stock.
//!
//! The constituents change rarely, so they are cached in Redis for a day;
//! the ranking itself is cached for a minute — it moves with the quotes.

use redis::AsyncCommands;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;

use crate::adapters::provider::{Dataset, MarketSource};
use crate::error::{AppError, AppResult};
use crate::models::market::{
    nd_change_pct, rank_quotes, turnover_pct_of, Board, Quote, RankItem, RankResponse, SectorItem,
    SectorLeader, SectorResponse, CST, ND_WINDOW,
};
use crate::services::data_source::DataSourceResolver;

/// How long the board constituents stay cached.
const BOARDS_TTL: u64 = 86_400;

/// The cache key for the **local** board classification fallback.
///
/// Separate from the upstream key on purpose — the fallback must not evict
/// (or outlive) the fresh upstream data.
const LOCAL_BOARDS_CACHE_KEY: &str = "market:boards:local";

/// How long a computed ranking stays cached.
const SECTORS_TTL: u64 = 60;

/// Redis 键前缀 —— 从上游解析出来的标的名称。
const INSTRUMENT_NAME_CACHE_PREFIX: &str = "market:instrument_name:";

/// 标的名称缓存一天 —— 名称是静态的, 变一次就是「改了名字」。
const INSTRUMENT_NAME_TTL: u64 = 86_400;

/// Which boards to rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectorKind {
    /// Every board the upstream knows.
    All,
    /// The 申万一级行业.
    Industry,
    /// The concept boards — the upstream has none yet.
    Concept,
}

impl SectorKind {
    /// Parse the `kind` query parameter.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_lowercase().as_str() {
            "all" | "全部" => Some(Self::All),
            "industry" | "行业" => Some(Self::Industry),
            "concept" | "概念" => Some(Self::Concept),
            _ => None,
        }
    }

    /// The wire name of the kind.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Industry => "industry",
            Self::Concept => "concept",
        }
    }

    /// The classification levels the kind covers.
    fn levels(self) -> &'static [&'static str] {
        match self {
            Self::All => &["SW1", "SW2", "SW3"],
            Self::Industry => &["SW1"],
            Self::Concept => &[],
        }
    }
}

/// The board ranking service.
pub struct SectorService<'a> {
    /// 行情源解析器 —— 行业成分与涨跌幅分别按 Dataset 解析。
    pub resolver: &'a DataSourceResolver,
    /// 本地库 —— 上游拿不到行业成分时的兜底(见 [`Self::boards`])。
    pub db: &'a PgPool,
    /// 内存里的标的检索服务 —— 补领涨股名称用(见 [`resolve_names`])。
    pub instruments: &'a crate::services::instruments::InstrumentsService,
}

impl<'a> SectorService<'a> {
    /// Rank the boards by their average change.
    pub async fn ranking(
        &self,
        kind: SectorKind,
        limit: u32,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<SectorResponse> {
        let mut redis = redis;
        let cache_key = format!("market:sectors:{}:{limit}", kind.as_str());

        // 1. The cached ranking.
        if let Some(conn) = redis.as_mut() {
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(&cache_key).await {
                if let Ok(resp) = serde_json::from_str::<SectorResponse>(&json) {
                    return Ok(resp);
                }
            }
        }

        // 2. The boards and their constituents.
        let boards = self.boards(redis.as_deref_mut()).await?;

        // 3. Aggregate the quotes into the ranking.
        let resp = self
            .compute(kind, limit, &boards, redis.as_deref_mut())
            .await?;

        // 4. Cache the ranking.
        if let Some(conn) = redis.as_mut() {
            if let Ok(payload) = serde_json::to_string(&resp) {
                let _: redis::RedisResult<()> = conn.set_ex(&cache_key, payload, SECTORS_TTL).await;
            }
        }
        Ok(resp)
    }

    /// The boards and their constituents — cached for a day.
    ///
    /// 行业成分(申万行业分类)只有 TickFlow 提供。它不可用时(没配
    /// `TICKFLOW_BASE_URL` / 上游挂了 / 该能力没路由到它)退回**本地库**里
    /// 已经同步好的分类(`instrument_profile.board`)—— 分类本身很少变,
    /// 用旧数据算涨幅榜远好过整块面板报「加载失败」。
    pub async fn boards(
        &self,
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<Vec<Board>> {
        let mut redis = redis;
        let cache_key = "market:boards:shenwan";
        if let Some(conn) = redis.as_mut() {
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(&cache_key).await {
                if let Ok(boards) = serde_json::from_str::<Vec<Board>>(&json) {
                    return Ok(boards);
                }
            }
        }

        // 1. 上游。
        let upstream = match self.resolver.resolve(Dataset::Boards).await {
            Some(source) => match source.board_constituents().await {
                Ok(boards) if !boards.is_empty() => Some(boards),
                Ok(_) => None,
                Err(e) => {
                    tracing::warn!(err = %e, "上游行业成分不可用 —— 退回本地分类");
                    None
                }
            },
            None => {
                tracing::warn!("没有数据源能提供行业成分 —— 退回本地分类");
                None
            }
        };
        if let Some(boards) = upstream {
            if let Some(conn) = redis.as_mut() {
                if let Ok(payload) = serde_json::to_string(&boards) {
                    let _: redis::RedisResult<()> =
                        conn.set_ex(cache_key, payload, BOARDS_TTL).await;
                }
            }
            return Ok(boards);
        }

        // 2. 本地库兜底 —— `instrument_profile.board` 是日同步写好的分类。
        //    **另用一个缓存键** —— 别让兜底数据占住上游那个键, 否则上游恢复后
        //    还要等一天才换回来。
        if let Some(conn) = redis.as_mut() {
            if let Ok(Some(json)) = conn.get::<_, Option<String>>(LOCAL_BOARDS_CACHE_KEY).await {
                if let Ok(boards) = serde_json::from_str::<Vec<Board>>(&json) {
                    return Ok(boards);
                }
            }
        }
        let boards = self.local_boards().await?;
        if !boards.is_empty() {
            if let Some(conn) = redis.as_mut() {
                if let Ok(payload) = serde_json::to_string(&boards) {
                    let _: redis::RedisResult<()> = conn
                        .set_ex(LOCAL_BOARDS_CACHE_KEY, payload, BOARDS_TTL)
                        .await;
                }
            }
        }
        Ok(boards)
    }

    /// 本地库里的行业分类 —— 按板块名分组, 成分是**项目符号**。
    ///
    /// 数据库里存的是裸码(`600519`), 而涨跌幅表的键是项目符号(`SH600519`),
    /// 这里必须转 —— 否则 join 全部落空, 板块涨幅榜会空着。
    async fn local_boards(&self) -> AppResult<Vec<Board>> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT code, board FROM instrument_profile WHERE board IS NOT NULL AND board <> ''",
        )
        .fetch_all(self.db)
        .await
        .map_err(|e| AppError::Internal(format!("load local board map: {e}")))?;

        let mut grouped: Vec<(String, Vec<String>)> = Vec::new();
        for (code, board) in rows {
            // 裸码 → 项目符号(`600519` → `SH600519`)。认不出来的行丢掉。
            let Some(symbol) = crate::models::codes::normalize(&code).map(|c| c.symbol) else {
                continue;
            };
            match grouped.iter_mut().find(|(name, _)| *name == board) {
                Some((_, symbols)) => symbols.push(symbol),
                None => grouped.push((board, vec![symbol])),
            }
        }
        Ok(grouped
            .into_iter()
            .map(|(name, symbols)| Board {
                id: format!("local:{name}"),
                name,
                // 本地只存了一级行业 —— 与日同步写入的口径一致。
                level: "SW1".to_string(),
                symbols,
            })
            .collect())
    }

    /// Aggregate the quotes into the board ranking.
    async fn compute(
        &self,
        kind: SectorKind,
        limit: u32,
        boards: &[Board],
        redis: Option<&mut redis::aio::ConnectionManager>,
    ) -> AppResult<SectorResponse> {
        // The change of every stock in the market.
        let source = self.resolver.resolve_required(Dataset::Realtime).await?;
        let changes = source.market_changes().await?;
        // 聚合 —— 与历史路径共用同一份实现(`aggregate_boards`)。
        let mut rows = aggregate_boards(kind, limit, boards, &changes);

        // 领涨股的名字同样可能缺 —— 扶摇的快照不带名称。走同一套解析
        // (维表 → 内存索引 → 上游标的维表)。
        let leader_symbols: Vec<String> = rows
            .iter()
            .filter_map(|r| r.leader.as_ref().map(|l| l.code.clone()))
            .collect();
        if !leader_symbols.is_empty() {
            let names = resolve_names(
                self.db,
                self.instruments,
                self.resolver,
                redis,
                &leader_symbols,
            )
            .await;
            for row in rows.iter_mut() {
                let Some(leader) = row.leader.as_mut() else {
                    continue;
                };
                if !leader.name.trim().is_empty() {
                    continue;
                }
                if let Some(code) = crate::models::codes::normalize(&leader.code) {
                    if let Some(name) = names.get(&code.bare) {
                        leader.name = name.clone();
                    }
                }
            }
        }

        Ok(SectorResponse {
            kind: kind.as_str().to_string(),
            items: rows,
            as_of: chrono::Utc::now().with_timezone(&CST),
        })
    }
}

/// 板块聚合 —— **纯函数**。
///
/// 把「每个标的的涨跌幅」聚成板块涨幅榜: 板块涨跌幅 = 成分**等权平均**,
/// 领涨股 = 涨得最多的那个成分。
///
/// ★ 实时路径(上游快照)与历史路径(本地宽表)共用这一份实现 ——
///   **口径只有一处**, 两者只有数据源不同。
///
/// `changes` 的键是**项目符号**(`SH600519`), 值是 (名称, 涨跌幅)。
/// 名称可能为空(上游快照不带名称) —— 调用方随后补齐。
pub fn aggregate_boards(
    kind: SectorKind,
    limit: u32,
    boards: &[Board],
    changes: &HashMap<String, (String, f64)>,
) -> Vec<SectorItem> {
    let levels = kind.levels();
    // The upstream splits one industry across several universe ids
    // (the same name appears with different sub-codes), so the boards
    // are merged by name first.
    let mut merged: Vec<(String, Vec<String>)> = Vec::new();
    for board in boards.iter().filter(|b| levels.contains(&b.level.as_str())) {
        match merged.iter_mut().find(|(name, _)| *name == board.name) {
            Some((_, symbols)) => symbols.extend(board.symbols.iter().cloned()),
            None => merged.push((board.name.clone(), board.symbols.clone())),
        }
    }

    let mut rows: Vec<SectorItem> = Vec::with_capacity(merged.len());
    for (name, symbols) in merged {
        let mut sum = 0.0f64;
        let mut count = 0u32;
        let mut leader: Option<SectorLeader> = None;
        for symbol in &symbols {
            let Some((name, change_pct)) = changes.get(symbol) else {
                continue;
            };
            sum += change_pct;
            count += 1;
            if leader
                .as_ref()
                .map(|l| change_pct > &l.change_pct)
                .unwrap_or(true)
            {
                leader = Some(SectorLeader {
                    code: symbol.clone(),
                    name: name.clone(),
                    change_pct: *change_pct,
                });
            }
        }
        if count == 0 {
            continue;
        }
        rows.push(SectorItem {
            rank: 0,
            name,
            count,
            change_pct: sum / count as f64,
            leader,
        });
    }

    // The strongest boards first — that is what the page shows.
    rows.sort_by(|a, b| {
        b.change_pct
            .partial_cmp(&a.change_pct)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    rows.truncate(limit as usize);
    for (i, row) in rows.iter_mut().enumerate() {
        row.rank = (i + 1) as u32;
    }
    rows
}

/// 真停牌 —— 没有成交量**且**涨跌幅为 0。
///
/// ★ 口径只有一处: 看板的涨跌家数与复盘的市场宽度用同一把尺子。
///   有涨跌幅浮点误差的标的**保留** —— 它当天确实交易过。
pub fn is_suspended(volume: Option<i64>, change_pct: Option<f64>) -> bool {
    volume.unwrap_or(0) == 0 && change_pct.unwrap_or(0.0) == 0.0
}

/// 给榜单补上缺失的股票名称。
///
/// 扶摇的**快照通常不带名称** —— 参考实现也是这么处理的(「快照无名称, 由下游
/// 维表关联」)。所以切成 fuyao 之后, 涨跌幅榜的「名称」列会是空的。
///
/// 四处来源, 依次兜底:
///   ⓿ Redis 里上次解析出来的名字(1 天)—— 别反复问上游;
///   ① `instrument_profile` —— 日同步写的维表(TickFlow 的标的维表写在这);
///   ② `stock_basic` —— 老维表, 有人工/历史数据时也有名字;
///   ③ 内存里的标的检索服务 —— 启动时从 `stock_basic` 装载。
///   ④ **上游标的维表** —— 维表同步那一批失败、或标的是**新上市**的,
///      本地维表根本没有它, 但上游的标的维表可能知道。
///
/// 补不到就留着空(**不编名字**)。
///
/// 榜单的 `code` 是项目符号(`SH600519`), 维表存的是裸码(`600519`) ——
/// 查表前先转一遍, 否则一条都匹配不上。
pub async fn fill_missing_names(
    db: &PgPool,
    instruments: &crate::services::instruments::InstrumentsService,
    resolver: &DataSourceResolver,
    redis: Option<&mut redis::aio::ConnectionManager>,
    items: &mut [RankItem],
) {
    let symbols: Vec<String> = items
        .iter()
        .filter(|i| i.name.trim().is_empty())
        .map(|i| i.code.clone())
        .collect();
    if symbols.is_empty() {
        return;
    }
    let map = resolve_names(db, instruments, resolver, redis, &symbols).await;
    for item in items.iter_mut() {
        if !item.name.trim().is_empty() {
            continue;
        }
        if let Some(code) = crate::models::codes::normalize(&item.code) {
            if let Some(name) = map.get(&code.bare) {
                item.name = name.clone();
            }
        }
    }
}

/// 解析一组标的的名称 —— **裸码 → 名称**。
///
/// 四处来源, 依次兜底:
///   ⓿ Redis 缓存(1 天)—— 上游解析出来的名字别反复问;
///   ① `instrument_profile` —— 日同步写的维表;
///   ② `stock_basic` —— 老维表;
///   ③ 内存里的标的检索服务 —— 启动时从 `stock_basic` 装载;
///   ④ **上游标的维表** —— 标的是新上市的、或同步那一批失败时, 本地维表
///      根本没有它, 只有上游知道。
///
/// 补不到就不给(调用方留空, **不编名字**)。
pub async fn resolve_names(
    db: &PgPool,
    instruments: &crate::services::instruments::InstrumentsService,
    resolver: &DataSourceResolver,
    redis: Option<&mut redis::aio::ConnectionManager>,
    symbols: &[String],
) -> std::collections::HashMap<String, String> {
    let mut map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut redis = redis;

    // 项目符号(SH600519) → 裸码(600519)—— 维表存的是裸码。
    let bare: Vec<String> = symbols
        .iter()
        .filter_map(|s| crate::models::codes::normalize(s).map(|c| c.bare))
        .collect();
    if bare.is_empty() {
        return map;
    }

    // ⓿ Redis 缓存 —— 上游解析出来的名字存一天, 别每 30 秒问一次上游。
    if let Some(conn) = redis.as_mut() {
        for code in &bare {
            let key = format!("{}{}", INSTRUMENT_NAME_CACHE_PREFIX, code);
            if let Ok(Some(name)) = conn.get::<_, Option<String>>(&key).await {
                if !name.trim().is_empty() {
                    map.insert(code.clone(), name);
                }
            }
        }
    }

    // ① + ②: 两张维表合起来查一次(只查还没补上的)。
    let missing: Vec<String> = bare
        .iter()
        .filter(|c| !map.contains_key(*c))
        .cloned()
        .collect();
    if !missing.is_empty() {
        match sqlx::query_as::<_, (String, String)>(
            "SELECT code, name FROM instrument_profile
             WHERE code::text = ANY($1::text[]) AND name IS NOT NULL AND name <> ''
             UNION ALL
             SELECT code, name FROM stock_basic
             WHERE code::text = ANY($1::text[]) AND name IS NOT NULL AND name <> ''",
        )
        .bind(&missing)
        .fetch_all(db)
        .await
        {
            Ok(rows) => {
                for (code, name) in rows {
                    map.entry(code).or_insert(name);
                }
            }
            Err(e) => tracing::warn!(err = %e, "补榜单股票名失败 —— 名称留空"),
        }
    }

    // ③ 内存里的标的检索服务(stock_basic 的启动期快照)。
    for code in &bare {
        if map.contains_key(code) {
            continue;
        }
        if let Some(hit) = instruments
            .by_code
            .get(code)
            .and_then(|idx| instruments.all.get(*idx))
        {
            if !hit.name.trim().is_empty() {
                map.insert(code.clone(), hit.name.clone());
            }
        }
    }

    // ④ 维表里还是没有 → 问上游的标的维表。
    //
    // ★ 新上市的标的本地维表里根本没有(同步时上游还没它), 同步那一批失败
    //   的也会整块缺失 —— 这两种都只能问上游。批量失败时逐只再试一次:
    //   上游可能因为「不认其中一只」把整批都拒了。
    let still: Vec<String> = bare
        .iter()
        .filter(|c| !map.contains_key(*c))
        .cloned()
        .collect();
    if !still.is_empty() {
        let instruments_source = resolver.resolve(Dataset::Instruments).await;
        if let Some(source) = instruments_source.as_ref() {
            match source.instruments_batch(&still).await {
                Ok(infos) => {
                    for info in infos {
                        if !info.name.trim().is_empty() {
                            map.entry(info.code.clone()).or_insert(info.name.clone());
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(err = %e, count = still.len(), "上游标的维表批量取名失败 —— 逐只重试");
                    for code in &still {
                        if let Ok(infos) =
                            source.instruments_batch(std::slice::from_ref(code)).await
                        {
                            for info in infos {
                                if !info.name.trim().is_empty() {
                                    map.entry(info.code.clone()).or_insert(info.name.clone());
                                }
                            }
                        }
                    }
                }
            }
        }

        // ④b 还没补上 → 再问**实时行情源**。
        //
        // ★ 切到扶摇时, 标的维表(TickFlow)是静态的 —— 新上市的标的它还不
        //   知道; 而扶摇的估值快照是**按代码查**的实时接口, 它知道。
        //   同一个源不查两遍。
        let still: Vec<String> = still
            .iter()
            .filter(|c| !map.contains_key(*c))
            .cloned()
            .collect();
        if !still.is_empty() {
            if let Some(source) = resolver.resolve(Dataset::Realtime).await {
                let same = instruments_source
                    .as_ref()
                    .map(|s| s.name() == source.name())
                    .unwrap_or(false);
                if !same {
                    match source.instruments_batch(&still).await {
                        Ok(infos) => {
                            for info in infos {
                                if !info.name.trim().is_empty() {
                                    map.entry(info.code.clone()).or_insert(info.name.clone());
                                }
                            }
                        }
                        Err(e) => {
                            tracing::warn!(err = %e, count = still.len(), "实时行情源取名失败 —— 名称留空");
                        }
                    }
                }
            }
        }
    }

    // 把新解析出来的名字记进 Redis(1 天)。
    if let Some(conn) = redis.as_mut() {
        for code in &still {
            if let Some(name) = map.get(code) {
                let key = format!("{}{}", INSTRUMENT_NAME_CACHE_PREFIX, code);
                let _: redis::RedisResult<()> =
                    conn.set_ex(&key, name.clone(), INSTRUMENT_NAME_TTL).await;
            }
        }
    }
    map
}

// ============================================================================
// 股票榜单 —— 涨幅 / 跌幅 / 成交额 / 换手率
// ============================================================================

/// 榜单 —— 全市场报价按指定口径排序, 取前 `limit` 条。
///
/// ★ 排序口径只有一套(`models::market::rank_quotes`), 适配器与服务层共用 ——
///   两个适配器各写一份排序, 迟早会漂移(涨跌幅榜与跌幅榜共用同一份数据)。
///
/// 本服务另外补两列**本地才能算**的派生数据:
///
/// | 列 | 口径 | 数据来源 |
/// |---|---|---|
/// | `turnover_pct` | 成交量(手) ÷ 流通股本 | `instrument_profile.float_shares` |
/// | `change_pct_nd` | 最新价 ÷ N 个交易日前收盘价 − 1 | `daily_bars` |
///
/// 扶摇的快照既不带换手率也不带股本 —— 换手率由本地流通股本推导;
/// 股本缺失时**留空**, 界面显示 `—`, 不编数。
pub async fn ranking(
    source: &Arc<dyn MarketSource>,
    rank_type: &str,
    limit: u32,
    db: &PgPool,
) -> AppResult<RankResponse> {
    // 1. 全市场报价 —— 排序在这里做, 不依赖上游返回的行序。
    let mut quotes = source.universe_quotes().await?;

    // 2. 换手率: 上游给了就用上游的, 没给就用本地流通股本推导。
    let float_shares = load_float_shares(db).await;
    apply_turnover_pct(&mut quotes, &float_shares);

    // 3. 排序取前 N —— 排序键缺失的标的已被 `rank_quotes` 剔除。
    let mut items = rank_quotes(&quotes, rank_type, limit);

    // 4. N 日涨跌幅 —— 只算榜上有名的这几只, 一次查询搞定。
    let bases = load_base_closes(db, &items).await;
    apply_nd_change(&mut items, &bases);

    Ok(RankResponse {
        rank_type: match rank_type {
            "gainers" | "losers" | "amount" | "volume" | "turnover" => rank_type.to_string(),
            _ => "gainers".to_string(),
        },
        items,
        as_of: chrono::Utc::now().with_timezone(&CST),
        nd_window: ND_WINDOW,
    })
}

/// 补换手率 —— 上游没给时按本地流通股本推导。**纯函数**。
///
/// 口径与参考实现一致: `换手率 = 成交量(手) × 10000 / 流通股本(股)`。
/// 股本缺失时**留空** —— 界面显示 `—`, 不拿总股本或估算值糊弄。
pub fn apply_turnover_pct(quotes: &mut [Quote], float_shares: &HashMap<String, f64>) {
    for quote in quotes.iter_mut() {
        if quote.turnover_pct.is_none() {
            quote.turnover_pct = bare_of(&quote.code)
                .and_then(|bare| float_shares.get(&bare).copied())
                .and_then(|shares| turnover_pct_of(quote.volume, Some(shares)));
        }
    }
}

/// 补 N 日涨跌幅 —— 基准是 N 个交易日前的收盘价。**纯函数**。
pub fn apply_nd_change(items: &mut [RankItem], bases: &HashMap<String, f64>) {
    for item in items.iter_mut() {
        let base = bare_of(&item.code).and_then(|bare| bases.get(&bare).copied());
        item.change_pct_nd = nd_change_pct(item.price, base);
    }
}

/// 项目符号(`SH600519`) → 裸码(`600519`)。
fn bare_of(code: &str) -> Option<String> {
    crate::models::codes::normalize(code).map(|c| c.bare)
}

/// 本地维表里的流通股本(股) —— 换手率的分母。
///
/// 查不到就返回空表: 换手率那一列显示 `—`, 而不是拿总股本糊弄。
async fn load_float_shares(db: &PgPool) -> HashMap<String, f64> {
    match sqlx::query_as::<_, (String, f64)>(
        "SELECT code, float_shares::float8 FROM instrument_profile
         WHERE float_shares IS NOT NULL AND float_shares > 0",
    )
    .fetch_all(db)
    .await
    {
        Ok(rows) => rows.into_iter().collect(),
        Err(e) => {
            tracing::warn!(err = %e, "读取流通股本失败 —— 换手率留空");
            HashMap::new()
        }
    }
}

/// 每只标的 N 个交易日前的收盘价 —— N 日涨跌幅的基准。
///
/// 取**倒数第 N 根**日线(`ROW_NUMBER` 从新到旧排, 取 `rn = N`):
/// 倒数第 1 根是最近一个已收盘交易日, 所以倒数第 N 根就是 N 个交易日前。
async fn load_base_closes(db: &PgPool, items: &[RankItem]) -> HashMap<String, f64> {
    let codes: Vec<String> = items.iter().filter_map(|i| bare_of(&i.code)).collect();
    if codes.is_empty() {
        return HashMap::new();
    }
    let window = ND_WINDOW as i64;
    match sqlx::query_as::<_, (String, f64)>(
        "SELECT code, close::float8 FROM (
            SELECT code, close,
                   ROW_NUMBER() OVER (PARTITION BY code ORDER BY trade_date DESC) AS rn
            FROM daily_bars WHERE code = ANY($1)
         ) t WHERE t.rn = $2 AND t.close IS NOT NULL AND t.close > 0",
    )
    .bind(&codes)
    .bind(window)
    .fetch_all(db)
    .await
    {
        Ok(rows) => rows.into_iter().collect(),
        Err(e) => {
            tracing::warn!(err = %e, "读取 N 日前收盘价失败 —— N 日涨跌幅留空");
            HashMap::new()
        }
    }
}

/// 每只标的 N 个交易日前的收盘价 —— **截至指定交易日**。
///
/// 与 [`load_base_closes`] 同一把尺子, 只是多了一个日期上界:
/// 历史视图的「N 日涨跌幅」要相对**那一天**算, 不是相对今天。
///
/// 取**倒数第 N 根**日线(`ROW_NUMBER` 从新到旧排, 取 `rn = N`):
/// 倒数第 1 根是那一天本身, 所以倒数第 N 根就是 N 个交易日前。
pub async fn load_base_closes_at(
    db: &PgPool,
    items: &[RankItem],
    day: chrono::NaiveDate,
) -> HashMap<String, f64> {
    let codes: Vec<String> = items.iter().filter_map(|i| bare_of(&i.code)).collect();
    if codes.is_empty() {
        return HashMap::new();
    }
    let window = ND_WINDOW as i64;
    match sqlx::query_as::<_, (String, f64)>(
        "SELECT code, close::float8 FROM (
            SELECT code, close,
                   ROW_NUMBER() OVER (PARTITION BY code ORDER BY trade_date DESC) AS rn
            FROM daily_bars WHERE code = ANY($1) AND trade_date <= $2
         ) t WHERE t.rn = $3 AND t.close IS NOT NULL AND t.close > 0",
    )
    .bind(&codes)
    .bind(day)
    .bind(window)
    .fetch_all(db)
    .await
    {
        Ok(rows) => rows.into_iter().collect(),
        Err(e) => {
            tracing::warn!(err = %e, "读取 N 日前收盘价失败 —— N 日涨跌幅留空");
            HashMap::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_parses_both_spellings() {
        assert_eq!(SectorKind::parse("all"), Some(SectorKind::All));
        assert_eq!(SectorKind::parse("全部"), Some(SectorKind::All));
        assert_eq!(SectorKind::parse("industry"), Some(SectorKind::Industry));
        assert_eq!(SectorKind::parse("行业"), Some(SectorKind::Industry));
        assert_eq!(SectorKind::parse("concept"), Some(SectorKind::Concept));
        assert_eq!(SectorKind::parse("nope"), None);
    }

    #[test]
    fn industry_covers_the_first_shenwan_level() {
        assert_eq!(SectorKind::Industry.levels(), &["SW1"]);
        assert_eq!(SectorKind::All.levels(), &["SW1", "SW2", "SW3"]);
        assert!(SectorKind::Concept.levels().is_empty());
    }

    fn quote(code: &str, volume: i64, turnover: Option<f64>) -> crate::models::market::Quote {
        crate::models::market::Quote {
            code: code.to_string(),
            name: String::new(),
            price: 10.0,
            change: 0.0,
            change_pct: 1.0,
            open: 10.0,
            prev_close: 10.0,
            high: 10.0,
            low: 10.0,
            volume,
            amount: 1_000.0,
            turnover_pct: turnover,
            pe_ttm: None,
            pb: None,
            timestamp: chrono::Utc::now().with_timezone(&CST),
        }
    }

    #[test]
    fn the_turnover_rate_comes_from_the_local_float_shares() {
        let mut quotes = vec![
            // 1000 手 / 1000 万股 ⇒ 1%。
            quote("SZ000001", 1000, None),
            // 上游自己给了换手率 —— **不改**。
            quote("SZ000002", 1000, Some(9.9)),
            // 本地没有流通股本 —— 留空。
            quote("SZ000003", 1000, None),
        ];
        let mut shares = HashMap::new();
        shares.insert("000001".to_string(), 10_000_000.0);
        shares.insert("000002".to_string(), 10_000_000.0);

        apply_turnover_pct(&mut quotes, &shares);
        let pct = quotes[0].turnover_pct.expect("turnover");
        assert!((pct - 1.0).abs() < 1e-9);
        assert_eq!(quotes[1].turnover_pct, Some(9.9));
        assert_eq!(quotes[2].turnover_pct, None, "没有流通股本就不编数");
    }

    #[test]
    fn the_n_day_change_uses_the_base_close_of_the_board_rows() {
        let mut items = vec![RankItem {
            rank: 1,
            code: "SZ000001".to_string(),
            name: String::new(),
            price: 11.0,
            change_pct: 1.0,
            amount: 0.0,
            volume: 0,
            turnover_pct: None,
            change_pct_nd: None,
            sparkline: Vec::new(),
        }];
        let mut bases = HashMap::new();
        bases.insert("000001".to_string(), 10.0);

        apply_nd_change(&mut items, &bases);
        let pct = items[0].change_pct_nd.expect("nd change");
        assert!((pct - 10.0).abs() < 1e-9);

        // 基准缺失 —— 留空。
        let mut items = vec![RankItem {
            rank: 1,
            code: "SZ000002".to_string(),
            name: String::new(),
            price: 11.0,
            change_pct: 1.0,
            amount: 0.0,
            volume: 0,
            turnover_pct: None,
            change_pct_nd: None,
            sparkline: Vec::new(),
        }];
        apply_nd_change(&mut items, &HashMap::new());
        assert_eq!(items[0].change_pct_nd, None);
    }

    /// 只实现「标的维表」的桩源 —— 其余方法一律不可达。
    struct NameSource {
        /// 认识这些裸码 → 给出这些名字。
        known: Vec<(String, String)>,
        /// 批量调用整体失败(模拟「混了一只不认识的就把整批拒了」)。
        batch_fails: bool,
    }

    #[async_trait::async_trait]
    impl MarketSource for NameSource {
        fn name(&self) -> &'static str {
            "tickflow"
        }
        fn supports(&self, dataset: Dataset) -> bool {
            dataset == Dataset::Instruments
        }
        async fn instruments_batch(
            &self,
            symbols: &[String],
        ) -> AppResult<Vec<crate::models::market::InstrumentInfo>> {
            if self.batch_fails && symbols.len() > 1 {
                return Err(AppError::UpstreamTickflow);
            }
            Ok(symbols
                .iter()
                .filter_map(|s| {
                    self.known
                        .iter()
                        .find(|(code, _)| code == s)
                        .map(|(code, name)| crate::models::market::InstrumentInfo {
                            code: code.clone(),
                            name: name.clone(),
                            asset_type: "stock".to_string(),
                            total_shares: None,
                            float_shares: None,
                            listing_date: None,
                        })
                })
                .collect())
        }
        async fn status(&self) -> AppResult<crate::models::market::MarketStatus> {
            unreachable!()
        }
        async fn snapshot(&self, _top_n: u32) -> AppResult<Vec<Quote>> {
            unreachable!()
        }
        async fn quote(&self, _code: &str) -> AppResult<Quote> {
            unreachable!()
        }
        async fn quotes_batch(&self, _symbols: &[String]) -> AppResult<Vec<Quote>> {
            unreachable!()
        }
        async fn kline(
            &self,
            _code: &str,
            _period: &str,
            _from: Option<&str>,
            _to: Option<&str>,
        ) -> AppResult<crate::models::market::KlineResponse> {
            unreachable!()
        }
        async fn intraday(
            &self,
            _code: &str,
        ) -> AppResult<Vec<crate::models::market::IntradayPoint>> {
            unreachable!()
        }
        async fn financials(&self, _code: &str) -> AppResult<crate::models::market::Financials> {
            unreachable!()
        }
        async fn indices(&self) -> AppResult<Vec<crate::models::market::IndexQuote>> {
            unreachable!()
        }
        async fn stats(&self) -> AppResult<crate::models::market::MarketStats> {
            unreachable!()
        }
        async fn rank(&self, _rank_type: &str, _limit: u32) -> AppResult<RankResponse> {
            unreachable!()
        }
    }

    fn empty_instruments() -> crate::services::instruments::InstrumentsService {
        crate::services::instruments::InstrumentsService {
            all: Vec::new(),
            pinyin_index: HashMap::new(),
            by_symbol: HashMap::new(),
            by_code: HashMap::new(),
        }
    }

    /// 本地维表没有的名字 → 向上游的标的维表要。
    ///
    /// ★ 新上市的标的本地维表里根本没有它(同步时上游还没它), 同步那一批
    ///   失败的也会整块缺失 —— 这两种都只能问上游。
    #[tokio::test]
    async fn a_name_missing_from_the_local_tables_comes_from_the_upstream() {
        let resolver = crate::services::data_source::resolver_for_test(Arc::new(NameSource {
            known: vec![("920319".to_string(), "北交新股".to_string())],
            batch_fails: false,
        }))
        .await;
        let names = resolve_names(
            &crate::state::dummy_pool(),
            &empty_instruments(),
            &resolver,
            None,
            &["BJ920319".to_string()],
        )
        .await;
        assert_eq!(names.get("920319").map(String::as_str), Some("北交新股"));
    }

    /// 上游把整批拒了(混了不认识的代码)→ 逐只重试仍能取到名字。
    #[tokio::test]
    async fn a_rejected_batch_falls_back_to_one_code_at_a_time() {
        let resolver = crate::services::data_source::resolver_for_test(Arc::new(NameSource {
            known: vec![("920319".to_string(), "北交新股".to_string())],
            batch_fails: true,
        }))
        .await;
        let names = resolve_names(
            &crate::state::dummy_pool(),
            &empty_instruments(),
            &resolver,
            None,
            &["BJ920319".to_string(), "BJ920320".to_string()],
        )
        .await;
        assert_eq!(names.get("920319").map(String::as_str), Some("北交新股"));
    }
}
