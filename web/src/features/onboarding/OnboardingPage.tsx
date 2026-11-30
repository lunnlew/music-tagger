import { t } from "../../i18n";
import { useState } from "react";
import { ApiError, automationApi, librariesApi, scanApi } from "../../api/client";
import { Link, useNavigate } from "react-router-dom";
import { AppShell } from "../../components/AppShell";

/**
 * 首次使用（对照 design/redesign/onboarding.html）。
 *
 * 重设计要点（SPEC R2）：
 * - 首屏只做两件事：选目录 + 一句承诺；库名称保留（可选，默认「我的音乐」），
 *   扫描方式 / 刮削力度删掉（用默认值，事后可在设置里改）。
 * - rail={false}：这一屏不要左栏，居中一张卡。
 * - 承诺条（success tint）最先看见 —— 普通用户最怕「会不会弄坏我的文件」。
 */
export function OnboardingPage() {
  const nav = useNavigate();
  const [dir, setDir] = useState("");
  const [name, setName] = useState("我的音乐");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  // 「浏览…」的提示：预览环境没有系统目录选择器
  const [hint, setHint] = useState<string | null>(null);

  const start = async () => {
    if (!dir.trim()) {
      setErr(t("请先填写音乐文件夹的路径"));
      return;
    }
    setBusy(true);
    setErr(null);
    try {
      const lib = await librariesApi.create(name || "我的音乐", dir.trim());
      await scanApi.run({ library_id: lib.id });
      // 自动化档位不在首屏问了：沿用默认「标准 · 只补空」（与重设计前默认一致）
      await automationApi.setLevel(1).catch(() => {});
      localStorage.setItem("mt.library", String(lib.id));
      nav("/library", { replace: true });
    } catch (e) {
      setErr(e instanceof ApiError ? t("建库/扫描失败：HTTP {s}", { s: e.status }) : t("建库失败：后端不可达"));
    } finally {
      setBusy(false);
    }
  };

  return (
    <AppShell rail={false}>
      <div className="onb-page">
        <div className="onb-card">
          <div className="onb-head">
            <h1>{t("把音乐文件夹交给音橱")}</h1>
            <p>{t("它会扫描你的音乐、补齐缺失的标题和专辑、下载封面。全部操作都可以撤销。")}</p>
          </div>

          <div className="onb-body">
            {/* 承诺先行：普通用户最怕「会不会弄坏我的文件」 */}
            <div className="onb-promise">
              <svg className="icon" viewBox="0 0 24 24" style={{ color: "var(--success)", marginTop: 2 }}>
                <path d="M12 22s8-4 8-10V5l-8-3-8 3v7c0 6 8 10 8 10Z" />
                <path d="m9 12 2 2 4-4" />
              </svg>
              <div>
                <div className="t">{t("只读取这个目录，不会改动你的音频文件")}</div>
                <div className="d">
                  {t(
                    "补标签的结果先写进音橱自己的数据库。你在「复核」页确认后，才可以选择写到文件里 —— 而且随时能一键还原。",
                  )}
                </div>
              </div>
            </div>

            <div className="onb-field">
              <label htmlFor="onb-dir">{t("音乐文件夹")}</label>
              <div className="onb-picker">
                <input
                  data-testid="onb-dir"
                  id="onb-dir"
                  value={dir}
                  placeholder={"E:\\Music"}
                  spellCheck={false}
                  aria-label={t("音乐文件夹")}
                  onChange={(e) => setDir(e.target.value)}
                />
                <button
                  className="btn"
                  onClick={() =>
                    setHint(
                      t("网页预览里请直接粘贴路径；桌面端会打开系统目录选择器。"),
                    )
                  }
                >
                  {t("浏览…")}
                </button>
              </div>
              <div className="onb-hint">{t("可以选一个或多个文件夹。子文件夹也会一起扫描。")}</div>
              {hint && <div className="onb-note">{hint}</div>}
              {/* TODO(P0-3)：桌面壳接入系统目录选择器后，这里改为调用 Tauri dialog */}
            </div>

            <div className="onb-field">
              <label htmlFor="onb-name">{t("库名称")}</label>
              <div className="onb-picker">
                <input
                  data-testid="onb-name"
                  id="onb-name"
                  value={name}
                  spellCheck={false}
                  style={{ fontFamily: "var(--font)" }}
                  aria-label={t("库名称")}
                  onChange={(e) => setName(e.target.value)}
                />
              </div>
              <div className="onb-hint">{t("只是给这个库起个名字，填什么都行，之后可以改。")}</div>
            </div>

            {err && (
              <div className="onb-err" role="alert" data-testid="onb-error">
                {err}
              </div>
            )}
          </div>

          <div className="onb-foot">
            <span className="onb-why">
              {t("开始扫描后，你会看到")}<b>{t("扫到了多少首、哪些没找到")}</b>{t("。")}
            </span>
            <span className="spacer" />
            <Link className="btn" to="/library" style={{ textDecoration: "none" }}>
              {t("取消")}
            </Link>
            <button data-testid="onb-submit" className="btn btn-primary" onClick={() => void start()} disabled={busy}>
              {busy ? t("建库并扫描中…") : t("开始扫描")}
            </button>
          </div>
        </div>
      </div>
    </AppShell>
  );
}
