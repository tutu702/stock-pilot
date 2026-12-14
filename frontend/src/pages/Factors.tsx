/**
 * Factor page (technical plan §11.1) — the factor platform's front door.
 *
 * Three tabs over one catalog:
 *
 *   检验   — run an inspection (trial / full / batch) and read the verdict.
 *   因子库 — browse, filter, and drive the factor state machine.
 *   编辑器 — write a user factor's Polars expression.
 *
 * The catalog comes from one query — the factor list is small, so the
 * filters run on the client.
 */

import { useCallback, useMemo, useState } from 'react';
import { useQuery } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import { FactorEntry, factorsApi } from '../api/factors';
import FactorDiscovery from '../components/factor/FactorDiscovery';
import FactorEditor from '../components/factor/FactorEditor';
import FactorLibrary from '../components/factor/FactorLibrary';
import styles from './Factors.module.css';

type Tab = 'discovery' | 'library' | 'editor';

const TABS: Array<{ key: Tab; label: string }> = [
  { key: 'discovery', label: '检验' },
  { key: 'library', label: '因子库' },
  { key: 'editor', label: '编辑器' },
];

export default function FactorsPage() {
  const [tab, setTab] = useState<Tab>('discovery');
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const catalog = useQuery({
    // ★ key 里带上「要不要含已归档」—— 否则策略详情页（不含归档）与本页
    //   （含归档）共用同一个缓存条目，**后写的赢**：谁先打开决定另一页
    //   看到的数据（形状一样、内容不同 ⇒ 静默地少一截）。
    queryKey: ['factors', 'catalog', 'archived'],
    queryFn: () => factorsApi.list({ include_archived: true }),
    retry: false,
  });

  const factors = useMemo(
    () => catalog.data?.factors ?? [],
    [catalog.data],
  );
  const groups = useMemo(() => catalog.data?.groups ?? [], [catalog.data]);

  const selected = useMemo(
    () => factors.find((f) => f.id === selectedId) ?? null,
    [factors, selectedId],
  );

  /** The factor the editor is working on — the selected one. */
  const editing = useMemo(
    () => factors.find((f) => f.id === selectedId) ?? null,
    [factors, selectedId],
  );

  const onPick = useCallback((id: string | null) => {
    setSelectedId(id);
  }, []);

  const error = catalog.error as ApiError | null;

  return (
    <div className={styles.page}>
      <header className={styles.header}>
        <h1 className={styles.title}>因子</h1>
        <div className={styles.headerMeta}>
          {catalog.data ? (
            <span className={styles.revision} data-testid="factor-revision">
              数据代次 {catalog.data.revision} · {factors.length} 个因子
            </span>
          ) : null}
        </div>
      </header>

      <nav className={styles.tabs} aria-label="因子功能">
        {TABS.map((t) => (
          <button
            key={t.key}
            type="button"
            className={`${styles.tab} ${tab === t.key ? styles.tabActive : ''}`}
            onClick={() => setTab(t.key)}
            data-testid={`factor-tab-${t.key}`}
          >
            {t.label}
          </button>
        ))}
      </nav>

      {error ? (
        <p className={styles.error} role="alert">
          {error.message ?? '因子目录加载失败'}
        </p>
      ) : null}

      {tab === 'discovery' ? (
        <FactorDiscovery
          factor={selected}
          factors={factors}
          onPick={(id) => onPick(id)}
          onReported={() => {
            void catalog.refetch();
          }}
        />
      ) : null}

      {tab === 'library' ? (
        <FactorLibrary
          factors={factors}
          groups={groups}
          selectedId={selectedId}
          onSelect={(f: FactorEntry) => onPick(f.id)}
          onChanged={() => {
            void catalog.refetch();
          }}
        />
      ) : null}

      {tab === 'editor' ? (
        <FactorEditor
          factor={editing}
          onSaved={() => {
            void catalog.refetch();
          }}
          onPick={(id) => onPick(id || null)}
        />
      ) : null}
    </div>
  );
}
