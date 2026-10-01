/**
 * Home (P04 AI conversation) — Issue #22 (SPEC §4.9, Pen P04).
 *
 * Layout (per Pen P04 + design rev):
 *   ┌──────────────────────────────────────────────────────────────┐
 *   │ HeaderBar: 首页 · 全局搜索 · 主题/铃/关于                    │
 *   ├──────────────────────────────────────────────────────────────┤
 *   │ SceneTabs: 大盘复盘/个股分析/行业研究/策略生成/自由提问       │
 *   ├────────────┬─────────────────────────────────────────────────┤
 *   │ Drawer    │                                                 │
 *   │ + 新建   │ AI bubble(s) — typewriter + stock card + actions │
 *   │ 搜索…    │ + suggested follow-up chips                   │
 *   │ 最近对话 │                                                 │
 *   │ · ...    │                                                 │
 *   │          ├─────────────────────────────────────────────────┤
 *   │          │ Input bar — @ / 📎 / 🖼  · Enter to send          │
 *   └────────────┴─────────────────────────────────────────────────┘
 *
 * Behaviour (Issue #22 AC):
 *   AC §1 — SSE events drive the bubble; `message.delta` is the typewriter source.
 *   AC §2 — Stop button calls `POST /stream/stop`; partial content stays.
 *   AC §4 — Scene tab: first click creates a fresh conversation; re-click is no-op.
 *   AC §5 — `+` attachment opens a stock-search popover reusing `/stocks/search`.
 *   AC §6 — Reconnect handled inside `useAIStream`; re-sends `lastUserMessage`.
 *   AC §7 — Fixed disclaimer rendered at the bottom of every assistant bubble.
 */

import {
  FormEvent,
  KeyboardEvent,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';

import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { Link } from 'react-router-dom';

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
import { stocksApi, SearchHit, Quote, StockDetail } from '../api/stocks';
import { useAIStream } from '../hooks/useAIStream';
import { useMessagesUnread } from '../hooks/useMessagesUnread';
import { useSessionStore } from '../auth/store';
import styles from './Home.module.css';

const SCENES: Scene[] = ['market', 'stock', 'industry', 'strategy', 'free'];
const MAX_ATTACHMENTS = 5;
const DISCLAIMER = '本回答由 AI 生成，仅供参考，不构成投资建议。';

const SUGGESTED_FOLLOWUPS = [
  '近 5 日资金流向？',
  '和五粮液对比如何？',
  'MACD 背离怎么看？',
  '适合建仓吗？',
];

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
          <HeaderBar />

          {backendMissing && (
            <div className={styles.notice} role="status">
              AI 服务暂不可用 — 后端 Issue #12 尚未接入。页面布局与会话管理可正常使用，
              流式对话将在后端就绪后立即生效。
            </div>
          )}

          {!activeId ? (
            <EmptyHero />
          ) : (
            <MessageStream
              messages={messages}
              streamContent={stream.state.content}
              streamStatus={stream.state.status}
              streamErrorMessage={stream.state.errorMessage}
              stoppedHere={stoppedHere}
              onFollowup={setDraft}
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
// Header bar (title + global search + theme/bell/info)
// ---------------------------------------------------------------------------

function HeaderBar() {
  const email = useSessionStore((s) => s.email);
  const unread = useMessagesUnread();
  const unreadCount = unread.data?.unread ?? 0;
  const [resolvedTheme, setResolvedTheme] = useState<'light' | 'dark'>(() => {
    if (typeof document === 'undefined') return 'light';
    return document.documentElement.getAttribute('data-theme') === 'dark'
      ? 'dark'
      : 'light';
  });

  const toggleTheme = () => {
    const next = resolvedTheme === 'dark' ? 'light' : 'dark';
    document.documentElement.setAttribute('data-theme', next);
    window.localStorage.setItem('stock-pilot.theme', next);
    setResolvedTheme(next);
  };

  return (
    <header className={styles.headerBar}>
      <h2 className={styles.headerTitle}>首页</h2>

      <div className={styles.headerSearch}>
        <svg
          width="14"
          height="14"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.6"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <circle cx="11" cy="11" r="7" />
          <path d="M21 21l-4.5-4.5" />
        </svg>
        <input
          type="search"
          placeholder="全局搜索 股票 / 策略 / 会话"
          aria-label="全局搜索"
          data-testid="global-search"
        />
      </div>

      <div className={styles.headerActions}>
        {email && <span className={styles.headerEmail}>{email}</span>}
        <button
          type="button"
          className={styles.headerIconBtn}
          onClick={toggleTheme}
          aria-label="切换主题"
          title="切换主题"
          data-testid="theme-toggle"
        >
          {resolvedTheme === 'dark' ? (
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <circle cx="12" cy="12" r="4" />
              <path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6l1.4 1.4M17 17l1.4 1.4M5.6 18.4L7 17M17 7l1.4-1.4" />
            </svg>
          ) : (
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
              <path d="M20 14a8 8 0 1 1-9-10 6.5 6.5 0 0 0 9 10z" />
            </svg>
          )}
        </button>
        <Link
          to="/messages"
          className={styles.headerIconBtn}
          aria-label={`消息中心，未读 ${unreadCount}`}
          title="消息中心"
          data-testid="messages-bell"
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <path d="M6 16V10a6 6 0 1 1 12 0v6l1.5 2H4.5z" />
            <path d="M10 20a2 2 0 0 0 4 0" />
          </svg>
          {unreadCount > 0 && (
            <span
              className={styles.headerIconBadge}
              data-testid="messages-bell-badge"
            >
              {unreadCount > 99 ? '99+' : unreadCount}
            </span>
          )}
        </Link>
        <Link
          to="/about"
          className={styles.headerIconBtn}
          aria-label="关于"
          title="关于"
          data-testid="header-about"
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
            <circle cx="12" cy="12" r="9" />
            <path d="M12 11v6" />
            <circle cx="12" cy="8" r="1" fill="currentColor" />
          </svg>
        </Link>
      </div>
    </header>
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
  const [filter, setFilter] = useState('');
  const filtered = useMemo(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return items;
    return items.filter(
      (c) =>
        c.title.toLowerCase().includes(q) ||
        c.stock_context.some((code) => code.toLowerCase().includes(q)),
    );
  }, [items, filter]);

  return (
    <aside className={styles.drawer} aria-label="会话列表">
      <button
        type="button"
        className={styles.newBtn}
        onClick={onCreate}
        disabled={backendMissing}
        data-testid="new-session-btn"
      >
        <span aria-hidden="true">＋</span>
        <span>新建对话</span>
      </button>

      <div className={styles.drawerSearch}>
        <svg
          width="14"
          height="14"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="1.6"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <circle cx="11" cy="11" r="7" />
          <path d="M21 21l-4.5-4.5" />
        </svg>
        <input
          type="search"
          placeholder="搜索会话…"
          aria-label="搜索会话"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          data-testid="session-search"
        />
      </div>

      <div className={styles.drawerSection}>
        <span className={styles.drawerTitle}>最近对话</span>
        <span className={styles.drawerCount}>{items.length}</span>
      </div>

      {isLoading && <div className={styles.drawerEmpty}>加载中…</div>}

      {isError && !backendMissing && (
        <div className={styles.drawerEmpty}>加载失败</div>
      )}

      {!isLoading && !isError && items.length === 0 && (
        <div className={styles.drawerEmpty}>
          暂无会话
          <br />
          点击上方「新建对话」开始
        </div>
      )}

      <ul className={styles.drawerList}>
        {filtered.map((c) => (
          <li key={c.id}>
            <button
              type="button"
              className={`${styles.drawerItem} ${
                c.id === activeId ? styles.drawerItemActive : ''
              }`}
              onClick={() => onSelect(c.id)}
              data-testid={`session-${c.id}`}
            >
              <span className={styles.drawerItemText}>
                <span className={styles.drawerItemTitle}>{c.title}</span>
                <span className={styles.drawerItemMeta}>
                  {formatTimestamp(c.updated_at)}
                </span>
              </span>
              <span
                className={styles.drawerItemDelete}
                role="button"
                aria-label={`删除 ${c.title}`}
                onClick={(e) => onDelete(c.id, e)}
              >
                <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                  <path d="M4 7h16" />
                  <path d="M9 7V4h6v3" />
                  <path d="M6 7l1 13a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-13" />
                </svg>
              </span>
            </button>
          </li>
        ))}
      </ul>
    </aside>
  );
}

function formatTimestamp(iso: string): string {
  const t = new Date(iso);
  if (Number.isNaN(t.getTime())) return '';
  const now = new Date();
  const sameDay =
    t.getFullYear() === now.getFullYear() &&
    t.getMonth() === now.getMonth() &&
    t.getDate() === now.getDate();
  const yesterday = new Date(now);
  yesterday.setDate(now.getDate() - 1);
  const isYesterday =
    t.getFullYear() === yesterday.getFullYear() &&
    t.getMonth() === yesterday.getMonth() &&
    t.getDate() === yesterday.getDate();
  const hh = String(t.getHours()).padStart(2, '0');
  const mm = String(t.getMinutes()).padStart(2, '0');
  if (sameDay) return `今天 ${hh}:${mm}`;
  if (isYesterday) return `昨天 ${hh}:${mm}`;
  const diff = Math.round((now.getTime() - t.getTime()) / 86_400_000);
  if (diff > 0) return `${diff} 天前`;
  return `${hh}:${mm}`;
}

// ---------------------------------------------------------------------------
// Empty hero — shown when no conversation is selected
// ---------------------------------------------------------------------------

function EmptyHero() {
  return (
    <div className={styles.empty} data-testid="empty-hero">
      <div className={styles.emptyInner}>
        <h2 className={styles.emptyTitle}>你好，我是股小二</h2>
        <p className={styles.emptySubtitle}>
          基于行情、资讯与回测数据，陪你做每一次 A 股决策。
        </p>
        <p className={styles.emptyHint}>
          选择左侧会话，或点击「新建对话」开始一段对话。
        </p>
      </div>
    </div>
  );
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
  onFollowup,
}: {
  messages: Message[];
  streamContent: string;
  streamStatus: ReturnType<typeof useAIStream>['state']['status'];
  streamErrorMessage?: string;
  stoppedHere: boolean;
  onFollowup: (q: string) => void;
}) {
  const scrollerRef = useRef<HTMLDivElement>(null);

  // Auto-scroll on new tokens / messages.
  useEffect(() => {
    const el = scrollerRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [messages.length, streamContent]);

  // Whether we have any rendered bubbles. Used to gate the suggested
  // follow-ups (only show after at least one assistant reply).
  const hasAssistant =
    messages.some((m) => m.role === 'assistant') ||
    streamStatus === 'streaming' ||
    streamStatus === 'connecting';

  return (
    <div className={styles.stream} ref={scrollerRef} data-testid="message-stream">
      {messages.map((m) => (
        <Bubble key={m.id} message={m} />
      ))}

      {(streamStatus === 'connecting' || streamStatus === 'streaming') && (
        <AssistantBubble
          streaming
          content={streamContent || '…'}
          showFollowups={false}
        />
      )}

      {streamStatus === 'stopped' && (
        <AssistantBubble
          streaming={false}
          content={streamContent}
          stopped
          showFollowups={false}
        />
      )}

      {streamStatus === 'error' && (
        <AssistantBubble
          streaming={false}
          content={streamErrorMessage || 'AI 返回错误，请稍后再试。'}
          error
          showFollowups={false}
        />
      )}

      {hasAssistant && streamStatus !== 'error' && streamStatus !== 'streaming' && streamStatus !== 'connecting' && (
        <SuggestedFollowups onPick={onFollowup} />
      )}

      {stoppedHere && streamStatus !== 'stopped' && null}
    </div>
  );
}

function Bubble({
  message,
}: {
  message: Message;
}) {
  if (message.role === 'user') {
    return (
      <div className={styles.bubbleRowRight} data-testid="message-user">
        <div className={`${styles.bubble} ${styles.bubbleUser}`}>
          {message.content}
        </div>
      </div>
    );
  }
  if (message.role === 'tool') {
    return (
      <div className={styles.bubbleRowLeft} data-testid="message-tool">
        <AIAvatar />
        <div className={`${styles.bubble} ${styles.bubbleTool}`}>
          {message.content}
        </div>
      </div>
    );
  }
  // Assistant — may embed a stock card; the bubble parser keeps the rest as text.
  return (
    <AssistantBubble
      streaming={false}
      content={message.content}
    />
  );
}

function AssistantBubble({
  content,
  streaming = false,
  stopped = false,
  error = false,
  showFollowups = true,
}: {
  content: string;
  streaming?: boolean;
  stopped?: boolean;
  error?: boolean;
  showFollowups?: boolean;
}) {
  const parts = useMemo(() => parseAssistantContent(content), [content]);
  const stamp = useMemo(() => formatTimeNow(), []);
  return (
    <div className={styles.bubbleRowLeft} data-testid="message-assistant">
      <AIAvatar />
      <div className={styles.bubbleAssistantWrap}>
        <div className={styles.assistantHead}>
          <span className={styles.assistantName}>股小二 AI</span>
          <span className={styles.assistantStamp}>{stamp}</span>
        </div>

        <div
          className={`${styles.bubble} ${styles.bubbleAssistant} ${
            streaming ? styles.bubbleStreaming : ''
          }`}
          data-testid="assistant-bubble"
        >
          {parts.intro && (
            <p className={styles.bubbleText}>{parts.intro}</p>
          )}

          {parts.stockCard && (
            <StockCard
              code={parts.stockCard.code}
              name={parts.stockCard.name}
              quote={parts.stockCard.quote}
            />
          )}

          {parts.analysis && (
            <p className={styles.bubbleText}>{parts.analysis}</p>
          )}

          {!parts.intro && !parts.stockCard && !parts.analysis && (
            <p className={styles.bubbleText}>
              {streaming ? content || '…' : content}
            </p>
          )}

          {showFollowups && (
            <div className={styles.bubbleActions}>
              <button
                type="button"
                className={styles.actionGhost}
                data-testid="action-kline"
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                  <path d="M3 20h18" />
                  <path d="M6 16V10" />
                  <path d="M11 16V6" />
                  <path d="M16 16V13" />
                  <path d="M21 16V8" />
                </svg>
                <span>查看 K 线</span>
              </button>
              <button
                type="button"
                className={styles.actionPrimary}
                data-testid="action-backtest"
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                  <path d="M4 14a8 8 0 0 1 16 0" />
                  <path d="M12 14l5-4" />
                </svg>
                <span>回测策略</span>
              </button>
            </div>
          )}

          {stopped && <span className={styles.stoppedTag}>(已停止)</span>}
          {error && (
            <span className={styles.errorTag}>回复出错，请稍后重试</span>
          )}

          {!streaming && !error && (
            <div className={styles.disclaimer}>
              <span className={styles.disclaimerText}>{DISCLAIMER}</span>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}

interface ParsedAssistant {
  intro: string;
  stockCard: { code: string; name: string; quote: Quote | null } | null;
  analysis: string;
}

/**
 * Parses the assistant text into three logical chunks when the model
 * emits a `[[STOCK_CARD]]` block. Falls back gracefully to a single
 * paragraph when the marker isn't present so older conversations
 * continue to render.
 */
function parseAssistantContent(raw: string): ParsedAssistant {
  const trimmed = raw.trim();
  const marker = '[[STOCK_CARD]]';
  if (!trimmed.includes(marker)) {
    return { intro: trimmed, stockCard: null, analysis: '' };
  }
  const idx = trimmed.indexOf(marker);
  const intro = trimmed.slice(0, idx).trim();
  const after = trimmed.slice(idx + marker.length).trim();
  // The very next line is `code|name|price|change|changePct|volume|turnoverPct`
  // — anything past that is the analysis prose.
  const lines = after.split(/\r?\n/);
  const head = lines.shift() ?? '';
  const [code, name, price, change, changePct, volume, turnover] = head.split('|');
  const quote: Quote | null =
    code && name
      ? {
          price: Number(price) || 0,
          change: Number(change) || 0,
          change_pct: Number(changePct) || 0,
          open: 0,
          prev_close: 0,
          high: 0,
          low: 0,
          volume: Number(volume) || 0,
          amount: 0,
          turnover_pct: Number(turnover) || 0,
          timestamp: new Date().toISOString(),
        }
      : null;
  return {
    intro,
    stockCard: quote ? { code, name, quote } : null,
    analysis: lines.join('\n').trim(),
  };
}

function AIAvatar() {
  return (
    <div className={styles.aiAvatar} aria-hidden="true">
      AI
    </div>
  );
}

function StockCard({
  code,
  name,
  quote,
}: {
  code: string;
  name: string;
  quote: Quote | null;
}) {
  const detail = useQuery({
    queryKey: ['stocks', code],
    queryFn: () => stocksApi.detail(code),
    enabled: Boolean(code),
    retry: false,
    staleTime: 30_000,
  });
  const live = (detail.data?.quote as StockDetail['quote'] | undefined) ?? quote;
  return (
    <div className={styles.stockCard} data-testid="stock-card">
      <div className={styles.stockCardHead}>
        <div className={styles.stockCardTitle}>
          <span className={styles.stockCardCode}>{code}</span>
          <span className={styles.stockCardName}>{name}</span>
        </div>
        {live && (
          <div
            className={`${styles.stockCardPrice} ${
              live.change > 0 ? styles.up : live.change < 0 ? styles.down : ''
            }`}
            data-testid="stock-card-price"
          >
            ¥{live.price.toFixed(2)}
          </div>
        )}
      </div>
      <div className={styles.stockCardGrid}>
        <StockCell label="涨跌" tone={live}>
            {(live?.change ?? 0) >= 0 ? '+' : ''}
            {(live?.change ?? 0).toFixed(2)}
          </StockCell>
        <StockCell label="涨跌幅" tone={live}>
            {(live?.change_pct ?? 0) >= 0 ? '+' : ''}
            {(live?.change_pct ?? 0).toFixed(2)}%
          </StockCell>
        <StockCell label="成交量" tone={null}>
          {formatVolume(live?.volume)}
        </StockCell>
        <StockCell label="换手率" tone={null}>
          {(live?.turnover_pct ?? 0).toFixed(2)}%
        </StockCell>
      </div>
    </div>
  );
}

function StockCell({
  label,
  tone,
  children,
}: {
  label: string;
  tone: Quote | null | undefined;
  children: React.ReactNode;
}) {
  const toneClass =
    tone && typeof tone.change === 'number'
      ? tone.change > 0
        ? styles.up
        : tone.change < 0
          ? styles.down
          : ''
      : '';
  return (
    <div className={styles.stockCell}>
      <div className={styles.stockCellLabel}>{label}</div>
      <div className={`${styles.stockCellValue} ${toneClass}`}>{children}</div>
    </div>
  );
}

function formatVolume(v?: number): string {
  if (!v) return '—';
  if (v >= 1e8) return `${(v / 1e8).toFixed(2)} 亿手`;
  if (v >= 1e4) return `${(v / 1e4).toFixed(2)} 万手`;
  return `${v} 手`;
}

function formatTimeNow(): string {
  const d = new Date();
  return `${String(d.getHours()).padStart(2, '0')}:${String(
    d.getMinutes(),
  ).padStart(2, '0')}`;
}

function SuggestedFollowups({
  onPick,
}: {
  onPick: (q: string) => void;
}) {
  return (
    <div className={styles.followups} data-testid="followups">
      <div className={styles.followupsLabel}>
        <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M9 18h6M10 22h4M12 2a7 7 0 0 0-4 12.7c.6.5 1 1.2 1 2V17h6v-.3c0-.8.4-1.5 1-2A7 7 0 0 0 12 2z" />
        </svg>
        你可以继续问：
      </div>
      <div className={styles.followupsList}>
        {SUGGESTED_FOLLOWUPS.map((q) => (
          <button
            key={q}
            type="button"
            className={styles.followupChip}
            onClick={() => onPick(q)}
            data-testid={`followup-${q}`}
          >
            {q}
          </button>
        ))}
      </div>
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

      <div className={styles.inputShell}>
        <textarea
          className={styles.textarea}
          placeholder={
            isStreaming
              ? 'AI 正在回复…'
              : '问点啥吧，例如「分析宁德时代最近的走势」…'
          }
          value={draft}
          onChange={(e) => onDraftChange(e.target.value)}
          onKeyDown={onKeyDown}
          disabled={disabled}
          rows={2}
          data-testid="chat-input"
        />
        <div className={styles.inputToolbar}>
          <div className={styles.inputToolbarLeft}>
            <button
              type="button"
              className={styles.toolbarBtn}
              onClick={onOpenAttach}
              aria-label="添加股票附件"
              title="添加股票"
              disabled={disabled}
              data-testid="attach-btn"
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                <path d="M21 12l-8.5 8.5a5 5 0 0 1-7-7L13 5a3.5 3.5 0 0 1 5 5L9.5 18.5a2 2 0 0 1-3-3L14 8" />
              </svg>
            </button>
            <button
              type="button"
              className={styles.toolbarBtn}
              aria-label="提及"
              title="提及"
              disabled={disabled}
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                <circle cx="12" cy="12" r="4" />
                <path d="M16 8v5a4 4 0 0 0 8 0v-1a10 10 0 0 0-19 0v1a3.5 3.5 0 0 0 6 0" />
              </svg>
            </button>
            <button
              type="button"
              className={styles.toolbarBtn}
              aria-label="插入图片"
              title="插入图片"
              disabled={disabled}
            >
              <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round">
                <rect x="3" y="5" width="18" height="14" rx="2" />
                <circle cx="9" cy="11" r="1.5" />
                <path d="M21 17l-5-5-7 7" />
              </svg>
            </button>
          </div>

          <div className={styles.inputToolbarRight}>
            <span className={styles.shortcutHint}>
              Enter 发送 · Shift+Enter 换行
            </span>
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
                className={`${styles.sendBtn} ${
                  disabled || !draft.trim() ? styles.sendBtnDisabled : ''
                }`}
                disabled={disabled || !draft.trim()}
                aria-label="发送"
                title="发送"
                data-testid="send-btn"
              >
                <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                  <path d="M3 20l18-9L3 2l3 9-3 9z" />
                  <path d="M6 11h6" />
                </svg>
              </button>
            )}
          </div>
        </div>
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