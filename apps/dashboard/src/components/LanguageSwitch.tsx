import React from "react";
import { getLanguage, t, type Language } from "../i18n";

export function LanguageSwitch({ onChange, busy }: { onChange: (lang: Language) => void; busy?: boolean }) {
  return (
    <div className="language-switch" role="group" aria-label={t("界面与对话语言", "Display and conversation language")}>
      {(["zh", "en"] as const).map((language) => (
        <button key={language} type="button" lang={language} aria-pressed={getLanguage() === language}
          aria-label={language === "en" ? "English" : "中文"} disabled={busy}
          onClick={() => onChange(language)}>
          {language === "en" ? "EN" : "CN"}
        </button>
      ))}
    </div>
  );
}
