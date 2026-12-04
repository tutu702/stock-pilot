/**
 * 数据源面板的**契约防线** —— 后端版本不匹配时不能白屏。
 *
 * 背景: React 没有错误边界时, 渲染期抛错会卸载整棵树 —— 用户点一下
 * 「数据源」tab, 整页变空白, 界面上连错在哪都看不到。之前后端的
 * 能力矩阵换了形状(新增 `datasets` 字段)而前端没跟上, `cap.candidates.map`
 * 直接炸掉, 就是这个坑。
 *
 * 三条防线, 各锁一条:
 *   ① 组件层 —— 缺字段不炸(候选源/待就绪源当成空数组);
 *   ② API 层 —— 归一器把形状不对挡在边界上, 并给出可操作的提示;
 *   ③ 应用层 —— ErrorBoundary 兜住最后的渲染异常, 页面不白屏。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { dataSourcesApi } from '../api/dataSources';
import type { ProviderInfo } from '../api/dataSources';
import DataSourcePanel from '../components/settings/DataSourcePanel';
import ErrorBoundary from '../components/ErrorBoundary';

vi.mock('../auth/store', () => ({
  useSessionStore: Object.assign(
    (selector: (s: Record<string, unknown>) => unknown) =>
      selector({ accessToken: 'test-token', email: 'tester@example.com' }),
    { getState: () => ({ accessToken: 'test-token' }) },
  ),
}));

const PROVIDER: ProviderInfo = {
  name: 'tickflow',
  display_name: 'TickFlow',
  datasets: ['realtime', 'adj_factor'],
  kind: 'builtin',
  available: true,
  status: 'ok',
  api_key_env: null,
  api_key_masked: null,
  homepage: null,
  description: '默认行情源',
  install_hint: '',
  billing: null,
};

beforeEach(() => {
  vi.restoreAllMocks();
  vi.spyOn(dataSourcesApi, 'list').mockResolvedValue({
    providers: [PROVIDER],
    errors: [],
  });
});

function renderPanel() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <DataSourcePanel onNotice={() => {}} />
    </QueryClientProvider>,
  );
}

describe('数据源面板 · 后端形状不匹配时不能白屏', () => {
  it('① 旧后端的能力矩阵(缺 datasets / candidates / pending)不炸', async () => {
    // 这正是「路由键从 Dataset id 换成能力 id」之前的后端形状。
    vi.spyOn(dataSourcesApi, 'capabilityMatrix').mockResolvedValue({
      capabilities: [
        {
          id: 'realtime',
          label: '实时行情',
          desc: '',
          default: 'tickflow',
          usable: true,
          current: 'tickflow',
          current_display: 'TickFlow',
          effective: 'tickflow',
          effective_display: 'TickFlow',
        },
      ] as never,
    });

    renderPanel();

    // 渲染出来了 —— 没有 TypeError, 页面不是空白。
    await waitFor(() => {
      expect(screen.getByTestId('capability-routing')).toBeInTheDocument();
    });
    expect(screen.getByTestId('capability-realtime')).toBeInTheDocument();
  });

  it('② 归一器把形状不对的矩阵挡在 API 边界上, 并给出可操作的提示', async () => {
    const { api } = await import('../api/client');
    vi.spyOn(api, 'get').mockResolvedValue({
      capabilities: [{ id: 'realtime', label: '实时行情' }],
    });

    await expect(dataSourcesApi.capabilityMatrix()).rejects.toThrow(/版本不匹配/);
  });

  it('② 矩阵整体不是数组时同样报错, 而不是空渲染', async () => {
    const { api } = await import('../api/client');
    vi.spyOn(api, 'get').mockResolvedValue({ nope: true });

    await expect(dataSourcesApi.capabilityMatrix()).rejects.toThrow(/版本不匹配/);
  });

  it('④ 旧后端没有 full_label 字段 → 退回简称, 不炸', async () => {
    // 归一器必须容忍缺字段 —— 旧后端的矩阵没有 full_label。
    const { api } = await import('../api/client');
    vi.spyOn(api, 'get').mockResolvedValue({
      capabilities: [
        {
          id: 'realtime',
          label: '实时',
          desc: '',
          datasets: ['realtime'],
          default: 'tickflow',
          usable: true,
          current: 'tickflow',
          current_display: 'TickFlow',
          effective: 'tickflow',
          effective_display: 'TickFlow',
        },
      ],
    });

    const matrix = await dataSourcesApi.capabilityMatrix();
    expect(matrix.capabilities[0].full_label).toBe('实时');
  });

  it('③ 渲染异常被 ErrorBoundary 接住 —— 页面不白屏', () => {
    const Boom = () => {
      throw new Error('boom');
    };
    const spy = vi.spyOn(console, 'error').mockImplementation(() => {});

    render(
      <ErrorBoundary>
        <Boom />
      </ErrorBoundary>,
    );
    spy.mockRestore();

    expect(screen.getByTestId('error-boundary')).toBeInTheDocument();
    expect(screen.getByTestId('error-boundary')).toHaveTextContent('boom');
  });
});
