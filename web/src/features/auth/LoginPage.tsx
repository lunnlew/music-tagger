import { t } from "../../i18n";
import { useState } from "react";
import { useNavigate, Link } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { ApiError, api } from "../../api/client";

/** 登录（对照 design/login.html）。 */
export function LoginPage() {
  const nav = useNavigate();
  const qc = useQueryClient();
  const [user, setUser] = useState("admin");
  const [pwd, setPwd] = useState("");
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (!pwd.trim()) {
      setErr("请输入密码");
      return;
    }
    setBusy(true);
    try {
      await api<{ ok: boolean }>("/api/login", {
        method: "POST",
        body: JSON.stringify({ password: pwd }),
      });
      await qc.invalidateQueries({ queryKey: ["me"] });
      await qc.refetchQueries({ queryKey: ["me"] });
      nav("/library", { replace: true });
    } catch (e) {
      setErr(
        e instanceof ApiError && e.status === 401
          ? "密码不正确。连续 5 次失败会锁定 10 分钟。"
          : "登录失败：后端不可达或未启用密码",
      );
    } finally {
      setBusy(false);
    }
  };
  const [show, setShow] = useState(false);

  return (
    <div className="auth">
      <div className="panel auth-card">
        <div className="auth-logo">
          <svg
            viewBox="0 0 24 24"
            fill="none"
            stroke="var(--primary)"
            strokeWidth={1.8}
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M9 17V5l10-2v12" />
            <circle cx="6.5" cy="17.5" r="2.5" />
            <circle cx="16.5" cy="15.5" r="2.5" />
          </svg>
          <span style={{ fontSize: "var(--t-lg)", fontWeight: 600 }}>{t("音橱")}</span>
          <span
            style={{
              fontSize: "var(--t-xs)",
              color: "var(--muted)",
              letterSpacing: ".06em",
            }}
          >
            MUSIC SHELF
          </span>
        </div>

        <h1>{t("登录到你的音乐库")}</h1>
        <p className="ob-sub">
          
          {t("正在连接")} <b style={{ color: "var(--text)" }}>music.local:8080</b>
        </p>

        {err && (
          <div className="err-banner" data-testid="login-error">
            <svg
              width={14}
              height={14}
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth={2}
              strokeLinecap="round"
              style={{ flex: "none", marginTop: 2 }}
            >
              <circle cx="12" cy="12" r="9" />
              <path d="M12 8v5M12 17h.01" />
            </svg>
            <span>{err}</span>
          </div>
        )}

        <div className="field-row">
          <label className="field-label">{t("用户名")}</label>
          <div className="field">
            <input
              data-testid="login-username"
              value={user}
              aria-label={t("用户名")}
              onChange={(e) => setUser(e.target.value)}
            />
          </div>
        </div>

        <div className="field-row">
          <label className="field-label">{t("密码")}</label>
          <div className="field" style={{ borderColor: "rgba(179,38,30,.5)" }}>
            <input
              data-testid="login-password"
              type={show ? "text" : "password"}
              value={pwd}
              aria-label={t("密码")}
              placeholder="输入容器日志里的管理员密码"
              onChange={(e) => setPwd(e.target.value)}
            />
            <button
              className="btn btn-subtle"
              style={{ height: 26 }}
              onClick={() => setShow((s) => !s)}
            >
              {show ? "隐藏" : t("显示")}
            </button>
          </div>
        </div>

        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            margin: "4px 0 18px",
          }}
        >
          <span
            style={{
              fontSize: "var(--t-xs)",
              color: "var(--muted)",
              display: "flex",
              alignItems: "center",
              gap: 6,
            }}
          >
            <span className="switch on" />  {t("记住这台设备")}
          </span>
          <Link className="link" to="/login" style={{ fontSize: "var(--t-xs) " }}>
            
            {t("忘记密码？")}
          </Link>
        </div>

        <button
          data-testid="login-submit"
          className="btn btn-primary"
          style={{ width: "100%", height: 40, justifyContent: "center" }}
          onClick={() => void submit()}
          disabled={busy}
        >
          {busy ? "登录中…" : t("登录")}
        </button>

        <div className="field-hint" style={{ marginTop: 14, lineHeight: 1.7 }}>
          
          {t("首次部署：管理员密码打印在容器启动日志里（")}
          <code style={{ fontFamily: "var(--mono)" }}>docker logs music-tagger</code>
          
          {t("），登录后可在设置里修改。")}
        </div>
      </div>
    </div>
  );
}