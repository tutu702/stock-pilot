/**
 * Strategy detail / edit (P09) — `/strategies/:id`.
 *
 * The owner edits the metadata (name, kind, tags, visibility) and the
 * strategy document — the JSON the engine evaluates. The document is
 * validated on the way in: the editor catches broken JSON, the backend
 * catches the semantic mistakes (unknown factor, bad weight, ...).
 *
 * Everyone else gets the read-only view plus the last run of the
 * strategy.
 */

import { useEffect, useMemo, useRef, useState } from 'react';
import { useNavigate, useParams, useSearchParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
  CATEGORY_OPTIONS,
  strategyApi,
  StrategyCategory,
  StrategyDryRunResult,
  StrategyValidateResult,
  validateDocument,
} from '../api/strategies';
import { factorsApi } from '../api/factors';
import CodeEditor, { CodeSnippet } from '../components/strategy/CodeEditor';
import SignalLibraryDialog from '../components/strategy/SignalLibraryDialog';
import ExpressionHelp from '../components/strategy/ExpressionHelp';
import StrategyMetaPanel from '../components/strategy/StrategyMetaPanel';
import StrategyValidatePanel from '../components/strategy/StrategyValidatePanel';
import StrategyResultsTable from '../components/strategy/StrategyResultsTable';
import styles from './StrategyDetail.module.css';

export default function StrategyDetailPage() {
  const { id = '' } = useParams();
  const [searchParams, setSearchParams] = useSearchParams();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const editing = searchParams.get('mode') === 'edit';

  const [name, setName] = useState('');
  const [description, setDescription] = useState('');
  const [category, setCategory] = useState<StrategyCategory>('custom');
  const [tags, setTags] = useState('');
  const [isPublic, setIsPublic] = useState(false);
  const [documentText, setDocumentText] = useState('');
  const [error, setError] = useState<string | null>(null);

  const detail = useQuery({
    queryKey: ['strategies', 'detail', id],
    queryFn: () => strategyApi.detail(id),
    enabled: Boolean(id),
    retry: false,
  });

  const cached = useQuery({
    queryKey: ['strategies', 'cached-result', id],
    queryFn: () => strategyApi.cachedResult(id),
    enabled: Boolean(id),
    retry: false,
  });

  // ── The .py carrier (方案 §7.0) ──
  // ★ 文件策略有载体（`.py`），DB 里那批老策略没有 —— 两者的编辑器
  //   完全不同：载体是**源码**，老策略是**JSON 文档**。
  const carrier = useQuery({
    queryKey: ['strategies', 'code', id],
    queryFn: () => strategyApi.getCode(id),
    enabled: Boolean(id),
    retry: false,
  });
  const hasCarrier = carrier.isSuccess;

  // The contract the editor shows（契约常量表 + 白名单 + 可用字段）。
  const policy = useQuery({
    queryKey: ['strategies', 'policy'],
    queryFn: () => strategyApi.policy(),
    retry: false,
  });

  // The templates（内置策略）—— 「从模板开始」。
  const pool = useQuery({
    queryKey: ['strategies', 'list'],
    queryFn: () => strategyApi.list(),
    retry: false,
  });

  // The factors the ⚡ button offers（策略 → 因子）。
  const factorCatalog = useQuery({
    // ★ 「含已归档」是**另一份数据** ⇒ 另一个 key（因子页用
    //   ['factors','catalog','archived']）。共用一个条目 ⇒ 两页互相覆盖。
    queryKey: ['factors', 'catalog'],
    queryFn: () => factorsApi.list(),
    retry: false,
  });

  const [code, setCode] = useState('');
  const [codeParams, setCodeParams] = useState<Record<string, number | string>>({});
  const [validation, setValidation] = useState<StrategyValidateResult | null>(null);
  const [dryRun, setDryRun] = useState<StrategyDryRunResult | null>(null);
  const [focusLine, setFocusLine] = useState<number | null>(null);
  const [codeError, setCodeError] = useState<string | null>(null);
  const [codeDirty, setCodeDirty] = useState(false);
  const [codeNotice, setCodeNotice] = useState<string | null>(null);
  const [insertRequest, setInsertRequest] = useState<{
    text: string;
    seq: number;
  } | null>(null);
  const insertSeq = useRef(0);
  const [signalLibraryOpen, setSignalLibraryOpen] = useState(false);

  // Seed the buffer once the carrier arrives.
  useEffect(() => {
    const source = carrier.data?.code;
    if (source === undefined) return;
    setCode(source);
    setCodeDirty(false);
  }, [carrier.data?.code]);

  const validateMutation = useMutation({
    mutationFn: () =>
      strategyApi.validateCode({ code, filename: `${id}.py` }),
    onSuccess: (result) => {
      setValidation(result);
      setCodeError(null);
      // ★ 跳到第一条出错的行 —— 错误带行号，用户不用自己找（§11.3）。
      const first = result.errors.find((e) => e.line !== null);
      setFocusLine(first?.line ?? null);
    },
    onError: (e) => setCodeError((e as Error).message ?? '校验失败'),
  });

  const dryRunMutation = useMutation({
    mutationFn: () => strategyApi.dryRun({ code, params: codeParams }),
    onSuccess: (result) => {
      setDryRun(result);
      setCodeError(null);
    },
    onError: (e) => setCodeError((e as Error).message ?? '试运行失败'),
  });

  const saveCodeMutation = useMutation({
    mutationFn: () =>
      // ★ 写回**原来的目录**（custom / ai / composite）—— 写错目录会
      //   变成「复制一份」，用户改的却不是他正在看的那份载体。
      strategyApi.saveCode({
        slug: id,
        code,
        source: d?.source === 'ai' ? 'ai' : d?.source === 'composite' ? 'composite' : 'custom',
        params: codeParams,
      }),
    onSuccess: async (result) => {
      setCodeError(null);
      setCodeDirty(false);
      await queryClient.invalidateQueries({ queryKey: ['strategies'] });
      setCodeNotice(
        `已保存「${result.slug}」—— 载体 ${result.code_path}`,
      );
    },
    onError: (e) => setCodeError((e as Error).message ?? '保存失败'),
  });

  // The templates on offer —— the built-in carriers.
  const templates = (pool.data?.items ?? [])
    .filter((item) => item.source === 'builtin')
    .map((item) => ({ id: item.id, label: item.name }));

  // The snippets the ⚡ button offers —— a factor + a threshold guess.
  const snippets: CodeSnippet[] = (factorCatalog.data?.factors ?? [])
    .filter((factor) => factor.kind !== 'custom')
    .map((factor) => ({
      label: factor.id,
      code:
        factor.direction === 'low'
          ? `pl.col("${factor.id}") < 30`
          : `pl.col("${factor.id}") > 70`,
    }));

  const pickTemplate = async (templateId: string) => {
    try {
      const source = await strategyApi.getCode(templateId);
      setCode(source.code);
      setCodeDirty(true);
      setValidation(null);
      setDryRun(null);
    } catch (e) {
      setCodeError((e as Error).message ?? '模板读取失败');
    }
  };

  // Seed the editor once the strategy arrives.
  useEffect(() => {
    const d = detail.data;
    if (!d) return;
    setName(d.name);
    setDescription(d.description ?? '');
    setCategory(d.category ?? 'custom');
    setTags((d.tags ?? []).join('、'));
    setIsPublic(d.is_public);
    setDocumentText(JSON.stringify(d.document ?? {}, null, 2));
  }, [detail.data]);

  const save = useMutation({
    mutationFn: () => {
      const check = validateDocument(documentText);
      if (!check.ok) throw new Error(check.error);
      return strategyApi.update(id, {
        name: name.trim(),
        description: description.trim(),
        category,
        tags: tags
          .split(/[、,，\s]+/)
          .map((t) => t.trim())
          .filter(Boolean),
        is_public: isPublic,
        document: check.document,
      });
    },
    onSuccess: async () => {
      setError(null);
      await queryClient.invalidateQueries({ queryKey: ['strategies'] });
      setSearchParams({});
    },
    onError: (e) => {
      setError(e instanceof ApiError ? e.message : (e as Error).message);
    },
  });

  const run = useMutation({
    mutationFn: () => strategyApi.run({ strategy_id: id }),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: ['strategies', 'cached-result', id] });
    },
    onError: (e) => {
      setError(e instanceof ApiError ? e.message : (e as Error).message);
    },
  });

  const duplicate = useMutation({
    mutationFn: () => strategyApi.duplicate(id),
    onSuccess: (created) => {
      void queryClient.invalidateQueries({ queryKey: ['strategies'] });
      navigate(`/strategies/${created.id}?mode=edit`);
    },
    onError: (e) => {
      setError(e instanceof ApiError ? e.message : (e as Error).message);
    },
  });

  const remove = useMutation({
    mutationFn: () => strategyApi.remove(id),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: ['strategies'] });
      navigate('/strategies');
    },
    onError: (e) => {
      setError(e instanceof ApiError ? e.message : (e as Error).message);
    },
  });

  const toggleStar = useMutation({
    mutationFn: () =>
      detail.data?.starred ? strategyApi.unstar(id) : strategyApi.star(id),
    onSuccess: async () => {
      await queryClient.invalidateQueries({ queryKey: ['strategies'] });
    },
    onError: (e) => {
      setError(e instanceof ApiError ? e.message : (e as Error).message);
    },
  });

  const d = detail.data;
  const rows = cached.data?.rows ?? [];
  const paramEntries = useMemo(
    () => Object.entries(d?.params_defaults ?? {}),
    [d?.params_defaults],
  );

  if (detail.isError) {
    return (
      <div className={styles.page} data-testid="strategy-detail">
        <div className={styles.empty}>策略不存在或已被删除</div>
      </div>
    );
  }
  if (!d) {
    return (
      <div className={styles.page} data-testid="strategy-detail">
        <div className={styles.empty}>加载中…</div>
      </div>
    );
  }

  const canEdit = d.can_edit;

  return (
    <div className={styles.page} data-testid="strategy-detail">
      <header className={styles.header}>
        <div className={styles.headerLeft}>
          <button
            type="button"
            className={styles.back}
            onClick={() => navigate('/strategies')}
            data-testid="strategy-detail-back"
          >
            ← 策略池
          </button>
          <h1 className={styles.title}>{d.name}</h1>
          <span className={styles.category}>{d.category_label}</span>
        </div>
        <div className={styles.headerActions}>
          <button
            type="button"
            className={styles.secondary}
            onClick={() => toggleStar.mutate()}
            data-testid="strategy-detail-star"
          >
            {d.starred ? '★ 已收藏' : '☆ 收藏'} {d.star_count}
          </button>
          <button
            type="button"
            className={styles.secondary}
            onClick={() => run.mutate()}
            disabled={run.isPending}
            data-testid="strategy-detail-run"
          >
            {run.isPending ? '运行中…' : '运行选股'}
          </button>
          <button
            type="button"
            className={styles.secondary}
            onClick={() => navigate(`/backtest?strategy=${d.id}`)}
            data-testid="strategy-detail-backtest"
          >
            回测
          </button>
          <button
            type="button"
            className={styles.secondary}
            onClick={() => duplicate.mutate()}
            data-testid="strategy-detail-duplicate"
          >
            复制
          </button>
          {canEdit && (
            <>
              {editing ? (
                <button
                  type="button"
                  className={styles.primary}
                  onClick={() => save.mutate()}
                  disabled={save.isPending}
                  data-testid="strategy-detail-save"
                >
                  {save.isPending ? '保存中…' : '保存'}
                </button>
              ) : (
                <button
                  type="button"
                  className={styles.primary}
                  onClick={() => setSearchParams({ mode: 'edit' })}
                  data-testid="strategy-detail-edit"
                >
                  编辑
                </button>
              )}
              <button
                type="button"
                className={styles.danger}
                onClick={() => {
                  if (window.confirm(`确定删除「${d.name}」？`)) remove.mutate();
                }}
                data-testid="strategy-detail-delete"
              >
                删除
              </button>
            </>
          )}
        </div>
      </header>

      {error && (
        <div className={styles.error} role="status" data-testid="strategy-detail-error">
          {error}
        </div>
      )}

      <div className={styles.meta}>
        <span>作者：{d.author}</span>
        <span>来源：{d.source === 'builtin' ? '内置' : '自定义'}</span>
        <span>标签：{(d.tags ?? []).join('、') || '—'}</span>
        <span>适用：{(d.asset_types ?? []).join('/')}</span>
        <span>周期：{(d.timeframes ?? []).join('/')}</span>
      </div>

      {canEdit && editing ? (
        <section className={styles.section}>
          <h2 className={styles.sectionTitle}>基本信息</h2>
          <div className={styles.grid}>
            <label className={styles.field}>
              <span>策略名</span>
              <input
                type="text"
                value={name}
                onChange={(e) => setName(e.target.value)}
                data-testid="detail-name"
              />
            </label>
            <label className={styles.field}>
              <span>类型</span>
              <select
                value={category}
                onChange={(e) => setCategory(e.target.value as StrategyCategory)}
                data-testid="detail-category"
              >
                {CATEGORY_OPTIONS.map((c) => (
                  <option key={c.value} value={c.value}>
                    {c.label}
                  </option>
                ))}
              </select>
            </label>
            <label className={styles.field}>
              <span>标签（顿号或逗号分隔）</span>
              <input
                type="text"
                value={tags}
                onChange={(e) => setTags(e.target.value)}
                data-testid="detail-tags"
              />
            </label>
            <label className={styles.checkbox}>
              <input
                type="checkbox"
                checked={isPublic}
                onChange={(e) => setIsPublic(e.target.checked)}
                data-testid="detail-public"
              />
              <span>公开（其他用户也能看到）</span>
            </label>
            <label className={styles.fieldWide}>
              <span>描述</span>
              <input
                type="text"
                value={description}
                onChange={(e) => setDescription(e.target.value)}
                data-testid="detail-description"
              />
            </label>
          </div>
        </section>
      ) : (
        <section className={styles.section}>
          <h2 className={styles.sectionTitle}>说明</h2>
          <p className={styles.description}>{d.description || '（没有描述）'}</p>
        </section>
      )}

      {hasCarrier ? (
        <section className={styles.section} data-testid="code-section">
          <h2 className={styles.sectionTitle}>策略代码（.py 载体）</h2>

          {codeNotice && (
            <div className={styles.notice} role="status" data-testid="code-notice">
              {codeNotice}
            </div>
          )}
          {codeError && (
            <div className={styles.error} role="status" data-testid="code-error">
              {codeError}
            </div>
          )}

          {/* ★ 四步工作流（方案 §11.3）：写代码 → 静态校验 → 试运行 →
              保存草稿。前三步都不写盘 —— 只有「保存」走写-验-撤。 */}
          <div className={styles.workflow}>
            <button
              type="button"
              className={styles.secondary}
              onClick={() => validateMutation.mutate()}
              disabled={validateMutation.isPending}
              data-testid="code-validate"
            >
              {validateMutation.isPending ? '校验中…' : '静态校验'}
            </button>
            <button
              type="button"
              className={styles.secondary}
              onClick={() => dryRunMutation.mutate()}
              disabled={dryRunMutation.isPending}
              data-testid="code-dry-run"
            >
              {dryRunMutation.isPending ? '试运行中…' : '试运行'}
            </button>
            {canEdit && editing && (
              <button
                type="button"
                className={styles.primary}
                onClick={() => saveCodeMutation.mutate()}
                disabled={saveCodeMutation.isPending}
                data-testid="code-save"
              >
                {saveCodeMutation.isPending ? '保存中…' : '保存草稿'}
              </button>
            )}
            <button
              type="button"
              className={styles.secondary}
              onClick={() => setSignalLibraryOpen(true)}
              data-testid="code-signal-library"
            >
              信号库
            </button>
            {codeDirty && (
              <span className={styles.muted}>有未保存的改动</span>
            )}
          </div>

          <div className={styles.codeLayout}>
            <CodeEditor
              value={code}
              onChange={(next) => {
                setCode(next);
                setCodeDirty(true);
              }}
              errorLines={(validation?.errors ?? [])
                .map((e) => e.line)
                .filter((line): line is number => line !== null)}
              focusLine={focusLine}
              templates={templates}
              onPickTemplate={pickTemplate}
              snippets={snippets}
              insert={insertRequest}
              filename={`${id}.py`}
            />
            <div className={styles.codeSide}>
              <StrategyMetaPanel
                meta={validation?.meta ?? null}
                params={codeParams}
                onParamChange={(paramId, value) =>
                  setCodeParams((prev) => ({ ...prev, [paramId]: value }))
                }
                warmupBars={validation?.warmup_bars}
              />
              <StrategyValidatePanel
                validation={validation}
                dryRun={dryRun}
                dryRunning={dryRunMutation.isPending}
                onJump={(line) => setFocusLine(line)}
              />
              <ExpressionHelp
                policy={policy.data ?? null}
                onInsertColumn={(column) => {
                  insertSeq.current += 1;
                  setInsertRequest({
                    text: `pl.col("${column}")`,
                    seq: insertSeq.current,
                  });
                }}
              />
            </div>
          </div>
        </section>
      ) : (
        <section className={styles.section}>
          <h2 className={styles.sectionTitle}>
            策略定义{canEdit && editing ? '（JSON）' : ''}
          </h2>
          {canEdit && editing ? (
            <>
              <textarea
                className={styles.editor}
                value={documentText}
                onChange={(e) => setDocumentText(e.target.value)}
                spellCheck={false}
                rows={22}
                data-testid="detail-document"
              />
              <p className={styles.hint}>
                因子可用：rsi14、ma20、ma_bias20、macd_diff、macd_dea、vol_ratio_5_20、
                high_break20、momentum20、boll_pos20 等；条件用 {'{'}kind:&quot;leaf&quot;,
                factor, op, value{'}'}。
              </p>
            </>
          ) : (
            <pre className={styles.code} data-testid="detail-document-readonly">
              {JSON.stringify(d.document ?? {}, null, 2)}
            </pre>
          )}
        </section>
      )}

      <section className={styles.section}>
        <h2 className={styles.sectionTitle}>参数与评分</h2>
        <div className={styles.params}>
          {paramEntries.length === 0 ? (
            <span className={styles.muted}>没有可调参数</span>
          ) : (
            paramEntries.map(([key, value]) => (
              <span key={key} className={styles.param}>
                {key}：{String(value)}
              </span>
            ))
          )}
        </div>
        <div className={styles.params}>
          {Object.keys(d.scoring ?? {}).length === 0 ? (
            <span className={styles.muted}>没有评分因子</span>
          ) : (
            Object.entries(d.scoring).map(([factor, weight]) => (
              <span key={factor} className={styles.param}>
                {factor} × {weight}
                {d.scoring_directions?.[factor] === 'low' ? '（越小越好）' : ''}
              </span>
            ))
          )}
        </div>
      </section>

      <section className={styles.section}>
        <h2 className={styles.sectionTitle}>
          最近一次选股{cached.data?.as_of ? `（${cached.data.as_of}）` : ''}
        </h2>
        <StrategyResultsTable rows={rows} />
      </section>

      {/* ★ 信号库（方案 §7.1）—— 插入只落在**光标处**，不自动改写用户代码。 */}
      {signalLibraryOpen && (
        <SignalLibraryDialog
          onClose={() => setSignalLibraryOpen(false)}
          onInsert={(signalId) => {
            insertSeq.current += 1;
            setInsertRequest({
              text: `"${signalId}"`,
              seq: insertSeq.current,
            });
            setCodeNotice(`已把信号 ${signalId} 插入到光标处 —— 记得放进 ENTRY_SIGNALS / EXIT_SIGNALS 列表`);
          }}
        />
      )}
    </div>
  );
}
