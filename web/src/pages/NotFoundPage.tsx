import { Link } from "react-router-dom";
import { AppShell } from "../components/AppShell";
import { t, useLang } from "../i18n";

/**
 * 404：未知路径的兜底页（P4）。
 *
 * 以前 `App.tsx` 没有 `*` 路由，手输/旧书签的未知路径整页空白，用户以为程序坏了。
 * 这里挂在外壳里，给同一条空态之外的明确出口：返回曲库或回到首页（/ → /library）。
 */
export function NotFoundPage() {
  const lang = useLang();
  return (
    <AppShell
      statusLeft={<span className="ft">{t("页面不存在", lang)}</span>}
      statusRight={
        <Link className="link" to="/library">
          {t("返回曲库", lang)}
        </Link>
      }
    >
      <h1 className="visually-hidden">{t("页面不存在", lang)}</h1>
      <div className="shell-empty" data-testid="not-found">
        <div>
          <div className="t">{t("页面不存在", lang)}</div>
          <div className="d">
            {t("这个地址没有对应的页面，可能链接已失效或输错了路径。", lang)}
          </div>
        </div>
        <div
          style={{
            display: "flex",
            gap: "var(--s2)",
            alignItems: "center",
            justifyContent: "center",
            flexWrap: "wrap",
          }}
        >
          <Link className="btn btn-primary" to="/library" data-testid="not-found-library">
            {t("返回曲库", lang)}
          </Link>
          <Link className="btn" to="/" data-testid="not-found-home">
            {t("回到首页", lang)}
          </Link>
        </div>
      </div>
    </AppShell>
  );
}
