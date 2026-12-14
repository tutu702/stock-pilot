/**
 * The strategy results table (参考图里的排法).
 *
 * ★ The columns are the reference's: 标的 / 策略 / 权重 / 现价 / 涨跌幅 /
 *   成交额 / 量比 / <因子列> / 连板 / 信号.
 * ★ The factor columns are the strategy's **own scoring factors** -- the
 *   values the backend scored with, so the table and the order agree.
 */

import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';

import type { StrategyRow } from '../api/strategies';
import StrategyResultsTable from '../components/strategy/StrategyResultsTable';

const ROW: StrategyRow = {
  code: '600001',
  name: '测试一号',
  price: 30,
  change_pct: 3.2,
  amount: 1e8,
  turnover_pct: 2.1,
  market_cap: 3e9,
  score: 88.5,
  reasons: [],
  factors: { rsi14: 72.13, momentum60: 12.5 },
  vol_ratio: 2.83,
  limit_ups: 3,
  signals: ['ma_breakout'],
};

function renderTable(
  rows: StrategyRow[],
  extra: Partial<React.ComponentProps<typeof StrategyResultsTable>> = {},
) {
  return render(
    <StrategyResultsTable rows={rows} strategyName="布林带突破" {...extra} />,
  );
}

describe('选股结果表', () => {
  it('lays the columns out like the reference', () => {
    renderTable([ROW]);
    const table = screen.getByTestId('strategy-results-table');
    const headers = Array.from(table.querySelectorAll('thead th')).map(
      (th) => th.textContent,
    );
    expect(headers).toEqual([
      '标的',
      '策略',
      '权重',
      '现价',
      '涨跌幅',
      '成交额',
      '量比',
      'RSI14',
      'MOMENTUM60',
      '连板',
      '信号',
    ]);
  });

  it('shows the strategy as a tag and the weight as the score', () => {
    renderTable([ROW]);
    const row = screen.getByTestId('strategy-row-600001');
    expect(row).toHaveTextContent('布林带突破');
    expect(row).toHaveTextContent('88.5');
    expect(row).toHaveTextContent('2.83');
    expect(row).toHaveTextContent('72.13');
  });

  it('lists every strategy that matched in the merged view', () => {
    renderTable([ROW], { sources: { '600001': ['布林带突破', '突破科技'] } });
    const row = screen.getByTestId('strategy-row-600001');
    expect(row).toHaveTextContent('布林带突破');
    expect(row).toHaveTextContent('突破科技');
  });

  it('shows the entry signals that fired', () => {
    renderTable([ROW]);
    expect(screen.getByTestId('strategy-row-600001')).toHaveTextContent('ma_breakout');
  });

  it('renders a missing value as a dash, never as a zero', () => {
    renderTable([
      {
        ...ROW,
        factors: { rsi14: null },
        vol_ratio: null,
        limit_ups: null,
        signals: [],
      },
    ]);
    const row = screen.getByTestId('strategy-row-600001');
    const cells = Array.from(row.querySelectorAll('td')).map((td) => td.textContent);
    // 量比 / RSI14 / 连板 三格算不出来 => 「—」，**不写 0**。
    expect(cells[6]).toBe('—'); // 量比
    expect(cells[7]).toBe('—'); // RSI14
    expect(cells[8]).toBe('—'); // 连板
  });
});
