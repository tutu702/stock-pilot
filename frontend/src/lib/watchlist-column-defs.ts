/**
 * Watchlist column registry.
 *
 * Every column the table can render is declared here once: its label,
 * the group it belongs to, where its value comes from and how it is
 * formatted. The column *customizer* panel and the table itself both
 * read this registry, so adding a column is a one-line change.
 *
 * Value resolution
 *   - `builtin` columns read a field off the enriched row, falling back
 *     to the daily-metrics map (RSI / momentum / signals / volume ratio
 *     live in the metrics payload).
 *   - `ext` columns read the flattened `ext__{configId}__{fieldName}`
 *     key the backend puts on the enriched row.
 */

export type ColumnSource =
  | { type: 'builtin'; field: string }
  | { type: 'ext'; configId: string; fieldName: string };

export interface ColumnConfig {
  id: string;
  source: ColumnSource;
  visible: boolean;
}

export interface ColumnDef {
  id: string;
  label: string;
  /** Group id — see `COLUMN_GROUPS`. */
  group: string;
  source: ColumnSource;
  /** Fixed columns always show and are not offered for customization. */
  fixed?: boolean;
  numeric?: boolean;
  /** Sort key — omitted for columns that cannot be sorted. */
  sortKey?: string;
  /** Grid track width — the table builds its grid from these. */
  width?: string;
  /** Value formatter. */
  fmt?:
    | 'price'
    | 'pct'
    | 'pct100'
    | 'ratio'
    | 'rsi'
    | 'limit'
    | 'signals'
    | 'date'
    | 'change';
}

export interface ColumnGroup {
  id: string;
  label: string;
  icon: string;
}

/** An ext-data table exposed as a group of columns. */
export interface ExtGroup {
  id: string;
  label: string;
  icon: string;
  fields: { name: string; label: string }[];
}

/** The always-present symbol column. */
export const SYMBOL_COLUMN: ColumnDef = {
  id: 'symbol',
  label: '代码/名称',
  group: 'fixed',
  source: { type: 'builtin', field: 'symbol' },
  fixed: true,
  sortKey: 'symbol',
};

/**
 * Builtin columns, grouped by business domain.
 *
 * Only columns the backend can actually supply are registered — a
 * column without a data source would always render an em-dash.
 */
export const BUILTIN_COLUMN_DEFS: ColumnDef[] = [
  // 价格
  { id: 'price', label: '现价', group: 'price', source: { type: 'builtin', field: 'rt_price' }, numeric: true, sortKey: 'price', fmt: 'price', width: 'minmax(72px, 0.7fr)' },
  { id: 'pct', label: '涨跌幅', group: 'price', source: { type: 'builtin', field: 'rt_pct' }, numeric: true, sortKey: 'pct', fmt: 'pct', width: 'minmax(82px, 0.8fr)' },
  { id: 'change', label: '涨跌额', group: 'price', source: { type: 'builtin', field: 'change' }, numeric: true, sortKey: 'change', fmt: 'change', width: 'minmax(82px, 0.8fr)' },
  { id: 'close', label: '昨收', group: 'price', source: { type: 'builtin', field: 'close' }, numeric: true, sortKey: 'close', fmt: 'price', width: 'minmax(72px, 0.7fr)' },

  // 成交
  { id: 'turnover', label: '换手率', group: 'trade', source: { type: 'builtin', field: 'turnover_pct' }, numeric: true, sortKey: 'turnover', fmt: 'pct100', width: 'minmax(82px, 0.8fr)' },
  { id: 'volume_ratio', label: '量比', group: 'trade', source: { type: 'builtin', field: 'volume_ratio' }, numeric: true, sortKey: 'volume_ratio', fmt: 'ratio', width: 'minmax(64px, 0.6fr)' },

  // 技术指标
  { id: 'rsi_14', label: 'RSI14', group: 'tech', source: { type: 'builtin', field: 'rsi_14' }, numeric: true, sortKey: 'rsi_14', fmt: 'rsi', width: 'minmax(72px, 0.7fr)' },

  // 动量
  { id: 'momentum_60d', label: '60D 动量', group: 'momentum', source: { type: 'builtin', field: 'momentum_60d' }, numeric: true, sortKey: 'momentum_60d', fmt: 'pct100', width: 'minmax(88px, 0.85fr)' },

  // 连板
  { id: 'limit_ups', label: '连板', group: 'limit', source: { type: 'builtin', field: 'consecutive_limit_ups' }, numeric: true, sortKey: 'limit_ups', fmt: 'limit', width: 'minmax(96px, 0.95fr)' },
  { id: 'limit_up_price', label: '涨停价', group: 'limit', source: { type: 'builtin', field: 'limit_up_price' }, numeric: true, sortKey: 'limit_up_price', fmt: 'price', width: 'minmax(80px, 0.75fr)' },

  // 信号
  { id: 'signals', label: '信号', group: 'signal', source: { type: 'builtin', field: 'signals' }, sortKey: 'signals', fmt: 'signals', width: 'minmax(96px, 0.95fr)' },

  // 自选
  { id: 'pct_since_added', label: '加入以来', group: 'watch', source: { type: 'builtin', field: 'pct_since_added' }, numeric: true, sortKey: 'pct_since_added', fmt: 'pct', width: 'minmax(88px, 0.85fr)' },
  { id: 'added_at', label: '加入日期', group: 'watch', source: { type: 'builtin', field: 'added_at' }, sortKey: 'added_at', fmt: 'date', width: 'minmax(96px, 0.9fr)' },
];

/** Builtin column groups, in display order. */
export const COLUMN_GROUPS: ColumnGroup[] = [
  { id: 'price', label: '价格', icon: '💰' },
  { id: 'watch', label: '自选', icon: '⭐' },
  { id: 'trade', label: '成交', icon: '📊' },
  { id: 'tech', label: '技术指标', icon: '🔺' },
  { id: 'momentum', label: '动量', icon: '🚀' },
  { id: 'limit', label: '连板', icon: '🔥' },
  { id: 'signal', label: '信号', icon: '💡' },
];

/**
 * Ext-data tables offered as column groups.
 *
 * The backend currently serves no ext data, so these columns render an
 * em-dash until the matching data source is wired up.
 */
export const EXT_GROUPS: ExtGroup[] = [
  {
    id: 'concept',
    label: '扩展概念',
    icon: '📁',
    fields: [
      { name: 'name', label: '概念名称' },
      { name: 'heat', label: '概念热度' },
      { name: 'pct', label: '概念涨跌幅' },
    ],
  },
  {
    id: 'industry',
    label: '扩展行业',
    icon: '📁',
    fields: [
      { name: 'name', label: '行业名称' },
      { name: 'pct', label: '行业涨跌幅' },
      { name: 'pe', label: '行业PE' },
    ],
  },
];

/** Id of an ext column: `ext:{configId}:{fieldName}`. */
export function extColumnId(configId: string, fieldName: string): string {
  return `ext:${configId}:${fieldName}`;
}

/** Build the `ColumnDef` of an ext column. */
export function extColumnDef(group: ExtGroup, fieldName: string): ColumnDef | null {
  const field = group.fields.find((f) => f.name === fieldName);
  if (!field) return null;
  return {
    id: extColumnId(group.id, fieldName),
    label: field.label,
    group: group.id,
    source: { type: 'ext', configId: group.id, fieldName },
    numeric: true,
  };
}

/** All ext column defs, flattened over the ext groups. */
export const EXT_COLUMN_DEFS: ColumnDef[] = EXT_GROUPS.flatMap((g) =>
  g.fields
    .map((f) => extColumnDef(g, f.name))
    .filter((d): d is ColumnDef => d !== null),
);

/** Lookup of every known column by id (builtin + ext). */
export const COLUMN_DEF_BY_ID: Map<string, ColumnDef> = new Map(
  [...BUILTIN_COLUMN_DEFS, ...EXT_COLUMN_DEFS].map((d) => [d.id, d]),
);

/**
 * Default column configuration.
 *
 * The visible ones come first, in table order; the hidden ones follow
 * (the panel lists every column, the table only renders the visible).
 */
export const DEFAULT_COLUMN_CONFIG: ColumnConfig[] = [
  { id: 'price', source: { type: 'builtin', field: 'rt_price' }, visible: true },
  { id: 'pct', source: { type: 'builtin', field: 'rt_pct' }, visible: true },
  { id: 'turnover', source: { type: 'builtin', field: 'turnover_pct' }, visible: true },
  { id: 'volume_ratio', source: { type: 'builtin', field: 'volume_ratio' }, visible: true },
  { id: 'rsi_14', source: { type: 'builtin', field: 'rsi_14' }, visible: true },
  { id: 'momentum_60d', source: { type: 'builtin', field: 'momentum_60d' }, visible: true },
  { id: 'limit_ups', source: { type: 'builtin', field: 'consecutive_limit_ups' }, visible: true },
  { id: 'signals', source: { type: 'builtin', field: 'signals' }, visible: true },

  { id: 'change', source: { type: 'builtin', field: 'change' }, visible: false },
  { id: 'close', source: { type: 'builtin', field: 'close' }, visible: false },
  { id: 'limit_up_price', source: { type: 'builtin', field: 'limit_up_price' }, visible: false },
  { id: 'pct_since_added', source: { type: 'builtin', field: 'pct_since_added' }, visible: false },
  { id: 'added_at', source: { type: 'builtin', field: 'added_at' }, visible: false },
];

/**
 * Resolve a column config into the ordered defs the table renders:
 * the fixed symbol column first, then the visible columns in config
 * order.
 */
export function resolveVisibleColumns(config: ColumnConfig[]): ColumnDef[] {
  const out: ColumnDef[] = [SYMBOL_COLUMN];
  for (const c of config) {
    if (!c.visible) continue;
    const def = COLUMN_DEF_BY_ID.get(c.id);
    if (!def) continue;
    out.push(def);
  }
  return out;
}

/**
 * Rebuild the config after a reorder of the visible columns.
 *
 * The visible ones keep the new relative order; the hidden ones keep
 * theirs and follow.
 */
export function reorderVisibleColumns(
  config: ColumnConfig[],
  visibleOrder: string[],
): ColumnConfig[] {
  const byId = new Map(config.map((c) => [c.id, c]));
  const visible = visibleOrder
    .map((id) => byId.get(id))
    .filter((c): c is ColumnConfig => !!c);
  const hidden = config.filter((c) => !c.visible);
  return [...visible, ...hidden];
}
