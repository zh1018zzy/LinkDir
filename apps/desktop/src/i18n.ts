import en from "../../../locales/en.json";
import zhCN from "../../../locales/zh-CN.json";

export type Locale = "zh-CN" | "en";

type Dictionary = Record<string, string>;

const dictionaries: Record<Locale, Dictionary> = {
  "zh-CN": zhCN,
  en,
};

const storageKey = "linkdir.locale";
const legacyStorageKey = "linkdisk.locale";

let currentLocale: Locale = detectLocale();

export function getLocale(): Locale {
  return currentLocale;
}

export function detectLocale(): Locale {
  const saved = readSavedLocale();
  if (saved) return saved;
  const language = navigator.language.toLowerCase();
  return language.startsWith("zh") ? "zh-CN" : "en";
}

export function setLocale(locale: Locale) {
  currentLocale = locale;
  localStorage.setItem(storageKey, locale);
  document.documentElement.lang = locale;
}

export function t(key: string, vars: Record<string, string | number> = {}): string {
  const template =
    dictionaries[currentLocale][key] ?? dictionaries.en[key] ?? dictionaries["zh-CN"][key] ?? key;
  return template.replace(/\{(\w+)\}/g, (_, name: string) =>
    vars[name] === undefined ? `{${name}}` : String(vars[name]),
  );
}

export function translateBackend(raw: string): string {
  const text = raw.replace(/^Error:\s*/i, "").trim();
  return translateCode(text);
}

function translateCode(raw: string): string {
  const separator = raw.indexOf(":");
  const code = separator === -1 ? raw : raw.slice(0, separator);
  const detail = separator === -1 ? "" : raw.slice(separator + 1);
  const nestedDetail = detail ? translateCode(detail) : "";
  const vars = { detail: nestedDetail || detail };
  if (hasKey(`error.${code}`)) return t(`error.${code}`, vars);
  if (hasKey(`hint.${code}`)) return t(`hint.${code}`, vars);
  return raw;
}

export function translateHint(code: string): string {
  return hasKey(`hint.${code}`) ? t(`hint.${code}`) : translateBackend(code);
}

function hasKey(key: string): boolean {
  return Boolean(dictionaries[currentLocale][key] ?? dictionaries.en[key] ?? dictionaries["zh-CN"][key]);
}

function readSavedLocale(): Locale | null {
  const saved = localStorage.getItem(storageKey) ?? localStorage.getItem(legacyStorageKey);
  return saved === "zh-CN" || saved === "en" ? saved : null;
}
