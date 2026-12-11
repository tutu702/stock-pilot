//! Polars 0.49.1 的**分组求值语义**探针（方案 §6.4.3 的实测依据）。
//!
//! 这不是随手写的小测试，而是**锁住一个踩过的坑**：
//!
//! ★ polars 0.49.1 里 `expr.rolling_*(..).over("symbol")` **不会**按 symbol
//!   切窗口 —— 窗口函数是在**整张表**上算完再映射回分组，于是窗口会跨到
//!   上一只票。`cum_sum` / `rank` 同理。
//!
//!   唯一正确的按标的切窗口的办法是 `group_by(symbol).agg(expr)`：聚合上下文
//!   把表达式在**分组切片**上求值，再 `explode` 回逐行。
//!
//!   因子平台（`services/factor/materialize.rs`）就是按后者实现的；这个文件
//!   把「前者不成立」钉死，避免有人照着文档里的 `rolling_*_by` 写法再踩一次。

use polars::prelude::*;

fn frame() -> DataFrame {
    DataFrame::new(vec![
        Column::from(Series::new("symbol".into(), ["a", "a", "b", "b"])),
        Column::from(Series::new("close".into(), [1.0f64, 2.0, 3.0, 4.0])),
    ])
    .unwrap()
}

fn rolling_options() -> RollingOptionsFixedWindow {
    RollingOptionsFixedWindow {
        window_size: 2,
        min_periods: 1,
        weights: None,
        center: false,
        fn_params: None,
    }
}

#[test]
fn over_does_not_partition_the_rolling_window() {
    let out = frame()
        .lazy()
        .with_columns([col("close")
            .rolling_mean(rolling_options())
            .over("symbol")
            .alias("ma")])
        .collect()
        .unwrap();
    let ma: Vec<Option<f64>> = out
        .column("ma")
        .unwrap()
        .f64()
        .unwrap()
        .into_iter()
        .collect();
    // b 的第一根是 2.5 —— 它把 a 的最后一根(2.0)算进了窗口。
    // 分组正确的话应该是 3.0。
    assert!(
        (ma[2].unwrap() - 2.5).abs() < 1e-9,
        "over() 竟然按组切了窗口: {ma:?}"
    );
}

#[test]
fn group_by_agg_explode_partitions_the_rolling_window() {
    let out = frame()
        .lazy()
        .group_by(["symbol"])
        .agg([col("close").rolling_mean(rolling_options()).alias("ma")])
        .explode(["ma"])
        .sort(["symbol"], SortMultipleOptions::default())
        .collect()
        .unwrap();
    let ma: Vec<Option<f64>> = out
        .column("ma")
        .unwrap()
        .f64()
        .unwrap()
        .into_iter()
        .collect();
    assert!((ma[0].unwrap() - 1.0).abs() < 1e-9);
    assert!((ma[1].unwrap() - 1.5).abs() < 1e-9);
    // b 的窗口只含 b 自己的两根。
    assert!(
        (ma[2].unwrap() - 3.0).abs() < 1e-9,
        "group_by 聚合切错了窗口: {ma:?}"
    );
    assert!((ma[3].unwrap() - 3.5).abs() < 1e-9);
}
