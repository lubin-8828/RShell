export type Lang = "zh-CN" | "en-US";

export function normalizeLang(value: unknown): Lang {
  return value === "en-US" ? "en-US" : "zh-CN";
}

export function tr(lang: Lang, zh: string, en: string): string {
  return lang === "en-US" ? en : zh;
}

export const ENCODINGS = [
  "utf-8",
  "gbk",
  "gb2312",
  "gb18030",
  "big5",
  "shift_jis",
  "utf-16le",
];

export const CURSOR_STYLES = ["block", "underline", "bar"];
