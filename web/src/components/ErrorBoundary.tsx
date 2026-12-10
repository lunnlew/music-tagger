import { Component, type ErrorInfo, type ReactNode } from "react";
import { Link } from "react-router-dom";
import { t } from "../i18n";

interface Props {
  children: ReactNode;
  /** 出错时显示的位置名（面包屑式） */
  where?: string;
  onReset?: () => void;
}

interface State {
  error: Error | null;
}

/**
 * 页面级错误边界。
 *
 * 为什么要：外壳（顶栏/左栏/底栏）是所有页面共用的。一页数据异常就白屏，
 * 等于整个应用没了 —— 用户看到的只是一片空白，连「回到曲库」都点不了。
 * 这里把错误关在页面里，外壳保留，用户能自己走出去。
 */
export class ErrorBoundary extends Component<Props, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    // 记进控制台，方便排查；界面上给普通用户看得懂的话
    console.error("[页面出错]", this.props.where ?? "", error, info.componentStack);
  }

  private reset = () => {
    this.setState({ error: null });
    this.props.onReset?.();
  };

  render() {
    const { error } = this.state;
    if (!error) return this.props.children;
    return (
      <div className="shell-empty" style={{ padding: "var(--s6)" }}>
        <div className="t">{t("这一页出了点问题")}</div>
        <div className="d">{t("你的数据没有丢，其它页面照常可用。")}</div>
        <details style={{ marginTop: "var(--s3)", fontSize: "var(--f-xs)", color: "var(--color-text-muted)" }}>
          <summary style={{ cursor: "pointer" }}>{t("技术细节")}</summary>
          <pre style={{ whiteSpace: "pre-wrap", marginTop: "var(--s2)" }}>{String(error?.message ?? error)}</pre>
        </details>
        <div style={{ display: "flex", gap: "var(--s2)", marginTop: "var(--s4)" }}>
          <button className="btn btn-primary" onClick={this.reset}>
            {t("重试")}
          </button>
          <Link className="btn" to="/library">
            {t("回到曲库")}
          </Link>
        </div>
      </div>
    );
  }
}
