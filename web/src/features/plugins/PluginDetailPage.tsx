import { Link } from "react-router-dom";
import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";

const PERMS: [string, React.ReactNode][] = [
  ["网络", <><code>music.163.com</code> · <code>*.126.net</code><br /><span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>所有请求由宿主代理，域名之外一律拒绝</span></>],
  ["凭据", <><code>MUSIC_U</code>（Cookie）<br /><span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>存系统钥匙串，插件每次调用时由宿主注入</span></>],
  ["文件系统", <span style={{ color: "var(--muted)" }}>无</span>],
  ["请求上限", <span style={{ color: "var(--muted)" }}>30 次 / 分钟 · 单次响应 ≤ 2 MB</span>],
];

/** 插件详情（对照 design/plugin-detail.html）。 */
export function PluginDetailPage() {
  return (
    <>
      <Appbar>
        <Link className="btn btn-ghost" to="/settings-sources" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          数据源
        </Link>
        <div style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>插件详情</div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile">查看源码</button>
        <button className="btn btn-primary">安装并启用</button>
      </Appbar>

      <div className="shell shell-2col">
        <main className="panel panel-solid" style={{ overflow: "auto" }}>
          <div className="plugin-hero">
            <div className="ico">网</div>
            <div style={{ flex: 1, minWidth: 0 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <h1 style={{ margin: 0, fontSize: "var(--t-lg)" }}>网易云音乐</h1>
                <span className="plugin-badge">verified</span>
              </div>
              <div style={{ fontSize: "var(--t-xs)", color: "var(--muted)", marginTop: 4 }}>
                v1.3.0 · 作者 someone · MIT · 1.8 MB
              </div>
            </div>
            <div style={{ textAlign: "right" }}>
              <div style={{ fontSize: "var(--t-xl)", fontWeight: 600, color: "var(--accent)", fontVariantNumeric: "tabular-nums" }}>
                96.1%
              </div>
              <div style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>近 30 天抽检精度</div>
            </div>
          </div>

          <div className="form-section">
            <h2>它能做什么</h2>
            <p className="desc">插件只返回数据，不参与打分，也不会被授予文件系统权限。</p>
            <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
              <span className="chip">搜索候选</span>
              <span className="chip">获取专辑详情</span>
              <span className="chip">获取封面</span>
            </div>
          </div>

          <div className="form-section">
            <h2>权限</h2>
            <p className="desc">安装前请确认这些权限是你愿意给的。社区插件，会读取你的网易云 Cookie，安装后可随时禁用。</p>
            {PERMS.map(([k, v]) => (
              <div className="perm" key={k}>
                <span style={{ width: 80, flex: "none", color: "var(--muted)" }}>{k}</span>
                <span style={{ minWidth: 0 }}>{v}</span>
              </div>
            ))}
          </div>

          <div className="form-section">
            <h2>版本记录</h2>
            <div className="kv"><span>1.3.0 · 2026-11-10</span><b>修复登录态失效后的重试</b></div>
            <div className="kv"><span>1.2.1 · 2026-10-02</span><b>适配新的搜索接口</b></div>
            <div className="kv"><span>1.2.0 · 2026-09-18</span><b>支持逐字歌词</b></div>
          </div>
        </main>

        <aside className="panel">
          <div className="help-card">
            <h3>安装前确认</h3>
            <p>这个插件会读取你的网易云 Cookie。它由社区作者维护，不是官方组件。</p>
            <p>安装后可随时禁用；禁用不会删除你的音乐文件。</p>
          </div>
          <div style={{ padding: "0 16px 16px" }}>
            <div className="kv"><span>来源</span><b>GitHub Release</b></div>
            <div className="kv"><span>校验</span><b>sha256 已匹配</b></div>
            <div className="kv"><span>接口版本</span><b>api_version 1</b></div>
            <div className="kv"><span>最低应用版本</span><b>0.5.0</b></div>
          </div>
          <div className="actions" style={{ padding: "0 16px" }}>
            <button className="btn btn-ghost">只下载，不启用</button>
            <button className="btn btn-subtle">取消</button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>插件只返回数据</span>
            <span className="sep" />
            <span className="hide-sm">不联网（宿主代理）· 不碰文件 · 不参与打分</span>
          </>
        }
        right={<Link className="link" to="/settings-sources">返回数据源 →</Link>}
      />
    </>
  );
}