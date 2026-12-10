import { t } from "../i18n";
import { Link } from "react-router-dom";
import { AppLayout } from "../components/AppLayout";
import { Btn } from "../components/ui";

interface Props {
  name: string;
  design: string;
  statusbar?: boolean;
}

/** T33 占位页：统一外壳就绪，每屏按 M5 计划逐个替换真实实现。 */
export function Placeholder({ name, design, statusbar = true }: Props) {
  return (
    <AppLayout
      statusbar={statusbar}
      barRight={
        <>
          <div className="spacer" />
          <Btn>{t("扫描")}</Btn>
          <Btn>{t("匹配")}</Btn>
          <Btn variant="primary">{t("写入")}</Btn>
        </>
      }
    >
      <main
        className="panel panel-solid"
        data-testid="route-placeholder"
        data-route-status="placeholder"
        style={{
          margin: "0 16px 16px",
          height: statusbar
            ? "calc(100vh - 56px - 30px - 16px)"
            : "calc(100vh - 56px - 16px)",
          display: "grid",
          placeItems: "center",
        }}
      >
        <div style={{ textAlign: "center", color: "var(--color-text-muted)" }}>
          <h1 style={{ margin: 0, fontSize: "var(--f-xl)", fontWeight: 600, color: "var(--color-text)" }}>{name}</h1>
          <div className="meta" style={{ marginTop: 8, fontSize: "var(--f-sm)" }}>
            路由骨架已就绪 · 对应设计稿 {design}
          </div>
          <div
            style={{
              marginTop: 18,
              display: "flex",
              gap: 14,
              justifyContent: "center",
              fontSize: "var(--f-sm)",
            }}
          >
            <Link className="link" to="/library">
              
              {t("曲库")}
            </Link>
            <Link className="link" to="/review">
              
              {t("复核")}
            </Link>
            <Link className="link" to="/jobs">
              
              {t("任务中心")}
            </Link>
            <Link className="link" to="/settings-automation">
              
              {t("自动化设置")}
            </Link>
          </div>
        </div>
      </main>
    </AppLayout>
  );
}