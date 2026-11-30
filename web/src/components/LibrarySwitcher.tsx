import { t } from "../i18n";
import { useEffect, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useLibrary } from "../state/library";


/**
 * 根目录的短显示（Q7：顶栏显示「库 › 根」）。
 * NAS（UNC）取到共享名（\\host\share —— 这是它唯一的身份）；
 * 本地路径取叶目录名（music），因为盘符人人相同、目录名才区分内容。
 * 完整路径放在 title 里备查。
 */
function shortRoot(path?: string): string {
  if (!path) return "";
  const p = path.replace(/[\\/]+$/, "");
  if (p.startsWith("\\\\")) {
    const parts = p.slice(2).split(/[\\/]/);
    return parts.length >= 2 ? `\\\\${parts[0]}\\${parts[1]}` : p;
  }
  const parts = p.split(/[\\/]/).filter(Boolean);
  return parts.length ? parts[parts.length - 1] : p;
}

/** 一个库在顶栏的副标题：根的短名（V1 一库一根；多根时标 +N） */
function rootLabel(roots: string[]): string {
  const first = shortRoot(roots[0]);
  if (!first) return "";
  return roots.length > 1 ? `${first} +${roots.length - 1}` : first;
}

/** 库切换器：appbar 里的 .lib-switch + 弹出菜单（设计 token 风格自建）。 */
export function LibrarySwitcher() {
  const { current, libraries, switchTo } = useLibrary();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener("mousedown", onDoc);
    return () => document.removeEventListener("mousedown", onDoc);
  }, [open]);

  return (
    <div className="lib-menu-wrap" ref={ref}>
      <button
        className="lib-switch"
        data-testid="library-switcher"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
      >
        <span className={`dot${current.offline ? " off" : ""}`} />
        {current.name}
        {rootLabel(current.roots) && (
          <>
            <span className="root-sep" aria-hidden="true">›</span>
            <span className="root" title={current.roots.join("\n")}>
              {rootLabel(current.roots)}
            </span>
          </>
        )}
        <span className="meta">{current.count}  {t("首")}</span>
        <svg width={12} height={12} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2}>
          <path d="m6 9 6 6 6-6" />
        </svg>
      </button>

      {open && (
        <div className="lib-menu" role="menu" data-testid="library-menu">
          {libraries.map((l) => (
            <button
              key={l.id}
              data-testid={`library-menu-item-${l.id}`}
              className={`lib-menu-item${l.id === current.id ? " on" : ""}`}
              onClick={() => {
                switchTo(l.id);
                setOpen(false);
              }}
            >
              <span className={`dot${l.offline ? " off" : ""}`} />
              <span className="nm">{l.name}</span>
              {rootLabel(l.roots) && (
                <span className="root" title={l.roots.join("\n")}>
                  {rootLabel(l.roots)}
                </span>
              )}
              <span className="ct">{l.count}</span>
              {l.offline && <span className="off">{t("离线")}</span>}
            </button>
          ))}
          <div className="lib-menu-foot">
            {/* 必须是 <Link>：原生 <a href> 会被 WebView 当真实路径请求，
                桌面端（tauri:// 资源协议）对 /settings-library 返回 400，
                表现为「点了页面闪一下、不跳转」。 */}
            <Link className="link" to="/settings-library" onClick={() => setOpen(false)}>
              {t("管理库与根目录 →")}
            </Link>
          </div>
        </div>
      )}
    </div>
  );
}