/**
 * AI 个股分析（整页视图）。
 *
 * 布局参照参考界面：
 *   ┌──────────────────────────────────────────────────────────────┐
 *   │ 个股分析                                                      │
 *   │ 日 K · 关键价位 · AI 四维分析(技术 / 基本面 / 财务 / 消息面)   │
 *   ├──────────────────────────────────────────────────────────────┤
 *   │ [🔍 搜索…]  风华高科 000636.SZ  [✨AI 个股分析] [🔔 点位提醒] │
 *   │ ┌────────────────────────────────┐                           │
 *   │ │ 300851.SZ  琏升科技 [创] 300851 │                           │
 *   │ └────────────────────────────────┘                           │
 *   ├───────────────────────────────┬──────────────────────────────┤
 *   │ 分析报告                     │ 历史报告 (3)                 │
 *   │ (报告正文)                   │ …                            │
 *   └───────────────────────────────┴──────────────────────────────┘
 *
 * 报告正文是 SSE 流式 + 前端打字机实时出字，不读缓存。
 * 「点位提醒」把关键价位加入本地关注清单，行情穿越时弹 toast 提醒。
 */

import { useEffect, useMemo, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import Markdown from '../Markdown';
import { toast } from '../Toast';
import { instrumentsApi } from '../../api/instruments';
import { StockAnalysisReport, stockAnalysisApi } from '../../api/stockAnalysis';
import { useQuote } from '../../hooks/useQuote';
import { useStockAnalysisStream } from '../../hooks/useStockAnalysisStream';
import { useTypewriter } from '../../hooks/useTypewriter';
import { boardTagOf, formatSymbol } from '../../lib/board';
import type { StockAttachment } from '../../lib/stockAttachment';
import {
  LevelAlert,
  crossedLevels,
  readLevelAlerts,
  removeLevelAlerts,
  toggleLevelAlert,
} from '../../lib/levelAlerts';
import LevelAlertDialog from './LevelAlertDialog';
import styles from './HomeTools.module.css';

interface Picked {
  code: string;
  name: string;
}

/** Magnifier glyph — inside the search field. */
function SearchIcon() {
  return (
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <circle cx="11" cy="11" r="7" />
      <path d="M21 21l-4.5-4.5" />
    </svg>
  );
}

/** Bell glyph — the 点位提醒 action. */
function BellIcon() {
  return (
    <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
      <path d="M6 16V10a6 6 0 1 1 12 0v6l1.5 2H4.5z" />
      <path d="M10 20a2 2 0 0 0 4 0" />
    </svg>
  );
}

export default function StockAnalysisView({
  initial,
}: {
  /** 从个股详情页「问 AI」带过来的附件 —— 进来就选中这只票。 */
  initial?: StockAttachment | null;
} = {}) {
  const qc = useQueryClient();
  const [query, setQuery] = useState('');
  const [picked, setPicked] = useState<Picked | null>(null);
  const [focus, setFocus] = useState('');
  const [viewing, setViewing] = useState<StockAnalysisReport | null>(null);
  const [alerts, setAlerts] = useState<LevelAlert[]>([]);
  const [alertOpen, setAlertOpen] = useState(false);
  const { state, isStreaming, start, reset } = useStockAnalysisStream();
  // The body is revealed character by character while the model writes it —
  // nothing is replayed from a cache.
  const live = useTypewriter(state.content, { streaming: isStreaming });
  const searchRef = useRef<HTMLInputElement>(null);
  const prevPriceRef = useRef<number | null>(null);
  const alertsRef = useRef<LevelAlert[]>([]);

  const search = useQuery({
    queryKey: ['instruments', 'search', query],
    queryFn: () => instrumentsApi.search(query, 8, 'stock,index,etf'),
    enabled: query.trim().length > 0,
  });

  const reports = useQuery({
    queryKey: ['analysis', 'reports', picked?.code ?? ''],
    queryFn: () => stockAnalysisApi.reports(picked!.code),
    enabled: !!picked,
  });

  // The live price drives the 点位提醒 crossing check.
  //
  // ★ 这里**不轮询**个股详情接口 —— 页面上的报价由 SSE 实时推送驱动
  //   (后端每个 tick 把变了的报价推过来, `useQuote` 直接打补丁)。
  //   再叠一层轮询只是白白发请求: 详情接口每 15 秒一次, 而 SSE 本来就
  //   有实时的了。
  const quote = useQuote(picked?.code, { pollMs: false });
  const price = quote.quote?.price ?? null;

  const save = useMutation({
    mutationFn: (body: Parameters<typeof stockAnalysisApi.save>[0]) =>
      stockAnalysisApi.save(body),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ['analysis', 'reports'] });
    },
  });

  const remove = useMutation({
    mutationFn: (id: string) => stockAnalysisApi.remove(id),
    onSuccess: () => {
      void qc.invalidateQueries({ queryKey: ['analysis', 'reports'] });
    },
  });

  // The stock stays selected across a page switch — a re-analysis of the
  // same symbol should not need a new search.
  useEffect(() => {
    setViewing(null);
    reset();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [picked?.code]);

  // 「问 AI」带过来的附件 —— 进来就选中这只票(名字顺手带上, 不用再查)。
  useEffect(() => {
    if (!initial) return;
    setPicked({ code: initial.code, name: initial.name });
  }, [initial]);

  // Load the watched levels of the newly selected symbol.
  useEffect(() => {
    if (!picked) {
      setAlerts([]);
      prevPriceRef.current = null;
      return;
    }
    setAlerts(readLevelAlerts(picked.code));
    prevPriceRef.current = null;
  }, [picked]);

  useEffect(() => {
    alertsRef.current = alerts;
  }, [alerts]);

  // Crossing check — the alert fires once and then drops off the list.
  useEffect(() => {
    if (price == null || !picked) return;
    const prev = prevPriceRef.current;
    prevPriceRef.current = price;
    if (prev == null) return;
    const hit = crossedLevels(alertsRef.current, prev, price);
    if (hit.length === 0) return;
    const next = removeLevelAlerts(picked.code, alertsRef.current, hit);
    alertsRef.current = next;
    setAlerts(next);
    const names = hit
      .map((a) => picked.name + ' ' + a.label + ' ' + a.value.toFixed(2))
      .join('，');
    toast.info(names + ' 已触及', '点位提醒');
  }, [price, picked]);

  const items = reports.data?.reports ?? [];
  // A live stream always wins over an archived report.
  const body = isStreaming || !viewing ? live : viewing.content;
  const meta = viewing
    ? { summary: viewing.summary, code: viewing.code, name: viewing.name }
    : state.meta;

  const canSave = !isStreaming && body.trim().length > 0 && picked != null;

  const hits = search.data?.results ?? [];
  const showResults = query.trim().length > 0 && (hits.length > 0 || search.isFetching);

  const onAnalyze = () => {
    if (!picked || isStreaming) return;
    setViewing(null);
    void start({ code: picked.code, focus });
  };

  const onCopy = async () => {
    try {
      await navigator.clipboard.writeText(body);
    } catch {
      /* clipboard permission denied — the user can select the text */
    }
  };

  const onToggleAlert = (alert: LevelAlert) => {
    if (!picked) return;
    const next = toggleLevelAlert(picked.code, alert);
    alertsRef.current = next;
    setAlerts(next);
  };

  const pickedChip = useMemo(() => {
    if (!picked) return null;
    return (
      <div className={styles.picked} data-testid="analysis-picked">
        <span className={styles.pickedName}>{picked.name}</span>
        <span className={styles.pickedCode}>{formatSymbol(picked.code)}</span>
      </div>
    );
  }, [picked]);

  return (
    <div className={styles.view} data-testid="analysis-view">
      <header className={styles.viewHead}>
        <div>
          <h1 className={styles.viewTitle}>个股分析</h1>
          <p className={styles.viewSub}>
            日 K · 关键价位 · AI 四维分析(技术 / 基本面 / 财务 / 消息面)
          </p>
        </div>
      </header>

      <div className={styles.toolRow}>
        <div className={styles.searchBox}>
          <span className={styles.searchIcon} aria-hidden="true">
            <SearchIcon />
          </span>
          <input
            ref={searchRef}
            className={styles.input}
            value={query}
            placeholder="搜索代码 / 名称 / 拼音"
            onChange={(e) => setQuery(e.target.value)}
            data-testid="analysis-search"
          />
          {showResults && (
            <ul className={styles.resultCard} data-testid="analysis-results">
              {hits.map((hit) => {
                const tag = boardTagOf(hit.code);
                const tagClass =
                  tag === null
                    ? ''
                    : tag.tone === 'chinext'
                      ? ' ' + styles.tagChinext
                      : tag.tone === 'star'
                        ? ' ' + styles.tagStar
                        : ' ' + styles.tagBj;
                return (
                  <li key={hit.code}>
                    <button
                      type="button"
                      className={styles.resultRow}
                      onClick={() => {
                        setPicked({ code: hit.code, name: hit.name });
                        setQuery('');
                      }}
                      data-testid={'analysis-hit-' + hit.code}
                    >
                      <span className={styles.resultSymbol}>
                        {formatSymbol(hit.code)}
                      </span>
                      <span className={styles.resultName}>{hit.name}</span>
                      {tag && (
                        <span className={styles.resultTag + tagClass}>
                          {tag.label}
                        </span>
                      )}
                      <span className={styles.resultBare}>{hit.code}</span>
                    </button>
                  </li>
                );
              })}
              {hits.length === 0 && (
                <li className={styles.resultEmpty}>无匹配结果</li>
              )}
            </ul>
          )}
        </div>

        {pickedChip}

        <button
          type="button"
          className={styles.primaryButton}
          disabled={!picked || isStreaming}
          onClick={onAnalyze}
          data-testid="analysis-run"
        >
          <span className={styles.btnIcon} aria-hidden="true">
            ✨
          </span>
          {isStreaming ? '分析中…' : 'AI 个股分析'}
        </button>

        <button
          type="button"
          className={styles.ghostButton}
          disabled={!picked}
          onClick={() => setAlertOpen(true)}
          data-testid="analysis-alert-btn"
        >
          <span className={styles.btnIcon} aria-hidden="true">
            <BellIcon />
          </span>
          点位提醒
        </button>
      </div>

      <div className={styles.focusRow}>
        <span className={styles.focusIcon} aria-hidden="true">
          ✎
        </span>
        <input
          className={styles.focusInput}
          value={focus}
          maxLength={500}
          placeholder="可选:补充分析关注点,如「均线支撑是否有效」「量能背离」"
          onChange={(e) => setFocus(e.target.value)}
        />
      </div>

      {state.error && <p className={styles.error}>{state.error}</p>}

      <div className={styles.viewBody}>
        <section className={styles.reportPane}>
          <div className={styles.paneHead}>
            <h2 className={styles.paneTitle}>分析报告</h2>
            <div className={styles.paneActions}>
              <button
                type="button"
                className={styles.ghostButton}
                disabled={isStreaming}
                onClick={() => void onCopy()}
              >
                复制
              </button>
            </div>
          </div>

          {meta?.summary && (
            <p className={styles.levelSummary} data-testid="analysis-summary">
              {meta.summary}
            </p>
          )}

          {body ? (
            <>
              <Markdown content={body} streaming={isStreaming} />
              {isStreaming && (
                <span className={styles.caret} aria-hidden="true" />
              )}
            </>
          ) : isStreaming ? (
            <div className={styles.loading} data-testid="analysis-loading">
              <span className={styles.spinner} aria-hidden="true" />
              <p className={styles.thinking}>模型正在读取该标的的行情与财务数据…</p>
            </div>
          ) : (
            <p className={styles.empty}>先搜索一只标的，再点击「AI 个股分析」。</p>
          )}

          {body && (
            <p className={styles.disclaimer}>
              本内容由 AI 基于公开行情与财务数据生成，仅客观陈述技术状态，不构成任何投资建议或买卖指令。
              交易有风险，入市需谨慎。
            </p>
          )}

          <div className={styles.reportActions}>
            <button
              type="button"
              className={styles.ghostButton}
              disabled={!canSave}
              onClick={() => {
                if (!picked) return;
                save.mutate({
                  code: picked.code,
                  name: picked.name,
                  focus,
                  content: body,
                  summary: state.meta?.summary ?? viewing?.summary ?? '',
                  close: state.meta?.close ?? viewing?.close ?? null,
                  levels: state.meta?.levels ?? viewing?.levels ?? null,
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
        </section>

        <aside className={styles.historyPane}>
          <h2 className={styles.paneTitle}>历史报告 ({items.length})</h2>
          {!picked ? (
            <p className={styles.empty}>选择标的后显示其历史报告。</p>
          ) : items.length === 0 ? (
            <p className={styles.empty}>还没有归档的分析报告。</p>
          ) : (
            <ul className={styles.historyList}>
              {items.map((report) => {
                const itemClass =
                  report.id === viewing?.id
                    ? styles.historyItem + ' ' + styles.historyActive
                    : styles.historyItem;
                return (
                  <li key={report.id} className={itemClass}>
                    <button
                      type="button"
                      className={styles.historyMain}
                      disabled={isStreaming}
                      onClick={() => setViewing(report)}
                    >
                      <span className={styles.historyTop}>
                        <span className={styles.historyLabel}>{report.name}</span>
                        <span className={styles.historyDate}>{report.code}</span>
                      </span>
                      <span className={styles.historySummary}>
                        {report.summary || '（无摘要）'}
                      </span>
                      <span className={styles.historyTime}>
                        {new Date(report.created_at).toLocaleString()}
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

      {alertOpen && picked && (
        <LevelAlertDialog
          code={picked.code}
          name={picked.name}
          alerts={alerts}
          onToggle={onToggleAlert}
          onClose={() => setAlertOpen(false)}
        />
      )}
    </div>
  );
}
