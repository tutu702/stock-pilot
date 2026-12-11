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
});
