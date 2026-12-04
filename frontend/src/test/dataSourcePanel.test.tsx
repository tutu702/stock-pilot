/**
 * 数据源面板 —— 渲染 + 交互。
 *
 * 覆盖:
 *   1. 能力路由区按后端矩阵渲染(能力 id = 路由键), 候选源可点;
 *   2. 点候选源 → PUT /routes 带**全量**路由表(整表覆盖语义);
 *   3. 未就绪的源进 pending(置灰, 不隐藏);本项目未接入的能力显示「能力不可用」;
 *   4. 数据源卡片 + 详情卡渲染, Key 走「先探后存」;
 *   5. 点整张源卡片即切换选中的源;
 *   6. 「套用」= 接管该源能提供的全部能力。
 *
 * API 层整体 mock 掉 —— 这里只关心前端交互契约。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi, beforeEach } from 'vitest';

import type {
  CapabilityId,
  CapabilityInfo,
  DatasetId,
  ProviderInfo,
} from '../api/dataSources';
import { dataSourcesApi } from '../api/dataSources';
import DataSourcePanel from '../components/settings/DataSourcePanel';

vi.mock('../auth/store', () => ({
  useSessionStore: Object.assign(
    (selector: (s: Record<string, unknown>) => unknown) =>
      selector({ accessToken: 'test-token', email: 'tester@example.com' }),
    { getState: () => ({ accessToken: 'test-token' }) },
  ),
}));

const ALL_DATASETS: ProviderInfo['datasets'] = [
  'realtime','indices','kline','daily_bars','intraday','financials','adj_factor',
  'stats','rank','boards','instruments',
];

const TICKFLOW: ProviderInfo = {
  name: 'tickflow',
  display_name: 'TickFlow',
  datasets: ALL_DATASETS,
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

const FUYAO: ProviderInfo = {
  name: 'fuyao',
  display_name: 'fuyao',
  // 市场统计与榜单是全市场快照的聚合 —— 扶摇也提供。
  // 除权因子: 扶摇给除权事件, 因子按交易所公式推导 —— 与 TickFlow 同口径。
  datasets: [
    'realtime',
    'indices',
    'stats',
    'rank',
    'financials',
    'daily_bars',
    'adj_factor',
  ],
  kind: 'plugin',
  available: true,
  status: 'ok',
  api_key_env: 'FUYAO_API_KEY',
  api_key_masked: 'sk-f••••••w5iK',
  homepage: 'https://fuyao.aicubes.cn',
  description: '同花顺官方金融数据 API',
  install_hint: '',
  billing: null,
};

function cap(over: Partial<CapabilityInfo> = {}): CapabilityInfo {
  return {
    id: 'realtime',
    label: '实时',
    full_label: '实时行情',
    desc: '',
    datasets: ['realtime'],
    default: 'tickflow',
    usable: true,
    current: 'tickflow',
    current_display: 'TickFlow',
    effective: 'tickflow',
    effective_display: 'TickFlow',
    candidates: [
      { name: 'tickflow', display: 'TickFlow', kind: 'builtin', available: true, status: 'ok', note: null },
    ],
    pending: [],
    ...over,
  };
}

/** 能力定义 —— 与后端 `CAPABILITIES` 同序。 */
const CAP_DEFS: {
  id: CapabilityId;
  label: string;
  full_label: string;
  datasets: DatasetId[];
}[] = [
  { id: 'daily', label: '日K', full_label: '日K', datasets: ['daily_bars'] },
  { id: 'adj_factor', label: '除权', full_label: '除权因子', datasets: ['adj_factor'] },
  // 实时行情这一档同时覆盖市场统计与涨跌幅榜 —— 它们是同一份快照的聚合视图。
  {
    id: 'realtime',
    label: '实时',
    full_label: '实时行情',
    datasets: ['realtime', 'indices', 'stats', 'rank'],
  },
  { id: 'minute', label: '分钟', full_label: '分钟K', datasets: ['intraday'] },
  { id: 'depth5', label: '盘口', full_label: '五档盘口', datasets: [] },
  { id: 'financial', label: '财务', full_label: '财务数据', datasets: ['financials'] },
  { id: 'full_minute', label: '全量', full_label: '全量分钟', datasets: [] },
];

/** 按后端口径生成矩阵: 候选 = 覆盖该能力全部数据集的源。 */
function buildMatrix(): { capabilities: CapabilityInfo[] } {
  const sources: ProviderInfo[] = [TICKFLOW, FUYAO];
  return {
    capabilities: CAP_DEFS.map((d) => {
      const candidates = sources.filter(
        (s) =>
          d.datasets.length > 0 &&
          d.datasets.every((x) => s.datasets.includes(x)),
      );
      const effective = 'tickflow';
      return {
        id: d.id,
        label: d.label,
        full_label: d.full_label,
        desc: '',
        datasets: d.datasets,
        default: 'tickflow',
        usable: candidates.some((c) => c.name === effective),
        current: effective,
        current_display: 'TickFlow',
        effective,
        effective_display: 'TickFlow',
        candidates: candidates.map((c) => ({
          name: c.name,
          display: c.display_name,
          kind: c.kind,
          available: c.available,
          status: c.status,
          note: null,
        })),
        pending: [],
      };
    }),
  };
}

const MATRIX = buildMatrix();

beforeEach(() => {
  vi.restoreAllMocks();
  vi.spyOn(dataSourcesApi, 'list').mockResolvedValue({
    providers: [TICKFLOW, FUYAO],
    errors: [],
  });
  vi.spyOn(dataSourcesApi, 'capabilityMatrix').mockResolvedValue(MATRIX);
  vi.spyOn(dataSourcesApi, 'setRoutes').mockResolvedValue({
    daily: 'tickflow',
    adj_factor: 'tickflow',
    realtime: 'fuyao',
    minute: 'tickflow',
    depth5: 'tickflow',
    financial: 'tickflow',
    full_minute: 'tickflow',
  });
  vi.spyOn(dataSourcesApi, 'saveKey').mockResolvedValue({
    ok: true,
    api_key_masked: 'sk-f••••••w5iK',
    provider: FUYAO,
  });
});

function renderPanel() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const notices: string[] = [];
  render(
    <QueryClientProvider client={client}>
      <DataSourcePanel onNotice={(m) => notices.push(m)} />
    </QueryClientProvider>,
  );
  return { notices };
}

describe('DataSourcePanel', () => {
  it('渲染能力路由区与数据源卡片', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('capability-routing')).toBeInTheDocument();
    });
    // 矩阵里的七档能力都在(能力 id = 路由键)
    for (const id of [
      'daily',
      'adj_factor',
      'realtime',
      'minute',
      'depth5',
      'financial',
      'full_minute',
    ]) {
      expect(screen.getByTestId(`capability-${id}`)).toBeInTheDocument();
    }
    // 两个源都在
    expect(screen.getByTestId('source-select-tickflow')).toBeInTheDocument();
    expect(screen.getByTestId('source-select-fuyao')).toBeInTheDocument();
  });

  it('点候选源 → 整表 PUT 路由', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('capability-realtime')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId('capability-realtime-fuyao'));
    await waitFor(() => {
      expect(dataSourcesApi.setRoutes).toHaveBeenCalledWith({
        daily: 'tickflow',
        adj_factor: 'tickflow',
        realtime: 'fuyao',
        minute: 'tickflow',
        depth5: 'tickflow',
        financial: 'tickflow',
        full_minute: 'tickflow',
      });
    });
  });

  it('「套用」接管该源能提供的全部能力, 其余回落默认源', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('source-apply-fuyao')).toBeInTheDocument();
    });
    fireEvent.click(screen.getByTestId('source-apply-fuyao'));
    await waitFor(() => {
      expect(dataSourcesApi.setRoutes).toHaveBeenCalledWith({
        daily: 'fuyao',
        // 扶摇也提供除权因子 —— 「套用」把它一并接管。
        adj_factor: 'fuyao',
        realtime: 'fuyao',
        minute: 'tickflow',
        depth5: 'tickflow',
        financial: 'fuyao',
        full_minute: 'tickflow',
      });
    });
  });

  it('未就绪的源进 pending —— 置灰而不是隐藏', async () => {
    vi.spyOn(dataSourcesApi, 'capabilityMatrix').mockResolvedValue({
      capabilities: [
        cap({
          id: 'realtime',
          pending: [
            { name: 'fuyao', display: 'fuyao', kind: 'plugin', available: false, status: '缺少 API Key', note: '缺少 API Key' },
          ],
        }),
      ],
    });
    renderPanel();
    await waitFor(() => {
      expect(
        screen.getByTestId('capability-realtime-pending-fuyao'),
      ).toBeInTheDocument();
    });
    const pending = screen.getByTestId('capability-realtime-pending-fuyao');
    expect(pending).toBeDisabled();
    expect(pending).toHaveAttribute('title', '缺少 API Key');
  });

  it('本项目未接入的能力显示「能力不可用」', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('capability-adj_factor')).toBeInTheDocument();
    });
    // 矩阵里声明了数据集 → 由后端口径决定可用性; 未声明数据集的能力恒不可用。
    for (const id of ['depth5', 'full_minute']) {
      expect(screen.getByTestId(`capability-${id}`)).toHaveTextContent('能力不可用');
    }
  });

  it('除权因子是可路由能力 —— 默认源 TickFlow 承接', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('capability-adj_factor')).toBeInTheDocument();
    });
    const card = screen.getByTestId('capability-adj_factor');
    expect(card).not.toHaveTextContent('能力不可用');
    expect(card).toHaveTextContent('TickFlow');
    // 能点 —— 路由键就是能力 id。
    const chip = screen.getByTestId('capability-adj_factor-tickflow');
    expect(chip).toBeEnabled();
  });

  it('扶摇也提供除权因子 —— 可作为该能力的候选源', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('capability-adj_factor')).toBeInTheDocument();
    });
    // 扶摇声明了 adj_factor 数据集 → 它是「除权」这项能力的候选。
    const chip = screen.getByTestId('capability-adj_factor-fuyao');
    expect(chip).toBeEnabled();
    // 源卡片上的能力芯片也要出现「除权」。
    expect(screen.getByTestId('source-card-fuyao')).toHaveTextContent('除权');
  });

  it('详情卡不再显示「试拉」区块', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('source-detail')).toBeInTheDocument();
    });
    expect(screen.queryByText('试拉')).not.toBeInTheDocument();
    expect(screen.queryByTestId('source-test-preview')).not.toBeInTheDocument();
  });

  it('详情卡的能力清单用完整名称, 芯片仍用两字简称', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('source-detail')).toBeInTheDocument();
    });
    // 右侧清单 —— 完整名称(这一列有整行空间)。
    const panel = screen.getByTestId('source-capability-adj_factor');
    expect(panel).toHaveTextContent('除权因子');
    expect(panel).not.toHaveTextContent('前复权计算基准以外');
    const minute = screen.getByTestId('source-capability-minute');
    expect(minute).toHaveTextContent('分钟K');
    // 芯片 —— 两字简称(空间只够两个字)。
    const chip = screen.getByTestId('source-card-fuyao');
    expect(chip).toHaveTextContent('除权');
  });

  it('点整张卡片即切换选中的源', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('source-card-fuyao')).toBeInTheDocument();
    });
    // 初始选中列表里的第一个源。
    expect(screen.getByTestId('source-detail')).toHaveTextContent('TickFlow');
    // 点卡片(不是名字)也要切换 —— 与参考实现一致。
    fireEvent.click(screen.getByTestId('source-card-fuyao'));
    await waitFor(() => {
      expect(screen.getByTestId('source-detail')).toHaveTextContent('fuyao');
    });
  });

  it('保存 API Key 走「先探后存」接口', async () => {
    renderPanel();
    await waitFor(() => {
      expect(screen.getByTestId('source-key-input')).toBeInTheDocument();
    });
    fireEvent.change(screen.getByTestId('source-key-input'), {
      target: { value: 'sk-new-key' },
    });
    fireEvent.click(screen.getByTestId('source-key-save'));
    await waitFor(() => {
      expect(dataSourcesApi.saveKey).toHaveBeenCalledWith('tickflow', 'sk-new-key');
    });
  });
});
