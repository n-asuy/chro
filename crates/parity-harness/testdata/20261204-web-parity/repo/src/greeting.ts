import { formatName } from "./format";

export function greet(name: string, locale: "en" | "ja"): string {
  const formatted = formatName(name);
  return locale === "ja" ? `こんにちは、${formatted}さん` : `Hello, ${formatted}`;
}
