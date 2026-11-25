import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { t, useLang } from "../../i18n";
import { auditApi, automationApi } from "../../api/client";

/** 自动化设置（对照 design/settings-automation.html）。 */
export function SettingsAutomationPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const cfg = useQuery({ queryKey: ["automation-cfg"], queryFn: automationApi.cfg, retry: 1 });
  const st = useQuery({ queryKey: ["automation-state"], queryFn: automationApi.state, retry: 1 });
  const level = cfg.data?.level ?? 1;
  const autoScan = cfg.data?.auto_scan ?? false;
  const intervalMin = cfg.data?.auto_scan_interval_min ?? 30;
  const lastScan = cfg.data?.auto_scan_last ?? 0;
  const pref = (k: string, d: string) => localStorage.getItem(k) ?? d;
  const [lb, setLb] = useState(() => Number(pref("mt.lb", "0.99")));
  const [twoSignals, setTwoSignals] = useState(() => pref("mt.two_signals", "1") === "1");
  const [sample, setSample] = useState(() => Number(pref("mt.sample_pct", "1")));
  const [queueMax, setQueueMax] = useState(() => Number(pref("mt.queue_max", "200")));
  const [fuse, setFuse] = useState(() => pref("mt.fuse", "1") === "1");
  const [manual, setManual] = useState(() => pref("mt.manual_resume", "1") === "1");
  const [watch, setWatch] = useState(() => pref("mt.watch", "1") === "1");
  const [win, setWin] = useState(() => pref("mt.window", "02:00-06:00"));
  const [batch, setBatch] = useState(() => pref("mt.batch", "500"));
  const save = (k: string, v: string) => localStorage.setItem(k, v);
  // 抽检待办：自动写入每 N 条抽一条，用户判「对/错」→ 精度统计 → 熔断
  const audit = useQuery({
    queryKey: ["audit-pending"],
    queryFn: auditApi.pending,
    retry: 0,
  });
  const [judging, setJudging] = useState<number | null>(null);
  const [auditMsg, setAuditMsg] = useState<string | null>(null);
  const judge = async (trackId: number, correct: boolean) => {
    setJudging(trackId);
    setAuditMsg(null);
    try {
      await auditApi.verdict(trackId, correct);
      void audit.refetch();
      void st.refetch();
    } catch {
      setAuditMsg(t("判定失败：后端不可达", lang));
    } finally {
      setJudging(null);
    }
  };
  const pick = async (n: number) => {
    await automationApi.save({ level: n }).catch(() => {});
    void qc.invalidateQueries({ queryKey: ["automation-cfg"] });
  };
  return (
    <SettingsShell
      active="automation"
      rightExtra={<span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>{t("改动立即生效")}</span>}
      aside={
        <>
          <div className="help-card">
            <h3>{t("最近 7 天", lang)}</h3>
            <div className="kpi"><span>{t("抽样数")}</span><b>{st.data?.samples ?? "—"}</b></div>
            <div className="kpi"><span>{t("抽检精度")}</span><b style={{ color: "var(--success)" }}>{st.data?.lb != null ? `${(st.data.lb * 100).toFixed(1)}%` : "—"}</b></div>
            <div className="kpi"><span>{t("正确数")}</span><b>{st.data?.correct ?? "—"}</b></div>
            <div className="kpi"><span>{t("熔断状态")}</span><b>{st.data?.state ?? "—"}</b></div>
            <div className="kpi"><span>{t("当前级别")}</span><b>L{level}</b></div>
          </div>
          <div className="help-card">
            <h3>{t("为什么默认只补空？", lang)}</h3>
            <p>{t("补空是「加法」，写错只是多个错值；覆盖是「减法」，会抹掉原本正确的信息。竞品最严重的数据事故都发生在覆盖式批量写入上。", lang)}</p>
            <p>{t("当前实现里 L2/L3 覆盖已有字段需要置信度达标；抽检与熔断还没接上写入判定。", lang)}</p>
          </div>
        </>
      }
    >
      <div className="form-section">
        <h2>{t("自动化级别", lang)}</h2>
        <p className="desc">
          {t("级别越高，机器能替你做的事越多、门槛越松。没有任何级别会不经确认就改文件。")}
        </p>
        <div className="radio-cards rcards-4">
          {[
            [0, "L0 只建议", t("不动文件，全部进复核")],
            [1, "L1 只补空", t("推荐，只填空白字段（置信度 ≥90%）")],
            [2, "L2 写入", t("可以覆盖已有字段（置信度 ≥90%）")],
            [3, "L3 批量写", t("覆盖门槛更松（≥85%），自动化更多")],
          ].map(([n, b, sub]) => (
            <button
              key={String(n)}
              className={`rcard${level === n ? " on" : ""}`}
              style={{ textAlign: "left", background: "none" }}
              onClick={() => void pick(Number(n))}
            >
              <b>{t(String(b))}</b>
              <span>{sub}</span>
            </button>
          ))}
        </div>
      </div>

      <div className="form-section">
        <h2>{t("判定阈值", lang)}</h2>
        <p className="desc">{t("低于阈值的进复核队列，不会被写入。")}</p>
        <div className="row">
          <span className="label">{t("最低置信度", lang)}</span>
          <div className="ctl slider"><input type="range" min={90} max={100} value={Math.round(lb * 100)} onChange={(e) => { const v = Number(e.target.value) / 100; setLb(v); save("mt.lb", String(v)); }} /><span className="num">{lb.toFixed(2)}</span></div>
        </div>
        <div className="row">
          <span className="label">{t("要求多信号一致", lang)}{t("标题 / 时长 / 轨号至少两项", lang)}</span>
          <div className="ctl"><button className={`switch${twoSignals ? " on" : ""}`} style={{ border: 0, background: "none" }} aria-label="多信号一致" onClick={() => { const v = !twoSignals; setTwoSignals(v); save("mt.two_signals", v ? "1" : "0"); }} /></div>
        </div>
        <div className="row">
          <span className="label">{t("抽检比例", lang)}</span>
          <div className="ctl slider"><input type="range" min={0} max={5} value={sample} onChange={(e) => { const v = Number(e.target.value); setSample(v); save("mt.sample_pct", String(v)); }} /><span className="num">{sample}%</span></div>
        </div>
        <div className="row">
          <span className="label">{t("每日复核队列上限", lang)}</span>
          <div className="ctl slider"><input type="range" min={50} max={500} value={queueMax} onChange={(e) => { const v = Number(e.target.value); setQueueMax(v); save("mt.queue_max", String(v)); }} /><span className="num">{queueMax}</span></div>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("熔断与恢复", lang)}</h2>
        <p className="desc">{t("抽检精度跌破阈值时，自动降回 L1 并通知你。")}</p>
        <div className="row">
          <span className="label">{t("自动熔断", lang)}</span>
          <div className="ctl"><button className={`switch${fuse ? " on" : ""}`} style={{ border: 0, background: "none" }} aria-label={t("自动熔断")} onClick={() => { const v = !fuse; setFuse(v); save("mt.fuse", v ? "1" : "0"); }} /></div>
          <span className="val">{t("连续 2 批 &lt; 99%")}</span>
        </div>
        <div className="row">
          <span className="label">{t("恢复需手动确认", lang)}</span>
          <div className="ctl"><button className={`switch${manual ? " on" : ""}`} style={{ border: 0, background: "none" }} aria-label={t("恢复需手动确认")} onClick={() => { const v = !manual; setManual(v); save("mt.manual_resume", v ? "1" : "0"); }} /></div>
          <span className="val">{t("避免抖动")}</span>
        </div>
        <div className="row">
          <span className="label">{t("当前状态")}</span>
          <div className="ctl" style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <span className={"badge " + (st.data?.state === "Suspended" ? "warn" : "ok")}>
              {st.data?.state === "Suspended"
                ? t("已熔断")
                : st.data?.state === "Probation"
                  ? t("观察期")
                  : t("正常")}
            </span>
            <span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>
              {st.data?.samples
                ? t("已抽检 {n} 条，正确 {c} 条", { n: st.data.samples, c: st.data.correct })
                : t("还没有抽检样本")}
            </span>
          </div>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("抽检待办")}</h2>
        <p className="desc">
          {t(
            "自动写入的条目会按比例抽出来让你核对。判「错」会拉低抽检精度，精度跌破阈值就会自动熔断、暂停自动写入。",
          )}
        </p>
        {auditMsg && (
          <div className="side-note" style={{ padding: "0 0 6px" }}>
            {auditMsg}
          </div>
        )}
        {(audit.data?.items ?? []).length === 0 ? (
          <div className="side-note" style={{ padding: "0 0 6px" }}>
            {t("暂时没有待抽检的条目")}
          </div>
        ) : (
          <div>
            {(audit.data?.items ?? []).map((it) => (
              <div className="row" key={it.track_id}>
                <span className="label">
                  {it.title || t("（无标题）")}
                  {it.artist ? " · " + it.artist : ""}
                </span>
                <div className="ctl" style={{ display: "flex", gap: 6 }}>
                  <button
                    className="btn btn-ghost"
                    disabled={judging === it.track_id}
                    onClick={() => void judge(it.track_id, true)}
                  >
                    {t("对了")}
                  </button>
                  <button
                    className="btn btn-ghost"
                    disabled={judging === it.track_id}
                    onClick={() => void judge(it.track_id, false)}
                  >
                    {t("错了")}
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
      </div>

      <div className="form-section">
        <h2>{t("运行时", lang)}</h2>
        <div className="row">
          <span className="label">{t("监听目录", lang)}{t("新文件自动入库", lang)}</span>
          <div className="ctl"><button className={`switch${watch ? " on" : ""}`} style={{ border: 0, background: "none" }} aria-label={t("监听目录")} onClick={() => { const v = !watch; setWatch(v); save("mt.watch", v ? "1" : "0"); }} /></div>
          <span className="val">{watch ? t("监听中（后台任务接入后自动入库）") : "已关闭"}</span>
        </div>
        <div className="row">
          <span className="label">{t("大批量任务时段", lang)}</span>
          <div className="ctl"><span className="seg">
            <button className={win === "all" ? "on" : ""} onClick={() => { setWin("all"); save("mt.window", "all"); }}>{t("全天")}</button>
            <button className={win === "02:00-06:00" ? "on" : ""} onClick={() => { setWin("02:00-06:00"); save("mt.window", "02:00-06:00"); }}>02:00–06:00</button>
          </span></div>
        </div>
        <div className="row">
          <span className="label">{t("单批上限", lang)}</span>
          <div className="ctl"><span className="seg">
            {["200", "500", "1000"].map((n) => (
              <button key={n} className={batch === n ? "on" : ""} onClick={() => { setBatch(n); save("mt.batch", n); }}>{n}</button>
            ))}
          </span></div>
        </div>
      </div>
      <div className="form-section">
        <h2>{t("自动扫描")}</h2>
        <p className="desc">{t("后台定时扫描已注册的库根，任务会记录到任务中心。")}</p>
        <div className="row">
          <span className="label">{t("启用自动扫描")}</span>
          <div className="ctl">
            <button
              className={"switch" + (autoScan ? " on" : "")}
              style={{ border: 0, background: "none" }}
              aria-label={t("启用自动扫描")}
              onClick={() => {
                const v = !autoScan;
                void automationApi.save({ auto_scan: v }).then(() => void qc.invalidateQueries({ queryKey: ["automation-cfg"] }));
              }}
            />
          </div>
        </div>
        <div className="row">
          <span className="label">{t("扫描间隔")}</span>
          <div className="ctl"><span className="seg">
            {[15, 30, 60, 180].map((m) => (
              <button
                key={m}
                className={intervalMin === m ? "on" : ""}
                onClick={() => void automationApi.save({ auto_scan_interval_min: m }).then(() => void qc.invalidateQueries({ queryKey: ["automation-cfg"] }))}
              >
                {t("{n} 分钟", { n: m })}
              </button>
            ))}
          </span></div>
        </div>
        <div className="side-note" style={{ margin: "8px 0 0" }}>
          {lastScan > 0 ? t("上次自动扫描：{time}", { time: new Date(lastScan * 1000).toLocaleString() }) : t("尚未自动扫描过")}
        </div>
      </div>

    </SettingsShell>
  );
}