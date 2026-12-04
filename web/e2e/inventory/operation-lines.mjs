/**
 * 操作线清单（Iter 0 基线，冻结于 2026-11-30）。
 *
 * 一条操作线 = 一个用户目标级流程，含入口、有序步骤、可观察终态与风险分层。
 * 「完整测试」判定见 tasks/plan-test-unification.md：
 *   UI 走步骤 + API/UI 双断言 + 声明分支都有用例 + CI 稳定。
 *
 * 本文件是纯数据 .mjs，供 Playwright spec（TS import）与 coverage/report.mjs 共用，
 * 避免清单双写漂移。新增/修改操作线必须同时更新 issue #131 与 plan 文档。
 */

/** @typedef {"safe"|"stateful"|"destructive"} Risk */
/** @typedef {{id:string,name:string,risk:Risk,entry:string,steps:string[],branches:string[],spec:string,iteration:number,note?:string}} OperationLine */

/** @type {OperationLine[]} */
export const operationLines = [
  {
    id: "OL-01", name: "登录", risk: "safe", entry: "/login",
    steps: ["打开 /login", "输入密码", "点登录", "进入曲库"],
    branches: ["wrong-password", "ime-enter", "unauthenticated-redirect"],
    spec: "auth-routes.spec.ts", iteration: 0,
    note: "烟囱线；Iter 0 先做 happy path + wrong-password，IME 由 helper 提供",
  },
  {
    id: "OL-02", name: "全部路由可达 + 深链 MIME + 刷新不下载", risk: "safe", entry: "/",
    steps: ["逐条打开 routes.tsx 的全部路由", "断言 body 非空", "断言深链 Content-Type", "未知 /api/* 返回 404 JSON"],
    branches: ["deep-link", "api-404", "no-console-error", "plugin-id-route"],
    spec: "auth-routes.spec.ts", iteration: 1,
  },
  {
    id: "OL-03", name: "外壳导航（左栏/顶栏/tabs/SmartBack）", risk: "safe", entry: "/library",
    steps: ["点左栏 8 项", "点视图 tabs", "点 SmartBack"],
    branches: ["client-route-no-reload", "tab-active"],
    spec: "shell-nav.spec.ts", iteration: 1,
  },
  {
    id: "OL-04", name: "多库切换 + 离线横幅", risk: "safe", entry: "/library",
    steps: ["建两个库", "切换库", "切到离线库看横幅", "切回"],
    branches: ["offline-banner", "switch-back"],
    spec: "library-readonly.spec.ts", iteration: 1,
  },
  {
    id: "OL-05", name: "onboarding 建库", risk: "stateful", entry: "/onboarding",
    steps: ["填目录+库名", "点开始扫描", "跳曲库", "库激活"],
    branches: ["empty-dir", "happy"],
    spec: "auth-routes.spec.ts", iteration: 0,
    note: "烟囱线；与 OL-01 串成一条纵向流程",
  },
  {
    id: "OL-06", name: "扫描全部→job→counts 刷新", risk: "stateful", entry: "/library",
    steps: ["点扫描全部", "观察 job 进度", "等 job 终态", "断言 counts 0→N"],
    branches: ["running-ticks", "finished", "cancelled"],
    spec: "jobs-async.spec.ts", iteration: 4,
    note: "烟囱线 Iter 0 先做 finished 分支；running/cancelled 归 Iter 4",
  },
  {
    id: "OL-07", name: "曲库视图 tabs + 筛选/排序", risk: "safe", entry: "/library",
    steps: ["逐个点 8 个视图 tab", "断言激活态", "排序/筛选"],
    branches: ["empty-state", "badge"],
    spec: "library-readonly.spec.ts", iteration: 1,
  },
  {
    id: "OL-08", name: "搜索（含 IME）", risk: "safe", entry: "/library",
    steps: ["输入关键词", "断言命中", "清空"],
    branches: ["no-result", "ime-enter"],
    spec: "library-readonly.spec.ts", iteration: 1,
  },
  {
    id: "OL-09", name: "曲目详情抽屉三页签", risk: "stateful", entry: "/library",
    steps: ["点曲目行", "开抽屉", "切字段/建议/文件页签", "接受/忽略"],
    branches: ["no-acceptable", "tabs"],
    spec: "library-readonly.spec.ts", iteration: 1,
  },
  {
    id: "OL-10", name: "单曲编辑 9 字段保存+回读", risk: "stateful", entry: "/track/:id",
    steps: ["改字段", "保存", "刷新", "回读"],
    branches: ["empty", "invalid", "clear"],
    spec: "edit-fields.spec.ts", iteration: 2,
  },
  {
    id: "OL-11", name: "字段锁/曲目锁", risk: "stateful", entry: "/track/:id",
    steps: ["加锁", "断言只读/自动跳过", "解锁"],
    branches: ["locked-readonly"],
    spec: "locks.spec.ts", iteration: 3,
  },
  {
    id: "OL-12", name: "复核逐条接受/跳过", risk: "stateful", entry: "/review",
    steps: ["打开复核", "看 diff 三列", "接受/跳过"],
    branches: ["write-library-warning"],
    spec: "review-write.spec.ts", iteration: 3,
  },
  {
    id: "OL-13", name: "复核批量接受 + 空队列", risk: "stateful", entry: "/review",
    steps: ["批量勾选接受", "看空队列态"],
    branches: ["empty-queue"],
    spec: "review-write.spec.ts", iteration: 3,
    note: "J/K/A/R/S 键盘流由 review-keyboard.spec.ts 的 [OL-13:keyboard-flow] 覆盖（#216 缺口 1 已实现）",
  },
  {
    id: "OL-14", name: "写入闸门 L0/锁定/手动", risk: "destructive", entry: "/review",
    steps: ["L0 自动写转建议", "锁定跳过", "手动写成功"],
    branches: ["l0-no-write", "locked-skip-reason", "manual-write"],
    spec: "review-write.spec.ts", iteration: 3,
  },
  {
    id: "OL-15", name: "历史回退二次确认", risk: "destructive", entry: "/history",
    steps: ["选版本", "确认回退", "断言文件标签复原+版本链+1"],
    branches: ["cancel-confirm"],
    spec: "organize-history.spec.ts", iteration: 3,
  },
  {
    id: "OL-16", name: "匹配候选选择+采纳", risk: "stateful", entry: "/match",
    steps: ["选候选", "采纳", "进复核"],
    branches: ["no-candidate", "candidate-adopt"],
    spec: "review-write.spec.ts", iteration: 3,
    note: "打分构成依赖 U3；本口径只算候选选择+采纳（Open Question 1）",
  },
  {
    id: "OL-17", name: "编码修复检测→歧义不写", risk: "stateful", entry: "/encoding",
    steps: ["检测", "修复", "歧义分支"],
    branches: ["ambiguous-no-write"],
    spec: "edit-fields.spec.ts", iteration: 2,
  },
  {
    id: "OL-18", name: "缺口追踪展开+标记缺失", risk: "stateful", entry: "/gaps",
    steps: ["展开 8 类", "标记缺失"],
    branches: ["empty-kind"],
    spec: "forms-inputs.spec.ts", iteration: 2,
  },
  {
    id: "OL-19", name: "整理归档模板/预览/应用/反向", risk: "destructive", entry: "/organize",
    steps: ["填模板", "预览", "应用", "反向"],
    branches: ["conflict-skip"],
    spec: "organize-history.spec.ts", iteration: 3,
  },
  {
    id: "OL-20", name: "导入 CSV 4 步向导", risk: "stateful", entry: "/import",
    steps: ["选文件", "列映射", "取值策略", "预览"],
    branches: ["invalid-file", "column-mismatch"],
    spec: "import-export.spec.ts", iteration: 2,
  },
  {
    id: "OL-21", name: "导出格式/字段 + 下载", risk: "safe", entry: "/export",
    steps: ["选格式", "选字段", "下载"],
    branches: ["empty-selection"],
    spec: "import-export.spec.ts", iteration: 2,
  },
  {
    id: "OL-22", name: "封面上传/删除/补封面/写音频", risk: "destructive", entry: "/track/:id",
    steps: ["上传", "删除", "补封面", "写音频开关"],
    branches: ["readonly-disable-embed", "embed-toggle-ui"],
    spec: "covers.spec.ts", iteration: 3,
  },
  {
    id: "OL-23", name: "重复文件 A/B 处置", risk: "stateful", entry: "/duplicates",
    steps: ["对比 A/B", "处置"],
    branches: ["no-duplicates"],
    spec: "forms-inputs.spec.ts", iteration: 2,
  },
  {
    id: "OL-24", name: "任务中心暂停/恢复/取消/重试", risk: "stateful", entry: "/jobs",
    steps: ["暂停", "进度冻结", "恢复", "取消"],
    branches: ["pause-freeze", "cancel-terminal", "retry"],
    spec: "jobs-async.spec.ts", iteration: 4,
  },
  {
    id: "OL-25", name: "锁管理加解锁+抽屉筛选释放", risk: "stateful", entry: "/locks",
    steps: ["加锁", "抽屉筛选", "释放"],
    branches: ["library-covers-child"],
    spec: "locks.spec.ts", iteration: 3,
  },
  {
    id: "OL-26", name: "回收区恢复/清除+二次确认", risk: "destructive", entry: "/trash",
    steps: ["恢复", "清除", "二次确认"],
    branches: ["cancel-confirm"],
    spec: "trash.spec.ts", iteration: 3,
  },
  {
    id: "OL-27", name: "设置主题/语言/密度", risk: "safe", entry: "/settings",
    steps: ["切主题", "切语言", "切密度", "刷新保持"],
    branches: ["no-mixed-language"],
    spec: "settings.spec.ts", iteration: 2,
  },
  {
    id: "OL-28", name: "自动化 L0-L3+watch+静默时段", risk: "stateful", entry: "/settings-automation",
    steps: ["切级别", "配 watch", "填静默时段", "保存"],
    branches: ["invalid-number", "boundary"],
    spec: "settings.spec.ts", iteration: 2,
  },
  {
    id: "OL-29", name: "数据源开关→关闭后零请求", risk: "safe", entry: "/settings-sources",
    steps: ["关源", "触发匹配", "断言请求数 0"],
    branches: ["zero-requests-after-off"],
    spec: "settings-sources.spec.ts", iteration: 1,
  },
  {
    id: "OL-30", name: "响应式四档+移动端动作栏+tap target", risk: "safe", entry: "/library",
    steps: ["390/820/1280/1440 逐路由", "断言无溢出", "移动端动作栏", "tap target"],
    branches: ["390", "820", "1280", "1440"],
    spec: "responsive.spec.ts", iteration: 5,
    note: "移动端动作栏改为硬断言：review-keyboard.spec.ts 的 [OL-30:mobile-action-bar] + responsive.spec.ts 四档（#216 缺口 2 已实现，.mbar 已挂 data-testid）",
  },
];

/** 供 coverage 脚本核对：分母固定 30。 */
export const COVERAGE_DENOMINATOR = 30;

/** 取某条 OL 声明的分支集合。 */
export function branchesFor(id) {
  return operationLines.find((ol) => ol.id === id)?.branches ?? [];
}

/** 校验清单自洽（重复 ID / 分母不符）——coverage 脚本启动时调用。 */
export function validateInventory() {
  const errors = [];
  if (operationLines.length !== COVERAGE_DENOMINATOR) {
    errors.push(`清单条数 ${operationLines.length} ≠ 分母 ${COVERAGE_DENOMINATOR}`);
  }
  const ids = new Set();
  for (const ol of operationLines) {
    if (ids.has(ol.id)) errors.push(`重复 ID ${ol.id}`);
    ids.add(ol.id);
    if (!ol.spec) errors.push(`${ol.id} 未登记 spec`);
    if (!ol.branches.length) errors.push(`${ol.id} 未声明分支`);
  }
  return errors;
}
