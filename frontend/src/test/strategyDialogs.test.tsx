/**
 * The two strategy dialogs (方案 §11.3 / §10.3).
 *
 * Covers:
 *   1. **创建策略** — the AI path asks the backend for the source, shows
 *      it, and saves it under the slug the backend declared (the slug is
 *      the file name — the loader checks META.id against it).
 *   2. **创建策略 · 自定义编写** — writes a skeleton under a **free**
 *      slug: a new strategy must never land on somebody else's file.
 *   3. **策略池** — the picked ids are the scan scope, and their order is
 *      the scan order.
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { useState } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

import { AiGenerateResult, PoolStrategy, strategyApi } from '../api/strategies';
import CreateStrategyDialog from '../components/strategy/CreateStrategyDialog';
import StrategyPoolDialog from '../components/strategy/StrategyPoolDialog';

vi.mock('../api/strategies', async () => {
  const actual =
    await vi.importActual<typeof import('../api/strategies')>('../api/strategies');
  return {
    ...actual,
    strategyApi: {
      ...actual.strategyApi,
      aiGenerate: vi.fn(),
      dryRun: vi.fn(),
      saveCode: vi.fn(),
    },
  };
});

// The api module is mocked once — every test starts from a clean call log.
beforeEach(() => {
  vi.clearAllMocks();
});

const GENERATED: AiGenerateResult = {
  code: 'import polars as pl\n\nMETA = {"id": "ai_x", "name": "x"}\n',
  slug: 'ai_x',
  attempts: 1,
  gates: [{ gate: 1, name: '代码块提取', ok: true, problems: [] }],
  warnings: [],
};

function strategy(overrides: Partial<PoolStrategy> = {}): PoolStrategy {
  return {
    id: 'demo',
    name: '演示策略',
    description: '一个演示',
    category: 'custom',
    category_label: '自定义',
    tags: [],
    author: 'tester',
    source: 'custom',
    is_public: false,
    can_edit: true,
    star_count: 0,
    starred: false,
    last_run_at: null,
    updated_at: '2026-01-01T00:00:00Z',
    asset_types: ['stock'],
    timeframes: ['1d'],
    research_only: false,
    params: [],
    scoring: {},
    scoring_directions: {},
    ...overrides,
  };
}

function renderCreate(onCreated: (id: string) => void = () => {}, taken: string[] = []) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <CreateStrategyDialog
        onClose={() => {}}
        onCreated={onCreated}
        existingIds={taken}
      />
    </QueryClientProvider>,
  );
}

/**
 * Render the pool dialog as a **controlled** component.
 *
 * ★ 勾选住在页面里（`picked` + `onPickChange`）—— 弹窗自己存着的话，
 *   策略列表页不知道用户勾了什么，勾选也就没法在弹窗之间活下来。
 */
function renderPool(onConfirm: (ids: string[]) => void = () => {}) {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  function Harness() {
    const [picked, setPicked] = useState<string[]>(['a', 'b']);
    return (
      <StrategyPoolDialog
        strategies={[strategy({ id: 'a', name: '甲' }), strategy({ id: 'b', name: '乙' })]}
        picked={picked}
        onPickChange={setPicked}
        onConfirm={onConfirm}
        onOpenDetail={() => {}}
        onClose={() => {}}
      />
    );
  }
  return render(
    <QueryClientProvider client={client}>
      <Harness />
    </QueryClientProvider>,
  );
}

describe('创建策略', () => {
  it('asks the backend for the source, shows it and saves it under its slug', async () => {
    vi.mocked(strategyApi.aiGenerate).mockResolvedValue(GENERATED);
    vi.mocked(strategyApi.saveCode).mockResolvedValue({
      slug: 'ai_x',
      code_path: 'ai/ai_x.py',
      code_sha256: 'abc',
      execution_backend: 'polars_expr',
      revision: 1,
      warnings: [],
    });
    const created: string[] = [];
    renderCreate((id) => created.push(id));

    fireEvent.change(screen.getByTestId('create-name'), { target: { value: '均线' } });
    fireEvent.change(screen.getByTestId('create-rules'), {
      target: { value: '站上 20 日均线' },
    });
    fireEvent.click(screen.getByTestId('create-submit'));

    await waitFor(() => {
      expect(strategyApi.aiGenerate).toHaveBeenCalled();
    });
    expect(vi.mocked(strategyApi.aiGenerate).mock.calls[0][0].prompt).toContain(
      '站上 20 日均线',
    );
    await waitFor(() => {
      expect(screen.getByTestId('create-code').textContent).toContain('ai_x');
    });

    fireEvent.click(screen.getByTestId('create-save'));
    await waitFor(() => {
      expect(strategyApi.saveCode).toHaveBeenCalled();
    });
    expect(vi.mocked(strategyApi.saveCode).mock.calls[0][0].slug).toBe('ai_x');
    expect(vi.mocked(strategyApi.saveCode).mock.calls[0][0].source).toBe('ai');
    expect(created).toEqual(['ai_x']);
  });

  it('writes the custom path under a free slug — never on somebody else', async () => {
    vi.mocked(strategyApi.saveCode).mockResolvedValue({
      slug: 'my_strategy_2',
      code_path: 'custom/my_strategy_2.py',
      code_sha256: 'abc',
      execution_backend: 'polars_expr',
      revision: 1,
      warnings: [],
    });
    renderCreate(() => {}, ['my_strategy']);

    fireEvent.click(screen.getByTestId('create-mode-custom'));
    fireEvent.change(screen.getByTestId('create-name'), {
      target: { value: 'my strategy' },
    });
    fireEvent.click(screen.getByTestId('create-submit'));

    await waitFor(() => {
      expect(strategyApi.saveCode).toHaveBeenCalled();
    });
    const body = vi.mocked(strategyApi.saveCode).mock.calls[0][0];
    expect(body.slug).toBe('my_strategy_2');
    expect(body.source).toBe('custom');
    // META.id 必须与文件名一致（loader 的契约检查）。
    expect(body.code).toContain('"id": "my_strategy_2"');
  });

  /**
   * ★ 「一直显示生成中…」是最坏的失败形态（§7.6 的 AI 路径）。
   *   生成期间必须有**可见的等待反馈**，失败后必须**回到可重试**的状态。
   */
  it('shows the wait while generating and comes back after a failure', async () => {
    let reject: (reason: unknown) => void = () => {};
    vi.mocked(strategyApi.aiGenerate).mockImplementation(
      () =>
        new Promise((_, r) => {
          reject = r;
        }),
    );
    renderCreate();

    fireEvent.click(screen.getByTestId('create-submit'));

    // 生成中：按钮变「生成中…」，并且**有等待提示**（用户知道它在跑）。
    await waitFor(() => {
      expect(screen.getByTestId('create-pending')).toBeTruthy();
    });
    expect(screen.getByTestId('create-submit').textContent).toContain('生成中');

    // 失败：错误要显示出来，按钮要能再点（不能卡在「生成中」）。
    reject(new Error('boom'));
    await waitFor(() => {
      expect(screen.getByTestId('create-error').textContent).toContain('boom');
    });
    expect(screen.getByTestId('create-submit').textContent).not.toContain('生成中');
  });
});

describe('策略池', () => {
  it('hands the picked ids back — the scan scope', async () => {
    const confirmed: string[][] = [];
    renderPool((ids) => confirmed.push(ids));

    // 取消勾选「乙」之后只剩「甲」。
    fireEvent.click(screen.getByTestId('pool-check-b'));
    fireEvent.click(screen.getByTestId('pool-confirm'));

    await waitFor(() => {
      expect(confirmed).toHaveLength(1);
    });
    expect(confirmed[0]).toEqual(['a']);
  });

  it('reorders the picked strategies — the order is the scan order', async () => {
    const confirmed: string[][] = [];
    renderPool((ids) => confirmed.push(ids));

    fireEvent.click(screen.getByTestId('pool-down-a'));
    fireEvent.click(screen.getByTestId('pool-confirm'));

    await waitFor(() => {
      expect(confirmed).toHaveLength(1);
    });
    expect(confirmed[0]).toEqual(['b', 'a']);
  });

  it('reports every change to the page — the list page follows the picks', async () => {
    const changes: string[][] = [];
    const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
    function Harness() {
      const [picked, setPicked] = useState<string[]>(['a', 'b']);
      return (
        <StrategyPoolDialog
          strategies={[strategy({ id: 'a', name: '甲' }), strategy({ id: 'b', name: '乙' })]}
          picked={picked}
          onPickChange={(ids) => {
            changes.push(ids);
            setPicked(ids);
          }}
          onConfirm={() => {}}
          onOpenDetail={() => {}}
          onClose={() => {}}
        />
      );
    }
    render(
      <QueryClientProvider client={client}>
        <Harness />
      </QueryClientProvider>,
    );

    fireEvent.click(screen.getByTestId('pool-check-b'));
    await waitFor(() => {
      expect(changes).toHaveLength(1);
    });
    expect(changes[0]).toEqual(['a']);
  });
});
