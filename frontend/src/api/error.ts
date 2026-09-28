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
 *  `internal` code so the rest of the app always sees `code`. */
export function parseApiError(status: number, raw: unknown): ApiError {
  if (
    raw &&
    typeof raw === 'object' &&
    'code' in raw &&
    typeof (raw as ApiErrorBody).code === 'string'
  ) {
    const body = raw as ApiErrorBody;
    return new ApiError(status, body);
  }
  return new ApiError(status, {
    code: 'internal',
    message: `HTTP ${status}`,
  });
}