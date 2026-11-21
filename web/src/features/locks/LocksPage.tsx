import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const LOCKS: [string, string, string][] = [
  ["主库 · D:\\Music", "只读", "整库保护 · 2026-10-02 起"],
  ["D:\\Music\\Classical", "只读", "古典目录不参与自动刮削"],
  ["D:\\Music\\Live", "禁止移动", "播放器按目录索引"],
  ["叶惠美 · 周杰伦", "禁止覆盖", "手工校对过年份与流派"],
  ["03 晴天 · artist", "禁止覆盖", "字段级 · 只允许补空"],
  ["老歌备份 · E:\\老歌", "只读", "离线时自动 · 24 小时后解除"],
];

const LockIco = () => (
  <svg width={13} height={13} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round">
    <rect x="5" y="11" width="14" height="9" rx="2" />
    <path d="M8 11V8a4 4 0 0 1 8 0v3" />
  </svg>
);

/** 锁管理（对照 design/locks.html）。 */
export function LocksPage() {
  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="#/library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          曲库
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>锁</div>
        <div className="spacer" />
        <button className="btn btn-ghost">新建锁</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">范围</div>
            <a className="nav-item active" href="#/locks" onClick={(e) => e.preventDefault()}>全部<span className="count">24</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>库<span className="count">1</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>目录<span className="count">6</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>专辑<span className="count">9</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>曲目<span className="count">7</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>字段<span className="count">1</span></a>
            <div className="side-divider" />
            <div className="side-title">类型</div>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>只读<span className="count">18</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>禁止移动<span className="count">4</span></a>
            <a className="nav-item" href="#/locks" onClick={(e) => e.preventDefault()}>禁止覆盖<span className="count">2</span></a>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>24 个锁</h1>
            <div className="meta">锁会阻止自动任务写入或移动；批量操作前会显示「将跳过 N 个已锁定项」。</div>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            {LOCKS.map(([target, kind, meta]) => (
              <div className="lock-row" key={target}>
                <span className="lock-ico"><LockIco /></span>
                <span className="lock-target">{target}</span>
                <span className="badge none">{kind}</span>
                <span className="lock-meta">{meta}</span>
                <button className="btn btn-subtle">解锁</button>
              </div>
            ))}
          </div>

          <div className="table-foot">
            <span>因锁跳过：本月 <b style={{ color: "var(--text)" }}>312</b> 次</span>
            <span className="spacer" />
            <span>跳过项会出现在任务报告里</span>
          </div>
        </main>

        <aside className="panel">
          <div className="help-card">
            <h3>继承规则</h3>
            <p>库 → 目录 → 专辑 → 曲目 → 字段。父级加锁，子级全部继承；子级只能加更严的锁，不能解除父级的锁。</p>
            <p>想解锁必须回到加锁的那一层。</p>
          </div>
          <div className="help-card">
            <h3>新建锁</h3>
            <p style={{ marginBottom: 10 }}>先在曲库或目录里选中对象，再选锁的类型。</p>
            <button className="btn btn-ghost" style={{ width: "100%", justifyContent: "center" }}>
              从选中项新建锁
            </button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>24 个锁 · 18 个只读</span>
            <span className="sep" />
            <span className="hide-sm">锁的增删都会进操作记录</span>
          </>
        }
        right={<a className="link" href="#/settings-library">库设置 →</a>}
      />
    </>
  );
}