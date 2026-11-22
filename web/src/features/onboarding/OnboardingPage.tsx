import { useState } from "react";
import { ApiError, automationApi, librariesApi, scanApi } from "../../api/client";
import { Link, useNavigate } from "react-router-dom";
import { Appbar } from "../../components/Appbar";

/** 添加音乐库（对照 design/onboarding.html）。 */
export function OnboardingPage() {
  const nav = useNavigate();
  const [dir, setDir] = useState("D:\\Music");
  const [name, setName] = useState("主库");
  const [mode, setMode] = useState<"watch" | "timer" | "manual">("watch");
  const [level, setLevel] = useState<"safe" | "std" | "bold">("std");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const start = async () => {
    setBusy(true);
    setErr(null);
    try {
      const lib = await librariesApi.create(name, dir);
      await scanApi.run({ library_id: lib.id });
      await automationApi.setLevel(level === "safe" ? 0 : level === "std" ? 1 : 2).catch(() => {});
      localStorage.setItem("mt.library", String(lib.id));
      nav("/library", { replace: true });
    } catch (e) {
      setErr(e instanceof ApiError ? `建库/扫描失败：HTTP ${e.status}` : "建库失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <Appbar>
        <Link className="btn btn-subtle" to="/library" style={{ textDecoration: "none" }}>
          跳过，先看看 →
        </Link>
      </Appbar>

      <div className="onboard">
        <div className="panel onboard-card">
          <div className="ob-left">
            <div className="steps">
              <span className="step on">
                <b>1</b>选择目录
              </span>
              <span className="step-sep" />
              <span className="step">
                <b>2</b>扫描
              </span>
              <span className="step-sep" />
              <span className="step">
                <b>3</b>复核
              </span>
            </div>

            <h1 className="ob-title">
              先告诉音橱，
              <br />
              你的音乐放在哪。
            </h1>
            <p className="ob-sub">只读取这个目录，不会碰别的地方。之后所有改动都能回退。</p>

            <div className="field-row">
              <label className="field-label">音乐目录</label>
              <div className="field">
                <svg
                  width={15}
                  height={15}
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth={1.8}
                  strokeLinecap="round"
                >
                  <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z" />
                </svg>
                <input value={dir} aria-label="音乐目录" onChange={(e) => setDir(e.target.value)} />
                <button
                  className="btn btn-ghost"
                  onClick={() => setErr("浏览器内无法打开本机目录选择器：请直接输入绝对路径（桌面端才支持浏览目录）。")}
                >
                  浏览…
                </button>
              </div>
            </div>

            <div className="field-row">
              <label className="field-label">库名称</label>
              <div className="field">
                <input value={name} aria-label="库名称" onChange={(e) => setName(e.target.value)} />
              </div>
            </div>

            <div className="field-row">
              <label className="field-label">扫描方式</label>
              <div className="radio-cards">
                <div className={`rcard${mode === "watch" ? " on" : ""}`} onClick={() => setMode("watch")}>
                  <b>监听</b>
                  <span>新文件出现自动入库</span>
                </div>
                <div className={`rcard${mode === "timer" ? " on" : ""}`} onClick={() => setMode("timer")}>
                  <b>定时</b>
                  <span>每 6 小时扫一次</span>
                </div>
                <div className={`rcard${mode === "manual" ? " on" : ""}`} onClick={() => setMode("manual")}>
                  <b>手动</b>
                  <span>点了才扫</span>
                </div>
              </div>
            </div>

            <div className="field-row" style={{ marginBottom: 20 }}>
              <label className="field-label">第一次刮削的力度</label>
              <div className="seg">
                <button className={level === "safe" ? "on" : ""} onClick={() => setLevel("safe")}>
                  保守 · 只建议
                </button>
                <button className={level === "std" ? "on" : ""} onClick={() => setLevel("std")}>
                  标准 · 只补空
                </button>
                <button className={level === "bold" ? "on" : ""} onClick={() => setLevel("bold")}>
                  激进 · 直接写
                </button>
              </div>
            </div>

            {err && <div className="err-banner">{err}</div>}
            <button
              className="btn btn-primary"
              style={{ width: "100%", height: 40, justifyContent: "center" }}
              onClick={() => void start()}
              disabled={busy}
            >
              {busy ? "建库并扫描中…" : `开始扫描 ${dir} →`}
            </button>
            <div
              style={{
                fontSize: "var(--t-xs)",
                color: "var(--muted)",
                marginTop: 10,
                textAlign: "center",
              }}
            >
              预计 12,480 首 · 首次扫描约 1 分钟
            </div>
          </div>

          <div className="ob-right">
            <div
              style={{
                fontSize: "var(--t-xs)",
                fontWeight: 600,
                color: "var(--muted)",
                letterSpacing: ".08em",
                marginBottom: 6,
              }}
            >
              你会得到什么
            </div>
            <ul className="ob-list">
              {[
                ["自动补全", "标题、艺术家、专辑、年份、封面、歌词"],
                ["只补空，不覆盖", "已有值默认不动，除非你逐条确认"],
                ["可核对、可回退", "低置信度的进复核队列，改错了一键退回"],
                ["不删除任何文件", "删除先进回收区，保留 30 天"],
              ].map(([b, rest]) => (
                <li key={b}>
                  <svg
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth={2}
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <path d="M5 12.5 10 17.5 19 7" />
                  </svg>
                  <div>
                    <b>{b}</b>
                    <br />
                    {rest}
                  </div>
                </li>
              ))}
            </ul>

            <div
              style={{
                marginTop: 18,
                padding: "10px 12px",
                borderRadius: "var(--r-md)",
                background: "rgba(255,255,255,.6)",
                border: "1px solid var(--line)",
                fontSize: "var(--t-xs)",
                color: "var(--muted)",
                lineHeight: 1.7,
              }}
            >
              也可以先<span className="link">添加一个空库</span>
              ，之后在设置里挂多个根目录（本地盘 + NAS）。
            </div>
          </div>
        </div>
      </div>
    </>
  );
}
