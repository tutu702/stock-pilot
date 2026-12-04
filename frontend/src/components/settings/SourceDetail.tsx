/**
 * 选中源详情卡 —— 介绍 + 凭据配置 + 能力状态。
 *
 * 凭据走「先探后存」: 后端保存前先实探一次上游, 探测失败返回
 * 400 `data_source.key_invalid` 且**不落盘**。
 * 完整 Key 永不下发 —— 这里只显示后端给的掩码串。
 */

import { useEffect, useState } from 'react';

import type {
  CapabilityInfo,
  ProviderInfo,
} from '../../api/dataSources';
import { servesCapability } from '../../lib/providerRouting';
import {
  BoltIcon,
  CapabilityIcon,
  CheckIcon,
  EyeIcon,
  KeyIcon,
  SaveIcon,
  TrashIcon,
} from './sourceIcons';
import styles from './DataSourcePanel.module.css';

const KIND_LABELS: Record<string, string> = {
  builtin: '内置',
  plugin: '第三方',
};

export default function SourceDetail({
  provider,
  capabilities,
  busy,
  error,
  onSaveKey,
  onClearKey,
}: {
  provider: ProviderInfo;
  capabilities: CapabilityInfo[];
  busy: boolean;
  error: string | null;
  onSaveKey: (name: string, apiKey: string) => void;
  onClearKey: (name: string) => void;
}) {
  const [draftKey, setDraftKey] = useState('');
  const [showKey, setShowKey] = useState(false);

  // 换源后清掉上一次的输入 —— 免得把 A 源的 Key 提交给 B 源。
  useEffect(() => {
    setDraftKey('');
    setShowKey(false);
  }, [provider.name]);

  // 能力状态面板 —— 与能力路由区同一套能力视图(参考实现的 7 档)。
  const rows = capabilities.map((cap) => ({
    cap,
    served: servesCapability(provider.datasets, cap),
  }));

  return (
    <section className={styles.detail} data-testid="source-detail">
      <div className={styles.detailHead}>
        <span className={styles.detailIcon}>
          <BoltIcon size={16} />
        </span>
        <div className={styles.detailHeadBody}>
          <div className={styles.detailTitleRow}>
            <h2 className={styles.detailTitle}>{provider.display_name}</h2>
            <span className={styles.detailMeta}>
              {KIND_LABELS[provider.kind] ?? provider.kind}
            </span>
            {provider.available ? (
              <span className={styles.tagOk}>
                <CheckIcon />
                服务中
              </span>
            ) : (
              <span className={styles.tagWarn}>未就绪</span>
            )}
          </div>
          <p className={styles.detailDesc}>{provider.description}</p>
        </div>
      </div>

      {provider.homepage && (
        <a
          className={styles.homeLink}
          href={provider.homepage}
          target="_blank"
          rel="noreferrer"
        >
          {provider.display_name} 官网 ↗
        </a>
      )}

      <div className={styles.chipRow}>
        {rows
          .filter((r) => r.served)
          .map((r) => (
          <span key={r.cap.id} className={styles.capChip}>
            <CheckIcon />
            {r.cap.label}
          </span>
        ))}
      </div>

      <div className={styles.divider} />

      <div className={styles.detailCols}>
        <div className={styles.keyBlock}>
          <div className={styles.keyHead}>
            <span className={styles.keyIcon}>
              <KeyIcon />
            </span>
            <span className={styles.fieldLabel}>API Key</span>
            {provider.api_key_env && (
              <code className={styles.mono}>{provider.api_key_env}</code>
            )}
          </div>
          <p className={styles.hintText}>
            {`向该数据源官方申请 API Key。Key 保存在本地，验证和取数时发送给该数据源用于认证。环境变量可作为后备配置。`}
          </p>

          <div className={styles.statusLabel}>状态</div>
          <div className={styles.statusRow}>
            {provider.api_key_masked ? (
              <span className={styles.statusOk} data-testid="source-key-status">
                已配置 {provider.api_key_masked}
              </span>
            ) : (
              <span className={styles.statusWarn} data-testid="source-key-status">
                未配置
              </span>
            )}
            <button
              type="button"
              className={styles.btnGhost}
              disabled={busy || !provider.api_key_masked}
              onClick={() => onClearKey(provider.name)}
              data-testid="source-key-clear"
            >
              <TrashIcon />
              <span>清除</span>
            </button>
          </div>

          <div className={styles.inputWrap}>
            <input
              className={`${styles.input} ${styles.inputWithButton}`}
              type={showKey ? 'text' : 'password'}
              value={draftKey}
              placeholder="粘贴新 Key 替换当前"
              onChange={(e) => setDraftKey(e.target.value)}
              data-testid="source-key-input"
            />
            <button
              type="button"
              className={styles.eyeBtn}
              onClick={() => setShowKey((v) => !v)}
              aria-label={showKey ? '隐藏 API Key' : '显示 API Key'}
              title={showKey ? '隐藏' : '显示'}
              data-testid="source-key-toggle"
            >
              <EyeIcon />
            </button>
          </div>

          <button
            type="button"
            className={`${styles.btnPrimary} ${styles.btnBlock}`}
            disabled={busy || draftKey.trim().length === 0}
            onClick={() => onSaveKey(provider.name, draftKey.trim())}
            data-testid="source-key-save"
          >
            <SaveIcon />
            <span>保存并检测</span>
          </button>

          {error && (
            <div className={styles.error} data-testid="source-detail-error">
              {error}
            </div>
          )}
        </div>

        <div className={styles.capPanel}>
          {rows.map(({ cap, served }) => (
            <div
              key={cap.id}
              className={styles.capPanelRow}
              data-testid={`source-capability-${cap.id}`}
            >
              <span className={styles.capPanelIcon}>
                <CapabilityIcon id={cap.id} />
              </span>
              {/* 能力清单用**完整名称** —— 这一列有整行空间, 用两字简称
                  会让人对不上号(「除权」到底指什么?)。 */}
              <span className={styles.capPanelName}>{cap.full_label}</span>
              <span className={styles.capPanelDesc}>{cap.desc}</span>
              {served ? (
                <span className={styles.statusOk}>
                  <CheckIcon />
                  服务中
                </span>
              ) : (
                <span className={styles.statusMuted}>—</span>
              )}
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}
