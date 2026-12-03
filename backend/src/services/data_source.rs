//! 数据源路由解析与凭据管理。
//!
//! 这是「数据源插件机制」的服务层:
//!
//! * [`DataSourceResolver`] —— 按 Dataset 解析当前生效的源。
//!   解析顺序: 路由表偏好 → 源必须已注册**且**声明支持该数据集 → 否则回退默认源
//!   `tickflow`。**非法偏好值永不抛错**, 恒回退并记 warning —— 路由稳定性优先。
//! * 凭据 —— `data_source_credential` 表(AES-256-GCM 加密)优先于环境变量。
//! * 能力矩阵 —— 设置页一次拉全「能力 × 源 × 当前路由」。
//!
//! 路由键是 `Dataset` 的 snake_case id(与表主键、矩阵 id、`PUT /routes` body 键同名),
//! 没有第二套 field 概念。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use sqlx::PgPool;
use tokio::sync::{Mutex, RwLock};

use crate::adapters::provider::{Dataset, MarketSource, ProviderManifest};
use crate::adapters::registry::ProviderRegistry;
use crate::config::AppConfig;
use crate::error::{AppError, AppResult};
use crate::state::AppState;

/// 默认源 —— 所有能力的兜底。
pub const DEFAULT_PROVIDER: &str = "tickflow";

/// 能力视图 —— 展示层的语义分档。
///
/// 能力名与顺序沿用参考实现的能力注册表(`tick-stock-panel` 的
/// `backend/app/data_providers/capabilities.py`), 路由键也用同一套 id。
///
/// 每个能力绑定一个或多个 [`Dataset`]: **数据集是路由粒度, 能力是展示与
/// 路由的单位** —— 点一次候选源 = 把这个能力下的所有 Dataset 一起路由过去。
/// 绑定空数组 = 本项目未接入该能力, 展示为「能力不可用」。
///
/// 展示名分两套: [`CapabilitySpec::label`] 是**两字简称**(芯片与卡片标题
/// 只放得下两个字), [`CapabilitySpec::full_label`] 是**完整名称**
/// (详情卡的能力清单有整行空间, 用简称会让人对不上号)。
pub struct CapabilitySpec {
    /// 能力 id —— 路由键(矩阵的 `id`、`PUT /routes` 的 body 键、
    /// `data_source_route` 表主键四处同名同值)。
    pub id: &'static str,
    /// 展示名(两字简称)。
    pub label: &'static str,
    /// 完整名称。
    pub full_label: &'static str,
    /// 一句话说明。
    pub desc: &'static str,
    /// 该能力覆盖的数据集。
    pub datasets: &'static [Dataset],
}

/// 能力注册表 —— 顺序即设置页的卡片顺序。
pub const CAPABILITIES: &[CapabilitySpec] = &[
    CapabilitySpec {
        id: "daily",
        label: "日K",
        full_label: "日K",
        desc: "历史K线与实时覆写",
        // 落库日K —— 策略引擎与指标的数据底座(前端 K 线含周/月, 只有 TickFlow 能给)。
        datasets: &[Dataset::DailyBars],
    },
    CapabilitySpec {
        id: "adj_factor",
        label: "除权",
        full_label: "除权因子",
        desc: "前复权计算基准",
        datasets: &[Dataset::AdjFactor],
    },
    CapabilitySpec {
        id: "realtime",
        label: "实时",
        full_label: "实时行情",
        desc: "全市场实时快照",
        // 指数行情是全市场快照的子集; 市场统计(涨跌家数/涨停/成交额)与
        // 涨跌幅榜都是**同一份快照的聚合视图** —— 跟着实时行情一起切,
        // 否则用户切了实时行情源, 看板上的统计与榜单却还挂在旧源上,
        // 两边数字对不上(而且这两个数据集不在任何能力里, 用户根本改不了)。
        datasets: &[
            Dataset::Realtime,
            Dataset::Indices,
            Dataset::Stats,
            Dataset::Rank,
        ],
    },
    CapabilitySpec {
        id: "minute",
        label: "分钟",
        full_label: "分钟K",
        desc: "分时图与分钟回测",
        datasets: &[Dataset::Intraday],
    },
    CapabilitySpec {
        id: "depth5",
        label: "盘口",
        full_label: "五档盘口",
        desc: "连板梯队封单与盘口深度",
        // 本项目没有盘口概念 —— 恒为「能力不可用」。
        datasets: &[],
    },
    CapabilitySpec {
        id: "financial",
        label: "财务",
        full_label: "财务数据",
        desc: "财务指标与三大报表",
        datasets: &[Dataset::Financials],
    },
    CapabilitySpec {
        id: "full_minute",
        label: "全量",
        full_label: "全量分钟",
        desc: "盘中全市场当日分钟落盘 (冷启动全天 + 标的池增量)",
        // 本项目没有全市场分钟落盘 —— 恒为「能力不可用」。
        datasets: &[],
    },
];

/// 能力 id → 能力定义。
pub fn capability_spec(id: &str) -> Option<&'static CapabilitySpec> {
    CAPABILITIES.iter().find(|c| c.id == id)
}

/// 数据集 → 它所属的能力。
///
/// `None` = 该数据集不属于任何能力(如仅 TickFlow 独占的前端日K / 市场统计 /
/// 涨跌幅榜 / 行业成分 / 标的维表) —— 它们恒走默认源。
pub fn capability_of(dataset: Dataset) -> Option<&'static CapabilitySpec> {
    CAPABILITIES.iter().find(|c| c.datasets.contains(&dataset))
}

/// 路由表的进程内缓存有效期。
///
/// 路由表最多 10 行、单行主键查询, Redis 缓存收益为零, 反而引入
/// 「写时删失败 → 路由卡住」的新失败模式。进程内快照 + TTL 兜底即可:
/// 本实例写路由后立即生效, 其它副本最多滞后一个 TTL。
const ROUTE_CACHE_TTL: Duration = Duration::from_secs(30);

/// 设置页的源卡片。
#[derive(Debug, Clone, Serialize)]
pub struct ProviderInfo {
    pub name: String,
    pub display_name: String,
    pub datasets: Vec<String>,
    /// 源类别 —— `builtin`(内置) / `plugin`(第三方)。
    pub kind: String,
    /// 源当前是否可用(依赖/凭据就绪)。
    pub available: bool,
    /// 不可用的原因(供 UI 展示)。
    pub status: String,
    pub api_key_env: Option<String>,
    /// 生效 Key 的脱敏串 —— 完整 Key 永不出后端。
    pub api_key_masked: Option<String>,
    pub homepage: Option<String>,
    pub description: String,
    pub install_hint: String,
    pub billing: Option<String>,
}

/// 能力矩阵里的一个候选源。
#[derive(Debug, Clone, Serialize)]
pub struct CandidateInfo {
    pub name: String,
    pub display: String,
    /// `builtin` / `plugin`。
    pub kind: String,
    pub available: bool,
    pub status: String,
    pub note: Option<String>,
}

/// 能力矩阵的一行 —— 一个数据集的路由视图。
#[derive(Debug, Clone, Serialize)]
pub struct CapabilityInfo {
    /// 路由键(能力 id —— 与 `PUT /routes` 的 body 键、
    /// `data_source_route` 表主键同名同值)。
    pub id: String,
    /// 两字简称 —— 芯片与卡片标题用。
    pub label: String,
    /// 完整名称 —— 详情卡的能力清单用。
    pub full_label: String,
    pub desc: String,
    /// 该能力覆盖的数据集 —— 前端据此判断「某个源提供这项能力吗」。
    pub datasets: Vec<String>,
    pub default: String,
    /// 生效源当前能否真正提供该能力 —— **全局唯一的门禁口径**。
    pub usable: bool,
    /// 当前偏好值(原样)。
    pub current: String,
    pub current_display: String,
    /// 当前生效源(独立路由, current 即生效)。
    pub effective: String,
    pub effective_display: String,
    /// 当前确实能提供该能力的源。
    pub candidates: Vec<CandidateInfo>,
    /// 声明了该能力但当前不可用的源(前端置灰, 带原因)。
    pub pending: Vec<CandidateInfo>,
}

/// 能力矩阵整体。
#[derive(Debug, Clone, Serialize)]
pub struct CapabilityMatrix {
    pub capabilities: Vec<CapabilityInfo>,
}

/// 数据源路由解析器。
pub struct DataSourceResolver {
    registry: Arc<ProviderRegistry>,
    db: PgPool,
    config: AppConfig,
    /// 能力 id → provider name。
    routes: RwLock<HashMap<String, String>>,
    loaded_at: Mutex<Option<Instant>>,
}

impl DataSourceResolver {
    /// 建解析器。
    pub fn new(registry: Arc<ProviderRegistry>, db: PgPool, config: AppConfig) -> Self {
        Self {
            registry,
            db,
            config,
            routes: RwLock::new(HashMap::new()),
            loaded_at: Mutex::new(None),
        }
    }

    /// 注册表(设置页与重载用)。
    pub fn registry(&self) -> &Arc<ProviderRegistry> {
        &self.registry
    }

    /// 读取路由表 —— 幂等, 失败只记日志(沿用现网不可用时的降级语义)。
    pub async fn reload_routes(&self) {
        let rows: Result<Vec<(String, String)>, sqlx::Error> =
            sqlx::query_as("SELECT capability, provider FROM data_source_route")
                .fetch_all(&self.db)
                .await;

        match rows {
            Ok(rows) => {
                let mut map = HashMap::new();
                for (capability, provider) in rows {
                    // 只认**已知能力 id** —— 表是旧库改名过来的, 里面可能还
                    // 躺着 `daily_bars` / `indices` 这类 Dataset id 的残留行。
                    // 它们永远匹配不上任何能力, 留着只会污染快照。
                    if capability_spec(&capability).is_none() {
                        tracing::debug!(
                            capability = %capability,
                            "忽略未知能力 id 的路由行(旧库改名残留?)"
                        );
                        continue;
                    }
                    map.insert(capability, provider);
                }
                *self.routes.write().await = map;
                *self.loaded_at.lock().await = Some(Instant::now());
            }
            Err(e) => {
                // 表不存在(老库未打补丁)或连不上 —— 保留旧快照, 路由恒回退默认源。
                tracing::warn!(err = %e, "读取数据源路由表失败, 暂用上次快照");
            }
        }
    }

    /// 路由快照是否过期。
    async fn routes_stale(&self) -> bool {
        match *self.loaded_at.lock().await {
            None => true,
            Some(at) => at.elapsed() >= ROUTE_CACHE_TTL,
        }
    }

    /// 解析某个数据集当前生效的源。
    ///
    /// 返回 `None` 表示「没有任何源能提供该能力」—— 调用方按
    /// 「该能力不可用」处理(前端提示去设置数据源), **不跨源回退**。
    pub async fn resolve(&self, dataset: Dataset) -> Option<Arc<dyn MarketSource>> {
        if self.routes_stale().await {
            self.reload_routes().await;
        }
        let routes = self.routes.read().await.clone();
        // 路由键是**能力 id** —— 数据集通过所属能力找到自己的路由偏好。
        // 不属于任何能力的数据集(仅 TickFlow 独占的那几个)恒走默认源。
        let preferred = capability_of(dataset).and_then(|c| routes.get(c.id).cloned());

        // 1) 偏好值: 必须已注册且声明支持该数据集。
        if let Some(name) = preferred {
            if let Some(p) = self.registry.get(&name).await {
                if p.supports(dataset) {
                    return Some(p);
                }
                tracing::warn!(
                    dataset = dataset.id(),
                    provider = %name,
                    "路由到的源不支持该数据集, 回退默认源"
                );
            } else {
                tracing::warn!(
                    dataset = dataset.id(),
                    provider = %name,
                    "路由到的源未注册, 回退默认源"
                );
            }
        }

        // 2) 默认源兜底。
        match self.registry.get(DEFAULT_PROVIDER).await {
            Some(p) if p.supports(dataset) => Some(p),
            _ => None,
        }
    }

    /// 解析生效源, 解析不到就报错(调用点必须有源可用)。
    pub async fn resolve_required(&self, dataset: Dataset) -> AppResult<Arc<dyn MarketSource>> {
        self.resolve(dataset).await.ok_or_else(|| {
            AppError::DataSourceUnsupported(format!("没有数据源能提供 {} 能力", dataset.label()))
        })
    }

    /// 当前生效源的名字(设置页 / 状态接口用)。
    pub async fn effective_name(&self, dataset: Dataset) -> String {
        match self.resolve(dataset).await {
            Some(p) => p.name().to_string(),
            None => "none".to_string(),
        }
    }

    /// 写路由表(整表覆盖 —— 一次 PUT 带全量 map)。
    ///
    /// 非法源名不报错, 按「回退默认源」处理并回显回退后的值;
    /// 未知的**能力 id** 报错(那是拼写错误, 必须让用户看见)。
    ///
    /// 返回**能力 id → 生效源名**的映射 —— 与请求 body 同一套键,
    /// 前端拿回显直接就能用。
    pub async fn set_routes(
        &self,
        map: &HashMap<String, String>,
    ) -> AppResult<HashMap<String, String>> {
        for key in map.keys() {
            if capability_spec(key).is_none() {
                return Err(AppError::ValidationRequired);
            }
        }

        let mut tx = self
            .db
            .begin()
            .await
            .map_err(|e| AppError::Internal(format!("data source routes begin: {e}")))?;
        // 整表覆盖: 先清空再写 —— 只 upsert 不删的话, 表里会留下本次提交
        // 之外的能力行(以及旧库改名残留的 Dataset id 行), 路由表就不再是
        // 「前端发什么就是什么」。表只有 7 行, 全量重写最省心。
        sqlx::query("DELETE FROM data_source_route")
            .execute(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(format!("data source routes clear: {e}")))?;
        for (capability, provider) in map {
            sqlx::query(
                "INSERT INTO data_source_route (capability, provider, updated_at)
                 VALUES ($1, $2, now())
                 ON CONFLICT (capability) DO UPDATE SET
                    provider = EXCLUDED.provider,
                    updated_at = now()",
            )
            .bind(capability)
            .bind(provider)
            .execute(&mut *tx)
            .await
            .map_err(|e| AppError::Internal(format!("data source route upsert: {e}")))?;
        }
        tx.commit()
            .await
            .map_err(|e| AppError::Internal(format!("data source routes commit: {e}")))?;

        self.reload_routes().await;
        Ok(self.effective_capability_map().await)
    }

    /// 当前生效路由(逐个**能力**解析后的结果)—— 键是能力 id。
    ///
    /// 一个能力可以绑多个数据集(如 `realtime` 绑 `realtime` + `indices`),
    /// 路由按能力走, 所以它们必然解析到同一个源 —— 取第一个数据集即可。
    pub async fn effective_capability_map(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for spec in CAPABILITIES {
            let name = match spec.datasets.first() {
                Some(d) => self.effective_name(*d).await,
                // 没绑数据集的能力(本项目未接入)不参与路由。
                None => DEFAULT_PROVIDER.to_string(),
            };
            out.insert(spec.id.to_string(), name);
        }
        out
    }

    /// 读取某个源的凭据 —— DB(加密) > 环境变量 > 空。
    pub async fn credential(&self, manifest: &ProviderManifest) -> Option<String> {
        read_credential(&self.db, &self.config, manifest.name, manifest.api_key_env).await
    }

    /// 保存凭据(加密落库)。
    pub async fn save_credential(&self, name: &str, api_key: &str) -> AppResult<()> {
        let key = self
            .decrypt_master_key()
            .ok_or_else(|| AppError::Internal("加密主密钥不可用".into()))?;
        let (cipher, iv) = crate::crypto::encrypt(&key, api_key.as_bytes())?;
        sqlx::query(
            "INSERT INTO data_source_credential (name, api_key_cipher, api_key_iv, updated_at)
             VALUES ($1, $2, $3, now())
             ON CONFLICT (name) DO UPDATE SET
                api_key_cipher = EXCLUDED.api_key_cipher,
                api_key_iv = EXCLUDED.api_key_iv,
                updated_at = now()",
        )
        .bind(name)
        .bind(cipher)
        .bind(iv.as_slice())
        .execute(&self.db)
        .await
        .map_err(|e| AppError::Internal(format!("data source credential save: {e}")))?;
        Ok(())
    }

    /// 清除界面配置的凭据(环境变量仍然生效)。
    pub async fn clear_credential(&self, name: &str) -> AppResult<()> {
        sqlx::query("DELETE FROM data_source_credential WHERE name = $1")
            .bind(name)
            .execute(&self.db)
            .await
            .map_err(|e| AppError::Internal(format!("data source credential delete: {e}")))?;
        Ok(())
    }

    /// 先探后存 —— 候选 Key 通过探测后才加密落库, 并重建该源实例。
    ///
    /// 返回掩码串(完整 Key 永不出后端)。
    pub async fn save_key(&self, name: &str, api_key: &str) -> AppResult<String> {
        let (ok, reason) = self.probe_key(name, api_key).await?;
        if !ok {
            // 探测失败 —— 不落盘。
            return Err(AppError::DataSourceKeyInvalid(reason));
        }
        self.save_credential(name, api_key).await?;
        rebuild_source(self.registry.as_ref(), &self.config, &self.db, name).await?;
        Ok(mask_secret(api_key))
    }

    /// 用候选 Key 实探一次上游。
    ///
    /// 源不存在 → `not_found.data_source`; 源不支持界面配置 Key →
    /// `data_source.unsupported`。
    pub async fn probe_key(&self, name: &str, api_key: &str) -> AppResult<(bool, String)> {
        let manifests = self.registry.manifests().await;
        if !manifests.iter().any(|m| m.name == name) {
            return Err(AppError::NotFoundDataSource);
        }
        match self.registry.probe(name, api_key).await {
            Some(result) => Ok(result),
            None => Err(AppError::DataSourceUnsupported(format!(
                "{name} 不支持在界面配置 API Key"
            ))),
        }
    }

    /// 清除界面配置的凭据并重建该源(环境变量仍然生效)。
    pub async fn clear_key(&self, name: &str) -> AppResult<()> {
        let manifests = self.registry.manifests().await;
        if !manifests.iter().any(|m| m.name == name) {
            return Err(AppError::NotFoundDataSource);
        }
        self.clear_credential(name).await?;
        rebuild_source(self.registry.as_ref(), &self.config, &self.db, name).await?;
        Ok(())
    }

    /// 重新加载全部内置源与路由表(设置页「重新加载」)。
    pub async fn reload_all(&self) -> AppResult<()> {
        register_builtin_sources(self.registry.as_ref(), &self.config, &self.db).await?;
        self.reload_routes().await;
        Ok(())
    }

    /// 设置页的源列表。
    pub async fn list_providers(&self) -> Vec<ProviderInfo> {
        let mut out = Vec::new();
        for m in self.registry.manifests().await {
            let masked = match self.credential(&m).await {
                Some(k) if !k.trim().is_empty() => Some(mask_secret(&k)),
                _ => None,
            };
            out.push(ProviderInfo {
                name: m.name.to_string(),
                display_name: m.display_name.to_string(),
                datasets: m.datasets.iter().map(|d| d.id().to_string()).collect(),
                kind: m.kind.to_string(),
                available: m.available,
                status: m.status.clone(),
                api_key_env: m.api_key_env.map(|s| s.to_string()),
                api_key_masked: masked,
                homepage: m.homepage.map(|s| s.to_string()),
                description: m.description.to_string(),
                install_hint: m.install_hint.to_string(),
                billing: m.billing.map(|s| s.to_string()),
            });
        }
        out
    }

    /// 能力矩阵 —— 设置页一次拉全。
    pub async fn capability_matrix(&self) -> CapabilityMatrix {
        let manifests = self.registry.manifests().await;
        let routes = self.routes.read().await.clone();

        let mut capabilities = Vec::with_capacity(CAPABILITIES.len());
        for spec in CAPABILITIES {
            // 本项目没接入的能力(没绑任何数据集)—— 恒为不可用, 也不列候选。
            //
            // ⚠️ `spec.datasets.iter().all(..)` 对空集合恒真 —— 不显式挡
            // 一下的话, 每个源都会被算成「提供了这个能力」, 五档盘口 /
            // 全量分钟会显示成可用。
            let implemented = !spec.datasets.is_empty();
            let mut candidates: Vec<CandidateInfo> = Vec::new();
            let mut pending: Vec<CandidateInfo> = Vec::new();
            if implemented {
                for m in &manifests {
                    // 源必须**覆盖这个能力的全部数据集**才算能提供它 ——
                    // 只覆盖一半的话, 切过去会让另一半回退默认源, 与其给用户
                    // 一个半生效的选项, 不如不给。
                    if !spec.datasets.iter().all(|d| m.datasets.contains(d)) {
                        continue;
                    }
                    let entry = CandidateInfo {
                        name: m.name.to_string(),
                        display: m.display_name.to_string(),
                        kind: m.kind.to_string(),
                        available: m.available,
                        status: m.status.clone(),
                        note: if m.available {
                            None
                        } else {
                            Some(m.status.clone())
                        },
                    };
                    if m.available {
                        candidates.push(entry);
                    } else {
                        pending.push(entry);
                    }
                }
            }

            let preferred = routes.get(spec.id).cloned();
            let effective = match &preferred {
                Some(name) => {
                    let ok = implemented
                        && self
                            .registry
                            .get(name)
                            .await
                            .map(|p| spec.datasets.iter().all(|d| p.supports(*d)))
                            .unwrap_or(false);
                    if ok {
                        name.clone()
                    } else {
                        DEFAULT_PROVIDER.to_string()
                    }
                }
                None => DEFAULT_PROVIDER.to_string(),
            };
            let usable = candidates.iter().any(|c| c.name == effective);

            let display_of = |name: &str| -> String {
                manifests
                    .iter()
                    .find(|m| m.name == name)
                    .map(|m| m.display_name.to_string())
                    .unwrap_or_else(|| name.to_string())
            };

            capabilities.push(CapabilityInfo {
                id: spec.id.to_string(),
                label: spec.label.to_string(),
                full_label: spec.full_label.to_string(),
                desc: spec.desc.to_string(),
                datasets: spec.datasets.iter().map(|d| d.id().to_string()).collect(),
                default: DEFAULT_PROVIDER.to_string(),
                usable,
                current: preferred
                    .clone()
                    .unwrap_or_else(|| DEFAULT_PROVIDER.to_string()),
                current_display: display_of(
                    &preferred
                        .clone()
                        .unwrap_or_else(|| DEFAULT_PROVIDER.to_string()),
                ),
                effective_display: display_of(&effective),
                effective,
                candidates,
                pending,
            });
        }
        CapabilityMatrix { capabilities }
    }

    /// 解出加密主密钥。
    fn decrypt_master_key(&self) -> Option<[u8; 32]> {
        crate::crypto::decode_master_key(&self.config.encryption_key_hex).ok()
    }
}

/// 读取凭据 —— DB(加密) > 环境变量 > 空。
///
/// DB 里的密文用主密钥解密; 解不开(主密钥轮换过 / 密文损坏)时**不报错**,
/// 退回环境变量 —— 凭据取不到不该让整条链路挂掉。
pub async fn read_credential(
    db: &PgPool,
    config: &AppConfig,
    name: &str,
    env: Option<&str>,
) -> Option<String> {
    let row: Option<(Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT api_key_cipher, api_key_iv FROM data_source_credential WHERE name = $1",
    )
    .bind(name)
    .fetch_optional(db)
    .await
    .ok()
    .flatten();

    if let Some((cipher, iv)) = row {
        if cipher.len() > 16 && iv.len() == crate::crypto::NONCE_LEN {
            let mut nonce = [0u8; crate::crypto::NONCE_LEN];
            nonce.copy_from_slice(&iv);
            if let Ok(key) = crate::crypto::decode_master_key(&config.encryption_key_hex) {
                if let Ok(plain) = crate::crypto::decrypt(&key, &nonce, &cipher) {
                    if let Ok(s) = String::from_utf8(plain) {
                        if !s.trim().is_empty() {
                            return Some(s);
                        }
                    }
                }
            }
            tracing::warn!(name, "已存的凭据解不开, 退回环境变量");
        }
    }

    match env {
        Some(env) => match env_value(config, env) {
            Some(v) if !v.trim().is_empty() => Some(v),
            _ => None,
        },
        None => None,
    }
}

/// 环境变量取值(按 manifest 声明的变量名)。
fn env_value(config: &AppConfig, env: &str) -> Option<String> {
    match env {
        "FUYAO_API_KEY" => config.fuyao_api_key.clone(),
        "TICKFLOW_API_KEY" => config.tickflow_api_key.clone(),
        other => std::env::var(other).ok(),
    }
}

/// 注册内置源 —— TickFlow(默认) 与扶摇。
///
/// 凭据未就绪的源**只登记元数据**(设置页仍显示卡片), 不注册可用实例 ——
/// 它不能被路由解析到, 否则请求会带着空 Key 打到上游。
pub async fn register_builtin_sources(
    registry: &ProviderRegistry,
    config: &AppConfig,
    db: &PgPool,
) -> AppResult<()> {
    // ---- TickFlow(默认源) ----
    let tickflow_client = match config.tickflow_base_url.as_deref() {
        Some(url) if !url.is_empty() => crate::adapters::tickflow::TickflowClient::new_with_proxy(
            url,
            config.tickflow_api_key.clone(),
            config.tickflow_proxy.as_deref(),
        )
        .map_err(|e| AppError::Internal(format!("tickflow client init: {e}")))?,
        _ => crate::adapters::tickflow::TickflowClient::disabled(),
    };
    let tickflow_ready = config
        .tickflow_base_url
        .as_deref()
        .map(|u| !u.trim().is_empty())
        .unwrap_or(false);
    registry
        .register(
            Arc::new(tickflow_client) as Arc<dyn MarketSource>,
            ProviderManifest {
                name: "tickflow",
                display_name: "TickFlow",
                datasets: &Dataset::ALL,
                api_key_env: None,
                homepage: None,
                description:
                    "默认行情源。提供实时快照、指数、K 线、分时、财务、统计、榜单与行业成分。",
                install_hint: "",
                billing: None,
                kind: "builtin",
                available: tickflow_ready,
                status: if tickflow_ready {
                    "ok".to_string()
                } else {
                    "未配置 TICKFLOW_BASE_URL".to_string()
                },
                refresh_interval: None,
            },
        )
        .await;

    // ---- 扶摇(同花顺) ----
    let fuyao_datasets: &[Dataset] = &[
        Dataset::Realtime,
        Dataset::Indices,
        Dataset::Stats,
        Dataset::Rank,
        Dataset::Financials,
        Dataset::DailyBars,
        Dataset::AdjFactor,
    ];
    // 探针始终注册 —— 即使当前没有 Key, 设置页也要能验证用户新填的 Key。
    let fuyao_prober: Arc<dyn crate::adapters::provider::KeyProbe> = Arc::new(
        crate::adapters::fuyao::FuyaoProvider::new("", config.fuyao_base_url.clone()),
    );
    registry.register_prober("fuyao", fuyao_prober).await;
    let key = read_credential(db, config, "fuyao", Some("FUYAO_API_KEY")).await;
    match key {
        Some(k) => {
            registry
                .register(
                    Arc::new(crate::adapters::fuyao::FuyaoProvider::new(
                        k,
                        config.fuyao_base_url.clone(),
                    )) as Arc<dyn MarketSource>,
                    ProviderManifest {
                        name: "fuyao",
                        display_name: "fuyao",
                        datasets: fuyao_datasets,
                        api_key_env: Some("FUYAO_API_KEY"),
                        homepage: Some("https://fuyao.aicubes.cn"),
                        description: "同花顺官方金融数据 API。提供实时快照、指数行情、市场统计与涨跌幅榜、财务三表与指标、日K 批量同步与除权因子；未接入分钟线与盘口，相关能力自动回退 TickFlow。",
                        install_hint: "",
                        billing: None,
                        kind: "plugin",
                        available: true,
                        status: "ok".to_string(),
                        refresh_interval: None,
                    },
                )
                .await;
        }
        None => {
            registry
                .register_unavailable(ProviderManifest {
                    name: "fuyao",
                    display_name: "fuyao",
                    datasets: fuyao_datasets,
                    api_key_env: Some("FUYAO_API_KEY"),
                    homepage: Some("https://fuyao.aicubes.cn"),
                    description: "同花顺官方金融数据 API。提供实时快照、指数行情、市场统计与涨跌幅榜、财务三表与指标、日K 批量同步与除权因子；未接入分钟线与盘口，相关能力自动回退 TickFlow。",
                    install_hint: "",
                    billing: None,
                    kind: "plugin",
                    available: false,
                    status: "未配置 API Key(可在数据源页直接填写)".to_string(),
                    refresh_interval: None,
                })
                .await;
        }
    }

    Ok(())
}

/// 定向重建一个内置源(保存/清除 Key 后调用)。
pub async fn rebuild_source(
    registry: &ProviderRegistry,
    config: &AppConfig,
    db: &PgPool,
    name: &str,
) -> AppResult<()> {
    match name {
        "tickflow" | "fuyao" => {
            register_builtin_sources(registry, config, db).await?;
            Ok(())
        }
        _ => Err(AppError::NotFoundDataSource),
    }
}

/// 凭据掩码 —— 只露头尾, 中间一律打码。
pub fn mask_secret(raw: &str) -> String {
    let s = raw.trim();
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 8 {
        return "••••".to_string();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}••••••{tail}")
}

/// 从 `AppState` 解析生效源(服务层与路由层的统一入口)。
pub async fn resolve(state: &AppState, dataset: Dataset) -> Option<Arc<dyn MarketSource>> {
    state.data_sources.resolve(dataset).await
}

/// 测试用: 把一个源装进解析器。
///
/// 源以 `tickflow`(默认源)的名义注册 —— 路由表读不到时解析器正好回退到它,
/// 这就是「默认源兜底」这条主路径。
#[cfg(test)]
pub async fn resolver_for_test(source: Arc<dyn MarketSource>) -> DataSourceResolver {
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register(
            source,
            ProviderManifest {
                name: DEFAULT_PROVIDER,
                display_name: "TickFlow",
                datasets: &Dataset::ALL,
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
        )
        .await;
    DataSourceResolver::new(
        registry,
        crate::state::dummy_pool(),
        crate::config::AppConfig::dummy(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_hides_the_middle() {
        assert_eq!(mask_secret("sk-f1234567890w5iK"), "sk-f••••••w5iK");
        // 太短的串整体打码
        assert_eq!(mask_secret("abc"), "••••");
        assert_eq!(mask_secret(""), "••••");
    }

    #[tokio::test]
    async fn unknown_capability_is_rejected() {
        let resolver = DataSourceResolver::new(
            Arc::new(ProviderRegistry::new()),
            crate::state::dummy_pool(),
            AppConfig::dummy(),
        );
        let mut map = HashMap::new();
        map.insert("nope".to_string(), "tickflow".to_string());
        let err = resolver
            .set_routes(&map)
            .await
            .expect_err("unknown capability");
        assert_eq!(err.code(), "validation.required");
    }

    #[test]
    fn capability_ids_are_unique_and_route_keys_match_the_registry() {
        let mut ids = std::collections::HashSet::new();
        for cap in CAPABILITIES {
            assert!(ids.insert(cap.id), "duplicate capability id {}", cap.id);
            assert!(!cap.label.is_empty(), "{} missing label", cap.id);
            assert!(!cap.desc.is_empty(), "{} missing desc", cap.id);
            assert!(!cap.full_label.is_empty(), "{} missing full label", cap.id);
            // 简称一律两个字 —— 设置页的芯片宽度只够两个字。
            assert_eq!(
                cap.label.chars().count(),
                2,
                "能力 {} 的简称应为两个字, 当前是 {}",
                cap.id,
                cap.label
            );
            // 完整名至少跟简称一样长 —— 否则「完整名」反而更短, 说不通。
            assert!(
                cap.full_label.chars().count() >= cap.label.chars().count(),
                "能力 {} 的完整名 {} 比简称 {} 还短",
                cap.id,
                cap.full_label,
                cap.label
            );
        }
        assert_eq!(ids.len(), CAPABILITIES.len());
        // 能力 id 必须能反查回定义 —— PUT /routes 的 body 键靠它校验。
        for cap in CAPABILITIES {
            assert!(capability_spec(cap.id).is_some());
        }
        assert!(capability_spec("nope").is_none());
    }

    #[test]
    fn every_dataset_belongs_to_at_most_one_capability() {
        for d in Dataset::ALL {
            let owners: Vec<&str> = CAPABILITIES
                .iter()
                .filter(|c| c.datasets.contains(&d))
                .map(|c| c.id)
                .collect();
            assert!(
                owners.len() <= 1,
                "{} is claimed by {:?} — a dataset must map to one capability",
                d.id(),
                owners
            );
        }
    }

    #[test]
    fn the_adjustment_factor_capability_is_routed() {
        // 除权因子必须是可路由能力 —— 它落在「adj_factor」这一档。
        let cap = capability_spec("adj_factor").expect("adj_factor capability");
        assert_eq!(cap.label, "除权");
        // 简称给芯片, 完整名给详情卡清单。
        assert_eq!(cap.full_label, "除权因子");
        assert!(cap.datasets.contains(&Dataset::AdjFactor));
        assert_eq!(
            capability_of(Dataset::AdjFactor).map(|c| c.id),
            Some("adj_factor")
        );
    }

    #[test]
    fn the_market_view_datasets_follow_the_realtime_capability() {
        // 涨跌家数 / 涨停跌停 / 成交额 / 涨跌幅榜 都是**同一份全市场快照的
        // 聚合视图** —— 它们必须跟着 realtime 一起切源。
        //
        // 否则会出现: 指数来自 fuyao、统计与榜单还挂在 TickFlow 上,
        // 两边数字对不上; 更糟的是这两个数据集不在任何能力里,
        // 用户在设置页根本看不到、也改不了。
        let cap = capability_spec("realtime").expect("realtime capability");
        for d in [
            Dataset::Realtime,
            Dataset::Indices,
            Dataset::Stats,
            Dataset::Rank,
        ] {
            assert!(cap.datasets.contains(&d), "{} 不在 realtime 能力里", d.id());
            assert_eq!(capability_of(d).map(|c| c.id), Some("realtime"));
        }
    }

    #[tokio::test]
    async fn unimplemented_capabilities_list_no_candidate() {
        // 五档盘口 / 全量分钟 本项目没接入 —— 它们没绑任何数据集。
        //
        // ⚠️ `datasets.iter().all(..)` 对空集合恒真: 不显式挡一下的话,
        // 每个源都会被算成候选, 卡片会显示成「可用」。
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register(
                Arc::new(crate::adapters::tickflow::TickflowClient::disabled())
                    as Arc<dyn MarketSource>,
                ProviderManifest {
                    name: DEFAULT_PROVIDER,
                    display_name: "TickFlow",
                    datasets: &Dataset::ALL,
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
            )
            .await;
        let resolver =
            DataSourceResolver::new(registry, crate::state::dummy_pool(), AppConfig::dummy());
        let matrix = resolver.capability_matrix().await;

        for cap in &matrix.capabilities {
            if cap.datasets.is_empty() {
                assert!(!cap.usable, "{} 不该可用", cap.id);
                assert!(cap.candidates.is_empty(), "{} 不该有候选源", cap.id);
                assert!(cap.pending.is_empty(), "{} 不该有待就绪源", cap.id);
            }
        }

        // 已接入的能力(除权因子)要有候选 —— 默认源覆盖了它的数据集。
        let adj = matrix
            .capabilities
            .iter()
            .find(|c| c.id == "adj_factor")
            .expect("adj_factor capability");
        assert!(adj.usable, "除权因子应当可用");
        assert!(
            adj.candidates.iter().any(|c| c.name == DEFAULT_PROVIDER),
            "默认源应当是除权因子的候选"
        );
    }

    #[tokio::test]
    async fn fuyao_is_a_candidate_for_the_adjustment_factor_capability() {
        // 扶摇也提供除权因子(事件 → 交易所公式推导) —— 它必须是该能力的候选。
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register(
                Arc::new(crate::adapters::tickflow::TickflowClient::disabled())
                    as Arc<dyn MarketSource>,
                ProviderManifest {
                    name: DEFAULT_PROVIDER,
                    display_name: "TickFlow",
                    datasets: &Dataset::ALL,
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
            )
            .await;
        registry
            .register(
                Arc::new(crate::adapters::fuyao::FuyaoProvider::new("k", None))
                    as Arc<dyn MarketSource>,
                ProviderManifest {
                    name: "fuyao",
                    display_name: "fuyao",
                    // 与 `FuyaoProvider::supports()` 保持一致。
                    datasets: &[
                        Dataset::Realtime,
                        Dataset::Indices,
                        Dataset::Stats,
                        Dataset::Rank,
                        Dataset::Financials,
                        Dataset::DailyBars,
                        Dataset::AdjFactor,
                    ],
                    api_key_env: Some("FUYAO_API_KEY"),
                    homepage: None,
                    description: "",
                    install_hint: "",
                    billing: None,
                    kind: "plugin",
                    available: true,
                    status: "ok".to_string(),
                    refresh_interval: None,
                },
            )
            .await;

        let resolver =
            DataSourceResolver::new(registry, crate::state::dummy_pool(), AppConfig::dummy());
        let matrix = resolver.capability_matrix().await;
        let adj = matrix
            .capabilities
            .iter()
            .find(|c| c.id == "adj_factor")
            .expect("adj_factor capability");
        assert!(
            adj.candidates.iter().any(|c| c.name == "fuyao"),
            "扶摇应当是除权因子的候选"
        );
        // 扶摇不提供分钟线 / 盘口 —— 那两项能力里它不该出现。
        for id in ["minute", "depth5"] {
            let cap = matrix.capabilities.iter().find(|c| c.id == id).unwrap();
            assert!(
                !cap.candidates.iter().any(|c| c.name == "fuyao"),
                "扶摇不该是 {} 的候选",
                id
            );
        }
    }
}
