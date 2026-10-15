/**
 * Search box + group selector + sort + view-mode switcher + column-settings entry.
 * Container pushes callbacks: onSearchChange / onGroupChange / onSortChange /
 * onViewChange / onCustomize.
 */

import type { WatchlistGroup } from '../../api/watchlist';

export interface WatchlistToolbarProps {
  query: string;
  onQueryChange: (q: string) => void;
  selectedGroup: string;
  onGroupChange: (gid: string) => void;
  groups: WatchlistGroup[];
  sortKey: string;
  sortDir: 'asc' | 'desc';
  onSortChange: (key: string, dir: 'asc' | 'desc') => void;
  viewMode: 'table' | 'card' | 'groupCards' | 'groupStats';
  onViewChange: (mode: 'table' | 'card' | 'groupCards' | 'groupStats') => void;
  onOpenCustomizer: () => void;
  onOpenImport: () => void;
  onOpenGroupManager: () => void;
}

export function WatchlistToolbar(props: WatchlistToolbarProps) {
  return (
    <div className="watchlist-toolbar" data-testid="watchlist-toolbar">
      <input
        type="search"
        placeholder="搜索代码/名称"
        value={props.query}
        onChange={(e) => props.onQueryChange(e.target.value)}
        aria-label="搜索自选"
      />

      <select
        value={props.selectedGroup}
        onChange={(e) => props.onGroupChange(e.target.value)}
        aria-label="选择分组"
      >
        <option value="all">全部分组</option>
        <option value="ungrouped">未分组</option>
        {props.groups.map((g) => (
          <option key={g.id} value={g.id}>
            {g.name} ({g.count})
          </option>
        ))}
      </select>

      <select
        value={`${props.sortKey}:${props.sortDir}`}
        onChange={(e) => {
          const [key, dir] = e.target.value.split(':') as [string, 'asc' | 'desc'];
          props.onSortChange(key, dir);
        }}
        aria-label="排序"
      >
        <option value="rt_pct:desc">涨跌幅 ↓</option>
        <option value="rt_pct:asc">涨跌幅 ↑</option>
        <option value="added_at:desc">加入时间 ↓</option>
        <option value="added_at:asc">加入时间 ↑</option>
        <option value="code:asc">代码 A→Z</option>
        <option value="code:desc">代码 Z→A</option>
      </select>

      <div className="watchlist-view-toggle">
        <button
          type="button"
          aria-pressed={props.viewMode === 'table'}
          onClick={() => props.onViewChange('table')}
          title="表格"
        >
          ▦
        </button>
        <button
          type="button"
          aria-pressed={props.viewMode === 'card'}
          onClick={() => props.onViewChange('card')}
          title="卡片"
        >
          ▤
        </button>
        <button
          type="button"
          aria-pressed={props.viewMode === 'groupCards'}
          onClick={() => props.onViewChange('groupCards')}
          title="分组卡片"
        >
          ☰
        </button>
        <button
          type="button"
          aria-pressed={props.viewMode === 'groupStats'}
          onClick={() => props.onViewChange('groupStats')}
          title="分组统计"
        >
          ▮
        </button>
      </div>

      <button type="button" onClick={props.onOpenCustomizer}>
        列设置
      </button>
      <button type="button" onClick={props.onOpenImport}>
        批量导入
      </button>
      <button type="button" onClick={props.onOpenGroupManager}>
        管理分组
      </button>
    </div>
  );
}
