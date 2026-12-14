/**
 * 首页工作台 —— 页头场景切换 + 整页功能视图。
 *
 * 回归覆盖：
 *   1. 页头位置是两个场景（大盘复盘 / 个股分析），不再有「首页」文字；
 *   2. 行业研究 / 策略生成 / 自由提问 已从首页移除；
 *   3. 切换场景即整页切换功能视图（复盘 / 四维分析）；
 *   4. 个股分析视图按参考界面重排：标题 / 副标题 / 工具行 / 下拉搜索卡片；
 *   5. 对话模块（/chat 路由、左侧「对话」入口）已下线。
 *
 * 会话存储被 mock 掉 —— jsdom + Node >= 26 暴露的实验性全局
 * localStorage 会遮蔽 jsdom 的实现，绕开它才能在当前环境跑起来。
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { MemoryRouter } from 'react-router-dom';
import { describe, expect, it, vi } from 'vitest';
import type { ReactNode } from 'react';

vi.mock('../auth/store', () => ({
  // The store is used both as a hook (HeaderBar) and via getState()
  // (the api client) — support both shapes.
  useSessionStore: Object.assign(
    (selector: (s: Record<string, unknown>) => unknown) =>
      selector({ accessToken: 'test-token', email: 'tester@example.com' }),
    { getState: () => ({ accessToken: 'test-token' }) },
  ),
}));

vi.mock('../api/recap', () => ({
  recapApi: {
    overview: vi.fn().mockResolvedValue({
      as_of: '2026-11-28',
      // The local daily-metrics table lags behind the live market.
      local_date: '2026-11-10',
      data_source: 'tickflow',
      indices: [
        { code: 'SH000001', name: '上证', price: 3600, change_pct: 3.73 },
      ],
      breadth: {
        total: 5100,
        up: 3100,
        down: 1900,
        flat: 100,
        up_pct: 60.8,
        down_pct: 37.3,
        avg_pct: 0.4,
        median_pct: 0.2,
        strong_up: 900,
        strong_down: 300,
      },
      total_amount: 1.2e12,
      limit: {
        limit_up: 68,
        broken: 12,
        limit_down: 5,
        max_boards: 6,
        seal_rate: 85,
        tiers: [],
      },
      trend: {
        above_ma5: 3000,
        above_ma20: 2800,
        above_ma50: 2500,
        above_ma60: 2500,
        above_ma5_pct: 58.8,
        above_ma20_pct: 54.9,
        above_ma60_pct: 49,
        new_high: 20,
        new_low: 8,
      },
      activity: {
        avg_turnover: 2.1,
        high_turnover: 9.8,
        high_vol_ratio: 12,
        vol_ratio: 1.05,
      },
      emotion: { score: 62, label: '偏暖', radar: [] },
      industry_rank: [],
      industry_lagging: [],
    }),
    reports: vi.fn().mockResolvedValue({
      reports: [
        {
          id: 'r-1',
          as_of: '2026-11-27',
          focus: '',
          content: '# 复盘正文',
          summary: '上 +3.73%、深 +7.24%、创 +11.61%、科 +14.21% | 情绪强势(86) | 涨停68 | 成交12000亿',
          emotion_score: 86,
          emotion_label: '强势',
          created_at: '2026-11-30T12:31:00Z',
        },
      ],
    }),
    save: vi.fn(),
    remove: vi.fn(),
    getPrompt: vi.fn().mockResolvedValue({
      prompt: '你是一位有 15 年 A 股经验的市场分析师。',
      default_prompt: '你是一位有 15 年 A 股经验的市场分析师。',
      locked_prompt: '## 硬性约束（不可协商，与上文冲突时以本节为准）',
      is_custom: false,
      max_chars: 32000,
    }),
    savePrompt: vi.fn(),
  },
}));

vi.mock('../api/stockAnalysis', () => ({
  stockAnalysisApi: {
    reports: vi.fn().mockResolvedValue({ reports: [] }),
    save: vi.fn(),
    remove: vi.fn(),
  },
}));

vi.mock('../api/instruments', () => ({
  instrumentsApi: {
    search: vi.fn().mockImplementation((q: string) =>
      Promise.resolve({
        results: q.trim().length
          ? [
              {
                symbol: 'SZ300851',
                code: '300851',
                name: '琏升科技',
                asset_type: 'stock',
              },
              {
                symbol: 'BJ920190',
                code: '920190',
                name: '雷神科技',
                asset_type: 'stock',
              },
            ]
          : [],
      }),
    ),
  },
}));

vi.mock('../api/stocks', () => ({
  stocksApi: {
    detail: vi.fn().mockResolvedValue({
      code: '300851',
      name: '琏升科技',
      quote: {
        price: 32.1,
        change: 0.4,
        change_pct: 1.26,
        open: 31.8,
        prev_close: 31.7,
        high: 32.4,
        low: 31.6,
        volume: 12000,
        amount: 380000000,
        turnover_pct: 3.2,
        timestamp: '2026-11-28T07:00:00Z',
      },
    }),
    levels: vi.fn().mockResolvedValue({
      code: '300851',
      close: 32.1,
      dates: [],
      levels: {
        pivot: [
          { value: 39.67, label: 'R1', type: 'pivot', side: 'resistance' },
          { value: 28.4, label: 'S1', type: 'pivot', side: 'support' },
        ],
      },
      series: {},
    }),
  },
}));

import HomePage from '../pages/Home';

function makeWrapper() {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={['/']}>{children}</MemoryRouter>
    </QueryClientProvider>
  );
}

/** 带 `?attach=` 的入口 —— 个股详情页「问 AI」跳过来的样子。 */
function makeWrapperWithAttach(attach: string) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false }, mutations: { retry: false } },
  });
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={qc}>
      <MemoryRouter initialEntries={[`/?attach=${encodeURIComponent(attach)}`]}>
        {children}
      </MemoryRouter>
    </QueryClientProvider>
  );
}

describe('Home 工作台', () => {
  it('页头只有大盘复盘与个股分析两个场景', () => {
    render(<HomePage />, { wrapper: makeWrapper() });

    const tabs = [
      screen.getByTestId('scene-tab-market'),
      screen.getByTestId('scene-tab-stock'),
    ];
    expect(tabs.map((t) => t.textContent)).toEqual(['大盘复盘', '个股分析']);

    expect(screen.queryByText('行业研究')).toBeNull();
    expect(screen.queryByText('策略生成')).toBeNull();
    expect(screen.queryByText('自由提问')).toBeNull();
  });

  it('页头不再显示「首页」文字', () => {
    render(<HomePage />, { wrapper: makeWrapper() });
    const bar = screen.getByTestId('header-bar');
    expect(bar.textContent).not.toContain('首页');
  });

  it('默认显示复盘视图，切场景后换成个股分析视图', () => {
    render(<HomePage />, { wrapper: makeWrapper() });

    expect(screen.getByTestId('recap-view')).toBeTruthy();
    expect(screen.queryByTestId('analysis-view')).toBeNull();

    fireEvent.click(screen.getByTestId('scene-tab-stock'));

    expect(screen.getByTestId('analysis-view')).toBeTruthy();
    expect(screen.queryByTestId('recap-view')).toBeNull();
  });

  it('「问 AI」带来的附件: 直接进个股分析场景并选中那只票', async () => {
    // ★ 个股详情页的「问 AI」会带着 `?attach=` 跳到工作台。附件在的时候
    //   必须直接切到「个股分析」场景, 并把那只票选中 —— 否则用户点了
    //   「问 AI」还得自己再搜一遍。
    render(<HomePage />, {
      wrapper: makeWrapperWithAttach(
        JSON.stringify({ type: 'stock', code: '300851', name: '琏升科技' }),
      ),
    });

    expect(screen.getByTestId('analysis-view')).toBeTruthy();
    expect(screen.queryByTestId('recap-view')).toBeNull();
    const chip = await screen.findByTestId('analysis-picked');
    expect(chip.textContent).toContain('琏升科技');
    expect(chip.textContent).toContain('300851');
  });

  it('复盘视图的开始界面给出引导空态与历史栏', async () => {
    render(<HomePage />, { wrapper: makeWrapper() });

    // The page title and the hero share the name — the hero is scoped.
    expect(
      screen.getAllByRole('heading', { name: '大盘复盘' }).length,
    ).toBeGreaterThan(0);

    // The guide replaces the report pane until a report exists.
    const hero = await screen.findByTestId('recap-hero');
    expect(within(hero).getByRole('heading', { name: '大盘复盘' })).toBeTruthy();
    expect(hero.textContent).toContain('一句话定调');
    // 引导页的八项与提示词的输出规范一一对应。
    for (const label of [
      '指数概况',
      '市场情绪',
      '板块主线',
      '资金流向',
      '消息催化',
      '技术面',
      '投资洞察',
      '风险提示',
    ]) {
      expect(hero.textContent).toContain(label);
    }
    expect(hero.textContent).not.toContain('明日计划');
    expect(hero.textContent).toContain('点击右上角「生成复盘」开始');

    // No report yet — no pane head.
    expect(screen.queryByText('大盘复盘报告')).toBeNull();

    // ★ 概览条是**当天的行情快照**, 不是报告的附属品 —— 不用点
    //   「生成复盘」也在。
    const strip = await screen.findByTestId('recap-overview');
    expect(strip.textContent).toContain('指数');

    // The focus row sits above the two-column body.
    expect(
      screen.getByPlaceholderText(
        '可选:补充大盘复盘关注点,如「半导体板块持续性如何」「量能是否持续」',
      ),
    ).toBeTruthy();

    // The history pane keeps its own header.
    expect(await screen.findByText(/历史大盘复盘/)).toBeTruthy();
  });

  it('页头动作是 刷新 / 配置 / 生成复盘，配置按钮在生成按钮前面', () => {
    render(<HomePage />, { wrapper: makeWrapper() });

    const actions = screen.getByTestId('recap-actions');
    const labels = Array.from(actions.querySelectorAll('button')).map(
      (b) => b.textContent,
    );
    expect(labels).toEqual(['刷新', '配置', '生成复盘']);
  });

  it('点配置打开自定义弹窗，只编辑提示词正文', async () => {
    render(<HomePage />, { wrapper: makeWrapper() });

    fireEvent.click(await screen.findByTestId('recap-prompt-btn'));

    const dialog = await screen.findByRole('dialog', { name: '自定义复盘提示词' });
    expect(
      within(dialog).getByRole('heading', { name: '自定义复盘提示词' }),
    ).toBeTruthy();
    const editor = within(dialog).getByLabelText('复盘提示词');
    await waitFor(() =>
      expect(editor).toHaveValue('你是一位有 15 年 A 股经验的市场分析师。'),
    );
    // 红线块不再展示，界面上只有编辑框。
    expect(within(dialog).queryByText(/硬性约束/)).toBeNull();
    expect(within(dialog).getByTestId('prompt-mode-tag').textContent).toBe(
      '默认模板',
    );

    fireEvent.click(within(dialog).getByRole('button', { name: '关闭' }));
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('历史条目给出情绪分徽章、指数与时间戳', async () => {
    render(<HomePage />, { wrapper: makeWrapper() });

    const row = await screen.findByText('强势');
    expect(row.textContent).toBe('强势');
    expect(screen.getByText('86')).toBeTruthy();
    expect(screen.getByText('2026-11-27')).toBeTruthy();
    // The index block of the summary, without the separator.
    const index = screen.getByTestId('recap-index');
    expect(index.textContent).toBe('上+3.73%深+7.24%创+11.61%科+14.21%');
    expect(screen.getByText(/11-30|11-3/)).toBeTruthy();
  });

  it('打开历史报告后才出现报告栏（概览条一直都在）', async () => {
    render(<HomePage />, { wrapper: makeWrapper() });

    fireEvent.click(await screen.findByText('强势'));

    expect(await screen.findByText('大盘复盘报告')).toBeTruthy();
    // The overview strip comes from the (mocked) API — wait for it.
    const strip = await screen.findByTestId('recap-overview');
    // The lagging local store is called out.
    expect(strip.textContent).toContain('数据滞后');
    expect(strip.textContent).toContain('2026-11-10');
  });

  it('情绪温度与指数 / 涨跌 / 涨停 / 成交同在一条数据带里', async () => {
    render(<HomePage />, { wrapper: makeWrapper() });

    // ★ 不用点「生成复盘」, 数据带就已经在标题下面了。
    const strip = await screen.findByTestId('recap-overview');

    // 情绪温度就在这一带里 —— 跟指数 / 涨跌 / 涨停 / 成交同属一天的盘面。
    const badge = await screen.findByTestId('recap-score');
    expect(badge.textContent).toContain('情绪温度');
    // 温度取的是 overview 的口径（62）—— 与带子里的其它数字同源。
    expect(badge.textContent).toContain('62');
    // 徽章在**数据带里面**（不是数据带上面单独一行）。
    expect(strip.contains(badge)).toBe(true);
    // 它是带子里的**第一项** —— 情绪温度当头条，指数 / 涨跌 / 涨停 /
    // 成交依次跟在后面。
    expect(strip.firstElementChild).toBe(badge);

    // ★ 整条数据带在**标题下面**、关注点行**上面** —— 数据跟标题在一起,
    //   不用往下翻才看得到。
    const focus = screen.getByPlaceholderText(
      '可选:补充大盘复盘关注点,如「半导体板块持续性如何」「量能是否持续」',
    );
    expect(
      strip.compareDocumentPosition(focus) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it('个股分析视图按参考界面给出标题、副标题与工具行', () => {
    render(<HomePage />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByTestId('scene-tab-stock'));

    expect(screen.getByRole('heading', { name: '个股分析' })).toBeTruthy();
    expect(
      screen.getByText('日 K · 关键价位 · AI 四维分析(技术 / 基本面 / 财务 / 消息面)'),
    ).toBeTruthy();

    expect(screen.getByTestId('analysis-search')).toBeTruthy();
    expect(screen.getByTestId('analysis-run')).toBeTruthy();
    expect(screen.getByTestId('analysis-alert-btn')).toBeTruthy();
    // 没有选中标的时两个动作都不可用
    expect((screen.getByTestId('analysis-run') as HTMLButtonElement).disabled).toBe(true);
    expect(
      (screen.getByTestId('analysis-alert-btn') as HTMLButtonElement).disabled,
    ).toBe(true);
  });

  it('搜索结果以下拉卡片列出代码 / 名称 / 板块徽章 / 裸代码', async () => {
    render(<HomePage />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByTestId('scene-tab-stock'));

    fireEvent.change(screen.getByTestId('analysis-search'), {
      target: { value: 'lsk' },
    });

    const row = await screen.findByTestId('analysis-hit-300851');
    expect(row.textContent).toContain('300851.SZ');
    expect(row.textContent).toContain('琏升科技');
    // 创业板徽章 + 末尾的裸代码
    expect(row.textContent).toContain('创');
    expect(row.textContent).toContain('300851');
  });

  it('选中标的后显示名称与代码，点位提醒可打开', async () => {
    render(<HomePage />, { wrapper: makeWrapper() });
    fireEvent.click(screen.getByTestId('scene-tab-stock'));

    fireEvent.change(screen.getByTestId('analysis-search'), {
      target: { value: 'lsk' },
    });
    fireEvent.click(await screen.findByTestId('analysis-hit-300851'));

    const picked = await screen.findByTestId('analysis-picked');
    expect(picked.textContent).toContain('琏升科技');
    expect(picked.textContent).toContain('300851.SZ');

    await waitFor(() => {
      expect(
        (screen.getByTestId('analysis-run') as HTMLButtonElement).disabled,
      ).toBe(false);
    });

    fireEvent.click(screen.getByTestId('analysis-alert-btn'));
    expect(await screen.findByRole('dialog', { name: '点位提醒' })).toBeTruthy();
    // 关键价位是异步拉取的
    expect(await screen.findByText(/枢轴点 R1/)).toBeTruthy();
  });
});
