import { Select } from "@uxmichael/glut";
import { LANGUAGES, setLanguage, useLanguage, useTexts, type Language } from "./i18n";

/** The logo and the name of the app in the header. */
export function Brand() {
  const t = useTexts();
  return (
    <>
      <img className="brand-mark" src="/app-icon.svg" alt="" width={28} height={28} />
      {t("brand")}
    </>
  );
}

export function LanguageSelect() {
  const t = useTexts();
  return (
    <Select
      quiet
      aria-label={t("language")}
      title={t("language")}
      value={useLanguage()}
      onChange={(event) => setLanguage(event.target.value as Language)}
    >
      {Object.entries(LANGUAGES).map(([id, name]) => (
        <option key={id} value={id}>
          {name}
        </option>
      ))}
    </Select>
  );
}
