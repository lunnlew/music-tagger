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

export interface DirectoryPickerOptions {
  title?: string;
  defaultPath?: string;
}

/**
 * 系统原生目录选择器（#1042，仅桌面壳可用）。
 *
 * 直接调 dialog 插件的 `plugin:dialog|open`（options.directory=true），不额外引 npm 包。
 * 返回选中的目录；用户取消、不在桌面壳内、或壳侧调用失败时返回 undefined（调用方据此保持原值）。
 */
export async function pickDirectory(
  opts: DirectoryPickerOptions = {},
): Promise<string | undefined> {
  if (!inTauri()) return undefined;
  try {
    const res = await invokeTauri<string | string[] | null>("plugin:dialog|open", {
      options: {
        directory: true,
        multiple: false,
        title: opts.title,
        defaultPath: opts.defaultPath || undefined,
      },
    });
    if (Array.isArray(res)) return res[0];
    return typeof res === "string" && res.length > 0 ? res : undefined;
  } catch {
    return undefined;
  }
}

export interface UpdateInfo {
  version: string;
  current_version: string;
  date: string | null;
  notes: string | null;
}
