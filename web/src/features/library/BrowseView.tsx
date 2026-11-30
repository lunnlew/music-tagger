import type { Lang } from "../../i18n";
import { t } from "../../i18n";

/**
 * 曲库「浏览」三视图的卡片化渲染（对照 design/music-shelf-ui 的 artists / albums / folders）。
 *
 * 只渲染后端真实返回的字段：
 *   artists / albums: { name, count, scraped, coverage }
 *   folders:          { name, count }
 * 导航、搜索、点击后筛选曲目的行为都在 LibraryPage，这里只管长相。
 */
export type BrowseKind = "artists" | "albums" | "folders";

export interface BrowseItem {
  name: string;
  count: number;
  scraped?: number;
  coverage?: number;
}

const TONES = 6;

/** 由名字派生一个稳定的配色序号，避免每次渲染换色。 */
function toneOf(name: string): number {
  let h = 0;
  for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) | 0;
  return Math.abs(h) % TONES;
}

/** 中文取首字，拉丁文取首字母。 */
function initialOf(name: string): string {
  const first = Array.from(name.trim())[0] ?? "?";
  return first.toUpperCase();
}

function coverageOf(item: BrowseItem): number {
  const c = item.coverage;
  if (typeof c === "number" && Number.isFinite(c)) return Math.max(0, Math.min(1, c));
  if (typeof item.scraped === "number" && item.count > 0) {
    return Math.max(0, Math.min(1, item.scraped / item.count));
  }
  return 0;
}

export function BrowseView({
  kind,
  items,
  total,
  query,
  onQuery,
  onPick,
  lang,
}: {
  kind: BrowseKind;
  items: BrowseItem[];
  total: number;
  query: string;
  onQuery: (q: string) => void;
  onPick: (name: string) => void;
  lang: Lang;
}) {
  const placeholder =
    kind === "artists" ? t("搜索艺术家", lang) : kind === "albums" ? t("搜索专辑", lang) : t("搜索文件夹", lang);
  const empty =
    kind === "artists"
      ? t("没有匹配的艺术家", lang)
      : kind === "albums"
        ? t("没有匹配的专辑", lang)
        : t("没有匹配的文件夹", lang);
  const unit =
    kind === "artists" ? t("位艺术家", lang) : kind === "albums" ? t("张专辑", lang) : t("个文件夹", lang);
  const hint =
    kind === "artists"
      ? t("点一位艺术家看他的曲目", lang)
      : kind === "albums"
        ? t("点一张专辑看它的曲目", lang)
        : t("点一个文件夹看里面的曲目", lang);

  return (
    <div className={`browse-view browse-${kind}`}>
      <div className="bv-search">
        <svg viewBox="0 0 24 24" aria-hidden="true">
          <circle cx="11" cy="11" r="7" />
          <path d="m20 20-3.5-3.5" />
        </svg>
        <input type="search" value={query} onChange={(e) => onQuery(e.target.value)} placeholder={placeholder} aria-label={placeholder} />
      </div>

      <div className="bv-scroll">
        {items.length === 0 ? (
          <div className="bv-empty">{empty}</div>
        ) : kind === "folders" ? (
          <div className="bv-folder-table">
            {items.map((it) => (
              <button key={it.name || "__root__"} className="bv-folder-row" onClick={() => onPick(it.name)}>
                <svg className="bv-ficon" viewBox="0 0 24 24" aria-hidden="true">
                  <path d="M3 7h7l2 3h9v9a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" />
                </svg>
                <span className="bv-fname">{it.name || t("(根目录)", lang)}</span>
                <span className="bv-fcount num">
                  {it.count.toLocaleString()} {t("首", lang)}
                </span>
              </button>
            ))}
          </div>
        ) : (
          <div className="bv-grid">
            {items.map((it) => {
              const tone = `bv-tone-${toneOf(it.name)}`;
              const cov = Math.round(coverageOf(it) * 100);
              return (
                <button key={it.name} className="bv-card" onClick={() => onPick(it.name)}>
                  {kind === "artists" ? (
                    <span className={`bv-avatar ${tone}`}>{initialOf(it.name)}</span>
                  ) : (
                    <span className={`bv-cover ${tone}`}>
                      <span className="bv-cover-label">{it.name}</span>
                    </span>
                  )}
                  <span className="bv-name" title={it.name}>
                    {it.name}
                  </span>
                  <span className="bv-meta num">
                    {it.count.toLocaleString()} {t("首", lang)}
                    <span className="bv-dot">·</span>
                    {t("已匹配", lang)} {cov}%
                  </span>
                  <span className="bv-bar" aria-hidden="true">
                    <i style={{ width: `${cov}%` }} />
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </div>

      <div className="bv-foot">
        <span>
          {t("共", lang)} <b className="num">{total.toLocaleString()}</b> {unit}
        </span>
        <span className="bv-sep" />
        <span>{hint}</span>
      </div>
    </div>
  );
}
