/**
 * 点位提醒 —— 关键价位的关注清单。
 *
 * 用户在个股分析页勾选的价位保存在浏览器本地（localStorage），实时行情
 * 穿过该价位时弹一条 toast 提醒。清单按标的分开存，键名沿用
 * 「域:子域:标识」的三段式风格。
 *
 * 这里只做「到价提醒」，不产生任何买卖建议。
 */

export type AlertSide = 'above' | 'below';

export interface LevelAlert {
  /** 价位 */
  value: number;
  /** 人类可读的来源标签，如「枢轴点 R1」 */
  label: string;
  /** 分组 key —— 对应后端的 level_type */
  group: string;
  /**
   * 价位在现价上方（above）还是下方（below）。
   * above：价格下穿该位时提醒；below：价格上穿该位时提醒。
   */
  side: AlertSide;
}

const KEY_PREFIX = 'stock-pilot.level-alerts:';

function storageKey(code: string): string {
  return KEY_PREFIX + code;
}

function isLevelAlert(value: unknown): value is LevelAlert {
  if (!value || typeof value !== 'object') return false;
  const a = value as Partial<LevelAlert>;
  return (
    typeof a.value === 'number' &&
    Number.isFinite(a.value) &&
    typeof a.label === 'string' &&
    typeof a.group === 'string' &&
    (a.side === 'above' || a.side === 'below')
  );
}

/** 读取某只标的的关注价位。 */
export function readLevelAlerts(code: string): LevelAlert[] {
  if (typeof window === 'undefined') return [];
  try {
    const raw = window.localStorage.getItem(storageKey(code));
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(isLevelAlert);
  } catch {
    return [];
  }
}

/** 写回某只标的的关注价位。 */
export function writeLevelAlerts(code: string, alerts: LevelAlert[]): void {
  if (typeof window === 'undefined') return;
  try {
    window.localStorage.setItem(storageKey(code), JSON.stringify(alerts));
  } catch {
    /* 隐私模式 / 配额满 —— 提醒退化为页面内的临时状态 */
  }
}

/** 同一个价位只认一条（分组 + 价格）。 */
export function isWatched(
  alerts: LevelAlert[],
  group: string,
  value: number,
): boolean {
  return alerts.some(
    (a) => a.group === group && Math.abs(a.value - value) < 1e-6,
  );
}

/** 新增或移除某个价位，返回写回后的清单。 */
export function toggleLevelAlert(code: string, alert: LevelAlert): LevelAlert[] {
  const current = readLevelAlerts(code);
  const next = isWatched(current, alert.group, alert.value)
    ? current.filter(
        (a) =>
          !(a.group === alert.group && Math.abs(a.value - alert.value) < 1e-6),
      )
    : [...current, alert];
  writeLevelAlerts(code, next);
  return next;
}

/**
 * 从清单里移除若干价位（提醒触发后一次性移除），返回写回后的清单。
 */
export function removeLevelAlerts(
  code: string,
  alerts: LevelAlert[],
  removing: LevelAlert[],
): LevelAlert[] {
  const next = alerts.filter(
    (a) =>
      !removing.some(
        (r) => r.group === a.group && Math.abs(r.value - a.value) < 1e-6,
      ),
  );
  writeLevelAlerts(code, next);
  return next;
}

/**
 * 价格是否穿过某个关注价位。
 *
 * `prev` 是上一次的价格，`price` 是最新价格。向上穿过下方位（below）
 * 与向下穿过上方位（above）各算一次穿越。
 */
export function crossedLevels(
  alerts: LevelAlert[],
  prev: number,
  price: number,
): LevelAlert[] {
  if (!Number.isFinite(prev) || !Number.isFinite(price) || prev === price) {
    return [];
  }
  return alerts.filter((a) =>
    a.side === 'below'
      ? prev < a.value && price >= a.value
      : prev > a.value && price <= a.value,
  );
}
