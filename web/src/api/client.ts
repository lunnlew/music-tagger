/**
 * 唯一的数据入口。所有请求走这里（spec：组件不直接 fetch）。
 * 桌面壳注入 window.__MT_TOKEN__（spec/SPEC-m-app.md）。
 */

import type { CandidateScoreBreakdownDto } from "./types.gen";
import { parseCandidates, type EncCandidate } from "../lib/encodingFix";

declare global {
  interface Window {
    __MT_TOKEN__?: string;
    __MT_BASE__?: string;
  }
}

/**
 * API 基址。
 *
 * 桌面端的前端由 Tauri 协议提供（tauri://localhost），而 API 在
 * http://127.0.0.1:18081 —— 不同源，所以要显式指过去。
 * 浏览器端（Docker / 本地开发）仍是同源，用空基址。
 *
 * 端口与 crates/mt-app/src/main.rs 的 EMBED_PORT 对应（那边有单测盯着）。
 */
const DESKTOP_API_BASE = "http://127.0.0.1:18081";
const inTauri =
  typeof window !== "undefined" &&
  (window as unknown as { __TAURI_INTERNALS__?: unknown }).__TAURI_INTERNALS__ !== undefined;
const base = () => window.__MT_BASE__ ?? (inTauri ? DESKTOP_API_BASE : "");

function requestInit(init?: RequestInit): RequestInit {
  const headers = new Headers(init?.headers);
  headers.set("Accept", "application/json");
  const token = window.__MT_TOKEN__;
  if (token) headers.set("Authorization", `Bearer ${token}`);
  if (init?.body) headers.set("Content-Type", "application/json");
  return { ...init, headers };
}

export async function api<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(`${base()}${path}`, requestInit(init));
  if (!res.ok) {
    const body = await res.text().catch(() => "");
    throw new ApiError(res.status, body);
  }
  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

/**
 * 容忍非 2xx 仍解析 JSON 的请求（#1059：`/healthz?deep=1` 降级时回 503 + 诊断 JSON）。
 * 只有非 2xx 且 body 不是 JSON 时才抛 ApiError。
 */
export async function apiJsonWithStatus<T>(
  path: string,
  init?: RequestInit,
): Promise<{ status: number; data: T | null }> {
  const res = await fetch(`${base()}${path}`, requestInit(init));
  const text = await res.text().catch(() => "");
  let data: T | null = null;
  if (text) {
    try {
      data = JSON.parse(text) as T;
    } catch {
      data = null;
    }
  }
  if (!res.ok && data === null) throw new ApiError(res.status, text);
  return { status: res.status, data };
}

/** 后端统一错误体是 `{"code":2,"message":"原因 + 建议"}`；解析出其中的 message。 */
function errorBodyMessage(body: string): string {
  try {
    const parsed = JSON.parse(body) as { message?: unknown };
    return typeof parsed.message === "string" ? parsed.message.trim() : "";
  } catch {
    return "";
  }
}

export class ApiError extends Error {
  /** 后端 `message` 字段（若错误体是 JSON 且有非空 message）；界面优先展示它。 */
  readonly serverMessage: string;

  constructor(
    public status: number,
    public body: string,
  ) {
    const detail = errorBodyMessage(body);
    super(detail ? `HTTP ${status}：${detail}` : `API ${status}: ${body.slice(0, 200)}`);
    this.name = "ApiError";
    this.serverMessage = detail;
  }
}

/**
 * 界面失败提示：优先后端 `message`（说清为什么被拒、该怎么办），
 * 没有 message 时回退到 HTTP 状态码；非 ApiError 视为后端不可达。
 *
 * 以前各处只拼 `HTTP 409`，把后端写好的中文原因（嵌套根 / 重复注册 / 路径为空）
 * 全丢了，用户只能看到状态码。
 */
export function apiErrorNotice(e: unknown, prefix: string): string {
  if (e instanceof ApiError) {
    return e.serverMessage ? `${prefix}：${e.serverMessage}` : `${prefix}：HTTP ${e.status}`;
  }
  return `${prefix}：后端不可达`;
}

import type { JobDto, LyricsSearchDto, PatchRequest, TrackPage, WriteResultDto } from "./types.gen";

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
  /** 厂牌（文件里的 LABEL / PUBLISHER 帧）；老服务端不返回时为 undefined */
  label?: string | null;
  /** 语言（文件里的 LANGUAGE / TLAN 帧）；老服务端不返回时为 undefined */
  language?: string | null;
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
  /** 音频文件字节数（扫描写入 `track.file_size`；0 = 没测到） */
  file_size: number;
  status: string;
  /** 待写盘（ADR-0001）：库值领先于文件，尚未写进音频文件 */
  pending_write?: boolean;
}

export interface TrackDetailDto {
  track: TrackRowDto;
  tags: TrackTagsDto | null;
  versions: number;
  /**
   * 这首曲目在**所属曲库默认顺序**里的位置（1-based）与总数（#871）。
   * 后端在库里算一次，与库多大无关；老服务端不返回时为 `undefined`。
   *
   * `next` 是同一排序里的下一条曲目 id（最后一首为 `null`，#873）；老服务端返回的
   * `pos` 没有该字段，前端要退回「首页 500 条」的旧口径。
   */
  pos?: { index: number; total: number; next?: number | null } | null;
}

/** 决策审计：这次写入「当时凭什么这么写」 */
export interface DecisionDto {
  policy_version?: string;
  level?: number;
  level_label?: string;
  requested_level?: number | null;
  confidence?: number | null;
  source?: string;
  /** 谁发起的这次写入：null = 界面上手工改；revert:42 / batch / name-to-tag / scrape */
  origin?: string | null;
  fields?: number;
  changes?: { field: string; from?: string | null; to?: string | null }[];
  sampled?: boolean;
  at?: number;
}

export interface VersionDto {
  id: number;
  commit_id: number | null;
  tags_hash: string;
  tags: TrackTagsDto;
  created_at: number;
  /** 老版本没有决策记录 → null */
  decision?: DecisionDto | null;
}

/** 类型化端点：签名全部来自 ts-rs 生成的契约。 */
export const tracksApi = {
  list: (
    libraryId: number,
    offset = 0,
    limit = 500,
    q?: string,
    sort?: string,
    dir?: "asc" | "desc",
    missing?: boolean,
    noMatch?: boolean,
    smart?: "suggested" | "locked" | "duplicate" | "no_cover" | "pending_write",
    artist?: string,
    scrape?: string,
  ) =>
    api<TrackPage>(
      `/api/tracks?library_id=${libraryId}&offset=${offset}&limit=${limit}` +
        (q && q.trim() ? `&q=${encodeURIComponent(q.trim())}` : "") +
        (sort ? `&sort=${encodeURIComponent(sort)}&dir=${dir ?? "asc"}` : "") +
        (missing ? "&missing=true" : "") +
        (noMatch ? "&no_match=true" : "") +
        (smart ? `&smart=${smart}` : "") +
        (artist ? `&artist=${encodeURIComponent(artist)}` : "") +
        (scrape ? `&scrape=${encodeURIComponent(scrape)}` : ""),
    ),
  get: (id: number) => api<TrackDetailDto>(`/api/tracks/${id}`),
  versions: (id: number) => api<{ items: VersionDto[] }>(`/api/tracks/${id}/versions`),
  /** 操作审计（op_log）：被锁/分级跳过的记录都在这里 */
  ops: (id: number) =>
    api<{
      items: {
        id: number;
        op: string;
        detail: { reason?: string; fields?: string[] } | string;
        created_at: number;
      }[];
    }>(`/api/tracks/${id}/ops`),
  /** 字段级来源：每个字段的值来自哪个源、置信度多少 */
  fieldSources: (id: number) =>
    api<{
      track_id: number;
      items: { field: string; source: string; confidence: number | null; updated_at: number }[];
    }>(`/api/tracks/${id}/field-sources`),
  revert: (id: number, versionId: number) =>
    api<WriteResultDto>(`/api/tracks/${id}/revert/${versionId}`, { method: "POST" }),
  remove: (id: number) => api<unknown>(`/api/tracks/${id}/delete`, { method: "POST" }),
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
    api<{
      job_id?: number;
      reports?: Array<{
        root: string;
        report: { audio: number; added: number; updated: number; unchanged: number; read_failed: number; elapsed_ms: number; case_aliases?: number };
      }>;
    }>("/api/scan", {
      method: "POST",
      body: JSON.stringify(body),
    }),
};

/**
 * #901：导出请求体。`fields` 只在真的选了列时才发 ——
 * 不传这个键时后端按「全部列」导出，老调用方的结果与以前逐字节一致。
 */
function exportBody(format: string, fields?: string[]): { format: string; fields?: string[] } {
  return fields && fields.length ? { format, fields } : { format };
}

export const exportApi = {
  /** 取导出文本（预览用，不触发下载） */
  fetchText: async (format: string, fields?: string[]): Promise<string> => {
    const headers = new Headers();
    headers.set("Content-Type", "application/json");
    const token = window.__MT_TOKEN__;
    if (token) headers.set("Authorization", `Bearer ${token}`);
    const res = await fetch(`${base()}/api/export`, {
      method: "POST",
      headers,
      body: JSON.stringify(exportBody(format, fields)),
    });
    if (!res.ok) throw new ApiError(res.status, await res.text().catch(() => ""));
    // 服务端会顺带把封面写进音频文件：embedded=false 时 note 说明原因（只读/文件缺失等）
    return res.text();
  },
  /** 请求导出并触发浏览器下载；返回落盘字节数（UTF-8） */
  download: async (format: string, filename: string, fields?: string[]): Promise<number> => {
    const headers = new Headers();
    headers.set("Content-Type", "application/json");
    const token = window.__MT_TOKEN__;
    if (token) headers.set("Authorization", `Bearer ${token}`);
    const res = await fetch(`${base()}/api/export`, {
      method: "POST",
      headers,
      body: JSON.stringify(exportBody(format, fields)),
    });
    if (!res.ok) throw new ApiError(res.status, await res.text().catch(() => ""));
    // 服务端会顺带把封面写进音频文件：embedded=false 时 note 说明原因（只读/文件缺失等）
    const text = await res.text();
    const blob = new Blob([text], { type: res.headers.get("Content-Type") ?? "text/plain" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = filename;
    a.click();
    URL.revokeObjectURL(url);
    // #481：下载的文件按 UTF-8 落盘，而 JS 的 text.length 是 UTF-16 码元数——
    // 中文每字 3 字节却只算 1，界面就会报「1,155 字节」而磁盘上是 1,427 字节。
    // 用 TextEncoder 量一遍，报的数就是用户真正拿到的大小。
    return new TextEncoder().encode(text).length;
  },
};

export interface OrganizePlanRow {
  track_id: number;
  old_rel: string;
  new_rel: string;
  status: string;
  /** 同批里先占住目标的那首的 track_id；只有 skip-conflict 有值。 */
  conflict_with?: number | null;
}

export interface OrganizeReportRow {
  track_id: number;
  old_rel: string;
  new_rel: string;
  /** moved | failed | skipped */
  status: string;
  reason?: string | null;
  /** 机器可读的原因码；前端用它查 i18n 键（见 features/organize/reasonLabel.ts）。 */
  reason_code?: string | null;
  /** 同批里先占住目标的那首的 track_id；只有批内冲突有值。 */
  conflict_with?: number | null;
}

export interface OrganizeReport {
  moved: number;
  failed: number;
  skipped: number;
  failures: string[];
  rows: OrganizeReportRow[];
  journal: string;
}

export const organizeApi = {
  plan: (template?: string, strategy?: string) =>
    api<{ rows: OrganizePlanRow[]; ok: number; reversible?: boolean }>("/api/organize/plan", {
      method: "POST",
      body: JSON.stringify({ template, strategy }),
    }),
  apply: (template?: string, strategy?: string) =>
    api<OrganizeReport>("/api/organize/apply", {
      method: "POST",
      body: JSON.stringify({ template, strategy }),
    }),
  reverse: () => api<OrganizeReport>("/api/organize/reverse", { method: "POST" }),
};

export interface LibraryDto {
  id: number;
  name: string;
  base_dir: string;
  offline: boolean;
  track_count: number;
  root_count: number;
  roots: string[];
  level: string;
  excludes: string[];
}

export interface ImportRowPlan {
  csv_path: string;
  local_path: string | null;
  matched: string;
  action: string;
  fields: string[];
  track_id: number | null;
  values: Record<string, string>;
}

export interface ImportPlan {
  rows: ImportRowPlan[];
  update: number;
  create: number;
  skip: number;
  /** 本版本导入不新建曲目：create 行在执行时会被跳过（#488，后端 plan 给出，界面不要自己猜） */
  create_unsupported: boolean;
}

export interface ImportApplyReport {
  updated: number;
  failed: number;
  skipped: number;
  errors: string[];
}

const importBody = (content: string, column_map: Record<string, string>, conflict = "fill") =>
  JSON.stringify({ content, column_map, conflict, root_remap: null });

export interface MeDto {
  ok: boolean;
  read_only: boolean;
  data_dir: string;
}

export interface CoverCandidate {
  source: string;
  url: string;
  thumb: string | null;
  album: string | null;
  artist: string | null;
  year: number | null;
  front: boolean;
}

export const coverApi = {
  url: (id: number, v = 0) => `${base()}/api/tracks/${id}/cover?t=${v}`,
  /** 从 iTunes / Cover Art Archive 找候选封面（网络请求，可能几秒） */
  candidates: (id: number) =>
    api<{ items: CoverCandidate[] }>(`/api/tracks/${id}/cover/candidates`),
  /** 批量补封面：按专辑归组，同专辑只下载一次再分发 */
  fill: (req: {
    track_ids?: number[];
    library_id?: number;
    only_missing?: boolean;
    dry_run?: boolean;
    embed?: boolean;
    limit?: number;
  }) =>
    api<{
      ok: boolean;
      truncated: boolean;
      /** 非预览时返回：任务在后台跑，用 waitJob 拿结果 */
      job_id?: number;
      report?: {
        considered: number;
        groups: number;
        applied: number;
        skipped_existing: number;
        no_source: number;
        failed: number;
        embedded: number;
        dry_run: boolean;
        errors: string[];
        groups_detail: {
          album: string;
          artist: string | null;
          tracks: number;
          need: number;
          source: string | null;
          error: string | null;
        }[];
      };
    }>("/api/covers/fill", { method: "POST", body: JSON.stringify(req) }),
  /** 下载指定候选并写入音频（embed=false 只存不写） */
  fromUrl: (id: number, url: string, embed = true) =>
    api<{
      ok: boolean;
      bytes: number;
      embedded: boolean;
      stored?: string | null;
      bytes_before?: number;
      bytes_after?: number;
    }>(`/api/tracks/${id}/cover/from-url`, {
      method: "POST",
      body: JSON.stringify({ url, embed }),
    }),
  upload: async (id: number, file: File) => {
    const headers = new Headers();
    headers.set("Content-Type", file.type || "image/jpeg");
    const token = window.__MT_TOKEN__;
    if (token) headers.set("Authorization", `Bearer ${token}`);
    const res = await fetch(`${base()}/api/tracks/${id}/cover`, { method: "POST", headers, body: file });
    if (!res.ok) throw new ApiError(res.status, await res.text().catch(() => ""));
    // 服务端会顺带把封面写进音频文件：embedded=false 时 note 说明原因（只读/文件缺失等）
    return (await res.json()) as {
      ok: boolean;
      bytes: number;
      /** 是否已写进音频文件本身 */
      embedded?: boolean;
      /** embedded=false 时的原因（只读模式 / 文件缺失 / 写失败） */
      note?: string | null;
    };
  },
  remove: (id: number) =>
    api<{ removed: boolean; unembedded?: number; note?: string | null }>(`/api/tracks/${id}/cover`, {
      method: "DELETE",
    }),
  history: (id: number) =>
    api<{ items: { version: string; bytes: number; modified_at: number | null }[] }>(
      `/api/tracks/${id}/cover/history`,
    ),
  restore: (id: number, version: string) =>
    api<{ ok: boolean; bytes: number; embedded?: boolean; note?: string | null }>(
      `/api/tracks/${id}/cover/restore`,
      { method: "POST", body: JSON.stringify({ version }) },
    ),
  /**
   * 内嵌封面张数：**要读音频文件**，库根在网络盘上时可能几十秒才回。
   * 曲目页每打开一首都会问一次，所以调用方必须给它一个上限（传 `init.signal`），
   * 否则几次翻页就能把浏览器对同源的 6 条连接占满，之后连详情都发不出去
   * （表现就是「下一首」点两下之后彻底不动）。
   */
  embedded: (id: number, init?: RequestInit) =>
    api<{ cover_front: number }>(`/api/tracks/${id}/cover/embedded`, init),
  embed: (id: number) =>
    api<{ ok: boolean; bytes_before: number; bytes_after: number }>(`/api/tracks/${id}/cover/embed`, {
      method: "POST",
    }),
};

export const pipelineApi = {
  /** 后台流水线当前阶段与各阶段积压 */
  state: () =>
    api<{
      stage: string;
      manual: boolean;
      slot_secs: number;
      backlog: { fp: number; tags: number };
    }>("/api/pipeline"),
  /** 处理范围（目录前缀），空字符串 = 全库 */
  scope: () => api<{ prefix: string }>("/api/pipeline/scope"),
  setScope: (prefix: string) =>
    api<{ ok: boolean; prefix: string }>("/api/pipeline/scope", {
      method: "POST",
      body: JSON.stringify({ prefix }),
    }),
};

export const systemApi = {
  me: () => api<MeDto>("/api/me"),
  health: () => api<{ ok: boolean; version: string; read_only: boolean }>("/healthz"),
  healthDeep: async (): Promise<HealthDeepDto> => {
    const r = await apiJsonWithStatus<HealthDeepDto>("/healthz?deep=1");
    return r.data ?? { ok: false, status: "unknown" };
  },
};

/** `/healthz?deep=1` 的降级诊断（#1024 看门狗/worker 心跳）。 */
export interface HealthDeepDto {
  ok: boolean;
  status?: string;
  db_ok?: boolean;
  db_ms?: number;
  workers_age_secs?: Record<string, number | null>;
  stalled?: string[];
  watchdog?: {
    active: number;
    timed_out: number;
    last_timeout_age_secs: number | null;
  };
}

export interface BackupFile {
  name: string;
  bytes: number;
}

export const backupApi = {
  list: () => api<{ files: BackupFile[] }>("/api/backup"),
  create: () => api<{ name: string; bytes: number }>("/api/backup", { method: "POST" }),
  cleanup: () => api<{ removed: number; kept: number }>("/api/backup", { method: "DELETE" }),
};

export const importApi = {
  plan: (content: string, column_map: Record<string, string>, conflict = "fill") =>
    api<ImportPlan>("/api/import/plan", { method: "POST", body: importBody(content, column_map, conflict) }),
  // 导入是后台任务：这里透明地等它跑完，调用方拿到的仍是报告
  apply: async (content: string, column_map: Record<string, string>, conflict = "fill") => {
    const r = await api<ImportApplyReport & { job_id?: number }>("/api/import/apply", {
      method: "POST",
      body: importBody(content, column_map, conflict),
    });
    return r.job_id ? await waitJob<ImportApplyReport>(r.job_id) : r;
  },
  mtlib: (content: string) =>
    api<{ created: number; existed: number; libraries: Array<{ id: number; name: string }> }>(
      "/api/import/mtlib",
      { method: "POST", body: JSON.stringify({ content }) },
    ),
};

export interface NotificationItem {
  id: number;
  sev: string;
  title: string;
  body: string | null;
  created_at: number;
  read_at: number | null;
}

export const notificationsApi = {
  list: () => api<{ items: NotificationItem[] }>("/api/notifications"),
  read: (id: number) =>
    api<{ ok: boolean }>(`/api/notifications/${id}/read`, { method: "POST" }),
};

export const librariesApi = {
  setExcludes: (id: number, excludes: string[]) =>
    api<{ ok: boolean; excludes: string[] }>("/api/libraries/" + id + "/excludes", {
      method: "PUT",
      body: JSON.stringify({ excludes }),
    }),
  setLevel: (id: number, level: string) =>
    api<{ ok: boolean; level: string }>("/api/libraries/" + id + "/level", {
      method: "PUT",
      body: JSON.stringify({ level }),
    }),
  list: () => api<LibraryDto[]>("/api/libraries"),
  create: (name: string, base_dir: string) =>
    api<{ id: number }>("/api/libraries", {
      method: "POST",
      body: JSON.stringify({ name, base_dir }),
    }),
  remove: (id: number) => api<{ deleted: number }>(`/api/libraries/${id}`, { method: "DELETE" }),
  /** 修改根路径（换盘符/搬迁）；曲目记录保留 */
  updateRoot: (id: number, from: string, path: string) =>
    api<{ ok: boolean; path: string }>(`/api/libraries/${id}/roots/update`, {
      method: "POST",
      body: JSON.stringify({ from, path }),
    }),
  /** 移除一个根（库里唯一的根不允许移除） */
  removeRoot: (id: number, from: string) =>
    api<{ ok: boolean }>(`/api/libraries/${id}/roots/remove`, {
      method: "POST",
      body: JSON.stringify({ from }),
    }),
  addRoot: (id: number, path: string) =>
    api<void>(`/api/libraries/${id}/roots`, {
      method: "POST",
      body: JSON.stringify({ path }),
    }),
};

export interface SourceInfo {
  id: string;
  name: string;
  kind: string;
  trust: number;
  enabled: boolean;
  /** 每源独立代理：空/未填 = 直连；`http://host:port` = 走该代理；`direct` = 显式直连 */
  proxy?: string | null;
}

export const sourcesApi = {
  get: () => api<SourceInfo[]>("/api/sources"),
  put: (sources: SourceInfo[]) =>
    api<{ ok: boolean }>("/api/sources", { method: "PUT", body: JSON.stringify({ sources }) }),
};

/**
 * 数据源页凭据的展示口径（#496 验收 3）。
 *
 * 后端只回 `key_hint`（`…AB12`）与 `source`。以前这两条被塞进输入框 placeholder，
 * 与「留空表示不修改」叠在一起，用户看不出这是哪一个 token、从哪来的
 * （`artifacts/ux/inventory.md` §数据源页）。现在统一算成「尾号 + 来源」一行说明，
 * placeholder 只回答「要不要改」。
 *
 * 与 `libraryCountsView` 同一个位置、同一个理由：页面只负责渲染，口径在这里可单测。
 */
export interface CredentialConfig {
  has_key: boolean;
  /** 已是 `…AB12` 形状；空串表示没有或太短 */
  key_hint: string;
  source: "env" | "db";
}

export type CredentialState = "loading" | "missing" | "saved-env" | "saved-ui";

export function credentialState(cfg: CredentialConfig | undefined): CredentialState {
  if (!cfg) return "loading";
  if (!cfg.has_key) return "missing";
  return cfg.source === "env" ? "saved-env" : "saved-ui";
}

export interface CredentialLines {
  state: CredentialState;
  /** 输入框下面的说明行；空串表示这一档不显示（加载中） */
  summary: string;
  /** 输入框 placeholder */
  placeholder: string;
  /** 已保存的尾号（`…AB12`），没有凭据时为空串 */
  tail: string;
}

/**
 * @param label 人话里的名字（如「Discogs token」）——说明行靠它回答「这是哪一个」。
 * @param missingPlaceholder 没配置时的 placeholder（各源自己的获取方式）。
 * @param t 调用方传入，避免把 i18n 搬进 client。
 */
export function credentialLines(
  cfg: CredentialConfig | undefined,
  t: (key: string, vars?: Record<string, string | number>) => string,
  label: string,
  missingPlaceholder: string,
): CredentialLines {
  const state = credentialState(cfg);
  if (state === "loading") {
    return { state, summary: "", placeholder: missingPlaceholder, tail: "" };
  }
  if (state === "missing") {
    return {
      state,
      summary: t("还没配置 {label}：保存后会在这里显示尾号，方便你确认是哪一个。", { label }),
      placeholder: missingPlaceholder,
      tail: "",
    };
  }
  const tail = cfg && cfg.key_hint ? cfg.key_hint : "…";
  const origin = state === "saved-env" ? t("环境变量/.env 预设") : t("界面配置");
  // 来自环境变量时补一句「在这里保存会以界面为准」，否则用户不知道改哪个才算数。
  const summary =
    state === "saved-env"
      ? t("已保存 {label}：尾号 {tail} · 来源：{origin}；在这里填写并保存会以界面配置为准。", { label, tail, origin })
      : t("已保存 {label}：尾号 {tail} · 来源：{origin}", { label, tail, origin });
  return {
    state,
    summary,
    placeholder: t("留空表示不修改已保存的 {label}", { label }),
    tail,
  };
}

/**
 * 桌面专属设置项在网页版里的可交互状态（#496 验收 3）。
 *
 * 开机自启 / 关闭窗口最小化到托盘 / 单实例只在 Tauri 壳里由 Rust 侧读取；
 * 网页版里这三个开关以前照样可点，点了只是往 localStorage 写一个没人读的值——
 * 用户以为改了，实际什么都不会发生。
 *
 * 判据与 `lib/tauri.ts` 的 `inTauri()` 相同：只看 `__TAURI_INTERNALS__` 在不在，
 * 不看 UA、端口或构建模式。
 */
export interface DesktopOnlyState {
  /** 网页版里必须禁用 */
  disabled: boolean;
  /** 一次性说明（渲染在区块顶部）；桌面端为空串 */
  note: string;
}

export function desktopOnlyState(inDesktop: boolean, t: (key: string) => string): DesktopOnlyState {
  return inDesktop
    ? { disabled: false, note: "" }
    : { disabled: true, note: t("仅桌面端生效：网页版不能改这个设置") };
}

/**
 * Discogs 的四档状态（issue #338）。
 *
 * - `unconfigured`：没 token（从没配过）；
 * - `disabled`：用户**显式**关掉了；
 * - `default_off`：开关停在默认位置——用户从没动过它；
 * - `enabled`：可用。
 */
export type DiscogsState = "unconfigured" | "disabled" | "default_off" | "enabled";

/**
 * 按四档状态给出数据源页该显示的一句说明（#338 验收：前端按新状态给出正确文案）。
 *
 * 每档只说用户真正缺的那一步：
 * - 「从没配过」说 token，不说「已关闭」——用户没关过任何东西；
 * - 「用户关掉了」与「用户从没动过」是两句不同的话，不得合并。
 */
export function discogsStateHint(
  state: DiscogsState | undefined,
  hasKey: boolean,
  t: (key: string) => string,
): string {
  switch (state) {
    case "unconfigured":
      return t("Discogs 还没有 token：填上个人 token 后才会用于刮削。");
    case "default_off":
      return t("Discogs 默认关闭：勾选「启用」后才会用于刮削。");
    case "disabled":
      return t("Discogs 已在设置中关闭：勾选「启用」后才会用于刮削。");
    case "enabled":
      return t("Discogs 已启用，会用于刮削。");
    default:
      // 后端还没给状态（旧版本）时按有没有凭据兜底，不编造「已关闭」。
      return hasKey
        ? t("Discogs 已启用，会用于刮削。")
        : t("Discogs 还没有 token：填上个人 token 后才会用于刮削。");
  }
}

/** 一条配置项（界面配置 > 环境变量 > 默认）。 */
export interface ConfigItem {
  key: string;
  env: string;
  label: string;
  group: string;
  kind: "bool" | "int" | "text";
  value: string;
  /** ui = 界面设置的；env = 环境变量；default = 代码默认值 */
  from: "ui" | "env" | "default";
  /** immediate | next_run | restart */
  apply: "immediate" | "next_run" | "restart";
  /** 界面上的中文措辞：立即生效 / 下次任务生效 / 需重启 */
  apply_label: string;
  /** 兼容旧字段：apply === "restart" */
  restart_required: boolean;
}

export const configApi = {
  list: () => api<{ items: ConfigItem[] }>("/api/config"),
  set: (key: string, value: string | null) =>
    api<{ ok: boolean; value: string; from: string; restart_required: boolean }>("/api/config", {
      method: "PUT",
      body: JSON.stringify({ key, value }),
    }),
};

export interface ProxyItem {
  id: string;
  name: string;
  /** 空 = 未配置（直连或环境变量兜底） */
  proxy: string | null;
}

export const proxyApi = {
  list: () => api<{ items: ProxyItem[] }>("/api/proxy"),
  set: (id: string, proxy: string | null) =>
    api<{ ok: boolean; proxy: string | null }>("/api/proxy", {
      method: "PUT",
      body: JSON.stringify({ id, proxy }),
    }),
};

/** 七维打分的逐项构成（0..1），界面据此解释「为什么是它」 */
export interface ScoreBreakdown {
  title: number;
  artist: number;
  album: number;
  duration: number;
  track: number;
  trust: number;
  year: number;
  total: number;
  /** 各维度是否两侧都有值；未知维度不参与总分，界面显示为半透明 */
  known?: boolean[];
}

/** 单个字段的来源证据（issue #7）：独立源的同意/冲突票数 */
export interface MatchEvidence {
  field: string;
  agree: number;
  conflict: number;
}

export interface MatchCand {
  source: string;
  release_id: string;
  title: string;
  artist: string | null;
  album?: string | null;
  year: number | null;
  track_count: number | null;
  score: number;
  duration_sec?: number | null;
  track_no?: number | null;
  breakdown?: ScoreBreakdown | null;
  /** U3：逐字段构成（相似度 / 权重 / 贡献 / 证据）；指纹候选为 null */
  score_breakdown?: CandidateScoreBreakdownDto | null;
  /** 空数组 = 无独立来源信号，不能把高分当成「已被证实」 */
  evidence?: MatchEvidence[];
}

/** 后端已经算好的「哪个候选最像」——含分差与「不确定」判定。
 *  前端必须用它：光看分数会把「两个都很像」误当成「第一名就是答案」。 */
export interface MatchPick {
  best: number | null;
  ambiguous: boolean;
  margin: number;
}

/** 抽检闭环：自动写入被抽中的条目 → 人工判对错 → 精度统计 → 熔断 */
export const auditApi = {
  pending: () =>
    api<{
      items: {
        track_id: number;
        version_id: number | null;
        origin: string | null;
        created_at: number;
        title: string;
        artist: string;
        album: string;
        rel_path: string;
        /**
         * 熔断期间只出了建议、**没有写盘**（#9 AC2 / #736 R2）。
         * 这类样本没有 version_id，界面要据此显示「建议待判」徽标。
         */
        suggestion?: boolean;
        /**
         * 机器建议改成什么（`field` → 目标值）。
         * 读不到提案时是空数组——不知道就说不知道，不编。
         */
        suggested?: { field: string; to: string }[];
      }[];
      state: { state: string; lb: number | null; samples: number; correct: number } | null;
    }>("/api/audit/pending"),
  verdict: (trackId: number, correct: boolean) =>
    api<{ ok: boolean; state: { state: string; lb: number | null } }>("/api/audit/verdict", {
      method: "POST",
      body: JSON.stringify({ track_id: trackId, correct }),
    }),
};

export const matchApi = {
  run: (trackId: number) =>
    api<{ candidates: MatchCand[]; pick?: MatchPick }>("/api/match", {
      method: "POST",
      body: JSON.stringify({ track_id: trackId }),
    }),
};

/**
 * 候选来源汇总（#490）。
 *
 * 状态条曾经写死「来自 /api/match（MusicBrainz）」，但候选实际可能来自
 * netease 兜底——来源标注必须取候选自身的 `source`，不能写死。
 */
export interface MatchSourceSummary {
  sources: string[];
  mixed: boolean;
}

/**
 * 把候选的 `source` 去重（按首次出现顺序），并标出是否混合了多个源。
 * 空白来源忽略；`null` / `undefined` / 空数组都返回空结果，不抛。
 */
export function matchSourceSummary(
  cands: ReadonlyArray<{ source?: string | null }> | null | undefined,
): MatchSourceSummary {
  const sources: string[] = [];
  for (const c of cands ?? []) {
    const s = c?.source?.trim();
    if (!s || sources.includes(s)) continue;
    sources.push(s);
  }
  return { sources, mixed: sources.length > 1 };
}

export type MatchPickBadge = "scored" | "pick" | "none";

/** 右栏「对齐结果」卡片要显示的四处值（#490）。 */
export interface MatchPickView {
  badge: MatchPickBadge;
  scoreText: string;
  barPct: number;
  candidateCount: number;
  selectedNo: number;
}

/**
 * 候选数 / 选中下标 / 选中分数 → 右栏卡片的展示值。
 *
 * - 没有候选 → `none`（分数「—」、0 候选、未选中）；
 * - 有候选但用户还没选（`selectedScore == null`）→ `pick`，分数显示「—」。
 *   旧实现把「还没选」渲染成 `0/100` + 「暂无候选」，与左栏 8 条候选自相矛盾；
 *   0 分和「还没选」是两件事，不能用 0 冒充。
 * - 有分数 → `scored`，四舍五入到整数，进度条 clamp 在 0..100。
 */
export function matchPickView(
  candidateCount: number,
  selectedIndex: number,
  selectedScore: number | null,
): MatchPickView {
  const count = Math.max(0, Math.trunc(candidateCount));
  if (count <= 0) {
    return { badge: "none", scoreText: "—", barPct: 0, candidateCount: 0, selectedNo: 0 };
  }
  if (selectedScore == null) {
    return { badge: "pick", scoreText: "—", barPct: 0, candidateCount: count, selectedNo: 0 };
  }
  const pct = Math.min(100, Math.max(0, Math.round(selectedScore * 100)));
  return {
    badge: "scored",
    scoreText: String(pct),
    barPct: pct,
    candidateCount: count,
    selectedNo: selectedIndex + 1,
  };
}

export interface EncRow {
  track_id: number;
  path: string;
  field: string;
  current: string;
  proposed: string | null;
  status: string;
  /** 歧义行的候选解释（`{编码, 文本}`）。后端在 wire 上是 `"<编码>: <文本>"` 字符串，#912 归一。 */
  candidates: EncCandidate[];
}

/** wire 上的原始行：候选还是字符串数组（老服务端可能连这个字段都没有）。 */
type RawEncRow = Omit<EncRow, "candidates"> & { candidates?: unknown };

export const encodingApi = {
  /**
   * 编码体检。
   *
   * 候选由后端 `crates/mt-server/src/encoding_scan.rs` 按 `"<编码>: <文本>"` 拼出来；
   * 归一成 `{encoding, text}` 在客户端做，因为界面既要显示「在纠结哪两种编码」，
   * 又要在用户选中后知道该写什么文本（#912）。归一逻辑本身在 `lib/encodingFix.ts`。
   */
  scan: async (limit = 2000) => {
    const res = await api<{ rows: RawEncRow[]; scanned: number; repair: number; ambiguous: number }>(
      "/api/encoding/scan",
      {
        method: "POST",
        body: JSON.stringify({ limit }),
      },
    );
    return {
      ...res,
      rows: res.rows.map((row) => ({ ...row, candidates: parseCandidates(row.candidates) })),
    };
  },
};

export interface LockRow {
  id: number;
  kind: string;
  /** library | dir | album | track | field */
  scope: string;
  /** readonly | nooverwrite | nomove | nosidecar（ADR-0002） */
  effect: string;
  /** track → 曲目 id；field → "<曲目id>:<字段>"；dir → 相对库根的目录；album → album_key */
  target_key: string | null;
  owner: string;
  /** unix 秒（表默认 `unixepoch()`）；锁管理台据此显示「加锁时间」 */
  acquired_at: number;
  expires_at: number | null;
  /** 服务端 join 出来的曲目信息（库级锁没有） */
  track_id?: number | null;
  library_id?: number | null;
  track_title?: string | null;
}

/** 一档抽检精度：数据源 × 置信度档 × 文件类型（#10 AC1/AC3）。 */
export interface PrecisionBucket {
  source: string;
  /** 置信度档代码：`ge0.99` / `0.95-0.99` / `0.90-0.95` / `lt0.90` */
  band: string;
  file_kind: string;
  samples: number;
  correct: number;
  /** Wilson 95% 下界 */
  lb: number | null;
}

export interface AutomationState {
  state: string;
  lb: number | null;
  samples: number;
  correct: number;
  /** 分档明细；旧后端没有该字段时按空数组处理 */
  breakdown?: PrecisionBucket[];
  /**
   * 已被按档熔断降级的档（#10 AC3 选项 A）：服务端判定结果，
   * 客户端只展示、不复算阈值。旧后端没有该字段时按空数组处理。
   */
  degraded?: PrecisionBucket[];
}

export interface AutomationCfg {
  level: number;
  auto_scan: boolean;
  auto_scan_interval_min: number;
  auto_scan_last: number;
}

export const automationApi = {
  state: () => api<AutomationState>("/api/automation/state"),
  getLevel: () => api<AutomationCfg>("/api/automation/config"),
  setLevel: (level: number) =>
    api<{ ok: boolean }>("/api/automation/config", {
      method: "PUT",
      body: JSON.stringify({ level }),
    }),
  cfg: () => api<AutomationCfg>("/api/automation/config"),
  /** 人工确认一批抽检：熔断后要靠它才能恢复 */
  manualCheck: () =>
    api<{ ok: boolean; state: { state: string; lb: number | null } }>(
      "/api/automation/manual-check",
      { method: "POST" },
    ),
  /** #941：立即熔断（不等抽检失准）——`manualCheck` 的对偶，自动写入立刻转成只给建议 */
  forceSuspend: () =>
    api<{ ok: boolean; state: { state: string; lb: number | null } }>(
      "/api/automation/force-suspend",
      { method: "POST" },
    ),
  save: (patch: Partial<AutomationCfg>) =>
    api<{ ok: boolean }>("/api/automation/config", {
      method: "PUT",
      body: JSON.stringify(patch),
    }),
};

export type BatchOp = { op: string } & Record<string, unknown>;

export const batchApi = {
  /** 可选操作与字段（界面渲染表单用，避免前端硬编码选项） */
  actions: () =>
    api<{
      fields: { key: string; label: string }[];
      ops: {
        op: string;
        label: string;
        needs_field: boolean;
        params: string[];
        modes?: string[];
      }[];
      max_tracks: number;
    }>("/api/batch/actions"),
  /** 只算不给：返回会影响多少首、前几首的样例 */
  preview: (track_ids: number[], actions: BatchOp[]) =>
    api<{
      selected: number;
      will_change: number;
      total_changes: number;
      samples: {
        track_id: number;
        rel_path: string;
        changes: { field: string; from: string | null; to: string | null }[];
      }[];
      errors: { track_id: number; error: string }[];
    }>("/api/batch/preview", {
      method: "POST",
      body: JSON.stringify({ track_ids, actions }),
    }),
  run: (track_ids: number[], actions: BatchOp[]) =>
    api<{
      ok: boolean;
      applied: number;
      skipped: number;
      failed: number;
      locked_fields: number;
      errors: { track_id: number; error: string }[];
    }>("/api/batch/run", {
      method: "POST",
      body: JSON.stringify({ track_ids, actions }),
    }),
};

export type GapKind =
  | "no_cover"
  | "no_album"
  | "no_album_artist"
  | "no_artist"
  | "no_year"
  | "no_genre"
  | "no_track_no"
  | "no_disc_no"
  | "no_duration"
  | "no_lyricist"
  | "no_composer"
  | "no_language"
  | "no_label"
  | "no_bpm"
  | "no_isrc"
  | "no_barcode"
  | "no_title"
  | "no_tags"
  | "orphan_track"
  | "orphan_file";

export const gapsApi = {
  counts: (libraryId: number) =>
    api<{ library_id: number; total: number; counts: Record<string, number> }>(
      `/api/libraries/${libraryId}/gaps`,
    ),
  /** #913：`offset` 让缺口清单能翻过第一页（后端把 `limit` 夹在 1..500）。 */
  items: (libraryId: number, kind: GapKind, limit = 200, offset = 0) =>
    api<{
      items: { track_id: number; rel_path: string; title: string | null; kind: string }[];
    }>(`/api/libraries/${libraryId}/gaps/${kind}?limit=${limit}&offset=${offset}`),
  /** 标记「文件已失」——只改状态，不删记录 */
  markMissing: (trackId: number) =>
    api<{ ok: boolean }>(`/api/tracks/${trackId}/mark-missing`, { method: "POST" }),
};

/**
 * #795 裁决 C：影子（专辑级对齐）汇总报告。
 *
 * 数据来自库里已存的影子记录（批量刮削时写进提案 payload 的那份 `album_shadow`），
 * 服务端只读汇总并落一份 `<data>/shadow/latest.json`。
 * `legacy_errors` 恒为 `null`：现行错误数要期望值，真实库给不出。
 */
export type ShadowReport = {
  schema: string;
  library_id: number;
  generated_at: number;
  groups: number;
  tracks: number;
  changed: number;
  moved: number;
  unmatched: number;
  legacy_errors: number | null;
  items: {
    album: string;
    album_artist: string;
    tracks: number;
    paired: number;
    moved: number;
    unmatched: number;
    changed: number;
  }[];
};

export const shadowApi = {
  report: (libraryId: number) =>
    api<ShadowReport>(`/api/libraries/${libraryId}/shadow-report`),
};

export const nametagApi = {
  /** 预览：只算不给，解析结果是猜的 */
  preview: (track_ids: number[]) =>
    api<{
      items: {
        track_id: number;
        rel_path: string;
        parsed: {
          artist: string | null;
          album: string | null;
          title: string | null;
          track_no: number | null;
          rule: string;
          raw: string;
        };
        fillable: { field: string; from: null; to: string }[];
        conflicts: { field: string; from: string; to: string; differs: boolean }[];
      }[];
    }>("/api/name-to-tag/preview", {
      method: "POST",
      body: JSON.stringify({ track_ids }),
    }),
  /** 采纳：默认只补空字段 */
  apply: (track_ids: number[], overwrite = false) =>
    api<{ ok: boolean; applied: number; skipped: number; failed: number }>(
      "/api/name-to-tag/apply",
      { method: "POST", body: JSON.stringify({ track_ids, overwrite }) },
    ),
};

export interface WatchEventRow {
  id: number;
  library_id: number;
  rel_path: string;
  /** new：磁盘上有、库里没有；missing：库里有、磁盘上没了 */
  kind: "new" | "missing";
  size: number | null;
  mtime: number | null;
  status: "open" | "acked";
  created_at: number;
}

export const watchApi = {
  status: () =>
    api<{
      enabled: boolean;
      interval_sec: number;
      last_run: number | null;
      open: number;
      new: number;
      missing: number;
    }>("/api/watch/status"),
  config: (patch: { enabled?: boolean; interval_sec?: number }) =>
    api<{ ok: boolean }>("/api/watch/config", {
      method: "PUT",
      body: JSON.stringify(patch),
    }),
  events: (status: "open" | "all" = "open") =>
    api<{ items: WatchEventRow[] }>(`/api/watch/events?status=${status}`),
  ack: (id: number) =>
    api<void>(`/api/watch/events/${id}/ack`, { method: "POST" }),
  ackAll: () =>
    api<{ ok: boolean; acked: number }>("/api/watch/events/ack-all", {
      method: "POST",
    }),
};

export const locksApi = {
  list: (libraryId?: number) =>
    api<{ items: LockRow[] }>(
      libraryId ? `/api/locks?library_id=${libraryId}` : "/api/locks",
    ),
  create: (kind: string, scope: string, target: string, effect = "readonly") =>
    api<{ ok: boolean }>("/api/locks", {
      method: "POST",
      body: JSON.stringify({
        kind,
        scope,
        effect,
        target_key: target,
        owner: "ui",
        ttl_ms: null,
      }),
    }),
  release: (id: number, owner = "ui") =>
    api<void>(`/api/locks/${id}/release`, {
      method: "POST",
      body: JSON.stringify({ owner }),
    }),
};

export interface JobRow {
  payload?: string | null;
  /** 当前在做什么（人话）：进度是数字，这条是消息 */
  message?: string | null;
  /** 最后一次心跳：判断任务是不是卡住了 */
  heartbeat_at?: number | null;
  /** 扫描阶段：walk=遍历目录，ingest=入库；其它任务为 null */
  phase?: "walk" | "ingest" | null;
  id: number;
  kind: string;
  status: string;
  progress: number;
  total: number;
  error: string | null;
  created_at: number;
}

export interface DuplicateGroup {
  /** 组键（`meta:<成员 id 升序>`），「标记为不重复」原样回传 */
  key: string;
  title: string;
  artist: string;
  count: number;
  total_bytes: number;
  paths: string[];
  track_ids: number[];
  /** 逐条成员：A/B 对照与「建议保留」都基于它（#491 验收 1） */
  members: DupMember[];
  /** 后端算好的建议保留项（无损优先 → 更大优先），可能为 null */
  suggested_keep_track_id?: number | null;
}

export interface TrashItem {
  id: number;
  orig_path: string;
  file_size: number;
  batch?: string;
  deleted_at?: number;
  expires_at?: number;
}

export const trashApi = {
  list: () => api<{ items: TrashItem[] }>("/api/trash"),
  restore: (id: number) => api<unknown>(`/api/trash/${id}/restore`, { method: "POST" }),
  // 真删文件是后台任务：透明地等它跑完，调用方拿到的仍是 { purged }
  purge: async () => {
    const r = await api<{ purged?: number; job_id?: number }>("/api/trash/purge", { method: "POST" });
    return r.job_id ? await waitJob<{ purged: number }>(r.job_id) : (r as { purged: number });
  },
};

export const rootsApi = {
  add: (libraryId: number, path: string) =>
    api<void>(`/api/libraries/${libraryId}/roots`, {
      method: "POST",
      body: JSON.stringify({ path }),
    }),
};

export interface ExactGroup {
  /** 组键（`exact:` / `acoustic:` + 成员 id 升序），「标记为不重复」原样回传 */
  key: string;
  fp: string;
  kind: string;
  count: number;
  total_bytes: number;
  paths: string[];
  track_ids: number[];
  title: string;
  artist: string;
  members: DupMember[];
  suggested_keep_track_id?: number | null;
}

export interface DupMember {
  track_id: number;
  rel_path: string;
  file_size: number;
  title: string;
  artist: string;
  /** 扩展名推出来的格式标签（`flac` / `mp3` / …），未知为空串 */
  format: string;
  /** 无损格式：同为同一录音时优先保留 */
  lossless: boolean;
}

export const duplicatesApi = {
  get: () =>
    api<{
      groups: DuplicateGroup[];
      total: number;
      /** 指纹完全相同的「确定重复」组 */
      exact?: ExactGroup[];
      exact_total?: number;
      /** Chromaprint 距离够近的「同一录音」组 */
      acoustic?: ExactGroup[];
      acoustic_total?: number;
      /** 用户标过「不重复」的组数（已被过滤掉，界面据此说明） */
      ignored_total?: number;
      /**
       * 被标过「不重复」的组键（`<档位>:<成员 id>`，不含路径/标题）。
       * 界面拿它做**逐组**恢复（#573 第 3 项）；老后端没有这个字段 = 只能「全部恢复」。
       */
      ignored_keys?: string[];
    }>("/api/duplicates"),
  /**
   * 标记为不重复（#491 验收 2）：只写一个偏好键，不动文件与曲目。
   * 传组键（`/api/duplicates` 原样给出的 `key`）。
   */
  ignore: (keys: string[]) =>
    api<{ ok: boolean; added: number }>("/api/duplicates", {
      method: "POST",
      body: JSON.stringify({ keys }),
    }),
  /**
   * 撤销「不重复」（#571 第 6 条）：把组键从忽略清单里删掉，组重新回到列表。
   * 传空数组 = 全部恢复（界面的「恢复全部」入口）；与标记对称，只动偏好不动文件。
   */
  restore: (keys: string[] = []) =>
    api<{ ok: boolean; removed: number }>("/api/duplicates/restore", {
      method: "POST",
      body: JSON.stringify({ keys }),
    }),
};

// reviewApi 与 review_item 表已删除（Q9 裁决 / SPEC-migrate-accept-semantics）：
// 复核队列由 scrapeApi.proposals（scrape_proposal 表）承担。

export interface ScrapeProposalItem {
  track_id: number;
  score: number | null;
  /** 统一识别信号；旧 payload 缺字段时为 null，只能按未知/复核处理 */
  margin?: number | null;
  ambiguous?: boolean | null;
  top_score?: number | null;
  second_score?: number | null;
  /**
   * 七维 known 掩码（#655 / 父单 #7）：`false` = 这一维两边不齐、没有可比信息，
   * `true` = 有值可比较。键名是 title / artist / album / duration / track / trust / year，
   * 与 `/api/match` 的 `score_breakdown.dimensions[].field` 同名。
   *
   * `null`/缺省 = 旧记录（那一轮没记这个掩码），**不能当成七维全 `false`**——
   * 否则老数据会在界面上凭空长出七个「没有可比信息」的维度。
   */
  known?: Record<string, boolean> | null;
  /**
   * 七维逐字段置信度（#706 / 父单 #7 AC1）：`0–1` 的字面相似度，键与 `known` 同一套。
   * 未知维是 `null`，**不是 0.5 的中性占位**（那样「缺值」会被读成「一半像」）。
   *
   * `null`/缺省 = 旧记录（那一轮没记置信度）→ 界面退回「有／没有可比信息」的文案，
   * 不要拿 `known` 的布尔掩码去编分数。
   */
  field_confidence?: Record<string, number | null> | null;
  /** 风险分（越大越该先看）：低置信 + 覆盖已有值 + 文本源 = 更危险 */
  risk?: number;
  /**
   * 这条建议最后一次产出的时间（#842）：epoch 秒，与「已处理」页签的 `resolved_at`
   * 同一口径。曲目详情页的「识别时间」用它显示；旧后端缺这个字段 → 界面继续显示 `—`。
   */
  updated_at?: number | null;
  /** 优先级标签 P0（最急）… P3 */
  priority?: string;
  /** 同专辑同歌手的多首共享一个稳定键；复核页据此分组（空值表示无专辑可聚） */
  album_key?: string | null;
  /** 后端给出的未命中 / 跳过原因，供复核页说明这条建议从哪来 */
  reason?: string | null;
  current: { title: string; artist: string; album: string };
  proposals: {
    field: string;
    from: string | null;
    to: string;
    source?: string;
    script_only?: boolean;
    origin?: string;
    /** 同字段其它来源的候选值（后端 payload 的 alternatives；旧记录缺省为空）。 */
    alternatives?: { source?: string; to?: string | null }[];
    /**
     * 后端按项目唯一归一化算好的「真正有分歧」的备选（#99）。
     * 空数组 = 没有冲突；键可能缺席（旧后端），按没有冲突处理。
     */
    conflict_alternatives?: { source: string; value: string }[];
  }[];
}

export const scrapeApi = {
  /** 已处理的建议（复核页「已处理」页签，#493）。
   *  以前这个页签只读浏览器内存里的 Map —— 刷新一次就空了；后端 `/api/scrape/resolved`
   *  一直有真实记录（status: accepted / applied / dismissed），只是前端从没调过。
   *  #536 第 4 条：`offset` 让复核页能翻过最新 200 条，看到更早的处理记录。 */
  resolved: (p?: { limit?: number; offset?: number }) => {
    const q = new URLSearchParams();
    if (p?.limit != null) q.set("limit", String(p.limit));
    if (p?.offset != null && p.offset > 0) q.set("offset", String(p.offset));
    const qs = q.toString();
    return api<{
      items: {
        track_id: number;
        score: number | null;
        current: { title: string; artist: string; album: string };
        proposals: ScrapeProposalItem["proposals"];
        /** accepted=已接受（写库未写盘）/ applied=已写入文件 / dismissed=已忽略 */
        resolution: string;
        resolved_at?: number;
      }[];
      total: number;
    }>("/api/scrape/resolved" + (qs ? "?" + qs : ""));
  },
  /** 待确认的刮削建议。
   * 原来硬 LIMIT 200 且没有分页——第 201 条起既不能接受也不能忽略，
   * 而侧栏显示的是真实待确认数，两边对不上。 */
  proposals: (p?: { limit?: number; offset?: number; trackId?: number }) => {
    const q = new URLSearchParams();
    if (p?.limit != null) q.set("limit", String(p.limit));
    if (p?.offset != null) q.set("offset", String(p.offset));
    if (p?.trackId != null) q.set("track_id", String(p.trackId));
    const qs = q.toString();
    return api<{
      items: ScrapeProposalItem[];
      total: number;
      limit: number;
      offset: number;
      has_more: boolean;
    }>("/api/scrape/proposals" + (qs ? "?" + qs : ""));
  },
  /**
   * 后台刮削状态：已处理/待处理/有建议的数量。
   * `total` / `processed` / `pending` / `rate_per_min` / `eta_minutes` 同一口径：
   * 只统计带 chromaprint 指纹的曲目（无指纹的文本召回建议不计入分子/分母/速率）。
   */
  state: () =>
    api<{
      enabled: boolean;
      min_score: number;
      total: number;
      processed: number;
      pending: number;
      with_proposals: number;
      rate_per_min?: number;
      eta_minutes?: number | null;
    }>('/api/scrape/state'),
  propose: (trackId: number, minScore?: number, force = false) =>
    api<{
      ok: boolean;
      reason?: string;
      message?: string;
      score?: number;
      acoustid?: { id: string; score: number };
      recording_id?: string;
      musicbrainz?: { title: string | null; artist: string | null; album: string | null; year: number | null };
      proposals?: { field: string; from: string | null; to: string; source: string }[];
      changed?: boolean;
    }>("/api/scrape/propose", {
      method: "POST",
      body: JSON.stringify({ track_id: trackId, min_score: minScore, force }),
    }),
  /** 后台批量接受：入队后由服务端逐首写入，进度见任务中心 */
  applyAll: () =>
    api<{ ok: boolean; queued: number; note?: string }>("/api/scrape/apply-all", { method: "POST" }),
  /** 后台批量强制重查：把此前没匹配到的曲目忽略缓存再查一遍 */
  recheckAll: () =>
    api<{ ok: boolean; queued: number; note?: string }>("/api/scrape/recheck", { method: "POST" }),
  /** 忽略某首的建议（只删建议，不改标签） */
  /** 交互式接受成功后标为已接受（ADR-0001：写库未写盘，区别于忽略） */
  markAccepted: (trackId: number) =>
    api<{ ok: boolean }>("/api/scrape/mark-accepted", {
      method: "POST",
      body: JSON.stringify({ track_id: trackId }),
    }),
  dismiss: (trackId: number) =>
    api<{ ok: boolean }>("/api/scrape/dismiss", {
      method: "POST",
      body: JSON.stringify({ track_id: trackId }),
    }),
  /** 把「已处理」里被忽略的建议放回复核队列（#493 验收 2）。
   *  已写库/已写盘的项后端会回 409 `reason=already_resolved` —— 那种要回退标签
   *  得走单曲页的版本回退，不能把建议翻回 pending 冒充「恢复」。 */
  restore: (trackId: number) =>
    api<{ ok: boolean; track_id: number; restored: boolean; status?: string }>(
      "/api/scrape/restore",
      {
        method: "POST",
        body: JSON.stringify({ track_id: trackId }),
      },
    ),
  /** 批量提案：最多 10 首，返回每首的建议（只读，写入由调用方逐首走补丁） */
  batch: (trackIds: number[], minScore?: number) =>
    api<{
      items: {
        track_id: number;
        ok: boolean;
        score: number | null;
        proposals: { field: string; from: string | null; to: string; source: string; script_only?: boolean }[];
        reason: string | null;
        /** `shadow` 档：本组专辑级对齐的影子报告（同一组的多首各带一份，见 scrapeBatchPlan） */
        album_shadow?: {
          album: string;
          album_artist: string;
          tracks: number;
          paired: number;
          moved: number;
          unmatched: number;
          changed: number;
        };
      }[];
      limit: number;
      /** `shadow` 档：本次响应里所有组的影子汇总（#802；`legacy` 档没有这个键） */
      album_shadow?: {
        groups: number;
        tracks: number;
        changed: number;
        unmatched: number;
        /** 报告口径说明码（#790 验收 3）：`current_errors_offline_only` */
        note?: string;
      };
    }>("/api/scrape/batch", {
      method: "POST",
      body: JSON.stringify({ track_ids: trackIds, min_score: minScore }),
    }),
};

/** 写入文件（GLOSSARY / ADR-0001）：把数据库的标签真值刷进音频文件。
 *  接受建议只写库；这里是独立、显式的后续动作（预演 → 执行，批量）。 */
export const fileWriteApi = {
  /** 预演：返回每首将写哪些字段（不动任何东西） */
  preview: (track_ids: number[]) =>
    api<{
      selected: number;
      will_change: number;
      total_changes: number;
      items: {
        track_id: number;
        status: string;
        pending_write?: boolean;
        error?: string;
        changes?: { field: string; from: string | null; to: string | null }[];
        locked_fields?: string[];
      }[];
    }>("/api/write-file/preview", {
      method: "POST",
      body: JSON.stringify({ track_ids }),
    }),
  /** 执行：把库值刷进音频文件（写前快照，成功落文件级版本并清待写盘）。
   *  批量写文件是耗时动作（每首 fsync + 快照），走后端后台任务：
   *  接口只回 job_id，结果由任务中心轮询。 */
  apply: (track_ids: number[]) =>
    api<{ ok: boolean; job_id: number }>("/api/write-file/apply", {
      method: "POST",
      body: JSON.stringify({ track_ids }),
    }),
  /** 等后台任务跑完，返回其 payload（written/noop/skipped/failed/errors/skipped_items） */
  wait: (job_id: number) =>
    waitJob<{
      written: number;
      noop: number;
      skipped: number;
      failed: number;
      errors: { track_id: number; error: string }[];
      skipped_items: { track_id: number; reason: string }[];
    }>(job_id),
};

export const sidecarApi = {
  /** 导出选中曲目的同目录 sidecar；后台任务，结果用 waitJob 取。 */
  export: (track_ids: number[]) =>
    api<{ ok: boolean; job_id: number; albums: number }>("/api/sidecar/export", {
      method: "POST",
      body: JSON.stringify({ track_ids }),
    }),
};

export const lyricsApi = {
  /** 在线歌词候选（LRCLIB）。 */
  search: (trackId: number) =>
    api<LyricsSearchDto>(`/api/tracks/${trackId}/lyrics/search`),
  /** 把选中的歌词写进库（不写音频文件，仍走 ConfirmedPatch/版本链）。 */
  apply: (trackId: number, lyrics: string, source = "lrclib", candidateId?: number) =>
    api<{ ok: boolean; outcome: string; version_id: number | null; fields: number }>(
      `/api/tracks/${trackId}/lyrics/apply`,
      { method: "POST", body: JSON.stringify({ lyrics, source, candidate_id: candidateId }) },
    ),
};

/** 曲库计数（`/api/libraries/:id/counts`）：侧栏、底栏、筛选徽标的唯一来源。 */export interface LibraryCountsDto {
  total: number;
  missing: number;
  suggested: number;
  no_match: number;
  duplicate: number;
  locked: number;
  failed: number;
  noop: number;
  tag_pending: number;
  unreadable: number;
  /** 文件是好的但没有内嵌标签（元数据全来自文件名推断）；复检一并覆盖 */
  no_embedded?: number;
  no_cover: number;
}

/**
 * 曲库页各处展示的数字（#481：同一事实只有一个数据源）。
 *
 * 底栏进度条与筛选徽标都从这里取，不要各自再算一遍：
 * - `tagged` = 总数 - 缺标签，给「已补标签 n / m」的分子；
 * - `suggested` 只认 `counts.suggested`（本库待复核的建议数）。
 *
 * 曾经的 bug：底栏「待复核」用的是 `/api/scrape/state` 的 `total`，
 * 而那是**有指纹的曲目数**——库里 16 首、2 首待复核时底栏写着「0 待复核」，
 * 与筛选徽标「待复核 2」同屏矛盾。
 */
export function libraryCountsView(c: Partial<LibraryCountsDto> | null | undefined): {
  tracks: number;
  missing: number;
  tagged: number;
  suggested: number;
  noMatch: number;
} {
  const tracks = Math.max(0, c?.total ?? 0);
  const missing = Math.max(0, c?.missing ?? 0);
  return {
    tracks,
    missing,
    // counts 还在路上、或库里数据是旧快照时，绝不显示负数进度
    tagged: Math.max(0, tracks - missing),
    suggested: Math.max(0, c?.suggested ?? 0),
    noMatch: Math.max(0, c?.no_match ?? 0),
  };
}

export const countsApi = {
  /** 侧栏全部计数一次拿回（10 万库下避免多轮扫描） */
  get: (libraryId: number) =>
    api<LibraryCountsDto>(`/api/libraries/${libraryId}/counts`),
  /** 把写入失败的建议放回待确认队列 */
  retryFailed: () =>
    api<{ ok: boolean; requeued: number }>('/api/scrape/retry-failed', { method: 'POST' }),
  /** 复检历史误标的「不可读」曲目：清标记后由补标签 worker 重读（#1007） */
  recheckUnreadable: (libraryId: number) =>
    api<{ ok: boolean; cleared: number; note: string }>(
      `/api/libraries/${libraryId}/recheck-unreadable`,
      { method: "POST" },
    ),
};

export const albumsApi = {
  /** 专辑分页列表（左栏「浏览 → 专辑」用） */
  list: (libraryId: number, q?: string, offset = 0, limit = 100) =>
    api<{
      items: { name: string; count: number; scraped: number; coverage: number }[];
      total: number;
    }>(
      `/api/albums?library_id=${libraryId}&offset=${offset}&limit=${limit}` +
        (q && q.trim() ? `&q=${encodeURIComponent(q.trim())}` : ""),
    ),
};

export const foldersApi = {
  /** 文件夹分页列表（左栏「浏览 → 文件夹」用；按曲目所在目录分组） */
  list: (libraryId: number, q?: string, offset = 0, limit = 100) =>
    api<{
      items: { name: string; count: number }[];
      total: number;
    }>(
      `/api/folders?library_id=${libraryId}&offset=${offset}&limit=${limit}` +
        (q && q.trim() ? `&q=${encodeURIComponent(q.trim())}` : ""),
    ),
};

export const artistsApi = {
  /** 艺术家分页列表（主区「按艺术家浏览」用） */
  list: (libraryId: number, q?: string, offset = 0, limit = 100) =>
    api<{
      items: { name: string; count: number; scraped: number; coverage: number }[];
      total: number;
    }>(
      `/api/artists?library_id=${libraryId}&offset=${offset}&limit=${limit}` +
        (q && q.trim() ? `&q=${encodeURIComponent(q.trim())}` : ""),
    ),
};

export const logsApi = {
  tail: (lines = 300) =>
    api<{ file: string | null; lines: string[]; note?: string }>(`/api/logs?lines=${lines}`),
};

export const discogsApi = {
  config: () =>
    api<{
      enabled: boolean;
      has_key: boolean;
      key_hint: string;
      source: "env" | "db";
      rate_limit: string;
      /** 四档状态（#338）：unconfigured / disabled / default_off / enabled */
      state: DiscogsState;
    }>("/api/discogs/config"),
  save: (enabled: boolean, token: string) =>
    api<{ ok: boolean }>("/api/discogs/config", {
      method: "PUT",
      body: JSON.stringify({ enabled, token }),
    }),
  /** 测试连接：真查一次 Discogs，返回命中数与首条结果 */
  test: (title: string, artist: string) =>
    api<{
      ok: boolean;
      count: number;
      /** 是否按标题/艺术家相似度找到合格匹配 */
      best_matched: boolean;
      first: {
        release_id: string;
        title: string;
        artist: string | null;
        year: number | null;
        label: string | null;
        country: string | null;
      } | null;
    }>("/api/discogs/test", {
      method: "POST",
      body: JSON.stringify({ title, artist }),
    }),
};

export const acoustidApi = {
  config: () =>
    api<{ enabled: boolean; has_key: boolean; key_hint: string; source: "env" | "db" }>(
      "/api/acoustid/config",
    ),
  save: (enabled: boolean, apiKey: string) =>
    api<{ ok: boolean }>("/api/acoustid/config", {
      method: "PUT",
      body: JSON.stringify({ enabled, api_key: apiKey }),
    }),
  lookup: (trackId: number, force = false) =>
    api<{ ok: boolean; cached: boolean; result: { acoustid_id: string; score: number; recording_id: string | null; title: string | null; artist: string | null } }>(
      "/api/acoustid/lookup",
      { method: "POST", body: JSON.stringify({ track_id: trackId, force }) },
    ),
};

export const fingerprintApi = {
  state: () =>
    api<{ done: number; pending: number; missing: number; acoustid: number; content: number }>(
      "/api/fingerprint/state",
    ),
  rescan: () => api<{ ok: boolean; queued: number }>("/api/fingerprint/scan", { method: "POST" }),
};
/** 后台补标签进度：曲库扫描只建索引，标签由 worker 在后台补。 */
export const tagsApi = {
  state: () =>
    api<{ total: number; pending: number; done: number }>("/api/tags/backfill/state"),
};


/**
 * 等一个后台任务跑完，返回它的 payload（已解析）。
 *
 * 耗时操作（补封面、导入、编码扫描…）接口只回 `job_id`，
 * 统一用这个函数轮询，进度回调给界面显示。
 */
export async function waitJob<T = unknown>(
  jobId: number,
  onProgress?: (done: number, total: number, status: string) => void,
  intervalMs = 600,
): Promise<T> {
  for (;;) {
    const job = await jobsApi.get(jobId);
    onProgress?.(job.progress, job.total, job.status);
    if (job.status !== "running" && job.status !== "queued") {
      if (job.status === "failed") {
        throw new Error(job.error ?? "后台任务失败");
      }
      if (!job.payload) return {} as T;
      try {
        return JSON.parse(job.payload) as T;
      } catch {
        return {} as T;
      }
    }
    await new Promise((r) => setTimeout(r, intervalMs));
  }
}

export const jobsApi = {
  get: (id: number) => api<JobDto>(`/api/jobs/${id}`),
  list: () => api<{ items: JobRow[] }>("/api/jobs"),
  pause: (id: number) => api<unknown>(`/api/jobs/${id}/pause`, { method: "POST" }),
  resume: (id: number) => api<unknown>(`/api/jobs/${id}/resume`, { method: "POST" }),
  cancel: (id: number) => api<unknown>(`/api/jobs/${id}/cancel`, { method: "POST" }),
};
