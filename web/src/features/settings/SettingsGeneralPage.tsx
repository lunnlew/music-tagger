import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { Switch, Hint } from "../../components/ui";
import { t } from "../../i18n";
import { getLang, setLang, type Lang } from "../../i18n";
import { backupApi, systemApi } from "../../api/client";
import { getDensity, getSkin, getTheme, setDensity, setSkin, setTheme, SKINS, type Density, type Skin, type ThemeMode } from "../../theme";
import { inTauri, invokeTauri, type UpdateInfo } from "../../lib/tauri";
import { desktopOnlyState } from "../../api/client";
import {
  desktopNotifyEnabled,
  requestDesktopNotifyPermission,
  setDesktopNotifyEnabled,
} from "../../lib/desktopNotify";

const readPref = (k: string, fallback: string) => localStorage.getItem(k) ?? fallback;
const writePref = (k: string, v: string) => localStorage.setItem(k, v);

/** 通用设置（对照 design/settings-general.html）：偏好真实持久化，数据目录/备份走接口。 */
export function SettingsGeneralPage() {

  const qc = useQueryClient();
  const me = useQuery({ queryKey: ["me"], queryFn: systemApi.me, retry: 1 });
  const health = useQuery({ queryKey: ["health"], queryFn: systemApi.health, retry: 1 });
  const backups = useQuery({ queryKey: ["backups"], queryFn: backupApi.list, retry: 1 });

  const [lang, setLangState] = useState<Lang>(() => getLang());
  const [theme, setThemeState] = useState<ThemeMode>(() => getTheme());
  const [skin, setSkinState] = useState<Skin>(() => getSkin());
  const [density, setDensityState] = useState<Density>(() => getDensity());
  const [translation, setTranslation] = useState(() => readPref("mt.translation", "original"));
  const [channel, setChannel] = useState(() => readPref("mt.channel", "stable"));
  const [autostart, setAutostart] = useState(() => readPref("mt.autostart", "0") === "1");
  const [tray, setTray] = useState(() => readPref("mt.tray", "1") === "1");
  const [single, setSingle] = useState(() => readPref("mt.single", "1") === "1");
  const [desktopNotifyOn, setDesktopNotifyOn] = useState(() => desktopNotifyEnabled());
  // 自动更新：只在桌面壳里可用
  const [upd, setUpd] = useState<UpdateInfo | null>(null);
  const [updState, setUpdState] = useState<"idle" | "checking" | "updating" | "none" | "error">("idle");
  const [updMsg, setUpdMsg] = useState<string>("");
  const [msg, setMsg] = useState<string | null>(null);

  const pick = (l: Lang) => {
    setLang(l);
    setLangState(l);
    setMsg(t("语言已切换，正在重新加载…", l));
  };
  const pickTheme = (t: ThemeMode) => {
    setTheme(t);
    setThemeState(t);
  };
  const pickSkin = (s: Skin) => {
    setSkin(s);
    setSkinState(s);
  };
  const pickDensity = (d: Density) => {
    setDensity(d);
    setDensityState(d);
  };
  const toggle = (key: string, value: boolean, setter: (v: boolean) => void) => {
    writePref(key, value ? "1" : "0");
    setter(value);
  };
  const toggleDesktopNotify = async (next: boolean) => {
    if (!next) {
      setDesktopNotifyEnabled(false);
      setDesktopNotifyOn(false);
      return;
    }
    const ok = await requestDesktopNotifyPermission();
    if (!ok) {
      setMsg(t("系统通知未授权，无法开启桌面通知", lang));
      return;
    }
    setDesktopNotifyEnabled(true);
    setDesktopNotifyOn(true);
    setMsg(t("桌面通知已开启", lang));
  };

  useEffect(() => {
    writePref("mt.translation", translation);
  }, [translation]);
  useEffect(() => {
    writePref("mt.channel", channel);
  }, [channel]);

  // F-56-2：theme.ts 的 bootTheme() 只把跨标签页的 storage 变化应用到 DOM/meta，
  // 这里缓存的 theme 选中项不会跟着变。订阅同一事件刷新分段按钮，卸载时退订。
  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === "mt.theme" || e.key === null) {
        setThemeState(getTheme());
      }
      if (e.key === "mt.skin" || e.key === null) {
        setSkinState(getSkin());
      }
    };
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener("storage", onStorage);
    };
  }, []);

  const bytes = backups.data?.files.reduce((s, f) => s + f.bytes, 0) ?? 0;
  const last = backups.data?.files[0];
  // 桌面专属开关（开机自启 / 托盘 / 单实例）：网页版禁用并说明原因，见 desktopOnly.ts。
  const startup = desktopOnlyState(inTauri(), (key) => t(key, lang));

  return (
    <SettingsShell
      active="general"
      meta={
        <>
          {health.data ? `v${health.data.version} · ${health.data.read_only ? t("只读") : "可写"}` : "版本未知"}
          {me.data && <span className="set-meta-path" title={me.data.data_dir}>{me.data.data_dir}</span>}
        </>
      }
    >
      {msg && <div className="side-note set-msg" data-testid="settings-msg">{msg}</div>}

      <div className="form-section">
        <h2>{t("外观", lang)}</h2>
        <div className="row">
          <span className="label">{t("主题", lang)}</span>
          <div className="ctl">
            <span className="seg">
              <button data-testid="settings-theme-light" className={theme === "light" ? "on" : ""} onClick={() => pickTheme("light")}>{t("浅色")}</button>
              <button data-testid="settings-theme-dark" className={theme === "dark" ? "on" : ""} onClick={() => pickTheme("dark")}>{t("深色")}</button>
              <button data-testid="settings-theme-system" className={theme === "system" ? "on" : ""} onClick={() => pickTheme("system")}>{t("跟随系统")}</button>
            </span>
          </div>
        </div>
        <div className="row">
          <span className="label">
            {t("配色方案", lang)}
            <Hint text={t("只换色相，不改变明暗；深色模式会按同一色相重新派生。")} />
          </span>
          <div className="ctl">
            <div className="skin-grid" data-testid="settings-skins">
              {SKINS.map((s) => (
                <button
                  key={s.id}
                  type="button"
                  data-testid={`settings-skin-${s.id}`}
                  className={`skin-chip${skin === s.id ? " on" : ""}`}
                  onClick={() => pickSkin(s.id)}
                  aria-pressed={skin === s.id}
                >
                  <i style={{ background: s.swatch }} />
                  <span>{t(s.label, lang)}</span>
                </button>
              ))}
            </div>
          </div>
        </div>
        <div className="row">
          <span className="label">{t("密度", lang)}</span>
          <div className="ctl">
            <span className="seg">
              <button data-testid="settings-density-compact" className={density === "compact" ? "on" : ""} onClick={() => pickDensity("compact")}>{t("紧凑")}</button>
              <button data-testid="settings-density-normal" className={density === "normal" ? "on" : ""} onClick={() => pickDensity("normal")}>{t("标准")}</button>
            </span>
          </div>
          <span className="val">{density === "compact" ? "紧凑间距" : t("标准间距")}</span>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("语言", lang)}</h2>
        <div className="row">
          <span className="label">
            {t("界面语言", lang)}
            <Hint text={t("界面翻译尚未覆盖全站文案；这里保存的是偏好，当前主要影响提示与日期格式。")} />
          </span>
          <div className="ctl"><span className="seg">
            <button data-testid="settings-lang-zh-Hans" className={lang === "zh-Hans" ? "on" : ""} onClick={() => pick("zh-Hans")}>{t("简体中文")}</button>
            <button data-testid="settings-lang-zh-Hant" className={lang === "zh-Hant" ? "on" : ""} onClick={() => pick("zh-Hant")}>{t("繁體中文")}</button>
            <button data-testid="settings-lang-en" className={lang === "en" ? "on" : ""} onClick={() => pick("en")}>English</button>
          </span></div>
        </div>
        <div className="row">
          <span className="label">{t("源数据显示", lang)}<small>{t("写入标签时仍用原文")}</small></span>
          <div className="ctl">
            <span className="seg">
              <button data-testid="settings-translation-original" className={translation === "original" ? "on" : ""} onClick={() => setTranslation("original")}>{t("原文优先")}</button>
              <button data-testid="settings-translation-romanized" className={translation === "romanized" ? "on" : ""} onClick={() => setTranslation("romanized")}>{t("罗马字优先")}</button>
              <button data-testid="settings-translation-translated" className={translation === "translated" ? "on" : ""} onClick={() => setTranslation("translated")}>{t("翻译优先")}</button>
            </span>
          </div>
        </div>
      </div>

      <div className="form-section" data-testid="settings-startup">
        <h2>{t("启动", lang)}</h2>
        {/* #496 验收 3：这三项只在 Tauri 壳里由 Rust 侧读取，网页版写了也没人读。
            以前照样可点，用户以为改了、实际什么都不发生 —— 现在禁用并写明原因。 */}
        {startup.note && (
          <p className="desc" data-testid="settings-startup-web-note">
            {startup.note}
          </p>
        )}
        <div className="row">
          <span className="label">{t("开机自启", lang)}<small>{t("桌面端生效", lang)}</small></span>
          <div className="ctl">
            <Switch
              on={autostart}
              label={t("开机自启")}
              disabled={startup.disabled}
              onChange={(v) => toggle("mt.autostart", v, setAutostart)}
            />
          </div>
        </div>
        <div className="row">
          <span className="label">{t("关闭窗口时最小化到托盘", lang)}<small>{t("桌面端生效")}</small></span>
          <div className="ctl">
            <Switch
              on={tray}
              label={t("最小化到托盘")}
              disabled={startup.disabled}
              onChange={(v) => toggle("mt.tray", v, setTray)}
            />
          </div>
        </div>
        <div className="row">
          <span className="label">{t("单实例", lang)}<small>{t("桌面端生效")}</small></span>
          <div className="ctl">
            <Switch
              on={single}
              label={t("单实例")}
              disabled={startup.disabled}
              onChange={(v) => toggle("mt.single", v, setSingle)}
            />
          </div>
          <span className="val">{t("第二次启动会唤醒已有窗口")}</span>
        </div>
      </div>

      <div className="form-section" data-testid="settings-notify">
        <h2>{t("通知", lang)}</h2>
        <div className="row">
          <span className="label">
            {t("系统桌面通知", lang)}
            <small>{t("任务完成或失败时提醒", lang)}</small>
          </span>
          <div className="ctl">
            <Switch
              on={desktopNotifyOn}
              label={t("系统桌面通知")}
              testId="settings-desktop-notify"
              onChange={(v) => void toggleDesktopNotify(v)}
            />
          </div>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("更新", lang)}</h2>
        <div className="row">
          <span className="label">{t("更新通道", lang)}</span>
          <div className="ctl">
            <span className="seg">
              <button className={channel === "stable" ? "on" : ""} onClick={() => setChannel("stable")}>{t("稳定")}</button>
              <button className={channel === "preview" ? "on" : ""} onClick={() => setChannel("preview")}>{t("预览")}</button>
            </span>
          </div>
          <span className="val">{t("当前")} {health.data ? `v${health.data.version}` : "—"}</span>
        </div>
        <div className="row">
          <span className="label">{t("检查更新", lang)}</span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--color-text-muted)" }}>{t("网页版只显示当前版本；桌面端由 updater 检查")}</span></div>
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

        {/* 更新检查（原来在底部说明卡里） */}
        {inTauri() ? (
          <div className="row">
            <span className="label">
              {t("检查更新", lang)}
              <small>{t("不会静默升级，下载后需要你确认", lang)}</small>
            </span>
            <div className="ctl">
              <button
                className="btn btn-xs"
                disabled={updState === "checking" || updState === "updating"}
                onClick={async () => {
                  setUpdState("checking");
                  setUpdMsg("");
                  try {
                    const r = await invokeTauri<UpdateInfo | null>("check_update");
                    if (r) {
                      setUpd(r);
                      setUpdState("idle");
                    } else {
                      setUpd(null);
                      setUpdState("none");
                      setUpdMsg(t("已经是最新版本"));
                    }
                  } catch (e) {
                    setUpdState("error");
                    setUpdMsg(`${t("检查更新失败")}：${String(e).slice(0, 120)}`);
                  }
                }}
              >
                {updState === "checking" ? t("检查中…") : t("立即检查")}
              </button>
            </div>
            <span className="val">{updMsg}</span>
          </div>
        ) : (
          <div className="row">
            <span className="label">
              {t("检查更新", lang)}
              <small>{t("网页版没有自动更新，桌面版才有", lang)}</small>
            </span>
            <div className="ctl"><span className="val">—</span></div>
          </div>
        )}
        {upd && (
          <div className="row">
            <span className="label">{t("发现新版本 {v}", { v: upd.version })}</span>
            <div className="ctl">
              <button
                className="btn btn-primary btn-xs"
                disabled={updState === "updating"}
                onClick={async () => {
                  setUpdState("updating");
                  setUpdMsg(t("正在下载并安装，完成后会自动重启…"));
                  try {
                    await invokeTauri("install_update");
                  } catch (e) {
                    setUpdState("error");
                    setUpdMsg(`${t("更新失败")}：${String(e).slice(0, 120)}`);
                  }
                }}
              >
                {updState === "updating" ? t("更新中…") : t("下载并安装")}
              </button>
            </div>
          </div>
        )}
      </div>

      <div className="form-section">
        <h2>{t("数据", lang)}</h2>
        <div className="row">
          <span className="label">{t("数据目录", lang)}</span>
          <div className="ctl">
            <div className="field mono">
              <input value={me.data?.data_dir ?? "（未连接）"} aria-label={t("数据目录")} readOnly />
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
          <span className="label">{t("数据库备份", lang)}{t("保留 7 份", lang)}</span>
          <div className="ctl">
            <span style={{ fontSize: "var(--t-xs)", color: "var(--color-text-muted)" }}>
              {backups.isLoading ? t("读取中…") : t("{n} 份 · {size} MB", { n: backups.data?.files.length ?? 0, size: (bytes / 1048576).toFixed(1) }) + (last ? ` · ${t("最新")} ${last.name}` : "")}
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
          <span className="label">{t("旧备份", lang)}</span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--color-text-muted)" }}>{t("超出 7 份的旧备份可以清理")}</span></div>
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
        <h2>{t("关于", lang)}</h2>
        <div className="row">
          <span className="label">{t("版本", lang)}</span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--color-text-muted)" }}>{health.data ? `v${health.data.version} · MIT` : "连接后显示"}</span></div>
        </div>
      </div>
    </SettingsShell>
  );
}
