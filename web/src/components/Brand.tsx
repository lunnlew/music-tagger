import { t } from "../i18n";
import { Link } from "react-router-dom";
/** 品牌：logo + 音橱 + MUSIC SHELF（样式类照 design/）。 */
export function Brand() {
  return (
    // 用 <Link>：原生 <a href> 在桌面端（tauri:// 协议）会被当真实路径请求 → 400，
    // 点了页面闪一下但不跳转。
    <Link className="brand" to="/library" style={{ textDecoration: "none", color: "var(--color-text)" }}>
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round">
        <path d="M9 17V5l10-2v12" />
        <circle cx="6.5" cy="17.5" r="2.5" />
        <circle cx="16.5" cy="15.5" r="2.5" />
      </svg>

      {t("音橱")} <small>MUSIC SHELF</small>
    </Link>
  );
}
