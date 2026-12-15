import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { RootsDialog } from "../../components/RootsDialog";
import { confirmDialog } from "../../components/Dialog";
import { t, useLang } from "../../i18n";
import { useLibrary } from "../../state/library";
import { ApiError, countsApi, librariesApi, scanApi } from "../../api/client";
import { RootRow } from "./RootRow";
import { AUTOMATION_LEVELS, levelConfirm, type AutomationLevel } from "./levelGuard";
import { inTauri, pickDirectory } from "../../lib/tauri";

/**
 * 库管理：左侧选库，右侧管理该库（根目录 / 策略 / 危险操作）。
 * 之前所有操作都挤在一个长列表里、且只对"当前库"生效，选中哪个库不明确。
 */
export function SettingsLibraryPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const { current, switchTo, libraries } = useLibrary();

  const [selected, setSelected] = useState<number>(current.id);
  const [notice, setNotice] = useState<string | null>(null);
  const [rootsOpen, setRootsOpen] = useState(false);
  const [editPath, setEditPath] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [newName, setNewName] = useState("");
  const [newDir, setNewDir] = useState("");
  const [creating, setCreating] = useState(false);

  const lib = useMemo(
    () => libraries.find((l) => l.id === selected) ?? current,
    [libraries, selected, current],
  );

  const refresh = () => void qc.invalidateQueries({ queryKey: ["libraries"] });

  const browseDirectory = async (current: string, apply: (picked: string) => void) => {
    const picked = await pickDirectory({
      title: t("音乐文件夹", lang),
      defaultPath: current.trim() || undefined,
    });
    if (picked) {
      apply(picked);
      return;
    }
    if (!inTauri()) {
      setNotice(t("网页预览里请直接粘贴路径；桌面端会打开系统目录选择器。"));
    }
  };

  // 不可读曲目数：复检按钮要知道「有没有活可干」（#1007）
  const countsQ = useQuery({
    queryKey: ["counts", lib.id],
    queryFn: () => countsApi.get(lib.id),
    enabled: lib.id > 0,
    retry: 0,
  });
  // 按钮只在「有不可读」时可用：NoEmbeddedTags 是稳定正确状态，不是待办，
  // 拿它当数字会让按钮永远亮着 434（后端复检仍会顺带重读它们，见 clear_unreadable）
  const unreadable = countsQ.data?.unreadable ?? 0;

  const recheckUnreadable = async () => {
    setBusy(true);
    try {
      const r = await countsApi.recheckUnreadable(lib.id);
      setNotice(t("已把 {n} 首重新排队，后台会按批重读", { n: r.cleared }));
      void qc.invalidateQueries({ queryKey: ["counts", lib.id] });
    } catch (e) {
      setNotice(e instanceof ApiError ? e.message : "复检失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  const scan = async () => {
    setBusy(true);
    setNotice("正在扫描…（进度见任务中心）");
    try {
      await scanApi.run({ library_id: lib.id });
      setNotice("扫描已开始，进度见任务中心");
      refresh();
    } catch (e) {
      setNotice(e instanceof ApiError ? `扫描失败：HTTP ${e.status}` : "扫描失败：后端不可达");
    } finally {
      setBusy(false);
    }
  };

  const changeRoot = async (from: string) => {
    const to = (editPath[from] ?? from).trim();
    if (!to || to === from) {
      setNotice("路径没有变化");
      return;
    }
    try {
      await librariesApi.updateRoot(lib.id, from, to);
      setEditPath((m) => {
        const n = { ...m };
        delete n[from];
        return n;
      });
      // 改完路径立刻重扫：否则索引仍指向旧路径，曲目会被判定为文件缺失
      try {
        await scanApi.run({ library_id: lib.id });
        setNotice(`根目录已改为 ${to}，已开始重新扫描（进度见任务中心）`);
      } catch {
        setNotice(`根目录已改为 ${to}；自动扫描未能启动，请手动点「扫描此库」`);
      }
      refresh();
    } catch (e) {
      setNotice(e instanceof ApiError ? `改路径失败：HTTP ${e.status}` : "改路径失败：后端不可达");
    }
  };

  const dropRoot = async (from: string) => {
    const go = await confirmDialog({
      title: `移除根目录「${from}」？`,
      body: "只移除登记，不动硬盘上的文件。库里唯一的根不允许移除，请先添加新的根。",
      okText: "移除",
    });
    if (!go) return;
    try {
      await librariesApi.removeRoot(lib.id, from);
      setNotice(`已移除 ${from}`);
      refresh();
    } catch (e) {
      setNotice(e instanceof ApiError ? `移除失败：HTTP ${e.status}（唯一的根不能移除）` : "移除失败：后端不可达");
    }
  };

  const removeLib = async () => {
    const go = await confirmDialog({
      title: `删除库「${lib.name}」？`,
      body: "只有空库可以删除；曲目文件和硬盘内容不会被删除。",
      okText: "删除库",
    });
    if (!go) return;
    try {
      await librariesApi.remove(lib.id);
      setNotice(`已删除库「${lib.name}」`);
      refresh();
    } catch (e) {
      setNotice(e instanceof ApiError ? `删除失败：HTTP ${e.status}（库内还有曲目时不允许）` : "删除失败：后端不可达");
    }
  };

  const createLib = async () => {
    const name = newName.trim();
    const dir = newDir.trim();
    if (!name || !dir) {
      setNotice("库名和目录都要填");
      return;
    }
    try {
      const r = await librariesApi.create(name, dir);
      setNotice(`已创建「${name}」，可在右侧添加更多根目录`);
      setCreating(false);
      setNewName("");
      setNewDir("");
      setSelected(r.id);
      refresh();
    } catch (e) {
      setNotice(e instanceof ApiError ? `新建失败：HTTP ${e.status}` : "新建失败：后端不可达");
    }
  };

  const level = lib.level;
  // L2/L3 会覆盖已有标签值（#496 验收 2）：选中后先确认，取消就不落盘。
  const changeLevel = async (next: AutomationLevel) => {
    const impact = levelConfirm((level ?? "") as AutomationLevel, next, (k) => t(k, lang));
    if (impact) {
      const go = await confirmDialog({ title: impact.title, body: impact.body, okText: impact.okText });
      if (!go) return;
    }
    try {
      await librariesApi.setLevel(lib.id, next);
      setNotice(
        next === ""
          ? t("已改回跟随全局设置（下次刮削生效）", lang)
          : t("自动化级别已改为 {lv}（下次刮削生效）", { lv: next }),
      );
      refresh();
    } catch (e) {
      setNotice(e instanceof ApiError ? `保存失败：HTTP ${e.status}` : "保存失败：后端不可达");
    }
  };

  // 排除目录：相对库根的路径，一行一个（也可用逗号分隔）。
  // 这个设置以前只存不读——扫描时完全不生效，所以这里也标清楚。
  const [exclText, setExclText] = useState((lib.excludes ?? []).join("\n"));
  const [exclDirty, setExclDirty] = useState(false);
  const saveExcludes = async () => {
    const list = exclText
      .split(/[\n,]/)
      .map((x) => x.trim())
      .filter(Boolean);
    try {
      await librariesApi.setExcludes(lib.id, list);
      setExclDirty(false);
      setNotice(
        list.length
          ? `已排除 ${list.length} 条路径，下次扫描生效`
          : "已清空排除目录",
      );
      refresh();
    } catch (e) {
      setNotice(e instanceof ApiError ? `保存失败：HTTP ${e.status}` : "保存失败：后端不可达");
    }
  };

  return (
    <SettingsShell
      active="library"
      rightExtra={
        <button className="btn btn-primary" data-testid="settings-lib-create-toggle" onClick={() => setCreating((v) => !v)}>
          {t("新建库", lang)}
        </button>
      }
    >
      {notice && (
        <div className="err-banner" style={{ marginBottom: 12 }} data-testid="settings-lib-notice">
          {notice}
        </div>
      )}

      {creating && (
        <div className="lib-create">
          <input
            data-testid="settings-lib-name"
            className="dlg-input"
            placeholder={t("库名", lang)}
            value={newName}
            onChange={(e) => setNewName(e.target.value)}
          />
          <input
            data-testid="settings-lib-dir"
            className="dlg-input"
            placeholder={t("根目录，如 D:\\Music 或 \\\\NAS\\music", lang)}
            value={newDir}
            onChange={(e) => setNewDir(e.target.value)}
            style={{ flex: 1 }}
          />
          <button
            className="btn"
            data-testid="settings-lib-dir-browse"
            onClick={() => void browseDirectory(newDir, setNewDir)}
          >
            {t("浏览…", lang)}
          </button>
          <button className="btn btn-primary" data-testid="settings-lib-create-submit" onClick={() => void createLib()}>
            {t("创建", lang)}
          </button>
          <button className="btn btn-ghost" data-testid="settings-lib-create-cancel" onClick={() => setCreating(false)}>
            {t("取消", lang)}
          </button>
        </div>
      )}

      <div className="lib-layout">
        <div className="lib-list">
          {libraries.map((l) => (
            <button
              key={l.id}
              data-testid={`settings-lib-item-${l.id}`}
              className={`lib-item${l.id === selected ? " on" : ""}`}
              onClick={() => {
                setSelected(l.id);
                if (l.id !== current.id) switchTo(l.id);
              }}
            >
              <span className="lib-avatar">{l.name.slice(0, 1).toUpperCase()}</span>
              <span className="lib-meta">
                <b>{l.name}</b>
                <span>
                  {l.roots.length} {t("个根", lang)} · {l.count} {t("首", lang)}
                </span>
              </span>
              <span className={`badge ${l.offline ? "none" : "ok"}`}>
                {l.offline ? t("离线", lang) : t("在线", lang)}
              </span>
            </button>
          ))}
          {libraries.length === 0 && (
            <div className="side-note" style={{ padding: 12 }}>
              {t("还没有库。点右上「新建库」开始。", lang)}
            </div>
          )}
        </div>

        <div className="lib-detail">
          <div className="lib-head">
            <div>
              <h2 style={{ margin: 0 }}>{lib.name}</h2>
              <div className="desc" style={{ marginTop: 4 }}>
                {t("库 ID {id}", { id: String(lib.id) })} · {lib.count} {t("首曲目", lang)} ·{" "}
                {lib.roots.length} {t("个根目录", lang)}
              </div>
            </div>
            <div style={{ display: "flex", gap: 8 }}>
              <button className="btn btn-ghost" disabled={busy} onClick={() => void scan()}>
                {t("扫描此库", lang)}
              </button>
              <button className="btn btn-ghost" data-testid="settings-lib-roots-add" onClick={() => setRootsOpen(true)}>
                {t("添加根目录", lang)}
              </button>
            </div>
          </div>

          <div className="section-title" style={{ margin: "16px 0 8px" }}>
            {t("根目录", lang)}
          </div>
          {lib.roots.length > 0 && (
            <div className="side-note" style={{ marginBottom: 6 }}>
              {t("直接改路径，改完点「保存」", lang)}
            </div>
          )}
          {lib.roots.length === 0 && (
            <div className="side-note">{t("这个库还没有根目录，点上方「添加根目录」。", lang)}</div>
          )}
          {lib.roots.map((r) => (
            <RootRow
              key={r}
              root={r}
              draft={editPath[r]}
              busy={busy}
              t={(k) => t(k, lang)}
              onChange={(next) => setEditPath((m) => ({ ...m, [r]: next }))}
              onBrowse={() =>
                void browseDirectory(editPath[r] ?? r, (picked) =>
                  setEditPath((m) => ({ ...m, [r]: picked })),
                )
              }
              onSave={() => void changeRoot(r)}
              onRevert={() =>
                setEditPath((m) => {
                  const n = { ...m };
                  delete n[r];
                  return n;
                })
              }
              onRemove={() => void dropRoot(r)}
            />
          ))}

          <div className="section-title" style={{ margin: "20px 0 8px" }}>
            {t("策略", lang)}
          </div>
          <div className="lib-row">
            <span className="lib-row-label">{t("自动化级别", lang)}</span>
            <span className="seg">
              {AUTOMATION_LEVELS.map((l) => (
                <button key={l || "auto"} data-testid={`settings-lib-level-${l || "auto"}`} className={level === l ? "on" : ""} onClick={() => void changeLevel(l)}>
                  {l || t("全局", lang)}
                </button>
              ))}
            </span>
            <span className="lib-row-val">
              {level === ""
                ? t("跟随全局设置", lang)
                : level === "L0"
                  ? t("只建议", lang)
                  : level === "L1"
                    ? t("只补空", lang)
                    : level === "L2"
                      ? t("写入（覆盖已有值）", lang)
                      : t("批量写（门槛更松）", lang)}
            </span>
          </div>

          <div className="section-title" style={{ margin: "20px 0 8px" }}>
            {t("排除目录", lang)}
          </div>
          <div className="lib-row" style={{ display: "block" }}>
            <div className="lib-row-label" style={{ marginBottom: 6 }}>
              {t("相对库根的路径，一行一个（下次扫描生效）", lang)}
            </div>
            <textarea
              data-testid="settings-lib-excludes"
              className="input"
              rows={3}
              style={{ width: "100%", resize: "vertical" }}
              placeholder={"合集/2020\n临时备份"}
              value={exclText}
              onChange={(e) => {
                setExclText(e.target.value);
                setExclDirty(true);
              }}
            />
            <div style={{ marginTop: 8, display: "flex", gap: 8 }}>
              <button className="btn btn-primary" data-testid="settings-lib-excludes-save" disabled={!exclDirty} onClick={() => void saveExcludes()}>
                {t("保存", lang)}
              </button>
              {exclDirty && <span className="lib-row-val">{t("未保存", lang)}</span>}
            </div>
          </div>

          <div className="section-title" style={{ margin: "20px 0 8px" }}>
            {t("维护", lang)}
          </div>
          <div className="lib-row">
            <span className="lib-row-label">{t("复检不可读", lang)}</span>
            <button
              className="btn"
              data-testid="settings-lib-recheck"
              disabled={busy || unreadable === 0}
              onClick={() => void recheckUnreadable()}
            >
              {t("复检", lang)}
              {unreadable > 0 ? ` · ${unreadable}` : ""}
            </button>
            <span className="lib-row-val">
              {unreadable > 0
                ? t("有 {n} 首被标为不可读，点复检让后台重读一遍", { n: unreadable })
                : t("没有被标为不可读的曲目", lang)}
            </span>
          </div>

          <div className="section-title" style={{ margin: "20px 0 8px" }}>
            {t("危险操作", lang)}
          </div>
          <div className="lib-row">
            <span className="lib-row-label">{t("删除这个库", lang)}</span>
            <button className="btn btn-ghost" onClick={() => void removeLib()}>
              {t("删除库", lang)}
            </button>
            <span className="lib-row-val">{t("仅空库可删，不动文件", lang)}</span>
          </div>
        </div>
      </div>

      {rootsOpen && (
        <RootsDialog open libraryId={lib.id} onClose={() => {
          setRootsOpen(false);
          refresh();
        }} />
      )}
    </SettingsShell>
  );
}
