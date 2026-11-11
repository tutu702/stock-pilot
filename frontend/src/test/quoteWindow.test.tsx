import { describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/react';

import DateRangePicker from '../components/stock/DateRangePicker';
import IntradayChart, { slotOf } from '../components/stock/IntradayChart';
import type { IntradayPoint } from '../api/stocks';

function point(ts: string, price: number, avg: number, volume = 100): IntradayPoint {
  return { ts, price, volume, avg_price: avg };
}

describe('slotOf', () => {
  it('maps the morning session onto the first half of the day', () => {
    expect(slotOf('2026-11-06T09:31:00+08:00')).toBe(1);
    expect(slotOf('2026-11-06T10:30:00+08:00')).toBe(60);
    expect(slotOf('2026-11-06T11:30:00+08:00')).toBe(120);
  });

  it('maps the afternoon session onto the second half', () => {
    expect(slotOf('2026-11-06T13:00:00+08:00')).toBe(120);
    expect(slotOf('2026-11-06T14:00:00+08:00')).toBe(180);
    expect(slotOf('2026-11-06T15:00:00+08:00')).toBe(240);
  });
});

describe('IntradayChart', () => {
  const points = [
    point('2026-11-06T09:31:00+08:00', 38.4, 38.2),
    point('2026-11-06T10:00:00+08:00', 38.9, 38.5),
    point('2026-11-06T14:00:00+08:00', 38.2, 38.4),
    point('2026-11-06T15:00:00+08:00', 38.59, 38.55),
  ];

  it('shows the last price, the change and the average price', () => {
    render(<IntradayChart points={points} prevClose={41.03} />);
    expect(screen.getByText('38.59')).toBeTruthy();
    expect(screen.getByText('-5.95%')).toBeTruthy();
    expect(screen.getByText('均价 38.55')).toBeTruthy();
  });

  it('falls back to the first price without a previous close', () => {
    render(<IntradayChart points={points} />);
    expect(screen.getByText('38.59')).toBeTruthy();
  });

  it('renders a placeholder without data', () => {
    render(<IntradayChart points={[]} />);
    expect(screen.getByText('暂无分时数据')).toBeTruthy();
  });
});

describe('DateRangePicker', () => {
  it('reports the picked range', () => {
    const onChange = vi.fn();
    render(<DateRangePicker value={{ from: '2026-05-09', to: '' }} onChange={onChange} />);

    fireEvent.change(screen.getByTestId('date-from'), { target: { value: '2026-01-01' } });
    expect(onChange).toHaveBeenCalledWith({ from: '2026-01-01', to: '' });
  });

  it('clears the range on 全部', () => {
    const onChange = vi.fn();
    render(<DateRangePicker value={{ from: '2026-05-09', to: '' }} onChange={onChange} />);

    fireEvent.click(screen.getByRole('button', { name: '全部' }));
    expect(onChange).toHaveBeenCalledWith({ from: '', to: '' });
  });

  it('marks the shortcut that matches the current range', () => {
    render(<DateRangePicker value={{ from: '', to: '' }} onChange={vi.fn()} />);
    expect(screen.getByRole('button', { name: '全部' }).getAttribute('aria-pressed')).toBe('true');
    expect(screen.getByRole('button', { name: '近3月' }).getAttribute('aria-pressed')).toBe('false');
  });

  it('shows the trading day count when it is known', () => {
    render(
      <DateRangePicker value={{ from: '', to: '' }} onChange={vi.fn()} tradingDays={123} />,
    );
    expect(screen.getByTestId('range-days').textContent).toContain('123');
  });
});
