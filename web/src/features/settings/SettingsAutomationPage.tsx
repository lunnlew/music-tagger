import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { t, useLang } from "../../i18n";
import { auditApi, automationApi, configApi } from "../../api/client";

/** 置信度档代码 → 好读的标签（档代码定义在 crates/mt-server/src/policy.rs）。 */
const BAND_LABEL: Record<string, string> = {
  "ge0.99": "≥99%",
  "0.95-0.99": "95–99%",
  "0.90-0.95": "90–95%",
  "lt0.90": "<90%",
};
const bandLabel = (band: string) => BAND_LABEL[band] ?? band;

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
  // 这些控件以前只写 localStorage —— 后端完全不知道，用户设了等于没设。
  // 现在全部接到 /api/config：读现值、改立即生效。
  const cfgAll = useQuery({ queryKey: ["config-all"], queryFn: configApi.list, retry: 1 });
  const val = (k: string, d: string) => cfgAll.data?.items.find((i) => i.key === k)?.value ?? d;
  const on = (k: string, d: boolean) => val(k, d ? "1" : "0") !== "0";
  const [cfgMsg, setCfgMsg] = useState<string | null>(null);
  const setCfg = async (k: string, v: string) => {
    try {
      await configApi.set(k, v);
      setCfgMsg(null);
    } catch {
      setCfgMsg(t("保存失败：后端不可达", lang));
    }
    void cfgAll.refetch();
  };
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
              data-testid={`auto-level-${n}`}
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
          <div className="ctl slider">
            <input
              data-testid="auto-min-confidence"
              type="range"
              min={70}
              max={100}
              value={Math.round(Number(val("policy.min_confidence", "0.9")) * 100)}
              onChange={(e) => void setCfg("policy.min_confidence", String(Number(e.target.value) / 100))}
            />
            <span className="num">{Number(val("policy.min_confidence", "0.9")).toFixed(2)}</span>
          </div>
        </div>
        <div className="row">
          <span className="label">{t("抽检批次", lang)}{t("每 N 次自动写入分层抽一批", lang)}</span>
          <div className="ctl slider">
            <input
              data-testid="auto-sample-every"
              type="range"
              min={100}
              max={5000}
              step={100}
              value={Number(val("audit.sample_every", "1000"))}
              onChange={(e) => void setCfg("audit.sample_every", String(Number(e.target.value)))}
            />
            <span className="num">{val("audit.sample_every", "1000")}</span>
          </div>
        </div>
        <div className="row">
          <span className="label">{t("复核队列上限", lang)}</span>
          <div className="ctl slider">
            <input
              data-testid="auto-review-queue-max"
              type="range"
              min={50}
              max={500}
              value={Number(val("review.queue_max", "200"))}
              onChange={(e) => void setCfg("review.queue_max", String(Number(e.target.value)))}
            />
            <span className="num">{val("review.queue_max", "200")}</span>
          </div>
        </div>
        {cfgMsg && (
          <div className="side-note" style={{ padding: "0 0 6px" }} data-testid="auto-cfg-msg">
            {cfgMsg}
          </div>
        )}
      </div>

      <div className="form-section">
        <h2>{t("熔断与恢复", lang)}</h2>
        <p className="desc">{t("抽检精度跌破阈值时，自动降回 L1 并通知你。")}</p>
        <div className="row">
          <span className="label">{t("自动熔断", lang)}</span>
          <div className="ctl">
            <button
              className={"switch" + (on("circuit.enabled", true) ? " on" : "")}
              data-testid="auto-circuit-enabled"
             
              aria-label={t("自动熔断", lang)}
              onClick={() => void setCfg("circuit.enabled", on("circuit.enabled", true) ? "0" : "1")}
            />
          </div>
          <span className="val">{t("抽检精度跌破阈值就暂停自动写入", lang)}</span>
        </div>
        <div className="row">
          <span className="label">{t("恢复需手动确认", lang)}</span>
          <div className="ctl">
            <button
              className={"switch" + (on("circuit.manual_required", true) ? " on" : "")}
              data-testid="auto-circuit-manual"
             
              aria-label={t("恢复需手动确认", lang)}
              onClick={() =>
                void setCfg(
                  "circuit.manual_required",
                  on("circuit.manual_required", true) ? "0" : "1",
                )
              }
            />
          </div>
          <span className="val">{t("避免抖动", lang)}</span>
        </div>
        <div className="row">
          <span className="label">{t("确认一批抽检", lang)}</span>
          <div className="ctl">
            <button
              className="btn btn-ghost"
              disabled={judging !== null}
              onClick={() => {
                setJudging(-1);
                void automationApi
                  .manualCheck()
                  .then(() => {
                    void st.refetch();
                    void audit.refetch();
                  })
                  .catch(() => setAuditMsg(t("确认失败：后端不可达", lang)))
                  .finally(() => setJudging(null));
              }}
            >
              {t("确认恢复资格", lang)}
            </button>
          </div>
          <span className="val">{t("熔断后要靠它才能恢复", lang)}</span>
        </div>
        <div className="row">
          <span className="label">{t("当前状态")}</span>
          <div className="ctl" style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <span data-testid="auto-state-badge" className={"badge " + (st.data?.state === "Suspended" ? "warn" : "ok")}>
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
        <h2>{t("分源 / 分档精度", lang)}</h2>
        <p className="desc">
          {t("判定抽检后按「数据源 × 置信度档 × 文件类型」累计：哪个源、哪一档在失准，看 Wilson 下界。", lang)}
        </p>
        {(st.data?.breakdown ?? []).length === 0 ? (
          <div className="side-note" style={{ padding: "0 0 6px" }} data-testid="auto-breakdown-empty">
            {t("还没有分档样本——判定几条抽检后在这里累积", lang)}
          </div>
        ) : (
          <div data-testid="auto-breakdown">
            {(st.data?.breakdown ?? []).map((b) => (
              <div className="row" key={`${b.source}|${b.band}|${b.file_kind}`}>
                <span className="label">{`${b.source} · ${bandLabel(b.band)} · ${b.file_kind}`}</span>
                <span className="val">
                  {t("{n} 条 · 正确 {c} · 下界 {lb}", {
                    n: b.samples,
                    c: b.correct,
                    lb: b.lb === null ? "—" : `${(b.lb * 100).toFixed(1)}%`,
                  })}
                </span>
              </div>
            ))}
          </div>
        )}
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
          <div className="ctl">
            <button
              className={"switch" + (on("watch.enabled", false) ? " on" : "")}
              data-testid="auto-watch-enabled"
             
              aria-label={t("监听目录", lang)}
              onClick={() => void setCfg("watch.enabled", on("watch.enabled", false) ? "0" : "1")}
            />
          </div>
          <span className="val">{on("watch.enabled", false) ? t("监听中", lang) : t("已关闭", lang)}</span>
        </div>
        <div className="row">
          <span className="label">{t("大批量任务时段", lang)}</span>
          <div className="ctl">
            <input
              className="input"
              data-testid="auto-quiet-hours"
              style={{ width: 140 }}
              placeholder="02:00-06:00"
              value={val("batch.quiet_hours", "")}
              onChange={(e) => void setCfg("batch.quiet_hours", e.target.value)}
            />
          </div>
          <span className="val">{t("窗口外不跑批量任务（留空=不限）", lang)}</span>
        </div>
        <div className="row">
          <span className="label">{t("单批上限", lang)}</span>
          <div className="ctl slider">
            <input
              data-testid="auto-batch-max-tracks"
              type="range"
              min={50}
              max={2000}
              step={50}
              value={Number(val("batch.max_tracks", "500"))}
              onChange={(e) => void setCfg("batch.max_tracks", String(Number(e.target.value)))}
            />
            <span className="num">{val("batch.max_tracks", "500")}</span>
          </div>
          <span className="val">{t("一次「全部接受」最多写多少首", lang)}</span>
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
              data-testid="auto-scan-toggle"
             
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
                data-testid={`auto-scan-interval-${m}`}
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