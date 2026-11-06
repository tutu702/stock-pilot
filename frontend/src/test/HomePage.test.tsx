/**
 * Home (AI 对话) 组件集成测试。
 *
 * 回归覆盖两个真实缺陷：
 *   1. 消息接口返回 `{ items }`，页面却按 `{ messages }` 读取 —— 服务端
 *      消息永远不渲染，用户的提问与 AI 的回复都看不到。
 *   2. 流式气泡只在 `connecting` / `streaming` 期间挂载，流一结束就
 *      卸载 —— 回复"收到一半就消失"。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import { conversationApi, Conversation, Message } from '../api/conversations';
import HomePage from '../pages/Home';

const { streamState, startMock } = vi.hoisted(() => ({
  streamState: {
    status: 'idle' as string,
    assistantMessageId: null as string | null,
    content: '',
    totalTokens: 0,
    errorCode: undefined as string | undefined,
    errorMessage: undefined as string | undefined,
    attempts: 0,
  },
  startMock: vi.fn(),
}));

vi.mock('../api/conversations', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../api/conversations')>();
  return {
    ...actual,
    conversationApi: {
      list: vi.fn(),
      messages: vi.fn(),
      create: vi.fn(),
      patch: vi.fn(),
      remove: vi.fn(),
      stop: vi.fn(),
    },
  };
});

vi.mock('../hooks/useAIStream', () => ({
  useAIStream: () => ({
    state: streamState,
    isStreaming:
      streamState.status === 'connecting' || streamState.status === 'streaming',
    start: startMock,
    stop: vi.fn(),
    reset: vi.fn(),
  }),
}));

const CONVERSATION: Conversation = {
  id: 'c1',
  title: '新会话',
  scene: 'market',
  stock_context: [],
  starred: false,
  created_at: '2026-11-01T00:00:00Z',
  updated_at: '2026-11-01T00:00:00Z',
};

/** A message row as the backend returns it (newest first). */
function msg(id: string, role: 'user' | 'assistant', content: string): Message {
  return {
    id,
    role,
    content,
    status: 'done',
    created_at: '2026-11-01T00:00:00Z',
  };
}

function makeWrapper() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={['/']}>{children}</MemoryRouter>
    </QueryClientProvider>
  );
}

/** Render the page and open the first conversation in the drawer. */
async function renderAndOpen() {
  render(<HomePage />, { wrapper: makeWrapper() });
  const session = await screen.findByTestId('session-c1');
  fireEvent.click(session);
  await screen.findByTestId('message-stream');
}

beforeEach(() => {
  streamState.status = 'idle';
  streamState.assistantMessageId = null;
  streamState.content = '';
  streamState.totalTokens = 0;
  streamState.errorCode = undefined;
  streamState.errorMessage = undefined;
  startMock.mockReset();
  vi.mocked(conversationApi.list).mockResolvedValue({ items: [CONVERSATION] });
  vi.mocked(conversationApi.messages).mockResolvedValue({ items: [] });
});

afterEach(() => {
  vi.clearAllMocks();
  localStorage.clear();
});

describe('HomePage transcript', () => {
  it('renders the messages the endpoint returns, oldest first', async () => {
    vi.mocked(conversationApi.messages).mockResolvedValue({
      // The backend pages backwards and hands the rows newest-first.
      items: [
        msg('m2', 'assistant', '这是 AI 的回复'),
        msg('m1', 'user', '这是我的提问'),
      ],
    });

    await renderAndOpen();

    await waitFor(() => {
      expect(screen.getByText('这是我的提问')).toBeInTheDocument();
    });
    expect(screen.getByText('这是 AI 的回复')).toBeInTheDocument();

    // Reading order: the question comes before the reply.
    const bubbles = screen.getAllByTestId(/message-(user|assistant)/);
    expect(bubbles[0]).toHaveTextContent('这是我的提问');
    expect(bubbles[1]).toHaveTextContent('这是 AI 的回复');
  });

  it('shows the sent prompt immediately, before the transcript catches up', async () => {
    await renderAndOpen();

    fireEvent.change(screen.getByTestId('chat-input'), {
      target: { value: '蓝思科技怎么样' },
    });
    fireEvent.click(screen.getByTestId('send-btn'));

    await waitFor(() => {
      expect(screen.getByText('蓝思科技怎么样')).toBeInTheDocument();
    });
    expect(startMock).toHaveBeenCalled();
  });

  it('keeps the reply on screen after the stream ends', async () => {
    // The stream is over, but the transcript has not been refetched yet.
    streamState.status = 'done';
    streamState.content = '这是流式收到的回复';
    streamState.assistantMessageId = 'a1';
    vi.mocked(conversationApi.messages).mockResolvedValue({ items: [] });

    await renderAndOpen();

    await waitFor(() => {
      expect(screen.getByText('这是流式收到的回复')).toBeInTheDocument();
    });
    expect(screen.getByTestId('message-assistant')).toBeInTheDocument();
  });

  it('drops the streamed copy once the backend returned its own', async () => {
    streamState.status = 'done';
    streamState.content = '这是流式收到的回复';
    streamState.assistantMessageId = 'a1';
    vi.mocked(conversationApi.messages).mockResolvedValue({
      items: [msg('a1', 'assistant', '这是流式收到的回复')],
    });

    await renderAndOpen();

    await waitFor(() => {
      expect(screen.getByText('这是流式收到的回复')).toBeInTheDocument();
    });
    // Exactly one assistant bubble — the persisted one, not a duplicate.
    expect(screen.getAllByTestId('message-assistant')).toHaveLength(1);
  });
});
