// The languages of the interface. The texts are in `locales/`; the English ones define the keys.
// Import from here, not from react-i18next, so that i18next is set up.
import i18next, { type ParseKeys } from "i18next";
import { initReactI18next, useTranslation } from "react-i18next";
import de from "./locales/de.json";
import en from "./locales/en.json";

declare module "i18next" {
  interface CustomTypeOptions {
    resources: { translation: typeof en };
  }
}

export type Key = ParseKeys;

/** Every language with its own name, so that everybody finds theirs. */
export const LANGUAGES = { en: "English", de: "Deutsch" } as const;
export type Language = keyof typeof LANGUAGES;
const STORED = "language";

function initialLanguage(): Language {
  for (const tag of [localStorage.getItem(STORED) ?? "", ...navigator.languages]) {
    const language = tag.toLowerCase().split("-")[0]!;
    if (Object.hasOwn(LANGUAGES, language)) return language as Language;
  }
  return "en";
}

void i18next.use(initReactI18next).init({
  resources: { en: { translation: en }, de: { translation: de } },
  lng: initialLanguage(),
  fallbackLng: "en",
  // The texts are part of the page, so they are there at once.
  initAsync: false,
  // React escapes what it shows.
  interpolation: { escapeValue: false },
});
document.documentElement.lang = i18next.language;

export const language = () => i18next.language as Language;

export function setLanguage(next: Language) {
  localStorage.setItem(STORED, next);
  document.documentElement.lang = next;
  void i18next.changeLanguage(next);
}

export const useTexts = () => useTranslation().t;
export const useLanguage = () => useTranslation().i18n.language as Language;

export const formatDate = (value: string) =>
  new Intl.DateTimeFormat(language(), { dateStyle: "medium", timeStyle: "short" }).format(new Date(value));

const UNITS = ["byte", "kilobyte", "megabyte"];

export function formatBytes(bytes: number): string {
  const step = bytes < 1000 ? 0 : bytes < 1_000_000 ? 1 : 2;
  const format = { style: "unit", unit: UNITS[step], maximumFractionDigits: step === 2 ? 1 : 0 } as const;
  return new Intl.NumberFormat(language(), format).format(bytes / 1000 ** step);
}
