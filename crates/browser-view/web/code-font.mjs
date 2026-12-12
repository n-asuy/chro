export const DEFAULT_CODE_FONT_FAMILY =
  'ui-monospace, "SF Mono", Menlo, Monaco, Consolas, monospace';

const GENERIC_FAMILIES = new Set([
  "monospace",
  "ui-monospace",
  "sans-serif",
  "ui-sans-serif",
  "serif",
  "ui-serif",
  "system-ui",
  "cursive",
  "fantasy",
  "math",
  "fangsong",
]);

const CSS_WIDE_KEYWORDS = new Set([
  "inherit",
  "initial",
  "unset",
  "revert",
  "revert-layer",
]);

function formatFamilyToken(raw) {
  let token = raw.trim();
  if (!token || /[;{}\r\n]/.test(token)) return null;
  if (
    (token.startsWith('"') && token.endsWith('"') && token.length >= 2) ||
    (token.startsWith("'") && token.endsWith("'") && token.length >= 2)
  ) {
    token = token.slice(1, -1).trim();
    if (!token || /[;{}\r\n]/.test(token)) return null;
    return `"${token.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
  }
  const lower = token.toLowerCase();
  if (CSS_WIDE_KEYWORDS.has(lower)) return null;
  if (GENERIC_FAMILIES.has(lower)) return lower;
  return `"${token.replace(/\\/g, "\\\\").replace(/"/g, '\\"')}"`;
}

/**
 * Build a CSS `font-family` stack for code editors that always ends with the
 * platform monospace fallback chain. Without the trailing monospace stack,
 * an unknown or WebKit-blocked single family name (e.g. `"SF Mono"` or a stale
 * `editor.font_family` setting) causes WebKit/WKWebView to fall back to its
 * default serif/Mincho font instead of monospace.
 */
export function resolveCodeFontFamily(configured) {
  if (typeof configured !== "string") return DEFAULT_CODE_FONT_FAMILY;
  const families = configured
    .split(",")
    .map(formatFamilyToken)
    .filter((family) => family !== null);
  if (families.length === 0) return DEFAULT_CODE_FONT_FAMILY;
  return `${families.join(", ")}, ${DEFAULT_CODE_FONT_FAMILY}`;
}
