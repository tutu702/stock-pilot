//! 探针：polars 0.49.1 的 **agg 上下文**能做什么（截面算子的实现前提）。
//!
//! 因子平台的截面算子（`cs_rank` / `cs_zscore`）要靠 `group_by(date).agg(...)`
//! 求值（§18.2：`over("date")` 不切窗口）。这里回答两个问题：
//!
//! 1. `agg` 里能不能把「分组统计」与「逐列值」混在一个表达式里（广播）？
//! 2. `rank()` 在 agg 上下文里是**逐行**的吗（而不是每组一个标量）？

use polars::prelude::*;

fn frame() -> DataFrame {
    DataFrame::new(vec![
        Column::from(Series::new("date".into(), [1i32, 1, 2, 2])),
        Column::from(Series::new("x".into(), [1.0f64, 3.0, 10.0, 20.0])),
    ])
    .unwrap()
}

#[test]
fn rank_inside_agg_is_per_row() {
    let out = frame()
        .lazy()
        .group_by(["date"])
        .agg([
            col("x"),
            col("x").rank(RankOptions::default(), None).alias("r"),
        ])
        .explode(["r"])
        .sort(["date", "x"], SortMultipleOptions::default())
        .collect()
        .unwrap();
    println!("rank:\n{}", out);
    assert_eq!(out.height(), 4);
}

#[test]
fn a_group_statistic_can_be_broadcast_over_the_group_rows() {
    let out = frame()
        .lazy()
        .group_by(["date"])
        .agg([col("x"), (col("x") - col("x").mean()).alias("z")])
        .explode(["z"])
        .sort(["date", "x"], SortMultipleOptions::default())
        .collect();
    println!("zscore:\n{:?}", out.map(|d| d.to_string()));
}

#[test]
fn a_zscore_with_std_also_broadcasts() {
    let out = frame()
        .lazy()
        .group_by(["date"])
        .agg([
            col("x"),
            ((col("x") - col("x").mean()) / col("x").std(1)).alias("z"),
        ])
        .explode(["x", "z"])
        .sort(["date", "x"], SortMultipleOptions::default())
        .collect();
    println!("zscore-std:\n{:?}", out.map(|d| d.to_string()));
}

#[test]
fn a_quantile_does_not_broadcast() {
    let out = frame()
        .lazy()
        .group_by(["date"])
        .agg([
            col("x"),
            col("x")
                .quantile(lit(0.5), QuantileMethod::Linear)
                .alias("q"),
        ])
        .explode(["x", "q"])
        .collect();
    println!("quantile:\n{:?}", out.map(|d| d.to_string()));
}
