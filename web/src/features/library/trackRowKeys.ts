/**
 * 曲目行的键盘动作（#487 验收 2）。
 *
 * 抽成纯函数，让「哪个键做什么」有可执行的唯一来源：组件只把返回值接到
 * `onToggle` / `onOpen` 上，测试直接 import 这个函数（small test，无 DOM）。
 *
 * 约定：
 * - Enter 打开详情（行上的主动作）；
 * - Space 勾选 / 取消勾选（和点击行等价）；
 * - 带 Alt/Ctrl/Meta 的组合留给浏览器与系统（⌘+Space、Ctrl+Enter 等），不抢。
 */
export type TrackRowKeyAction = "open" | "toggle" | "ignore";

export interface TrackRowKeyEvent {
  key: string;
  altKey?: boolean;
  ctrlKey?: boolean;
  metaKey?: boolean;
}

export function trackRowKeyAction(e: TrackRowKeyEvent): TrackRowKeyAction {
  if (e.altKey || e.ctrlKey || e.metaKey) return "ignore";
  if (e.key === "Enter") return "open";
  // 旧浏览器把空格报成 "Spacebar"（IE/Edge legacy），一并认。
  if (e.key === " " || e.key === "Spacebar") return "toggle";
  return "ignore";
}
