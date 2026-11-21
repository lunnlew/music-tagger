import { useEffect, useRef } from "react";
import { TrackTable } from "./TrackTable";

/**
 * T02 spike 页面：只渲染表格面板，用于性能与视觉基线。
 * T35 会替换成完整三栏曲库（含详情与候选）。
 */
export function LibraryPage() {
  const benchRef = useRef(false);

  useEffect(() => {
    if (!new URLSearchParams(location.search).has("bench") || benchRef.current) return;
    benchRef.current = true;

    const scroller = document.querySelector<HTMLElement>(".table-scroll");
    if (!scroller) return;

    const frames: number[] = [];
    let last = performance.now();
    const start = last;
    const step = (now: number) => {
      frames.push(now - last);
      last = now;
      scroller.scrollTop += 40;
      if (now - start < 3000) requestAnimationFrame(step);
      else {
        const avg = frames.reduce((a, b) => a + b, 0) / frames.length;
        const max = Math.max(...frames);
        const bench = {
          frames: frames.length,
          avgMs: Number(avg.toFixed(2)),
          maxMs: Number(max.toFixed(2)),
          fps: Number((1000 / avg).toFixed(1)),
        };
        (window as unknown as { __BENCH?: typeof bench }).__BENCH = bench;
        console.table(bench);
      }
    };
    requestAnimationFrame(step);
  }, []);

  return (
    <main
      className="panel panel-solid"
      style={{ height: "100vh", display: "flex", flexDirection: "column" }}
    >
      <div className="table-head">
        <div>
          <h1>叶惠美</h1>
          <div className="sub">周杰伦 · 2003 · 11 首 · FLAC 16bit/44.1kHz</div>
        </div>
        <div className="filters">
          <button className="chip active">全部 11</button>
          <button className="chip">未匹配 4</button>
          <button className="chip">待确认 2</button>
        </div>
      </div>

      <TrackTable />

      <div className="table-foot">
        <span>
          共 <b style={{ color: "var(--text)" }}>50,000</b> 首
        </span>
        <span>2 首待确认 · 1 首写入失败</span>
        <span className="spacer" />
        <span>已选 3 首</span>
      </div>
    </main>
  );
}