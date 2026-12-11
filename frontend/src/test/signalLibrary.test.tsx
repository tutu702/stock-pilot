/**
 * The signal library dialog (方案 §7.1 / §10.3).
 *
 * Covers:
 *   1. The library lists the builtin signals and the user's own.
 *   2. The field chips append to the expression —— the dialog never
 *      rewrites what the user typed.
 *   3. The compile errors carry a **position** (the expression kernel's
 *      own codes).
 *   4. Saving sends the declared body and refreshes the list.
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { SignalOptions, signalApi } from '../api/signals';
import SignalLibraryDialog from '../components/strategy/SignalLibraryDialog';

vi.mock('../api/signals', async () => {
  const actual =
    await vi.importActual<typeof import('../api/signals')>('../api/signals');
  return {
    ...actual,
    signalApi: {
      list: vi.fn(),
      options: vi.fn(),
      validate: vi.fn(),
      create: vi.fn(),
      update: vi.fn(),
      remove: vi.fn(),
      archive: vi.fn(),
      unarchive: vi.fn(),
    },
  };
});

const OPTIONS: SignalOptions = {
  fields: [
    { id: 'close', label: '收盘价', group: 'price', derived: false },
    { id: 'ma20', label: '20 日均线', group: 'trend', derived: true },
  ],
  groups: [
    { key: 'price', label: '行情', count: 1 },
    { key: 'trend', label: '趋势', count: 1 },
  ],
  operators: [{ symbol: '>', label: '大于' }],
  functions: [{ name: 'rolling_mean', label: 'N 日均值' }],
  kinds: [
    { value: 'entry', label: '入场' },
    { value: 'exit', label: '出场' },
    { value: 'both', label: '入场与出场' },
  ],
};

function renderDialog(onInsert?: (id: string) => void) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <SignalLibraryDialog onClose={() => {}} onInsert={onInsert} />
    </QueryClientProvider>,
  );
}

describe('the signal library', () => {
  it('lists the builtin signals and the user own', async () => {
    vi.mocked(signalApi.list).mockResolvedValue({
      signals: [
        {
          id: 'ma_breakout',
          name: '站上 20 日均线',
          kind: 'entry',
          enabled: true,
          expression: 'close > ma20',
          source: 'builtin',
          archived: false,
        },
        {
          id: 'mine',
          name: '自建信号',
          kind: 'both',
          enabled: true,
          expression: 'rsi14 < 30',
          source: 'custom',
          archived: false,
        },
      ],
    });
    vi.mocked(signalApi.options).mockResolvedValue(OPTIONS);

    renderDialog();

    await waitFor(() => {
      expect(screen.getByText('站上 20 日均线')).toBeTruthy();
    });
    expect(screen.getByText('自建信号')).toBeTruthy();
    // 内置信号不可编辑 —— 它是仓库里的文件。只有「我的信号」那一行
    // 有删除按钮。
    expect(screen.getAllByText('删除')).toHaveLength(1);
    expect(screen.getAllByText('编辑')).toHaveLength(1);
  });

  it('appends the field chip to the expression', async () => {
    vi.mocked(signalApi.list).mockResolvedValue({ signals: [] });
    vi.mocked(signalApi.options).mockResolvedValue(OPTIONS);

    renderDialog();

    await waitFor(() => {
      expect(screen.getByText('close')).toBeTruthy();
    });
    const expression = screen.getByTestId('signal-expression') as HTMLTextAreaElement;
    fireEvent.change(expression, { target: { value: 'close' } });
    fireEvent.click(screen.getByText('ma20'));
    expect((screen.getByTestId('signal-expression') as HTMLTextAreaElement).value).toBe(
      'close ma20',
    );
  });

  it('shows the compile errors with their position', async () => {
    vi.mocked(signalApi.list).mockResolvedValue({ signals: [] });
    vi.mocked(signalApi.options).mockResolvedValue(OPTIONS);
    vi.mocked(signalApi.validate).mockResolvedValue({
      ok: false,
      errors: [
        { code: 'E001', message: '未知的列或标识符', position: 3, len: 5 },
      ],
    });

    renderDialog();

    await waitFor(() => {
      expect(screen.getByTestId('signal-expression')).toBeTruthy();
    });
    fireEvent.click(screen.getByText('校验表达式'));
    await waitFor(() => {
      expect(signalApi.validate).toHaveBeenCalled();
    });
    await waitFor(() => {
      expect(screen.getByTestId('signal-errors').textContent).toContain('E001');
    });
    expect(screen.getByTestId('signal-errors').textContent).toContain('位置 3');
  });

  it('sends the declared body when saving', async () => {
    vi.mocked(signalApi.list).mockResolvedValue({ signals: [] });
    vi.mocked(signalApi.options).mockResolvedValue(OPTIONS);
    vi.mocked(signalApi.create).mockResolvedValue({
      signal: {
        id: 'mine',
        name: '我的信号',
        kind: 'both',
        enabled: true,
        expression: 'close > ma20',
        source: 'custom',
        archived: false,
      },
    });

    renderDialog();

    await waitFor(() => {
      expect(screen.getByTestId('signal-id')).toBeTruthy();
    });
    fireEvent.change(screen.getByTestId('signal-id'), { target: { value: 'mine' } });
    fireEvent.change(screen.getByTestId('signal-name'), { target: { value: '我的信号' } });
    fireEvent.change(screen.getByTestId('signal-expression'), {
      target: { value: 'close > ma20' },
    });
    fireEvent.click(screen.getByTestId('signal-save'));

    await waitFor(() => {
      expect(signalApi.create).toHaveBeenCalled();
    });
    expect(vi.mocked(signalApi.create).mock.calls[0][0]).toMatchObject({
      id: 'mine',
      name: '我的信号',
      expression: 'close > ma20',
    });
  });
});
