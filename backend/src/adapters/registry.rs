//! Provider 注册表 —— 进程内唯一的「源」索引。
//!
//! 注册表只做两件事:
//!
//! * 按名字取源(`Arc<dyn MarketSource>`)—— 路由层据此解析生效源;
//! * 存源的元数据(`ProviderManifest`)—— 设置页卡片与能力矩阵用。
//!
//! **热替换语义**：`register()` 同名注册会直接换掉 `HashMap` 里的 `Arc`，
//! 但**在途请求靠自己的 `Arc` 克隆保活** —— 旧实例跑完才释放(旧连接随之关闭)。
//! 这与参考实现的 `ManagedProvider.replace()` 同构, 但少了中间层。

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::RwLock;

use crate::adapters::provider::{Dataset, KeyProbe, MarketSource, ProviderManifest};

/// 进程内 Provider 注册表。
#[derive(Default)]
pub struct ProviderRegistry {
    providers: RwLock<HashMap<String, Arc<dyn MarketSource>>>,
    manifests: RwLock<HashMap<String, ProviderManifest>>,
    /// 只做「凭据探测」的源 —— 凭据未就绪的源在这里留一个探针,
    /// 让设置页能对未配置的源做「先探后存」。
    probers: RwLock<HashMap<String, Arc<dyn KeyProbe>>>,
}

impl ProviderRegistry {
    /// 建一个空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一个源。同名则替换 —— 在途请求不受影响(它们持有旧的 `Arc`)。
    ///
    /// 清单里的 `name` 必须与源的 `MarketSource::name()` 一致,
    /// 不一致时以源的为准并记警告 —— 路由键必须唯一且可预测。
    pub async fn register(&self, provider: Arc<dyn MarketSource>, manifest: ProviderManifest) {
        let name = provider.name().to_string();
        if manifest.name != name {
            tracing::warn!(
                manifest_name = manifest.name,
                source_name = %name,
                "provider manifest name mismatch — using the source name"
            );
        }
        self.providers.write().await.insert(name.clone(), provider);
        self.manifests.write().await.insert(name, manifest);
    }

    /// 同步注册 —— 给没有异步上下文的构造路径(测试桩)用。
    ///
    /// 写锁被占时返回 `false`: 新建的注册表不可能有并发写, 真被占住
    /// 说明调用方用错了时机。
    pub fn register_sync(
        &self,
        provider: Arc<dyn MarketSource>,
        manifest: ProviderManifest,
    ) -> bool {
        let name = provider.name().to_string();
        let Ok(mut providers) = self.providers.try_write() else {
            return false;
        };
        let Ok(mut manifests) = self.manifests.try_write() else {
            return false;
        };
        providers.insert(name.clone(), provider);
        manifests.insert(name, manifest);
        true
    }

    /// 按名字取源; 不存在返回 `None`。
    /// 只登记元数据(不注册可用的实例)。
    ///
    /// 用于「依赖/凭据未就绪」的源 —— 设置页仍要显示卡片让用户去配置,
    /// 但它**不能被路由解析到**(providers 表里没有实例)。
    pub async fn register_unavailable(&self, manifest: ProviderManifest) {
        let mut m = manifest;
        m.available = false;
        // 旧实例必须踢掉 —— 否则「清掉 Key 后重建」会留下一个带旧 Key 的
        // 可用实例, 路由仍能解析到它。
        self.providers.write().await.remove(m.name);
        self.manifests.write().await.insert(m.name.to_string(), m);
    }

    /// 注册一个「凭据探针」—— 只用于「先探后存」, 不参与路由。
    ///
    /// 凭据未就绪的源没有可用实例, 但设置页仍要能验证用户新填的 Key,
    /// 所以给它留一个探针。
    pub async fn register_prober(&self, name: &str, prober: Arc<dyn KeyProbe>) {
        self.probers
            .write()
            .await
            .insert(name.trim().to_lowercase(), prober);
    }
    pub async fn get(&self, name: &str) -> Option<Arc<dyn MarketSource>> {
        let key = name.trim().to_lowercase();
        self.providers.read().await.get(&key).cloned()
    }

    /// 列出全部源的元数据(按名字排序)。
    pub async fn manifests(&self) -> Vec<ProviderManifest> {
        let mut out: Vec<ProviderManifest> =
            self.manifests.read().await.values().cloned().collect();
        out.sort_by_key(|m| m.name);
        out
    }

    /// 源是否提供某数据集。
    pub async fn supports(&self, name: &str, dataset: Dataset) -> bool {
        match self.get(name).await {
            Some(p) => p.supports(dataset),
            None => false,
        }
    }

    /// 用候选凭据实探一次上游(设置页「先探后存」)。
    ///
    /// 先问已注册的实例, 再问探针(凭据未就绪的源只有探针)。
    /// 返回 `None` 表示「该源不支持界面配置 Key」。
    pub async fn probe(&self, name: &str, api_key: &str) -> Option<(bool, String)> {
        let key = name.trim().to_lowercase();
        if let Some(p) = self.get(&key).await {
            if let Some(r) = p.probe_api_key(api_key).await {
                return Some(r);
            }
        }
        let prober = self.probers.read().await.get(&key).cloned()?;
        Some(prober.probe_api_key(api_key).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::provider::MarketSource;
    use crate::error::AppResult;
    use crate::models::market::{
        Board, DailyBarRow, Financials, IndexQuote, InstrumentInfo, IntradayPoint, KlineResponse,
        MarketStats, MarketStatus, Quote, RankResponse,
    };
    use async_trait::async_trait;

    struct Stub {
        name: &'static str,
        datasets: &'static [Dataset],
    }

    #[async_trait]
    impl MarketSource for Stub {
        fn name(&self) -> &'static str {
            self.name
        }
        fn supports(&self, dataset: Dataset) -> bool {
            self.datasets.contains(&dataset)
        }
        async fn status(&self) -> AppResult<MarketStatus> {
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
        ) -> AppResult<KlineResponse> {
            unreachable!()
        }
        async fn intraday(&self, _code: &str) -> AppResult<Vec<IntradayPoint>> {
            unreachable!()
        }
        async fn financials(&self, _code: &str) -> AppResult<Financials> {
            unreachable!()
        }
        async fn indices(&self) -> AppResult<Vec<IndexQuote>> {
            unreachable!()
        }
        async fn stats(&self) -> AppResult<MarketStats> {
            unreachable!()
        }
        async fn rank(&self, _rank_type: &str, _limit: u32) -> AppResult<RankResponse> {
            unreachable!()
        }
        async fn board_constituents(&self) -> AppResult<Vec<Board>> {
            Ok(Vec::new())
        }
        async fn daily_bars_batch(
            &self,
            _symbols: &[String],
            _count: u32,
        ) -> AppResult<Vec<DailyBarRow>> {
            Ok(Vec::new())
        }
        async fn instruments_batch(&self, _symbols: &[String]) -> AppResult<Vec<InstrumentInfo>> {
            Ok(Vec::new())
        }
    }

    fn manifest(name: &'static str, datasets: &'static [Dataset]) -> ProviderManifest {
        ProviderManifest {
            name,
            display_name: name,
            datasets,
            api_key_env: None,
            homepage: None,
            description: "",
            install_hint: "",
            billing: None,
            kind: "builtin",
            available: true,
            status: "ok".to_string(),
            refresh_interval: None,
        }
    }

    #[tokio::test]
    async fn register_and_resolve_by_name() {
        let reg = ProviderRegistry::new();
        reg.register(
            Arc::new(Stub {
                name: "stub",
                datasets: &[Dataset::Realtime],
            }),
            manifest("stub", &[Dataset::Realtime]),
        )
        .await;

        assert!(reg.get("stub").await.is_some());
        // 大小写与空白不敏感 —— 路由键来自配置与 URL, 宽容一点更稳。
        assert!(reg.get(" STUB ").await.is_some());
        assert!(reg.get("nope").await.is_none());
    }

    #[tokio::test]
    async fn supports_follows_the_source_not_the_manifest() {
        let reg = ProviderRegistry::new();
        reg.register(
            Arc::new(Stub {
                name: "stub",
                datasets: &[Dataset::Realtime],
            }),
            manifest("stub", &[Dataset::Realtime]),
        )
        .await;

        assert!(reg.supports("stub", Dataset::Realtime).await);
        assert!(!reg.supports("stub", Dataset::Financials).await);
        assert!(!reg.supports("nope", Dataset::Realtime).await);
    }

    #[tokio::test]
    async fn re_registering_replaces_the_instance() {
        let reg = ProviderRegistry::new();
        reg.register(
            Arc::new(Stub {
                name: "stub",
                datasets: &[Dataset::Realtime],
            }),
            manifest("stub", &[Dataset::Realtime]),
        )
        .await;
        // 同名再注册一次 —— 旧 Arc 仍可用(在途请求保活), 注册表指向新的。
        let first = reg.get("stub").await.unwrap();
        reg.register(
            Arc::new(Stub {
                name: "stub",
                datasets: &[Dataset::Realtime, Dataset::Indices],
            }),
            manifest("stub", &[Dataset::Realtime, Dataset::Indices]),
        )
        .await;

        assert_eq!(first.name(), "stub");
        assert!(reg.supports("stub", Dataset::Indices).await);
        assert_eq!(reg.manifests().await.len(), 1);
    }

    #[tokio::test]
    async fn probe_is_none_for_sources_without_credentials() {
        let reg = ProviderRegistry::new();
        reg.register(
            Arc::new(Stub {
                name: "stub",
                datasets: &[Dataset::Realtime],
            }),
            manifest("stub", &[Dataset::Realtime]),
        )
        .await;
        assert!(reg.probe("stub", "key").await.is_none());
    }
}
