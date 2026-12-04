import { useEffect } from "react";
import { useLocation } from "react-router-dom";
import { t } from "../i18n";
import { titleForPath } from "../lib/titleForPath";

/**
 * document.title 随路由变化（#486 验收 3）。
 *
 * 挂在 App 的 Routes 外：登录页、无外壳页面同样生效。
 * 用 useEffect 而不是渲染期赋值，避免 StrictMode 下的副作用顺序问题。
 */
export function DocumentTitle() {
  const { pathname } = useLocation();
  useEffect(() => {
    document.title = titleForPath(pathname, t);
  }, [pathname]);
  return null;
}
