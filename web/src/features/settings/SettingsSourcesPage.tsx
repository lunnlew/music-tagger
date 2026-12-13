import { Link } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { Hint, Switch, ErrorState } from "../../components/ui";
import { t, useLang } from "../../i18n";
import { useEffect, useRef, useState } from "react";
import { ApiError, acoustidApi, credentialLines, discogsApi, discogsStateHint, sourcesApi } from "../../api/client";

/** 数据源设置（对照 design/settings-sources.html）：开关与可信度存后端。 */
export function SettingsSourcesPage() {
  const lang = useLang();
  const q = useQuery({ queryKey: ["sources"], queryFn: sourcesApi.get, retry: 1 });
  const live = q.data !== undefined;
  const list = q.data ?? [];
  // #532 第 8 条：源列表取不到时这里原本只有一行说明、没有重试入口，与其它页口径不一致。
  // 失败态要能区分「后端不可达」与具体状态码，并给同一个「重试 + 查看日志」出口。
  const sourcesStatus = q.error instanceof ApiError ? q.error.status : null;

  // AcoustID：需要用户自己的 API key（acoustid.org 免费申请）
  const [aidEnabled, setAidEnabled] = useState(false);
  const [aidKey, setAidKey] = useState("");
  const [aidMsg, setAidMsg] = useState<string | null>(null);
  const [toggleMsg, setToggleMsg] = useState<string | null>(null);
  const aid = useQuery({ queryKey: ["acoustid-config"], queryFn: acoustidApi.config, retry: 0 });
  // 配置到手后只回填一次开关，避免覆盖用户正在输入的内容。
  // 以前是渲染期 setState（React 19 会告警、且严格模式下重复执行），改成 effect。
  const aidBackfilled = useRef(false);
  useEffect(() => {
    if (aidBackfilled.current || !aid.data) return;
    aidBackfilled.current = true;
    setAidEnabled(aid.data.enabled);
  }, [aid.data]);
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
      setToggleMsg(null);
      await q.refetch();
    } catch (e) {
      setToggleMsg(e instanceof ApiError ? `保存失败：HTTP ${e.status}` : "保存失败：后端不可达");
    }
  };

  // #496 验收 3：凭据要说清「这是哪一个、尾号多少、从哪来」。
  // 以前 key_hint 被塞进 placeholder，与「留空表示不修改」叠在一起，看不出是谁的 token。
  const tl = (key: string, vars?: Record<string, string | number>) => t(key, vars ?? {}, lang);
  const dgLines = credentialLines(
    dg.data,
    tl,
    t("Discogs token"),
    t("个人 token（discogs.com → Settings → Developers）"),
  );
  const aidLines = credentialLines(aid.data, tl, t("AcoustID API key"), "API key");

  return (
    <SettingsShell
      active="sources"
      rightExtra={
        <Link className="btn btn-ghost" to="/plugins/x" style={{ textDecoration: "none" }}>
          {t("导入插件")}
        </Link>
      }
    >
      <div className="form-section" data-testid="sources-list">
        <h2 data-testid="sources-heading">{t("已启用的源", lang)}</h2>
        <p className="desc">
          {t("每次匹配按源的可信度加权；精度来自你自己的抽检数据。")}
          {live ? t("（当前列表来自 /api/sources，开关即时保存）") : ""}
          {/* 说明不再挂在 h2 里：问号按钮会进标题的可访问名，读屏会念成「已启用的源 问号」。 */}
          <Hint text={t("关闭 MusicBrainz 后，/api/match 会直接告诉你「源已禁用」，不会静默返回空。", lang)} />
        </p>

        {(live ? list : []).map((s) => (
          <div className={`src-item${s.enabled ? " on" : ""}`} key={s.id} data-testid={`source-row-${s.id}`}>
            <span className="src-ico">{s.id === "musicbrainz" ? "MB" : "NFO"}</span>
            <div>
              <div className="src-name">{t(s.name)}</div>
              <div className="src-sub">
                
                {t("内置 ·")} {s.kind === "api" ? t("1 请求/秒 · 无需凭据") : t("读取本地 .nfo / mt.json")}
              </div>
            </div>
            <span className="src-score">{`${(s.trust * 100).toFixed(1)}%`}</span>
            <button
              data-testid={`source-toggle-${s.id}`}
              className={`switch${s.enabled ? " on" : ""}`}
              style={{ border: 0, padding: 0, background: "none", cursor: "pointer" }}
              aria-label={`${t("切换")} ${t(s.name)}`}
              onClick={() => void toggle(s.id)}
            />
          </div>
        ))}

        {toggleMsg && (
          <div className="side-note" data-testid="sources-toggle-msg">
            {toggleMsg}
          </div>
        )}

        {/* 读不到源列表时不再显示假的源列表和假分数 —— 会让人以为配置生效了。
            但「读不到」要给出可重试的失败态（#532 第 8 条），不是一行没有出口的说明。 */}
        {q.isError ? (
          <ErrorState
            testId="sources-error"
            title={
              sourcesStatus !== null
                ? t("源列表加载失败（HTTP {status}）").replace("{status}", String(sourcesStatus))
                : t("源列表加载失败：后端不可达")
            }
            desc={t("这不是「没有可用的数据源」——这次请求没拿到源列表。点「重试」再试一次；持续失败请检查服务是否在运行，或查看日志。")}
            retryLabel={t("重试")}
            onRetry={() => void q.refetch()}
            action={
              <Link className="link" to="/logs">
                {t("查看日志 →")}
              </Link>
            }
          />
        ) : !live ? (
          <div className="side-note" style={{ padding: "12px 0" }}>
            {t("正在读取源列表…", lang)}
          </div>
        ) : null}


      </div>

      <div className="form-section">
        <h2>{t("Discogs（增强源）")}</h2>
        <p className="desc">
          {t("作为 MusicBrainz 之外的第二个数据源，只补 MB 没给出的字段（专辑/年份/艺术家），始终进「待复核」。")}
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
          data-testid="discogs-token-input"
          aria-label={t("Discogs token", lang)}
          placeholder={dgLines.placeholder}
          value={dgToken}
          onChange={(e) => setDgToken(e.target.value)}
        />
        {dgLines.summary && (
          <div className="side-note" style={{ marginBottom: 6 }} data-testid="discogs-credential-summary">
            {dgLines.summary}
          </div>
        )}
        <button className="btn btn-ghost" style={{ width: "100%", height: 26 }} onClick={() => void saveDg()}>
          {t("保存 Discogs 配置", lang)}
        </button>
        {dgMsg && <div className="side-note" style={{ marginTop: 6 }}>{dgMsg}</div>}
        {dg.data && (
          <div className="side-note" style={{ marginTop: 6 }} data-testid="discogs-state-hint">
            {/* #338：按四档状态给正确文案——「从没配过」与「用户关掉了」不是同一句话。 */}
            {discogsStateHint(dg.data.state, dg.data.has_key, tl)}
          </div>
        )}

        <div style={{ marginTop: 12, borderTop: "1px dashed var(--color-line)", paddingTop: 12 }}>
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

      <div className="form-section">
        <h2 data-testid="acoustid-heading">{t("AcoustID 指纹查询", lang)}</h2>
        <p className="desc">
          {t("用标准 Chromaprint 指纹向 acoustid.org 查询 MusicBrainz 录音 ID。需要免费 API key。", lang)}
        </p>
        <div className="row">
          <span className="label">{t("启用", lang)}</span>
          <div className="ctl">
            <Switch on={aidEnabled} label={t("启用 AcoustID")} onChange={setAidEnabled} />
          </div>
        </div>
        <div className="row">
          <span className="label">
            {t("API key", lang)}
            <small data-testid="acoustid-credential-summary">
              {aidLines.summary || t("正在读取已保存的 key…", lang)}
            </small>
          </span>
          <div className="ctl">
            <input
              className="dlg-input"
              data-testid="acoustid-key-input"
              aria-label={t("AcoustID API key", lang)}
              placeholder={aidLines.placeholder}
              value={aidKey}
              onChange={(e) => setAidKey(e.target.value)}
            />
          </div>
          <button className="btn btn-xs" onClick={() => void saveAid()}>
            {t("保存", lang)}
          </button>
        </div>
        {aidMsg && <div className="side-note">{aidMsg}</div>}
      </div>
    </SettingsShell>
  );
}