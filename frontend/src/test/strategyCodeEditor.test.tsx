/**
 * The .py carrier editor（方案 §11.1 / §11.3 的四步工作流）。
 *
 * Covers:
 *   1. The editor shows the line numbers and marks the error lines.
 *   2. The snippet lands at the **cursor** —— the editor never rewrites
 *      the user's code on its own.
 *   3. The page runs the four steps: 静态校验 → 试运行 → 保存草稿,
 *      and the validation's errors are clickable (they carry a line).
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MemoryRouter, Route, Routes } from 'react-router-dom';
import { describe, expect, it, vi } from 'vitest';

import { strategyApi } from '../api/strategies';
import CodeEditor from '../components/strategy/CodeEditor';
import StrategyDetailPage from '../pages/StrategyDetail';

vi.mock('../api/strategies', async () => {
  const actual =
    await vi.importActual<typeof import('../api/strategies')>('../api/strategies');
  return {
    ...actual,
    strategyApi: {
      detail: vi.fn(),
      cachedResult: vi.fn(),
      getCode: vi.fn(),
      policy: vi.fn(),
      list: vi.fn(),
      validateCode: vi.fn(),
      dryRun: vi.fn(),
      saveCode: vi.fn(),
      star: vi.fn(),
      unstar: vi.fn(),
      run: vi.fn(),
      duplicate: vi.fn(),
      remove: vi.fn(),
      update: vi.fn(),
    },
  };
});

vi.mock('../api/factors', async () => {
  const actual = await vi.importActual<typeof import('../api/factors')>('../api/factors');
  return {
    ...actual,
    factorsApi: {
      list: vi.fn().mockResolvedValue({
        factors: [{ id: 'rsi14', label: 'RSI', kind: 'builtin', direction: 'low' }],
        groups: [],
        revision: 1,
      }),
    },
  };
});

const CODE = [
  '"""我的策略。"""',
  'import polars as pl',
  '',
  'META: dict = {"id": "demo", "name": "演示"}',
  '',
  'def filter(df: pl.DataFrame, params: dict) -> pl.Expr:',
  '    return pl.col("close") > 0',
].join('\n');

describe('the code editor', () => {
  it('shows the line numbers and marks the error lines', () => {
    render(
      <CodeEditor
        value={CODE}
        onChange={() => {}}
        errorLines={[4]}
        filename="demo.py"
      />,
    );
    const gutter = screen.getByTestId('code-gutter');
    expect(gutter.textContent).toContain('4');
    expect(screen.getByTestId('code-gutter-error-4')).toBeTruthy();
    // 出错的行**没有** 5 —— 只标真正出问题的那一行。
    expect(screen.queryByTestId('code-gutter-error-5')).toBeNull();
  });

  it('drops the snippet at the cursor', () => {
    const changes: string[] = [];
    render(
      <CodeEditor
        value={'x = 1'}
        onChange={(next) => changes.push(next)}
        snippets={[{ label: 'rsi14', code: 'pl.col("rsi14") < 30' }]}
      />,
    );
    fireEvent.click(screen.getByTestId('code-snippet-toggle'));
    fireEvent.click(screen.getByText('rsi14'));
    expect(changes[0]).toBe('pl.col("rsi14") < 30x = 1');
  });
});

const DETAIL = {
  id: 'demo',
  name: '演示策略',
  description: '测试载体',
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
  updated_at: '2024-01-01T00:00:00Z',
  asset_types: ['stock'],
  timeframes: ['1d'],
  research_only: false,
  params: [],
  scoring: { rsi14: 1 },
  scoring_directions: {},
  params_defaults: {},
  basic_filter: {},
  stop_loss: null,
  max_hold_days: null,
  display_limit: null,
  entry: null,
  exit: null,
  document: {},
  composite_children: null,
};

function renderPage() {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <MemoryRouter initialEntries={['/strategies/demo']}>
        <Routes>
          <Route path="/strategies/:id" element={<StrategyDetailPage />} />
        </Routes>
      </MemoryRouter>
    </QueryClientProvider>,
  );
}

describe('the strategy code workflow', () => {
  it('runs the static check and jumps to the error line', async () => {
    const api = strategyApi as unknown as {
      detail: ReturnType<typeof vi.fn>;
      cachedResult: ReturnType<typeof vi.fn>;
      getCode: ReturnType<typeof vi.fn>;
      policy: ReturnType<typeof vi.fn>;
      list: ReturnType<typeof vi.fn>;
      validateCode: ReturnType<typeof vi.fn>;
      dryRun: ReturnType<typeof vi.fn>;
    };
    api.detail.mockResolvedValue(DETAIL);
    api.cachedResult.mockResolvedValue({ rows: [], as_of: null });
    api.getCode.mockResolvedValue({
      id: 'demo',
      code: CODE,
      code_sha256: 'abc',
      execution_backend: 'polars_expr',
      required_features: ['close'],
    });
    api.policy.mockResolvedValue({
      policy: { allowed_imports: ['polars'], forbidden_modules: [], forbidden_calls: [] },
      constants: [{ name: 'META', meaning: '元数据' }],
      columns: ['close', 'rsi14'],
      entry_points: ['filter'],
      prefixed_columns: { 'lag{n}_*': '第 n 根 bar 之前的值' },
    });
    api.list.mockResolvedValue({ items: [], load_errors: [] });
    api.validateCode.mockResolvedValue({
      ok: false,
      meta: null,
      deps: [],
      required_features: [],
      execution_backend: '',
      warmup_bars: 0,
      errors: [{ code: 'E_STRATEGY', message: 'META.id 不能为空', line: 4 }],
      warnings: [],
    });

    renderPage();
    await screen.findByTestId('code-section');
    expect(screen.getByTestId('code-input')).toBeTruthy();

    fireEvent.click(screen.getByTestId('code-validate'));
    await screen.findByTestId('validate-errors');
    expect(screen.getByTestId('validate-verdict').textContent).toContain('1 处问题');
    // 错误带**行号** —— 点一下跳到那一行。
    const jump = screen.getByTestId('validate-error-line-4');
    expect(jump.textContent).toContain('第 4 行');
    fireEvent.click(jump);
    await waitFor(() => {
      expect(screen.getByTestId('code-gutter-error-4')).toBeTruthy();
    });
  });

  it('runs the dry run and shows the traceback', async () => {
    const api = strategyApi as unknown as {
      detail: ReturnType<typeof vi.fn>;
      cachedResult: ReturnType<typeof vi.fn>;
      getCode: ReturnType<typeof vi.fn>;
      policy: ReturnType<typeof vi.fn>;
      list: ReturnType<typeof vi.fn>;
      dryRun: ReturnType<typeof vi.fn>;
    };
    api.detail.mockResolvedValue(DETAIL);
    api.cachedResult.mockResolvedValue({ rows: [], as_of: null });
    api.getCode.mockResolvedValue({
      id: 'demo',
      code: CODE,
      code_sha256: 'abc',
      execution_backend: 'polars_expr',
      required_features: ['close'],
    });
    api.policy.mockResolvedValue(null);
    api.list.mockResolvedValue({ items: [], load_errors: [] });
    api.dryRun.mockResolvedValue({
      ok: false,
      elapsed_ms: 12,
      matched_rows: 0,
      required_features: ['close'],
      warnings: [],
      error: { code: 'E_RUNTIME', message: 'TypeError: 不认识的列 foo' },
    });

    renderPage();
    await screen.findByTestId('code-section');
    fireEvent.click(screen.getByTestId('code-dry-run'));
    await screen.findByTestId('dry-run-error');
    expect(screen.getByTestId('dry-run-error').textContent).toContain('TypeError');
  });
});
