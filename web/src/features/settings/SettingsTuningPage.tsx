import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { SettingsShell } from "../../components/SettingsShell";
import { t, useLang, type Lang } from "../../i18n";
import { ApiError, configApi, proxyApi, type ConfigItem } from "../../api/client";
import { WatchPanel } from "./WatchPanel";

/** 调优设置：每源代理 + 运行参数。生效优先级：界面 > 环境变量 > 默认。 */
export function SettingsTuningPage() {
  const lang = useLang();
  const qc = useQueryClient();
  const cfgQ = useQuery({ queryKey: ["config"], queryFn: configApi.list, retry: 1 });
  const proxyQ = useQuery({ queryKey: ["proxy"], queryFn: proxyApi.list, retry: 1 });
  const [draft, setDraft] = useState<Record<string, string>>({});
  const [msg, setMsg] = useState<string | null>(null);

  const items = cfgQ.data?.items ?? [];
  const proxies = proxyQ.data?.items ?? [];

  const groups = Array.from(new Set(items.map((i) => i.group)));

  const save = async (key: string, value: string | null) => {
    try {
      await configApi.set(key, value);
      setMsg(t("已保存", lang));
      void qc.invalidateQueries({ queryKey: ["config"] });
    } catch (e) {
      // 保存失败时把这一项的草稿撤掉，让界面退回服务端的真值。
      // 不撤的话下拉会停在一个**没存上**的值上（选了 v2 → 后端 400 → 界面仍亮 v2），
      // 那就是界面在替用户说谎 —— #483 那类「界面承诺了、实际没做」。
      setDraft((d) => {
        const next = { ...d };
        delete next["cfg:" + key];
        return next;
      });
      setMsg(
        e instanceof ApiError
          ? `${t("保存失败", lang)}：${apiErrorText(e)}`
          : `${t("保存失败", lang)}：${t("后端不可达", lang)}`,
      );
    }
  };

  const saveProxy = async (id: string, value: string | null) => {
    try {
      await proxyApi.set(id, value);
      setMsg(t("已保存", lang));
      void qc.invalidateQueries({ queryKey: ["proxy"] });
    } catch (e) {
      setMsg(
        e instanceof ApiError
          ? `${t("保存失败", lang)}：HTTP ${e.status}`
          : `${t("保存失败", lang)}：${t("后端不可达", lang)}`,
      );
    }
  };

  return (
    <SettingsShell
      active="tuning"
    >
      {msg && <div className="side-note set-msg">{msg}</div>}

      <section className="settings-section">
        <h2>{t("每源代理", lang)}</h2>
        <p className="desc">{t("不同数据源可能需要不同出口；这里逐个配置，互不影响。", lang)}</p>
        <div className="cfg-list">
          {proxies.map((p) => (
            <div className="cfg-row" key={p.id}>
              <span className="cfg-k">{p.name}</span>
              <input
                className="dlg-input"
                style={{ flex: 1, minWidth: 0 }}
                placeholder={t("直连", lang)}
                value={draft["proxy:" + p.id] ?? p.proxy ?? ""}
                onChange={(e) => setDraft((d) => ({ ...d, ["proxy:" + p.id]: e.target.value }))}
              />
              <button
                className="btn btn-ghost"
                onClick={() =>
                  void saveProxy(p.id, draft["proxy:" + p.id]?.trim() || null)
                }
              >
                {t("保存", lang)}
              </button>
              <button
                className="btn btn-ghost"
                
                onClick={() => {
                  setDraft((d) => ({ ...d, ["proxy:" + p.id]: "" }));
                  void saveProxy(p.id, null);
                }}
              >
                {t("清除", lang)}
              </button>
            </div>
          ))}
        </div>
      </section>

      <WatchPanel />
        {groups.map((g) => (
        <section className="settings-section" key={g}>
          <h2>{g}</h2>
          <div className="cfg-list">
            {items
              .filter((i) => i.group === g)
              .map((i) => (
                <ConfigRow
                  key={i.key}
                  item={i}
                  draft={draft}
                  setDraft={setDraft}
                  onSave={save}
                  lang={lang}
                />
              ))}
          </div>
        </section>
      ))}
    </SettingsShell>
  );
}

/**
 * 后端给的错误文案：优先取 `message`（比状态码有用得多——
 * 「评估门禁未通过：抽检样本不足」比「HTTP 400」能让人知道下一步干什么），
 * 取不到就退回状态码。
 */
function apiErrorText(e: ApiError): string {
  try {
    const j = JSON.parse(e.body) as { message?: string };
    if (j && typeof j.message === "string" && j.message) return j.message;
  } catch {
    // 响应不是 JSON（代理错误页之类）——退回状态码
  }
  return `HTTP ${e.status}`;
}

function ConfigRow({
  item,
  draft,
  setDraft,
  onSave,
  lang,
}: {
  item: ConfigItem;
  draft: Record<string, string>;
  setDraft: (fn: (d: Record<string, string>) => Record<string, string>) => void;
  onSave: (key: string, value: string | null) => Promise<void>;
  lang: Lang;
}) {
  const key = "cfg:" + item.key;
  const cur = draft[key] ?? item.value;
  const fromLabel =
    item.from === "ui" ? t("界面", lang) : item.from === "env" ? t("环境变量", lang) : t("默认", lang);

  return (
    <div className="cfg-row">
      <span className="cfg-k" title={item.env}>
        {item.label}
      </span>
      {item.kind === "bool" ? (
        <input
          type="checkbox"
          checked={cur === "1" || cur === "true"}
          onChange={(e) => {
            const v = e.target.checked ? "1" : "0";
            setDraft((d) => ({ ...d, [key]: v }));
            void onSave(item.key, v);
          }}
        />
      ) : item.kind === "int" ? (
        <input
          className="dlg-input"
          style={{ width: 90 }}
          type="number"
          value={cur}
          onChange={(e) => setDraft((d) => ({ ...d, [key]: e.target.value }))}
          onBlur={() => {
            if (cur !== item.value) void onSave(item.key, cur);
          }}
        />
      ) : item.key === "recognize.mode" ? (
        // 识别模式（#15 AC1）：三档固定取值，不让用户手输。
        // v2 目前会被后端拒（引擎未落地 + 评估门禁），错误文案由后端给出。
        <select
          className="dlg-input"
          style={{ width: 130 }}
          value={cur}
          onChange={(e) => {
            setDraft((d) => ({ ...d, [key]: e.target.value }));
            void onSave(item.key, e.target.value);
          }}
        >
          {["legacy", "shadow", "v2"].map((v) => (
            <option key={v} value={v}>
              {v}
            </option>
          ))}
        </select>
      ) : item.key === "stage" ? (
        <select
          className="dlg-input"
          style={{ width: 130 }}
          value={cur}
          onChange={(e) => {
            setDraft((d) => ({ ...d, [key]: e.target.value }));
            void onSave(item.key, e.target.value);
          }}
        >
          {["auto", "fp", "tags", "scrape", "all"].map((v) => (
            <option key={v} value={v}>
              {v}
            </option>
          ))}
        </select>
      ) : (
        <input
          className="dlg-input"
          style={{ flex: 1, minWidth: 0 }}
          value={cur}
          onChange={(e) => setDraft((d) => ({ ...d, [key]: e.target.value }))}
          onBlur={() => {
            if (cur !== item.value) void onSave(item.key, cur);
          }}
        />
      )}
      <span className="cfg-src" title={`${item.env}`}>
        {fromLabel}
      </span>
      <span className={"cfg-apply apply-" + item.apply} title={item.env}>
        {item.apply_label || t("需重启", lang)}
      </span>
      {item.kind !== "bool" && (
        <button
          className="btn btn-ghost"
          
          onClick={() => {
            setDraft((d) => ({ ...d, [key]: item.value }));
            void onSave(item.key, item.value);
          }}
        >
          {t("重置", lang)}
        </button>
      )}
    </div>
  );
}
