/**
 * 「问 AI」的跨页附件 —— 个股详情页把这只票带去工作台。
 *
 * 走 URL 查询参数(`?attach=<json>`): 不引入全局状态, 刷新后仍在,
 * 也能直接分享链接。
 */

export interface StockAttachment {
  type: 'stock';
  /** 裸码(`300433`)—— 项目内部一律用裸码。 */
  code: string;
  /** 股票名称 —— 顺带带上, 目标页不用再查一次。 */
  name: string;
}

/** 解析 `?attach=` 里的个股附件 —— 坏数据一律当「没有附件」。 */
export function parseStockAttachment(raw: string | null): StockAttachment | null {
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as Partial<StockAttachment> | null;
    if (parsed && parsed.type === 'stock' && typeof parsed.code === 'string') {
      return {
        type: 'stock',
        code: parsed.code,
        name: typeof parsed.name === 'string' ? parsed.name : '',
      };
    }
  } catch {
    /* 不是 JSON —— 当没有附件 */
  }
  return null;
}

/** 个股附件 → URL 查询串。 */
export function stockAttachmentParam(attachment: StockAttachment): string {
  return encodeURIComponent(JSON.stringify(attachment));
}
