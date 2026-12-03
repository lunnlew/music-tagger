/**
 * 自动化级别切换的确认口径（#496 验收 2）。
 *
 * L2「写入（覆盖已有值）」与 L3「批量写（门槛更松）」一选中就持久化，
 * 之前没有任何确认：点错一下，这个库之后所有自动刮削都会覆盖已有标签。
 * 这里把「哪些档位需要确认、确认时说什么」收成纯函数，页面只负责弹框。
 *
 * 降档（回到全局 / L0 / L1）不需要确认：它只会减少自动写入。
 */

export type AutomationLevel = "" | "L0" | "L1" | "L2" | "L3";

export interface LevelImpact {
  title: string;
  body: string;
  okText: string;
}

/** `t` 由调用方传入，避免把 i18n 逻辑搬进纯函数（测试里传恒等函数）。 */
export type Translate = (key: string) => string;

export const AUTOMATION_LEVELS: AutomationLevel[] = ["", "L0", "L1", "L2", "L3"];

/** 危险档位：选中后自动写入会覆盖文件里已有的标签值。 */
export const RISKY_LEVELS: AutomationLevel[] = ["L2", "L3"];

/**
 * 切换级别是否需要二次确认。
 *
 * 返回 `null` = 直接生效（同档位、降档、或本来就不覆盖已有值的档位）；
 * 返回文案 = 先确认，用户取消就不落盘。
 */
export function levelConfirm(
  from: AutomationLevel,
  to: AutomationLevel,
  t: Translate,
): LevelImpact | null {
  if (from === to) return null; // 点的是当前档位，什么都不会变
  if (to === "L2") {
    return {
      title: t("切到 L2「写入（覆盖已有值）」？"),
      body: t(
        "这个库之后的自动刮削会把建议直接写进标签，覆盖文件里已有的值。只影响之后运行的任务，已经写过的标签不会回滚；随时可以切回低档。",
      ),
      okText: t("切到 L2"),
    };
  }
  if (to === "L3") {
    return {
      title: t("切到 L3「批量写（门槛更松）」？"),
      body: t(
        "批量写会放宽置信度门槛：命中更多，误覆盖已有标签的风险也更大。只影响之后运行的任务，随时可以切回低档。",
      ),
      okText: t("切到 L3"),
    };
  }
  return null;
}
