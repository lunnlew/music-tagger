import { t } from "../i18n";
import { useLibrary } from "../state/library";

/** 离线横幅：当前库不可达时提示「只读，可浏览」；索引保留期。 */
export function OfflineBanner() {
  const { current } = useLibrary();
  if (!current.offline) return null;
  return (
    <div className="offline-banner" role="status">
      <svg width={14} height={14} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round">
        <path d="M12 8v5M12 17h.01" />
        <circle cx="12" cy="12" r="9" />
      </svg>
      <span>
        <b>{current.name}</b> 当前离线，只读浏览；{current.offlineNote ?? "索引暂时保留"}
      </span>
      <a className="link" href="/settings-library">
        
        {t("查看根目录")}
      </a>
    </div>
  );
}