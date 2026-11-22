/**
 * 唯一的数据入口。所有请求走这里（spec：组件不直接 fetch）。
 * 桌面壳注入 window.__MT_TOKEN__（spec/SPEC-m-app.md）。
 */

declare global {
  interface Window {
    __MT_TOKEN__?: string;
    __MT_BASE__?: string;
  }
}

const base = () => window.__MT_BASE__ ?? "";

export async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const headers = new Headers(init?.headers);
  headers.set("Accept", "application/json");
  const token = window.__MT_TOKEN__;
  if (token) headers.set("Authorization", `Bearer ${token}`);
  if (init?.body) headers.set("Content-Type", "application/json");

  const res = await fetch(`${base()}${path}`, { ...init, headers });
  if (!res.ok) {
    const body = await res.text().catch(() => "");
    throw new ApiError(res.status, body);
  }
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

export class ApiError extends Error {
  constructor(
    public status: number,
    public body: string,
  ) {
    super(`API ${status}: ${body.slice(0, 200)}`);
    this.name = "ApiError";
  }
}

import type { JobDto, PatchRequest, TrackPage, WriteResultDto } from "./types.gen";

/** 类型化端点：签名全部来自 ts-rs 生成的契约。 */
export const tracksApi = {
  list: (libraryId: number, offset = 0, limit = 500) =>
    api<TrackPage>(
      `/api/tracks?library_id=${libraryId}&offset=${offset}&limit=${limit}`,
    ),
  patch: (req: PatchRequest) =>
    api<WriteResultDto>("/api/patches", {
      method: "POST",
      body: JSON.stringify(req),
    }),
};

export const exportApi = {
  /** 请求导出并触发浏览器下载；返回字节数 */
  download: async (format: string, filename: string): Promise<number> => {
    const headers = new Headers();
    headers.set("Content-Type", "application/json");
    const token = window.__MT_TOKEN__;
    if (token) headers.set("Authorization", `Bearer ${token}`);
    const res = await fetch(`${base()}/api/export`, {
      method: "POST",
      headers,
      body: JSON.stringify({ format }),
    });
    if (!res.ok) throw new ApiError(res.status, await res.text().catch(() => ""));
    const text = await res.text();
    const blob = new Blob([text], { type: res.headers.get("Content-Type") ?? "text/plain" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    a.click();
    URL.revokeObjectURL(url);
    return text.length;
  },
};

export interface DuplicateGroup {
  title: string;
  artist: string;
  count: number;
  total_bytes: number;
  paths: string[];
}

export interface TrashItem {
  id: number;
  orig_path: string;
  file_size: number;
}

export const trashApi = {
  list: () => api<{ items: TrashItem[] }>("/api/trash"),
  restore: (id: number) => api<unknown>(`/api/trash/${id}/restore`, { method: "POST" }),
  purge: () => api<{ purged: number }>("/api/trash/purge", { method: "POST" }),
};

export const rootsApi = {
  add: (libraryId: number, path: string) =>
    api<void>(`/api/libraries/${libraryId}/roots`, {
      method: "POST",
      body: JSON.stringify({ path }),
    }),
};

export const duplicatesApi = {
  get: () =>
    api<{ groups: DuplicateGroup[]; total: number }>("/api/duplicates"),
};

export interface ReviewItem {
  id: number;
  track_id: number;
  kind: string;
  reason: string | null;
  state: string;
}

export const reviewApi = {
  get: () =>
    api<{ items: ReviewItem[]; open: number; budget: number; over_budget: boolean }>(
      "/api/review",
    ),
  resolve: (id: number, state: string) =>
    api<void>(`/api/review/${id}/resolve`, {
      method: "POST",
      body: JSON.stringify({ state }),
    }),
};

export const jobsApi = {
  get: (id: number) => api<JobDto>(`/api/jobs/${id}`),
};