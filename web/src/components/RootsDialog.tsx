import { useState } from "react";

/** 添加根目录对话框（T48）：设计稿的按钮是静态的，交互按 tokens 自建。 */
export function RootsDialog({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [path, setPath] = useState("\\\\nas\\music2");
  const [roots, setRoots] = useState<string[]>(() => {
    try {
      return JSON.parse(localStorage.getItem("mt.roots") ?? "[]") as string[];
    } catch {
      return [];
    }
  });
  const [err, setErr] = useState("");

  if (!open) return null;

  const add = () => {
    const p = path.trim();
    if (!p) {
      setErr("根目录不能为空");
      return;
    }
    if (roots.includes(p)) {
      setErr("这个根目录已经添加过了");
      return;
    }
    const next = [...roots, p];
    setRoots(next);
    localStorage.setItem("mt.roots", JSON.stringify(next));
    setErr("");
  };

  const remove = (p: string) => {
    const next = roots.filter((x) => x !== p);
    setRoots(next);
    localStorage.setItem("mt.roots", JSON.stringify(next));
  };

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true">
      <div className="panel panel-solid" style={{ width: 520, maxWidth: "92vw", padding: 18 }}>
        <div className="section-title" style={{ margin: 0 }}>
          添加根目录
          <button className="btn btn-subtle" onClick={onClose}>
            关闭
          </button>
        </div>
        <p className="meta" style={{ margin: "6px 0 12px" }}>
          一个库可以有多个根（本地盘 + NAS + 移动硬盘）；同一文件只会属于一个库。
        </p>

        <div className="field">
          <input
            value={path}
            aria-label="根目录路径"
            onChange={(e) => setPath(e.target.value)}
            placeholder="D:\Music 或 \\nas\music"
          />
        </div>
        {err && <div className="err-banner" style={{ marginTop: 8 }}>{err}</div>}
        <div style={{ display: "flex", gap: 8, marginTop: 10 }}>
          <button className="btn btn-primary" onClick={add}>
            添加
          </button>
          <button className="btn btn-ghost" onClick={onClose}>
            完成
          </button>
        </div>

        {roots.length > 0 && (
          <>
            <div className="section-title" style={{ margin: "16px 0 6px" }}>
              已添加（本机）
            </div>
            {roots.map((r) => (
              <div className="kv" key={r}>
                <span style={{ fontFamily: "var(--mono)", fontSize: "var(--t-xs)" }}>{r}</span>
                <button className="btn btn-subtle" onClick={() => remove(r)}>
                  移除
                </button>
              </div>
            ))}
          </>
        )}
      </div>
    </div>
  );
}