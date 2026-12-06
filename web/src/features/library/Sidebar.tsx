import { Link } from "react-router-dom";
import { useLibrary } from "../../state/library";
import { t, useLang, type Lang } from "../../i18n";
import { TERM_SUGGESTION_REVIEW } from "../../i18n/terms";
import type { ReactNode } from "react";

/** 智能列表筛选：全部/缺标签/未匹配/待复核/冲突/重复/待写盘，都在曲库内原地筛选 */
export type SmartFilter = "all" | "missing" | "no_match" | "suggested" | "locked" | "duplicate" | "no_cover" | "pending_write";

/** 曲目表空态（#480）：区分「库是空的」与「当前筛选/搜索 0 命中」。 */
export type TracksEmptyKind = "no-library" | "no-match" | "task";

export interface TracksEmptyCopy {
  kind: TracksEmptyKind;
  text: string;
  /** 是否给「清除筛选」按钮 */
  showClear: boolean;
}

/**
 * 决定曲目表在 total===0 时该显示哪种空态：
 * - 库内根本没有曲目 → no-library（引导添加根目录）
 * - 有曲目、但当前筛选/搜索 0 命中 → no-match（提示清除筛选，避免误以为库丢了）
 * - 待写盘写完 → task（任务语境，不吓人）
 * total>0 时不显示空态，返回 null。
 */
export function tracksEmptyCopy(
  args: { total: number; libraryTotal: number; filter: SmartFilter },
  lang: Lang,
): TracksEmptyCopy | null {
  if (args.total > 0) return null;
  if (args.libraryTotal <= 0) {
    return {
      kind: "no-library",
      text: t("这个库还没有曲目。给它添加根目录并扫描后，曲目会出现在这里。", lang),
      showClear: false,
    };
  }
  if (args.filter === "pending_write") {
    return { kind: "task", text: t("没有待写盘的曲目", lang), showClear: true };
  }
  return { kind: "no-match", text: t("没有符合当前筛选的曲目", lang), showClear: true };
}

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


export interface LibraryStats {
  total: number;
  missing: number;
}

/** 曲库左栏（对照 design/library.html 的 aside）：数字来自真实曲库统计。 */
export function Sidebar({
  stats,
  onFilter,
  onRecent,
  activeFilter,
  pendingSuggestions,
  noMatchCount,
  noCoverCount,
  lockedCount,
  recentActive,
}: {
  stats?: LibraryStats;
  onFilter?: (f: SmartFilter) => void;
  onRecent?: () => void;
  activeFilter?: SmartFilter;
  pendingSuggestions?: number;
  noMatchCount?: number;
  noCoverCount?: number;
  lockedCount?: number;
  recentActive?: boolean;
}) {
  const { current, switchTo, libraries } = useLibrary();
  const lang = useLang();
  const live = stats !== undefined;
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
          icon={<><rect x="3" y="4" width="18" height="16" rx="2" /><path d="m3 16 5-5 4 4 3-3 6 6" /><circle cx="9" cy="9" r="1.4" /></>}
          label={t("缺封面", lang)}
          count={noCoverCount !== undefined ? noCoverCount.toLocaleString() : "—"}
          active={activeFilter === "no_cover"}
          onClick={() => onFilter?.("no_cover")}
        />
        <NavItem
          warn
          icon={<><path d="M12 3 2.5 20h19Z" /><path d="M12 9v5M12 17h.01" /></>}
          label={t(TERM_SUGGESTION_REVIEW, lang)}
          count={pendingSuggestions !== undefined ? pendingSuggestions.toLocaleString() : "—"}
          active={activeFilter === "suggested"}
          onClick={() => onFilter?.("suggested")}
        />
        <NavItem
          icon={<><rect x="5" y="11" width="14" height="10" rx="2" /><path d="M8 11V7a4 4 0 0 1 8 0v4" /></>}
          label={t("已锁定", lang)}
          count={lockedCount !== undefined ? lockedCount.toLocaleString() : "—"}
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