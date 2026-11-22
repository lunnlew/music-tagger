import { useState } from "react";
import { Link } from "react-router-dom";
import { RootsDialog } from "../../components/RootsDialog";
import { useLibrary } from "../../state/library";
import { SettingsShell } from "../../components/SettingsShell";

/** 库与根设置（对照 design/settings-library.html）。 */
export function SettingsLibraryPage() {
  const { current } = useLibrary();
  const [rootsOpen, setRootsOpen] = useState(false);
  return (
    <SettingsShell
      active="library"
      rightExtra={<button className="btn btn-ghost" onClick={() => setRootsOpen(true)}>添加根目录</button>}
      aside={
        <>
          <div className="help-card">
            <h3>卷指纹</h3>
            <p>每个根目录记录卷序列号 / UUID。移动硬盘从 E: 变成 F: 时，会提示「是否更新路径」，索引和历史都不受影响。</p>
          </div>
          <div className="help-card">
            <h3>离线不会丢索引</h3>
            <p>根目录不可达时，库标记为离线，曲目保留并可浏览，只是不能写入。索引保留 30 天。</p>
            <div className="kpi"><span>老歌备份</span><b>离线 2 天</b></div>
            <div className="kpi"><span>索引保留</span><b>还剩 28 天</b></div>
          </div>
        </>
      }
    >
      <div className="form-section">
        <h2>库</h2>
        <p className="desc">一个库可以有多个根目录（本地盘 + NAS + 移动硬盘）。同一个文件只会属于一个库。</p>

        <div className="src-item on">
          <span className="src-ico">主</span>
          <div>
            <div className="src-name">主库</div>
            <div className="src-sub">2 个根 · 12,480 首 · 最近扫描 15:02</div>
          </div>
          <span className="src-score">L1</span>
          <span className="badge ok">在线</span>
        </div>

        <div className="src-item">
          <span className="src-ico">古</span>
          <div>
            <div className="src-name">古典</div>
            <div className="src-sub">1 个根 · 3,120 首 · 策略独立</div>
          </div>
          <span className="src-score">L0</span>
          <span className="badge ok">在线</span>
        </div>

        <div className="src-item">
          <span className="src-ico off">老</span>
          <div>
            <div className="src-name">老歌备份</div>
            <div className="src-sub">1 个根 · 8,900 首 · E: 未挂载</div>
          </div>
          <span className="src-score">L1</span>
          <span className="badge none">离线</span>
        </div>
      </div>

      <div className="form-section">
        <h2>主库的根目录</h2>
        <p className="desc">移动硬盘换盘符时会按卷指纹自动认出来。</p>

        <div className="row">
          <span className="label">D:\Music</span>
          <div className="ctl" style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <span className="src-score">NTFS · 卷 8A2C-91F4</span>
            <span className="badge ok">监听</span>
          </div>
          <span className="val">12,140 首</span>
        </div>

        <div className="row">
          <span className="label">\\nas\music</span>
          <div className="ctl" style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <span className="src-score">SMB · nas:music</span>
            <span className="badge ok">定时 6h</span>
          </div>
          <span className="val">340 首</span>
        </div>

        <div className="row">
          <span className="label">E:\老歌</span>
          <div className="ctl" style={{ display: "flex", gap: 8, alignItems: "center" }}>
            <span className="src-score">exFAT · 卷 1B77-02E9</span>
            <span className="badge none">未挂载</span>
          </div>
          <span className="val">8,900 首</span>
        </div>
      </div>

      <div className="form-section">
        <h2>这个库的策略</h2>
        <div className="row">
          <span className="label">自动化级别</span>
          <div className="ctl"><span className="seg"><button>L0</button><button className="on">L1</button><button>L2</button><button>L3</button></span></div>
          <span className="val">只补空</span>
        </div>
        <div className="row">
          <span className="label">只读<small>不允许任何写入</small></span>
          <div className="ctl"><span className="switch" /></div>
        </div>
        <div className="row">
          <span className="label">排除目录</span>
          <div className="ctl" style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            <span className="chip">**/Classical/**</span>
            <span className="chip">**/Podcasts/**</span>
            <span className="chip">+ 添加</span>
          </div>
        </div>
      </div>

      <div className="form-section">
        <h2>导入 / 导出</h2>
        <p className="desc">CSV 给人看（有损），JSON 给程序（无损），换机用 .mtlib。</p>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <Link className="btn btn-ghost" to="/export" style={{ textDecoration: "none" }}>导出 CSV</Link>
          <Link className="btn btn-ghost" to="/export" style={{ textDecoration: "none" }}>导出 JSON</Link>
          <Link className="btn btn-ghost" to="/export" style={{ textDecoration: "none" }}>导出歌单 M3U8</Link>
          <Link className="btn btn-ghost" to="/export" style={{ textDecoration: "none" }}>导出库 .mtlib</Link>
          <Link className="btn btn-ghost" to="/import" style={{ textDecoration: "none" }}>导入…</Link>
        </div>
      </div>
      <RootsDialog open={rootsOpen} onClose={() => setRootsOpen(false)} libraryId={current.id} />
    </SettingsShell>
  );
}