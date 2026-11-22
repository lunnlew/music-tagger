import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { automationApi } from "../../api/client";

/** 自动化设置（对照 design/settings-automation.html）。 */
export function SettingsAutomationPage() {
  const qc = useQueryClient();
  const cfg = useQuery({ queryKey: ["automation-cfg"], queryFn: automationApi.getLevel, retry: 1 });
  const st = useQuery({ queryKey: ["automation-state"], queryFn: automationApi.state, retry: 1 });
  const level = cfg.data?.level ?? 1;
  const pick = async (n: number) => {
    await automationApi.setLevel(n).catch(() => {});
    void qc.invalidateQueries({ queryKey: ["automation-cfg"] });
  };
  return (
    <SettingsShell
      active="automation"
      rightExtra={<span className="hide-mobile" style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>改动立即生效</span>}
      aside={
        <>
          <div className="help-card">
            <h3>最近 7 天</h3>
            <div className="kpi"><span>抽样数</span><b>{st.data?.samples ?? "—"}</b></div>
            <div className="kpi"><span>抽检精度</span><b style={{ color: "var(--success)" }}>{st.data?.lb != null ? `${(st.data.lb * 100).toFixed(1)}%` : "—"}</b></div>
            <div className="kpi"><span>正确数</span><b>{st.data?.correct ?? "—"}</b></div>
            <div className="kpi"><span>熔断状态</span><b>{st.data?.state ?? "—"}</b></div>
            <div className="kpi"><span>当前级别</span><b>L{level}</b></div>
          </div>
          <div className="help-card">
            <h3>为什么默认只补空？</h3>
            <p>补空是「加法」，写错只是多个错值；覆盖是「减法」，会抹掉原本正确的信息。竞品最严重的数据事故都发生在覆盖式批量写入上。</p>
            <p>想放开到 L2，需要连续 2 批抽检精度 ≥ 99.5%。</p>
          </div>
        </>
      }
    >
      <div className="form-section">
        <h2>自动化级别</h2>
        <p className="desc">级别越高，自动做的事越多。L4（覆盖已有值）永远不会自动。</p>
        <div className="radio-cards rcards-4">
          {[
            [0, "L0 只建议", "不动文件，全部进复核"],
            [1, "L1 只补空", "推荐，只填空白字段"],
            [2, "L2 写入", "完整写标签，不动文件"],
            [3, "L3 归档", "写入 + 重命名移动"],
          ].map(([n, b, sub]) => (
            <button
              key={String(n)}
              className={`rcard${level === n ? " on" : ""}`}
              style={{ textAlign: "left", background: "none" }}
              onClick={() => void pick(Number(n))}
            >
              <b>{b}</b>
              <span>{sub}</span>
            </button>
          ))}
        </div>
      </div>

      <div className="form-section">
        <h2>判定阈值</h2>
        <p className="desc">低于阈值的进复核队列，不会被写入。</p>
        <div className="row">
          <span className="label">最低置信度</span>
          <div className="ctl slider"><input type="range" min={90} max={100} defaultValue={99} /><span className="num">0.99</span></div>
        </div>
        <div className="row">
          <span className="label">要求多信号一致<small>标题 / 时长 / 轨号至少两项</small></span>
          <div className="ctl"><span className="switch on" /></div>
        </div>
        <div className="row">
          <span className="label">抽检比例</span>
          <div className="ctl slider"><input type="range" min={0} max={5} defaultValue={1} /><span className="num">1%</span></div>
        </div>
        <div className="row">
          <span className="label">每日复核队列上限</span>
          <div className="ctl slider"><input type="range" min={50} max={500} defaultValue={200} /><span className="num">200</span></div>
        </div>
      </div>

      <div className="form-section">
        <h2>熔断与恢复</h2>
        <p className="desc">抽检精度跌破阈值时，自动降回 L1 并通知你。</p>
        <div className="row">
          <span className="label">自动熔断</span>
          <div className="ctl"><span className="switch on" /></div>
          <span className="val">连续 2 批 &lt; 99%</span>
        </div>
        <div className="row">
          <span className="label">恢复需手动确认</span>
          <div className="ctl"><span className="switch on" /></div>
          <span className="val">避免抖动</span>
        </div>
        <div className="row">
          <span className="label">当前状态</span>
          <div className="ctl" style={{ display: "flex", alignItems: "center", gap: 8 }}>
            <span className="badge ok">正常</span>
            <span style={{ fontSize: "var(--t-xs)", color: "var(--muted)" }}>最近 30 天熔断 0 次</span>
          </div>
        </div>
      </div>

      <div className="form-section">
        <h2>运行时</h2>
        <div className="row">
          <span className="label">监听目录<small>新文件自动入库</small></span>
          <div className="ctl"><span className="switch on" /></div>
          <span className="val">D:\Music\Inbox</span>
        </div>
        <div className="row">
          <span className="label">大批量任务时段</span>
          <div className="ctl"><span className="seg"><button>全天</button><button className="on">02:00–06:00</button></span></div>
        </div>
        <div className="row">
          <span className="label">单批上限</span>
          <div className="ctl"><span className="seg"><button>200</button><button className="on">500</button><button>1000</button></span></div>
        </div>
      </div>
    </SettingsShell>
  );
}