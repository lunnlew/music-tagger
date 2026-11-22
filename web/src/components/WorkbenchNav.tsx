import { useEffect, useRef, useState } from "react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { useQuery } from "@tanstack/react-query";
import { tracksApi } from "../api/client";
import { useLibrary } from "../state/library";

type Item = { to: string; label: string; note: string; needsTrack?: boolean };
type Group = { title: string; items: Item[] };

/**
 * 全站导航地图。
 * needsTrack 的页面（单曲/匹配/历史）不能盲跳：必须有真实曲目 id，
 * 否则会被跳到 /track/0 这类坏状态。点击时由 resolveTo 解析当前库第一首曲目。
 */
const GROUPS: Group[] = [
  {
    title: "曲库作业",
    items: [
      { to: "/library", label: "曲库", note: "浏览与管理曲目" },
      { to: "/match", label: "匹配", note: "查源对齐元数据", needsTrack: true },
      { to: "/review", label: "复核", note: "处理低置信结果" },
      { to: "/track/0", label: "单曲编辑", note: "手动改标签与歌词", needsTrack: true },
      { to: "/history", label: "历史版本", note: "查看与回退版本", needsTrack: true },
    ],
  },
  {
    title: "整理与元数据",
    items: [
      { to: "/encoding", label: "编码修复", note: "乱码检测与修复" },
      { to: "/organize", label: "整理归档", note: "按模板重命名移动" },
      { to: "/duplicates", label: "重复文件", note: "找出重复曲目" },
      { to: "/locks", label: "锁管理", note: "保护字段与文件" },
    ],
  },
  {
    title: "数据流转",
    items: [
      { to: "/import", label: "导入", note: "CSV 并入曲库" },
      { to: "/export", label: "导出", note: "CSV / JSON / M3U8" },
      { to: "/jobs", label: "任务中心", note: "进度与后台任务" },
      { to: "/trash", label: "回收区", note: "恢复与清理" },
    ],
  },
  {
    title: "系统",
    items: [
      { to: "/onboarding", label: "添加音乐库", note: "建库与首次扫描" },
      { to: "/settings", label: "通用设置", note: "外观 / 语言 / 备份" },
      { to: "/settings-library", label: "库与根目录", note: "登记磁盘与 NAS" },
      { to: "/settings-automation", label: "自动化", note: "级别与阈值" },
      { to: "/settings-sources", label: "数据源", note: "开关与可信度" },
      { to: "/plugins/x", label: "插件", note: "内置源说明" },
    ],
  },
];

const NAME_OF: Record<string, string> = {
  "/library": "曲库", "/match": "匹配", "/review": "复核", "/track": "单曲",
  "/history": "历史", "/encoding": "编码", "/organize": "整理", "/duplicates": "去重",
  "/locks": "锁", "/import": "导入", "/export": "导出", "/jobs": "任务",
  "/trash": "回收", "/onboarding": "建库", "/settings": "设置",
  "/settings-library": "库设置", "/settings-automation": "自动化", "/settings-sources": "数据源",
  "/plugins": "插件",
};

function currentLabel(pathname: string) {
  for (const [k, v] of Object.entries(NAME_OF)) {
    if (pathname === k || pathname.startsWith(k + "/")) return v;
  }
  return "工作台";
}

/** 顶栏全局导航：区分直接可达与依赖曲目上下文，避免跳到坏页面。 */
export function WorkbenchNav() {
  const loc = useLocation();
  const nav = useNavigate();
  const { current } = useLibrary();
  const [open, setOpen] = useState(false);
  const [hint, setHint] = useState<string | null>(null);
  const ref = useRef<HTMLDivElement>(null);

  // 只为「需要曲目」的分组准备第一首真实曲目（打开面板时才查，开销小）
  const tracks = useQuery({
    queryKey: ["tracks", current.id, 0, 1],
    queryFn: () => tracksApi.list(current.id, 0, 1),
    enabled: open && current.id > 0,
    retry: 0,
  });
  const firstId = tracks.data?.items[0]?.id;

  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => { if (e.key === "Escape") setOpen(false); };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  const resolveTo = (it: Item) => {
    if (!it.needsTrack) return it.to;
    if (!current.id) {
      return "/onboarding";
    }
    if (tracks.isLoading) {
      return null; // 还在查，稍后重试
    }
    if (!firstId) {
      return null; // 库是空的，不跳坏页
    }
    if (it.to === "/track/0") return `/track/${firstId}`;
    if (it.to === "/match") return `/match?track=${firstId}`;
    if (it.to === "/history") return `/history?track=${firstId}`;
    return it.to;
  };

  const go = (it: Item) => {
    const to = resolveTo(it);
    if (to === null) {
      setHint(
        current.id
          ? "当前库还没有曲目，请先点顶栏「扫描」入库，或用「导入」填充。"
          : "还没有库，先添加音乐库并扫描。",
      );
      return;
    }
    setHint(null);
    setOpen(false);
    // 带来源，页面里的「返回」能回到这里
    nav(to, { state: { from: loc.pathname + loc.search } });
  };

  return (
    <div className="wb-wrap" ref={ref}>
      <button
        className="wb-trigger"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        aria-label="打开工作台导航"
        title="工作台导航"
      >
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={1.9} strokeLinecap="round" strokeLinejoin="round">
          <rect x="3" y="3" width="7" height="7" rx="1.5" />
          <rect x="14" y="3" width="7" height="7" rx="1.5" />
          <rect x="3" y="14" width="7" height="7" rx="1.5" />
          <rect x="14" y="14" width="7" height="7" rx="1.5" />
        </svg>
        <span className="wb-cur">{currentLabel(loc.pathname)}</span>
        <svg className="wb-caret" width="11" height="11" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
          <path d="m6 9 6 6 6-6" />
        </svg>
      </button>

      {open && (
        <div className="wb-panel" role="menu">
          <div className="wb-panel-head">
            <b>工作台</b>
            <span>按任务分组 · 带 · 的会先选一首曲目 · Esc 关闭</span>
          </div>
          {hint && <div className="wb-hint">{hint}</div>}
          <div className="wb-groups">
            {GROUPS.map((g) => (
              <div className="wb-group" key={g.title}>
                <div className="wb-group-title">{g.title}</div>
                <div className="wb-items">
                  {g.items.map((it) => {
                    const active = it.to === "/track/0"
                      ? loc.pathname.startsWith("/track/")
                      : it.to === "/plugins/x"
                        ? loc.pathname.startsWith("/plugins")
                        : loc.pathname === it.to || loc.pathname.startsWith(it.to + "/");
                    return (
                      <button
                        key={it.to}
                        className={`wb-item${active ? " on" : ""}`}
                        onClick={() => go(it)}
                        title={it.needsTrack ? "会打开当前库的第一首曲目" : undefined}
                      >
                        <span className="wb-item-label">
                          {it.label}{it.needsTrack && <i className="wb-dep" title="需要曲目上下文">·</i>}
                        </span>
                        <span className="wb-item-note">{it.note}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>
          <div className="wb-panel-foot">
            <Link to="/settings" onClick={() => setOpen(false)}>偏好设置</Link>
            <Link to="/library" onClick={() => setOpen(false)}>回到曲库</Link>
          </div>
        </div>
      )}
    </div>
  );
}