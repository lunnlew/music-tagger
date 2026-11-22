import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { t } from "../../i18n";
import { useTransientMessage } from "../../components/useTransientMessage";
import { getLang, setLang, type Lang } from "../../i18n";
import { backupApi, systemApi } from "../../api/client";
import { getDensity, getTheme, setDensity, setTheme, type Density, type ThemeMode } from "../../theme";

const readPref = (k: string, fallback: string) => localStorage.getItem(k) ?? fallback;
const writePref = (k: string, v: string) => localStorage.setItem(k, v);

/** 通用设置（对照 design/settings-general.html）：偏好真实持久化，数据目录/备份走接口。 */
export function SettingsGeneralPage() {

  const qc = useQueryClient();
  const me = useQuery({ queryKey: ["me"], queryFn: systemApi.me, retry: 1 });
  const health = useQuery({ queryKey: ["health"], queryFn: systemApi.health, retry: 1 });
  const backups = useQuery({ queryKey: ["backups"], queryFn: backupApi.list, retry: 1 });
  const [msg, setMsg] = useTransientMessage(5000);

  const [lang, setLangState] = useState<Lang>(() => getLang());
  const [theme, setThemeState] = useState<ThemeMode>(() => getTheme());
  const [density, setDensityState] = useState<Density>(() => getDensity());
  const [translation, setTranslation] = useState(() => readPref("mt.translation", "original"));
  const [channel, setChannel] = useState(() => readPref("mt.channel", "stable"));
  const [autostart, setAutostart] = useState(() => readPref("mt.autostart", "0") === "1");
  const [tray, setTray] = useState(() => readPref("mt.tray", "1") === "1");
  const [single, setSingle] = useState(() => readPref("mt.single", "1") === "1");

  const pick = (l: Lang) => {
    setLang(l);
    setLangState(l);
    if (l !== "zh-Hans") {
      setMsg("界面翻译尚未覆盖全站：当前仍显示简体中文，已保存语言偏好");
    } else {
      setMsg("已切回简体中文");
    }
  };
  const pickTheme = (t: ThemeMode) => {
    setTheme(t);
    setThemeState(t);
  };
  const pickDensity = (d: Density) => {
    setDensity(d);
    setDensityState(d);
  };
  const toggle = (key: string, value: boolean, setter: (v: boolean) => void) => {
    writePref(key, value ? "1" : "0");
    setter(value);
  };

  useEffect(() => {
    writePref("mt.translation", translation);
  }, [translation]);
  useEffect(() => {
    writePref("mt.channel", channel);
  }, [channel]);

  const bytes = backups.data?.files.reduce((s, f) => s + f.bytes, 0) ?? 0;
  const last = backups.data?.files[0];

  return (
    <SettingsShell
      active="general"
      rightExtra={
        <span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
          {health.data ? `v${health.data.version} · ${health.data.read_only ? "只读" : "可写"}` : "版本未知"}
        </span>
      }
      aside={
        <>
          <div className="help-card">
            <h3>{t("set.dataLocation", lang)}</h3>
            <p>{t("set.dataLocationDesc", lang)}</p>
            {me.data && <div className="mono" style={{ fontSize: "var(--t-xs)", wordBreak: "break-all" }}>{me.data.data_dir}</div>}
          </div>
          <div className="help-card">
            <h3>{t("set.aboutUpdate", lang)}</h3>
            <p>{t("set.aboutUpdateDesc", lang)}</p>
          </div>
          {msg && <div className="help-card" style={{ color: "var(--text)" }}>{msg}</div>}
        </>
      }
    >
      <div className="form-section">
        <h2>{t("h2.appearance", lang)}</h2>
        <div className="row">
          <span className="label">{t("set.theme", lang)}</span>
          <div className="ctl">
            <span className="seg">
              <button className={theme === "light" ? "on" : ""} onClick={() => pickTheme("light")}>{t("浅色")}</button>
              <button className={theme === "dark" ? "on" : ""} onClick={() => pickTheme("dark")}>{t("深色")}</button>
              <button className={theme === "system" ? "on" : ""} onClick={() => pickTheme("system")}>{t("跟随系统")}</button>
            </span>
          </div>
        </div>
        <div className="row">
          <span className="label">{t("set.density", lang)}</span>
          <div className="ctl">
            <span className="seg">
              <button className={density === "compact" ? "on" : ""} onClick={() => pickDensity("compact")}>{t("紧凑")}</button>
              <button className={density === "normal" ? "on" : ""} onClick={() => pickDensity("normal")}>{t("标准")}</button>
            </span>
          </div>
          <span className="val">{density === "compact" ? "紧凑间距" : "标准间距"}</span>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("h2.language", lang)}</h2>
        <div className="row">
          <span className="label">{t("set.uiLang", lang)}</span>
          <div className="ctl"><span className="seg">
            <button className={lang === "zh-Hans" ? "on" : ""} onClick={() => pick("zh-Hans")}>{t("简体中文")}</button>
            <button className={lang === "zh-Hant" ? "on" : ""} onClick={() => pick("zh-Hant")}>{t("繁體中文")}</button>
            <button className={lang === "en" ? "on" : ""} onClick={() => pick("en")}>English</button>
          </span></div>
        </div>
        <div className="side-note" style={{ margin: "0 0 8px" }}>{t("界面翻译尚未覆盖全站文案；这里保存的是偏好，当前主要影响提示与日期格式。")}</div>
        <div className="row">
          <span className="label">{t("set.displayOrder", lang)}<small>{t("写入标签时仍用原文")}</small></span>
          <div className="ctl">
            <span className="seg">
              <button className={translation === "original" ? "on" : ""} onClick={() => setTranslation("original")}>{t("原文优先")}</button>
              <button className={translation === "romanized" ? "on" : ""} onClick={() => setTranslation("romanized")}>{t("罗马字优先")}</button>
              <button className={translation === "translated" ? "on" : ""} onClick={() => setTranslation("translated")}>{t("翻译优先")}</button>
            </span>
          </div>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("h2.startup", lang)}</h2>
        <div className="row">
          <span className="label">{t("set.autostart", lang)}{t("set.desktopOnly", lang)}</span>
          <div className="ctl">
            <button className={`switch${autostart ? " on" : ""}`} style={{ border: 0, background: "none" }} aria-label="开机自启" onClick={() => toggle("mt.autostart", !autostart, setAutostart)} />
          </div>
        </div>
        <div className="row">
          <span className="label">{t("set.tray", lang)}<small>{t("桌面端生效")}</small></span>
          <div className="ctl">
            <button className={`switch${tray ? " on" : ""}`} style={{ border: 0, background: "none" }} aria-label="最小化到托盘" onClick={() => toggle("mt.tray", !tray, setTray)} />
          </div>
        </div>
        <div className="row">
          <span className="label">{t("set.single", lang)}<small>{t("桌面端生效")}</small></span>
          <div className="ctl">
            <button className={`switch${single ? " on" : ""}`} style={{ border: 0, background: "none" }} aria-label="单实例" onClick={() => toggle("mt.single", !single, setSingle)} />
          </div>
          <span className="val">{t("第二次启动会唤醒已有窗口")}</span>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("h2.update", lang)}</h2>
        <div className="row">
          <span className="label">{t("set.channel", lang)}</span>
          <div className="ctl">
            <span className="seg">
              <button className={channel === "stable" ? "on" : ""} onClick={() => setChannel("stable")}>{t("稳定")}</button>
              <button className={channel === "preview" ? "on" : ""} onClick={() => setChannel("preview")}>{t("预览")}</button>
            </span>
          </div>
          <span className="val">{t("当前")} {health.data ? `v${health.data.version}` : "—"}</span>
        </div>
        <div className="row">
          <span className="label">{t("set.checkUpdate", lang)}</span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>{t("网页版只显示当前版本；桌面端由 updater 检查")}</span></div>
          <button
            className="btn btn-ghost"
            onClick={async () => {
              const r = await health.refetch();
              setMsg(r.data ? `当前 v${r.data.version} · ${r.data.read_only ? "只读模式" : "可写"} · 通道 ${channel}` : "检查失败：后端不可达");
            }}
          >
            
            {t("立即检查")}
          </button>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("h2.data", lang)}</h2>
        <div className="row">
          <span className="label">{t("set.dataDir", lang)}</span>
          <div className="ctl">
            <div className="field mono">
              <input value={me.data?.data_dir ?? "（未连接）"} aria-label="数据目录" readOnly />
            </div>
          </div>
          <button
            className="btn btn-ghost"
            onClick={async () => {
              const p = me.data?.data_dir;
              if (!p) {
                setMsg("还没有连上后端，拿不到数据目录");
                return;
              }
              try {
                await navigator.clipboard.writeText(p);
                setMsg(`已复制数据目录：${p}`);
              } catch {
                setMsg(`数据目录：${p}（浏览器不允许写剪贴板）`);
              }
            }}
          >
            
            {t("复制路径")}
          </button>
        </div>
        <div className="row">
          <span className="label">{t("set.backup", lang)}{t("set.keep7", lang)}</span>
          <div className="ctl">
            <span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
              {backups.isLoading ? "读取中…" : `${backups.data?.files.length ?? 0} 份 · ${(bytes / 1048576).toFixed(1)} MB${last ? ` · 最新 ${last.name}` : ""}`}
            </span>
          </div>
          <button
            className="btn btn-ghost"
            disabled={backups.isFetching}
            onClick={async () => {
              try {
                const r = await backupApi.create();
                await qc.invalidateQueries({ queryKey: ["backups"] });
                setMsg(`已备份：${r.name}（${(r.bytes / 1048576).toFixed(1)} MB）`);
              } catch {
                setMsg("备份失败：后端不可达或数据目录不可写");
              }
            }}
          >
            
            {t("立即备份")}
          </button>
        </div>
        <div className="row">
          <span className="label">{t("set.oldBackup", lang)}</span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>{t("超出 7 份的旧备份可以清理")}</span></div>
          <button
            className="btn btn-ghost"
            onClick={async () => {
              try {
                const r = await backupApi.cleanup();
                await qc.invalidateQueries({ queryKey: ["backups"] });
                setMsg(`已清理 ${r.removed} 份旧备份，保留 ${r.kept} 份`);
              } catch {
                setMsg("清理失败：后端不可达");
              }
            }}
          >
            
            {t("清理")}
          </button>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("h2.about", lang)}</h2>
        <div className="row">
          <span className="label">{t("set.version", lang)}</span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>{health.data ? `v${health.data.version} · MIT` : "连接后显示"}</span></div>
        </div>
      </div>
    </SettingsShell>
  );
}