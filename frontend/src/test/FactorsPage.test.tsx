/**
 * Factors page — the three tabs and the inspection flow (plan §11.1).
 *
 * Covers:
 *   1. The catalog renders and the three tabs switch.
 *   2. The library groups the factors and filters by keyword.
 *   3. The editor compiles the formula and shows the structured error.
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

import { factorsApi } from '../api/factors';
import FactorsPage from '../pages/Factors';

vi.mock('../api/factors', async () => {
  const actual =
    await vi.importActual<typeof import('../api/factors')>('../api/factors');
  return {
    ...actual,
    factorsApi: {
      list: vi.fn(),
      validate: vi.fn(),
      create: vi.fn(),
      update: vi.fn(),
      setStatus: vi.fn(),
      archive: vi.fn(),
      unarchive: vi.fn(),
      remove: vi.fn(),
      trial: vi.fn(),
      report: vi.fn(),
      batchReport: vi.fn(),
      task: vi.fn(),
      reports: vi.fn(),
    },
  };
});

const CATALOG = {
  factors: [
    {
      id: 'rsi14',
      label: 'RSI(14)',
      group: 'oscillator',
      group_label: '超买超卖',
      kind: 'virtual',
      version: 1,
      direction: 'low',
      unit: 'ratio',
      warmup_bars: 14,
      pit: 'none',
      status: 'active',
      source: 'builtin',
      formula: { kind: 'builtin', key: 'rsi', params: { period: 14 } },
      dependencies: ['close'],
      asset_types: ['stock'],
      archived: false,
    },
    {
      id: 'uf_my_factor',
      label: '我的因子',
      group: 'custom',
      group_label: '自定义',
      kind: 'custom',
      version: 1,
      direction: 'unknown',
      unit: 'none',
      warmup_bars: 20,
      pit: 'none',
      status: 'draft',
      source: 'custom',
      formula: { kind: 'polars', text: 'rolling_mean(close, 20)' },
      dependencies: ['close'],
      asset_types: ['stock'],
      archived: false,
    },
  ],
  groups: [
    { key: 'oscillator', label: '超买超卖', count: 1 },
    { key: 'custom', label: '自定义', count: 1 },
  ],
  revision: 7,
};

function makeWrapper() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>
      <MemoryRouter>{children}</MemoryRouter>
    </QueryClientProvider>
  );
}

beforeEach(() => {
  vi.mocked(factorsApi.list).mockResolvedValue(CATALOG as never);
  vi.mocked(factorsApi.validate).mockResolvedValue({
    ok: true,
    deps: ['close'],
    warmup_bars: 20,
    errors: [],
  });
  vi.mocked(factorsApi.batchReport).mockResolvedValue({
    task_id: 'task-1',
    status: 'queued',
  });
  vi.mocked(factorsApi.task).mockResolvedValue({
    task_id: 'task-1',
    status: 'success',
    progress: 100,
  } as never);
});

afterEach(() => {
  vi.clearAllMocks();
});

describe('Factors page', () => {
  it('renders the catalog and switches between the three tabs', async () => {
    render(<FactorsPage />, { wrapper: makeWrapper() });

    await waitFor(() => {
      expect(screen.getByTestId('factor-revision')).toHaveTextContent('7');
    });

    // The discovery tab is the landing one.
    expect(screen.getByTestId('factor-discovery')).toBeInTheDocument();

    fireEvent.click(screen.getByTestId('factor-tab-library'));
    await waitFor(() => {
      expect(screen.getByTestId('factor-library')).toBeInTheDocument();
    });

    fireEvent.click(screen.getByTestId('factor-tab-editor'));
    await waitFor(() => {
      expect(screen.getByTestId('factor-editor')).toBeInTheDocument();
    });
  });

  it('groups the factors and filters them by keyword', async () => {
    render(<FactorsPage />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByTestId('factor-tab-library'));

    await waitFor(() => {
      expect(screen.getByTestId('factor-row-rsi14')).toBeInTheDocument();
    });
    expect(screen.getByTestId('factor-row-uf_my_factor')).toBeInTheDocument();

    fireEvent.change(screen.getByLabelText('搜索因子'), {
      target: { value: 'rsi' },
    });
    await waitFor(() => {
      expect(
        screen.queryByTestId('factor-row-uf_my_factor'),
      ).not.toBeInTheDocument();
    });
    expect(screen.getByTestId('factor-row-rsi14')).toBeInTheDocument();
  });

  it('shows the structured compile error of an invalid formula', async () => {
    vi.mocked(factorsApi.validate).mockResolvedValue({
      ok: false,
      deps: [],
      warmup_bars: 0,
      errors: [
        {
          code: 'E002',
          message: '未知的函数: no_such_fn',
          position: 0,
          len: 10,
        },
      ],
    });

    render(<FactorsPage />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByTestId('factor-tab-editor'));

    const textarea = await screen.findByTestId('factor-formula');
    fireEvent.change(textarea, { target: { value: 'no_such_fn(close)' } });

    await waitFor(() => {
      expect(screen.getByTestId('formula-errors')).toBeInTheDocument();
    });
    expect(screen.getByText('E002')).toBeInTheDocument();
    expect(screen.getByText('未知的函数: no_such_fn')).toBeInTheDocument();
  });

  /**
   * ★ 右栏的空态（参考图）：没有结论时给一条**能点的路**——
   *   「立即筛「快捷体检」」= 每个分组取 1 个代表因子（最多 7 个）开跑。
   */
  it('offers a quick screening from the empty state', async () => {
    render(<FactorsPage />, { wrapper: makeWrapper() });

    const empty = await screen.findByTestId('factor-empty');
    expect(empty).toHaveTextContent('三步找到有效因子');
    // 参考图：实心主色圆里是一只 SVG 放大镜（不是 emoji）。
    const icon = screen.getByTestId('factor-empty-icon');
    expect(icon.querySelector('svg')).not.toBeNull();
    expect(icon.textContent).toBe('');
    // 说明文案说选「筛选」、点左侧因子行 —— 与页面真实操作对得上。
    expect(empty).toHaveTextContent('左侧选因子（或用预设）');
    expect(empty).toHaveTextContent('点左侧因子行看单因子详情');
    // 目录先到（否则「每组一个」没有组可取）。
    await screen.findByTestId('factor-pick-rsi14');

    fireEvent.click(screen.getByTestId('factor-quick-screen'));
    await waitFor(() => {
      expect(factorsApi.batchReport).toHaveBeenCalled();
    });
    // 每个分组一个代表因子（目录里两个分组 ⇒ 两个因子）。
    const body = vi.mocked(factorsApi.batchReport).mock.calls[0][0];
    expect(body.factor_ids).toEqual(['rsi14', 'uf_my_factor']);
  });

  /**
   * ★ 左栏的选择器：分组 chip + 搜索 + 勾选；主按钮上写着**勾了几个**。
   */
  it('picks the factors in the left panel and shows the count', async () => {
    render(<FactorsPage />, { wrapper: makeWrapper() });

    await screen.findByTestId('factor-pick-rsi14');
    expect(screen.getByTestId('factor-picker-count')).toHaveTextContent('0/2');

    fireEvent.click(screen.getByTestId('factor-pick-rsi14'));
    await waitFor(() => {
      expect(screen.getByTestId('factor-picker-count')).toHaveTextContent('1/2');
    });
    expect(screen.getByTestId('factor-batch-report')).toHaveTextContent('1');

    fireEvent.click(screen.getByTestId('factor-batch-report'));
    await waitFor(() => {
      expect(factorsApi.batchReport).toHaveBeenCalled();
    });
    expect(vi.mocked(factorsApi.batchReport).mock.calls[0][0].factor_ids).toEqual([
      'rsi14',
    ]);

    // 搜索框能收窄清单。
    fireEvent.change(screen.getByTestId('factor-picker-search'), {
      target: { value: '我的' },
    });
    await waitFor(() => {
      expect(screen.queryByTestId('factor-pick-rsi14')).toBeNull();
    });
    expect(screen.getByTestId('factor-pick-uf_my_factor')).toBeInTheDocument();
  });
});
