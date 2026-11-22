import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { reviewApi } from "../../api/client";
import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const QUEUE: [string, string, string, string][] = [
  ["p1", "叶惠美", "11", "周杰伦 · 对齐不唯一"],
  ["p1", "寓言", "10", "王菲 · 多源分歧"],
  ["p2", "范特西", "10", "周杰伦 · 字段冲突 3 处"],
  ["p2", "In Rainbows", "10", "Radiohead · 年份冲突"],
  ["p3", "后青春期的诗", "12", "五月天 · 置信度 0.86"],
  ["p3", "怪我更爱我自己", "1", "陈奕迅 · 仅标题命中"],
  ["p4", "抽检样本", "12", "随机抽取 · 请确认无误"],
];

const DIFF: [string, string, string, string, boolean, string?][] = [
  ["标题", "晴天", "→", "晴天", true, "同名 3 个版本"],
  ["艺术家", "周杰伦", "=", "周杰伦", false],
  ["专辑", "叶惠美", "=", "叶惠美", false],
  ["轨号", "03", "=", "03", false],
  ["时长", "4:29", "→", "4:20", true, "差 9s"],
  ["年份", "2002", "→", "2003", true],
  ["流派", "—", "→", "华语流行", false],
  ["封面", "现有（500×500）", "→", "1200×1200", false],
];

const BARS: [string, number, number, boolean?][] = [
  ["标题", 94, 0.94],
  ["艺术家", 100, 1.0],
  ["时长", 62, 0.62, true],
  ["轨号", 90, 0.9],
  ["年份", 80, 0.8],
];

/** 人工复核（对照 design/review.html）。 */
export function ReviewPage() {
  const [idx, setIdx] = useState(0);
  const [last, setLast] = useState<string>("");
  const q = useQuery({ queryKey: ["review"], queryFn: reviewApi.get, retry: 1 });
  const open = q.data?.open ?? 0;
  const qc = useQueryClient();
  const liveItem = q.data?.items?.[Math.min(idx, Math.max((q.data?.items?.length ?? 1) - 1, 0))];

  /// 真实采纳/拒绝：live 模式下调用 /api/review/{id}/resolve 并刷新队列
  const act = (kind: "accept" | "reject" | "skip") => {
    if (!liveItem || kind === "skip") {
      setLast(kind === "accept" ? "已接受 · 生成一条版本记录" : kind === "reject" ? "已拒绝" : "已跳过");
      if (kind === "skip") setIdx((i) => Math.min(i + 1, Math.max((q.data?.items?.length ?? QUEUE.length) - 1, 0)));
      return;
    }
    const state = kind === "accept" ? "done" : "dismissed";
    void reviewApi
      .resolve(liveItem.id, state)
      .then(() => {
        setLast(kind === "accept" ? "已采纳（已写入评审结果）" : "已拒绝（已标记 dismissed）");
        void qc.invalidateQueries({ queryKey: ["review"] });
        setIdx(0);
      })
      .catch(() => setLast("操作失败：后端不可达或未登录"));
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const k = e.key.toLowerCase();
      if (k === "j") setIdx((i) => Math.min(i + 1, Math.max((q.data?.items?.length ?? QUEUE.length) - 1, 0)));
      else if (k === "k") setIdx((i) => Math.max(i - 1, 0));
      else if (k === "a") act("accept");
      else if (k === "r") act("reject");
      else if (k === "s") act("skip");
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const cur = QUEUE[idx];

  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="#/library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          曲库
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          复核队列
        </div>
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          {q.data ? `第 ${Math.min(idx + 1, QUEUE.length)} 张 / 待处理 ${open}` : "第 6 张 / 共 87"}
        </span>
        <div className="spacer" />
        <button className="btn btn-subtle hide-mobile" onClick={() => setIdx((i) => Math.max(i - 1, 0))}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          上一张
        </button>
        <button className="btn btn-ghost" onClick={() => act("skip")}>跳过</button>
        <button className="btn btn-ghost" onClick={() => setIdx((i) => Math.min(i + 1, Math.max((q.data?.items?.length ?? 1) - 1, 0)))}>
          下一个
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m10 6 6 6-6 6" />
          </svg>
        </button>
      </Appbar>

      <div className="mchips">
        <button className="chip active">全部 87</button>
        <button className="chip">冲突 12</button>
        <button className="chip">抽检 12</button>
      </div>

      <div className="shell shell-review">
        <aside className="panel">
          <div style={{ padding: "10px 12px 6px", display: "flex", gap: 6 }}>
            <button className="chip active">全部 87</button>
            <button className="chip">冲突 12</button>
            <button className="chip">抽检 12</button>
          </div>
          <div className="queue">
            {QUEUE.map(([sev, title, n, meta], i) => (
              <a
                className={`queue-item${i === idx ? " active" : ""}`}
                href="#/review"
                key={title}
                onClick={(e) => {
                  e.preventDefault();
                  setIdx(i);
                }}
              >
                <div className="q-top">
                  <span className={`q-sev ${sev}`} />
                  <span className="q-title">{title}</span>
                  <span className="q-count">{n}</span>
                </div>
                <div className="q-meta">{meta}</div>
              </a>
            ))}
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="review-head">
            <div className="cover">叶</div>
            <div style={{ flex: 1, minWidth: 0 }}>
              <h1>{cur[1]}</h1>
              <div className="meta">
                周杰伦 · 2003 · 11 首 · FLAC 16bit/44.1kHz ·{" "}
                <span style={{ color: "var(--muted)" }}>/music/周杰伦/叶惠美</span>
              </div>
              <div className="reason-row">
                <span className="reason hot">
                  <svg width={11} height={11} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2.4} strokeLinecap="round">
                    <path d="M12 8v5M12 17h.01" />
                    <circle cx="12" cy="12" r="9" />
                  </svg>
                  对齐不唯一
                </span>
                <span className="reason">第 3、7 轨时长差 9s</span>
                <span className="reason info">源：网易云 0.87</span>
                <span className="reason info">候选分差 0.04</span>
              </div>
            </div>
          </div>

          <div className="why">
            <b>为什么进队列：</b>这张专辑有 2 个候选的分差只有 0.04（MusicBrainz 0.91 / 网易云
            0.87），且第 3 轨《晴天》与第 7 轨《同一种调调》的时长与源相差 9 秒以上——更可能是「同名不同版本」，需要你确认用哪个
            release。
          </div>

          <div className="diff-table">
            <div className="dh">
              <span></span><span>字段</span><span>当前</span><span></span><span>建议</span>
            </div>
            {DIFF.map(([k, now, arrow, to, changed, badge]) => (
              <div className={`diff-row2${changed ? " changed" : ""}`} key={k}>
                <span>
                  <span className={`checkbox${k === "封面" ? "" : " on"}`} />
                </span>
                <span className="k">{k}</span>
                <span className="now">{now}</span>
                <span className="arrow">{arrow}</span>
                <span className="to">
                  {to}
                  {badge && <span className="badge-mini">{badge}</span>}
                </span>
              </div>
            ))}
          </div>

          <div className="keys">
            <span><kbd>J</kbd><kbd>K</kbd> 切换</span>
            <span><kbd>A</kbd> 接受整张</span>
            <span><kbd>R</kbd> 拒绝</span>
            <span><kbd>S</kbd> 跳过</span>
            <span><kbd>1</kbd><kbd>2</kbd><kbd>3</kbd> 换候选</span>
            <span><kbd>Z</kbd> 撤销</span>
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "12px 12px 6px" }}>打分构成</div>
          <div className="bars">
            {BARS.map(([label, w, v, low]) => (
              <div className={`bar-row${low ? " low" : ""}`} key={label}>
                <span className="lb">{label}</span>
                <span className="bar-track">
                  <i className="bar-fill" style={{ width: `${w}%` }} />
                </span>
                <span className="val">{v.toFixed(2)}</span>
              </div>
            ))}
          </div>

          <div className="section-title" style={{ margin: "0 12px 6px" }}>换候选</div>
          <div style={{ padding: "0 12px" }}>
            <div className="cand active">
              <span className="name">叶惠美 — 周杰伦</span>
              <span className="score">91</span>
              <span className="from">MusicBrainz · 2003 · 11 首</span>
            </div>
            <div className="cand">
              <span className="name">叶惠美 (2003)</span>
              <span className="score">87</span>
              <span className="from">网易云音乐 · 2 首时长差 9s</span>
            </div>
          </div>

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>这次操作的影响</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>影响曲目</span><b>11 首</b></div>
            <div className="kv"><span>字段变更</span><b>3 项 / 首</b></div>
            <div className="kv"><span>可回退</span><b>是</b></div>
          </div>

          <div className="actions panel-actions" style={{ padding: "0 12px" }}>
            <button className="btn btn-primary" onClick={() => act("accept")}>
              接受全部 11 首
            </button>
            <button className="btn btn-ghost" onClick={() => act("accept")}>只应用勾选项</button>
            <button className="btn btn-subtle" onClick={() => act("reject")}>忽略此类问题</button>
          </div>

          <div className="side-note" style={{ marginTop: 12 }}>
            接受后会生成一条版本记录，可随时在「历史」里回退。
          </div>
        </aside>
      </div>

      <div className="mbar">
        <button className="btn btn-ghost" onClick={() => act("skip")}>跳过</button>
        <button className="btn btn-ghost">勾选 6 项</button>
        <button className="btn btn-primary" onClick={() => act("accept")}>接受此条</button>
      </div>

      <Statusbar
        left={
          <>
            <span>
              队列 <b>87</b> 张待确认
            </span>
            <span className="sep" />
            <span>{last || "今日已处理 34 张 · 命中率 72%"}</span>
          </>
        }
        right={<a className="link" href="#/jobs">任务中心 →</a>}
      />
    </>
  );
}