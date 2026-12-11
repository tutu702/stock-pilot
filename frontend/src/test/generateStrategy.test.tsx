/**
 * The "factor -> strategy" dialog (方案 §11.3).
 *
 * Covers:
 *   1. The direction is **required** when the factor's own direction is
 *      unknown — a strategy that ranks by an unknown direction has no
 *      meaning.
 *   2. The request carries the factor, the direction and the rank.
 *   3. The generated slug is handed back so the page can navigate.
 */

import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';

import { strategyApi } from '../api/strategies';
import GenerateStrategyDialog from '../components/factor/GenerateStrategyDialog';

vi.mock('../api/strategies', async () => {
  const actual =
    await vi.importActual<typeof import('../api/strategies')>('../api/strategies');
  return {
    ...actual,
    strategyApi: {
      ...actual.strategyApi,
      fromFactor: vi.fn(),
    },
  };
});

function renderDialog(
  direction: string,
  onGenerated: (slug: string) => void = () => {},
) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <GenerateStrategyDialog
        factorId="rsi14"
        factorLabel="RSI(14)"
        factorDirection={direction}
        onGenerated={onGenerated}
        onClose={() => {}}
      />
    </QueryClientProvider>,
  );
}

describe('the factor to strategy dialog', () => {
  it('refuses to generate without a direction', () => {
    renderDialog('unknown');
    const submit = screen.getByTestId('generate-submit') as HTMLButtonElement;
    // The button is disabled — an unknown direction is not a choice.
    expect(submit.disabled).toBe(true);
    fireEvent.change(screen.getByTestId('generate-direction'), {
      target: { value: 'low' },
    });
    expect((screen.getByTestId('generate-submit') as HTMLButtonElement).disabled).toBe(
      false,
    );
  });

  it('prefills the direction the factor already has', () => {
    renderDialog('high');
    expect(
      (screen.getByTestId('generate-direction') as HTMLSelectElement).value,
    ).toBe('high');
  });

  it('sends the factor, the direction and the rank', async () => {
    vi.mocked(strategyApi.fromFactor).mockResolvedValue({
      slug: 'f_rsi14',
      code_path: 'custom/f_rsi14.py',
      code_sha256: 'sha',
      execution_backend: 'polars_expr',
      factor_id: 'rsi14',
      label: 'RSI(14)',
      direction: 'low',
      run_defaults: { limit: 20, max_holdings: 20 },
      mapping: [],
      warnings: [],
    });

    renderDialog('unknown');
    fireEvent.change(screen.getByTestId('generate-direction'), {
      target: { value: 'low' },
    });
    fireEvent.change(screen.getByTestId('generate-top-rank'), {
      target: { value: '30' },
    });
    fireEvent.click(screen.getByTestId('generate-submit'));

    await waitFor(() => {
      expect(strategyApi.fromFactor).toHaveBeenCalled();
    });
    expect(vi.mocked(strategyApi.fromFactor).mock.calls[0][0]).toMatchObject({
      factor_id: 'rsi14',
      direction: 'low',
      top_rank: 30,
    });
  });

  it('hands the generated slug back', async () => {
    vi.mocked(strategyApi.fromFactor).mockResolvedValue({
      slug: 'f_rsi14',
      code_path: 'custom/f_rsi14.py',
      code_sha256: 'sha',
      execution_backend: 'polars_expr',
      factor_id: 'rsi14',
      label: 'RSI(14)',
      direction: 'low',
      run_defaults: { limit: 20, max_holdings: 20 },
      mapping: [],
      warnings: [],
    });

    const onGenerated = vi.fn();
    renderDialog('low', onGenerated);
    fireEvent.click(screen.getByTestId('generate-submit'));

    await waitFor(() => {
      expect(onGenerated).toHaveBeenCalledWith('f_rsi14');
    });
  });
});
