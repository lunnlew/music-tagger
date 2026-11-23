/** Tauri 桌面壳的桥接：网页版下这些调用一律安全地返回 undefined。 */

interface TauriInternals {
  invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown>;
}

const internals = () =>
  (window as unknown as { __TAURI_INTERNALS__?: TauriInternals }).__TAURI_INTERNALS__;

/** 是否运行在桌面壳里（网页版没有自动更新通道）。 */
export const inTauri = () => internals() !== undefined;

/** 调用 Rust 命令；不在壳里时返回 undefined 而不是抛错。 */
export async function invokeTauri<T>(cmd: string, args?: Record<string, unknown>): Promise<T | undefined> {
  const api = internals();
  if (!api) return undefined;
  return (await api.invoke(cmd, args)) as T;
}

export interface UpdateInfo {
  version: string;
  current_version: string;
  date: string | null;
  notes: string | null;
}
