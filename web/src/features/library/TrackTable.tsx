import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useMediaQuery } from "../../components/useMediaQuery";
import type { MockTrack, TrackStatus } from "./mockTracks";
import { coverApi } from "../../api/client";
import { t, useLang } from "../../i18n";
import { TERM_SUGGESTION_REVIEW } from "../../i18n/terms";
import { trackRowKeyAction } from "./trackRowKeys";
import { isLockedTrack } from "./lockMarks";


const STATUS_META: Record<TrackStatus, { cls: string; label: string }> = {
  matched: { cls: "ok", label: t("已匹配") },
  pending: { cls: "wait", label: t(TERM_SUGGESTION_REVIEW) },
  none: { cls: "none", label: t("未匹配") },
  failed: { cls: "fail", label: t("写入失败") },
};

/** 待写盘（ADR-0001）：接受过的值还没落进音频文件，库页要能看出来 */
const PENDING_WRITE_LABEL = t("待写盘");

function fmtDuration(sec: number) {
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${m}:${String(s).padStart(2, "0")}`;
}

interface RowProps {
  track: MockTrack;
  isSel: boolean;
  /** 这一首被业务锁/库级锁锁住（#971）：自动流程会跳过它 */
  locked?: boolean;
  top: number;
  height: number;
  flow?: boolean;
  onToggle: (id: number) => void;
  onOpen?: (id: number) => void;
}

const TrackRow = memo(function TrackRow({ track, isSel, locked, top, height, flow, onToggle, onOpen }: RowProps) {
  const lang = useLang();
  const meta = STATUS_META[track.status];
  const checked = isSel || Boolean(track.checked);

  // #487 验收 2：行本身是 Tab 焦点站。Enter 打开、Space 勾选，
  // 具体映射在 trackRowKeys.ts（有 small test 钉住）。preventDefault 是为了
  // 别让 Space 把列表滚走、Enter 触发表单默认行为。
  const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const action = trackRowKeyAction(e);
    if (action === "ignore") return;
    e.preventDefault();
    e.stopPropagation();
    if (action === "toggle") onToggle(track.id);
    else onOpen?.(track.id);
  };

  return (
    <div
      className={`row-grid trow${isSel ? " selected" : ""}`}
      data-testid="track-row"
      tabIndex={0}
      onKeyDown={onKeyDown}
      style={
        flow
          ? undefined
          : {
              position: "absolute",
              top: 0,
              left: 0,
              width: "100%",
              height: height,
              transform: `translateY(${top}px)`,
            }
      }
      onClick={() => onToggle(track.id)}
    >
      <span>
        <span
          className={`checkbox${checked ? " on" : ""}`}
          role="checkbox"
          aria-checked={checked}
          aria-label={`${t("选择")} ${track.title}`}
        />
      </span>
      <span
        className="title"
        onClick={(e) => {
          e.stopPropagation();
          onOpen?.(track.id);
        }}
        style={onOpen ? { cursor: "pointer", display: "flex", alignItems: "center", gap: 8 } : { display: "flex", alignItems: "center", gap: 8 }}
      >
        {/* 有封面显示缩略图，没有就用专辑首字占位（一眼看出哪些缺封面） */}
        <span className="row-cover" aria-hidden="true">
          {track.hasCover ? (
            <img
              src={coverApi.url(track.id, track.coverVer ?? 0)}
              alt=""
              loading="lazy"
              onError={(e) => {
                (e.currentTarget as HTMLImageElement).style.display = "none";
              }}
            />
          ) : (
            <span className="row-cover-none">{(track.album || track.title || "?").slice(0, 1)}</span>
          )}
        </span>
        <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{track.title}</span>
      </span>
      <span className="muted">{track.artist}</span>
      <span className="muted">{track.album || "—"}</span>
      <span className="time">{fmtDuration(track.durationSec)}</span>
      <span>
        <span className={`badge ${meta.cls}`}>{meta.label}</span>
        {track.pendingWrite && (
          <span className="badge wait" style={{ marginLeft: 4 }} title={PENDING_WRITE_LABEL}>
            {PENDING_WRITE_LABEL}
          </span>
        )}
        {locked && (
          <span
            className="badge"
            style={{ marginLeft: 4 }}
            title={t("已锁定 · 自动流程将跳过这首", lang)}
            data-testid="track-locked"
          >
            {t("已锁定", lang)}
          </span>
        )}
      </span>
      <span className="row-file mono">{track.file || "—"}</span>
    </div>
  );
});

interface Props {
  tracks?: MockTrack[];
  onOpen?: (id: number) => void;
  /** 受控勾选；不传则组件内部自管 */
  selected?: Set<number>;
  onSelectionChange?: (next: Set<number> | ((prev: Set<number>) => Set<number>)) => void;
  /** 当前排序字段与方向 */
  sortKey?: string | null;
  sortDir?: "asc" | "desc";
  onSort?: (key: string) => void;
  /** #971：被 track / field 作用域锁住的曲目 id；不传 = 不标 */
  lockedIds?: ReadonlySet<number>;
  /** #971：整库锁（scope=library）⇒ 每一行都标 */
  libraryLocked?: boolean;
}

/**
 * 曲库表格：桌面 ≥900px 用虚拟滚动（5 万行 60fps）；
 * ≤900px 按设计 responsive.css 切成双行卡片，必须流式渲染（卡片高度 auto）。
 */
export function TrackTable({ tracks, onOpen, selected: selProp, onSelectionChange, sortKey, sortDir = "asc", onSort, lockedIds, libraryLocked }: Props) {
  const lang = useLang();
  const data = tracks ?? [];
  const parentRef = useRef<HTMLDivElement>(null);
  const [rowH, setRowH] = useState(34);
  const [innerSel, setInnerSel] = useState<Set<number>>(() => new Set());
  const selected = selProp ?? innerSel;
  const setSelected = onSelectionChange ?? setInnerSel;
  const isNarrow = useMediaQuery("(max-width: 900px)");
  const virtualizer = useVirtualizer({
    count: data.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => rowH,
    getItemKey: (i) => data[i].id,
    overscan: 4,
  });

  useEffect(() => {
    const measure = () => {
      const el = parentRef.current?.querySelector<HTMLElement>(".trow");
      if (el) setRowH(Math.round(el.getBoundingClientRect().height) || 34);
    };
    measure();
    window.addEventListener("resize", measure);
    return () => window.removeEventListener("resize", measure);
  }, []);

  const toggle = useCallback(
    (id: number) => {
      setSelected((prev) => {
        const next = new Set(prev);
        if (next.has(id)) next.delete(id);
        else next.add(id);
        return next;
      });
    },
    [setSelected],
  );

  const allIds = useMemo(() => data.map((d) => d.id), [data]);
  const allOn = allIds.length > 0 && allIds.every((id) => selected.has(id));
  const toggleAll = useCallback(() => {
    setSelected((prev) => {
      const on = allIds.length > 0 && allIds.every((id) => prev.has(id));
      return on ? new Set<number>() : new Set(allIds);
    });
  }, [allIds, setSelected]);

  return (
    <>
      <div className="row-grid thead">
        <span>
          <button
            className="checkbox-btn"
            data-testid="select-all"
            role="checkbox"
            aria-checked={allOn}
            aria-label={allOn ? "取消全选" : "全选当前列表"}
            title={allOn ? "取消全选" : "全选当前列表"}
            onClick={toggleAll}
          >
            <span className={`checkbox${allOn ? " on" : ""}`} />
          </button>
        </span>
        {([
          ["title", t("标题", lang)],
          ["artist", t("艺术家", lang)],
          ["album", t("专辑", lang)],
          ["duration", t("时长", lang)],
        ] as const).map(([key, label]) => (
          <span className="col" key={key}>
            <button
              className={`th-sort${sortKey === key ? " on" : ""}`}
              onClick={() => onSort?.(key)}
            >
              {label}
              <span className="th-arrow">{sortKey === key ? (sortDir === "asc" ? "↑" : "↓") : ""}</span>
            </button>
          </span>
        ))}
        <span className="col">{t("状态", lang)}</span>
        <span className="col">{t("文件名", lang)}</span>
      </div>

      <div className="table-scroll" ref={parentRef}>
        {isNarrow ? (
          <div style={{ width: "100%" }}>
            {data.map((track) => (
              <TrackRow
                key={track.id}
                track={track}
                isSel={selected.has(track.id)}
                locked={isLockedTrack(track.id, lockedIds, libraryLocked)}
                top={0}
                height={rowH}
                flow
                onToggle={toggle}
                onOpen={onOpen}
              />
            ))}
          </div>
        ) : (
          <div style={{ height: virtualizer.getTotalSize(), position: "relative", width: "100%" }}>
            {virtualizer.getVirtualItems().map((vi) => (
              <TrackRow
                key={vi.key}
                track={data[vi.index]}
                isSel={selected.has(data[vi.index].id)}
                locked={isLockedTrack(data[vi.index].id, lockedIds, libraryLocked)}
                top={vi.start}
                height={rowH}
                onToggle={toggle}
                onOpen={onOpen}
              />
            ))}
          </div>
        )}
      </div>
    </>
  );
}
