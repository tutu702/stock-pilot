/**
 * 自定义复盘提示词弹窗 —— 页头「配置」按钮打开。
 *
 * 布局：
 *   ┌ ✎ 自定义复盘提示词                        [自定义] ✕ ┐
 *   │ ┌────────────────────────────────────────────────────┐│
 *   │ │ 可编辑提示词（默认模板 / 用户自定义）               ││
 *   │ └────────────────────────────────────────────────────┘│
 *   ├────────────────────────────────────────────────────────┤
 *   │ 1,513 / 32,000 字符  [填入默认模板] [恢复默认] [保存] │
 *   └────────────────────────────────────────────────────────┘
 *
 * 提示词存在后端（`user_preference` 的 `recap.prompt`），换设备还在。
 * 弹窗只编辑写法那半：合规红线由后端固定拼在最后、保存时不回传，界面上
 * 也不展示 —— 用户可以改写法，但改不掉「不给买卖指令」和免责声明。
 */

import { useEffect, useMemo, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../../api/error';
import { recapApi } from '../../api/recap';
import styles from './RecapPromptDialog.module.css';

/** 与后端 `recap::MAX_PROMPT_CHARS` 同一条线，读不到时先用前端默认值。 */
const FALLBACK_MAX_CHARS = 32_000;

export interface RecapPromptDialogProps {
  onClose: () => void;
}

/** Pencil glyph — the prompt editor. */
function PencilIcon() {
  return (
    <svg
      width="16"
      height="16"
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.7"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
    >
      <path d="M4 20h4l10-10-4-4L4 16z" />
      <path d="M14 6l4 4" />
    </svg>
  );
}

/** Count code points, not UTF-16 units — the backend counts `chars()`. */
function charCount(text: string): number {
  return Array.from(text).length;
}

function group(n: number): string {
  return n.toLocaleString('en-US');
}

export default function RecapPromptDialog({ onClose }: RecapPromptDialogProps) {
  const qc = useQueryClient();
  const [draft, setDraft] = useState('');
  const [notice, setNotice] = useState<string | null>(null);

  const query = useQuery({
    queryKey: ['recap', 'prompt'],
    queryFn: () => recapApi.getPrompt(),
    staleTime: 30_000,
  });

  const current = query.data;
  const maxChars = current?.max_chars ?? FALLBACK_MAX_CHARS;

  // Seed the editor once, when the first read lands — and never over what
  // the user has already typed (a slow read must not eat their draft).
  const seeded = useRef(false);
  const edited = useRef(false);
  useEffect(() => {
    if (!current || seeded.current) return;
    seeded.current = true;
    if (!edited.current) setDraft(current.prompt);
  }, [current]);

  const dirty = useMemo(
    () => Boolean(current) && draft !== current?.prompt,
    [draft, current],
  );
  const tooLong = charCount(draft) > maxChars;
  const overBy = tooLong ? charCount(draft) - maxChars : 0;

  const save = useMutation({
    mutationFn: (text: string) => {
      // 写成默认模板的样子 = 没有自定义，直接把偏好删掉，状态回到「默认模板」。
      const isDefault =
        current != null && text.trim() === current.default_prompt.trim();
      return recapApi.savePrompt(isDefault ? null : text);
    },
    onSuccess: (dto) => {
      qc.setQueryData(['recap', 'prompt'], dto);
      setDraft(dto.prompt);
      setNotice(dto.is_custom ? '已保存，使用自定义提示词' : '已保存，使用默认模板');
    },
    onError: (err) => {
      setNotice(err instanceof ApiError ? err.message : '保存失败，请稍后再试');
    },
  });

  const restore = useMutation({
    mutationFn: () => recapApi.savePrompt(null),
    onSuccess: (dto) => {
      qc.setQueryData(['recap', 'prompt'], dto);
      setDraft(dto.default_prompt);
      setNotice('已恢复默认提示词');
    },
    onError: (err) => {
      setNotice(err instanceof ApiError ? err.message : '恢复默认失败');
    },
  });

  const busy = save.isPending || restore.isPending;

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [onClose]);

  return (
    <div
      className={styles.overlay}
      role="dialog"
      aria-modal="true"
      aria-label="自定义复盘提示词"
      onClick={onClose}
    >
      <div className={styles.panel} onClick={(e) => e.stopPropagation()}>
        <header className={styles.header}>
          <span className={styles.headerIcon} aria-hidden="true">
            <PencilIcon />
          </span>
          <h2 className={styles.title}>自定义复盘提示词</h2>
          <span
            className={current?.is_custom ? styles.tagCustom : styles.tagDefault}
            data-testid="prompt-mode-tag"
          >
            {current?.is_custom ? '自定义' : '默认模板'}
          </span>
          <button
            type="button"
            className={styles.close}
            onClick={onClose}
            aria-label="关闭"
          >
            ✕
          </button>
        </header>

        <div className={styles.body}>
          {query.isLoading && <p className={styles.hint}>正在读取当前提示词…</p>}

          {query.isError && (
            <p className={styles.hint}>
              提示词读取失败，请稍后再试。
            </p>
          )}

          <textarea
            className={tooLong ? styles.editorOver : styles.editor}
            value={draft}
            spellCheck={false}
            aria-label="复盘提示词"
            placeholder="例如：重点拆解板块轮动与量能变化，少写指数点位。"
            onChange={(e) => {
              edited.current = true;
              setDraft(e.target.value);
              setNotice(null);
            }}
          />

          {tooLong && (
            <p className={styles.error} data-testid="prompt-error">
              超出上限 {group(overBy)} 字符，请删到 {group(maxChars)} 字符以内。
            </p>
          )}

          {notice && !tooLong && (
            <p className={styles.notice} data-testid="prompt-notice">
              {notice}
            </p>
          )}
        </div>

        <footer className={styles.footer}>
          <span className={tooLong ? styles.counterOver : styles.counter}>
            {group(charCount(draft))} / {group(maxChars)} 字符
          </span>
          <div className={styles.actions}>
            <button
              type="button"
              className={styles.ghostButton}
              disabled={!current || busy}
              onClick={() => {
                if (current) setDraft(current.default_prompt);
                setNotice(null);
              }}
            >
              填入默认模板
            </button>
            <button
              type="button"
              className={styles.ghostButton}
              disabled={!current || busy || !current.is_custom}
              onClick={() => restore.mutate()}
            >
              恢复默认
            </button>
            <button
              type="button"
              className={styles.primaryButton}
              disabled={!current || !dirty || tooLong || busy}
              onClick={() => save.mutate(draft)}
            >
              {busy ? '保存中…' : '保存'}
            </button>
          </div>
        </footer>
      </div>
    </div>
  );
}
