/**
 * 数据源卡片网格 —— 以「源」为主视图。
 *
 * 每张卡: 名称 + 类型标签 + 声明的能力芯片 + 「服务中 N 项能力」+「套用」按钮。
 * 「套用」= 把这个源接管它声明的全部能力(算法见 `lib/providerRouting.ts`)。
 *
 * 能力芯片的显示名取自**后端能力矩阵**, 前端不自带 dataset → 名称表 ——
 * 后端新增能力时卡片自动跟上。
 */

import type { CapabilityInfo, ProviderInfo } from '../../api/dataSources';
import { servesCapability } from '../../lib/providerRouting';
import { CheckIcon, RefreshIcon, SourceIcon } from './sourceIcons';
import styles from './DataSourcePanel.module.css';

const KIND_LABELS: Record<string, string> = {
  builtin: '内置',
  plugin: '第三方',
};

export default function SourceGrid({
  providers,
  capabilities,
  selected,
  busy,
  onSelect,
  onApply,
  onReload,
}: {
  providers: ProviderInfo[];
  capabilities: CapabilityInfo[];
  selected: string | null;
  busy: boolean;
  onSelect: (provider: ProviderInfo) => void;
  onApply: (provider: ProviderInfo) => void;
  onReload: () => void;
}) {
  /** 这个源能提供哪些能力(覆盖该能力绑定的全部数据集才算)。 */
  const servedOf = (p: ProviderInfo) =>
    capabilities.filter((c) => servesCapability(p.datasets, c));

  return (
    <section className={styles.section} data-testid="source-grid">
      <div className={styles.sectionHead}>
        <div className={styles.headTitle}>
          <span className={styles.headIcon}>
            <SourceIcon />
          </span>
          <h2 className={styles.sectionTitle}>数据源</h2>
          <span className={styles.sectionPath}>能力路由与凭据配置</span>
        </div>
        <div className={styles.actions}>
          <button
            type="button"
            className={styles.btnGhost}
            onClick={onReload}
            disabled={busy}
            data-testid="source-reload"
          >
            <RefreshIcon />
            <span>重新加载</span>
          </button>
        </div>
      </div>

      <p className={styles.sectionHint}>
        {`数据源已插件化 —— 每个源声明自己能提供哪些能力，下方「套用」可让它一次性接管全部能力；未配置凭据的源不参与路由。`}
      </p>

      <div className={styles.sourceGrid}>
        {providers.map((p) => (
          <div
            key={p.name}
            // 整张卡可点 —— 与参考实现一致: 点卡片任意位置即切换选中源。
            className={`${styles.sourceCard} ${
              p.name === selected ? styles.sourceCardActive : ''
            } ${p.available ? '' : styles.sourceCardMuted}`}
            data-testid={`source-card-${p.name}`}
            role="button"
            tabIndex={0}
            aria-pressed={p.name === selected}
            aria-label={`查看 ${p.display_name} 详情`}
            onClick={() => onSelect(p)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' || e.key === ' ') {
                e.preventDefault();
                onSelect(p);
              }
            }}
          >
            <div className={styles.sourceHead}>
              <span className={styles.sourceNameBtn} data-testid={`source-select-${p.name}`}>
                <span
                  className={p.available ? styles.dotOk : styles.dotMuted}
                  aria-hidden="true"
                />
                <span className={styles.sourceName}>{p.display_name}</span>
              </span>
              <span className={styles.tag}>{KIND_LABELS[p.kind] ?? p.kind}</span>
            </div>

            <div className={styles.chipRow}>
              {servedOf(p).map((c) => (
                <span key={c.id} className={styles.capChip}>
                  <CheckIcon />
                  {c.label}
                </span>
              ))}
            </div>

            {!p.available && <div className={styles.sourceDesc}>{p.status}</div>}

            <div className={styles.divider} />

            <div className={styles.sourceFooter}>
              <span className={styles.sourceMeta}>
                {p.available
                  ? `服务中 ${servedOf(p).length} 项能力`
                  : '未就绪 · 不参与路由'}
              </span>
              <button
                type="button"
                className={styles.btnGhost}
                // 卡片本身可点 —— 「套用」不能连带触发选中。
                onClick={(e) => {
                  e.stopPropagation();
                  onApply(p);
                }}
                disabled={busy || !p.available}
                data-testid={`source-apply-${p.name}`}
              >
                套用
              </button>
            </div>
          </div>
        ))}
      </div>

      <p className={styles.footnote}>
        {`芯片: 高亮 = 服务中 · 未就绪的源置灰并注明原因 · 单击卡片查看详情与配置点（套用）让该源接管其适配的全部能力`}
      </p>
    </section>
  );
}
