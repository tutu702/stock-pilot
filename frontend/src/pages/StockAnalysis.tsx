/**
 * AI 个股分析 —— 独立页外壳。
 *
 * 能力本体在 `components/home/StockAnalysisView.tsx`（首页工作台用的是同一份），
 * 这里只负责页面标题与留白。
 */

import StockAnalysisView from '../components/home/StockAnalysisView';
import styles from './StockAnalysis.module.css';

export default function StockAnalysisPage() {
  return (
    <div className={styles.page}>
      <StockAnalysisView />
    </div>
  );
}
