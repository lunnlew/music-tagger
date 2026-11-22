import { Link } from "react-router-dom";
import { useLibrary } from "../../state/library";
import { t, useLang } from "../../i18n";
import type { ReactNode } from "react";

/** 智能列表筛选：全部/缺标签/未匹配/待确认/冲突/重复，都在曲库内原地筛选 */
export type SmartFilter = "all" | "missing" | "no_match" | "suggested" | "locked" | "duplicate";

function NavItem({
  icon,
  label,
  count,
  warn,
  active,
  onClick,
  to = "#",
}: {
  icon: ReactNode;
  label: string;
  count?: ReactNode;
  warn?: boolean;
  active?: boolean;
  onClick?: () => void;
  to?: string;
}) {
  const cls = `nav-item${active ? " active" : ""}${warn ? " warn" : ""}`;
  return (
    <Link
      className={cls}
      to={to}
      onClick={(e) => {
        if (onClick) {
          e.preventDefault();
          onClick();
        } else if (to === "#") {
          e.preventDefault();
        }
      }}
    >
      <svg
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth={1.8}
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        {icon}
      </svg>
      {label}
      {count !== undefined && <span className="count">{count}</span>}
    </Link>
  );
}

const Artist = ({ ch, name, n }: { ch: string; name: string; n: string }) => (
  <Link className="nav-item artist-item" to={`/library?artist=${encodeURIComponent(name)}`}>
    <span className="avatar">{ch}</span>
    {name}
    <span className="count">{n}</span>
  </Link>
);

export interface LibraryStats {
  total: number;
  missing: number;
  artists: { name: string; count: number }[];
}

/** 曲库左栏（对照 design/library.html 的 aside）：数字来自真实曲库统计。 */
export function Sidebar({
  stats,
  onFilter,
  onRecent,
  activeFilter,
  pendingSuggestions,
  noMatchCount,
  recentActive,
}: {
  stats?: LibraryStats;
  onFilter?: (f: SmartFilter) => void;
  onRecent?: () => void;
  activeFilter?: SmartFilter;
  pendingSuggestions?: number;
  noMatchCount?: number;
  recentActive?: boolean;
}) {
  const { current, switchTo, libraries } = useLibrary();
  const lang = useLang();
  const live = stats !== undefined;
  const artists = stats?.artists ?? [];
  return (
    <aside className="panel">
      <div className="side-scroll">
        <div className="side-title">{t("库", lang)}</div>
        {libraries.map((l) => (
          <NavItem
            key={l.id}
            active={current.id === l.id}
            onClick={() => switchTo(l.id)}
            icon={<><path d="M4 19V6a2 2 0 0 1 2-2h9l5 5v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2Z" /><path d="M8 13h8M8 17h5" /></>}
            label={l.name}
            count={l.offline ? t("离线") : l.count}
          />
        ))}
        {libraries.length === 0 && (
          <div className="side-note" style={{ margin: 8 }}>{t("还没有库，去设置里新建")}</div>
        )}

        <div className="side-divider" />

        <div className="side-title">{t("智能列表", lang)}</div>
        <NavItem icon={<path d="M4 6h16M4 12h16M4 18h10" />} label={t("全部曲目", lang)} count={live ? stats.total.toLocaleString() : "—"} active={activeFilter === "all" && !recentActive} onClick={() => onFilter?.("all")} />
        <NavItem icon={<><circle cx="12" cy="12" r="8" /><path d="M12 8v4l3 2" /></>} label={t("最近导入", lang)} count="—" active={recentActive} onClick={() => onRecent?.()} />
        <NavItem icon={<><circle cx="12" cy="12" r="8" /><path d="M9 9h.01M15 9h.01M9 15c1.2-1 4.8-1 6 0" /></>} label={t("未匹配", lang)} count={noMatchCount !== undefined ? noMatchCount.toLocaleString() : "—"} active={activeFilter === "no_match"} onClick={() => onFilter?.("no_match")} />
        <NavItem
          warn
          icon={<><path d="M12 3 2.5 20h19Z" /><path d="M12 9v5M12 17h.01" /></>}
          label={t("待确认", lang)}
          count={pendingSuggestions !== undefined ? pendingSuggestions.toLocaleString() : "—"}
          active={activeFilter === "suggested"}
          onClick={() => onFilter?.("suggested")}
        />
        <NavItem
          warn
          icon={<><path d="M8 3v6M16 3v6M5 9h14l-1.2 9.6A2 2 0 0 1 15.8 21H8.2a2 2 0 0 1-2-1.4Z" /></>}
          label={t("冲突", lang)}
          count="—"
          active={activeFilter === "locked"}
          onClick={() => onFilter?.("locked")}
        />
        <NavItem
          icon={<><rect x="8" y="8" width="12" height="12" rx="2" /><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2" /></>}
          label={t("重复", lang)}
          count="—"
          active={activeFilter === "duplicate"}
          onClick={() => onFilter?.("duplicate")}
        />

        <div className="side-divider" />

        <div className="side-title">
          {t("艺术家", lang)}
          <svg width={12} height={12} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2}>
            <path d="m6 9 6 6 6-6" />
          </svg>
        </div>
        {artists.slice(0, 5).map((a) => (
          <Artist key={a.name} ch={a.name.slice(0, 1).toUpperCase()} name={a.name} n={String(a.count)} />
        ))}

        <div className="side-divider" />

        <NavItem icon={<path d="M4 5h16M4 12h16M4 19h16" />} label={t("任务中心", lang)} count="—" to="/jobs" />
        <NavItem
          icon={<><path d="M3 12a9 9 0 1 0 3-6.7" /><path d="M3 5v5h5" /><path d="M12 8v4l3 2" /></>}
          label={t("历史版本", lang)}
          to="/history"
        />
        <NavItem
          icon={<><circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.9l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-2.9 1.2 2 2 0 1 1-4 0 1.7 1.7 0 0 0-2.9-1.2l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1A1.7 1.7 0 0 0 4.6 15a2 2 0 1 1 0-4 1.7 1.7 0 0 0 1.2-2.9l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 2.9-1.2 2 2 0 1 1 4 0 1.7 1.7 0 0 0 2.9 1.2l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0 1.2 2.9 2 2 0 1 1 0 4Z" /></>}
          label={t("设置", lang)}
          to="/settings"
        />
      </div>
    </aside>
  );
}