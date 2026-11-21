import { useState } from "react";
import { SettingsShell } from "../../components/SettingsShell";
import { getLang, setLang, type Lang } from "../../i18n";

/** 通用设置（对照 design/settings-general.html）。 */
export function SettingsGeneralPage() {
  const [lang, setLangState] = useState<Lang>(() => getLang());
  const pick = (l: Lang) => {
    setLang(l);
    setLangState(l);
  };
  return (
    <SettingsShell
      active="general"
      rightExtra={<span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>0.5.0 · 已是最新</span>}
      aside={
        <>
          <div className="help-card">
            <h3>数据存放位置</h3>
            <p>索引、版本历史、备份都在数据目录；被替换的文件只在你添加的库里，不会被索引固化。</p>
          </div>
          <div className="help-card">
            <h3>关于更新</h3>
            <p>不会静默升级；新版本下载后需要你确认，重启后生效。</p>
          </div>
        </>
      }
    >
      <div className="form-section">
        <h2>外观</h2>
        <div className="row">
          <span className="label">主题</span>
          <div className="ctl"><span className="seg"><button className="on">浅色</button><button>深色</button><button>跟随系统</button></span></div>
        </div>
        <div className="row">
          <span className="label">密度</span>
          <div className="ctl"><span className="seg"><button>紧凑</button><button className="on">标准</button></span></div>
          <span className="val">表格行高 34px</span>
        </div>
      </div>

      <div className="form-section">
        <h2>语言</h2>
        <div className="row">
          <span className="label">界面语言</span>
          <div className="ctl"><span className="seg">
            <button className={lang === "zh-Hans" ? "on" : ""} onClick={() => pick("zh-Hans")}>简体中文</button>
            <button className={lang === "zh-Hant" ? "on" : ""} onClick={() => pick("zh-Hant")}>繁體中文</button>
            <button className={lang === "en" ? "on" : ""} onClick={() => pick("en")}>English</button>
          </span></div>
        </div>
        <div className="row">
          <span className="label">源数据显示<small>写入标签时仍用原文</small></span>
          <div className="ctl"><span className="seg"><button className="on">原文优先</button><button>罗马字优先</button><button>翻译优先</button></span></div>
        </div>
      </div>

      <div className="form-section">
        <h2>启动</h2>
        <div className="row">
          <span className="label">开机自启</span>
          <div className="ctl"><span className="switch" /></div>
        </div>
        <div className="row">
          <span className="label">关闭窗口时最小化到托盘</span>
          <div className="ctl"><span className="switch on" /></div>
        </div>
        <div className="row">
          <span className="label">单实例</span>
          <div className="ctl"><span className="switch on" /></div>
          <span className="val">第二次启动会唤醒已有窗口</span>
        </div>
      </div>

      <div className="form-section">
        <h2>更新</h2>
        <div className="row">
          <span className="label">更新通道</span>
          <div className="ctl"><span className="seg"><button className="on">稳定</button><button>预览</button></span></div>
          <span className="val">当前 0.5.0</span>
        </div>
        <div className="row">
          <span className="label">检查更新</span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>每天 09:00 自动检查，只提示不静默安装</span></div>
          <button className="btn btn-ghost">立即检查</button>
        </div>
      </div>

      <div className="form-section">
        <h2>数据</h2>
        <div className="row">
          <span className="label">数据目录</span>
          <div className="ctl"><div className="field mono"><input value="C:\\Users\\me\\AppData\\Roaming\\MusicShelf" aria-label="数据目录" readOnly /></div></div>
          <button className="btn btn-ghost">打开</button>
        </div>
        <div className="row">
          <span className="label">数据库备份<small>7 份轮转</small></span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>上次 14:00 · 86 MB</span></div>
          <button className="btn btn-ghost">立即备份</button>
        </div>
        <div className="row">
          <span className="label">封面缓存</span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>1.4 GB · 12,480 张缩略图</span></div>
          <button className="btn btn-ghost">清理</button>
        </div>
      </div>

      <div className="form-section">
        <h2>关于</h2>
        <div className="row">
          <span className="label">版本</span>
          <div className="ctl"><span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>0.5.0 · MIT</span></div>
        </div>
      </div>
    </SettingsShell>
  );
}