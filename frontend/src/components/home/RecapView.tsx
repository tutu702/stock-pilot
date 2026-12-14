/**
 * AI 复盘（整页视图）。
 *
 * 布局参照参考界面（开始界面）：
 *   ┌──────────────────────────────────────────────────────────────┐
 *   │ 大盘复盘 · 2026-11-27 · 情绪 偏暖      [刷新] [配置] [生成复盘]  │
 *   ├──────────────────────────────────────────────────────────────┤
 *   │ ✎ 可选:补充大盘复盘关注点,如「半导体板块持续性如何」「量能是否持续」│
 *   ├──────────────────────────────────┬───────────────────────────┤
 *   │            [📖]                 │ ↺ 历史大盘复盘 (3)         │
 *   │           大盘复盘              │  [86] 强势     2026-11-27 │
 *   │  一键生成今日盘后复盘报告 —— …     │       上 +3.73% 深 +7.24% │
 *   │  [📈][📊][🔥][💰][📰][📌][🎯][⚠️]  │       科 +14.21%           │
 *   │                                   │       11-30 20:31         │
 *   │  ✨ 点击右上角「生成复盘」开始      │                           │
 *   └──────────────────────────────────┴───────────────────────────┘
 *
 * 开始界面（还没有报告）时左栏是引导空态；生成之后换成报告正文。
 * 页头下面是一条**数据带**（情绪温度 + 指数 / 涨跌 / 涨停 / 成交）——
 * 不生成复盘也在，它说的是当前交易日的盘面；数据带里的数字就是报告
 * 引用的那批数字（同一份 overview，同一个 as_of）。
 * 报告正文是 SSE 流式 + 前端打字机实时出字，不读缓存。
 */

import { useEffect, useMemo, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import Markdown from '../Markdown';
import RecapPromptDialog from './RecapPromptDialog';
import { RecapReport, recapApi } from '../../api/recap';
import { useRecapStream } from '../../hooks/useRecapStream';
import { useTypewriter } from '../../hooks/useTypewriter';
import styles from './HomeTools.module.css';

/** The emotion score is a heat gauge — hot is red, cold is green
 *  (A-share convention). */
function scoreClass(score: number): string {
  if (score >= 70) return styles.scoreHot;
  if (score >= 55) return styles.scoreWarm;
  if (score >= 45) return styles.scoreNeutral;
  if (score >= 30) return styles.scoreCold;
  return styles.scoreIce;
}

/** The filled badge used in the history list — the heat gauge as a chip. */
function badgeClass(score: number): string {
  if (score >= 70) return styles.badgeHot;
  if (score >= 55) return styles.badgeWarm;
  if (score >= 45) return styles.badgeNeutral;
  if (score >= 30) return styles.badgeCold;
  return styles.badgeIce;
}

/** @@+1.23%@@ — the overview's @@change_pct@@ is already a percent number. */
function fmtPct(v: number | null | undefined): string {
  if (v == null || !Number.isFinite(v)) return '—';
  return (v > 0 ? '+' : '') + v.toFixed(2) + '%';
}

/** @@12000 亿@@ — the amount is in yuan. */
function fmtAmount(yuan: number): string {
  if (!Number.isFinite(yuan) || yuan <= 0) return '—';
  if (yuan >= 1e12) return (yuan / 1e12).toFixed(2) + ' 万亿';
  return (yuan / 1e8).toFixed(0) + ' 亿';
}

/**
 * The index part of a report summary.
 *
 * The backend summary reads
 * @@上 +3.73%、深 +7.24% | 情绪强势(86) | 涨停68 | 成交12000亿@@ — the
 * history row only shows the leading index block.
 */
function indexLine(summary: string): string {
  if (!summary) return '';
  return summary.split('|')[0].replace(/、/g, ' ').trim();
}

/**
 * The index block, one span per token — the percentages wear the A-share
 * up / down colours, the index names stay neutral.
 */
function IndexLine({ summary }: { summary: string }) {
  const parts = indexLine(summary).split(/\s+/).filter(Boolean);
  if (parts.length === 0) return null;
  // 上 +3.73% 深 +7.24% — the index name and its percentage stay together
  // when the line wraps.
  const groups: string[][] = [];
  for (let i = 0; i < parts.length; i += 2) groups.push(parts.slice(i, i + 2));
  return (
    <span className={styles.historyIndex} data-testid="recap-index">
      {groups.map((group, i) => {
        const name = group[0];
        const pct = group[1];
        const tone = !pct ? '' : pct.startsWith('-') ? styles.down : styles.up;
        return (
          <span key={name + i} className={styles.historyIndexGroup}>
            <span>{name}</span>
            {pct && <span className={tone}>{pct}</span>}
          </span>
        );
      })}
    </span>
  );
}

/** @@11-30 20:31@@ — the archive timestamp, minute precision. */
function formatStamp(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  const mm = String(d.getMonth() + 1).padStart(2, '0');
  const dd = String(d.getDate()).padStart(2, '0');
  const hh = String(d.getHours()).padStart(2, '0');
  const mi = String(d.getMinutes()).padStart(2, '0');
  return mm + '-' + dd + ' ' + hh + ':' + mi;
}

/// 引导页的八项说明必须与提示词的输出规范一一对应 —— 介绍承诺了什么，
/// 报告就得给出什么，缺数据的口径在报告里明说「未接入」。
const HERO_FEATURES = [
  { icon: '📈', label: '指数概况' },
  { icon: '📊', label: '市场情绪' },
  { icon: '🔥', label: '板块主线' },
  { icon: '💰', label: '资金流向' },
  { icon: '📰', label: '消息催化' },
  { icon: '📌', label: '技术面' },
  { icon: '🎯', label: '投资洞察' },
  { icon: '⚠️', label: '风险提示' },
];

/** Open-book glyph — the recap hero. */
function BookIcon() {
  return (
    <svg width="34" height="34" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M4 5.5A1.5 1.5 0 0 1 5.5 4H11a2 2 0 0 1 2 2v13a1.6 1.6 0 0 0-1.6-1.6H4z" />
      <path d="M20 5.5A1.5 1.5 0 0 0 18.5 4H13a2 2 0 0 0-2 2v13a1.6 1.6 0 0 1 1.6-1.6H20z" />
    </svg>
  );
}

/** History glyph — the recap archive. */
function HistoryIcon() {
  return (
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M3.5 12a8.5 8.5 0 1 0 2.6-6.1" />
      <path d="M3.5 4.5v4h4" />
      <path d="M12 7.5V12l3 2" />
    </svg>
  );
}

/** Gear glyph — the prompt settings. */
function GearIcon() {
  return (
    <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="12" cy="12" r="3.2" />
      <path d="M19.4 15a1.7 1.7 0 0 0 .34 1.87l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.7 1.7 0 0 0-2.9 1.2V21a2 2 0 1 1-4 0v-.09a1.7 1.7 0 0 0-2.9-1.2l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.7 1.7 0 0 0 4.6 15a2 2 0 1 1 0-4 1.7 1.7 0 0 0 1.2-2.9l-.06-.06A2 2 0 1 1 8.57 5.2l.06.06a1.7 1.7 0 0 0 2.9-1.2V4a2 2 0 1 1 4 0v.09a1.7 1.7 0 0 0 2.9 1.2l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.7 1.7 0 0 0-1.2 2.9 2 2 0 1 1 0 4z" />
    </svg>
  );
}

/** The empty state — what the recap gives you, before it is generated. */
function RecapHero() {
  return (
    <div className={styles.hero} data-testid="recap-hero">
      <div className={styles.heroIcon} aria-hidden="true">
        <BookIcon />
        <span className={styles.heroSpark}>✦</span>
      </div>
      <h2 className={styles.heroTitle}>大盘复盘</h2>
      <p className={styles.heroDesc}>
        一键生成今日盘后复盘报告 —— 开头一句话定调,指数概况、市场情绪、板块主线、资金流向、消息催化、技术面逐项拆解,最后给出投资洞察与风险提示。
      </p>
      <ul className={styles.heroChips}>
        {HERO_FEATURES.map((f) => (
          <li key={f.label} className={styles.heroChip}>
            <span className={styles.heroChipIcon} aria-hidden="true">
              {f.icon}
            </span>
            <span className={styles.heroChipLabel}>{f.label}</span>
          </li>
        ))}
      </ul>
      <p className={styles.heroHint}>
        <span aria-hidden="true">✨</span> 点击右上角「生成复盘」开始
      </p>
    </div>
  );
}

export default function RecapView() {
  const qc = useQueryClient();
  const [focus, setFocus] = useState('');
  const [viewing, setViewing] = useState<RecapReport | null>(null);
  const [promptOpen, setPromptOpen] = useState(false);
  const { state, isStreaming, start, reset } = useRecapStream();
  // The body is revealed character by character while the model writes it.
  // Nothing is replayed from a cache — the view always shows the live
  // stream, or the archive the user explicitly opened.
  const live = useTypewriter(state.content, { streaming: isStreaming });

  const overview = useQuery({
    queryKey: ['recap', 'overview'],
    queryFn: () => recapApi.overview(),
    staleTime: 30_000,
  });

  const reports = useQuery({
    queryKey: ['recap', 'reports'],
    queryFn: () => recapApi.reports(),
  });

  // The overview strip above must quote the same numbers as the report —
  // the recap prompt is built from a fresh server-side overview, so drop
  // the cached one as soon as the stream lands.
  useEffect(() => {
    if (state.status === 'done') {
      void qc.invalidateQueries({ queryKey: ['recap', 'overview'] });
    }
  }, [state.status, qc]);

  const save = useMutation({
    mutationFn: (body: Parameters<typeof recapApi.save>[0]) => recapApi.save(body),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ['recap', 'reports'] });
    },
  });

  const remove = useMutation({
    mutationFn: (id: string) => recapApi.remove(id),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ['recap', 'reports'] });
    },
  });

  const items = reports.data?.reports ?? [];
  // A live stream always wins over an archived report.
  const body = isStreaming || !viewing ? live : viewing.content;
  const meta = viewing
    ? {
        emotion_score: viewing.emotion_score ?? 50,
        emotion_label: viewing.emotion_label,
        summary: viewing.summary,
      }
    : state.meta;

  const ov = overview.data;
  const asOf = ov?.as_of ?? state.meta?.as_of ?? null;
  // ★ 情绪口径只有一处 —— 与数据带同源（同一个 as_of 的 overview）。
  //   归档报告自己的情绪分在历史列表与报告摘要里, 不混进当前数据带:
  //   拿别的日期的分跟今天的盘面并排, 就是混口径。
  const scoreLabel = ov?.emotion.label || meta?.emotion_label || '—';

  const canSave = !isStreaming && body.trim().length > 0 && asOf != null;

  const onCopy = async () => {
    try {
      await navigator.clipboard.writeText(body);
    } catch {
      /* clipboard permission denied — the user can select the text */
    }
  };

  const onDownload = () => {
    const blob = new Blob([body], { type: 'text/markdown;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = 'market-recap-' + (asOf ?? 'latest') + '.md';
    a.click();
    URL.revokeObjectURL(url);
  };

  const overviewBlock = useMemo(() => {
    if (!ov) return null;
    return (
      <div className={styles.overview} data-testid="recap-overview">
        {/* ★ 情绪温度与下面的指数 / 涨跌 / 涨停 / 成交**同属一块数据带**
           —— 它们说的是同一天的盘面，分开放就是两组口径。
           数值取 overview 的情绪分（与这一带其余数字同源）。 */}
        <div
          className={styles.scoreBadge + ' ' + scoreClass(ov.emotion.score)}
          data-testid="recap-score"
        >
          <span className={styles.scoreValue}>{ov.emotion.score}</span>
          <span className={styles.scoreLabel}>情绪温度</span>
        </div>
        <span className={styles.ovDivider} />
        <div className={styles.ovStat}>
          <span className={styles.ovKey}>指数</span>
          <span className={styles.ovVal}>
            {ov.indices.map((idx) => (
              <span key={idx.code} className={styles.ovItem}>
                <span className={styles.ovTag}>{idx.name}</span>
                <span
                  className={(idx.change_pct ?? 0) >= 0 ? styles.up : styles.down}
                >
                  {fmtPct(idx.change_pct)}
                </span>
              </span>
            ))}
          </span>
        </div>
        <span className={styles.ovDivider} />
        <div className={styles.ovStat}>
          <span className={styles.ovKey}>涨跌</span>
          <span className={styles.ovVal}>
            <span className={styles.up}>{ov.breadth.up}</span>
            <span className={styles.slash}>/</span>
            <span className={styles.down}>{ov.breadth.down}</span>
          </span>
        </div>
        <span className={styles.ovDivider} />
        <div className={styles.ovStat}>
          <span className={styles.ovKey}>涨停</span>
          <span className={styles.ovVal}>
            <span className={styles.up}>{ov.limit.limit_up}</span>
            <span className={styles.ovKey}>封板</span>
            <span>{ov.limit.seal_rate.toFixed(0)}%</span>
          </span>
        </div>
        <span className={styles.ovDivider} />
        <div className={styles.ovStat}>
          <span className={styles.ovKey}>成交</span>
          <span className={styles.ovVal}>{fmtAmount(ov.total_amount)}</span>
        </div>
        {(ov.data_source === 'degraded' ||
          (ov.local_date != null && ov.local_date !== ov.as_of)) && (
          <span className={styles.degraded}>
            数据滞后
            {ov.local_date != null && ov.local_date !== ov.as_of
              ? '（本地数据停在 ' + ov.local_date + '）'
              : ''}
          </span>
        )}
      </div>
    );
  }, [ov]);

  // The data band quotes the numbers the report is built from. It is a
  // live market snapshot, so it shows whether or not a report exists —
  // the start screen shows it too (the guide pane lives next to it).
  const hasReport = isStreaming || body.trim().length > 0;

  return (
    <div className={styles.view} data-testid="recap-view">
      <header className={styles.viewHead}>
        <div>
          <h1 className={styles.viewTitle}>大盘复盘</h1>
          <p className={styles.viewSub}>
            {asOf ?? '最新交易日'} · 情绪 {scoreLabel}
          </p>
        </div>
        <div className={styles.viewActions} data-testid="recap-actions">
          <button
            type="button"
            className={styles.ghostButton}
            onClick={() => {
              void qc.invalidateQueries({ queryKey: ['recap', 'overview'] });
              void qc.invalidateQueries({ queryKey: ['recap', 'reports'] });
            }}
          >
            刷新
          </button>
          <button
            type="button"
            className={styles.ghostButton}
            onClick={() => setPromptOpen(true)}
            data-testid="recap-prompt-btn"
            title="配置生成复盘使用的提示词"
          >
            <GearIcon />
            配置
          </button>
          <button
            type="button"
            className={styles.primaryButton}
            disabled={isStreaming}
            onClick={() => {
              setViewing(null);
              reset();
              void start({ focus });
            }}
          >
            {isStreaming ? '生成中…' : '生成复盘'}
          </button>
        </div>
      </header>

      {/* ★ 整条数据带放在**标题下面**(关注点行上面) —— 大盘复盘的数据
         跟标题在一起, 不用往下翻才看得到。
         ★ 情绪温度也在这一带里 —— 跟指数 / 涨跌 / 涨停 / 成交同属一天
           的盘面, 不用单独占一行。
         ★ **不用点「生成复盘」也在** —— 它是当天的行情快照, 不是报告
           的附属品。 */}
      {overviewBlock}

      <div className={styles.focusRow}>
        <span className={styles.focusIcon} aria-hidden="true">
          ✎
        </span>
        <input
          className={styles.focusInput}
          value={focus}
          maxLength={500}
          placeholder=
            '可选:补充大盘复盘关注点,如「半导体板块持续性如何」「量能是否持续」'
          onChange={(e) => setFocus(e.target.value)}
        />
      </div>

      {state.error && <p className={styles.error}>{state.error}</p>}

      <div className={styles.viewBody}>
        <section className={styles.reportPane}>
          {hasReport ? (
            <>
              <div className={styles.paneHead}>
                <h2 className={styles.paneTitle}>大盘复盘报告</h2>
                <div className={styles.paneActions}>
                  <button
                    type="button"
                    className={styles.ghostButton}
                    disabled={isStreaming}
                    onClick={() => void onCopy()}
                  >
                    复制
                  </button>
                  <button
                    type="button"
                    className={styles.ghostButton}
                    disabled={isStreaming}
                    onClick={onDownload}
                  >
                    下载
                  </button>
                </div>
              </div>

              {meta?.summary && (
                <p className={styles.levelSummary} data-testid="recap-summary">
                  {meta.summary}
                </p>
              )}

              <Markdown content={body} streaming={isStreaming} />
              {isStreaming && (
                <span className={styles.caret} aria-hidden="true" />
              )}

              <p className={styles.disclaimer}>
                本内容由 AI 基于公开行情数据生成，仅客观陈述市场状态，不构成任何投资建议或买卖指令。
                交易有风险，入市需谨慎。
              </p>

              <div className={styles.reportActions}>
                <button
                  type="button"
                  className={styles.ghostButton}
                  disabled={!canSave}
                  onClick={() => {
                    if (!asOf) return;
                    save.mutate({
                      as_of: asOf,
                      focus,
                      content: body,
                      summary: state.meta?.summary ?? viewing?.summary ?? '',
                      emotion_score:
                        state.meta?.emotion_score ?? viewing?.emotion_score ?? null,
                      emotion_label:
                        state.meta?.emotion_label ?? viewing?.emotion_label ?? '',
                    });
                  }}
                >
                  归档
                </button>
                {viewing && (
                  <button
                    type="button"
                    className={styles.ghostButton}
                    onClick={() => setViewing(null)}
                  >
                    返回最新
                  </button>
                )}
              </div>
            </>
          ) : isStreaming ? (
            <div className={styles.loading} data-testid="recap-loading">
              <span className={styles.spinner} aria-hidden="true" />
              <p className={styles.thinking}>模型正在读取盘面数据并撰写复盘…</p>
            </div>
          ) : (
            <RecapHero />
          )}
        </section>

        <aside className={styles.historyPane}>
          <div className={styles.historyHead}>
            <span className={styles.historyHeadIcon} aria-hidden="true">
              <HistoryIcon />
            </span>
            <h2 className={styles.paneTitle}>历史大盘复盘 ({items.length})</h2>
          </div>
          {items.length === 0 ? (
            <p className={styles.empty}>还没有归档的大盘复盘报告。</p>
          ) : (
            <ul className={styles.historyList}>
              {items.map((report) => {
                const itemClass =
                  report.id === viewing?.id
                    ? styles.historyItem + ' ' + styles.historyActive
                    : styles.historyItem;
                const score = report.emotion_score ?? 50;
                return (
                  <li key={report.id} className={itemClass}>
                    <button
                      type="button"
                      className={styles.historyMain}
                      disabled={isStreaming}
                      onClick={() => setViewing(report)}
                    >
                      <span className={styles.historyRow}>
                        <span
                          className={styles.historyScore + ' ' + badgeClass(score)}
                        >
                          {score}
                        </span>
                        <span className={styles.historyBody}>
                          <span className={styles.historyTop}>
                            <span className={styles.historyLabel}>
                              {report.emotion_label || '—'}
                            </span>
                            <span className={styles.historyDate}>
                              {report.as_of}
                            </span>
                          </span>
                          <IndexLine summary={report.summary} />
                          <span className={styles.historyTime}>
                            {formatStamp(report.created_at)}
                          </span>
                        </span>
                      </span>
                    </button>
                    <button
                      type="button"
                      className={styles.historyDelete}
                      aria-label="删除"
                      disabled={isStreaming}
                      onClick={() => remove.mutate(report.id)}
                    >
                      ×
                    </button>
                  </li>
                );
              })}
            </ul>
          )}
        </aside>
      </div>

      {promptOpen && <RecapPromptDialog onClose={() => setPromptOpen(false)} />}
    </div>
  );
}
