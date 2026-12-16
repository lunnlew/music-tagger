/**
 * 系统桌面通知（#1046）。
 *
 * - 桌面壳：调 `plugin:notification|notify`（tauri-plugin-notification，capability 只要 allow-notify）；
 * - 浏览器：已授权时用 Web Notification；未授权/不支持时安静返回 false（不抛错、不自动弹权限框）；
 * - 开关存 localStorage `mt.desktopNotify`：显式 1/0 优先；未设置时桌面端默认开、网页端默认关。
 */
import { inTauri, invokeTauri } from "./tauri";

export const DESKTOP_NOTIFY_PREF = "mt.desktopNotify";

const notifyListeners = new Set<() => void>();

export interface NotifyItemLike {
  id: number;
  title: string;
  body?: string | null;
  read_at?: number | null;
}

export function desktopNotifyEnabled(): boolean {
  try {
    const v = localStorage.getItem(DESKTOP_NOTIFY_PREF);
    if (v === "1") return true;
    if (v === "0") return false;
  } catch {
    /* localStorage 不可用时按默认策略 */
  }
  return inTauri();
}

export function setDesktopNotifyEnabled(on: boolean): void {
  try {
    localStorage.setItem(DESKTOP_NOTIFY_PREF, on ? "1" : "0");
  } catch {
    /* 忽略存储失败 */
  }
  for (const listener of notifyListeners) listener();
}

/** 订阅桌面通知开关变化：NotificationBell 用它即时切换轮询配置（#1085）。 */
export function subscribeDesktopNotify(listener: () => void): () => void {
  notifyListeners.add(listener);
  return () => {
    notifyListeners.delete(listener);
  };
}

/**
 * 通知列表的轮询配置（R151/#1085）。
 *
 * 系统通知要在用户不看窗口（失焦/最小化）时也弹：React Query v5 默认
 * `refetchIntervalInBackground=false`，窗口失焦时 interval 回调不 fetch，
 * 系统通知就永远不会触发；开启桌面通知时改用后台轮询并把间隔从 15s 缩到 3s。
 * 未开启时保持原配置，避免普通网页后台多打接口。
 */
export function notificationRefetchOptions(enabled: boolean): {
  refetchInterval: number;
  refetchIntervalInBackground: boolean;
} {
  return enabled
    ? { refetchInterval: 3000, refetchIntervalInBackground: true }
    : { refetchInterval: 15000, refetchIntervalInBackground: false };
}

export type NotifySupport = "tauri" | "web" | "none";

export function notificationSupport(): NotifySupport {
  if (inTauri()) return "tauri";
  if (typeof Notification !== "undefined") return "web";
  return "none";
}

/** 申请通知权限：桌面壳无需（插件在桌面恒 granted）；浏览器按 Web Notification 口径。 */
export async function requestDesktopNotifyPermission(): Promise<boolean> {
  if (inTauri()) return true;
  if (typeof Notification === "undefined") return false;
  if (Notification.permission === "granted") return true;
  if (Notification.permission === "denied") return false;
  try {
    return (await Notification.requestPermission()) === "granted";
  } catch {
    return false;
  }
}

export async function sendDesktopNotification(title: string, body = ""): Promise<boolean> {
  if (!desktopNotifyEnabled()) return false;
  if (inTauri()) {
    try {
      await invokeTauri("plugin:notification|notify", { options: { title, body } });
      return true;
    } catch {
      return false;
    }
  }
  if (typeof Notification === "undefined") return false;
  if (Notification.permission !== "granted") return false;
  try {
    new Notification(title, { body });
    return true;
  } catch {
    return false;
  }
}

/**
 * 从一次通知列表快照里挑出「上次之后、仍未读」的新通知。
 *
 * - 首次调用（lastSeenId === null）只建立基线：不把历史未读再弹一遍；
 * - 之后只返回 id 更大且 read_at === null 的条目，按 id 升序；
 * - 返回的 nextSeenId 是该轮见过的最大 id，保证同一条只弹一次。
 */
export function pickNewUnread<T extends NotifyItemLike>(
  items: T[],
  lastSeenId: number | null,
): { fresh: T[]; nextSeenId: number } {
  const maxId = items.reduce((m, i) => Math.max(m, i.id), 0);
  if (lastSeenId === null) {
    return { fresh: [], nextSeenId: maxId };
  }
  const fresh = items
    .filter((i) => i.id > lastSeenId && (i.read_at === null || i.read_at === undefined))
    .sort((a, b) => a.id - b.id);
  return { fresh, nextSeenId: Math.max(lastSeenId, maxId) };
}
