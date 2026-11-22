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

export interface TrackTagsDto {
  title: string | null;
  artist: string | null;
  album: string | null;
  album_artist: string | null;
  track_no: number | null;
  disc_no: number | null;
  year: number | null;
  genre: string | null;
  composer: string | null;
  lyricist: string | null;
  comment: string | null;
  lyrics: string | null;
  isrc?: string | null;
  mbid?: string | null;
  extras?: Record<string, string>;
}

export interface TrackRowDto {
  id: number;
  library_id: number;
  rel_path: string;
  title: string | null;
  artist: string | null;
  album: string | null;
  track_no: number | null;
  disc_no: number | null;
  year: number | null;
  genre: string | null;
  duration_sec: number;
  status: string;
}

export interface TrackDetailDto {
  track: TrackRowDto;
  tags: TrackTagsDto | null;
  versions: number;
}

export interface VersionDto {
  id: number;
  commit_id: number | null;
  tags_hash: string;
  tags: TrackTagsDto;
  created_at: number;
}

/** 类型化端点：签名全部来自 ts-rs 生成的契约。 */
export const tracksApi = {
  list: (libraryId: number, offset = 0, limit = 500) =>
    api<TrackPage>(
      `/api/tracks?library_id=${libraryId}&offset=${offset}&limit=${limit}`,
    ),
  get: (id: number) => api<TrackDetailDto>(`/api/tracks/${id}`),
  versions: (id: number) => api<{ items: VersionDto[] }>(`/api/tracks/${id}/versions`),
  revert: (id: number, versionId: number) =>
    api<WriteResultDto>(`/api/tracks/${id}/revert/${versionId}`, { method: "POST" }),
  patch: (req: PatchRequest) =>
    api<WriteResultDto>("/api/patches", {
      method: "POST",
      body: JSON.stringify(req),
    }),
};

export interface ScanReport {
  files: number;
  audio: number;
  added: number;
  updated: number;
  unchanged: number;
  read_failed: number;
  versions: number;
  elapsed_ms: number;
}

export const scanApi = {
  run: (body: { path?: string; library_id?: number }) =>
    api<{ reports: { root: string; report: ScanReport }[] }>("/api/scan", {
      method: "POST",
      body: JSON.stringify(body),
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

export interface OrganizePlanRow {
  track_id: number;
  old_rel: string;
  new_rel: string;
  status: string;
}

export interface OrganizeReport {
  moved: number;
  failed: number;
  failures: string[];
  journal: string;
}

export const organizeApi = {
  plan: (template?: string) =>
    api<{ rows: OrganizePlanRow[]; ok: number }>("/api/organize/plan", {
      method: "POST",
      body: JSON.stringify({ template }),
    }),
  apply: (template?: string) =>
    api<OrganizeReport>("/api/organize/apply", {
      method: "POST",
      body: JSON.stringify({ template }),
    }),
  reverse: () => api<OrganizeReport>("/api/organize/reverse", { method: "POST" }),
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