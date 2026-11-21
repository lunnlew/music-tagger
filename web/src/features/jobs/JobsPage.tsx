import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const TASKS: [string, string, string, string][] = [
  ["整理归档 · 42 张专辑", "14:02 开始 · 320 / 500 · 预计剩余 2 分钟", "64", ""],
  ["批量刮削 · 238 张", "13:40 完成 · 成功 231 · 失败 7", "100", "done"],
  ["编码修复 · 2,204 首", "11:20 完成 · 修改 1,908 · 待确认 296", "100", "done"],
  ["扫描 · 主库", "09:12 完成 · 12,480 首 · 新增 236", "100", "done"],
  ["批量写入 · 老歌备份", "昨天 22:40 失败 · 库离线", "100", "fail"],
];

const FILES: [string, string, string, string][] = [
  ["叶惠美 / 01 以父之名.flac", "已移动到新路径", "ok", "成功"],
  ["叶惠美 / 02 懦夫.flac", "已移动到新路径", "ok", "成功"],
  ["叶惠美 / 03 晴天.flac", "目标已存在，跳过", "wait", "跳过"],
  ["叶惠美 / 04 三年二班.flac", "已移动到新路径", "ok", "成功"],
  ["叶惠美 / 05 东风破.flac", "文件被其他程序占用", "fail", "失败"],
  ["叶惠美 / 06 你听得到.flac", "已移动到新路径", "ok", "成功"],
  ["叶惠美 / 07 同一种调调.flac", "已移动到新路径", "ok", "成功"],
  ["叶惠美 / 08 她的睫毛.flac", "已移动到新路径", "ok", "成功"],
  ["叶惠美 / 09 爱情悬崖.flac", "权限不足，无法写入", "fail", "失败"],
  ["叶惠美 / 10 梯田.flac", "已移动到新路径", "ok", "成功"],
  ["叶惠美 / 11 双刀.flac", "已移动到新路径", "ok", "成功"],
  ["寓言 / 01 寒武纪.flac", "已移动到新路径", "ok", "成功"],
];

/** 任务中心（对照 design/jobs.html）。 */
export function JobsPage() {
  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="#/library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          曲库
        </a>
        <div style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>任务中心</div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round" strokeLinejoin="round">
            <path d="M12 3v12" />
            <path d="m7 10 5 5 5-5" />
            <path d="M5 21h14" />
          </svg>
          导出报告
        </button>
        <button className="btn btn-ghost">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.8} strokeLinecap="round">
            <path d="M9 6v12M15 6v12" />
          </svg>
          暂停
        </button>
      </Appbar>

      <div className="mchips">
        <button className="chip active">进行中 1</button>
        <button className="chip">已完成 12</button>
        <button className="chip">失败 2</button>
      </div>

      <div className="shell shell-jobs">
        <aside className="panel">
          <div style={{ padding: "10px 12px 6px", display: "flex", gap: 6 }}>
            <button className="chip active">进行中 1</button>
            <button className="chip">已完成 12</button>
            <button className="chip">失败 2</button>
          </div>
          <div className="queue">
            {TASKS.map(([tt, tm, w, cls], i) => (
              <a className={`task-item${i === 0 ? " active" : ""}`} href="#/jobs" key={tt} onClick={(e) => e.preventDefault()}>
                <div className="tt">{tt}</div>
                <div className="tm">{tm}</div>
                <div className={`mini-track${cls ? ` ${cls}` : ""}`}>
                  <i style={{ width: `${w}%` }} />
                </div>
              </a>
            ))}
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="progress-head">
            <h1>整理归档 · 42 张专辑</h1>
            <div className="meta">
              14:02 开始 · 已运行 4 分 12 秒 · 目标：
              <span style={{ fontFamily: "var(--mono)", fontSize: "var(--t-xs)" }}>
                /music/{"{album_artist}"}/{"{year}"} - {"{album}"}
              </span>
            </div>
            <div className="big-track"><i /></div>
          </div>

          <div className="stats">
            <div className="stat ok"><div className="n">312</div><div className="l">成功</div></div>
            <div className="stat warn"><div className="n">6</div><div className="l">跳过（冲突）</div></div>
            <div className="stat fail"><div className="n">2</div><div className="l">失败</div></div>
          </div>

          <div style={{ padding: "0 var(--s4) 8px", fontSize: "var(--t-xs)", color: "var(--muted)", display: "flex", gap: 8 }}>
            <span>最近处理</span>
            <span style={{ marginLeft: "auto" }}>320 / 500</span>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            {FILES.map(([p, r, cls, label]) => (
              <div className="file-row" key={p}>
                <span className="p">{p}</span>
                <span className="r">{r}</span>
                <span className="r">
                  <span className={`badge ${cls}`}>{label}</span>
                </span>
              </div>
            ))}
          </div>
        </main>

        <aside className="panel">
          <div className="section-title" style={{ margin: "12px 12px 6px" }}>本次任务</div>
          <div style={{ padding: "0 12px" }}>
            <div className="kv"><span>处理速度</span><b>76 首 / 分钟</b></div>
            <div className="kv"><span>预计剩余</span><b>2 分 21 秒</b></div>
            <div className="kv"><span>触发方式</span><b>定时（每天 02:00）</b></div>
            <div className="kv"><span>自动化级别</span><b>L2 · 写入 + 归档</b></div>
            <div className="kv"><span>可整体回退</span><b>是</b></div>
          </div>

          <div className="section-title" style={{ margin: "16px 12px 6px" }}>失败原因</div>
          <div className="bars">
            <div className="bar-row low"><span className="lb">文件被占用</span><span className="bar-track"><i className="bar-fill" style={{ width: "50%" }} /></span><span className="val">1</span></div>
            <div className="bar-row low"><span className="lb">权限不足</span><span className="bar-track"><i className="bar-fill" style={{ width: "50%" }} /></span><span className="val">1</span></div>
            <div className="bar-row"><span className="lb">目标冲突</span><span className="bar-track"><i className="bar-fill" style={{ width: "100%" }} /></span><span className="val">6</span></div>
          </div>

          <div className="actions panel-actions" style={{ padding: "0 12px" }}>
            <button className="btn btn-ghost">仅重试失败项</button>
            <button className="btn btn-subtle">查看移动明细</button>
          </div>

          <div className="side-note" style={{ marginTop: 10 }}>
            失败不会中断整批；整批结束后可一键反向撤销，文件会回到原路径。
          </div>
        </aside>
      </div>

      <div className="mbar">
        <button className="btn btn-ghost">暂停</button>
        <button className="btn btn-primary">仅重试失败项</button>
      </div>

      <Statusbar
        left={
          <>
            <span>1 个任务进行中</span>
            <span className="sep" />
            <span>
              今日自动写入 <b>1,204</b> 首 · 抽检精度 <b>99.4%</b>
            </span>
          </>
        }
        right={<a className="link" href="#/review">复核队列 87 →</a>}
      />
    </>
  );
}