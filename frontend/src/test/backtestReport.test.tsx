/**
 * The report view's four tabs (方案 §11.3 的「回测结果」行).
 *
 * Covers:
 *   1. The four tabs render and switch.
 *   2. 「成交明细」是**全量分页**（不止 50 笔）。
 *   3. 「分标的」显示 Rust 侧算好的分标的汇总。
 *   4. 「因子归因」显示盈利单 / 亏损单的入场日因子均值对比。
 *   5. 指标卡带蒙卡回撤 p50 / p95。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { beforeAll, describe, expect, it, vi } from 'vitest';

import { backtestApi } from '../api/backtest';
import BacktestPage from '../pages/Backtest';

vi.mock('../api/backtest', async () => {
  const actual =
    await vi.importActual<typeof import('../api/backtest')>('../api/backtest');
  return {
    ...actual,
    backtestApi: {
      strategies: vi.fn().mockResolvedValue({ items: [] }),
      create: vi.fn(),
      status: vi.fn(),
      report: vi.fn(),
      list: vi.fn(),
      remove: vi.fn(),
    },
  };
});

const TASK = {
  id: 'task-1',
  status: 'success' as const,
  kind: 'backtest' as const,
  progress: 100,
  created_at: '2024-01-02T03:04:05Z',
  strategy_id: null,
  params: {},
  start_date: '2024-01-01',
  end_date: '2024-01-30',
  lock_hash: 'abc123',
};

/** 120 trades — more than one page of 50. */
const TRADES = Array.from({ length: 120 }, (_, i) => ({
  ts: '2024-01-10',
  code: '600000',
  side: (i % 2 === 0 ? 'buy' : 'sell') as 'buy' | 'sell',
  price: '10.0000',
  qty: 100,
  pnl: i % 2 === 0 ? '0.0000' : '200.0000',
  commission: '0.5000',
}));

const REPORT = {
  metrics: {
    total_return: '0.1234',
    annualized: '0.0812',
    max_drawdown: '-0.0987',
    sharpe: '1.2300',
    win_rate: '0.5000',
    trade_count: 60,
    avg_holding_days: 5.2,
    benchmark_total_return: '0.0456',
    alpha: '0.0778',
    mc_dd_p50: '0.0432',
    mc_dd_p95: '0.0911',
  },
  equity_curve: [
    { ts: '2024-01-02', equity: '100000.0000', benchmark: '0.0000' },
    { ts: '2024-01-03', equity: '101000.0000', benchmark: '0.0000' },
  ],
  holdings_summary: {
    by_industry: { 未知: '1.0000' },
    by_holding_days: { '1-5': 3 },
    by_symbol: [
      {
        code: '600000',
        trades: 3,
        wins: 2,
        win_rate: 0.6667,
        pnl: 1200.5,
        avg_holding_days: 4.5,
      },
    ],
  },
  trades: TRADES,
  heatmap: { '2024': { '1': '0.0123' } },
  attribution: {
    factors: [
      {
        factor: 'rsi14',
        win_mean: '28.5000',
        loss_mean: '41.2000',
        delta: '-12.7000',
        samples: 4,
      },
    ],
    wins: 2,
    losses: 1,
    skipped: ['unmapped_entries:1 笔买入找不到对应的入场信号日'],
  },
};

beforeAll(() => {
  // ★ jsdom 没有 ResizeObserver —— 资金曲线的尺寸 hook 需要一个。
  //   这里补一个**空实现**：测试不量尺寸，只要不炸。
  (globalThis as unknown as { ResizeObserver: unknown }).ResizeObserver = class {
    observe() {
      /* no-op */
    }
    unobserve() {
      /* no-op */
    }
    disconnect() {
      /* no-op */
    }
  };
});

function renderPage() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter>
        <BacktestPage />
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

async function openReport() {
  const api = backtestApi as unknown as {
    list: ReturnType<typeof vi.fn>;
    status: ReturnType<typeof vi.fn>;
  };
  api.list.mockResolvedValue({ items: [TASK], page: 1, page_size: 10, total: 1 });
  api.status.mockResolvedValue({ task: TASK, report: REPORT });
  renderPage();
  // Open the finished run from the history list.
  fireEvent.click(await screen.findByText('2024-01-02 03:04:05'));
  await screen.findByTestId('report-tabs');
}

describe('the backtest report tabs', () => {
  it('renders the four tabs of the plan', async () => {
    await openReport();
    expect(screen.getByTestId('report-tab-equity')).toBeTruthy();
    expect(screen.getByTestId('report-tab-trades')).toBeTruthy();
    expect(screen.getByTestId('report-tab-symbols')).toBeTruthy();
    expect(screen.getByTestId('report-tab-attribution')).toBeTruthy();
  });

  it('shows the Monte-Carlo drawdown cards', async () => {
    await openReport();
    const overview = screen.getByTestId('metrics-overview');
    expect(overview.textContent).toContain('蒙卡回撤 p50');
    expect(overview.textContent).toContain('蒙卡回撤 p95');
    // The p50 is a fraction → the card renders it as a percentage.
    expect(overview.textContent).toContain('4.32%');
  });

  it('paginates the trades instead of truncating them', async () => {
    await openReport();
    fireEvent.click(screen.getByTestId('report-tab-trades'));
    const pager = await screen.findByTestId('trades-page');
    expect(pager.textContent).toContain('第 1 / 3 页');
    // The first page holds 50 rows — the rest is on the pager.
    expect(screen.getByTestId('trades-table').querySelectorAll('tbody tr').length).toBe(50);
    fireEvent.click(screen.getByTestId('trades-next'));
    await waitFor(() => {
      expect(screen.getByTestId('trades-page').textContent).toContain('第 2 / 3 页');
    });
  });

  it('shows the per-instrument breakdown', async () => {
    await openReport();
    fireEvent.click(screen.getByTestId('report-tab-symbols'));
    const panel = await screen.findByTestId('symbols-panel');
    expect(panel.textContent).toContain('600000');
    expect(panel.textContent).toContain('66.7%');
    expect(panel.textContent).toContain('1200.50');
  });

  it('shows the factor attribution and what it could not attribute', async () => {
    await openReport();
    fireEvent.click(screen.getByTestId('report-tab-attribution'));
    const panel = await screen.findByTestId('attribution-panel');
    expect(panel.textContent).toContain('rsi14');
    expect(panel.textContent).toContain('28.5000');
    expect(panel.textContent).toContain('41.2000');
    expect(panel.textContent).toContain('-12.7000');
    expect(panel.textContent).toContain('unmapped_entries');
  });
});

/**
 * 回测配置表单 —— **校验的权威只有一处**（`validateBacktest`）。
 *
 * ★ 浏览器那套原生约束会在 `step` 网格不吻合时**静默拦住提交**：
 *   佣金默认 0.00025 落在 `step="0.0001"` 的网格**中间** ⇒ 浏览器弹
 *   「请输入有效值。两个最接近的有效值分别为0.0002和0.0003」，
 *   **表单根本提交不了**（应用层的校验压根没机会跑）。
 */
describe('回测配置表单', () => {
  it('does not let the browser validation block the submit', () => {
    renderPage();
    const form = screen.getByTestId('backtest-config');
    expect(form.hasAttribute('novalidate')).toBe(true);
  });
});
