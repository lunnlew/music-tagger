import { t } from "../i18n";
import { useState } from "react";
import { ApiError, rootsApi } from "../api/client";
import { inTauri, pickDirectory } from "../lib/tauri";

/** 添加根目录对话框（T48）：设计稿的按钮是静态的，交互按 tokens 自建。 */
export function RootsDialog({
  open,
  onClose,
  libraryId,
}: {
  open: boolean;
  onClose: () => void;
  /** 有值时走后端校验（嵌套根会被 409 拒绝） */
  libraryId?: number;
}) {
  const [path, setPath] = useState("\\\\nas\\music2");
  const [roots, setRoots] = useState<string[]>(() => {
    try {
      return JSON.parse(localStorage.getItem("mt.roots") ?? "[]") as string[];
    } catch {
      return [];
    }
  });
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);

  // 所有 hooks 必须在早退之前（否则 open 翻转会触发 Hooks 数量变化）
  if (!open) return null;

  const commit = (p: string) => {
    const next = [...roots, p];
    setRoots(next);
    localStorage.setItem("mt.roots", JSON.stringify(next));
  };
  const add = async () => {
    const p = path.trim();
    if (!p) {
      setErr("根目录不能为空");
      return;
    }
    if (roots.includes(p)) {
      setErr("这个根目录已经添加过了");
      return;
    }
    if (libraryId !== undefined) {
      setBusy(true);
      try {
        await rootsApi.add(libraryId, p);
        commit(p);
        setErr("");
      } catch (e) {
        if (e instanceof ApiError) {
          // 后端明确拒绝（如嵌套根）→ 展示服务端文案，不落本机
          let msg = `添加失败（HTTP ${e.status}）`;
          try {
            msg = (JSON.parse(e.body) as { message?: string }).message ?? msg;
          } catch {
            /* 非 JSON 错误体 */
          }
          setErr(msg);
        } else {
          // 网络层失败：开发态降级为本机保存
          commit(p);
          setErr("后端不可达，已仅保存到本机");
        }
      } finally {
        setBusy(false);
      }
      return;
    }
    commit(p);
    setErr("");
  };

  const remove = (p: string) => {
    const next = roots.filter((x) => x !== p);
    setRoots(next);
    localStorage.setItem("mt.roots", JSON.stringify(next));
  };

  const browse = async () => {
    const picked = await pickDirectory({
      title: t("音乐文件夹"),
      defaultPath: path.trim() || undefined,
    });
    if (picked) {
      setPath(picked);
      setErr("");
      return;
    }
    if (!inTauri()) {
      setErr(t("网页预览里请直接粘贴路径；桌面端会打开系统目录选择器。"));
    }
  };

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true">
      <div className="panel panel-solid" style={{ width: 520, maxWidth: "92vw", padding: 18 }}>
        <div className="section-title" style={{ margin: 0 }}>
          
          {t("添加根目录")}
          <button className="btn btn-subtle" onClick={onClose}>
            
            {t("关闭")}
          </button>
        </div>
        <p className="meta" style={{ margin: "6px 0 12px" }}>
          
          {t("一个库可以有多个根（本地盘 + NAS + 移动硬盘）；同一文件只会属于一个库。")}
        </p>

        <div className="field">
          <div style={{ display: "flex", gap: 8 }}>
            <input
              value={path}
              data-testid="roots-dialog-path"
              aria-label="根目录路径"
              onChange={(e) => setPath(e.target.value)}
              placeholder="D:\Music 或 \\nas\music"
            />
            <button className="btn" data-testid="roots-dialog-browse" onClick={() => void browse()}>
              {t("浏览…")}
            </button>
          </div>
        </div>
        {err && <div className="err-banner" style={{ marginTop: 8 }}>{err}</div>}
        <div style={{ display: "flex", gap: 8, marginTop: 10 }}>
          <button className="btn btn-primary" data-testid="roots-dialog-add" onClick={() => void add()} disabled={busy}>
            {busy ? "添加中…" : "添加"}
          </button>
          <button className="btn btn-ghost" onClick={onClose}>
            
            {t("完成")}
          </button>
        </div>

        {roots.length > 0 && (
          <>
            <div className="section-title" style={{ margin: "16px 0 6px" }}>
              
              {t("已添加（本机）")}
            </div>
            {roots.map((r) => (
              <div className="kv" key={r}>
                <span style={{ fontFamily: "var(--mono)", fontSize: "var(--t-xs)" }}>{r}</span>
                <button className="btn btn-subtle" onClick={() => remove(r)}>
                  
                  {t("移除")}
                </button>
              </div>
            ))}
          </>
        )}
      </div>
    </div>
  );
}
