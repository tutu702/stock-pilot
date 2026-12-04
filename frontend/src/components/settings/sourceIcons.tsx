/**
 * 数据源面板的图标集。
 *
 * 键有两种: **能力视图 id**(参考实现的 `daily` / `adj_factor` / …)与
 * **后端 Dataset id**(`kline` / `realtime` / …)。同义的能力共用一个图标。
 * 全部是 24×24 的描边 SVG, 颜色走 `currentColor` —— 不写死色值。
 */

import type { ReactNode } from 'react';

interface IconProps {
  size?: number;
}

/** 能力图标路径表(视图 id 与 Dataset id 共用一张表)。 */
const ICON_PATHS: Record<string, ReactNode> = {
  // 日K —— K 线
  daily: (
    <>
      <rect x="6.5" y="7" width="4" height="10" rx="1" />
      <path d="M8.5 4v3M8.5 17v3" />
    </>
  ),
  kline: (
    <>
      <rect x="6.5" y="7" width="4" height="10" rx="1" />
      <path d="M8.5 4v3M8.5 17v3" />
    </>
  ),
  // 日K同步 —— 宽表
  daily_bars: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M3 9.5h18M9.5 9.5V20" />
    </>
  ),
  // 除权因子 —— 天平
  adj_factor: (
    <>
      <path d="M12 4v16M6 20h12" />
      <path d="M4 9h16M4 9l-2 5a3 3 0 0 0 4 0L4 9zM20 9l-2 5a3 3 0 0 0 4 0L20 9z" />
    </>
  ),
  // 实时行情 —— 全市场快照
  realtime: (
    <>
      <circle cx="12" cy="12" r="2" />
      <path d="M7.6 7.6a6.2 6.2 0 0 0 0 8.8M16.4 7.6a6.2 6.2 0 0 1 0 8.8" />
      <path d="M4.8 4.8a10.2 10.2 0 0 0 0 14.4M19.2 4.8a10.2 10.2 0 0 1 0 14.4" />
    </>
  ),
  // 分钟K —— 时钟
  minute: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M12 7.5V12l3.2 2" />
    </>
  ),
  intraday: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M12 7.5V12l3.2 2" />
    </>
  ),
  // 五档盘口 —— 档位行
  depth5: (
    <>
      <path d="M3 6h18M3 12h18M3 18h18" />
      <path d="M6 6h.01M6 12h.01M6 18h.01" />
    </>
  ),
  // 全量分钟 —— 叠加的分钟
  full_minute: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M12 7.5V12l3.2 2M5 5l14 14" />
    </>
  ),
  // 财务数据 —— 票据
  financial: (
    <>
      <rect x="2.5" y="6" width="19" height="12" rx="2" />
      <circle cx="12" cy="12" r="2.4" />
      <path d="M6 12h.01M18 12h.01" />
    </>
  ),
  financials: (
    <>
      <rect x="2.5" y="6" width="19" height="12" rx="2" />
      <circle cx="12" cy="12" r="2.4" />
      <path d="M6 12h.01M18 12h.01" />
    </>
  ),
  // 指数行情 —— 柱状
  indices: (
    <>
      <path d="M3 20h18" />
      <path d="M7 20v-6M12 20V7M17 20v-9" />
    </>
  ),
  // 市场统计 —— 饼
  stats: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 3v9h9" />
    </>
  ),
  // 涨跌幅榜 —— 上升
  rank: (
    <>
      <path d="M3 17l6-6 4 4 7.5-7.5" />
      <path d="M15.5 7.5H21V13" />
    </>
  ),
  // 行业成分 —— 宫格
  boards: (
    <>
      <rect x="3" y="3" width="7.5" height="7.5" rx="1.5" />
      <rect x="13.5" y="3" width="7.5" height="7.5" rx="1.5" />
      <rect x="3" y="13.5" width="7.5" height="7.5" rx="1.5" />
      <rect x="13.5" y="13.5" width="7.5" height="7.5" rx="1.5" />
    </>
  ),
  // 标的维表 —— 清单
  instruments: (
    <>
      <path d="M8.5 6h12M8.5 12h12M8.5 18h12" />
      <circle cx="4" cy="6" r="1" />
      <circle cx="4" cy="12" r="1" />
      <circle cx="4" cy="18" r="1" />
    </>
  ),
};

/** 兜底图标 —— 未知 id 时画一个圆点, 不至于开天窗。 */
const FALLBACK = <circle cx="12" cy="12" r="4" />;

/** 能力图标 —— 视图 id 或 Dataset id。 */
export function CapabilityIcon({ id, size = 14 }: IconProps & { id: string }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.7}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      {ICON_PATHS[id] ?? FALLBACK}
    </svg>
  );
}

/** 数据源 —— 数据库。 */
export function SourceIcon({ size = 14 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth={1.7} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <ellipse cx="12" cy="6" rx="8" ry="3" />
      <path d="M4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6" />
      <path d="M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3" />
    </svg>
  );
}

/** 能力路由 —— 洗牌(独立切换)。 */
export function RoutingIcon({ size = 14 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth={1.7} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M16 3h5v5M4 20L21 3M21 16v5h-5M15 15l6 6M4 4l5 5" />
    </svg>
  );
}

/** 数据源详情 —— 闪电。 */
export function BoltIcon({ size = 14 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth={1.7} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M13 2L4 14h7l-1 8 9-12h-7l1-8z" />
    </svg>
  );
}

/** API Key —— 钥匙。 */
export function KeyIcon({ size = 14 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth={1.7} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="8" cy="15" r="4" />
      <path d="M11 12l8.5-8.5M17 5l2 2-2 2-2-2" />
    </svg>
  );
}

/** 显示 / 隐藏 Key —— 眼睛。 */
export function EyeIcon({ size = 14 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth={1.7} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M2 12s3.6-7 10-7 10 7 10 7-3.6 7-10 7-10-7-10-7z" />
      <circle cx="12" cy="12" r="3" />
    </svg>
  );
}

/** 清除 —— 垃圾桶。 */
export function TrashIcon({ size = 14 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth={1.7} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M4 7h16M9 7V4.5h6V7M6.5 7l1 13h9l1-13" />
    </svg>
  );
}

/** 保存 —— 软盘。 */
export function SaveIcon({ size = 14 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth={1.7} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M5 3h11l3 3v15H5V3z" />
      <path d="M8.5 3v5.5h7V3M8.5 21v-6h7v6" />
    </svg>
  );
}

/** 重新加载 —— 循环箭头。 */
export function RefreshIcon({ size = 14 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth={1.7} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M20.5 12a8.5 8.5 0 1 1-2.9-6.4L21 8" />
      <path d="M21 3v5h-5" />
    </svg>
  );
}

/** 能力已就绪 —— 对勾。 */
export function CheckIcon({ size = 12 }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor"
      strokeWidth={2.4} strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M4.5 12.5l5 5 10-11" />
    </svg>
  );
}
