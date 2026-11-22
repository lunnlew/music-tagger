import { t } from "../i18n";
import { useEffect, useRef, useState } from "react";
import { useLibrary } from "../state/library";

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
      <button className="lib-switch" onClick={() => setOpen((v) => !v)} aria-expanded={open}>
        <span className={`dot${current.offline ? " off" : ""}`} />
        {current.name}
        <span className="meta">{current.count}  {t("首")}</span>
        <svg width={12} height={12} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2}>
          <path d="m6 9 6 6 6-6" />
        </svg>
      </button>

      {open && (
        <div className="lib-menu" role="menu">
          {libraries.map((l) => (
            <button
              key={l.id}
              className={`lib-menu-item${l.id === current.id ? " on" : ""}`}
              onClick={() => {
                switchTo(l.id);
                setOpen(false);
              }}
            >
              <span className={`dot${l.offline ? " off" : ""}`} />
              <span className="nm">{l.name}</span>
              <span className="ct">{l.count}</span>
              {l.offline && <span className="off">{t("离线")}</span>}
            </button>
          ))}
          <div className="lib-menu-foot">
            <a className="link" href="/settings-library">
              
              {t("管理库与根目录 →")}
            </a>
          </div>
        </div>
      )}
    </div>
  );
}