export function formatName(name: string): string {
  const trimmed = name.replace(/\s+/g, " ").trim();
  return trimmed.length === 0 ? "guest" : trimmed;
}
