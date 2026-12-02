/**
 * 点位提醒弹窗 —— 勾选关键价位，行情穿越时弹 toast 提醒。
 *
 * 布局：
 *   ┌ 点位提醒 · 风华高科 000636.SZ ────────────── ✕ ┐
 *   │ 当前价 32.10            已关注 2 个价位         │
 *   ├─────────────────────────────────────────────────┤
 *   │ 压力位                                          │
 *   │  39.67  枢轴点 R1        +23.6%        🔔       │
 *   │ 支撑位                                          │
 *   │  28.40  布林下轨        -11.5%        🔔       │
 *   └─────────────────────────────────────────────────┘
 *
 * 价位来自 GET /stocks/:code/levels —— 与个股页「关键价位」同一套数据，
 * 两边不会打架。清单存在浏览器本地。
 */

import { useMemo } from 'react';
import { useQuery } from '@tanstack/react-query';

import { stocksApi, type PriceLevel } from '../../api/stocks';
import { formatSymbol } from '../../lib/board';
import { fmtDistance, levelGroup, splitBySide } from '../../lib/levels';
import { LevelAlert, isWatched } from '../../lib/levelAlerts';

import styles from './LevelAlertDialog.module.css';

/** 弹窗里展示的分组 —— 只挑交易员最常用的几组，避免一屏数字。 */
const SHOWN_GROUPS = ['sr', 'pivot', 'extreme', 'boll', 'atr_stop', 'round'] as const;

/** 每组最多列出的价位数。 */
const MAX_PER_GROUP = 4;

export interface LevelAlertDialogProps {
  code: string;
  name: string;
  /** 已关注的价位。 */
  alerts: LevelAlert[];
  /** 勾选 / 取消勾选某个价位。 */
  onToggle: (alert: LevelAlert) => void;
  onClose: () => void;
}

/** Bell glyph — "watch this level". */
function BellIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M6 16V10a6 6 0 1 1 12 0v6l1.5 2H4.5z" />
      <path d="M10 20a2 2 0 0 0 4 0" />
    </svg>
  );
}

/** Bell glyph with a slash — "stop watching". */
function BellOffIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M6 16V10a6 6 0 0 1 9.3-5" />
      <path d="M18 12.5V16l1.5 2H8" />
      <path d="M10 20a2 2 0 0 0 4 0" />
      <path d="M3 3l18 18" />
    </svg>
  );
}

export default function LevelAlertDialog({
  code,
  name,
  alerts,
  onToggle,
  onClose,
}: LevelAlertDialogProps) {
  const levelsQ = useQuery({
    queryKey: ['stocks', code, 'levels', 'alert'],
    queryFn: () => stocksApi.levels(code, { days: 250 }),
    enabled: Boolean(code),
    staleTime: 60_000,
  });

  const close = levelsQ.data?.close ?? null;
  const levels = levelsQ.data?.levels ?? {};

  const { resistances, supports } = useMemo(() => {
    const picked: PriceLevel[] = [];
    for (const group of SHOWN_GROUPS) {
      const list = levels[group] ?? [];
      picked.push(...list.slice(0, MAX_PER_GROUP));
    }
    return splitBySide(picked);
  }, [levels]);

  const toAlert = (level: PriceLevel): LevelAlert => {
    const groupLabel = levelGroup(level.type)?.label ?? level.type;
    return {
      value: level.value,
      label: groupLabel + ' ' + level.label,
      group: level.type,
      side: level.side === 'resistance' ? 'above' : 'below',
    };
  };

  const renderRow = (level: PriceLevel) => {
    const alert = toAlert(level);
    const watched = isWatched(alerts, alert.group, alert.value);
    return (
      <li key={level.type + '-' + level.value.toFixed(2)} className={styles.row}>
        <span className={styles.value}>{level.value.toFixed(2)}</span>
        <span className={styles.label}>{alert.label}</span>
        <span className={styles.distance}>
          {close ? fmtDistance(level.value, close) : ''}
        </span>
        <button
          type="button"
          className={watched ? styles.watchOn : styles.watchOff}
          onClick={() => onToggle(alert)}
          aria-pressed={watched}
          aria-label={(watched ? '取消关注 ' : '关注 ') + alert.label}
          title={watched ? '取消关注' : '加入提醒'}
          data-testid={'level-alert-toggle-' + level.type + '-' + level.value.toFixed(2)}
        >
          {watched ? <BellIcon /> : <BellOffIcon />}
        </button>
      </li>
    );
  };

  return (
    <div
      className={styles.overlay}
      role="dialog"
      aria-label="点位提醒"
      onClick={onClose}
    >
      <div className={styles.panel} onClick={(e) => e.stopPropagation()}>
        <header className={styles.header}>
          <div>
            <h2 className={styles.title}>点位提醒</h2>
            <p className={styles.subtitle}>
              {name} {formatSymbol(code)} · 已关注 {alerts.length} 个价位
            </p>
          </div>
          <button
            type="button"
            className={styles.close}
            onClick={onClose}
            aria-label="关闭"
          >
            ✕
          </button>
        </header>

        <div className={styles.body}>
          {levelsQ.isLoading && <p className={styles.hint}>正在计算关键价位…</p>}

          {levelsQ.isError && (
            <p className={styles.hint}>关键价位加载失败，请稍后再试。</p>
          )}

          {!levelsQ.isLoading && !levelsQ.isError && close != null && (
            <p className={styles.hint}>
              当前价 {close.toFixed(2)} —— 勾选价位后，行情穿越该位会弹提醒。
            </p>
          )}

          {resistances.length > 0 && (
            <section className={styles.section}>
              <h3 className={styles.sectionTitle}>压力位</h3>
              <ul className={styles.list}>{resistances.map(renderRow)}</ul>
            </section>
          )}

          {supports.length > 0 && (
            <section className={styles.section}>
              <h3 className={styles.sectionTitle}>支撑位</h3>
              <ul className={styles.list}>{supports.map(renderRow)}</ul>
            </section>
          )}

          {!levelsQ.isLoading &&
            !levelsQ.isError &&
            resistances.length === 0 &&
            supports.length === 0 && (
              <p className={styles.hint}>该标的暂无可用的关键价位。</p>
            )}
        </div>

        <footer className={styles.footer}>
          <p className={styles.note}>
            提醒只在本地生效，仅客观提示价格到达某个价位，不构成投资建议。
          </p>
          <button type="button" className={styles.done} onClick={onClose}>
            完成
          </button>
        </footer>
      </div>
    </div>
  );
}
