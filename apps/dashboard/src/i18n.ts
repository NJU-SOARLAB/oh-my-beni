import { getDaemonBaseUrl } from "./daemonUrl";

export type Language = "zh" | "en";

export function languageStorageKey(): string {
  const base = getDaemonBaseUrl();
  return base ? `ohmybeni_language:${base}` : "ohmybeni_language";
}
let language: Language = "zh";
try {
  if (localStorage.getItem(languageStorageKey()) === "en") language = "en";
} catch {
  // Sandboxed browsers can still use the daemon's saved preference.
}

export function getLanguage(): Language {
  return language;
}

export function setLanguage(next: Language): void {
  language = next;
  document.documentElement.lang = next === "en" ? "en" : "zh-CN";
  try {
    localStorage.setItem(languageStorageKey(), next);
  } catch {
    // The daemon remains authoritative when browser storage is unavailable.
  }
}

export function t(zh: string, en: string): string {
  return language === "en" ? en : zh;
}

/** Numbered placeholders allow translations to reorder values without evaluating them twice. */
export function fmt(zh: string, en: string, ...values: unknown[]): string {
  return t(zh, en).replace(/\{(\d+)\}/g, (_, index: string) => String(values[Number(index)]));
}
