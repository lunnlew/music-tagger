import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { RootsDialog } from "../../components/RootsDialog";
import { confirmDialog, formDialog } from "../../components/Dialog";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useLibrary } from "../../state/library";
import { ApiError, librariesApi, systemApi } from "../../api/client";
import { SettingsShell } from "../../components/SettingsShell";
import { t, useLang } from "../../i18n";

/** 库与根设置（对照 design/settings-library.html）。 */
export function SettingsLibraryPage() {
  const lang = useLang();
  const { current, libraries } = useLibrary();
  const qc = useQueryClient();
  const me = useQuery({ queryKey: ["me"], queryFn: systemApi.me, retry: 1 });
  const removeLib = async (id: number, name: string) => {
    const ok = await confirmDialog({
      title: `删除库「${name}」？`,
      body: "只有空库可以删除；曲目文件不会被删除。",
      okText: "删除库",
      danger: true,
    });
    if (!ok) return;
    try {
      await librariesApi.remove(id);
      setNotice(`已删除库「${name}」`);
      await qc.invalidateQueries({ queryKey: ["libraries"] });
    } catch (e) {
      setNotice(e instanceof ApiError ? `删除失败：HTTP ${e.status}（库内还有曲目时不允许删除）` : "删除失败：后端不可达");
    }
  };
  const serverLevel = libraries.find((l) => l.id === current.id)?.level ?? "L1";
  const [level, setLevel] = useState(serverLevel);
  useEffect(() => {
    setLevel(serverLevel);
  }, [serverLevel]);
  const serverExcludes = libraries.find((l) => l.id === current.id)?.excludes ?? [];
  const [excludes, setExcludes] = useState<string[]>(serverExcludes);
  useEffect(() => {
    setExcludes(serverExcludes);
  }, [serverExcludes]);
  const [notice, setNotice] = useState<string | null>(null);
  const saveLevel = (v: string) => {
    setLevel(v);
    void librariesApi.setLevel(current.id, v).then(() => void qc.invalidateQueries({ queryKey: ["libraries"] }));
  };
  const saveExcludes = (list: string[]) => {
    setExcludes(list);
    void librariesApi.setExcludes(current.id, list).then(() => void qc.invalidateQueries({ queryKey: ["libraries"] }));
  };
  const [rootsOpen, setRootsOpen] = useState(false);
  // 按库管理根目录：记录正在给哪个库添加根
  const [rootsFor, setRootsFor] = useState<number | null>(null);
  return (
    <SettingsShell
      active="library"
      rightExtra={<button className="btn btn-ghost" onClick={() => setRootsOpen(true)}>{t("添加根目录")}</button>}
      aside={
        <>
          <div className="help-card">
            <h3>{t("卷指纹")}</h3>
            <p>{t("每个根目录记录卷序列号 / UUID。移动硬盘从 E: 变成 F: 时，会提示「是否更新路径」，索引和历史都不受影响。")}</p>
          </div>
          <div className="help-card">
            <h3>{t("离线不会丢索引")}</h3>
            <p>{t("根目录不可达时，库标记为离线，曲目保留并可浏览，只是不能写入。索引保留 30 天。")}</p>
            <div className="kpi"><span>{t("老歌备份")}</span><b>{t("离线 2 天")}</b></div>
            <div className="kpi"><span>{t("索引保留")}</span><b>{t("还剩 28 天")}</b></div>
          </div>
        </>
      }
    >
      <div className="form-section">
        <h2>{t("库", lang)}</h2>
        <p className="desc">{t("一个库可以有多个根目录（本地盘 + NAS + 移动硬盘）。同一个文件只会属于一个库。")}</p>

        {libraries.map((l) => (
          <div className={`src-item${current.id === l.id ? " on" : ""}`} key={l.id}>
            <span className="src-ico">{l.name.slice(0, 1)}</span>
            <div>
              <div className="src-name">{l.name}</div>
              <div className="src-sub">{l.roots.length} 个根 · {l.count}  {t("首")}</div>
            </div>
            <span className="src-score">{l.level}</span>
            <span className={`badge ${l.offline ? "none" : "ok"}`}>{l.offline ? t("离线") : t("在线")}</span>
            <button className="btn btn-subtle" style={{ fontSize: 12 }} onClick={() => setRootsFor(l.id)}>{t("根目录")}</button>
            <button className="btn btn-subtle" style={{ fontSize: 12 }} onClick={() => void removeLib(l.id, l.name)}>{t("删除")}</button>
          </div>
        ))}
        {libraries.length === 0 && (
          <div className="side-note">{t("还没有库。用上方「添加根目录」登记第一个根，会自动建库。")}</div>
        )}
      </div>

      <div className="form-section">
        <h2>{current.name}{t("的根目录", lang)}</h2>
        <p className="desc">{t("移动硬盘换盘符时会按卷指纹自动认出来。")}</p>

        {current.roots.map((r) => (
          <div className="row" key={r}>
            <span className="label">{r}</span>
            <div className="ctl" style={{ display: "flex", gap: 8, alignItems: "center" }}>
              <span className="src-score">{t("已登记根")}</span>
              <span className="badge ok">{t("监听")}</span>
            </div>
            <span className="val">—</span>
          </div>
        ))}
        {current.roots.length === 0 && <div className="side-note">{t("这个库还没有登记根目录。")}</div>}
      </div>

      {rootsFor !== null && (
        <RootsDialog
          open
          libraryId={rootsFor}
          onClose={() => setRootsFor(null)}
        />
      )}

      <div className="form-section">
        <h2>{t("这个库的策略", lang)}</h2>
        <div className="row">
          <span className="label">{t("自动化级别", lang)}</span>
          <div className="ctl"><span className="seg">
            {["L0", "L1", "L2", "L3"].map((l) => (
              <button key={l} className={level === l ? "on" : ""} onClick={() => saveLevel(l)}>{l}</button>
            ))}
          </span></div>
          <span className="val">{level === "L0" ? t("只建议") : level === "L1" ? t("只补空") : level === "L2" ? t("写入") : t("归档")}</span>
        </div>
        <div className="row">
          <span className="label">{t("只读", lang)}{t("不允许任何写入", lang)}</span>
          <div className="ctl">
            <button
              className={`switch${me.data?.read_only ? " on" : ""}`}
              style={{ border: 0, background: "none" }}
              aria-label={t("只读")}
              onClick={() => setNotice(me.data?.read_only ? "服务端当前是只读模式（启动参数或音乐目录不可写），请在服务端配置里改" : "服务端可写；只读由启动参数控制，这里只显示状态")}
            />
          </div>
        </div>
        {notice && <div className="side-note" style={{ marginTop: 6 }}>{notice}</div>}
        <div className="row">
          <span className="label">{t("排除目录", lang)}</span>
          <div className="ctl" style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            {excludes.map((x) => (
              <button key={x} className="chip" title="点击移除" onClick={() => saveExcludes(excludes.filter((e) => e !== x))}>{x} ×</button>
            ))}
            <button
              className="chip"
              onClick={() => {
                void (async () => {
                  const r = await formDialog({
                    title: "添加排除目录",
                    body: "被排除的目录不会入库、也不会被整理移动。",
                    fields: [
                      {
                        name: "path",
                        label: "目录模式",
                        type: "text",
                        placeholder: "**/Classical/**",
                        required: true,
                        help: "支持通配符：* 匹配任意字符，** 匹配多级目录",
                      },
                    ],
                    okText: "添加",
                  });
                  if (r?.path) saveExcludes([...new Set([...excludes, r.path])]);
                })();
              }}
            >
              
              {t("+ 添加")}
            </button>
          </div>
        </div>
      </div>

      <div className="form-section">
        <h2>{t("导入 / 导出", lang)}</h2>
        <p className="desc">{t("CSV 给人看（有损），JSON 给程序（无损），换机用 .mtlib。")}</p>
        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <Link className="btn btn-ghost" to="/export" style={{ textDecoration: "none" }}>{t("导出 CSV")}</Link>
          <Link className="btn btn-ghost" to="/export" style={{ textDecoration: "none" }}>{t("导出 JSON")}</Link>
          <Link className="btn btn-ghost" to="/export" style={{ textDecoration: "none" }}>{t("导出歌单 M3U8")}</Link>
          <Link className="btn btn-ghost" to="/export" style={{ textDecoration: "none" }}>{t("导出库 .mtlib")}</Link>
          <Link className="btn btn-ghost" to="/import" style={{ textDecoration: "none" }}>{t("导入…")}</Link>
        </div>
      </div>
      <RootsDialog open={rootsOpen} onClose={() => setRootsOpen(false)} libraryId={current.id} />
    </SettingsShell>
  );
}