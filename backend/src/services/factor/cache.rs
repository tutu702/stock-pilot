//! 因子列的**内容寻址缓存**（方案 §6.7）。
//!
//! ★ 三层缓存：**进程内 LRU**（命中率最高）→ **Redis 单列**（跨进程共享，
//!   TTL 24h）→ 现算。Postgres **不存因子值**（只存 `factor_reports` 与
//!   `factor_defs`）。
//!
//! ★ 键 = **内容寻址**（§6.7）：
//!   `fp = hex(sha256(factor_id | v{version} | formula | rows={n}
//!                    | deps={col=hash,…} | rev={数据代次} | ids={行身份}))`
//!   —— 只算**该因子的依赖列**，绝不算「本次装载的全部列」：无关列变化
//!   会让所有因子失效，列裁剪不同还会让命中率归零。
//!
//! ★ **行身份**是本模块加的一段（计划里没有）：行数与依赖列摘要**钉不住
//!   行** —— 两组不同的票可能有同样的行数与同样的 close ⇒ 复用到别的
//!   面板的列 ⇒ **静默错位**。所以键里再加一段 `(symbol, date)` 序列摘要。
//!
//! ★ **fail-open**：Redis 不可用 / 出错 ⇒ 现算，**绝不**因此返回 5xx
//!   （缓存不是功能，是加速器）。
//! ★ 小面板**不缓存**（< 50_000 行）—— 收益不足（对齐 TSP `_MIN_ROWS`）。
//!
//! ★ 键名严格三段式（AGENTS.md §3）：`factor:column:{fp}` ·
//!   `factor:report:{fp}`。

use std::collections::BTreeMap;

use polars::prelude::*;
use redis::aio::ConnectionManager;
use redis::AsyncCommands;
use sha2::{Digest, Sha256};

/// 小面板不缓存（§6.7 —— 对齐 TSP `_MIN_ROWS = 50_000`）。
pub const MIN_CACHE_ROWS: usize = 50_000;

/// `factor:column:{fp}` 的 TTL（24h）。
pub const COLUMN_TTL_SECS: u64 = 24 * 3600;

/// `factor:report:{fp}` 的 TTL（1h）。
pub const REPORT_TTL_SECS: u64 = 3600;

/// The Redis key of one factor column.
pub fn column_key(fp: &str) -> String {
    format!("factor:column:{fp}")
}

/// The Redis key of one inspection report.
pub fn report_key(fp: &str) -> String {
    format!("factor:report:{fp}")
}

/// The content-addressed fingerprint of one factor column (§6.7).
///
/// `deps` = 该因子**依赖的底层列**与它们的摘要（**只算依赖列**）。
/// `rows` = 面板行数 · `revisions` = 数据代次 · `row_id` = 行身份摘要。
pub fn fingerprint(
    factor_id: &str,
    version: u32,
    formula: &str,
    deps: &[(String, String)],
    rows: usize,
    revisions: &BTreeMap<String, i64>,
    row_id: &str,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(factor_id.as_bytes());
    hasher.update(b"|v");
    hasher.update(version.to_string().as_bytes());
    hasher.update(b"|");
    hasher.update(formula.as_bytes());
    hasher.update(b"|rows=");
    hasher.update(rows.to_string().as_bytes());
    hasher.update(b"|deps=");
    // 按列名排序 —— 依赖的**顺序**不是身份，列的**内容**才是。
    let mut sorted: Vec<&(String, String)> = deps.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, hash) in sorted {
        hasher.update(name.as_bytes());
        hasher.update(b"=");
        hasher.update(hash.as_bytes());
        hasher.update(b";");
    }
    hasher.update(b"|rev=");
    for (table, rev) in revisions {
        hasher.update(table.as_bytes());
        hasher.update(b"=");
        hasher.update(rev.to_string().as_bytes());
        hasher.update(b";");
    }
    hasher.update(b"|ids=");
    hasher.update(row_id.as_bytes());
    let digest = hasher.finalize();
    hex::encode(digest)
}

/// The content hash of one column —— dtype + 空值位图 + 值。
///
/// ★ 行序敏感（值的顺序进摘要）—— 行序变了就是另一列。
pub fn column_hash(df: &DataFrame, name: &str) -> Option<String> {
    let column = df.column(name).ok()?;
    let values = column.f64().ok()?;
    let mut hasher = Sha256::new();
    hasher.update(name.as_bytes());
    hasher.update(b"|f64|");
    for value in values.iter() {
        match value {
            Some(v) => {
                hasher.update([1u8]);
                hasher.update(v.to_le_bytes());
            }
            None => hasher.update([0u8]),
        }
    }
    Some(hex::encode(hasher.finalize()))
}

/// The **row identity** —— `(symbol, date)` 序列的摘要。
///
/// ★ 行数与依赖列摘要钉不住行（见本文件的抬头）—— 这一段才是「这些行
///   是不是同一批行」的答案。
pub fn row_identity(df: &DataFrame) -> String {
    let mut hasher = Sha256::new();
    if let Some(symbols) = df.column("symbol").ok().and_then(|c| c.str().ok()) {
        for s in symbols.iter() {
            hasher.update(s.unwrap_or("").as_bytes());
            hasher.update(b",");
        }
    }
    hasher.update(b"|");
    if let Some(dates) = df.column("date").ok().and_then(|c| c.date().ok()) {
        for d in dates.iter() {
            // `Date` 的内部表示就是「距 epoch 的天数」（`i32`）—— 写死它，
            // 别依赖显示格式（`Date` 的显示格式会变，内部表示不会）。
            hasher.update(d.unwrap_or(i32::MIN).to_le_bytes());
        }
    }
    hex::encode(hasher.finalize())
}

/// 把一列抽成 `Vec<Option<f64>>` —— 缓存编码的输入。
///
/// ★ 非 `f64` 的列一律**拒绝**（`None`）—— 缓存一个我们读不回来的列，
///   下次命中时只能当作「没命中」，不能当作「空值」。
pub fn column_values(df: &DataFrame, name: &str) -> Option<Vec<Option<f64>>> {
    let column = df.column(name).ok()?;
    let values = column.f64().ok()?;
    Some(values.iter().collect())
}

/// 由缓存还原出一列（`None` = 还原不出来 ⇒ 当作没命中）。
pub fn column_from_values(name: &str, values: &[Option<f64>]) -> Option<Column> {
    let series = Series::new(name.into(), values.to_vec());
    Some(Column::from(series))
}

/// The compact binary encoding of one nullable `f64` column.
///
/// ★ 布局：`rows:u32 | present:u32 | 空值位图(ceil(rows/8) 字节) | 值(f64 LE)`。
///   比 Arrow IPC 小一个量级（只有一个列，没有 schema）。
pub fn encode_column(values: &[Option<f64>]) -> Vec<u8> {
    let rows = values.len() as u32;
    let present = values.iter().filter(|v| v.is_some()).count() as u32;
    let bitmap_len = values.len().div_ceil(8);
    let mut out = Vec::with_capacity(8 + bitmap_len + (present as usize) * 8);
    out.extend_from_slice(&rows.to_le_bytes());
    out.extend_from_slice(&present.to_le_bytes());
    let mut bitmap = vec![0u8; bitmap_len];
    for (index, value) in values.iter().enumerate() {
        if value.is_some() {
            bitmap[index / 8] |= 1 << (index % 8);
        }
    }
    out.extend_from_slice(&bitmap);
    for value in values.iter().flatten() {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

/// Decode a column written by [`encode_column`].
pub fn decode_column(bytes: &[u8]) -> Option<Vec<Option<f64>>> {
    if bytes.len() < 8 {
        return None;
    }
    let rows = u32::from_le_bytes(bytes[0..4].try_into().ok()?) as usize;
    let present = u32::from_le_bytes(bytes[4..8].try_into().ok()?) as usize;
    let bitmap_len = rows.div_ceil(8);
    if bytes.len() < 8 + bitmap_len + present * 8 {
        return None;
    }
    let bitmap = &bytes[8..8 + bitmap_len];
    let mut cursor = 8 + bitmap_len;
    let mut out: Vec<Option<f64>> = Vec::with_capacity(rows);
    for index in 0..rows {
        let is_present = bitmap[index / 8] & (1 << (index % 8)) != 0;
        if is_present {
            let slice = bytes.get(cursor..cursor + 8)?;
            cursor += 8;
            out.push(Some(f64::from_le_bytes(slice.try_into().ok()?)));
        } else {
            out.push(None);
        }
    }
    Some(out)
}

/// Read one column from Redis —— `None` = 没命中**或**出错了（fail-open）。
pub async fn get_column(redis: Option<&ConnectionManager>, key: &str) -> Option<Vec<u8>> {
    let mut conn = redis?.clone();
    let key = column_key(key);
    match conn.get::<_, Option<Vec<u8>>>(&key).await {
        Ok(value) => value,
        Err(err) => {
            // ★ 缓存故障**不许**变成业务故障 —— 记一条日志，继续现算。
            tracing::warn!(err = %err, key = %key, "factor cache: read failed, falling back");
            None
        }
    }
}

/// Write one column into Redis —— `false` = 没写进去（fail-open）。
pub async fn put_column(redis: Option<&ConnectionManager>, key: &str, bytes: &[u8]) -> bool {
    put_column_with_ttl(redis, key, bytes, COLUMN_TTL_SECS).await
}

/// Write one column into Redis with an explicit TTL —— `false` = 没写进去
/// （fail-open）。
pub async fn put_column_with_ttl(
    redis: Option<&ConnectionManager>,
    key: &str,
    bytes: &[u8],
    ttl_secs: u64,
) -> bool {
    let Some(mut conn) = redis.cloned() else {
        return false;
    };
    let key = column_key(key);
    let result: redis::RedisResult<()> = conn.set_ex::<_, _, ()>(&key, bytes, ttl_secs).await;
    if let Err(err) = result {
        tracing::warn!(err = %err, key = %key, "factor cache: write failed, ignoring");
        return false;
    }
    true
}

/// Read one report from Redis —— `None` = 没命中**或**出错了（fail-open）。
pub async fn get_report(redis: Option<&ConnectionManager>, key: &str) -> Option<String> {
    let mut conn = redis?.clone();
    let key = report_key(key);
    match conn.get::<_, Option<String>>(&key).await {
        Ok(value) => value,
        Err(err) => {
            tracing::warn!(err = %err, key = %key, "factor report cache: read failed, ignoring");
            None
        }
    }
}

/// Write one report into Redis —— `false` = 没写进去（fail-open）。
pub async fn put_report(redis: Option<&ConnectionManager>, key: &str, body: &str) -> bool {
    let Some(mut conn) = redis.cloned() else {
        return false;
    };
    let key = report_key(key);
    let result: redis::RedisResult<()> = conn.set_ex::<_, _, ()>(&key, body, REPORT_TTL_SECS).await;
    if let Err(err) = result {
        tracing::warn!(err = %err, key = %key, "factor report cache: write failed, ignoring");
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ★ 键必须对「**依赖列变了**」敏感 —— 否则复用到旧值。
    #[test]
    fn the_key_follows_the_dependency_hashes() {
        let revisions = BTreeMap::from([("daily_bars".to_string(), 3)]);
        let deps = vec![("close".to_string(), "h1".to_string())];
        let base = fingerprint("ma20", 1, "ma(close,20)", &deps, 100, &revisions, "rows");

        // 依赖列的内容变了 ⇒ 键变了。
        let other = fingerprint(
            "ma20",
            1,
            "ma(close,20)",
            &[("close".to_string(), "h2".to_string())],
            100,
            &revisions,
            "rows",
        );
        assert_ne!(base, other);

        // 定义变了（版本 / 公式）⇒ 键变了。
        assert_ne!(
            base,
            fingerprint("ma20", 2, "ma(close,20)", &deps, 100, &revisions, "rows")
        );
        assert_ne!(
            base,
            fingerprint("ma20", 1, "ma(close,10)", &deps, 100, &revisions, "rows")
        );

        // 数据代次变了 ⇒ 键变了。
        assert_ne!(
            base,
            fingerprint(
                "ma20",
                1,
                "ma(close,20)",
                &deps,
                100,
                &BTreeMap::from([("daily_bars".to_string(), 4)]),
                "rows"
            )
        );

        // ★ 行身份变了 ⇒ 键变了（**行数一样也不行** —— 那是别的面板的行）。
        assert_ne!(
            base,
            fingerprint(
                "ma20",
                1,
                "ma(close,20)",
                &deps,
                100,
                &revisions,
                "other-rows"
            )
        );

        // 同样的输入 ⇒ 同样的键。
        assert_eq!(
            base,
            fingerprint("ma20", 1, "ma(close,20)", &deps, 100, &revisions, "rows")
        );
    }

    /// ★ 依赖的**顺序**不是身份 —— 列的内容才是。
    #[test]
    fn the_key_does_not_depend_on_the_dependency_order() {
        let revisions = BTreeMap::from([("daily_bars".to_string(), 3)]);
        let a = fingerprint(
            "x",
            1,
            "f",
            &[
                ("close".to_string(), "h1".to_string()),
                ("open".to_string(), "h2".to_string()),
            ],
            10,
            &revisions,
            "rows",
        );
        let b = fingerprint(
            "x",
            1,
            "f",
            &[
                ("open".to_string(), "h2".to_string()),
                ("close".to_string(), "h1".to_string()),
            ],
            10,
            &revisions,
            "rows",
        );
        assert_eq!(a, b);
    }

    /// ★ 二进制编码要**无损**地往返 —— 缓存错了比不缓存更糟。
    #[test]
    fn the_column_encoding_round_trips() {
        let values = vec![Some(1.5), None, Some(-0.25), Some(0.0), None];
        let bytes = encode_column(&values);
        let back = decode_column(&bytes).expect("decodes");
        assert_eq!(back, values);

        // 空列。
        assert_eq!(decode_column(&encode_column(&[])), Some(Vec::new()));

        // 截断的字节 ⇒ `None`（不许读出半截数据）。
        let mut truncated = encode_column(&values);
        truncated.truncate(truncated.len() - 3);
        assert!(decode_column(&truncated).is_none());
    }

    /// ★ 键名严格三段式（AGENTS.md §3）。
    #[test]
    fn the_redis_keys_are_three_segments() {
        assert_eq!(column_key("abc"), "factor:column:abc");
        assert_eq!(report_key("abc"), "factor:report:abc");
    }

    /// ★★ **fail-open**：Redis 不可用（`None`）⇒ 读不到 / 写不进，
    ///   **不报错** —— 缓存是加速器，不是功能。
    #[tokio::test]
    async fn a_missing_redis_is_fail_open() {
        assert!(get_column(None, "abc").await.is_none());
        assert!(!put_column(None, "abc", &[1, 2, 3]).await);
        assert!(get_report(None, "abc").await.is_none());
        assert!(!put_report(None, "abc", "{}").await);
    }
}
