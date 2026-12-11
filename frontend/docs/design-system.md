# Stock Pilot — Design System

> Source of truth: [`tasks/stock-pilot.pen`](../tasks/stock-pilot.pen) (v2.19, 18 frames, 33 variables).
> Codified into [`frontend/src/styles/tokens.css`](../src/styles/tokens.css) by `pnpm pen:sync`.

This page is the human-readable companion to the design tokens. Every
component should consume a token — never hard-code hex / px values.

---

## 1. Layered files

| Layer | File | Source | Edit policy |
| --- | --- | --- | --- |
| **Pen tokens** | `src/styles/_pen-tokens.css` | Generated from Pen | NEVER edit by hand; re-run `pnpm pen:sync` |
| **Hand-curated extensions** | `src/styles/tokens.css` | This repo | Edit freely; aliases, shadows, layout, motion |
| **Global resets** | `src/styles/globals.css` | This repo | Edit freely; base reset, body / button / link |
| **Fonts** | `src/styles/fonts.css` | This repo | Edit when adding WOFF2s |

The split keeps the Pen → CSS codification **idempotent** (re-runs
produce byte-identical output) while letting the rest of the codebase
extend the system without polluting the Pen source of truth.

---

## 2. Color — brand primary

| Token | Value | Use |
| --- | --- | --- |
| `--color-primary-50`  | `#e6f0ff` | Subtle backgrounds ( nav active, chip bg ) |
| `--color-primary-100` | `#c2daff` | Hover bg, focus-ring light |
| `--color-primary-300` | `#6fa8ff` | Secondary accent / link alt |
| `--color-primary-500` | `#1e5eff` | **Brand primary** — buttons, links |
| `--color-primary-600` | `#1849cc` | Button :hover |
| `--color-primary-700` | `#0f3a99` | Button :active |

## 3. Color — A-share (red up / green down)

SPEC §11.3 A6 makes these **authoritative**. The Pen file exports
`up` / `up-bg` / `down` / `down-bg`; the hand-curated layer adds
`--up` / `--down` / `--up-strong` / `--down-strong` aliases and the
saturated brand hex values.

| Token | Hex | Semantic |
| --- | --- | --- |
| `--up` / `--color-up`         | `#c8323a` / `#e54552` | Price went up (red) |
| `--up-bg` / `--color-up-bg`   | `#ffebed` | Soft red surface for "涨" |
| `--up-strong`                 | `#b8323d` | Saturated red (charts, headlines) |
| `--down` / `--color-down`     | `#117a3f` / `#1fa654` | Price went down (green) |
| `--down-bg` / `--color-down-bg` | `#e8f8ee` | Soft green surface for "跌" |
| `--down-strong`               | `#0d6635` | Saturated green |

> **Lint**: the codebase must never write `greenup`, `reddown`,
> `text-red-`, `text-green-` etc. — see [`tokens.test.ts`](../src/test/tokens.test.ts)
> for the contrast assertions and the A-share-color design rule.

## 4. Color — neutral ramp

| Token | Use |
| --- | --- |
| `--color-n-0`    | Pure white — surface bg |
| `--color-n-50`   | Body bg (`--body-bg`) |
| `--color-n-100`  | Subtle separators, hover bg |
| `--color-n-200`  | Disabled borders |
| `--color-n-300`  | Border (`--border-color`) |
| `--color-n-500`  | Muted text (`--body-text-muted`) |
| `--color-n-700`  | Body text (light surface) |
| `--color-n-900`  | Heading text (`--body-text`) |

## 5. Color — status

| Token | Hex | Use |
| --- | --- | --- |
| `--color-warning` / `--color-warning-bg` | `#f5a623` / `#fff4e0` | Toasts, attention |
| `--color-info` / `--color-info-bg`       | `#1e5eff` / `#e6f0ff` | Informational |
| `--color-danger` / `--color-danger-bg`   | `#d92d20` / `#fde9e7` | Errors, destructive |
| `--color-success`                        | `#1fa654` | Success / completed |

## 6. Aliases

| Alias | Resolves to |
| --- | --- |
| `--body-bg`          | `--color-n-50` |
| `--body-text`        | `--color-n-900` |
| `--body-text-muted`  | `--color-n-500` |
| `--border-color`     | `--color-n-300` |
| `--surface-bg`       | `--color-n-0` |

Use aliases in component CSS so a future theme tweak only touches
tokens.css, not every component.

## 7. Spacing (4-pt scale)

| Token | Value | Common use |
| --- | --- | --- |
| `--space-1`  | 4px | Inline gap |
| `--space-2`  | 8px | Form field gap |
| `--space-3`  | 12px | Card padding (compact) |
| `--space-4`  | 16px | Card padding (default) |
| `--space-6`  | 24px | Section padding |
| `--space-8`  | 32px | Top-bar / sidebar padding |
| `--space-12` | 48px | Hero / large gaps |

## 8. Radius

| Token | Value | Use |
| --- | --- | --- |
| `--radius-sm` | 4px | Pills, buttons |
| `--radius-md` | 8px | Cards |
| `--radius-lg` | 12px | Modals |
| `--radius-xl` | 16px | Hero surfaces |
| `--radius-pill` | 9999px | Chips, badges |

## 9. Shadow

`--shadow-xs` → `--shadow-xl` — 5-step elevation scale. Dark theme
(`[data-theme="dark"]`) overrides `--shadow-sm/md/lg` to use a deeper
rgba(0,0,0,...) palette so the shadows stay visible against the
darker surface.

## 10. Typography

```
--font-zh:    'Noto Sans SC', -apple-system, …, sans-serif;   (default)
--font-en:    'Inter', -apple-system, …, sans-serif;
--font-mono:  'JetBrains Mono', ui-monospace, …, monospace;
```

Size scale: `xs` 12 → `sm` 13 → `base` 14 → `md` 16 → `lg` 18 → `xl` 20
→ `2xl` 24 → `3xl` 30. Weights: `normal` / `medium` / `semibold` /
`bold`. Line-heights: `tight` 1.25 / `base` 1.5 / `loose` 1.75.

## 11. Layout

| Token | Value | Use |
| --- | --- | --- |
| `--shell-width`             | 220px | AppShell sidebar expanded |
| `--shell-width-collapsed`   | 60px  | AppShell sidebar collapsed |
| `--topbar-height`           | 56px  | Top bar height |
| `--content-max-width`       | 1440px | Inner page max width |
| `--min-supported-width`     | 720px  | ResolutionGate 硬地板(宽度) —— 再窄就真的没法用 |
| `--min-supported-height`    | 480px  | ResolutionGate 硬地板(高度) |
| `--design-baseline-width`   | 1280px | 设计基线(宽度) —— **不拦人**, 只写进提示文案 |
| `--design-baseline-height`  | 800px  | 设计基线(高度) |

## 12. Z-index scale

| Token | Value |
| --- | --- |
| `--z-base`     | 1 |
| `--z-dropdown` | 100 |
| `--z-sticky`   | 200 |
| `--z-overlay`  | 500 |
| `--z-modal`    | 1000 |
| `--z-toast`    | 2000 |

## 13. Motion

| Token | Value |
| --- | --- |
| `--motion-fast` | 120ms |
| `--motion-base` | 200ms |
| `--motion-slow` | 320ms |
| `--ease-standard` | `cubic-bezier(0.2, 0, 0, 1)` |

## 14. Themes

`[data-theme="dark"]` overrides the neutral ramp + the three colored
surface tints (`up-bg`, `down-bg`, `info-bg`, `warning-bg`,
`danger-bg`) to use rgba versions of the brand colors with 18%
alpha so the surfaces remain WCAG-AA compliant against the darker
background.

The `useTheme` hook (`src/hooks/useTheme.ts`) writes the active
theme to `<html data-theme>` and listens to
`prefers-color-scheme` only when the user picked `system`.

---

## 15. Pen → CSS sync

```bash
pnpm pen:sync           # write _pen-tokens.css from tasks/stock-pilot.pen
pnpm pen:check          # CI guard: exit 1 if drift detected
```

The script (`frontend/scripts/pen-sync.mjs`) is **dependency-free**
(plain Node ESM) and produces byte-identical output for the same Pen
input. When the Pen file changes:

1. Re-run `pnpm pen:sync` to regenerate `_pen-tokens.css`.
2. Review the diff — if a token renamed, search for usages and migrate.
3. Commit `tasks/stock-pilot.pen` + `_pen-tokens.css` together so the
   design and code stay in sync.

CI runs `pnpm pen:check` in the `lint` job to fail builds on drift.

---

## 16. Fonts (offline / China-access)

`src/styles/fonts.css` declares `@font-face` rules for:

- **Noto Sans SC** (Chinese, 100/300/400/500/700/900 weights) — woff2
  files live in `src/styles/fonts/`. Loaded via `font-display: swap`
  so first paint never blocks on font fetch.
- **Inter** (Latin, 400/500/600/700 weights) — same path.

When the WOFF2s aren't available (dev sandbox, no internet), the
system fallback chain (`-apple-system`, `PingFang SC`, `Microsoft
YaHei`, etc.) keeps the page readable.

The download / CDN URLs are documented in `fonts.css` comments but
no runtime fetch happens — the project ships the WOFF2s as part of
the bundle per SPEC §11.3 / AC §8.