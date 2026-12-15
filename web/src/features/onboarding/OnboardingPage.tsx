import { t } from "../../i18n";
import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ApiError, automationApi, librariesApi, scanApi } from "../../api/client";
import { Link, useNavigate } from "react-router-dom";
import { AppShell } from "../../components/AppShell";
import { useLibrary } from "../../state/library";
import { rememberPendingScanJob, type PendingScanJob } from "../jobs/jobResume";
import { inTauri, pickDirectory } from "../../lib/tauri";

export const DEFAULT_LIBRARY_NAME = "我的音乐";

/** 建库这一步要用到的外部动作，全部由调用方注入（便于对行为求真值）。 */
export interface OnboardingDeps {
  createLibrary: (name: string, dir: string) => Promise<{ id: number }>;
  /** 启动扫描，返回后台作业 id（后端是异步的；老实现可能不给 id）。 */
  runScan: (libraryId: number) => Promise<number | undefined>;
  setLevel: (level: number) => Promise<unknown>;
  /** 让 ["libraries"] 重新取数 —— 库切换器与顶栏才会立刻看到新库。 */
  refreshLibraries: () => Promise<unknown>;
  /** 切到新库（必须在 refreshLibraries 之后）。 */
  selectLibrary: (libraryId: number) => void;
  /** 记下建库时那条扫描作业，曲库页挂载后接上。 */
  rememberScanJob: (job: PendingScanJob) => void;
  storeLibraryId: (libraryId: number) => void;
}

export interface OnboardingResult {
  libraryId: number;
  /** 后台扫描作业 id；后端没给就是 null */
  jobId: number | null;
}

/**
 * 建库 → 扫描 → 切到新库（#482）。
 *
 * 修的是什么：原来 `start` 只做了「创建 + 触发扫描 + localStorage + 跳转」，
 * 但建库会让 `["libraries"]` 与各派生数据全部过期，而没人去重取；
 * 扫描又是后台作业，跳转后没人接它的进度。结果新用户看到的是
 * 「未建库 / 0 首」+ 库切换器里没有新库，等多久都不收敛，只能 F5。
 *
 * 顺序是行为的一部分：
 * 1. 库列表先在 action 里重取，`selectLibrary` 才认得出这个 id；
 * 2. 扫描作业**最后**记 —— 前面任何一步失败都不该留下一条没人接的作业。
 */
export async function startOnboarding(
  input: { dir: string; name?: string },
  deps: OnboardingDeps,
): Promise<OnboardingResult> {
  const dir = input.dir.trim();
  if (!dir) throw new Error("music-dir-empty");
  const lib = await deps.createLibrary(input.name?.trim() || DEFAULT_LIBRARY_NAME, dir);
  const jobId = (await deps.runScan(lib.id)) ?? null;
  await deps.refreshLibraries();
  deps.storeLibraryId(lib.id);
  deps.selectLibrary(lib.id);
  if (jobId !== null) deps.rememberScanJob({ jobId, libraryId: lib.id });
  // 自动化档位不在首屏问了：沿用默认「标准 · 只补空」（与重设计前默认一致）
  await deps.setLevel(1).catch(() => {});
  return { libraryId: lib.id, jobId };
}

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
  const qc = useQueryClient();
  const { select } = useLibrary();
  const [dir, setDir] = useState("");
  const [name, setName] = useState(DEFAULT_LIBRARY_NAME);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  // 「浏览…」的提示：预览环境没有系统目录选择器
  const [hint, setHint] = useState<string | null>(null);

  const browse = async () => {
    const picked = await pickDirectory({
      title: t("音乐文件夹"),
      defaultPath: dir.trim() || undefined,
    });
    if (picked) {
      setDir(picked);
      setHint(null);
      return;
    }
    // 桌面端取消选择：保持原值不动；浏览器/容器没有原生选择器，给既有降级提示。
    if (!inTauri()) {
      setHint(t("网页预览里请直接粘贴路径；桌面端会打开系统目录选择器。"));
    }
  };

  const start = async () => {
    if (!dir.trim()) {
      setErr(t("请先填写音乐文件夹的路径"));
      return;
    }
    setBusy(true);
    setErr(null);
    try {
      await startOnboarding({ dir, name }, {
        createLibrary: (n, d) => librariesApi.create(n, d),
        runScan: async (libraryId) => (await scanApi.run({ library_id: libraryId })).job_id,
        setLevel: (level) => automationApi.setLevel(level),
        refreshLibraries: () => qc.invalidateQueries({ queryKey: ["libraries"] }),
        selectLibrary: select,
        rememberScanJob: rememberPendingScanJob,
        storeLibraryId: (id) => localStorage.setItem("mt.library", String(id)),
      });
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
                  data-testid="onb-dir-browse"
                  onClick={() => void browse()}
                >
                  {t("浏览…")}
                </button>
              </div>
              <div className="onb-hint">{t("可以选一个或多个文件夹。子文件夹也会一起扫描。")}</div>
              {hint && (
                <div className="onb-note" data-testid="onb-dir-hint">
                  {hint}
                </div>
              )}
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
