/**
 * 自定义列面板交互测试。
 *
 * 覆盖：搜索过滤、内置列分组折叠与勾选、已启用列表移除、拖拽排序、扩展列分组。
 */

import { fireEvent, render, screen, within } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { ColumnCustomizer } from '../components/watchlist/ColumnCustomizer';
import { DEFAULT_COLUMN_CONFIG, type ColumnConfig } from '../lib/watchlist-columns';

function renderPanel(
  columns: ColumnConfig[] = DEFAULT_COLUMN_CONFIG,
  onChange = vi.fn(),
) {
  const utils = render(
    <ColumnCustomizer
      open
      columns={columns}
      onClose={vi.fn()}
      onChange={onChange}
    />,
  );
  return { ...utils, onChange };
}

describe('ColumnCustomizer', () => {
  it('renders the enabled columns with a count', () => {
    renderPanel();
    expect(screen.getByText(/已启用 8 列/)).toBeInTheDocument();
    expect(screen.getByTestId('enabled-col-price')).toBeInTheDocument();
    expect(screen.getByTestId('enabled-col-signals')).toBeInTheDocument();
  });

  it('lists the builtin groups', () => {
    renderPanel();
    for (const [id, label] of [
      ['price', '价格'],
      ['watch', '自选'],
      ['trade', '成交'],
      ['tech', '技术指标'],
      ['momentum', '动量'],
      ['limit', '连板'],
      ['signal', '信号'],
    ]) {
      const group = screen.getByTestId(`group-${id}`);
      expect(within(group).getByText(label)).toBeInTheDocument();
    }
  });

  it('shows the visible/total count of a group', () => {
    renderPanel();
    // 价格组：现价 + 涨跌幅 可见，共 4 列
    const priceGroup = screen.getByTestId('group-price');
    expect(within(priceGroup).getByText('2/4')).toBeInTheDocument();
  });

  it('expands a group and toggles a column off', () => {
    const { onChange } = renderPanel();
    fireEvent.click(screen.getByTestId('group-price'));
    fireEvent.click(screen.getByTestId('toggle-price'));
    expect(onChange).toHaveBeenCalled();
    const next = onChange.mock.calls[0][0] as ColumnConfig[];
    expect(next.find((c) => c.id === 'price')?.visible).toBe(false);
  });

  it('filters the builtin columns by the search query', () => {
    renderPanel();
    fireEvent.change(screen.getByLabelText('搜索列名'), {
      target: { value: 'RSI' },
    });
    // RSI14 组仍在
    expect(screen.getByTestId('group-tech')).toBeInTheDocument();
    // 价格组没有匹配项，被过滤掉
    expect(screen.queryByTestId('group-price')).not.toBeInTheDocument();
  });

  it('removes a column from the enabled list', () => {
    const { onChange } = renderPanel();
    fireEvent.click(screen.getByLabelText('移除 现价'));
    const next = onChange.mock.calls[0][0] as ColumnConfig[];
    expect(next.find((c) => c.id === 'price')?.visible).toBe(false);
  });

  it('reorders the enabled columns on drop', () => {
    const { onChange } = renderPanel();
    const source = screen.getByTestId('enabled-col-price');
    const target = screen.getByTestId('enabled-col-pct');

    fireEvent.dragStart(source);
    fireEvent.dragOver(target);
    fireEvent.drop(target);

    const next = onChange.mock.calls[0][0] as ColumnConfig[];
    const visible = next.filter((c) => c.visible).map((c) => c.id);
    expect(visible[0]).toBe('pct');
    expect(visible[1]).toBe('price');
  });

  it('lists the ext column groups', () => {
    renderPanel();
    expect(screen.getByTestId('ext-group-concept')).toBeInTheDocument();
    expect(screen.getByTestId('ext-group-industry')).toBeInTheDocument();
  });

  it('enables an ext column when its checkbox is ticked', () => {
    const { onChange } = renderPanel();
    fireEvent.click(screen.getByTestId('ext-group-concept'));
    fireEvent.click(screen.getByTestId('toggle-ext:concept:name'));
    const next = onChange.mock.calls[0][0] as ColumnConfig[];
    const added = next.find((c) => c.id === 'ext:concept:name');
    expect(added?.visible).toBe(true);
    expect(added?.source).toEqual({
      type: 'ext',
      configId: 'concept',
      fieldName: 'name',
    });
  });

  it('renders nothing when closed', () => {
    render(
      <ColumnCustomizer
        open={false}
        columns={DEFAULT_COLUMN_CONFIG}
        onClose={vi.fn()}
        onChange={vi.fn()}
      />,
    );
    expect(screen.queryByTestId('column-customizer')).not.toBeInTheDocument();
  });
});
