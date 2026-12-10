import { useQuery, useQueryClient } from "@tanstack/react-query";
import { t, useLang } from "../../i18n";
import { watchApi } from "../../api/client";

/**
 * 文件监听面板（SPEC-auto-watch / T81）。
 *
 * 监听只**报告**不改库：磁盘上多了/少了什么，列出来让人决定。
 * 自动改库的风险太大（下载中的半成品、网络盘抖动都会误报）。
 */
export function WatchPanel() {
  const lang = useLang();
  const qc = useQueryClient();

  const st = useQuery({
    queryKey: ["watchStatus"],
    queryFn: watchApi.status,
    refetchInterval: 15000,
    retry: 1,
  });
  const ev = useQuery({
    queryKey: ["watchEvents"],
    queryFn: () => watchApi.events("open"),
    refetchInterval: 15000,
    retry: 1,
  });

  const s = st.data;
  const items = ev.data?.items ?? [];

  const refresh = () => {
    void st.refetch();
    void ev.refetch();
  };

  const ackAll = async () => {
    await watchApi.ackAll();
    refresh();
    void qc.invalidateQueries({ queryKey: ["tracks"] });
  };

  const lastRun = s?.last_run
    ? new Date(s.last_run * 1000).toLocaleString()
    : t("还没跑过", lang);

  return (
    <div className="panel" style={{ padding: 12, marginBottom: 12 }}>
      <div style={{ display: "flex", alignItems: "center", gap: 8, marginBottom: 8 }}>
        <b style={{ fontSize: "var(--f-md)" }}>{t("文件监听", lang)}</b>
        <span
          className={`badge ${s?.enabled ? "ok" : "none"}`}
          style={{ fontSize: "var(--f-xs)" }}
        >
          {s?.enabled ? t("已开启", lang) : t("已关闭", lang)}
        </span>
        <span className="spacer" />
        {items.length > 0 && (
          <button className="btn btn-ghost" style={{ height: 24, fontSize: "var(--f-xs)" }} onClick={() => void ackAll()}>
            {t("全部确认", lang)}
          </button>
        )}
        <button className="btn btn-ghost" style={{ height: 24, fontSize: "var(--f-xs)" }} onClick={refresh}>
          {t("刷新", lang)}
        </button>
      </div>

      <div className="side-note" style={{ marginBottom: 8 }}>
        {t("上次检查", lang)}：{lastRun}
        {s ? ` · ${t("间隔", lang)} ${s.interval_sec}s` : ""}
        {` · ${t("待处理", lang)} ${s?.open ?? 0}`}
        {s && s.open > 0 ? `（${t("新增", lang)} ${s.new} / ${t("丢失", lang)} ${s.missing}）` : ""}
      </div>

      {items.length === 0 ? (
        <div className="side-note">{t("没有待处理的变化", lang)}</div>
      ) : (
        <div style={{ maxHeight: 240, overflow: "auto" }}>
          {items.map((it) => (
            <div
              key={it.id}
              style={{
                display: "flex",
                alignItems: "center",
                gap: 8,
                padding: "6px 0",
                borderBottom: "1px dashed var(--color-line)",
              }}
            >
              <span
                className="badge"
                style={{
                  flex: "none",
                  fontSize: "var(--f-xs)",
                  color: it.kind === "new" ? "var(--success-ink)" : "var(--warning-ink)",
                  background: it.kind === "new" ? "var(--tint-success)" : "var(--tint-warning)",
                }}
              >
                {it.kind === "new" ? t("新增", lang) : t("丢失", lang)}
              </span>
              <span
                style={{
                  flex: 1,
                  minWidth: 0,
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                  fontSize: "var(--f-xs)",
                }}
                title={it.rel_path}
              >
                {it.rel_path}
              </span>
              <button
                className="btn btn-subtle"
                style={{ height: 22, fontSize: "var(--f-xs)", flex: "none" }}
                onClick={async () => {
                  await watchApi.ack(it.id);
                  refresh();
                }}
              >
                {t("确认", lang)}
              </button>
            </div>
          ))}
        </div>
      )}

      <div className="side-note" style={{ marginTop: 8 }}>
        {t("监听只报告，不会自动改库：多了的文件不会自动入库，丢了的也不会自动标记。", lang)}
      </div>
    </div>
  );
}
