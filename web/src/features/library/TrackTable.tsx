import { memo, useCallback, useRef, useState } from "react";
import { useVirtualizer } from "@tanstack/react-virtual";
import {
  fmtDuration,
  mockTracks,
  STATUS_META,
  type MockTrack,
} from "./mockTracks";

const ROW_HEIGHT = 34;

interface RowProps {
  t: MockTrack;
  isSel: boolean;
  top: number;
  onToggle: (id: number) => void;
}

/** memo：滚动时只更新真正变化的行（T02 性能优化）。 */
const TrackRow = memo(function TrackRow({ t, isSel, top, onToggle }: RowProps) {
  const meta = STATUS_META[t.status];
  return (
    <div
      className={`row-grid trow${isSel ? " selected" : ""}`}
      style={{
        position: "absolute",
        top: 0,
        left: 0,
        width: "100%",
        height: ROW_HEIGHT,
        transform: `translateY(${top}px)`,
      }}
      onClick={() => onToggle(t.id)}
    >
      <span>
        <span className={`checkbox${isSel ? " on" : ""}`} />
      </span>
      <span className="num">{String(t.track).padStart(2, "0")}</span>
      <span className="title">{t.title}</span>
      <span className="muted">{t.artist}</span>
      <span className="muted">{t.album}</span>
      <span className="time">{fmtDuration(t.durationSec)}</span>
      <span>
        <span className={`badge ${meta.cls}`}>{meta.label}</span>
      </span>
      <span className="src">{t.source || "—"}</span>
    </div>
  );
});

interface Props {
  tracks?: MockTrack[];
}

/** T02 spike：5 万行虚拟表格。固定行高、只渲染视口 + overscan。 */
export function TrackTable({ tracks }: Props) {
  const data = useRef(tracks ?? mockTracks()).current;
  const parentRef = useRef<HTMLDivElement>(null);
  const [selected, setSelected] = useState<Set<number>>(
    () => new Set([0, 1, 2]),
  );

  const toggle = useCallback((id: number) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const virtualizer = useVirtualizer({
    count: data.length,
    getScrollElement: () => parentRef.current,
    estimateSize: () => ROW_HEIGHT,
    getItemKey: (i) => data[i].id,
    overscan: 4,
  });

  return (
    <>
      <div className="row-grid thead">
        <span>
          <span className="checkbox" />
        </span>
        <span className="col">#</span>
        <span className="col">标题</span>
        <span className="col">艺术家</span>
        <span className="col">专辑</span>
        <span className="col" style={{ textAlign: "right" }}>
          时长
        </span>
        <span className="col">状态</span>
        <span className="col">来源</span>
      </div>

      <div className="table-scroll" ref={parentRef}>
        <div
          style={{
            height: virtualizer.getTotalSize(),
            position: "relative",
            width: "100%",
          }}
        >
          {virtualizer.getVirtualItems().map((vi) => (
            <TrackRow
              key={vi.key}
              t={data[vi.index]}
              isSel={selected.has(data[vi.index].id)}
              top={vi.start}
              onToggle={toggle}
            />
          ))}
        </div>
      </div>
    </>
  );
}