import { confirmDialog } from "./components/Dialog";

/**
 *
 * 曲目页等编辑页在「有未保存改动」时调用 setDirty(true)；
 * 顶部返回、工作台、命令面板、页内链接都先过 confirmLeave()，
 * 另外挂 beforeunload 防止刷新/关标签页丢失。
 */

let dirty = false;
let reason = "有未保存的修改，确定离开并丢弃吗？";

export function setDirty(next: boolean, message?: string) {
  dirty = next;
  if (message) reason = message;
}

export function isDirty() {
  return dirty;
}

/** 有改动时用应用内对话框询问；返回 true 表示可以离开。 */
export async function confirmLeave(): Promise<boolean> {
  if (!dirty) return true;
  return confirmDialog({
    title: "放弃未保存的修改？",
    body: reason,
    okText: "放弃并离开",
    cancelText: "留下继续编辑",
    danger: true,
  });
}

/** 浏览器级拦截：刷新 / 关闭标签页。 */
export function installBeforeUnload() {
  const handler = (e: BeforeUnloadEvent) => {
    if (!dirty) return;
    e.preventDefault();
    e.returnValue = "";
  };
  window.addEventListener("beforeunload", handler);
  return () => window.removeEventListener("beforeunload", handler);
}
