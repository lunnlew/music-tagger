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