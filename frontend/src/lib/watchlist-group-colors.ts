/**
 * Watchlist group colour palette.
 *
 * A group stores its colour as a hex string (`watchlist_group.color`).
 * The picker offers a fixed palette of twelve swatches; each entry
 * carries the bright `hex` (dots / bars) plus a stable `id` that the
 * component CSS maps to a per-theme text colour.
 *
 * Groups created before the palette existed may carry an arbitrary hex;
 * `resolveGroupColor` returns `null` for those and the UI falls back to
 * the neutral body colour.
 */

export interface GroupColorOption {
  /** Stable id — also the `data-color` attribute used by the CSS. */
  id: string;
  /** Chinese label, shown as the swatch's tooltip. */
  label: string;
  /** Bright swatch colour — stored in the DB, used for dots and bars. */
  hex: string;
}

export const GROUP_COLORS: GroupColorOption[] = [
  { id: 'sky', label: '天蓝', hex: '#38bdf8' },
  { id: 'blue', label: '蓝色', hex: '#60a5fa' },
  { id: 'indigo', label: '靛蓝', hex: '#818cf8' },
  { id: 'violet', label: '紫色', hex: '#a78bfa' },
  { id: 'fuchsia', label: '品红', hex: '#d946ef' },
  { id: 'rose', label: '玫红', hex: '#fb7185' },
  { id: 'orange', label: '橙色', hex: '#fb923c' },
  { id: 'amber', label: '金色', hex: '#fbbf24' },
  { id: 'lime', label: '青柠', hex: '#a3e635' },
  { id: 'emerald', label: '绿色', hex: '#34d399' },
  { id: 'teal', label: '墨绿', hex: '#2dd4bf' },
  { id: 'cyan', label: '青色', hex: '#22d3ee' },
];

/** The colour a new group starts with. */
export const DEFAULT_GROUP_COLOR = GROUP_COLORS[0].hex;

/** Lookup from the stored hex to its palette entry. */
const BY_HEX = new Map(GROUP_COLORS.map((c) => [c.hex.toLowerCase(), c]));

/** Resolve a stored colour to its palette entry, or `null` if unknown. */
export function resolveGroupColor(hex?: string | null): GroupColorOption | null {
  if (!hex) return null;
  return BY_HEX.get(hex.trim().toLowerCase()) ?? null;
}

/** Normalise a colour for storage — always lowercase with a leading `#`. */
export function normalizeGroupColor(hex: string): string {
  const v = hex.trim().toLowerCase();
  return v.startsWith('#') ? v : `#${v}`;
}
