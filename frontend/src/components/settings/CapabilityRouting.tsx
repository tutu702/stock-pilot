/**
 * 能力路由区 —— 以「能力」为主视图。
 *
 * 能力清单来自后端能力矩阵(能力 id / 名称 / 说明 / 覆盖的数据集),
 * 前端不自带清单 —— 后端新增能力时这里自动跟上。
 *
 * 候选标签只列**当前真的能提供该能力**的源; 声明了但没配好凭据的源进 `pending`,
 * 置灰并把原因挂在 title 上 —— 隐藏掉等于让用户以为「没这个源」。
 *
 * 交互: 点候选标签 → `PUT /data-sources/routes`(乐观更新 + 失败回滚)。
 */

import type { CapabilityInfo } from '../../api/dataSources';
import { CapabilityIcon, RefreshIcon, RoutingIcon } from './sourceIcons';
import styles from './DataSourcePanel.module.css';

export default function CapabilityRouting({
  capabilities,
  busy,
  onPick,
  onReset,
}: {
  capabilities: CapabilityInfo[];
  busy: boolean;
  /** 把这项能力路由到 `provider`。 */
  onPick: (cap: CapabilityInfo, provider: string) => void;
  onReset: () => void;
}) {
  return (
    <section className={styles.section} data-testid="capability-routing">
      <div className={styles.sectionHead}>
        <div className={styles.headTitle}>
          <span className={styles.headIcon}>
            <RoutingIcon />
          </span>
          <h2 className={styles.sectionTitle}>能力路由</h2>
          <span className={styles.sectionCount}>
            {capabilities.length} 个能力
          </span>
        </div>
        <div className={styles.actions}>
          <button
            type="button"
            className={styles.btnGhost}
            onClick={onReset}
            disabled={busy}
            data-testid="capability-reset"
          >
            <RefreshIcon />
            <span>恢复默认</span>
          </button>
        </div>
      </div>

      <p className={styles.sectionHint}>
        {`每个能力独立选择提供方 —— 点标签即刻生效。选项只列出当前可提供该能力的源（各源按自身可用性过滤）；未就绪的源置灰提示。`}
      </p>

      <div className={styles.capGrid}>
        {capabilities.map((cap) => (
          <div
            key={cap.id}
            className={`${styles.capCard} ${
              cap.usable ? '' : styles.capCardMuted
            }`}
            data-testid={`capability-${cap.id}`}
          >
            <div className={styles.capHead}>
              <span className={styles.capIcon}>
                <CapabilityIcon id={cap.id} />
              </span>
              <span className={styles.capName}>{cap.label}</span>
            </div>
            <div className={styles.capDesc}>{cap.desc}</div>
            <div className={styles.capCurrent}>
              <span className={styles.capCurrentLabel}>当前</span>
              {cap.usable ? (
                <span className={styles.capCurrentValue}>
                  <span className={styles.dotOk} aria-hidden="true" />
                  {cap.effective_display}
                </span>
              ) : (
                <span className={styles.capUnavailable}>
                  <span aria-hidden="true">⚠</span> 能力不可用
                </span>
              )}
            </div>
            <div className={styles.divider} />
            <div className={styles.chipRow}>
              {(cap.candidates ?? []).map((c) => (
                <button
                  key={c.name}
                  type="button"
                  className={`${styles.chip} ${
                    c.name === cap.effective ? styles.chipActive : ''
                  }`}
                  onClick={() => onPick(cap, c.name)}
                  disabled={busy}
                  data-testid={`capability-${cap.id}-${c.name}`}
                >
                  {c.display}
                </button>
              ))}
              {(cap.pending ?? []).map((c) => (
                <button
                  key={c.name}
                  type="button"
                  className={`${styles.chip} ${styles.chipPending}`}
                  disabled
                  title={c.note ?? c.status}
                  data-testid={`capability-${cap.id}-pending-${c.name}`}
                >
                  <span className={styles.blockedIcon} aria-hidden="true">
                    ⊘
                  </span>
                  {c.display}
                </button>
              ))}
              {!(cap.candidates ?? []).length && !(cap.pending ?? []).length && (
                <span className={styles.capNote}>本项目未接入该能力</span>
              )}
            </div>
          </div>
        ))}
      </div>
    </section>
  );
}
