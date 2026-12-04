/**
 * API error envelope — matches backend SPEC §4.1.
 *
 *   { code: "auth.token_expired",
 *     message: "...",
 *     details?: { field?: "..." } }
 */

export interface ApiErrorBody {
  code: string;
  message: string;
  details?: Record<string, string>;
}

/** Error type thrown by the API client. Carries the parsed envelope so
 *  callers can branch on `code` without re-parsing the response body. */
export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly details: Record<string, string> | undefined;

  constructor(status: number, body: ApiErrorBody) {
    super(body.message);
    this.name = 'ApiError';
    this.status = status;
    this.code = body.code;
    this.details = body.details;
  }
}

/** Try to parse the backend's error envelope; fall back to a synthetic
 *  `internal` code so the rest of the app always sees `code`.
 *
 *  `rawText` 是**原始响应体**。本项目的后端永远回 JSON 信封, 所以拿到
 *  非 JSON 的正文就说明**请求根本没到业务层** —— 反向代理(Vite / nginx)
 *  自己回了 `text/plain` 的 500。那段文字通常写着「代理到哪个地址失败了」
 *  (`socket hang up` / `ECONNREFUSED` / 超时), 是排查「后端挂了」的第一手
 *  线索 —— 别丢。 */
export function parseApiError(status: number, raw: unknown, rawText?: string): ApiError {
  if (
    raw &&
    typeof raw === 'object' &&
    'code' in raw &&
    typeof (raw as ApiErrorBody).code === 'string'
  ) {
    const body = raw as ApiErrorBody;
    return new ApiError(status, body);
  }
  const detail = (rawText ?? '').trim();
  return new ApiError(status, {
    code: 'internal',
    message: detail ? `HTTP ${status}: ${detail.slice(0, 300)}` : `HTTP ${status}`,
  });
}
