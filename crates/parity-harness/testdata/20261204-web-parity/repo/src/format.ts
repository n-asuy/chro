export function formatName(name: string): string {
  const trimmed = name.trim();
  return trimmed.length === 0 ? "guest" : trimmed;
}
