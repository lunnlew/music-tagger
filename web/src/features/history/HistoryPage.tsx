import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useSearchParams } from "react-router-dom";
import { Appbar } from "../../components/Appbar";
import { Statusbar } from "../../components/Statusbar";
import { ApiError, tracksApi, type TrackTagsDto } from "../../api/client";

const TRACKS: [string, string][] = [
  ["01 以父之名", "3"],
  ["02 懦夫", "3"],
  ["03 晴天", "5"],
  ["04 三年二班", "2"],
  ["05 东风破", "4"],
  ["06 你听得到", "2"],
  ["07 同一种调调", "1"],
  ["08 她的睫毛", "2"],
  ["09 爱情悬崖", "2"],
  ["10 梯田", "1"],
  ["11 双刀", "3"],
];

const TL: [string, string, string, string, string, string, boolean, string?][] = [
  ["scrape", "刮削 MusicBrainz", "V-1024", "2026-11-21 14:02", "wait", "3 字段变更", true, "与第 7 轨时长同时偏差"],
  ["ext", "外部修改（Mp3tag）", "V-1023", "2026-11-20 09:11", "none", "2 字段变更", false, "非本工具写入，已记录"],
  ["user", "手动编辑", "V-1022", "2026-11-19 22:40", "none", "1 字段变更", false, "专辑艺术家"],
  ["fix", "编码修复", "V-1021", "2026-11-18 10:20", "none", "2 字段变更", false, "GB18030 → UTF-8"],
  ["", "导入", "V-1020", "2026-11-15 18:03", "none", "首次入库", false, "来自 D:\\Downloads"],
];

const FIELDS: [keyof TrackTagsDto, string][] = [
  ["title", "标题"],
  ["artist", "艺术家"],
  ["album", "专辑"],
  ["album_artist", "专辑艺术家"],
  ["year", "年份"],
  ["track_no", "轨号"],
  ["genre", "流派"],
  ["composer", "作曲"],
];

function fmtTs(sec: number) {
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function val(v: unknown) {
  return v == null || v === "" ? "—" : String(v);
}

/** 历史版本（对照 design/history.html）：?track=:id 时走真实版本链。 */
export function HistoryPage() {
  const [sp] = useSearchParams();
  const trackId = Number(sp.get("track") ?? 0) || 0;
  const live = trackId > 0;
  const qc = useQueryClient();
  const q = useQuery({
    queryKey: ["versions", trackId],
    queryFn: () => tracksApi.versions(trackId),
    enabled: live,
    retry: 1,
  });
  const items = useMemo(() => q.data?.items ?? [], [q.data]);
  const [selId, setSelId] = useState<number | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const chosen = items.find((v) => v.id === selId) ?? items[0];
  const current = items[0];

  const revert = async () => {
    if (!live || !chosen) {
      setMsg("演示数据：接上后端后这里会真正回退");
      return;
    }
    try {
      const r = await tracksApi.revert(trackId, chosen.id);
      setMsg(r.outcome === "noop" ? "无变化（文件已是该版本内容）" : `已回退到版本 #${chosen.id}`);
      setSelId(null);
      await q.refetch();
      void qc.invalidateQueries({ queryKey: ["track", trackId] });
      void qc.invalidateQueries({ queryKey: ["tracks"] });
    } catch (e) {
      setMsg(e instanceof ApiError ? `回退失败：HTTP ${e.status}` : "回退失败：后端不可达");
    }
  };

  const changed = live
    ? FIELDS.filter(([k]) => val(current?.tags?.[k]) !== val(chosen?.tags?.[k]))
    : [];

  return (
    <>
      <Appbar>
        <a className="btn btn-ghost" href="#/library" style={{ textDecoration: "none" }}>
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
            <path d="m14 6-6 6 6 6" />
          </svg>
          曲库
        </a>
        <div className="hide-mobile" style={{ fontSize: "var(--t-md)", fontWeight: 600, marginLeft: 4 }}>
          历史版本
        </div>
        <div className="spacer" />
        <button className="btn btn-ghost hide-mobile">对比任意两个版本</button>
      </Appbar>

      <div className="shell shell-review">
        <aside className="panel">
          <div className="side-scroll">
            <div className="side-title">{live ? `曲目 #${trackId}` : "叶惠美 · 11 首"}</div>
            {(live ? [[`曲目 #${trackId}`, String(items.length)]] : TRACKS).map(([name, n], i) => (
              <a
                className={`nav-item${live ? i === 0 : name === "03 晴天" ? " active" : ""}`}
                href="#/history"
                key={name}
                onClick={(e) => e.preventDefault()}
              >
                {name}
                <span className="count">{n}</span>
              </a>
            ))}
            <div className="side-divider" />
            <div className="side-title">说明</div>
            <div style={{ padding: "0 8px", fontSize: "var(--t-xs)", color: "var(--muted)", lineHeight: 1.8 }}>
              回退不会删除历史，而是生成一条新的「回退」记录。
            </div>
          </div>
        </aside>

        <main className="panel panel-solid" style={{ display: "flex", flexDirection: "column", overflow: "auto" }}>
          <div className="report-head">
            <h1>{live ? `曲目 #${trackId}` : "03 晴天"}</h1>
            <div className="meta">
              {live
                ? `真实版本链：${items.length} 个版本（点击选中后可回退）`
                : "当前：晴天 · 周杰伦 · 叶惠美 · 2003 · 5 个版本"}
            </div>
          </div>

          <div className="timeline">
            {live
              ? items.map((v, i) => (
                  <div
                    className={`tl-item${chosen?.id === v.id ? " sel" : ""}`}
                    key={v.id}
                    onClick={() => setSelId(v.id)}
                    style={{ cursor: "pointer" }}
                  >
                    <span className={`tl-dot ${i === 0 ? "scrape" : "user"}`} />
                    <div style={{ minWidth: 0 }}>
                      <div className="tl-top">
                        <span className="tl-op">{i === 0 ? "当前版本" : "历史版本"}</span>
                        <span className="tl-id">V-{v.id}</span>
                        <span className="tl-ts">{fmtTs(v.created_at)}</span>
                      </div>
                      <div className="tl-meta">
                        <span className={`badge ${i === 0 ? "wait" : "none"}`}>{v.tags_hash.slice(0, 8)}</span>
                        <span className="tl-reason">commit {v.commit_id ?? "—"}</span>
                      </div>
                    </div>
                  </div>
                ))
              : TL.map(([dot, op, id, ts, bCls, bLabel, sel, reason]) => (
                  <div className={`tl-item${sel ? " sel" : ""}`} key={id}>
                    <span className={`tl-dot ${dot}`} />
                    <div style={{ minWidth: 0 }}>
                      <div className="tl-top">
                        <span className="tl-op">{op}</span>
                        <span className="tl-id">{id}</span>
                        <span className="tl-ts">{ts}</span>
                      </div>
                      <div className="tl-meta">
                        <span className={`badge ${bCls}`}>{bLabel}</span>
                        {reason && <span className={`tl-reason${sel ? " warn" : ""}`}>{reason}</span>}
                      </div>
                    </div>
                  </div>
                ))}
          </div>

          <div style={{ borderTop: "1px solid var(--line)", padding: "12px 16px 4px", fontSize: "var(--t-xs)", color: "var(--muted)" }}>
            {live
              ? chosen
                ? `选中版本：V-${chosen.id} · ${fmtTs(chosen.created_at)}（${changed.length} 个字段与当前不同）`
                : "该曲目还没有版本记录"
              : "选中版本：2026-11-21 14:02 · 刮削 MusicBrainz"}
          </div>

          <div className="diff-table" style={{ padding: "0 0 12px" }}>
            {live
              ? changed.length === 0
                ? (
                    <div className="diff-row2" key="none">
                      <span /><span className="k">无差异</span>
                      <span className="now">—</span><span className="arrow">=</span><span className="to">—</span>
                    </div>
                  )
                : changed.map(([k, label]) => (
                    <div className="diff-row2 changed" key={k}>
                      <span><span className="checkbox" /></span>
                      <span className="k">{label}</span>
                      <span className="now">{val(current?.tags?.[k])}</span>
                      <span className="arrow">→</span>
                      <span className="to">{val(chosen?.tags?.[k])}</span>
                    </div>
                  ))
              : [
                  ["标题", "晴天", "=", "晴天"],
                  ["专辑", "叶惠美", "=", "叶惠美"],
                  ["年份", "2002", "→", "2003"],
                  ["流派", "—", "→", "华语流行"],
                  ["封面", "500×500", "→", "1200×1200"],
                ].map(([k, now, arrow, to]) => (
                  <div className={`diff-row2${arrow === "→" ? " changed" : ""}`} key={k}>
                    <span><span className="checkbox" /></span>
                    <span className="k">{k}</span>
                    <span className="now">{now}</span>
                    <span className="arrow">{arrow}</span>
                    <span className="to">{to}</span>
                  </div>
                ))}
          </div>
        </main>

        <aside className="panel" style={{ overflow: "auto" }}>
          <div className="section-title" style={{ margin: "14px 12px 8px" }}>回退到选中版本</div>
          <div style={{ padding: "0 12px" }}>
            <div className="rv-card">
              <div className="rv-state">
                <span className="rv-label">当前状态</span>
                <span className="rv-main">
                  {live ? val(current?.tags?.title) : "晴天"}
                  <em>{live ? `${val(current?.tags?.year)} · ${val(current?.tags?.genre)}` : "2002 · 无流派"}</em>
                </span>
              </div>
              <div className="rv-arrow">回退</div>
              <div className="rv-state target">
                <span className="rv-label">
                  选中版本{live && chosen ? ` · V-${chosen.id}` : " · 2026-11-21 14:02"}
                </span>
                <span className="rv-main">
                  {live ? val(chosen?.tags?.title) : "晴天"}
                  <em>{live ? `${val(chosen?.tags?.year)} · ${val(chosen?.tags?.genre)}` : "2003 · 华语流行"}</em>
                </span>
              </div>
            </div>

            {msg && <div className="err-banner" style={{ marginTop: 8 }}>{msg}</div>}

            <div className="kv"><span>影响</span><b>1 首 · {live ? `${changed.length} 个字段` : "3 个字段"}</b></div>
            <div className="kv"><span>文件快照</span><b style={{ color: "var(--success)" }}>可用</b></div>
            <div className="kv"><span>操作后</span><b>新增一条记录，不删历史</b></div>
          </div>

          <div className="actions" style={{ padding: "0 12px", marginTop: 14 }}>
            <button className="btn btn-primary" onClick={() => void revert()}>回退到此版本</button>
            <button className="btn btn-ghost">与当前版本对比</button>
          </div>

          <div className="side-note" style={{ padding: "10px 12px 0", margin: 0 }}>
            回退会生成一条<b>新的</b>版本记录，随时还能再回退；标签与文件都会还原到快照状态。
          </div>
        </aside>
      </div>

      <Statusbar
        left={
          <>
            <span className="hide-sm">
              {live ? `共 ${items.length} 个版本` : "保留 20 个版本/首 · 最早可追溯 2026-10-01"}
            </span>
            <span className="sep" />
            <span className="hide-sm">{live ? `曲目 #${trackId}` : "当前版本 V-1024"}</span>
          </>
        }
        right={<a className="link" href="#/jobs">任务中心 →</a>}
      />
    </>
  );
}