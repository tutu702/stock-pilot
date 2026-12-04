/**
 * 数据源插件 API —— 类型化封装(技术方案 §8)。
 *
 * 全部端点挂在 `/data-sources` 下(JWT + 60 次/分钟/用户 限流):
 *
 *   GET    /data-sources                  → SourceListResponse
 *   GET    /data-sources/capability-matrix→ CapabilityMatrix
 *   PUT    /data-sources/routes           → Record<capability, provider>
 *   POST   /data-sources/:name/key        → SaveKeyResponse
 *   DELETE /data-sources/:name/key        → ClearKeyResponse
 *   POST   /data-sources/:name/test       → TestResponse
 *   POST   /data-sources/reload           → SourceListResponse
 *
 * **路由键 = 能力 id**(后端 `services::data_source::CAPABILITIES` 的 id,
 * 与参考实现的能力注册表同名) —— 能力矩阵的 `id`、`PUT /routes` 的 body 键、
 * `data_source_route` 表主键四处同名同值, 前端不另造一套键名。
 *
 * 请求一律走 `api/client.ts`(注入 Bearer token、解析错误信封、401 登出)。
 */

import { api } from './client';

/** 能力 id —— 与后端能力注册表同名。 */
export type CapabilityId =
  | 'daily'
  | 'adj_factor'
  | 'realtime'
  | 'minute'
  | 'depth5'
  | 'financial'
  | 'full_minute';

/** 数据集 id —— 路由的底层粒度(后端 `Dataset` 的 snake_case 名)。 */
export type DatasetId =
  | 'realtime'
  | 'indices'
  | 'kline'
  | 'daily_bars'
  | 'intraday'
  | 'financials'
  | 'adj_factor'
  | 'stats'
  | 'rank'
  | 'boards'
  | 'instruments';

/** 一个数据源的卡片信息。 */
export interface ProviderInfo {
  name: string;
  display_name: string;
  /** 该源声明的数据集(路由粒度)。 */
  datasets: DatasetId[];
  /** 源类别 —— `builtin`(内置) / `plugin`(第三方)。 */
  kind: string;
  /** 源当前是否可用(依赖/凭据就绪)。 */
  available: boolean;
  /** 不可用的原因(供 UI 展示)。 */
  status: string;
  /** 凭据的环境变量名 —— 有值才给 Key 输入框。 */
  api_key_env: string | null;
  /** 生效 Key 的脱敏串 —— 完整 Key 永不下发。 */
  api_key_masked: string | null;
  homepage: string | null;
  description: string;
  install_hint: string;
  billing: string | null;
}

/** 源列表的响应体。 */
export interface SourceListResponse {
  providers: ProviderInfo[];
  /** 加载失败的源(声明式源才有) —— 内置源恒为空。 */
  errors: string[];
}

/** 能力矩阵里的一个候选源。 */
export interface CandidateInfo {
  name: string;
  display: string;
  /** `builtin`(内置) / `plugin`(第三方)。 */
  kind: string;
  available: boolean;
  status: string;
  /** 不可用原因 —— 前端据此置灰而不是隐藏。 */
  note: string | null;
}

/** 能力矩阵的一行 —— 一个能力的路由视图。 */
export interface CapabilityInfo {
  /** 路由键(能力 id)。 */
  id: CapabilityId;
  /** 两字简称 —— 芯片与卡片标题用。 */
  label: string;
  /** 完整名称 —— 详情卡的能力清单用。 */
  full_label: string;
  desc: string;
  /** 该能力覆盖的数据集 —— 前端据此判断「某个源提供这项能力吗」。 */
  datasets: DatasetId[];
  /** 默认源。 */
  default: string;
  /** 生效源当前能否真正提供该能力。 */
  usable: boolean;
  /** 路由表原始值(未配置时等于 default)。 */
  current: string;
  current_display: string;
  /** 解析后的生效源。 */
  effective: string;
  effective_display: string;
  /** 当前确实可提供该能力的源。 */
  candidates: CandidateInfo[];
  /** 声明了该能力但未就绪的源。 */
  pending: CandidateInfo[];
}

/** 能力矩阵整体。 */
export interface CapabilityMatrix {
  capabilities: CapabilityInfo[];
}

/** 路由表 —— 能力 id → 源名。 */
export type RouteMap = Record<string, string>;

/** 保存凭据的响应。 */
export interface SaveKeyResponse {
  ok: boolean;
  api_key_masked: string;
  provider: ProviderInfo | null;
}

/** 清除凭据的响应。 */
export interface ClearKeyResponse {
  ok: boolean;
  provider: ProviderInfo | null;
}

/** 试拉的响应。 */
export interface TestResponse {
  provider: string;
  dataset: DatasetId;
  rows: number;
  columns: string[];
  preview: Record<string, unknown>[];
}

/** 默认源 —— 所有能力的兜底(与后端 `services::data_source::DEFAULT_PROVIDER` 一致)。 */
export const DEFAULT_PROVIDER = 'tickflow';

/**
 * 后端返回的能力矩阵**不可信** —— 前端必须假设它可能是旧版本后端的形状。
 *
 * 为什么要在意: React 没有 ErrorBoundary 时, 渲染期抛错会**整棵树卸载**,
 * 用户看到的是一片空白, 连「哪里错了」都没有。所以这里把形状差异挡在
 * API 边界上:
 *
 * * `datasets` 缺失 → 后端还是「路由键 = Dataset id」的旧版本(能力矩阵
 *   没有这一列)。此时前端算不出「哪个源提供这项能力」, 且 `PUT /routes`
 *   的能力 id 会被旧后端判成拼写错误 —— 直接报错让人重启后端, 比画一个
 *   半残的界面强。
 * * 其余字段缺失(候选源为空、说明为空 …) → 补默认值, 界面照常渲染。
 */
function normalizeMatrix(raw: unknown): CapabilityMatrix {
  const body = (raw ?? {}) as { capabilities?: unknown };
  if (!Array.isArray(body.capabilities)) {
    throw new Error('能力矩阵格式错误 —— 后端接口版本不匹配，请重启后端服务');
  }
  return {
    capabilities: body.capabilities.map(normalizeCapability),
  };
}

/** 归一单行能力矩阵。 */
function normalizeCapability(raw: unknown): CapabilityInfo {
  const r = (raw ?? {}) as Partial<CapabilityInfo>;
  if (typeof r.id !== 'string' || !r.id) {
    throw new Error('能力矩阵格式错误 —— 缺少能力 id，后端接口版本可能不匹配');
  }
  if (!Array.isArray(r.datasets)) {
    throw new Error(
      `能力矩阵缺少 datasets 字段（${r.id}）—— 后端接口版本不匹配，请重启后端服务`,
    );
  }
  const str = (v: unknown, fallback = ''): string =>
    typeof v === 'string' ? v : fallback;
  return {
    id: r.id as CapabilityId,
    label: str(r.label, r.id),
    // 旧后端没有这个字段 → 退回简称(界面上仍是两字, 不会崩)。
    full_label: str(r.full_label, str(r.label, r.id)),
    desc: str(r.desc),
    datasets: r.datasets,
    default: str(r.default, DEFAULT_PROVIDER),
    usable: Boolean(r.usable),
    current: str(r.current, DEFAULT_PROVIDER),
    current_display: str(r.current_display, str(r.current, DEFAULT_PROVIDER)),
    effective: str(r.effective, DEFAULT_PROVIDER),
    effective_display: str(r.effective_display, str(r.effective, DEFAULT_PROVIDER)),
    candidates: Array.isArray(r.candidates) ? r.candidates : [],
    pending: Array.isArray(r.pending) ? r.pending : [],
  };
}

export const dataSourcesApi = {
  list: () => api.get<SourceListResponse>('/data-sources'),

  /** 能力矩阵 —— 归一后再交给调用方, 形状不对在这里就抛。 */
  capabilityMatrix: async (): Promise<CapabilityMatrix> =>
    normalizeMatrix(await api.get<unknown>('/data-sources/capability-matrix')),

  /** 整表写路由 —— body 的键是能力 id。 */
  setRoutes: (routes: RouteMap) => api.put<RouteMap>('/data-sources/routes', routes),

  /** 先探后存 —— 探测失败后端返回 400 `data_source.key_invalid`。 */
  saveKey: (name: string, apiKey: string) =>
    api.post<SaveKeyResponse>(`/data-sources/${name}/key`, { api_key: apiKey }),

  clearKey: (name: string) =>
    api.delete<ClearKeyResponse>(`/data-sources/${name}/key`),

  /** 试拉 —— 只读上游, 不写任何数据。 */
  test: (name: string, dataset: DatasetId, codes: string[] = []) =>
    api.post<TestResponse>(`/data-sources/${name}/test`, { dataset, codes }),

  reload: () => api.post<SourceListResponse>('/data-sources/reload'),
};
