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
    body: string,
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

export const jobsApi = {
  get: (id: number) => api<JobDto>(`/api/jobs/${id}`),
};