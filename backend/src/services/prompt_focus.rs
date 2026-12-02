//! 用户关注点注入 —— 报告类提示词的共用件。
//!
//! 关注点命中「买卖 / 仓位 / 目标价 / 预测」黑名单时，**不静默丢弃**，而是
//! 要求模型把问题转写为客观的技术/财务状态、关键价位、风险因素与条件情景。
//! 这是「不提供荐股」与「不拒绝用户」之间的平衡点。

/// 关注点里出现这些词时，追加「转写为客观分析」的指令。
pub const FOCUS_BLOCKLIST: &[&str] = &[
    // 仓位与操作
    "买入",
    "卖出",
    "加仓",
    "减仓",
    "轻仓",
    "重仓",
    "半仓",
    "全仓",
    "仓位",
    "止损",
    "止盈",
    "操作建议",
    "买卖点",
    "买卖区间",
    "建仓",
    "平仓",
    "清仓",
    "调仓",
    "下单",
    "交易计划",
    // 方向与节奏
    "追高",
    "低吸",
    "反包",
    "抄底",
    "逃顶",
    "进攻",
    "防守",
    "明日基调",
    // 风格偏好
    "激进",
    "稳健",
    "保守",
    // 目标与预测
    "目标价",
    "能涨",
    "会跌",
    "预测涨",
    "预测跌",
    // 荐股
    "荐股",
    "推荐买",
    "推荐卖",
    "值得投资",
    "现在买",
    "可以买",
    "能买",
    "要不要买",
    "买吗",
    "卖吗",
];

/// 规范化关注点：折叠空白、裁剪长度。
pub fn sanitize_focus(focus: &str) -> String {
    let text = focus.split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(500).collect()
}

/// 关注点是否命中黑名单。
pub fn hits_blocklist(focus: &str) -> bool {
    FOCUS_BLOCKLIST.iter().any(|w| focus.contains(w))
}

/// 构建关注点指令。空关注点返回空串（调用方直接跳过这一段）。
pub fn build_focus_instruction(focus: &str, report_name: &str) -> String {
    let text = sanitize_focus(focus);
    if text.is_empty() {
        return String::new();
    }

    let mut lines = vec![
        "## 用户关注重点（必须优先回应）".to_string(),
        format!("用户关注：{text}"),
        format!(
            "请在完整{report_name}最前面先输出 `### 0. 🔎 关注重点回应`，用 2-4 条带具体数据的结论直接回应；随后继续完成既定报告结构，并在相关章节加深分析。不要只复述问题。"
        ),
    ];
    if hits_blocklist(&text) {
        lines.push(
            "该关注点含有买卖、仓位、目标价或预测类表达。不得给出相应操作结论；请将其转换为客观的技术/财务状态、关键价位、风险因素和条件情景后回应。"
                .to_string(),
        );
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_focus_produces_no_instruction() {
        assert_eq!(build_focus_instruction("", "大盘复盘报告"), "");
        assert_eq!(build_focus_instruction("   ", "大盘复盘报告"), "");
    }

    #[test]
    fn focus_is_sanitised() {
        assert_eq!(sanitize_focus("  看看\n  银行  "), "看看 银行");
        let long = "x".repeat(900);
        assert_eq!(sanitize_focus(&long).chars().count(), 500);
    }

    #[test]
    fn blocklist_catches_trading_intent() {
        assert!(hits_blocklist("现在能买吗"));
        assert!(hits_blocklist("给个目标价"));
        assert!(hits_blocklist("建议加仓"));
        assert!(!hits_blocklist("银行板块的资金流入情况"));
    }

    #[test]
    fn blocked_focus_adds_the_rewrite_instruction() {
        let text = build_focus_instruction("现在该加仓吗", "大盘复盘报告");
        assert!(text.contains("🔎 关注重点回应"));
        assert!(text.contains("不得给出相应操作结论"));
    }

    #[test]
    fn clean_focus_has_no_rewrite_instruction() {
        let text = build_focus_instruction("关注银行板块", "大盘复盘报告");
        assert!(text.contains("🔎 关注重点回应"));
        assert!(!text.contains("不得给出相应操作结论"));
    }
}
