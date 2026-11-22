import { t } from "../i18n";
/** 品牌：logo + 音橱 + MUSIC SHELF（样式类照 design/）。 */
export function Brand() {
  return (
    <a className="brand" href="/library" style={{ textDecoration: "none", color: "var(--text)" }} >
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round">
        <path d="M9 17V5l10-2v12" />
        <circle cx="6.5" cy="17.5" r="2.5" />
        <circle cx="16.5" cy="15.5" r="2.5" />
      </svg>
      
      {t("音橱")} <small>MUSIC SHELF</small>
    </a>
  );
}