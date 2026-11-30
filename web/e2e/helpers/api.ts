/**
 * 测试侧 API 助手：仅走 /api，带 mt_session cookie。
 * 用途：arrange（建库/注入数据）与 assert（counts/job），不替代 UI 断言。
 * 所有路径相对 baseURL，端口由 BASE 注入，无硬编码。
 */
import { expect } from "playwright/test";
import type { APIRequestContext, APIResponse } from "playwright";

export const TEST_PASSWORD = process.env.MT_PASSWORD || "music";

export class TestApi {
  constructor(private readonly req: APIRequestContext) {}

  private async json<T>(path: string, init?: { method?: string; data?: unknown; headers?: Record<string, string> }): Promise<T> {
    const method = init?.method ?? "GET";
    // 服务端对 cookie 鉴权的写请求强制校验 Origin（CSRF 防护）。
    // request context 不会自动带 Origin，必须显式补，否则写操作一律 403。
    const origin = (process.env.BASE || "").replace(/\/$/, "");
    const headers: Record<string, string> = { ...init?.headers };
    if (method !== "GET" && origin) headers["Origin"] = origin;
    const res: APIResponse = await this.req.fetch(path, {
      method,
      data: init?.data,
      headers,
    });
    expect(res.ok(), `${method} ${path} -> HTTP ${res.status()}`).toBe(true);
    // 204 / 空 body 的写接口（pause/resume/cancel 等）没有 JSON 可解析
    if (res.status() === 204) return undefined as T;
    const text = await res.text();
    if (!text.trim()) return undefined as T;
    return JSON.parse(text) as T;
  }

  /**
   * 登录并返回 session token；cookie 注入交由 fixtures 处理（context 才知道 origin）。
   * 返回 null 表示密码错误（用于 OL-01 wrong-password 分支断言）。
   */
  async loginToken(password = TEST_PASSWORD): Promise<string | null> {
    const res = await this.req.fetch("/api/login", {
      method: "POST",
      data: { password },
    });
    if (res.status() === 401) return null;
    expect(res.ok(), `登录失败 HTTP ${res.status()}`).toBe(true);
    const setCookie = res.headers()["set-cookie"] ?? "";
    const token = setCookie.match(/mt_session=([^;]+)/)?.[1] ?? null;
    expect(token, "登录响应缺 mt_session cookie").toBeTruthy();
    return token;
  }

  async me(): Promise<{ ok: boolean }> {
    return this.json("/api/me");
  }

  async listLibraries(): Promise<Array<{ id: number; name: string; base_dir?: string }>> {
    return this.json("/api/libraries");
  }

  async createLibrary(name: string, baseDir: string): Promise<{ id: number }> {
    return this.json("/api/libraries", { method: "POST", data: { name, base_dir: baseDir } });
  }

  async deleteLibrary(id: number): Promise<void> {
    const origin = (process.env.BASE || "").replace(/\/$/, "");
    const res = await this.req.fetch(`/api/libraries/${id}`, {
      method: "DELETE",
      headers: origin ? { Origin: origin } : {},
    });
    // 库里还有曲目时服务端回 409：清理时先忽略，由一次性 server 的 data 目录兜底
    expect([200, 204, 409].includes(res.status()), `删除库 HTTP ${res.status()}`).toBe(true);
  }

  /** GET /api/libraries/{id}/counts —— 返回**扁平**对象（不是嵌套 counts）。 */
  async counts(libraryId: number) {
    return this.json<{
      library_id?: number; total: number; missing: number; suggested: number;
      no_match: number; duplicate: number; locked: number; failed: number;
      noop: number; tag_pending: number; unreadable: number; no_cover: number;
    }>(`/api/libraries/${libraryId}/counts`);
  }

  async scan(libraryId: number): Promise<{ job_id?: number }> {
    return this.json("/api/scan", { method: "POST", data: { library_id: libraryId } });
  }

  async job(id: number) {
    return this.json<{ id: number; status: string; progress: number; total: number; note?: string; payload?: string }>(`/api/jobs/${id}`);
  }

  async get<T>(path: string): Promise<T> {
    return this.json<T>(path);
  }

  async post<T>(path: string, data?: unknown): Promise<T> {
    return this.json<T>(path, { method: "POST", data });
  }

  /** 通用写请求（POST/PUT/DELETE），自动补 Origin，替代 spec 里的浏览器 fetch 助手。 */
  async request<T>(path: string, method: "POST" | "PUT" | "DELETE", data?: unknown, headers?: Record<string, string>): Promise<T> {
    return this.json<T>(path, { method, data, headers });
  }
}

/** 生成一次性库名，避免并行/重跑撞名。 */
export function uniqueName(prefix: string): string {
  return `${prefix}-${Date.now()}-${Math.floor(Math.random() * 1000)}`;
}
