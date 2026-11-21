import { Link } from "react-router-dom";
import { SettingsShell } from "../../components/SettingsShell";

/** 数据源设置（对照 design/settings-sources.html）。 */
export function SettingsSourcesPage() {
  return (
    <SettingsShell
      active="sources"
      rightExtra={
        <Link className="btn btn-ghost" to="/plugins/x" style={{ textDecoration: "none" }}>
          导入插件
        </Link>
      }
      aside={
        <>
        <div className="help-card">
          <h3>源的可信度</h3>
          <p>每个源按「你抽检时接受的比例」打分，不按下载量。低于 90% 会自动标黄。</p>
          <div className="kpi"><span>MusicBrainz</span><b>99.2%</b></div>
          <div className="kpi"><span>网易云音乐</span><b>96.1%</b></div>
          <div className="kpi"><span>Discogs</span><b>未启用</b></div>
        </div>
        <div className="help-card">
          <h3>插件权限</h3>
          <p>安装时会明确列出它会访问哪些域名、读取哪些凭据。</p>
          <div
            style={{
              fontFamily: "var(--mono)",
              fontSize: "var(--t-xs)",
              lineHeight: 1.9,
              color: "var(--muted)",
              background: "rgba(255,255,255,.6)",
              border: "1px solid var(--line)",
              borderRadius: 10,
              padding: "10px 12px",
            }}
          >
            domains: music.163.com, *.126.net<br />
            credentials: MUSIC_U<br />
            filesystem: none
          </div>
        </div>
        </>
      }
    >
      <div className="form-section">
        <h2>已启用的源</h2>
        <p className="desc">每次匹配按源的可信度加权；精度来自你自己的抽检数据。</p>

        <div className="src-item on">
          <span className="src-ico">MB</span>
          <div>
            <div className="src-name">MusicBrainz</div>
            <div className="src-sub">内置 · 1 请求/秒 · 无需凭据</div>
          </div>
          <span className="src-score">99.2%</span>
          <span className="switch on" />
        </div>

        <div className="src-item">
          <span className="src-ico">网</span>
          <div>
            <div className="src-name">网易云音乐</div>
            <div className="src-sub">插件 · 社区版 · 需要 Cookie · 中文源</div>
          </div>
          <span className="src-score">96.1%</span>
          <span className="switch on" />
        </div>

        <div className="src-item">
          <span className="src-ico warn">D</span>
          <div>
            <div className="src-name">Discogs</div>
            <div className="src-sub">内置 · 未填写 token · 60 请求/分钟</div>
          </div>
          <span className="src-score">—</span>
          <span className="switch" />
        </div>

        <div className="src-item">
          <span className="src-ico off">本</span>
          <div>
            <div className="src-name">本地 .mt.json</div>
            <div className="src-sub">内置 · 从同目录 sidecar 恢复 · 无网络</div>
          </div>
          <span className="src-score">100%</span>
          <span className="switch on" />
        </div>
      </div>

      <div className="form-section">
        <h2>凭据</h2>
        <p className="desc">保存在系统钥匙串里，插件拿不到明文。</p>
        <div className="row">
          <span className="label">Discogs token</span>
          <div className="ctl"><div className="field mono"><input type="password" value="••••••••••••••••" aria-label="Discogs token" /></div></div>
          <div style={{ display: "flex", gap: 6 }}>
            <button className="btn btn-ghost">测试连接</button>
          </div>
        </div>
        <div className="row">
          <span className="label">网易云 Cookie<small>MUSIC_U</small></span>
          <div className="ctl"><div className="field mono"><input type="password" value="••••••••••••••••" aria-label="网易云 Cookie" /></div></div>
          <div style={{ display: "flex", gap: 6 }}>
            <button className="btn btn-ghost">重新授权</button>
          </div>
        </div>
      </div>

      <div className="form-section">
        <h2>插件</h2>
        <p className="desc">插件只返回数据：不联网（由宿主代理）、不碰文件、不参与打分。</p>

        <div className="plugin-row">
          <span className="src-ico">网</span>
          <div style={{ flex: 1 }}>
            <div className="src-name">netease 1.3.0</div>
            <div className="src-sub">作者 someone · MIT</div>
          </div>
          <span className="plugin-badge">verified</span>
          <span className="badge ok">已启用</span>
        </div>

        <div className="plugin-row">
          <span className="src-ico">Q</span>
          <div style={{ flex: 1 }}>
            <div className="src-name">qqmusic 0.9.2</div>
            <div className="src-sub">作者 another · MIT</div>
          </div>
          <span className="plugin-badge">community</span>
          <span className="badge none">未启用</span>
        </div>

        <div className="plugin-row">
          <span className="src-ico warn">♪</span>
          <div style={{ flex: 1 }}>
            <div className="src-name">genre-map 0.2.1</div>
            <div className="src-sub">FieldEnricher · 流派归一</div>
          </div>
          <span className="plugin-badge">local</span>
          <span className="badge ok">已启用</span>
        </div>
      </div>
    </SettingsShell>
  );
}