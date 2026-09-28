/**
 * Auth API — typed wrappers over the backend's unauthenticated endpoints.
 *
 * Issue #20. Every call is `anonymous: true` (no bearer token in scope).
 * The /auth/login response carries the access/refresh pair + the user
 * shape; the caller (LoginPage) is responsible for stuffing those into
 * the session store and navigating to `/`.
 *
 * Endpoint contracts (see SPEC §4.3 + backend `routes::auth`):
 *   POST /auth/verify-code        { email, purpose: "register" | "reset" }
 *                                  → { expires_in: 300 }
 *   POST /auth/register           { email, password, verification_code }
 *                                  → { user, access_token, refresh_token,
 *                                       access_expires_in, refresh_expires_in }
 *   POST /auth/login              { email, password, remember_me? }
 *                                  → same shape as register
 *   POST /auth/forgot-password    { email, verification_code, new_password }
 *                                  → 200 (empty body)
 *   POST /auth/refresh            { refresh_token } → new pair
 *   POST /auth/logout             { refresh_token } → 204
 */

import { api } from './client';

export type VerifyCodePurpose = 'register' | 'reset';

export interface VerifyCodeRequest {
  email: string;
  purpose: VerifyCodePurpose;
}
export interface VerifyCodeResponse {
  expires_in: number;
}

export interface AuthUser {
  id: string;
  email: string;
  nickname: string;
}

export interface AuthTokens {
  access_token: string;
  refresh_token: string;
  access_expires_in: number;
  refresh_expires_in: number;
}

export interface AuthResponse {
  user: AuthUser;
  access_token: string;
  refresh_token: string;
  access_expires_in: number;
  refresh_expires_in: number;
}

export interface LoginRequest {
  email: string;
  password: string;
  remember_me?: boolean;
}

export interface RegisterRequest {
  email: string;
  password: string;
  verification_code: string;
}

export interface ForgotPasswordRequest {
  email: string;
  verification_code: string;
  new_password: string;
}

export const authApi = {
  verifyCode: (body: VerifyCodeRequest) =>
    api.post<VerifyCodeResponse>('/auth/verify-code', body, { anonymous: true }),

  register: (body: RegisterRequest) =>
    api.post<AuthResponse>('/auth/register', body, { anonymous: true }),

  login: (body: LoginRequest) =>
    api.post<AuthResponse>('/auth/login', body, { anonymous: true }),

  forgotPassword: (body: ForgotPasswordRequest) =>
    api.post<void>('/auth/forgot-password', body, { anonymous: true }),

  refresh: (refresh_token: string) =>
    api.post<AuthTokens>('/auth/refresh', { refresh_token }, { anonymous: true }),

  logout: (refresh_token: string) =>
    api.post<void>('/auth/logout', { refresh_token }, { anonymous: true }),
};