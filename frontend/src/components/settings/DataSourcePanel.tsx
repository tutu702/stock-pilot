/**
 * 数据源面板 —— 设置页「数据源」tab 的容器。
 *
 * 三块:
 *   ① 能力路由区(能力为主视图) —— 点候选标签即切源, 乐观更新 + 失败回滚;
 *   ② 数据源卡片网格(源为主视图) —— 选源 / 一键套用 / 重新加载;
 *   ③ 选中源详情卡 —— 凭据先探后存 + 能力状态。
 *
 * 数据流: 两个查询(能力矩阵 + 源列表)+ 五个变更。
 * 路由变更后失效 `capability-matrix` 与 `data-sources` 两个键 ——
 * 行情展示走 SSE / DashMap, 不需要重拉报价。
 */

import { useMemo, useState } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';

import {
  CapabilityInfo,
  CapabilityMatrix,
  ProviderInfo,
  RouteMap,
  dataSourcesApi,
} from '../../api/dataSources';
import { ApiError } from '../../api/error';
import { QK } from '../../lib/queryKeys';
import {
  buildDefaultRouting,
  buildProviderRouting,
} from '../../lib/providerRouting';
import CapabilityRouting from './CapabilityRouting';
import SourceDetail from './SourceDetail';
import SourceGrid from './SourceGrid';
import styles from './DataSourcePanel.module.css';

/** 把异常变成一句人话。 */
function errText(e: unknown): string {
  if (e instanceof ApiError) return e.message;
  if (e instanceof Error) return e.message;
  return '操作失败';
}

export default function DataSourcePanel({
  onNotice,
}: {
  onNotice: (message: string) => void;
}) {
  const queryClient = useQueryClient();

  const matrix = useQuery({
    queryKey: QK.dataSourceMatrix(),
    queryFn: () => dataSourcesApi.capabilityMatrix(),
  });
  const sources = useQuery({
    queryKey: QK.dataSources(),
    queryFn: () => dataSourcesApi.list(),
  });

  const capabilities: CapabilityInfo[] = useMemo(
    () => matrix.data?.capabilities ?? [],
    [matrix.data],
  );
  const providers: ProviderInfo[] = useMemo(
    () => sources.data?.providers ?? [],
    [sources.data],
  );

  const [selected, setSelected] = useState<string | null>(null);
  const [lastError, setLastError] = useState<string | null>(null);

  const selectedProvider =
    providers.find((p) => p.name === selected) ?? providers[0] ?? null;

  /** 源名 → 显示名(乐观更新时用)。 */
  const displayOf = useMemo(() => {
    const map = new Map<string, string>();
    for (const p of providers) map.set(p.name, p.display_name);
    return (name: string) => map.get(name) ?? name;
  }, [providers]);

  /** 当前路由表(数据集 id → 源名)。 */
  const currentRouting = useMemo(() => {
    const map: RouteMap = {};
    for (const cap of capabilities) map[cap.id] = cap.current;
    return map;
  }, [capabilities]);

  // ── 路由变更(乐观更新 + 失败回滚) ──────────────────────────────────

  const routeMutation = useMutation({
    mutationFn: (routes: RouteMap) => dataSourcesApi.setRoutes(routes),
    onMutate: async (routes) => {
      await queryClient.cancelQueries({ queryKey: QK.dataSourceMatrix() });
      const previous = queryClient.getQueryData<CapabilityMatrix>(QK.dataSourceMatrix());
      queryClient.setQueryData<CapabilityMatrix>(QK.dataSourceMatrix(), (old) => {
        if (!old) return old;
        return {
          capabilities: old.capabilities.map((cap) => {
            const next = routes[cap.id];
            if (!next) return cap;
            const label = displayOf(next);
            return {
              ...cap,
              current: next,
              current_display: label,
              effective: next,
              effective_display: label,
            };
          }),
        };
      });
      return { previous };
    },
    onError: (e, _routes, ctx) => {
      if (ctx?.previous) {
        queryClient.setQueryData(QK.dataSourceMatrix(), ctx.previous);
      }
      setLastError(errText(e));
      onNotice('切换数据源失败');
    },
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: QK.dataSourceMatrix() });
      queryClient.invalidateQueries({ queryKey: QK.dataSources() });
    },
  });

  /** 把一项能力路由到 `provider`(路由键 = 能力 id)。 */
  const pickRoute = (cap: CapabilityInfo, provider: string) => {
    setLastError(null);
    routeMutation.mutate({ ...currentRouting, [cap.id]: provider });
  };

  const resetRoutes = () => {
    setLastError(null);
    routeMutation.mutate(buildDefaultRouting(capabilities));
  };

  const applyProvider = (provider: ProviderInfo) => {
    setLastError(null);
    try {
      routeMutation.mutate(
        buildProviderRouting(provider.name, provider.datasets, capabilities),
      );
    } catch (e) {
      // 矩阵没加载 → fail-closed, 不动路由。
      setLastError(errText(e));
    }
  };

  // ── 凭据 / 重载 ──────────────────────────────────────────────────

  const keyMutation = useMutation({
    mutationFn: ({ name, apiKey }: { name: string; apiKey: string }) =>
      dataSourcesApi.saveKey(name, apiKey),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: QK.dataSources() });
      queryClient.invalidateQueries({ queryKey: QK.dataSourceMatrix() });
      setLastError(null);
      onNotice('API Key 已保存并生效');
    },
    onError: (e) => {
      setLastError(errText(e));
    },
  });

  const clearMutation = useMutation({
    mutationFn: (name: string) => dataSourcesApi.clearKey(name),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: QK.dataSources() });
      queryClient.invalidateQueries({ queryKey: QK.dataSourceMatrix() });
      setLastError(null);
      onNotice('已清除界面配置的 API Key');
    },
    onError: (e) => {
      setLastError(errText(e));
    },
  });

  const reloadMutation = useMutation({
    mutationFn: () => dataSourcesApi.reload(),
    onSuccess: () => {
      queryClient.invalidateQueries({ queryKey: QK.dataSources() });
      queryClient.invalidateQueries({ queryKey: QK.dataSourceMatrix() });
      setLastError(null);
      onNotice('数据源已重新加载');
    },
    onError: (e) => {
      setLastError(errText(e));
    },
  });

  const busy =
    routeMutation.isPending ||
    keyMutation.isPending ||
    clearMutation.isPending ||
    reloadMutation.isPending;

  if (matrix.isLoading || sources.isLoading) {
    return <div className={styles.empty}>加载中…</div>;
  }

  if (matrix.error || sources.error) {
    // 把真实原因显示出来 —— 「后端接口版本不匹配」这类问题不该只给一句
    // 「加载失败」, 用户无从下手。
    const reason = errText(matrix.error ?? sources.error);
    return (
      <div className={styles.error} data-testid="datasource-error">
        数据源加载失败：{reason}
        <button
          type="button"
          className={styles.btnGhost}
          onClick={() => {
            matrix.refetch();
            sources.refetch();
          }}
        >
          重试
        </button>
      </div>
    );
  }

  return (
    <div className={styles.panel} data-testid="datasource-panel">
      <CapabilityRouting
        capabilities={capabilities}
        busy={busy}
        onPick={pickRoute}
        onReset={resetRoutes}
      />
      <SourceGrid
        providers={providers}
        capabilities={capabilities}
        selected={selectedProvider?.name ?? null}
        busy={busy}
        onSelect={(p) => {
          setSelected(p.name);
        }}
        onApply={applyProvider}
        onReload={() => reloadMutation.mutate()}
      />
      {selectedProvider && (
        <SourceDetail
          provider={selectedProvider}
          capabilities={capabilities}
          busy={busy}
          error={lastError}
          onSaveKey={(name, apiKey) => keyMutation.mutate({ name, apiKey })}
          onClearKey={(name) => clearMutation.mutate(name)}
        />
      )}
    </div>
  );
}
