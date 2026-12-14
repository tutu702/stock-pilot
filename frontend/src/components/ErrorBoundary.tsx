/**
 * 全局错误边界 —— 渲染期抛错的最后一道兜底。
 *
 * 没有它的时候, React 渲染期抛错会**卸载整棵树**: 用户点一下某个 tab,
 * 页面就变成一片空白, 控制台里躺着一条 TypeError, 界面上什么都不剩。
 * 这里把「炸了」变成「看得见的提示 + 一个刷新按钮」。
 *
 * 只在根节点挂一个 —— 边界越细, 越容易把局部错误升级成整页重挂。
 */

import { Component, type ErrorInfo, type ReactNode } from 'react';

import styles from './ErrorBoundary.module.css';

interface Props {
  children: ReactNode;
}

interface State {
  error: Error | null;
}

export default class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    // 留痕到控制台 —— 界面上的提示是给人看的, 栈是给排查用的。
    console.error('[stock-pilot] render crashed:', error, info.componentStack);
  }

  private reset = () => this.setState({ error: null });

  render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    return (
      <div className={styles.wrap} data-testid="error-boundary">
        <div className={styles.card}>
          <h1 className={styles.title}>页面出错了</h1>
          <p className={styles.desc}>
            渲染时抛了一个异常, 界面没能画完。常见原因有两类: ①前端与后端的
            接口版本不一致(后端服务需要重启); ②缓存里的数据**形状**与代码期望的
            不一致(例如两个地方用了同一个缓存 key 却存了不同的结构)。
            点「刷新页面」会清掉本地缓存 —— 若是第二种, 刷新后多半就好了。
          </p>
          <pre className={styles.detail}>{error.message || String(error)}</pre>
          <div className={styles.actions}>
            <button type="button" className={styles.primary} onClick={this.reset}>
              重试
            </button>
            <button
              type="button"
              className={styles.ghost}
              onClick={() => window.location.reload()}
            >
              刷新页面
            </button>
          </div>
        </div>
      </div>
    );
  }
}
