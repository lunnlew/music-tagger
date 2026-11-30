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

/** 一种浏览视角的数据：条目列表 + 总数。 */
export interface BrowseData {
  items: BrowseItem[];
  total: number;
}

/** 一种浏览视角的全部文案。 */
export interface BrowseCopy {
  /** 视图标题（按艺术家浏览…），渲染在浏览视图上方。 */
  title: string;
  /** 搜索框占位符。 */
  placeholder: string;
  /** 空列表提示。 */
  empty: string;
  /** 底部计数的单位（位艺术家…）。 */
  unit: string;
  /** 底部操作提示。 */
  hint: string;
}

/**
 * 每种浏览视角的文案配置表：加一种视角只改这一张表。
 *
 * （原先 placeholder / empty / unit / hint 是四组并行的嵌套三元分派，
 *   每加一种视角要改四处；标题在 LibraryPage 里还有第五处。）
 * t() 的 key 仍是中文原文，英文词典照旧覆盖。
 */
export function browseCopy(kind: BrowseKind, lang: Lang): BrowseCopy {
  const table: Record<BrowseKind, BrowseCopy> = {
    artists: {
      title: t("按艺术家浏览", lang),
      placeholder: t("搜索艺术家", lang),
      empty: t("没有匹配的艺术家", lang),
      unit: t("位艺术家", lang),
      hint: t("点一位艺术家看他的曲目", lang),
    },
    albums: {
      title: t("按专辑浏览", lang),
      placeholder: t("搜索专辑", lang),
      empty: t("没有匹配的专辑", lang),
      unit: t("张专辑", lang),
      hint: t("点一张专辑看它的曲目", lang),
    },
    folders: {
      title: t("按文件夹浏览", lang),
      placeholder: t("搜索文件夹", lang),
      empty: t("没有匹配的文件夹", lang),
      unit: t("个文件夹", lang),
      hint: t("点一个文件夹看里面的曲目", lang),
    },
  };
  return table[kind];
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
  const copy = browseCopy(kind, lang);

  /**
   * 列表区：空列表 / 文件夹行 / 卡片网格。
   * （原先是一条嵌套三元分派：items.length === 0 ? … : kind === "folders" ? … : …）
   */
  function renderList() {
    if (items.length === 0) return <div className="bv-empty">{copy.empty}</div>;
    if (kind === "folders") {
      return (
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
      );
    }
    return (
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
    );
  }

  return (
    <div className={`browse-view browse-${kind}`}>
      <div className="bv-search">
        <svg viewBox="0 0 24 24" aria-hidden="true">
          <circle cx="11" cy="11" r="7" />
          <path d="m20 20-3.5-3.5" />
        </svg>
        <input type="search" value={query} onChange={(e) => onQuery(e.target.value)} placeholder={copy.placeholder} aria-label={copy.placeholder} />
      </div>

      <div className="bv-scroll">{renderList()}</div>

      <div className="bv-foot">
        <span>
          {t("共", lang)} <b className="num">{total.toLocaleString()}</b> {copy.unit}
        </span>
        <span className="bv-sep" />
        <span>{copy.hint}</span>
      </div>
    </div>
  );
}
