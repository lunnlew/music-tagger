import { t } from "../../i18n";
import { Link, useParams } from "react-router-dom";
import { AppShell } from "../../components/AppShell";
import { useQuery } from "@tanstack/react-query";
import { sourcesApi } from "../../api/client";

/**
 * 插件详情：插件运行时尚未实现，页面如实说明，并给出真实可用的内置源入口。
 * 不展示任何虚构的安装状态/权限/评分。
 *
 * 路由是 `/plugins/:id`（#497）：任意插件 id 都落到这一页，`id` 原样显示，
 * 不假装它「已安装」——之前只注册了 `/plugins/x`，别的 id 会落到通用占位页。
 */
export function PluginDetailPage() {
  const { id } = useParams<{ id: string }>();
  const sources = useQuery({ queryKey: ["sources"], queryFn: sourcesApi.get, retry: 1 });
  return (
    <AppShell
      mainClassName="plain"
      barRight={
        <Link className="btn btn-ghost" to="/settings-sources" style={{ textDecoration: "none" }}>
          {t("数据源设置")}
        </Link>
      }
      statusLeft={
        <>
          <span>{t("插件系统未实现")}</span>
          <span className="sep" />
          <span className="hide-sm">{t("只有内置源可用")}</span>
        </>
      }
    >

      <div className="shell-single">
        <main className="panel panel-solid page-narrow">
          <div className="report-head">
            <h1 data-testid="plugin-detail-title">{t("插件运行时尚未实现")}</h1>
            <div className="meta">
              {id && (
                <div className="src-sub" data-testid="plugin-detail-id">
                  {t("插件 id")}：{id}
                </div>
              )}
              {t("当前版本没有第三方插件沙箱。匹配数据源是内置的，可在「数据源设置」里开关与调整可信度。")}
            </div>
          </div>

          <div style={{ padding: "0 16px 12px" }}>
            <div className="section-title" style={{ margin: "8px 0" }}>{t("内置源（真实）")}</div>
            {sources.isLoading && <div className="side-note">{t("读取中…")}</div>}
            {sources.isError && <div className="side-note">{t("读取失败：后端不可达或未登录")}</div>}
            {(sources.data ?? []).map((s) => (
              <div className="src-item" key={s.id}>
                <span className="src-ico">{s.id === "musicbrainz" ? "MB" : "NFO"}</span>
                <div>
                  <div className="src-name">{t(s.name)}</div>
                  <div className="src-sub">{s.kind === "api" ? t("网络 API · 无需凭据") : t("本地文件")}</div>
                </div>
                <span className="src-score">{`${(s.trust * 100).toFixed(0)}%`}</span>
                <span className={`badge ${s.enabled ? "ok" : "none"}`}>{s.enabled ? t("启用") : t("停用")}</span>
              </div>
            ))}
          </div>

          <div style={{ padding: "0 16px 16px", display: "flex", gap: 8 }}>
            <Link className="btn btn-primary" to="/settings-sources" style={{ textDecoration: "none" }}>
              
              {t("管理数据源")}
            </Link>
            <Link className="btn btn-ghost" to="/match" style={{ textDecoration: "none" }}>
              
              {t("去匹配页查询")}
            </Link>
          </div>
        </main>
      </div>
    </AppShell>
  );
}