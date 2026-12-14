/**
 * 看板的日期选择器 —— 「看哪天的行情」。
 *
 * 值是 `YYYY-MM-DD` —— **生效的那一天**(实时视图 = 今天)。
 *
 * ★ 上界是**今天**(不许看未来), 下界由后端给的 `min` 决定(本地日线最早
 *   覆盖的那天)。**中间的日子都可以选** —— 本地没有的那天, 后端会
 *   **去数据源补齐**(见 `services/market_backfill`), 不是一句「没有数据」。
 *
 * 选了非交易日(周末/节假日)时, 页面会显示后端给的**落点**(最近的交易日)
 * —— 这里只负责**收集**用户的选择, 落到哪一天由后端说了算。
 *
 * ★ 显示的值必须是**生效的那一天** —— 输入框显示 12-09、页头显示 12-10
 *   这种不一致, 用户会读成「日期没生效」。
 */

import styles from './DatePicker.module.css';

interface Props {
  /** 生效的那一天 —— `YYYY-MM-DD`(实时视图 = 今天)。 */
  value: string;
  /** 用户改日期。 */
  onChange: (value: string) => void;
  /** 今天(服务端 CST)—— 输入框的上界。 */
  today: string;
  /** 最早可选的一天(本地宽表的第一天)。 */
  min?: string;
  /** 最晚可选的一天 —— 默认今天。 */
  max?: string;
  /** 提示语(比如「所选日期不是交易日, 已落到最近的交易日」)。 */
  hint?: string;
}

export default function DatePicker({
  value,
  onChange,
  today,
  min,
  max,
  hint,
}: Props) {
  return (
    <div className={styles.picker} data-testid="market-date-picker">
      <span className={styles.label}>日期</span>
      <input
        type="date"
        className={styles.input}
        value={value || today}
        min={min}
        max={max}
        onChange={(e) => onChange(e.target.value)}
        aria-label="行情日期"
        data-testid="market-date-input"
      />
      {hint && <span className={styles.hint}>{hint}</span>}
    </div>
  );
}
