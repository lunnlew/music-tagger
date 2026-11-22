import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { Appbar } from "../../components/Appbar";
import { SmartBack } from "../../components/SmartBack";
import { t, useLang } from "../../i18n";
import { Statusbar } from "../../components/Statusbar";
import { ApiError, locksApi } from "../../api/client";
import { formDialog } from "../../components/Dialog";

const LockIco = () => (
  <svg width={13} height={13} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} strokeLinecap="round">
    <rect x="5" y="11" width="14" height="9" rx="2" />
    <path d="M8 11V8a4 4 0 0 1 8 0v3" />
  </svg>
);

/** {t("锁管理", lang)}（对照 design/locks.html）。 */
export function LocksPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const q = useQuery({ queryKey: ["locks"], queryFn: locksApi.list, retry: 1 });
  const live = q.data !== undefined;
  const items = q.data?.items ?? [];
  const [msg, setMsg] = useState<string | null>(null);
  const [flt, setFlt] = useState<string>("all");
  const rows: [string, string, string, number | null][] = live
    ? items.filter((l) => flt === "all" || l.scope === flt || l.kind === flt).map((l) => [
        l.target_key ?? l.scope,
        l.kind,
        `${t("owner")} ${l.owner}${l.expires_at ? "" : " · " + t("永久")}`,
        l.id,
      ])
    : [];
  const release = async (id: number | null) => {
    if (id === null) {
      setMsg("演示数据：接上后端后可解锁");
      return;
    }
    try {
      await locksApi.release(id);
      setMsg(`已释放锁 #${id}`);
      void qc.invalidateQueries({ queryKey: ["locks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `释放失败：HTTP ${e.status}` : "释放失败：后端不可达");
    }
  };
  return (
    <>
      <Appbar>
        <SmartBack />
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>{t("锁管理", lang)}</div>
        <div className="spacer" />
        <button className="btn btn-ghost" onClick={async () => {
          const r = await formDialog({
            title: t("新建锁"),
            body: "锁会阻止自动任务写入或移动该目标，批量操作时会跳过已锁项。",
            fields: [
              { name: "target", label: "锁定目标", type: "text", placeholder: "曲目 id，例如 5", required: true },
              {
                name: "kind",
                label: "锁类型",
                type: "select",
                defaultValue: "business",
                options: [
                  { value: "business", label: "业务锁 · 用户显式保护" },
                  { value: "engine", label: "引擎锁 · 处理中的任务持有" },
                  { value: "selfprotect", label: "自保护锁 · 防止误改关键字段" },
                ],
              },
            ],
            okText: "创建锁",
          });
          if (!r) return;
          try {
            await locksApi.create(r.kind, "track", r.target);
            setMsg(`已创建锁：${r.target}`);
            void qc.invalidateQueries({ queryKey: ["locks"] });
          } catch {
            setMsg("创建锁失败（同目标已有锁或后端不可达）");
          }
        }}>{t("新建锁", lang)}</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            {live && items.length === 0 && (
              <div className="side-note" style={{ margin: "0 8px 6px" }}>{t("当前没有任何锁；自动任务可以直接写入。")}</div>
            )}
            <div className="side-title">{t("范围", lang)}</div>
            <button className={`nav-item${flt === "all" ? " active" : ""}`} style={{ width: "100%", border: 0, background: "none", textAlign: "left" }} onClick={() => setFlt("all")}>{t("全部", lang)}<span className="count">{items.length}</span></button>
            {([["library", t("库", lang)], ["dir", t("目录", lang)], ["album", t("专辑", lang)], ["track", t("曲目", lang)], ["field", t("字段", lang)]] as const).map(([v, label]) => (
              <button key={v} className={`nav-item${flt === v ? " active" : ""}`} style={{ width: "100%", border: 0, background: "none", textAlign: "left" }} onClick={() => setFlt(v)}>
                {label}<span className="count">{items.filter((l) => l.scope === v).length}</span>
              </button>
            ))}
            <div className="side-divider" />
            <div className="side-title">{t("类型", lang)}</div>
            {([["business", t("业务锁", lang)], ["engine", t("引擎锁", lang)], ["selfprotect", t("自保护锁", lang)]] as const).map(([v, label]) => (
              <button key={v} className={`nav-item${flt === v ? " active" : ""}`} style={{ width: "100%", border: 0, background: "none", textAlign: "left" }} onClick={() => setFlt(v)}>
                {label}<span className="count">{items.filter((l) => l.kind === v).length}</span>
              </button>
            ))}
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column" }}>
          <div className="report-head">
            <h1>{t("{n} 个锁", { n: items.length })}{msg ? ` · ${msg}` : ""}</h1>
            <div className="meta">{t("锁会阻止自动任务写入或移动；批量操作前会显示「将跳过 N 个已锁定项」。")}</div>
          </div>

          <div style={{ flex: 1, overflow: "auto" }}>
            {rows.map(([target, kind, meta, id], i) => (
              <div className="lock-row" key={`${target}-${i}`}>
                <span className="lock-ico"><LockIco /></span>
                <span className="lock-target">{target}</span>
                <span className="badge none">{kind}</span>
                <span className="lock-meta">{meta}</span>
                <button className="btn btn-subtle" onClick={() => void release(id)}>{t("解锁")}</button>
              </div>
            ))}
            {live && items.length === 0 && (
              <div className="lock-row">
                <span className="lock-ico"><LockIco /></span>
                <span className="lock-target">{t("当前没有锁")}</span>
                <span className="badge ok">{t("正常")}</span>
                <span className="lock-meta">{t("写入/移动不会被拦截")}</span>
                <span />
              </div>
            )}
          </div>

          <div className="table-foot">
            <span>{t("因锁跳过：本月")} <b style={{ color: "var(--text)" }}>312</b>  {t("次")}</span>
            <span className="spacer" />
            <span>{t("跳过项会出现在任务报告里")}</span>
          </div>
        </main>

        <aside className="panel">
          <div className="help-card">
            <h3>{t("继承规则")}</h3>
            <p>{t("库 → 目录 → 专辑 → 曲目 → 字段。父级加锁，子级全部继承；子级只能加更严的锁，不能解除父级的锁。")}</p>
            <p>{t("想解锁必须回到加锁的那一层。")}</p>
          </div>
          <div className="help-card">
            <h3>{t("新建锁")}</h3>
            <p style={{ marginBottom: 10 }}>{t("先在曲库或目录里选中对象，再选锁的类型。")}</p>
            <button className="btn btn-ghost" style={{ width: "100%", justifyContent: "center" }}>
              
              {t("从选中项新建锁")}
            </button>
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span>{t("{n} 个锁", { n: items.length })}</span>
            <span className="sep" />
            <span className="hide-sm">{t("锁的增删都会进操作记录")}</span>
          </>
        }
        right={<a className="link" href="/settings-library">{t("库设置 →")}</a>}
      />
    </>
  );
}