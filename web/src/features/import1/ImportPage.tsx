import { useEffect, useMemo, useRef, useState } from "react";
import { Link } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { AppShell } from "../../components/AppShell";
import { t, useLang } from "../../i18n";
import { useTransientMessage } from "../../components/useTransientMessage";
import { ApiError, importApi, type ImportPlan, type ImportRowPlan } from "../../api/client";
import { confirmDialog } from "../../components/Dialog";
import {
  PLAN_PAGE_SIZE,
  planMoreRemaining,
  planNextLimit,
  planUsesPagedNote,
  planVisibleRows,
} from "./planPaging";
import { columnSamples } from "./columnSamples";

/** CSV 列名 → 曲库字段的自动识别表（与后端 plan_import 的字段名一致）。 */
const ALIASES: Record<string, string> = {
  path: "path",
  file: "path",
  "文件": "path",
  "路径": "path",
  title: "title",
  name: "title",
  "标题": "title",
  "歌曲": "title",
  artist: "artist",
  "艺术家": "artist",
  "歌手": "artist",
  album: "album",
  "专辑": "album",
  album_artist: "album_artist",
  "专辑艺术家": "album_artist",
  year: "year",
  "年份": "year",
  date: "year",
  track_no: "track_no",
  track: "track_no",
  "轨号": "track_no",
  genre: "genre",
  "流派": "genre",
};

/** 曲库字段下拉的全部选项（第一个是「不导入」）。 */
const TARGETS: [string, string][] = [
  ["__skip", "不导入"],
  ["path", "路径"],
  ["title", "标题"],
  ["artist", "艺术家"],
  ["album", "专辑"],
  ["album_artist", "专辑艺术家"],
  ["year", "年份"],
  ["track_no", "音轨号"],
  ["genre", "流派"],
];
const targetLabel = (v: string) => TARGETS.find(([k]) => k === v)?.[1] ?? v;

/** 冲突策略：一个决定，三句话说明。 */
const CONFLICTS: { key: "fill" | "skip" | "overwrite"; title: string; desc: string }[] = [
  { key: "fill", title: "仅补空（推荐）", desc: "只往空的字段里填值，曲库已有的标签不动" },
  { key: "skip", title: "跳过已存在", desc: "曲库已有标签的曲目整行跳过，不做任何更新" },
  { key: "overwrite", title: "覆盖已有值", desc: "用 CSV 里的值覆盖曲库已有的标签" },
];

/** 步骤名（步骤条用）。 */
const STEP_NAMES = ["选文件", "冲突策略", "列映射", "预览写入"];

/** 后端 matched 标识 → 中文（不能把 exact/fields/none 露给用户）。 */
const matchedLabel = (m: string, lang: ReturnType<typeof useLang>) => {
  if (m.endsWith("-skip")) return t("因冲突跳过", lang);
  if (m === "exact") return t("按路径命中", lang);
  if (m === "fields") return t("按 标题+艺术家+专辑 命中", lang);
  if (m === "none") return t("未命中（无对应文件）", lang);
  return m;
};

const actionLabel = (a: string, lang: ReturnType<typeof useLang>) =>
  a === "update" ? t("更新", lang) : a === "create" ? t("不新建", lang) : t("跳过", lang);
const actionTone = (a: string) => (a === "update" ? "pill-ok" : "pill-none");

const fmtBytes = (n: number) => {
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  if (n >= 1024) return `${(n / 1024).toFixed(0)} KB`;
  return `${n} B`;
};

type Step = 1 | 2 | 3 | 4;

/** 导入（保留 /import 路由与全部逻辑）：分步向导，一次只做一个决定。 */
export function ImportPage() {
  const lang = useLang();
  const fileRef = useRef<HTMLInputElement>(null);
  const libRef = useRef<HTMLInputElement>(null);
  const [fileName, setFileName] = useState<string | null>(null);
  const [fileSize, setFileSize] = useState(0);
  const [content, setContent] = useState("");
  const [map, setMap] = useState<Record<string, string>>({});
  const [conflict, setConflict] = useState<"fill" | "skip" | "overwrite">("fill");
  const [plan, setPlan] = useState<ImportPlan | null>(null);
  /** 第 4 步预览「显示多少行」（#944）：换文件 / 重新预演都回到第一页。 */
  const [planLimit, setPlanLimit] = useState(PLAN_PAGE_SIZE);
  const [busy, setBusy] = useState(false);
  const [step, setStep] = useState<Step>(1);
  const [mtlibMsg, setMtlibMsg] = useState<string | null>(null);
  const [msg, setMsg] = useTransientMessage(6000);
  const qc = useQueryClient();

  const hasContent = content.trim().length > 0;

  /* ---- 第 4 步预览的分页（#944） ---- */
  // 计划一次就全在内存里，这里不改请求，只抬起「显示多少行」这一个数。
  const planRows = plan?.rows ?? [];
  const planShown = planVisibleRows(planRows, planLimit);
  const planRemaining = planMoreRemaining(planLimit, planRows.length);

  // 换文件 / 重新预演后回到第一页：把上一次的翻页状态带过来会让人以为
  // 新版计划也「已经翻到 800 行」，而实际上那 800 行是旧计划的。
  useEffect(() => {
    setPlanLimit(PLAN_PAGE_SIZE);
  }, [plan]);

  /* ---- 本地解析：表头 / 数据行 / 每列样例值 / 自动识别 ---- */
  const header = useMemo(() => {
    const first = content.trim().split(/\r?\n/)[0];
    return first ? first.split(",").map((h) => h.replace(/^\uFEFF/, "").trim()) : [];
  }, [content]);

  const parsed = useMemo(() => {
    if (!content.trim()) return [] as string[][];
    return content
      .trim()
      .split(/\r?\n/)
      .slice(1)
      .filter((l) => l.trim().length > 0)
      .map((l) => l.split(",").map((s) => s.trim()));
  }, [content]);

  const guess = useMemo(() => {
    const g: Record<string, string> = {};
    for (const h of header) g[h] = ALIASES[h.toLowerCase()] ?? ALIASES[h] ?? "__skip";
    return g;
  }, [header]);

  // #954：样例值取整列第一个非空值，不再只看第一行（第一行空会让用户误以为映射错列）。
  const sample = useMemo(() => columnSamples(header, parsed), [header, parsed]);

  const colOf = (target: string) => header.find((h) => (map[h] ?? guess[h]) === target) ?? null;
  const valueOf = (vals: string[], target: string) => {
    const h = colOf(target);
    return h ? vals[header.indexOf(h)] ?? "" : "";
  };

  /** 解析预览（前 6 行）：会写哪些字段 + 变更量摘要（+写入 / −覆盖清掉）。 */
  const previews = useMemo(() => {
    return parsed.slice(0, 6).map((vals) => {
      let add = 0;
      let del = 0;
      for (const h of header) {
        const tg = map[h] ?? guess[h];
        if (tg === "__skip" || tg === "path") continue;
        if ((vals[header.indexOf(h)] ?? "").trim()) add += 1;
        else if (conflict === "overwrite") del += 1;
      }
      return {
        file: valueOf(vals, "path") || vals[0] || "",
        title: valueOf(vals, "title"),
        artist: valueOf(vals, "artist"),
        year: valueOf(vals, "year"),
        add,
        del,
      };
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [parsed, header, map, guess, conflict]);

  /* ---- 逻辑（原样保留）---- */
  /** 发给后端的映射 = 用户改过的 + 没改过的自动识别（与旧版 autoMap 一致）。 */
  const effMap = () => {
    const m: Record<string, string> = {};
    for (const h of header) m[h] = map[h] ?? guess[h] ?? "__skip";
    return m;
  };

  const pick = async (f: File | null) => {
    if (!f) return;
    setFileName(f.name);
    setFileSize(f.size);
    const text = await f.text();
    setContent(text);
    const heads = text.trim().split(/\r?\n/)[0]?.split(",").map((h) => h.replace(/^\uFEFF/, "").trim()) ?? [];
    const next: Record<string, string> = {};
    for (const h of heads) next[h] = ALIASES[h.toLowerCase()] ?? ALIASES[h] ?? "__skip";
    setMap(next);
    setPlan(null);
    setMsg(t("已读取 {n} 行数据，正在第 1 步", { n: Math.max(0, text.trim().split(/\r?\n/).length - 1) }, lang));
  };

  const runPlan = async () => {
    if (!content.trim()) {
      setMsg(t("先选择 CSV 文件或粘贴内容", lang));
      return;
    }
    setBusy(true);
    try {
      const p = await importApi.plan(content, effMap(), conflict);
      setPlan(p);
      setMsg(
        t("预演完成：更新 {u} 行 · 无对应文件 {c} 行 · 跳过 {s} 行", { u: p.update, c: p.create, s: p.skip }, lang),
      );
    } catch (e) {
      setMsg(e instanceof ApiError ? `${t("预演失败", lang)}：HTTP ${e.status}` : `${t("预演失败", lang)}：${t("后端不可达", lang)}`);
    } finally {
      setBusy(false);
    }
  };

  const runApply = async () => {
    if (!plan) {
      setMsg(t("先预演再执行", lang));
      return;
    }
    const go = await confirmDialog({
      title: t("执行导入：更新 {n} 行？", { n: plan.update }, lang),
      body:
        plan.create > 0
          ? t(
              "会写入数据库并生成版本记录，可整批回退。\n没有对应文件的 {c} 行会跳过（本版本不新建曲目），另有 {s} 行按冲突策略跳过。",
              { c: plan.create, s: plan.skip },
              lang,
            )
          : t("会写入数据库并生成版本记录，可整批回退。\n跳过 {s} 行。", { s: plan.skip }, lang),
      okText: t("开始写入", lang),
      danger: true,
    });
    if (!go) return;
    setBusy(true);
    try {
      const r = await importApi.apply(content, effMap(), conflict);
      setMsg(
        t("导入完成：更新 {u} · 跳过 {s} · 失败 {f}", { u: r.updated, s: r.skipped, f: r.failed }, lang) +
          (r.errors.length ? ` · ${r.errors[0]}` : ""),
      );
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? `${t("执行失败", lang)}：HTTP ${e.status}${e.status === 403 ? `（${t("只读模式不允许写入", lang)}）` : ""}`
          : `${t("执行失败", lang)}：${t("后端不可达", lang)}`,
      );
    } finally {
      setBusy(false);
    }
  };

  /* ---- 步骤流 ---- */
  const stepOk = (s: number) => s === 1 || hasContent;
  const goStep = (s: Step) => {
    if (s < step || stepOk(s)) setStep(s);
  };
  // 进入第 4 步时自动跑一次预演，统计与明细才有数
  useEffect(() => {
    if (step === 4 && hasContent && !plan && !busy) void runPlan();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [step]);

  const nextStep = () => {
    if (step < 4) setStep((step + 1) as Step);
  };

  return (
    <AppShell
      barRight={
        <Link className="btn btn-ghost" to="/library">
          {t("返回曲库", lang)}
        </Link>
      }
      statusLeft={
        <>
          <span>{t("已解析", lang)} <span data-testid="import-parsed" className="num">{parsed.length.toLocaleString()}</span> {t("行", lang)}</span>
          <span className="sep" />
          <span>{t("导入只写数据库，不修改音频文件", lang)}</span>
        </>
      }
      statusRight={
        <Link className="link" to="/export">
          {t("导出 →", lang)}
        </Link>
      }
    >
      {/* #486 验收 3：无视觉页标题的屏补只给读屏的 h1。 */}
      <h1 className="visually-hidden">{t("导入", lang)}</h1>
      {/* 步骤条：完成的打 ✓、当前的加粗高亮；点前面的步骤能回去 */}
      <div className="stepbar">
        {STEP_NAMES.map((name, i) => {
          const n = (i + 1) as Step;
          const done = stepOk(n) && n < step;
          return (
            <span key={name} style={{ display: "inline-flex", alignItems: "center", gap: "var(--s2)", flex: "none" }}>
              {i > 0 && <span className="sline" />}
              <button
                type="button"
                data-testid={`import-step-${n}`}
                className={`sstep${done ? " done" : ""}${n === step ? " now" : ""}`}
                onClick={() => goStep(n)}
                disabled={!stepOk(n)}
                title={stepOk(n) ? undefined : t("先完成前面的步骤", lang)}
              >
                <span className="n">{done ? "✓" : n}</span>
                <span className="l">
                  {n} {t(name, lang)}
                </span>
              </button>
            </span>
          );
        })}
        <span className="spacer" />
        <span className="pm">
          {t("第 {n} 步 / 共 4 步", { n: step }, lang)}
          {step > 1 ? ` · ${t("前面的步骤已确认，点步骤名可回去改", lang)}` : ""}
        </span>
      </div>

      <div className="s6-body">
        {msg && <div className="warnbar" data-testid="import-msg">{msg}</div>}

        <div className="s6-cols imp-cols">

          {/* 当前步骤的内容 */}
          <section className="imp-pane">
            {/* 已选文件摘要：原来显示在左侧「已完成步骤」卡片里，
                那列删掉后信息不能丢，挪到当前步骤顶部一行。 */}
            {hasContent && (
              <div className="imp-sel">
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9}>
                  <path d="M14 3v5h5M6 3h9l5 5v13H6z" />
                </svg>
                <span className="fname" title={fileName ?? undefined}>
                  {fileName ?? t("粘贴的 CSV 内容", lang)}
                </span>
                {fileSize > 0 && <span className="meta num">{fmtBytes(fileSize)}</span>}
                <span className="meta num">
                  {parsed.length.toLocaleString()} {t("行", lang)}
                </span>
              </div>
            )}
            {/* 第 1 步：选文件 */}
            {step === 1 && (
              <>
                <div className="ph">
                  <span className="pt">{t("第 1 步 · 选择文件", lang)}</span>
                  <span className="pm">{t("选择 CSV 文件，或把内容直接粘贴到下面的框里", lang)}</span>
                </div>
                <input
                  ref={fileRef}
                  data-testid="import-file-csv"
                  type="file"
                  accept=".csv,text/csv,text/plain"
                  style={{ display: "none" }}
                  onChange={(e) => void pick(e.target.files?.[0] ?? null)}
                />
                <div style={{ display: "flex", gap: "var(--s2)", marginBottom: "var(--s3)" }}>
                  <button className="btn btn-primary" data-testid="import-file-pick" onClick={() => fileRef.current?.click()}>
                    {t("选择 CSV 文件…", lang)}
                  </button>
                  {hasContent && (
                    <button className="btn" data-testid="import-step-next-inline" onClick={() => setStep(2)}>
                      {t("下一步", lang)}
                    </button>
                  )}
                </div>
                <textarea
                  data-testid="import-paste"
                  className="imp-paste"
                  value={content}
                  onChange={(e) => {
                    setContent(e.target.value);
                    setPlan(null);
                  }}
                  placeholder={"path,title,artist,album,year\nmusic/01.flac,冲开一切,Beyond,黄家驹原作精选集,2005"}
                />
                <p className="wnote" style={{ margin: "var(--s2) 0 0" }}>
                  {t("列名会自动识别（如 title / 标题 → 曲库的「标题」字段），下一步可再调整。", lang)}
                </p>

                <div className="ph2" style={{ marginTop: "var(--s4)" }}>
                  <span className="pt">{t("导入 .mtlib 库定义", lang)}</span>
                  <span className="pm">{t("只登记库与根目录，不改动音乐文件", lang)}</span>
                </div>
                <input
                  ref={libRef}
                  data-testid="import-file-mtlib"
                  type="file"
                  accept=".mtlib,application/json"
                  style={{ display: "none" }}
                  onChange={(e) => {
                    const f = e.target.files?.[0];
                    if (!f) return;
                    void f.text().then(async (text) => {
                      try {
                        const r = await importApi.mtlib(text);
                        setMtlibMsg(t("已导入 {a} 个库，{b} 个已存在", { a: r.created, b: r.existed }, lang));
                        void qc.invalidateQueries({ queryKey: ["libraries"] });
                      } catch (err) {
                        // 后端的 400 报文是 JSON 解析器的原始输出（"expected ident at line 1 column 2"），
                        // 直接摆给用户既看不懂也不知道下一步。统一说「文件不对」，原文留给控制台排查。
                        console.warn("mtlib import failed", err);
                        setMtlibMsg(t("导入失败：不是有效的 .mtlib 文件（应为 JSON）", lang));
                      }
                    });
                  }}
                />
                <div>
                  <button className="btn" onClick={() => libRef.current?.click()}>
                    {t("选择 .mtlib 文件", lang)}
                  </button>
                </div>
                {mtlibMsg && (
                  <p className="wnote" data-testid="import-mtlib-msg" style={{ margin: "var(--s2) 0 0" }}>
                    {mtlibMsg}
                  </p>
                )}
              </>
            )}

            {/* 第 2 步：冲突策略 */}
            {step === 2 && (
              <>
                <div className="ph">
                  <span className="pt">{t("第 2 步 · 冲突策略", lang)}</span>
                  <span className="pm">{t("CSV 的值和曲库已有标签不一致时，听谁的", lang)}</span>
                </div>
                {CONFLICTS.map((c) => (
                  <button
                    key={c.key}
                    type="button"
                    data-testid={`import-conflict-${c.key}`}
                    className={`copt${conflict === c.key ? " on" : ""}`}
                    style={{ marginBottom: "var(--s2)" }}
                    onClick={() => {
                      setConflict(c.key);
                      setPlan(null);
                    }}
                  >
                    <span>
                      <span className="ct">{t(c.title, lang)}</span>
                      <span className="cs" style={{ display: "block" }}>
                        {t(c.desc, lang)}
                      </span>
                    </span>
                    {conflict === c.key && <span className="pill pill-done">{t("当前选择", lang)}</span>}
                  </button>
                ))}
              </>
            )}

            {/* 第 3 步：列映射 */}
            {step === 3 && (
              <>
                <div className="ph">
                  <span className="pt">{t("第 3 步 · 列映射", lang)}</span>
                  <span className="pm">
                    {t("CSV 共 {n} 列；每列决定它落到曲库的哪个字段", { n: header.length }, lang)}
                  </span>
                </div>
                {header.length === 0 ? (
                  <div className="wnote">{t("先在第 1 步选择文件或粘贴内容", lang)}</div>
                ) : (
                  <table className="map">
                    <thead>
                      <tr>
                        <th style={{ width: 140 }}>{t("CSV 列", lang)}</th>
                        <th>{t("样例值", lang)}</th>
                        <th style={{ width: 28 }} />
                        <th style={{ width: 150 }}>{t("曲库字段", lang)}</th>
                        <th style={{ width: 110 }}>{t("状态", lang)}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {header.map((h, i) => {
                        const cur = map[h] ?? guess[h] ?? "__skip";
                        const auto = guess[h] ?? "__skip";
                        const tone = cur === "__skip" ? "pill-none" : cur === auto ? "pill-ok" : "pill-pending";
                        return (
                          <tr key={h}>
                            <td className="mono" title={h}>{h}</td>
                            <td title={sample[i]}>{sample[i] || "—"}</td>
                            <td className="ar">
                              <svg className="icon" viewBox="0 0 24 24">
                                <path d="M5 12h14m-5-5 5 5-5 5" />
                              </svg>
                            </td>
                            <td>
                              <select
                                data-testid={`import-map-select-${i}`}
                                className="fsel"
                                style={{ maxWidth: 150, width: "100%" }}
                                value={cur}
                                onChange={(e) => {
                                  setMap((m) => ({ ...m, [h]: e.target.value }));
                                  setPlan(null);
                                }}
                              >
                                {TARGETS.map(([v, label]) => (
                                  <option key={v} value={v}>
                                    {t(label, lang)}
                                  </option>
                                ))}
                              </select>
                            </td>
                            <td>
                              <span className={`pill ${tone}`}>
                                {cur === "__skip"
                                  ? t("不导入", lang)
                                  : cur === auto
                                    ? t("已自动识别", lang)
                                    : t("需确认", lang)}
                              </span>
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                )}

                {header.length > 0 && (
                  <>
                    <div className="ph2">
                      <span className="pt">{t("解析结果预览", lang)}</span>
                      <span className="pm">{t("前 6 行 · 只列出这次会动到的字段", lang)}</span>
                    </div>
                    <table className="prev prevfix">
                      <thead>
                        <tr>
                          <th style={{ width: "38%" }}>{t("文件", lang)}</th>
                          <th style={{ width: 105 }}>{t("标题", lang)}</th>
                          <th style={{ width: 95 }}>{t("艺术家", lang)}</th>
                          <th style={{ width: 65 }}>{t("年份", lang)}</th>
                          <th style={{ width: 85 }}>{t("变化", lang)}</th>
                        </tr>
                      </thead>
                      <tbody>
                        {previews.map((p, i) => (
                          <tr key={i} data-testid="import-preview-row">
                            <td className="mono" title={p.file}>{p.file || "—"}</td>
                            <td>{p.title || <span className="muted">—</span>}</td>
                            <td>{p.artist || <span className="muted">—</span>}</td>
                            <td className="num">{p.year || <span className="muted">—</span>}</td>
                            <td>
                              <span className="delta">
                                {p.add > 0 && <span className="add">+{p.add}</span>}
                                {p.del > 0 && (
                                  <>
                                    {" "}
                                    <span className="del">−{p.del}</span>
                                  </>
                                )}
                                {p.add === 0 && p.del === 0 && <span className="muted">—</span>}
                              </span>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                    <p className="wnote" style={{ margin: "var(--s2) 0 0" }}>
                      {t("「+」表示会新增或改写的字段，「−」表示会被清空的字段。", lang)}
                    </p>
                  </>
                )}
              </>
            )}

            {/* 第 4 步：预览写入 */}
            {step === 4 && (
              <>
                <div className="ph">
                  <span className="pt">{t("第 4 步 · 预览写入", lang)}</span>
                  <span className="pm">{t("逐行确认会发生什么，确认后才写入", lang)}</span>
                </div>
                {plan?.create_unsupported && plan.create > 0 && (
                  <div className="warnbar" data-testid="import-create-unsupported">
                    <span style={{ flex: 1 }}>
                      {t(
                        "没有对应文件的 {n} 行不会新建：本版本导入只更新已存在的曲目，这些行会记为跳过。",
                        { n: plan.create },
                        lang,
                      )}
                    </span>
                  </div>
                )}
                <table className="prev prevfix">
                  <thead>
                    <tr>
                      <th style={{ width: "42%" }}>{t("CSV 文件", lang)}</th>
                      <th style={{ width: 150 }}>{t("曲库匹配", lang)}</th>
                      <th style={{ width: 80 }}>{t("动作", lang)}</th>
                      <th>{t("变更字段", lang)}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {planShown.map((r: ImportRowPlan, i: number) => (
                      <tr key={`${r.csv_path}-${i}`} data-testid="import-plan-row">
                        <td className="mono" title={r.csv_path}>{r.csv_path}</td>
                        <td>{t(matchedLabel(r.matched, lang), lang)}</td>
                        <td>
                          <span className={`pill ${actionTone(r.action)}`}>{t(actionLabel(r.action, lang), lang)}</span>
                        </td>
                        <td title={r.fields.map((f) => t(targetLabel(f), lang)).join("、")}>
                          {r.fields.length > 0
                            ? r.fields.slice(0, 4).map((f) => t(targetLabel(f), lang)).join("、") +
                              (r.fields.length > 4 ? t(" 等 {n} 项", { n: r.fields.length }, lang) : "")
                            : "—"}
                        </td>
                      </tr>
                    ))}
                    {!plan && (
                      <tr>
                        <td colSpan={4}>
                          <span className="muted">{busy ? t("正在预演…", lang) : t("尚无预演结果", lang)}</span>
                        </td>
                      </tr>
                    )}
                  </tbody>
                </table>
                <p className="wnote" style={{ margin: "var(--s2) 0 0" }}>
                  {planUsesPagedNote(planRows.length)
                    ? t("已显示 {n} / 共 {m} 条", { n: planShown.length, m: planRows.length }, lang)
                    : t("预演共 {n} 行，此处显示前 200 行；确认无误后点右下角「执行导入」。", { n: planRows.length }, lang)}
                </p>
                {planRemaining > 0 && (
                  <button
                    className="btn"
                    data-testid="import-plan-more"
                    style={{ marginTop: "var(--s2)" }}
                    onClick={() => setPlanLimit((cur) => planNextLimit(cur, planRows.length))}
                    disabled={busy}
                  >
                    {t("加载更多", lang)}（{planRemaining.toLocaleString("zh-CN")}）
                  </button>
                )}
              </>
            )}
          </section>
        </div>

        {/* 底部统计条 */}
        <div className="imp-stats">
          <div className="ist upd">
            <span className="v num">{plan ? plan.update.toLocaleString() : "—"}</span>
            <span className="k">{t("首将更新", lang)}</span>
          </div>
          <div className="ist new">
            <span className="v num">{plan ? plan.create.toLocaleString() : "—"}</span>
            <span className="k">{t("首无对应文件", lang)}</span>
          </div>
          <div className="ist skip">
            <span className="v num">{plan ? plan.skip.toLocaleString() : "—"}</span>
            <span className="k">{t("首将跳过", lang)}</span>
          </div>
          <div className="ist">
            <span className="v num">{parsed.length.toLocaleString()}</span>
            <span className="k">{t("行已解析", lang)}</span>
          </div>
          <span className="spacer" />
          <span className="note">{t("导入只写数据库，不修改音频文件", lang)}</span>
          {step > 1 && (
            <button className="btn" data-testid="import-prev" onClick={() => setStep((step - 1) as Step)} disabled={busy}>
              {t("上一步", lang)}
            </button>
          )}
          {step < 4 ? (
            <button
              className="btn btn-primary btn-lg"
              data-testid="import-next"
              onClick={() => (step === 3 ? setStep(4) : nextStep())}
              disabled={!hasContent}
            >
              {step === 3 ? t("下一步：预览写入", lang) : t("下一步", lang)}
            </button>
          ) : (
            <button className="btn btn-primary btn-lg" data-testid="import-apply" onClick={() => void runApply()} disabled={busy || !plan}>
              {busy ? t("处理中…", lang) : t("执行导入", lang)}
            </button>
          )}
        </div>
      </div>
    </AppShell>
  );
}
