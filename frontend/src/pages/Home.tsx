/**
 * Home —— 工作台。
 *
 * 页头位置放两个场景（大盘复盘 / 个股分析），主区整页显示对应的功能视图：
 *   ┌──────────────────────────────────────────────────────────────┐
 *   │ HeaderBar: [大盘复盘][个股分析]   ·  主题/铃/关于            │
 *   ├──────────────────────────────────────────────────────────────┤
 *   │ 大盘复盘 · 2026-11-27 · 情绪 偏暖      [刷新] [配置] [生成复盘]  │
 *   │ [86 情绪温度] 上+3.73% 深+7.24% │ 涨跌 5138/170 │ 涨停416  │
 *   │ ✎ 可选:补充大盘复盘关注点,如「半导体板块持续性如何」         │
 *   │ 复盘报告              [复制][下载]  │ 历史复盘 (3)           │
 *   │ (报告正文)                          │ [86] 强势 2026-11-27  │
 *   └──────────────────────────────────────────────────────────────┘
 *
 * 报告正文是 SSE 流式 + 前端打字机实时出字，不读缓存。
 */

import { useEffect, useMemo, useState } from 'react';
import { useSearchParams } from 'react-router-dom';

import HeaderBar from '../components/HeaderBar';
import RecapView from '../components/home/RecapView';
import StockAnalysisView from '../components/home/StockAnalysisView';
import { parseStockAttachment } from '../lib/stockAttachment';
import styles from './Home.module.css';

type Scene = 'market' | 'stock';

const SCENES: { id: Scene; label: string }[] = [
  { id: 'market', label: '大盘复盘' },
  { id: 'stock', label: '个股分析' },
];

export default function HomePage() {
  const [params] = useSearchParams();
  // 「问 AI」带来的附件(`?attach=<json>`)—— 个股详情页点「问 AI」会跳到
  // 这里并带上这只票。
  const attach = useMemo(
    () => parseStockAttachment(params.get('attach')),
    [params],
  );
  const [scene, setScene] = useState<Scene>(attach ? 'stock' : 'market');

  // 附件变了(又点了一次「问 AI」)→ 跟着切到个股分析场景。
  useEffect(() => {
    if (attach) setScene('stock');
  }, [attach]);

  return (
    <div className={styles.page} data-testid="home-page">
      <HeaderBar
        title={
          <nav className={styles.sceneNav} aria-label="场景选择">
            {SCENES.map((s) => {
              const tabClass =
                s.id === scene
                  ? `${styles.sceneTab} ${styles.sceneTabActive}`
                  : styles.sceneTab;
              return (
                <button
                  key={s.id}
                  type="button"
                  className={tabClass}
                  aria-pressed={s.id === scene}
                  data-testid={`scene-tab-${s.id}`}
                  onClick={() => setScene(s.id)}
                >
                  {s.label}
                </button>
              );
            })}
          </nav>
        }
      />

      <div className={styles.main}>
        {scene === 'market' ? (
          <RecapView />
        ) : (
          <StockAnalysisView initial={attach} />
        )}
      </div>
    </div>
  );
}
