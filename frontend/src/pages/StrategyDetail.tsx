/**
 * Strategy detail (P09) — Issue #23 (SPEC §4.7, Pen P09).
 *
 * Layout:
 *   ┌─────────────────────────────────────────────────────────────┐
 *   │ ← back   放量突破 20 日均线   [系统]      [★ N] [回测] [⋯]  │
 *   │ 作者 · 类型 · 版本                                          │
 *   ├─────────────────────────────────────────────────────────────┤
 *   │ [总览]  [编辑]  [Python]                                    │
 *   ├─────────────────────────────────────────────────────────────┤
 *   │ tab content                                                 │
 *   └─────────────────────────────────────────────────────────────┘
 *
 * Tabs:
 *   总览  — read-only description + run params (no editor)
 *   编辑  — visual condition tree editor + dynamic params form
 *   Python — read-only placeholder (SPEC §11.1 Q6)
 *
 * Built-ins render in read-only mode: edit / delete disabled; star +
 * copy still work (AC §2).
 *
 * The condition tree editor supports add/remove/group nodes with
 * AND/OR (AC §4). Submitting edits validates `params_schema` ranges
 * client-side before hitting the API (AC §5).
 *
 * "回测" navigates to `/backtest?strategy=<id>` and pre-fills params
 * via sessionStorage so the backtest page can hydrate (AC §6).
 */

import { useEffect, useMemo, useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
  ConditionNode,
  ParamSchema,
  Params as ParamsValue,
  STRATEGY_TYPE_LABELS,
  StrategyDetail as StrategyDetailDto,
  validateParams,
  strategyApi,
} from '../api/strategies';
import styles from './Strategies.module.css';

type Tab = 'overview' | 'edit' | 'python';

export default function StrategyDetailPage() {
  const { id = '' } = useParams<{ id: string }>();
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const [tab, setTab] = useState<Tab>('overview');

  const detail = useQuery({
    queryKey: ['strategy', id],
    queryFn: () => strategyApi.detail(id),
    enabled: Boolean(id) && id !== 'new',
    retry: false,
  });

  const backendMissing = useMemo(() => {
    const err = detail.error as ApiError | null;
    return Boolean(err && (err.status === 404 || err.status === 501));
  }, [detail.error]);

  const isNew = id === 'new';
  const isBuiltin = detail.data?.is_builtin ?? false;
  const isOwner = detail.data?.is_owner ?? false;
  const canEdit = !isBuiltin && (isOwner || isNew);

  const star = useMutation({
    mutationFn: ({ id, starred }: { id: string; starred: boolean }) =>
      starred ? strategyApi.unstar(id) : strategyApi.star(id),
    onSuccess: (data, vars) => {
      queryClient.setQueryData<StrategyDetailDto | undefined>(
        ['strategy', vars.id],
        (prev) => (prev ? { ...prev, star_count: data.star_count } : prev),
      );
    },
  });

  const copy = useMutation({
    mutationFn: (src: StrategyDetailDto) =>
      strategyApi.create({
        name: `${src.name} 副本`,
        description: src.description,
        type: src.type,
        definition: src.definition,
        params_schema: src.params_schema,
        tags: src.tags,
      }),
    onSuccess: (created) => {
      queryClient.invalidateQueries({ queryKey: ['strategies'] });
      navigate(`/strategies/${created.id}`);
    },
  });

  const remove = useMutation({
    mutationFn: (rid: string) => strategyApi.remove(rid),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: ['strategies'] });
      navigate('/strategies');
    },
  });

  const onCopy = () => {
    if (detail.data) copy.mutate(detail.data);
  };

  const onStar = () => {
    if (!detail.data) return;
    // We treat the star as "off" by default — toggling ON. The API
    // doesn't expose a "user-starred" boolean in SPEC §4.7, so a
    // star/unstar toggle pair is the simplest UX.
    star.mutate({ id: detail.data.id, starred: false });
  };

  const onBacktest = () => {
    if (!detail.data) return;
    // Hand off the params via sessionStorage so the backtest page
    // can hydrate its form (Issue #25 owns that page).
    try {
      sessionStorage.setItem(
        `bp:strategy:${detail.data.id}`,
        JSON.stringify({
          strategy_id: detail.data.id,
          params: defaultParamsFor(detail.data.params_schema),
        }),
      );
    } catch {
      /* sessionStorage unavailable — fall through */
    }
    navigate(`/backtest?strategy=${detail.data.id}`);
  };

  const onDelete = () => {
    if (!detail.data) return;
    if (!confirm(`删除策略 "${detail.data.name}"?`)) return;
    remove.mutate(detail.data.id);
  };

  if (isNew) {
    return (
      <NewStrategyEditor
        onCancel={() => navigate('/strategies')}
        onCreated={(created) => {
          queryClient.invalidateQueries({ queryKey: ['strategies'] });
          navigate(`/strategies/${created.id}`);
        }}
      />
    );
  }

  if (backendMissing) {
    return (
      <div className={styles.page} data-testid="strategy-detail-page">
        <header className={styles.detailHeader}>
          <div>
            <h1 className={styles.detailTitle}>策略详情</h1>
            <div className={styles.detailMeta}>
              <span>策略服务暂不可用 — 后端 Issue #14 尚未接入。</span>
            </div>
          </div>
        </header>
        <div className={styles.notice}>
          该页面将在 Issue #14 完成后立即可用。布局与代码已就绪。
        </div>
      </div>
    );
  }

  if (detail.isLoading) {
    return <div className={styles.empty}>加载中…</div>;
  }

  if (detail.isError || !detail.data) {
    return (
      <div className={styles.empty}>
        加载失败，请稍后重试
        <div style={{ marginTop: 16 }}>
          <Link to="/strategies" className={styles.btnGhost}>
            ← 返回列表
          </Link>
        </div>
      </div>
    );
  }

  const s = detail.data;

  return (
    <div className={styles.page} data-testid="strategy-detail-page">
      <header className={styles.detailHeader}>
        <div>
          <Link to="/strategies" className={styles.btnGhost}>
            ← 返回
          </Link>
          <h1 className={styles.detailTitle} style={{ marginTop: 8 }}>
            {s.name}
            {isBuiltin && (
              <span
                className={styles.tag}
                style={{ marginLeft: 8, verticalAlign: 'middle' }}
              >
                内置
              </span>
            )}
          </h1>
          <div className={styles.detailMeta}>
            <span>作者：{s.author}</span>
            <span>类型：{STRATEGY_TYPE_LABELS[s.type]}</span>
            <span>版本：{s.version}</span>
          </div>
          {s.tags?.length > 0 && (
            <div className={styles.tagList} style={{ marginTop: 8 }}>
              {s.tags.map((t) => (
                <span key={t} className={styles.tag}>
                  {t}
                </span>
              ))}
            </div>
          )}
        </div>
        <div style={{ display: 'flex', gap: 8 }}>
          <button
            type="button"
            className={styles.btnGhost}
            onClick={onStar}
            data-testid="star-btn"
          >
            ★ {s.star_count}
          </button>
          <button
            type="button"
            className={styles.btnPrimary}
            onClick={onBacktest}
            data-testid="backtest-btn"
          >
            回测
          </button>
          <button
            type="button"
            className={styles.btnGhost}
            onClick={onCopy}
            data-testid="copy-btn"
          >
            复制
          </button>
          {!isBuiltin && (
            <button
              type="button"
              className={styles.btnDanger}
              onClick={onDelete}
              data-testid="delete-btn"
            >
              删除
            </button>
          )}
        </div>
      </header>

      <nav className={styles.tabs} aria-label="策略详情视图">
        <button
          type="button"
          className={`${styles.tab} ${tab === 'overview' ? styles.tabActive : ''}`}
          onClick={() => setTab('overview')}
          data-testid="tab-overview"
        >
          总览
        </button>
        <button
          type="button"
          className={`${styles.tab} ${tab === 'edit' ? styles.tabActive : ''}`}
          onClick={() => setTab('edit')}
          disabled={!canEdit && !s.is_builtin}
          data-testid="tab-edit"
        >
          编辑
        </button>
        <button
          type="button"
          className={`${styles.tab} ${tab === 'python' ? styles.tabActive : ''}`}
          onClick={() => setTab('python')}
          data-testid="tab-python"
        >
          Python
        </button>
      </nav>

      {tab === 'overview' && <OverviewPanel strategy={s} />}
      {tab === 'edit' && (
        <EditPanel
          strategy={s}
          readonly={isBuiltin || (!isOwner && !isNew)}
          onSaved={() => {
            queryClient.invalidateQueries({ queryKey: ['strategy', s.id] });
            setTab('overview');
          }}
        />
      )}
      {tab === 'python' && <PythonPlaceholder />}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Overview — read-only description + run params
// ---------------------------------------------------------------------------

function OverviewPanel({ strategy }: { strategy: StrategyDetailDto }) {
  return (
    <div className={styles.panel} data-testid="overview-panel">
      <h3 style={{ marginTop: 0 }}>说明</h3>
      <p style={{ color: 'var(--body-text-muted)' }}>
        {strategy.description || '暂无说明'}
      </p>

      <h3>运行参数</h3>
      <div className={styles.paramGrid}>
        {Object.entries(strategy.params_schema).map(([name, spec]) => (
          <ParamDisplay key={name} name={name} spec={spec} />
        ))}
      </div>
    </div>
  );
}

function ParamDisplay({ name, spec }: { name: string; spec: ParamSchema }) {
  return (
    <div className={styles.paramRow}>
      <span className={styles.paramLabel}>{name}</span>
      <span style={{ fontFamily: 'monospace' }}>{String(spec.default)}</span>
      {spec.description && (
        <span className={styles.paramHint}>{spec.description}</span>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Edit — visual condition tree + dynamic params form + save
// ---------------------------------------------------------------------------

function EditPanel({
  strategy,
  readonly,
  onSaved,
}: {
  strategy: StrategyDetailDto;
  readonly: boolean;
  onSaved: () => void;
}) {
  const [definition, setDefinition] = useState<ConditionNode>(
    (strategy.definition as ConditionNode) ?? { op: 'AND', children: [] },
  );
  const [params, setParams] = useState<ParamsValue>(() =>
    defaultParamsFor(strategy.params_schema),
  );
  const [error, setError] = useState<string | null>(null);

  // Reset local state when the underlying strategy changes.
  useEffect(() => {
    setDefinition((strategy.definition as ConditionNode) ?? { op: 'AND', children: [] });
    setParams(defaultParamsFor(strategy.params_schema));
  }, [strategy.id, strategy.definition, strategy.params_schema]);

  const save = useMutation({
    mutationFn: () =>
      strategyApi.update(strategy.id, {
        definition,
        params_schema: strategy.params_schema,
      }),
    onSuccess: () => {
      setError(null);
      onSaved();
    },
    onError: (e) => {
      const err = e as ApiError;
      setError(err.message ?? '保存失败');
    },
  });

  const onSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);
    const validation = validateParams(strategy.params_schema, params);
    if (!validation.ok) {
      setError(`${validation.field}: ${validation.reason}`);
      return;
    }
    save.mutate();
  };

  return (
    <form className={styles.panel} onSubmit={onSubmit} data-testid="edit-panel">
      {readonly && (
        <div className={styles.notice} style={{ marginBottom: 16 }}>
          内置策略为只读模式 — 编辑已禁用。可以复制后再修改。
        </div>
      )}

      <h3 style={{ marginTop: 0 }}>条件树</h3>
      <ConditionTreeEditor
        node={definition}
        onChange={setDefinition}
        readonly={readonly}
      />

      <h3 style={{ marginTop: 24 }}>运行参数</h3>
      <div className={styles.paramGrid}>
        {Object.entries(strategy.params_schema).map(([name, spec]) => (
          <ParamInput
            key={name}
            name={name}
            spec={spec}
            value={params[name]}
            onChange={(v) => setParams((prev) => ({ ...prev, [name]: v }))}
            readonly={readonly}
          />
        ))}
      </div>

      {error && <div className={styles.paramError}>{error}</div>}

      <div style={{ marginTop: 24, display: 'flex', gap: 8 }}>
        <button
          type="submit"
          className={styles.btnPrimary}
          disabled={readonly || save.isPending}
          data-testid="save-btn"
        >
          {save.isPending ? '保存中…' : '保存'}
        </button>
        <button
          type="button"
          className={styles.btnGhost}
          onClick={() => {
            setDefinition(
              (strategy.definition as ConditionNode) ?? { op: 'AND', children: [] },
            );
            setParams(defaultParamsFor(strategy.params_schema));
            setError(null);
          }}
          disabled={readonly}
        >
          重置
        </button>
      </div>
    </form>
  );
}

function ParamInput({
  name,
  spec,
  value,
  onChange,
  readonly,
}: {
  name: string;
  spec: ParamSchema;
  value: number | string | undefined;
  onChange: (v: number | string) => void;
  readonly: boolean;
}) {
  if (spec.type === 'select') {
    return (
      <div className={styles.paramRow}>
        <label className={styles.paramLabel} htmlFor={`param-${name}`}>
          {name}
        </label>
        <select
          id={`param-${name}`}
          className={styles.treeSelect}
          value={value !== undefined ? String(value) : ''}
          onChange={(e) => onChange(e.target.value)}
          disabled={readonly}
          data-testid={`param-${name}`}
        >
          {(spec.options ?? []).map((o) => (
            <option key={String(o.value)} value={String(o.value)}>
              {o.label}
            </option>
          ))}
        </select>
        {spec.description && <span className={styles.paramHint}>{spec.description}</span>}
      </div>
    );
  }
  return (
    <div className={styles.paramRow}>
      <label className={styles.paramLabel} htmlFor={`param-${name}`}>
        {name}
        {spec.type === 'int' && spec.min !== undefined && spec.max !== undefined && (
          <span className={styles.paramHint}>
            {' '}
            [{spec.min}, {spec.max}]
          </span>
        )}
      </label>
      <input
        id={`param-${name}`}
        className={styles.treeInput}
        type="number"
        step={spec.type === 'float' ? '0.01' : '1'}
        min={spec.min}
        max={spec.max}
        value={value !== undefined ? String(value) : ''}
        onChange={(e) => {
          const v =
            spec.type === 'float' ? parseFloat(e.target.value) : parseInt(e.target.value, 10);
          onChange(Number.isFinite(v) ? v : e.target.value);
        }}
        disabled={readonly}
        data-testid={`param-${name}`}
      />
      {spec.description && <span className={styles.paramHint}>{spec.description}</span>}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Condition tree editor — add/remove/group AND/OR nodes
// ---------------------------------------------------------------------------

function ConditionTreeEditor({
  node,
  onChange,
  readonly,
}: {
  node: ConditionNode;
  onChange: (n: ConditionNode) => void;
  readonly: boolean;
}) {
  // Group node — has `op` AND `children`.
  if (node.op && Array.isArray(node.children)) {
    const children = node.children as ConditionNode[];
    return (
      <div className={styles.treeNode}>
        <div className={styles.treeOpRow}>
          <select
            className={styles.treeSelect}
            value={node.op}
            onChange={(e) =>
              onChange({ ...node, op: e.target.value as 'AND' | 'OR' })
            }
            disabled={readonly}
            data-testid="tree-op"
          >
            <option value="AND">AND</option>
            <option value="OR">OR</option>
          </select>
          <span className={styles.cardMeta}>组</span>
          {!readonly && (
            <button
              type="button"
              className={styles.treeRemove}
              onClick={() => onChange({ ...node, children: [] })}
              aria-label="清空子节点"
            >
              收起
            </button>
          )}
        </div>
        {children.map((child, i) => (
          <div
            key={i}
            style={{
              display: 'flex',
              gap: 8,
              alignItems: 'flex-start',
              marginLeft: 16,
              marginTop: 4,
            }}
          >
            <div style={{ flex: 1 }}>
              <ConditionTreeEditor
                node={child}
                onChange={(c) => {
                  const next = [...children];
                  next[i] = c;
                  onChange({ ...node, children: next });
                }}
                readonly={readonly}
              />
            </div>
            {!readonly && (
              <button
                type="button"
                className={styles.treeRemove}
                onClick={() => {
                  const next = children.filter((_, j) => j !== i);
                  onChange({ ...node, children: next });
                }}
                aria-label={`删除子节点 ${i + 1}`}
              >
                ✕
              </button>
            )}
          </div>
        ))}
        {!readonly && (
          <div style={{ display: 'flex', gap: 8, marginTop: 8, marginLeft: 16 }}>
            <button
              type="button"
              className={styles.treeAdd}
              onClick={() =>
                onChange({
                  ...node,
                  children: [
                    ...children,
                    { field: 'close', comparator: '>', value: 0 },
                  ],
                })
              }
              data-testid="tree-add-leaf"
            >
              + 添加条件
            </button>
            <button
              type="button"
              className={styles.treeAdd}
              onClick={() =>
                onChange({
                  ...node,
                  children: [...children, { op: 'AND', children: [] }],
                })
              }
              data-testid="tree-add-group"
            >
              + 添加组
            </button>
          </div>
        )}
      </div>
    );
  }

  // Leaf — `field + comparator + value`.
  return (
    <div className={styles.treeLeaf}>
      <input
        type="text"
        className={styles.treeInput}
        value={node.field ?? ''}
        onChange={(e) => onChange({ ...node, field: e.target.value })}
        placeholder="字段（如 close / MA5）"
        disabled={readonly}
        data-testid="leaf-field"
      />
      <select
        className={styles.treeSelect}
        value={node.comparator ?? '>'}
        onChange={(e) =>
          onChange({
            ...node,
            comparator: e.target.value as NonNullable<ConditionNode['comparator']>,
          })
        }
        disabled={readonly}
        data-testid="leaf-cmp"
      >
        <option value=">">{'>'}</option>
        <option value=">=">{'≥'}</option>
        <option value="<">{'<'}</option>
        <option value="<=">{'≤'}</option>
        <option value="==">{'='}</option>
        <option value="!=">{'≠'}</option>
        <option value="crosses_above">上穿</option>
        <option value="crosses_below">下穿</option>
      </select>
      <input
        type="text"
        className={styles.treeInput}
        value={node.value !== undefined ? String(node.value) : ''}
        onChange={(e) => {
          const raw = e.target.value;
          const asNum = Number(raw);
          onChange({ ...node, value: Number.isFinite(asNum) && raw.trim() !== '' ? asNum : raw });
        }}
        placeholder="阈值"
        disabled={readonly}
        data-testid="leaf-value"
      />
    </div>
  );
}

// ---------------------------------------------------------------------------
// Python placeholder — read-only per SPEC §11.1 Q6
// ---------------------------------------------------------------------------

function PythonPlaceholder() {
  return (
    <div className={styles.pythonPlaceholder} data-testid="python-placeholder">
      <h3 style={{ marginTop: 0 }}>Python 编辑器（敬请期待）</h3>
      <p>按 SPEC §11.1 Q6，MVP 阶段仅支持可视化条件树。Python 编辑器将在 M5 推出。</p>
    </div>
  );
}

// ---------------------------------------------------------------------------
// New strategy — inline editor for `/strategies/new`
// ---------------------------------------------------------------------------

function NewStrategyEditor({
  onCancel,
  onCreated,
}: {
  onCancel: () => void;
  onCreated: (s: { id: string }) => void;
}) {
  const [name, setName] = useState('我的策略');
  const [description, setDescription] = useState('');
  const [tags, setTags] = useState('');
  const [error, setError] = useState<string | null>(null);

  const create = useMutation({
    mutationFn: () =>
      strategyApi.create({
        name: name.trim(),
        description: description.trim(),
        type: 'custom',
        definition: { op: 'AND', children: [] },
        params_schema: {},
        tags: tags
          .split(/[,，\s]+/)
          .map((t) => t.trim())
          .filter(Boolean),
      }),
    onSuccess: (created) => onCreated(created),
    onError: (e) => setError((e as Error).message ?? '创建失败'),
  });

  const onSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    setError(null);
    if (!name.trim()) {
      setError('名称不能为空');
      return;
    }
    create.mutate();
  };

  return (
    <form className={styles.panel} onSubmit={onSubmit} data-testid="new-strategy-form">
      <Link to="/strategies" className={styles.btnGhost}>
        ← 返回
      </Link>
      <h1 style={{ marginTop: 8 }}>新建策略</h1>
      <div className={styles.paramGrid} style={{ marginTop: 16 }}>
        <div className={styles.paramRow}>
          <label className={styles.paramLabel}>名称</label>
          <input
            className={styles.treeInput}
            value={name}
            onChange={(e) => setName(e.target.value)}
            data-testid="new-name"
          />
        </div>
        <div className={styles.paramRow}>
          <label className={styles.paramLabel}>标签（逗号或空格分隔）</label>
          <input
            className={styles.treeInput}
            value={tags}
            onChange={(e) => setTags(e.target.value)}
            data-testid="new-tags"
          />
        </div>
        <div className={styles.paramRow} style={{ gridColumn: '1 / -1' }}>
          <label className={styles.paramLabel}>说明</label>
          <textarea
            className={styles.treeInput}
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            rows={3}
            data-testid="new-description"
          />
        </div>
      </div>
      {error && <div className={styles.paramError}>{error}</div>}
      <div style={{ marginTop: 24, display: 'flex', gap: 8 }}>
        <button
          type="submit"
          className={styles.btnPrimary}
          disabled={create.isPending}
          data-testid="new-submit"
        >
          {create.isPending ? '创建中…' : '创建'}
        </button>
        <button type="button" className={styles.btnGhost} onClick={onCancel}>
          取消
        </button>
      </div>
    </form>
  );
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

function defaultParamsFor(schema: Record<string, ParamSchema>): ParamsValue {
  const out: ParamsValue = {};
  for (const [name, spec] of Object.entries(schema)) {
    out[name] = spec.default;
  }
  return out;
}