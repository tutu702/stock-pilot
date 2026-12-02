/**
 * About — Issue (placeholder).
 *
 * A minimal product-info page linked from the sidebar "关于" entry. Not
 * yet tied to a SPEC section; content stays short on purpose so we can
 * expand later (changelog, license, contact) without a rewrite.
 */

import styles from './About.module.css';

export default function AboutPage() {
  return (
    <section className={styles.page} data-testid="about-page">
      <header className={styles.header}>
        <h1 className={styles.title}>关于股小二</h1>
        <p className={styles.subtitle}>v0.2 · 个人的 A 股 AI 投研助手</p>
      </header>

      <article className={styles.body}>
        <p>
          股小二面向 A 股个人投资者，把行情、资讯、回测与 AI 复盘放在一个工作台里。
          后端使用 AKQuant 引擎做回测，前端按"输入即得"的方式呈现答案，所有数据可追溯到原始接口。
        </p>
        <p>
          本应用由你的账户绑定，所有会话与回测结果仅本人可见。AI 输出仅供参考，不构成投资建议。
        </p>
      </article>
    </section>
  );
}