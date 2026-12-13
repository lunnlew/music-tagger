import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { useDebouncedDraft } from "../../components/useDebouncedDraft";
import { t, useLang } from "../../i18n";
import { auditApi, automationApi, configApi } from "../../api/client";
import { PrecisionBreakdown, precisionRows } from "./PrecisionBreakdown";
import { AuditTodoList } from "./AuditTodoList";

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
  // 滑杆/时段输入：本地草稿立即跟手，停顿 400ms 再落库（#1028）。
  const [minConf, setMinConf] = useDebouncedDraft(
    Math.round(Number(val("policy.min_confidence", "0.9")) * 100),
    (v) => void setCfg("policy.min_confidence", String(v / 100)),
  );
  const [sampleEvery, setSampleEvery] = useDebouncedDraft(
    Number(val("audit.sample_every", "1000")),
    (v) => void setCfg("audit.sample_every", String(v)),
  );
  const [queueMax, setQueueMax] = useDebouncedDraft(
    Number(val("review.queue_max", "200")),
    (v) => void setCfg("review.queue_max", String(v)),
  );
  const [quietHours, setQuietHours] = useDebouncedDraft(
    val("batch.quiet_hours", ""),
    (v) => void setCfg("batch.quiet_hours", v),
    600,
  );
  const [maxTracks, setMaxTracks] = useDebouncedDraft(
    Number(val("batch.max_tracks", "500")),
    (v) => void setCfg("batch.max_tracks", String(v)),
  );
  // 抽检待办：自动写入每 N 条抽一条，用户判「对/错」→ 精度统计 → 熔断
  const audit = useQuery({
    queryKey: ["audit-pending"],
    queryFn: auditApi.pending,
    retry: 0,
  });
  const [judging, setJudging] = useState<number | null>(null);
  const [auditMsg, setAuditMsg] = useState<string | null>(null);
  // #941：人工「立即熔断」。与「确认恢复资格」互为对偶——不等抽检失准，
  // 点一下就停自动写入（`POST /api/automation/force-suspend`）。
  const [tripping, setTripping] = useState(false);
  const [tripMsg, setTripMsg] = useState<string | null>(null);
  const trip = async () => {
    setTripping(true);
    setTripMsg(null);
    try {
      await automationApi.forceSuspend();
      void st.refetch();
      void audit.refetch();
    } catch {
      setTripMsg(t("熔断失败：后端不可达", lang));
    } finally {
      setTripping(false);
    }
  };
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
      rightExtra={<span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--color-text-muted)" }}>{t("改动立即生效")}</span>}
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
              value={minConf}
              onChange={(e) => setMinConf(Number(e.target.value))}
            />
            <span className="num">{(minConf / 100).toFixed(2)}</span>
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
              value={sampleEvery}
              onChange={(e) => setSampleEvery(Number(e.target.value))}
            />
            <span className="num">{sampleEvery}</span>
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
              value={queueMax}
              onChange={(e) => setQueueMax(Number(e.target.value))}
            />
            <span className="num">{queueMax}</span>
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
          <span className="label">{t("立即熔断", lang)}</span>
          <div className="ctl">
            <button
              className="btn btn-ghost"
              data-testid="auto-force-suspend"
              // 「自动熔断」关掉时状态机永远不会停在 Suspended（automation.rs：用户选择承担风险），
              // 此时按钮点下去只会清空抽检统计、徽标仍是「正常」——那是在骗人，直接禁掉并说明。
              disabled={tripping || !on("circuit.enabled", true) || st.data?.state === "Suspended"}
              onClick={() => void trip()}
            >
              {tripping ? t("处理中…", lang) : t("立即熔断", lang)}
            </button>
          </div>
          <span className="val">
            {tripMsg ??
              (!on("circuit.enabled", true)
                ? t("自动熔断已关闭：先打开上面的「自动熔断」开关才能立即熔断", lang)
                : t("立刻暂停自动写入（不用等抽检失准），恢复仍需人工确认", lang))}
          </span>
        </div>
        <div className="row">
          <span className="label">{t("当前状态")}</span>
          <div className="ctl" style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <span data-testid="auto-state-badge" className={"badge " + (st.data?.state === "Suspended" ? "wait" : "ok")}>
              {st.data?.state === "Suspended"
                ? t("已熔断")
                : st.data?.state === "Probation"
                  ? t("观察期")
                  : t("正常")}
            </span>
            <span style={{ fontSize: "var(--t-xs)", color: "var(--color-text-muted)" }}>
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
          {t(
            "抽检按「数据源 × 置信度档 × 文件类型」分档统计。样本够且精度下界跌破阈值的档会被降级：该档的自动写入改为待复核建议，其它档不受影响。",
          )}
        </p>
        <PrecisionBreakdown
          rows={precisionRows(st.data?.breakdown, st.data?.degraded)}
          t={(k, vars) => t(k, vars, lang)}
        />
      </div>

      <div className="form-section">
        <h2>{t("抽检待办")}</h2>
        <p className="desc">
          {t(
            "自动写入的条目会按比例抽出来让你核对。判「错」会拉低抽检精度，精度跌破阈值就会自动熔断、暂停自动写入。",
          )}
          {" "}
          {t("熔断期间机器只给建议、没有写盘的条目也会出现在这里，标着「建议待判」。")}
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
          <AuditTodoList
            items={audit.data?.items ?? []}
            judging={judging}
            onJudge={(trackId, correct) => void judge(trackId, correct)}
            t={(k, vars) => t(k, vars, lang)}
          />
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
              value={quietHours}
              onChange={(e) => setQuietHours(e.target.value)}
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
              value={maxTracks}
              onChange={(e) => setMaxTracks(Number(e.target.value))}
            />
            <span className="num">{maxTracks}</span>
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