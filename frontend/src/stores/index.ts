// Placeholder store. Issue #2 seeds this with auth/session state.

import { create } from 'zustand';

interface SessionState {
  userId: string | null;
  nickname: string | null;
  setSession: (userId: string, nickname: string) => void;
  clearSession: () => void;
}

export const useSessionStore = create<SessionState>((set) => ({
  userId: null,
  nickname: null,
  setSession: (userId, nickname) => set({ userId, nickname }),
  clearSession: () => set({ userId: null, nickname: null }),
}));
