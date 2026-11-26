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

import { useEffect, useMemo, useState } from 'react';
import { useNavigate, useParams, useSearchParams } from 'react-router-dom';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
  CATEGORY_OPTIONS,
  strategyApi,
  StrategyCategory,
  validateDocument,
} from '../api/strategies';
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
    </div>
  );
}
