import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { t, useLang } from "../../i18n";
import { useEffect, useState } from "react";
import { ApiError, acoustidApi, discogsApi, sourcesApi } from "../../api/client";

/** 数据源设置（对照 design/settings-sources.html）：开关与可信度存后端。 */
export function SettingsSourcesPage() {
  const lang = useLang();
  const q = useQuery({ queryKey: ["sources"], queryFn: sourcesApi.get, retry: 1 });
  const live = q.data !== undefined;
  const list = q.data ?? [];

  // AcoustID：需要用户自己的 API key（acoustid.org 免费申请）
  const [aidEnabled, setAidEnabled] = useState(false);
  const [aidKey, setAidKey] = useState("");
  const [aidHint, setAidHint] = useState("");
  const [aidMsg, setAidMsg] = useState<string | null>(null);
  const aid = useQuery({ queryKey: ["acoustid-config"], queryFn: acoustidApi.config, retry: 0 });
  const aidLoaded = aid.data !== undefined;
  if (aidLoaded && aidMsg === null && aidHint === "" && aid.data!.key_hint) {
    // 只在首次拿到数据时回填状态，避免覆盖用户正在输入的内容
    setAidHint(aid.data!.key_hint);
    setAidEnabled(aid.data!.enabled);
  }
  const saveAid = async () => {
    try {
      await acoustidApi.save(aidEnabled, aidKey);
      setAidMsg("已保存");
      setAidKey("");
      void aid.refetch();
    } catch (e) {
      setAidMsg(e instanceof ApiError ? `保存失败：HTTP ${e.status}` : "保存失败：后端不可达");
    }
  };

  // Discogs（M3 增强源）：token 来自 .env 的 MT_DISCOGS_KEY 或界面填写
  const [dgEnabled, setDgEnabled] = useState(false);
  const [dgToken, setDgToken] = useState("");
  const [dgMsg, setDgMsg] = useState<string | null>(null);
  const [dgTitle, setDgTitle] = useState("");
  const [dgArtist, setDgArtist] = useState("");
  const [dgTest, setDgTest] = useState<string | null>(null);
  const [dgBusy, setDgBusy] = useState(false);
  const dg = useQuery({ queryKey: ["discogs-config"], queryFn: discogsApi.config, retry: 0 });
  // 配置到手后只回填一次开关，避免渲染期调用 setState（会触发 React #301 死循环）
  const cfgEnabled = dg.data?.enabled;
  useEffect(() => {
    if (cfgEnabled !== undefined) setDgEnabled(cfgEnabled);
  }, [cfgEnabled]);
  const saveDg = async () => {
    try {
      await discogsApi.save(dgEnabled, dgToken);
      setDgMsg(t("已保存"));
      setDgToken("");
      void dg.refetch();
    } catch (e) {
      setDgMsg(e instanceof ApiError ? `${t("保存失败")}：HTTP ${e.status}` : `${t("保存失败")}：${t("后端不可达")}`);
    }
  };
  const runDgTest = async () => {
    setDgBusy(true);
    setDgTest(null);
    try {
      const r = await discogsApi.test(dgTitle, dgArtist);
      if (!r.first) {
        setDgTest(t("查询成功，但没有匹配结果（Discogs 对中文专辑名覆盖有限，建议填英文/原名）"));
      } else if (!r.best_matched) {
        setDgTest(
          t("查到 {n} 条，但没有足够相似的（刮削时不会被采纳）").replace("{n}", String(r.count)),
        );
      } else {
        setDgTest(
          `${t("查到 {n} 条，首条：{t}").replace("{n}", String(r.count)).replace("{t}", `${r.first.artist ?? ""} - ${r.first.title}`)}${r.first.year ? `（${r.first.year}）` : ""}`,
        );
      }
    } catch (e) {
      setDgTest(e instanceof ApiError ? `${t("测试失败")}：HTTP ${e.status}` : `${t("测试失败")}：${t("后端不可达")}`);
    } finally {
      setDgBusy(false);
    }
  };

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
            <h3>{t("AcoustID 指纹查询", lang)}</h3>
            <p>
              {t("用标准 Chromaprint 指纹向 acoustid.org 查询 MusicBrainz 录音 ID。需要免费 API key。", lang)}
            </p>
            <label style={{ display: "flex", alignItems: "center", gap: 6, margin: "6px 0" }}>
              <input
                type="checkbox"
                checked={aidEnabled}
                onChange={(e) => setAidEnabled(e.target.checked)}
              />
              <span>{t("启用", lang)}</span>
            </label>
            <input
              className="dlg-input"
              style={{ width: "100%", maxWidth: 420, marginBottom: 6 }}
              placeholder={aidHint ? t("已保存 {h}，留空表示不修改", { h: aidHint }) : "API key"}
              value={aidKey}
              onChange={(e) => setAidKey(e.target.value)}
            />
            <button className="btn btn-ghost" style={{ width: "100%", height: 26 }} onClick={() => void saveAid()}>
              {t("保存 AcoustID 配置", lang)}
            </button>
            {aidMsg && <div className="side-note" style={{ marginTop: 6 }}>{aidMsg}</div>}
            {aid.data?.source === "env" && (
              <div className="side-note" style={{ marginTop: 6 }}>
                {t("当前 key 来自环境变量/.env 预设；在这里填写并保存会以界面配置为准。", lang)}
              </div>
            )}
            {!aid.data?.has_key && (
              <div className="side-note" style={{ marginTop: 6 }}>
                {t("还没配置 key：查询会直接返回「未配置」，不会静默失败。", lang)}
              </div>
            )}
          </div>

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

      <div className="form-section">
        <h2>{t("Discogs（增强源）")}</h2>
        <p className="desc">
          {t("作为 MusicBrainz 之外的第二个数据源，只补 MB 没给出的字段（专辑/年份/艺术家），始终进「待确认」。")}
          {dg.data ? ` ${t("限流")}：${dg.data.rate_limit}` : ""}
        </p>
        <label className="row-line" style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <input
            type="checkbox"
            checked={dgEnabled}
            onChange={(e) => setDgEnabled(e.target.checked)}
          />
          <span>{t("启用", lang)}</span>
        </label>
        <input
          className="dlg-input"
          style={{ width: "100%", maxWidth: 420, marginBottom: 6 }}
          placeholder={
            dg.data?.key_hint
              ? t("已保存 {h}，留空表示不修改", { h: dg.data.key_hint })
              : t("个人 token（discogs.com → Settings → Developers）")
          }
          value={dgToken}
          onChange={(e) => setDgToken(e.target.value)}
        />
        <button className="btn btn-ghost" style={{ width: "100%", height: 26 }} onClick={() => void saveDg()}>
          {t("保存 Discogs 配置", lang)}
        </button>
        {dgMsg && <div className="side-note" style={{ marginTop: 6 }}>{dgMsg}</div>}
        {dg.data?.source === "env" && (
          <div className="side-note" style={{ marginTop: 6 }}>
            {t("当前 token 来自环境变量/.env 预设；在这里填写并保存会以界面配置为准。", lang)}
          </div>
        )}
        {dg.data && !dg.data.has_key && (
          <div className="side-note" style={{ marginTop: 6 }}>
            {t("还没配置 token：Discogs 会被跳过（不报错，也不会有建议）。", lang)}
          </div>
        )}

        <div style={{ marginTop: 12, borderTop: "1px dashed var(--line)", paddingTop: 12 }}>
          <div className="side-note" style={{ marginBottom: 6 }}>{t("测试连接")}</div>
          <div style={{ display: "flex", gap: 6, marginBottom: 6 }}>
            <input
              className="dlg-input"
              style={{ flex: 1 }}
              placeholder={t("专辑名")}
              value={dgTitle}
              onChange={(e) => setDgTitle(e.target.value)}
            />
            <input
              className="dlg-input"
              style={{ flex: 1 }}
              placeholder={t("艺术家")}
              value={dgArtist}
              onChange={(e) => setDgArtist(e.target.value)}
            />
          </div>
          <button
            className="btn btn-ghost"
            style={{ width: "100%", height: 26 }}
            disabled={dgBusy || !dgTitle.trim()}
            onClick={() => void runDgTest()}
          >
            {dgBusy ? t("查询中…") : t("测试连接")}
          </button>
          {dgTest && <div className="side-note" style={{ marginTop: 6 }}>{dgTest}</div>}
        </div>
      </div>
    </SettingsShell>
  );
}