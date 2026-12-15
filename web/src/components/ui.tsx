import type { ButtonHTMLAttributes, ReactNode } from "react";
import { Link as RouterLink } from "react-router-dom";

type Variant = "primary" | "ghost" | "subtle" | "danger";

/** 按钮：类名与设计一致，避免各屏各写一套。 */
export function Btn({
  variant = "ghost",
  className = "",
  children,
  ...rest
}: ButtonHTMLAttributes<HTMLButtonElement> & { variant?: Variant }) {
  return (
    <button className={`btn btn-${variant} ${className}`.trim()} {...rest}>
      {children}
    </button>
  );
}

export function Chip({
  active,
  children,
  onClick,
}: {
  active?: boolean;
  children: ReactNode;
  onClick?: () => void;
}) {
  return (
    <button className={`chip${active ? " active" : ""}`} onClick={onClick}>
      {children}
    </button>
  );
}

/** 键值行（详情面板）。 */
export function Kv({ k, v }: { k: ReactNode; v: ReactNode }) {
  return (
    <div className="kv">
      <span>{k}</span>
      <b>{v}</b>
    </div>
  );
}

export function SectionTitle({ children, right }: { children: ReactNode; right?: ReactNode }) {
  return (
    <div className="section-title">
      <span>{children}</span>
      {right}
    </div>
  );
}

export function Meta({ children }: { children: ReactNode }) {
  return <div className="meta">{children}</div>;
}

export function Actions({ children }: { children: ReactNode }) {
  return <div className="actions">{children}</div>;
}

export function SideDivider() {
  return <div className="side-divider" />;
}

export function HideMobile({ children }: { children: ReactNode }) {
  return <div className="hide-mobile">{children}</div>;
}

export function AppLink({ to, children }: { to: string; children: ReactNode }) {
  return (
    <RouterLink className="link" to={to}>
      {children}
    </RouterLink>
  );
}

/* ============ 公共控件组件 ============
 * 各页面不要各写一套控件：开关、分段、复选、滑块、空态、状态标签
 * 都从这里取，样式统一由 styles/components.css 提供。
 */

export function Switch({
  on,
  onChange,
  label,
  disabled,
  testId,
  className = "",
}: {
  on: boolean;
  onChange: (v: boolean) => void;
  label?: string;
  disabled?: boolean;
  testId?: string;
  className?: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      data-testid={testId}
      aria-checked={on}
      aria-label={label}
      disabled={disabled}
      className={`switch${on ? " on" : ""} ${className}`.trim()}
      onClick={() => onChange(!on)}
    />
  );
}

export function Segmented<T extends string>({
  value,
  options,
  onChange,
}: {
  value: T;
  options: { value: T; label: string }[];
  onChange: (v: T) => void;
}) {
  return (
    <div className="seg" role="group">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          className={o.value === value ? "on" : ""}
          aria-pressed={o.value === value}
          onClick={() => onChange(o.value)}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

export function Check({
  checked,
  onChange,
  label,
  disabled,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  label?: string;
  disabled?: boolean;
}) {
  return (
    <input
      type="checkbox"
      checked={checked}
      disabled={disabled}
      aria-label={label}
      onChange={(e) => onChange(e.target.checked)}
    />
  );
}

/** 滑块：填充色跟随取值（用 --fill 变量给轨道上色）。 */
export function Range({
  value,
  min = 0,
  max = 100,
  step = 1,
  onChange,
  label,
  disabled,
  format,
}: {
  value: number;
  min?: number;
  max?: number;
  step?: number;
  onChange: (v: number) => void;
  label?: string;
  disabled?: boolean;
  format?: (v: number) => string;
}) {
  const pct = max === min ? 0 : ((value - min) / (max - min)) * 100;
  return (
    <div className="range-row">
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        aria-label={label}
        style={{ ["--fill" as string]: `${pct}%` }}
        onChange={(e) => onChange(Number(e.target.value))}
      />
      {format && <span className="rv-val num">{format(value)}</span>}
    </div>
  );
}

export function EmptyState({
  title,
  desc,
  action,
}: {
  title: ReactNode;
  desc?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="shell-empty">
      <div>
        <div className="t">{title}</div>
        {desc && <div className="d">{desc}</div>}
        {action}
      </div>
    </div>
  );
}

/**
 * 接口失败态。
 *
 * 和空态是两件事：空态说的是「确实没有数据」，失败态说的是「没取到数据」。
 * 早先失败一律降级成空列表 + 「共 0 首」，用户读到的结论是「库里没有曲目」（#495）。
 * 动作行固定给「重试」，调用方再补自己的出口（查看日志 / 去登录）。
 *
 * 文案由调用方传入：本组件只管长相，不做 i18n 查表。
 */
export function ErrorState({
  title,
  desc,
  retryLabel,
  onRetry,
  action,
  testId = "error-state",
}: {
  title: ReactNode;
  desc?: ReactNode;
  retryLabel: string;
  onRetry?: () => void;
  action?: ReactNode;
  testId?: string;
}) {
  return (
    <div className="shell-empty shell-error" role="alert" data-testid={testId}>
      <div>
        <div className="t">{title}</div>
        {desc && <div className="d">{desc}</div>}
        <div className="err-actions">
          {onRetry && (
            <button className="btn" data-testid={`${testId}-retry`} onClick={onRetry}>
              {retryLabel}
            </button>
          )}
          {action}
        </div>
      </div>
    </div>
  );
}

export type PillTone = "ok" | "done" | "none" | "busy";

export function StatusPill({
  tone,
  children,
  dot = true,
}: {
  tone: PillTone;
  children: ReactNode;
  dot?: boolean;
}) {
  return (
    <span className={`pill pill-${tone}`}>
      {dot && <i />}
      {children}
    </span>
  );
}

/** 表单行：标签 + 控件，说明文字跟在标签下面。 */
export function Field({
  label,
  hint,
  children,
}: {
  label: ReactNode;
  hint?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="row">
      <span className="label">
        {label}
        {hint && <small>{hint}</small>}
      </span>
      <div className="ctl">{children}</div>
    </div>
  );
}

/** 下拉菜单：用 <details> 实现，不需要额外 state，Esc / 点外面都能关。
 *  用途：筛选菜单、排序菜单这类「一组次要选项」的收口。 */
export function Menu({
  label,
  children,
  align = "left",
  className = "",
}: {
  label: ReactNode;
  children: ReactNode;
  align?: "left" | "right";
  className?: string;
}) {
  return (
    // name 让同一组 <details> 互斥：同时只会展开一个菜单，不会两个叠在一起
    <details name="dsh-menu" className={`menu ${align === "right" ? "menu-right" : ""} ${className}`.trim()}>
      <summary className="vtab menu-summary">{label}</summary>
      <div className="menu-panel">{children}</div>
    </details>
  );
}

/** 菜单里的一个选项。active 表示当前生效。 */
export function MenuItem({
  active,
  onClick,
  children,
  count,
}: {
  active?: boolean;
  onClick: () => void;
  children: ReactNode;
  count?: number | string;
}) {
  return (
    <button type="button" className={`menu-item${active ? " on" : ""}`} onClick={onClick}>
      <span className="mi-label">{children}</span>
      {count !== undefined && <span className="mi-n num">{count}</span>}
      {active && (
        <svg className="mi-check" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2.4} strokeLinecap="round">
          <path d="m5 12 5 5L20 7" />
        </svg>
      )}
    </button>
  );
}

/** 设置项旁边的「?」提示：说明文字收进 tooltip，不占版面。
 *  能一句话说清的就不铺成段落 —— 设置页应该只有设置。 */
export function Hint({ text }: { text: ReactNode }) {
  return (
    <span className="hint" tabIndex={0} role="note" aria-label={typeof text === "string" ? text : undefined}>
      ?
      <span className="hint-tip" role="tooltip">
        {text}
      </span>
    </span>
  );
}
