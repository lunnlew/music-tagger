import { Link } from "react-router-dom";

interface Props {
  name: string;
  design: string;
}

/** T01 占位页：路由骨架就绪，每屏实现按要求逐个替换（tasks/plan.md M5）。 */
export function Placeholder({ name, design }: Props) {
  return (
    <div
      style={{
        height: "100vh",
        display: "grid",
        placeItems: "center",
        fontFamily: "system-ui, sans-serif",
      }}
    >
      <div style={{ textAlign: "center", color: "#4F5B69" }}>
        <div style={{ fontSize: 22, fontWeight: 600, color: "#10151C" }}>{name}</div>
        <div style={{ marginTop: 8, fontSize: 13 }}>路由骨架已就绪 · 对应设计稿 {design}</div>
        <div style={{ marginTop: 16, display: "flex", gap: 12, justifyContent: "center" }}>
          <Link to="/library" style={{ color: "#2B6CB0", fontSize: 13 }}>
            曲库 →
          </Link>
          <Link to="/review" style={{ color: "#2B6CB0", fontSize: 13 }}>
            复核 →
          </Link>
          <Link to="/jobs" style={{ color: "#2B6CB0", fontSize: 13 }}>
            任务中心 →
          </Link>
        </div>
      </div>
    </div>
  );
}