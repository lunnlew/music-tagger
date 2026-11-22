import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { t, useLang } from "../../i18n";
import { ApiError, sourcesApi } from "../../api/client";

/** 数据源设置（对照 design/settings-sources.html）：开关与可信度存后端。 */
export function SettingsSourcesPage() {
  const lang = useLang();
  const q = useQuery({ queryKey: ["sources"], queryFn: sourcesApi.get, retry: 1 });
  const live = q.data !== undefined;
  const list = q.data ?? [];

  const toggle = async (id: string) => {
    if (!live) return;
    const next = list.map((s) => (s.id === id ? { ...s, enabled: !s.enabled } : s));
    try {
      await sourcesApi.put(next);
      await q.refetch();
    } catch (e) {
      alert(e instanceof ApiError ? `保存失败：HTTP ${e.status}` : "保存失败：后端不可达");
    }
  };

  return (
    <SettingsShell
      active="sources"
      rightExtra={
        <Link className="btn btn-ghost" to="/plugins/x" style={{ textDecoration: "none" }}>
          
          {t("导入插件")}
        </Link>
      }
      aside={
        <>
          <div className="help-card">
            <h3>{t("源的可信度", lang)}</h3>
            <p>{t("每个源按「你抽检时接受的比例」打分，不按下量。低于 90% 会自动标黄。", lang)}</p>
            {live ? (
              list.map((s) => (
                <div className="kpi" key={s.id}>
                  <span>{t(s.name)}</span>
                  <b>{s.enabled ? `${(s.trust * 100).toFixed(1)}%` : t("未启用")}</b>
                </div>
              ))
            ) : (
              <>
                <div className="kpi"><span>MusicBrainz</span><b>99.2%</b></div>
                <div className="kpi"><span>{t("网易云音乐")}</span><b>96.1%</b></div>
                <div className="kpi"><span>Discogs</span><b>{t("未启用")}</b></div>
              </>
            )}
          </div>
          <div className="help-card">
            <h3>{t("插件权限", lang)}</h3>
            <p>{t("安装时会明确列出它会访问哪些域名、读取哪些凭据。", lang)}</p>
            <div
              style={{
                fontFamily: "var(--mono)",
                fontSize: "var(--t-xs)",
                lineHeight: 1.9,
                color: "var(--muted)",
                background: "var(--glass)",
                border: "1px solid var(--line)",
                borderRadius: 10,
                padding: "10px 12px",
              }}
            >
              domains: musicbrainz.org<br />
              credentials: none<br />
              filesystem: none
            </div>
          </div>
        </>
      }
    >
      <div className="form-section">
        <h2>{t("已启用的源", lang)}</h2>
        <p className="desc">
          
          {t("每次匹配按源的可信度加权；精度来自你自己的抽检数据。")}
          {live ? t("（当前列表来自 /api/sources，开关即时保存）") : ""}
        </p>

        {(live ? list : []).map((s) => (
          <div className={`src-item${s.enabled ? " on" : ""}`} key={s.id}>
            <span className="src-ico">{s.id === "musicbrainz" ? "MB" : "NFO"}</span>
            <div>
              <div className="src-name">{t(s.name)}</div>
              <div className="src-sub">
                
                {t("内置 ·")} {s.kind === "api" ? t("1 请求/秒 · 无需凭据") : t("读取本地 .nfo / mt.json")}
              </div>
            </div>
            <span className="src-score">{`${(s.trust * 100).toFixed(1)}%`}</span>
            <button
              className={`switch${s.enabled ? " on" : ""}`}
              style={{ border: 0, padding: 0, background: "none", cursor: "pointer" }}
              aria-label={`${t("切换")} ${t(s.name)}`}
              onClick={() => void toggle(s.id)}
            />
          </div>
        ))}

        {!live && (
          <>
            <div className="src-item on">
              <span className="src-ico">MB</span>
              <div>
                <div className="src-name">MusicBrainz</div>
                <div className="src-sub">{t("内置 · 1 请求/秒 · 无需凭据")}</div>
              </div>
              <span className="src-score">99.2%</span>
              <span className="switch on" />
            </div>
            <div className="src-item">
              <span className="src-ico">NFO</span>
              <div>
                <div className="src-name">{t("本地 NFO / mt.json")}</div>
                <div className="src-sub">{t("读取本地 .nfo / mt.json")}</div>
              </div>
              <span className="src-score">96.1%</span>
              <span className="switch" />
            </div>
          </>
        )}

        <div className="side-note" style={{ marginTop: 14 }}>
          
          {t("关闭 MusicBrainz 后，/api/match 会直接告诉你「源已禁用」，不会静默返回空。")}
        </div>
      </div>
    </SettingsShell>
  );
}