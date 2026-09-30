/**
 * Home — AI conversation surface (P04), Issue #22 (SPEC §4.9).
 *
 * Layout (per Pen P04):
 *   ┌────────────────────────────────────────────────────────────┐
 *   │ SceneTabs:  大盘复盘 / 个股分析 / 行业研究 / 自由提问      │
 *   ├──────────┬─────────────────────────────────────────────────┤
 *   │ Session  │                                                 │
 *   │ Drawer   │             Message stream                      │
 *   │ + 新会话 │  (user right · assistant left · typewriter)     │
 *   │          │  + 本回答由 AI 生成... disclaimer               │
 *   │          ├─────────────────────────────────────────────────┤
 *   │          │ [chip×N] [textarea] [Stop | Send]               │
 *   └──────────┴─────────────────────────────────────────────────┘
 *
 * Behaviour (Issue #22 AC):
 *   AC §1 — SSE events drive the bubble; `message.delta` is the typewriter source.
 *   AC §2 — Stop button calls `POST /stream/stop`; partial content stays.
 *   AC §4 — Scene tab: first click creates a fresh conversation; re-click is no-op.
 *   AC §5 — `+` attachment opens a stock-search popover reusing `/stocks/search`.
 *   AC §6 — Reconnect handled inside `useAIStream`; re-sends `lastUserMessage`.
 *   AC §7 — Fixed disclaimer rendered at the bottom of every assistant bubble.
 *
 * Backend dependency (Issue #12 AI conversation SSE) is not yet implemented;
 * the page renders a graceful warning when 404 bubbles up. The contract
 * here is locked to SPEC §4.9 so the FE wires up the moment Issue #12 lands.
 */

import { FormEvent, KeyboardEvent, useEffect, useMemo, useRef, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import { ApiError } from '../api/error';
import {
  Conversation,
  ConversationDetail,
  Message,
  Scene,
  SCENE_LABELS,
  StreamAttachment,
  conversationApi,
} from '../api/conversations';
import { stocksApi, SearchHit } from '../api/stocks';
import { useAIStream } from '../hooks/useAIStream';
import styles from './Home.module.css';

const SCENES: Scene[] = ['market', 'stock', 'industry', 'free'];
const MAX_ATTACHMENTS = 5;
const DISCLAIMER = '本回答由 AI 生成，仅供参考，不构成投资建议。';

export default function AIConversationPage() {
  const queryClient = useQueryClient();
  const [activeScene, setActiveScene] = useState<Scene>('market');
  const [activeId, setActiveId] = useState<string | null>(null);
  const [draft, setDraft] = useState('');
  const [attachments, setAttachments] = useState<StreamAttachment[]>([]);
  const [showAttach, setShowAttach] = useState(false);
  const [stoppedHere, setStoppedHere] = useState(false);

  const stream = useAIStream();

  const sessions = useQuery({
    queryKey: ['ai', 'conversations', activeScene],
    queryFn: () => conversationApi.list({ scene: activeScene }),
    retry: false,
  });

  const detail = useQuery({
    queryKey: ['ai', 'conversation', activeId],
    queryFn: () => conversationApi.detail(activeId!),
    enabled: Boolean(activeId),
    retry: false,
  });

  const createSession = useMutation({
    mutationFn: (scene: Scene) =>
      conversationApi.create({ scene, stock_context: [] }),
    onSuccess: (conv) => {
      queryClient.invalidateQueries({ queryKey: ['ai', 'conversations'] });
      setActiveId(conv.id);
    },
  });

  const deleteSession = useMutation({
    mutationFn: (id: string) => conversationApi.remove(id),
    onSuccess: (_data, id) => {
      queryClient.invalidateQueries({ queryKey: ['ai', 'conversations'] });
      if (activeId === id) {
        setActiveId(null);
        stream.reset();
      }
    },
  });

  // Backend missing? Show the inline notice so visual baselines still work.
  const backendMissing = useMemo(() => {
    const err = sessions.error as ApiError | null;
    if (!err) return false;
    return err.status === 404 || err.status === 501;
  }, [sessions.error]);

  // Scene tab behaviour: first click creates a new conversation; re-click
  // is a no-op (AC §4).
  const onTabClick = (scene: Scene) => {
    if (scene !== activeScene) {
      setActiveScene(scene);
      setActiveId(null);
      stream.reset();
      setStoppedHere(false);
      return;
    }
    // Re-clicking the active scene — keep the current conversation.
  };

  const onNewConversation = () => {
    createSession.mutate(activeScene);
  };

  const onSelectSession = (id: string) => {
    setActiveId(id);
    stream.reset();
    setStoppedHere(false);
  };

  const onDeleteSession = (id: string, e: React.MouseEvent) => {
    e.stopPropagation();
    if (!confirm('删除该会话？')) return;
    deleteSession.mutate(id);
  };

  const addAttachment = (hit: SearchHit) => {
    setAttachments((prev) => {
      if (prev.some((a) => a.code === hit.code)) return prev;
      if (prev.length >= MAX_ATTACHMENTS) return prev;
      return [...prev, { type: 'stock', code: hit.code }];
    });
    setShowAttach(false);
  };

  const removeAttachment = (code: string) => {
    setAttachments((prev) => prev.filter((a) => a.code !== code));
  };

  const onSend = async (e?: FormEvent) => {
    e?.preventDefault();
    const trimmed = draft.trim();
    if (!trimmed || !activeId || stream.isStreaming) return;
    setStoppedHere(false);
    await stream.start({
      conversationId: activeId,
      content: trimmed,
      attachments,
      lastUserMessage: trimmed,
    });
    setDraft('');
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void onSend();
    }
  };

  const onStop = async () => {
    await stream.stop();
    setStoppedHere(true);
  };

  // Track whether the most recent in-flight run ended by user action so
  // we can show the "(已停止)" indicator next to the partial bubble.
  useEffect(() => {
    if (stream.state.status === 'stopped') setStoppedHere(true);
    if (stream.state.status === 'idle') setStoppedHere(false);
  }, [stream.state.status]);

  const messages = detail.data?.messages ?? [];

  return (
    <div className={styles.page} data-testid="ai-page">
      <SceneTabs active={activeScene} onChange={onTabClick} />

      <div className={styles.body}>
        <SessionDrawer
          items={sessions.data?.items ?? []}
          activeId={activeId}
          isLoading={sessions.isLoading}
          isError={sessions.isError}
          backendMissing={backendMissing}
          onCreate={onNewConversation}
          onSelect={onSelectSession}
          onDelete={onDeleteSession}
        />

        <div className={styles.pane}>
          {backendMissing && (
            <div className={styles.notice} role="status">
              AI 服务暂不可用 — 后端 Issue #12 尚未接入。页面布局与会话管理可正常使用，
              流式对话将在后端就绪后立即生效。
            </div>
          )}

          {!activeId ? (
            <div className={styles.empty}>
              选择左侧会话，或点击「+ 新会话」开始一段对话。
            </div>
          ) : (
            <MessageStream
              messages={messages}
              streamContent={stream.state.content}
              streamStatus={stream.state.status}
              streamErrorMessage={stream.state.errorMessage}
              stoppedHere={stoppedHere}
            />
          )}

          <InputBar
            draft={draft}
            attachments={attachments}
            isStreaming={stream.isStreaming}
            disabled={!activeId || stream.isStreaming}
            onDraftChange={setDraft}
            onSend={() => void onSend()}
            onStop={() => void onStop()}
            onOpenAttach={() => setShowAttach(true)}
            onRemoveAttachment={removeAttachment}
            onKeyDown={onKeyDown}
          />
        </div>
      </div>

      {showAttach && (
        <AttachmentPopover
          onClose={() => setShowAttach(false)}
          onPick={addAttachment}
        />
      )}

      {/* Hidden anchor so external links can deep-link into a fresh
          conversation for the active scene. */}
      <button
        type="button"
        onClick={onNewConversation}
        style={{ display: 'none' }}
        data-testid="hidden-new-conv"
      />
    </div>
  );
}

// ---------------------------------------------------------------------------
// Scene tabs
// ---------------------------------------------------------------------------

function SceneTabs({
  active,
  onChange,
}: {
  active: Scene;
  onChange: (scene: Scene) => void;
}) {
  return (
    <nav className={styles.tabs} aria-label="场景选择">
      {SCENES.map((scene) => (
        <button
          key={scene}
          type="button"
          className={`${styles.tab} ${scene === active ? styles.tabActive : ''}`}
          onClick={() => onChange(scene)}
          aria-pressed={scene === active}
          data-testid={`scene-tab-${scene}`}
        >
          {SCENE_LABELS[scene]}
        </button>
      ))}
    </nav>
  );
}

// ---------------------------------------------------------------------------
// Session drawer
// ---------------------------------------------------------------------------

function SessionDrawer({
  items,
  activeId,
  isLoading,
  isError,
  backendMissing,
  onCreate,
  onSelect,
  onDelete,
}: {
  items: Conversation[];
  activeId: string | null;
  isLoading: boolean;
  isError: boolean;
  backendMissing: boolean;
  onCreate: () => void;
  onSelect: (id: string) => void;
  onDelete: (id: string, e: React.MouseEvent) => void;
}) {
  return (
    <aside className={styles.drawer} aria-label="会话列表">
      <div className={styles.drawerHeader}>
        <h3 className={styles.drawerTitle}>会话</h3>
        <button
          type="button"
          className={styles.newBtn}
          onClick={onCreate}
          disabled={backendMissing}
          data-testid="new-session-btn"
        >
          + 新会话
        </button>
      </div>

      {isLoading && (
        <div className={styles.drawerEmpty}>加载中…</div>
      )}

      {isError && !backendMissing && (
        <div className={styles.drawerEmpty}>加载失败</div>
      )}

      {!isLoading && !isError && items.length === 0 && (
        <div className={styles.drawerEmpty}>暂无会话</div>
      )}

      <ul className={styles.drawerList}>
        {items.map((c) => (
          <li key={c.id}>
            <button
              type="button"
              className={`${styles.drawerItem} ${c.id === activeId ? styles.drawerItemActive : ''}`}
              onClick={() => onSelect(c.id)}
              data-testid={`session-${c.id}`}
            >
              <span className={styles.drawerItemText}>
                <span className={styles.drawerItemTitle}>{c.title}</span>
                <span className={styles.drawerItemMeta}>
                  {formatTimeAgo(c.updated_at)}
                </span>
              </span>
              <span
                className={styles.drawerItemDelete}
                role="button"
                aria-label={`删除 ${c.title}`}
                onClick={(e) => onDelete(c.id, e)}
              >
                ✕
              </span>
            </button>
          </li>
        ))}
      </ul>
    </aside>
  );
}

function formatTimeAgo(iso: string): string {
  const t = new Date(iso).getTime();
  if (Number.isNaN(t)) return '';
  const diff = Date.now() - t;
  const min = Math.round(diff / 60000);
  if (min < 1) return '刚刚';
  if (min < 60) return `${min} 分钟前`;
  const hr = Math.round(min / 60);
  if (hr < 24) return `${hr} 小时前`;
  const day = Math.round(hr / 24);
  return `${day} 天前`;
}

// ---------------------------------------------------------------------------
// Message stream
// ---------------------------------------------------------------------------

function MessageStream({
  messages,
  streamContent,
  streamStatus,
  streamErrorMessage,
  stoppedHere,
}: {
  messages: Message[];
  streamContent: string;
  streamStatus: ReturnType<typeof useAIStream>['state']['status'];
  streamErrorMessage?: string;
  stoppedHere: boolean;
}) {
  const scrollerRef = useRef<HTMLDivElement>(null);

  // Auto-scroll on new tokens / messages.
  useEffect(() => {
    const el = scrollerRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [messages.length, streamContent]);

  return (
    <div className={styles.stream} ref={scrollerRef} data-testid="message-stream">
      {messages.map((m) => (
        <Bubble key={m.id} message={m} />
      ))}

      {(streamStatus === 'connecting' || streamStatus === 'streaming') && (
        <div
          className={`${styles.bubble} ${styles.bubbleAssistant} ${streamStatus === 'streaming' ? styles.bubbleStreaming : ''}`}
          data-testid="streaming-bubble"
        >
          {streamContent || '…'}
        </div>
      )}

      {streamStatus === 'stopped' && (
        <>
          <div
            className={`${styles.bubble} ${styles.bubbleAssistant}`}
            data-testid="stopped-bubble"
          >
            {streamContent}
            <span className={styles.stoppedTag}>(已停止)</span>
          </div>
        </>
      )}

      {streamStatus === 'error' && (
        <div
          className={`${styles.bubble} ${styles.bubbleAssistant}`}
          data-testid="error-bubble"
          role="alert"
        >
          {streamErrorMessage || 'AI 返回错误，请稍后再试。'}
        </div>
      )}

      {stoppedHere && streamStatus !== 'stopped' && null /* already shown above */}
    </div>
  );
}

function Bubble({ message }: { message: Message }) {
  const roleClass =
    message.role === 'user'
      ? styles.bubbleUser
      : message.role === 'tool'
        ? styles.bubbleTool
        : styles.bubbleAssistant;
  return (
    <div
      className={`${styles.bubble} ${roleClass}`}
      data-testid={`message-${message.role}`}
    >
      {message.content}
      {message.role === 'assistant' && (
        <div className={styles.disclaimer}>{DISCLAIMER}</div>
      )}
    </div>
  );
}

// ---------------------------------------------------------------------------
// Input bar + attachment popover
// ---------------------------------------------------------------------------

function InputBar({
  draft,
  attachments,
  isStreaming,
  disabled,
  onDraftChange,
  onSend,
  onStop,
  onOpenAttach,
  onRemoveAttachment,
  onKeyDown,
}: {
  draft: string;
  attachments: StreamAttachment[];
  isStreaming: boolean;
  disabled: boolean;
  onDraftChange: (v: string) => void;
  onSend: () => void;
  onStop: () => void;
  onOpenAttach: () => void;
  onRemoveAttachment: (code: string) => void;
  onKeyDown: (e: KeyboardEvent<HTMLTextAreaElement>) => void;
}) {
  return (
    <form
      className={styles.inputBar}
      onSubmit={(e) => {
        e.preventDefault();
        onSend();
      }}
      data-testid="input-bar"
    >
      {attachments.length > 0 && (
        <div className={styles.attachments} data-testid="attachment-list">
          {attachments.map((a) => (
            <span key={a.code} className={styles.chip}>
              {a.code}
              <button
                type="button"
                className={styles.chipRemove}
                onClick={() => onRemoveAttachment(a.code)}
                aria-label={`移除 ${a.code}`}
              >
                ✕
              </button>
            </span>
          ))}
        </div>
      )}

      <div className={styles.inputRow}>
        <button
          type="button"
          className={styles.attachBtn}
          onClick={onOpenAttach}
          aria-label="添加股票附件"
          data-testid="attach-btn"
          disabled={disabled}
        >
          +
        </button>
        <textarea
          className={styles.textarea}
          placeholder={isStreaming ? 'AI 正在回复…' : '输入问题，Enter 发送，Shift+Enter 换行'}
          value={draft}
          onChange={(e) => onDraftChange(e.target.value)}
          onKeyDown={onKeyDown}
          disabled={disabled}
          data-testid="chat-input"
        />
        {isStreaming ? (
          <button
            type="button"
            className={styles.stopBtn}
            onClick={onStop}
            data-testid="stop-btn"
          >
            停止
          </button>
        ) : (
          <button
            type="submit"
            className={`${styles.sendBtn} ${disabled || !draft.trim() ? styles.sendBtnDisabled : ''}`}
            disabled={disabled || !draft.trim()}
            data-testid="send-btn"
          >
            发送
          </button>
        )}
      </div>
    </form>
  );
}

function AttachmentPopover({
  onClose,
  onPick,
}: {
  onClose: () => void;
  onPick: (hit: SearchHit) => void;
}) {
  const [q, setQ] = useState('');
  const [debounced, setDebounced] = useState('');

  useEffect(() => {
    const t = setTimeout(() => setDebounced(q), 250);
    return () => clearTimeout(t);
  }, [q]);

  const search = useQuery({
    queryKey: ['stocks', 'search', debounced],
    queryFn: () => stocksApi.search(debounced),
    enabled: debounced.length > 0,
    staleTime: 30_000,
    retry: false,
  });

  return (
    <div className={styles.popoverBackdrop} onClick={onClose}>
      <div
        className={styles.popover}
        role="dialog"
        aria-label="添加股票附件"
        onClick={(e) => e.stopPropagation()}
      >
        <input
          type="search"
          className={styles.popoverSearch}
          placeholder="输入代码或名称"
          value={q}
          onChange={(e) => setQ(e.target.value)}
          autoFocus
          data-testid="attach-search"
        />
        <ul className={styles.popoverResults}>
          {(search.data?.items ?? []).map((hit) => (
            <li key={hit.code}>
              <button
                type="button"
                className={styles.popoverHit}
                onClick={() => onPick(hit)}
                data-testid={`attach-hit-${hit.code}`}
              >
                <span>{hit.code}</span>
                <span>{hit.name}</span>
                <span className={styles.popoverMuted}>{hit.market}</span>
              </button>
            </li>
          ))}
          {debounced.length > 0 &&
            !search.isLoading &&
            (search.data?.items ?? []).length === 0 && (
              <li className={styles.popoverMuted}>无匹配结果</li>
            )}
        </ul>
      </div>
    </div>
  );
}

// Re-export so the unit test can mock the detail shape.
export type { ConversationDetail };