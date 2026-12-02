/**
 * 自定义复盘提示词弹窗交互测试。
 *
 * 覆盖：
 *   1. 打开时读取当前提示词，页头给出「默认模板 / 自定义」状态；
 *   2. 编辑框只有可改那半，红线不回传也不展示；
 *   3. 填入默认模板只改编辑框，不发请求；
 *   4. 保存把草稿写回后端，未改动时按钮不可用；
 *   5. 恢复默认发送 null，并把编辑框换回默认模板；
 *   6. 超出字符上限时禁止保存并给出计数。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import RecapPromptDialog from '../components/home/RecapPromptDialog';
import { recapApi } from '../api/recap';
import type { RecapPromptDto } from '../api/recap';

const DEFAULT_TEXT = '你是一位有 15 年 A 股经验的市场分析师。';
const LOCKED_TEXT = '## 硬性约束（不可协商，与上文冲突时以本节为准）';

function dto(overrides: Partial<RecapPromptDto> = {}): RecapPromptDto {
  return {
    prompt: DEFAULT_TEXT,
    default_prompt: DEFAULT_TEXT,
    locked_prompt: LOCKED_TEXT,
    is_custom: false,
    max_chars: 32_000,
    ...overrides,
  };
}

vi.mock('../api/recap', () => ({
  recapApi: {
    getPrompt: vi.fn(),
    savePrompt: vi.fn(),
  },
}));

function makeWrapper() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>{children}</QueryClientProvider>
  );
}

/** 打开弹窗并等首次读取把编辑框填好 —— 之后的断言都在同一帧上成立。 */
async function open(data: RecapPromptDto) {
  vi.mocked(recapApi.getPrompt).mockResolvedValue(data);
  const onClose = vi.fn();
  const utils = render(<RecapPromptDialog onClose={onClose} />, {
    wrapper: makeWrapper(),
  });
  const editor = screen.getByLabelText('复盘提示词');
  await waitFor(() => expect(editor).toHaveValue(data.prompt));
  return { ...utils, editor, onClose };
}

beforeEach(() => {
  vi.mocked(recapApi.getPrompt).mockReset();
  vi.mocked(recapApi.savePrompt).mockReset();
});

describe('RecapPromptDialog', () => {
  it('读取当前提示词，页头标出「默认模板」', async () => {
    const { editor } = await open(dto());

    expect((editor as HTMLTextAreaElement).value).not.toContain('硬性约束');
    expect(screen.getByTestId('prompt-mode-tag').textContent).toBe('默认模板');
    // 红线只在后端拼接，界面上没有那一块。
    expect(screen.queryByText(/以下内容每次追加在最后/)).toBeNull();
  });

  it('自定义状态显示在页头，恢复默认按钮才可用', async () => {
    vi.mocked(recapApi.savePrompt).mockResolvedValue(dto());
    const { editor } = await open(
      dto({ prompt: '只写三句话。', is_custom: true }),
    );
    expect(screen.getByTestId('prompt-mode-tag').textContent).toBe('自定义');

    fireEvent.click(screen.getByRole('button', { name: '恢复默认' }));
    await waitFor(() => expect(recapApi.savePrompt).toHaveBeenCalledWith(null));
    await waitFor(() => expect(editor).toHaveValue(DEFAULT_TEXT));
  });

  it('默认模板状态下不能恢复默认，填入默认模板也不发请求', async () => {
    const { editor } = await open(
      dto({ prompt: '自定义内容', default_prompt: DEFAULT_TEXT }),
    );
    expect(
      (screen.getByRole('button', { name: '恢复默认' }) as HTMLButtonElement)
        .disabled,
    ).toBe(true);

    fireEvent.click(screen.getByRole('button', { name: '填入默认模板' }));
    expect(editor).toHaveValue(DEFAULT_TEXT);
    expect(recapApi.savePrompt).not.toHaveBeenCalled();
  });

  it('改动后才允许保存，保存写入草稿', async () => {
    vi.mocked(recapApi.savePrompt).mockResolvedValue(
      dto({ prompt: '重点讲板块轮动。', is_custom: true }),
    );
    const { editor } = await open(dto({ prompt: '旧内容', is_custom: true }));

    const save = screen.getByRole('button', { name: '保存' });
    expect((save as HTMLButtonElement).disabled).toBe(true);

    fireEvent.change(editor, { target: { value: '重点讲板块轮动。' } });
    expect((save as HTMLButtonElement).disabled).toBe(false);

    fireEvent.click(save);
    await waitFor(() =>
      expect(recapApi.savePrompt).toHaveBeenCalledWith('重点讲板块轮动。'),
    );
    await waitFor(() => expect(screen.getByTestId('prompt-notice')).toBeTruthy());
  });

  it('草稿等于默认模板时按恢复默认保存', async () => {
    vi.mocked(recapApi.savePrompt).mockResolvedValue(dto());
    const { editor } = await open(
      dto({ prompt: '旧的自定义内容', is_custom: true }),
    );

    fireEvent.click(screen.getByRole('button', { name: '填入默认模板' }));
    expect(editor).toHaveValue(DEFAULT_TEXT);

    fireEvent.click(screen.getByRole('button', { name: '保存' }));
    await waitFor(() => expect(recapApi.savePrompt).toHaveBeenCalledWith(null));
  });

  it('超出字符上限时禁止保存并计数', async () => {
    await open(dto({ prompt: '短', default_prompt: '短', max_chars: 10 }));

    const editor = screen.getByLabelText('复盘提示词');
    fireEvent.change(editor, { target: { value: '一二三四五六七八九十百' } });

    expect(screen.getByTestId('prompt-error').textContent).toContain(
      '超出上限 1 字符',
    );
    expect(screen.getByText('11 / 10 字符')).toBeTruthy();
    expect(
      (screen.getByRole('button', { name: '保存' }) as HTMLButtonElement).disabled,
    ).toBe(true);
  });

  it('迟到的读取不会覆盖用户正在输入的内容', async () => {
    let resolveFirst: (v: RecapPromptDto) => void = () => {};
    vi.mocked(recapApi.getPrompt).mockImplementation(
      () => new Promise((r) => (resolveFirst = r)),
    );

    render(<RecapPromptDialog onClose={vi.fn()} />, { wrapper: makeWrapper() });
    const editor = screen.getByLabelText('复盘提示词');
    fireEvent.change(editor, { target: { value: '我正在写' } });

    resolveFirst(dto({ prompt: '服务端旧值' }));
    await waitFor(() => expect(screen.getByTestId('prompt-mode-tag')));
    expect(editor).toHaveValue('我正在写');
  });

  it('点遮罩关闭', async () => {
    const { container, onClose } = await open(dto());

    fireEvent.click(container.firstElementChild as Element);
    expect(onClose).toHaveBeenCalled();
  });
});
