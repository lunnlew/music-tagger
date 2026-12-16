import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "react-router-dom";
import { notificationsApi, type NotificationItem } from "../api/client";
import { t } from "../i18n";
import {
  desktopNotifyEnabled,
  notificationRefetchOptions,
  pickNewUnread,
  sendDesktopNotification,
  subscribeDesktopNotify,
} from "../lib/desktopNotify";

/**
 * 通知点开去哪（#482 验收：通知可点击直达结果）。
 *
 * 后端的 notification 表只有 sev/title/body，没有链接字段，而 #482 的范围是
 * 「后端无改动」—— 所以「文案 → 目标页」的映射放在前端。
 * 认不出来的去任务中心：作业与结果都在那儿，比留在原地有用。
 */
export function notificationTarget(title: string): string {
  // 扫描完成 / 扫描已取消 / 扫描失败：结果都在曲库表里
  if (title.startsWith("扫描")) return "/library";
  if (title.includes("复核") || title.includes("冲突")) return "/review";
  return "/jobs";
}

/** 顶栏铃铛：未读角标 + 下拉列表（15s 轮询，点击已读并跳到结果）。 */
export function NotificationBell() {

  const qc = useQueryClient();
  const nav = useNavigate();
  const [open, setOpen] = useState(false);
  // 设置页切换桌面通知时立刻生效，不用等下一次路由/刷新（#1085）。
  const notifyOn = useSyncExternalStore(subscribeDesktopNotify, desktopNotifyEnabled);
  const q = useQuery({
    queryKey: ["notifications"],
    queryFn: notificationsApi.list,
    // 桌面通知开启时后台继续 3s 轮询（窗口失焦/最小化也要弹系统通知）。
    ...notificationRefetchOptions(notifyOn),
    retry: 1,
  });
  const items: NotificationItem[] = q.data?.items ?? [];
  // 首次加载只记基线（不把历史未读补弹）；之后只对新出现的未读通知发系统通知。
  const seenRef = useRef<number | null>(null);
  useEffect(() => {
    if (!q.data) return;
    // 旧客户端/旧测试桩可能回数组或其它形状；缺 items 时按空列表处理，避免整页崩溃。
    const rows = Array.isArray(q.data.items) ? q.data.items : [];
    const { fresh, nextSeenId } = pickNewUnread(rows, seenRef.current);
    seenRef.current = nextSeenId;
    for (const n of fresh) {
      void sendDesktopNotification(t(n.title), n.body ?? "");
    }
  }, [q.data]);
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
        data-testid="notification-bell"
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
        <div className="ntf-panel" data-testid="notification-panel">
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
                data-testid="notification-item"
                onClick={() => {
                  read(i.id);
                  setOpen(false);
                  // 点通知要能看到结果，而不是只把红点消掉（#482）
                  nav(notificationTarget(i.title));
                }}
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
