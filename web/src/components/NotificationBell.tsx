import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { notificationsApi, type NotificationItem } from "../api/client";
import { t } from "../i18n";

/** 顶栏铃铛：未读角标 + 下拉列表（15s 轮询，点击已读）。 */
export function NotificationBell() {

  const qc = useQueryClient();
  const [open, setOpen] = useState(false);
  const q = useQuery({
    queryKey: ["notifications"],
    queryFn: notificationsApi.list,
    refetchInterval: 15000,
    retry: 1,
  });
  const items: NotificationItem[] = q.data?.items ?? [];
  const unread = items.filter((i) => i.read_at === null).length;

  const read = (id: number) => {
    void notificationsApi.read(id).then(() => void qc.invalidateQueries({ queryKey: ["notifications"] }));
  };
  const readAll = () => {
    void Promise.all(items.filter((i) => i.read_at === null).map((i) => notificationsApi.read(i.id))).then(() =>
      void qc.invalidateQueries({ queryKey: ["notifications"] }),
    );
  };

  return (
    <div className="ntf-wrap" style={{ position: "relative" }}>
      <button
        className="ntf-bell"
        aria-label={t("通知")}
        onClick={() => setOpen((v) => !v)}
      >
        <svg width={16} height={16} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
          <path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9" />
          <path d="M10.3 21a1.94 1.94 0 0 0 3.4 0" />
        </svg>
        {unread > 0 && <span className="ntf-dot">{unread > 9 ? "9+" : unread}</span>}
      </button>

      {open && (
        <div className="ntf-panel">
          <div className="ntf-head">
            <b>{t("通知")}</b>
            {unread > 0 && (
              <button className="ntf-readall" onClick={readAll}>
                {t("全部已读")}
              </button>
            )}
          </div>
          <div className="ntf-list">
            {items.length === 0 && <div className="ntf-empty">{t("暂无通知")}</div>}
            {items.map((i) => (
              <button
                key={i.id}
                className={`ntf-item${i.read_at === null ? " unread" : ""}`}
                onClick={() => read(i.id)}
              >
                <span className={`ntf-sev ${i.sev}`} />
                <span className="ntf-body">
                  <b>{t(i.title)}</b>
                  {i.body && <span>{i.body}</span>}
                  <small>{new Date(i.created_at * 1000).toLocaleTimeString()}</small>
                </span>
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}