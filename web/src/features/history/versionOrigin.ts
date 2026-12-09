/**
 * 历史版本的「写入来源」映射（#498 验收 3）。
 *
 * 后端 `tag_version.decision_json.origin` 只回答「从哪个动作来的」：
 * `null` = 界面上手工改字段；其余是服务端写入路径自己带的
 * （`batch` / `name-to-tag` / `scrape` / `write-file` / `revert:<版本>`），
 * 或界面按动作显式带上的（`match` / `review` / `encoding` / `import` / `scrape-batch`）。
 *
 * 为什么单独抽一个模块：以前这里只有一个 `default: 手动编辑` 的兜底，
 * 于是**每条**版本都显示「手动编辑」——用户看不出这条是点哪个按钮来的。
 * 映射放在页面外，才能按行为断言（`web/scripts/version-origin.test.mjs`），
 * 而不是只能渲染整页去发现。
 */

export type VersionOriginTone = "pill-warn" | "pill-pending" | "pill-done" | "pill-none";

export interface VersionOrigin {
  /** 已经过 t() 的用户可见文案 */
  text: string;
  tone: VersionOriginTone;
}

/** 与页面同一个 `t`：中文是源语言，字典只提供译文。 */
type Translate = (key: string, vars?: Record<string, string | number>) => string;

/** 回退来源形如 `revert:42`（版本 id 嵌在里面，只能按前缀识别）。 */
const REVERT_PREFIX = "revert:";

/** 固定来源码 → (中文 i18n 键, tone)。用户可见的词不露英文标识。 */
const ORIGIN_KEY: Record<string, [string, VersionOriginTone]> = {
  batch: ["批量操作", "pill-pending"],
  "name-to-tag": ["按文件名补全", "pill-done"],
  // 服务端写回（后台批量接受）与界面「匹配写入」是同一个动作的两种入口
  scrape: ["匹配写入", "pill-done"],
  match: ["匹配写入", "pill-done"],
  // 界面批量刮削：走了 /api/scrape/batch + 逐条 patch，不是后台队列
  "scrape-batch": ["批量刮削", "pill-done"],
  review: ["复核接受", "pill-done"],
  encoding: ["编码修复", "pill-done"],
  import: ["导入", "pill-done"],
  "write-file": ["写入文件", "pill-done"],
};

/**
 * 版本来源 → 徽标文案与色调。
 *
 * `origin` 为 null/空串 = 界面上手工改字段（后端老版本没有这一列时也是 null）。
 * 未知的非空来源**不冒充**「手动编辑」——那正是本单要修的现象——给一个
 * 不撒谎的兜底词，用户至少知道「不是手工改的，但界面还不认识这个来源」。
 */
export function versionOrigin(
  origin: string | null | undefined,
  t: Translate,
): VersionOrigin {
  if (origin === null || origin === undefined || origin === "") {
    return { text: t("手动编辑"), tone: "pill-none" };
  }
  if (origin.startsWith(REVERT_PREFIX)) {
    return {
      text: t("回退自 V-{v}", { v: origin.slice(REVERT_PREFIX.length) }),
      tone: "pill-warn",
    };
  }
  const hit = ORIGIN_KEY[origin];
  if (hit === undefined) return { text: t("其他来源"), tone: "pill-none" };
  return { text: t(hit[0]), tone: hit[1] };
}

/** 全库时间线的缺省写入码：没有任何动作来源时 `commit_log.reason` 写它（`patches.rs`）。 */
const DEFAULT_WRITE_REASON = "api-patch";

/**
 * 全库写入时间线一行 → 来源徽标（`GET /api/versions`）。
 *
 * 为什么需要这一层：那个接口的 `actor` 只回答「谁确认的」——
 * `source_of()` 只会给 `user` / `policy` / `import`（`patches.rs`），
 * **不是**动作来源；真实的动作来源在 `reason` 里（`match` / `batch` / `revert:42` …）。
 * 早先页面把 `actor` 当来源码喂给 `versionOrigin()`，映射表里没有 `user` / `policy`
 * ⇒ 每一行都落到兜底词「其他来源」，用户看不出这条是点哪个按钮来的。
 *
 * 兜底顺序：`reason` 认得出就用它；`reason` 为空或缺省码时按 `actor` 判
 * （`import` ⇒ 导入，其余 ⇒ 手动编辑）；认不出的来源码仍是「其他来源」，不冒充手动编辑。
 */
export function timelineOrigin(
  actor: string | null | undefined,
  reason: string | null | undefined,
  t: Translate,
): VersionOrigin {
  const code = (reason ?? "").trim();
  if (code !== "" && code !== DEFAULT_WRITE_REASON) return versionOrigin(code, t);
  if (actor === "import") return versionOrigin("import", t);
  // 老数据没有 commit 行（actor/reason 都是 null），或这次写入没带动作来源：
  // 都当「界面上手工改字段」—— 与单曲版本链同一口径。
  return versionOrigin(null, t);
}
