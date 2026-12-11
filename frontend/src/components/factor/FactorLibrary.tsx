/**
 * `FactorLibrary` — the factor catalog (§11.1 / §10.1).
 *
 * The list is grouped by the display group (动量 / 均线偏离 / …) with the
 * group counts from the server. The client filters run on the catalog we
 * already fetched, so switching a filter never hits the network.
 *
 * State machine (§6.8): `draft → active → watch → retired`. The action
 * buttons are driven by the **current** status, so an illegal transition
 * is never offered. Activating a factor is fail-closed on the server
 * (the output must be non-empty over the last 40 trading days) — the
 * error code is surfaced verbatim.
 *
 * Archived factors are hidden by default; a toggle brings them back.
 */

import { useMemo, useState } from 'react';
import { useNavigate } from 'react-router-dom';

import { ApiError } from '../../api/error';
import {
  FactorEntry,
  FactorGroup,
  FactorStatus,
  factorsApi,
} from '../../api/factors';

import GenerateStrategyDialog from './GenerateStrategyDialog';
import styles from './FactorLibrary.module.css';

interface Props {
  factors: FactorEntry[];
  groups: FactorGroup[];
  /** The factor the user picked in another tab — highlighted here. */
  selectedId?: string | null;
  /** Called when the user picks a factor. */
  onSelect?: (factor: FactorEntry) => void;
  /** Called after a mutation so the parent can refresh the catalog. */
  onChanged?: () => void;
}

/** The status badge labels. */
const STATUS_LABEL: Record<FactorStatus, string> = {
  draft: '草稿',
  active: '启用',
  watch: '观察',
  retired: '退役',
};

/** The next statuses a factor may move to. */
function nextStatuses(factor: FactorEntry): FactorStatus[] {
  if (factor.source === 'builtin') return [];
  switch (factor.status) {
    case 'draft':
      return ['active', 'retired'];
    case 'active':
      return ['watch', 'retired'];
    case 'watch':
      return ['active', 'retired'];
    case 'retired':
      return ['draft'];
    default:
      return [];
  }
}

export default function FactorLibrary({
  factors,
  groups,
  selectedId,
  onSelect,
  onChanged,
}: Props) {
  const [search, setSearch] = useState('');
  const [group, setGroup] = useState('');
  const [showArchived, setShowArchived] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busyId, setBusyId] = useState<string | null>(null);
  // The factor the `generate a strategy` dialog is open for.
  const [generateId, setGenerateId] = useState<string | null>(null);
  const navigate = useNavigate();

  const visible = useMemo(() => {
    const q = search.trim().toLowerCase();
    return factors.filter((f) => {
      // Built-ins have no archive flag; user factors that are archived
      // only show when the toggle is on.
      if (f.source === 'custom' && !showArchived && f.archived) return false;
      if (group && f.group !== group) return false;
      if (!q) return true;
      return (
        f.id.toLowerCase().includes(q) || f.label.toLowerCase().includes(q)
      );
    });
  }, [factors, group, search, showArchived]);

  const grouped = useMemo(() => {
    const map = new Map<string, FactorEntry[]>();
    for (const f of visible) {
      const list = map.get(f.group) ?? [];
      list.push(f);
      map.set(f.group, list);
    }
    return [...map.entries()].sort((a, b) => a[0].localeCompare(b[0]));
  }, [visible]);

  const run = async (fn: () => Promise<void>) => {
    setError(null);
    setNotice(null);
    try {
      await fn();
    } catch (e) {
      const err = e as ApiError;
      setError(err?.message ?? '操作失败');
    }
  };

  const onStatus = (factor: FactorEntry, status: FactorStatus) =>
    run(async () => {
      setBusyId(factor.id);
      await factorsApi.setStatus(factor.id, status);
      setNotice(`${factor.label} → ${STATUS_LABEL[status]}`);
      onChanged?.();
    }).finally(() => setBusyId(null));

  const onArchive = (factor: FactorEntry) =>
    run(async () => {
      setBusyId(factor.id);
      await factorsApi.archive(factor.id);
      setNotice(`${factor.label} 已归档`);
      onChanged?.();
    }).finally(() => setBusyId(null));

  const onUnarchive = (factor: FactorEntry) =>
    run(async () => {
      setBusyId(factor.id);
      await factorsApi.unarchive(factor.id);
      setNotice(`${factor.label} 已取消归档`);
      onChanged?.();
    }).finally(() => setBusyId(null));

  const onDelete = (factor: FactorEntry) =>
    run(async () => {
      setBusyId(factor.id);
      try {
        await factorsApi.remove(factor.id);
        setNotice(`${factor.label} 已删除`);
        onChanged?.();
      } catch (e) {
        const err = e as ApiError;
        // 409 factor.referenced — the factor is used by a strategy.
        if (err?.status === 409) {
          setError(`${factor.label} 被策略引用，无法删除（可加 ?force=true 强删）`);
          return;
        }
        throw e;
      }
    }).finally(() => setBusyId(null));

  return (
    <div className={styles.wrap} data-testid="factor-library">
      <div className={styles.toolbar}>
        <input
          className={styles.search}
          type="search"
          value={search}
          placeholder="搜索因子 id / 名称"
          onChange={(e) => setSearch(e.target.value)}
          aria-label="搜索因子"
        />
        <select
          className={styles.select}
          value={group}
          onChange={(e) => setGroup(e.target.value)}
          aria-label="按分组筛选"
        >
          <option value="">全部分组</option>
          {groups.map((g) => (
            <option key={g.key} value={g.key}>
              {g.label}（{g.count}）
            </option>
          ))}
        </select>
        <label className={styles.checkbox}>
          <input
            type="checkbox"
            checked={showArchived}
            onChange={(e) => setShowArchived(e.target.checked)}
          />
          显示已归档
        </label>
      </div>

      {notice ? (
        <p className={styles.notice} role="status">
          {notice}
        </p>
      ) : null}
      {error ? (
        <p className={styles.error} role="alert">
          {error}
        </p>
      ) : null}

      {grouped.length === 0 ? (
        <p className={styles.empty}>没有匹配的因子。</p>
      ) : (
        grouped.map(([key, items]) => (
          <section key={key} className={styles.group}>
            <h3 className={styles.groupTitle}>
              {items[0].group_label || key}
              <span className={styles.groupCount}>{items.length}</span>
            </h3>
            <ul className={styles.list}>
              {items.map((f) => (
                <li
                  key={f.id}
                  className={`${styles.item} ${
                    selectedId === f.id ? styles.itemActive : ''
                  }`}
                  data-testid={`factor-row-${f.id}`}
                >
                  <button
                    type="button"
                    className={styles.itemMain}
                    onClick={() => onSelect?.(f)}
                    title={f.id}
                  >
                    <span className={styles.itemLabel}>{f.label}</span>
                    <span className={styles.itemId}>{f.id}</span>
                  </button>
                  <span className={styles.tags}>
                    <span
                      className={`${styles.badge} ${
                        f.source === 'custom' ? styles.badgeCustom : ''
                      }`}
                    >
                      {f.source === 'custom' ? '自定义' : '内置'}
                    </span>
                    {f.source === 'custom' ? (
                      <span className={styles.badge}>{STATUS_LABEL[f.status]}</span>
                    ) : null}
                    {f.direction === 'high' ? (
                      <span className={styles.badge}>越大越好</span>
                    ) : null}
                    {f.direction === 'low' ? (
                      <span className={styles.badge}>越小越好</span>
                    ) : null}
                  </span>
                  <span className={styles.actions}>
                    <button
                      type="button"
                      className={styles.action}
                      onClick={() => setGenerateId(f.id)}
                      title="由该因子生成一个排名策略"
                    >
                      生成策略
                    </button>
                  </span>
                  {f.source === 'custom' ? (
                    <span className={styles.actions}>
                      {nextStatuses(f).map((s) => (
                        <button
                          key={s}
                          type="button"
                          className={styles.action}
                          disabled={busyId === f.id}
                          onClick={() => onStatus(f, s)}
                        >
                          {STATUS_LABEL[s]}
                        </button>
                      ))}
                      {f.archived ? (
                        <button
                          type="button"
                          className={styles.action}
                          disabled={busyId === f.id}
                          onClick={() => onUnarchive(f)}
                        >
                          取消归档
                        </button>
                      ) : (
                        <button
                          type="button"
                          className={styles.action}
                          disabled={busyId === f.id}
                          onClick={() => onArchive(f)}
                        >
                          归档
                        </button>
                      )}
                      <button
                        type="button"
                        className={`${styles.action} ${styles.actionDanger}`}
                        disabled={busyId === f.id}
                        onClick={() => onDelete(f)}
                      >
                        删除
                      </button>
                    </span>
                  ) : null}
                </li>
              ))}
            </ul>
          </section>
        ))
      )}

      {generateId && (
        <GenerateStrategyDialog
          factorId={generateId}
          factorLabel={
            factors.find((f) => f.id === generateId)?.label ?? generateId
          }
          factorDirection={
            factors.find((f) => f.id === generateId)?.direction ?? 'unknown'
          }
          onGenerated={(slug) => {
            setGenerateId(null);
            navigate('/strategies/' + encodeURIComponent(slug));
          }}
          onClose={() => setGenerateId(null)}
        />
      )}
    </div>
  );
}
