import { useEffect, useRef, useState, type ReactNode } from "react";

import { t } from "../i18n";

/**
 * 应用内对话框：替代 window.confirm / window.prompt，样式跟随主题。
 *
 * **标题 / 按钮 / 字段名一律经 `t()`**（#610）：调用点传的是中文源文，
 * 早先这里原样渲染，于是切到英文或繁體中文后对话框仍是简体中文。
 * 调过 `t()` 的调用点不受影响——已翻译的串查不到词典，`t()` 原样返回。
 */

export interface ConfirmOpts {
  title: string;
  body?: ReactNode;
  okText?: string;
  cancelText?: string;
  danger?: boolean;
}

export interface FieldOpts {
  name: string;
  label: string;
  type: "text" | "select";
  placeholder?: string;
  defaultValue?: string;
  options?: { value: string; label: string; hint?: string }[];
  required?: boolean;
  help?: string;
}

export interface FormOpts {
  title: string;
  body?: ReactNode;
  fields: FieldOpts[];
  okText?: string;
  cancelText?: string;
}

type Resolver = {
  confirm: (o: ConfirmOpts) => Promise<boolean>;
  form: (o: FormOpts) => Promise<Record<string, string> | null>;
};

let api: Resolver | null = null;

export function confirmDialog(o: ConfirmOpts): Promise<boolean> {
  if (!api) return Promise.resolve(false);
  return api.confirm(o);
}

export function formDialog(o: FormOpts): Promise<Record<string, string> | null> {
  if (!api) return Promise.resolve(null);
  return api.form(o);
}

/**
 * 写盘动作的统一确认闸（#487 验收 1）：确认 → 提交作业 → 等待结果。
 *
 * 「写入文件」会改动音频文件，任何一个入口都不能跳过确认直接落盘。
 * 依赖以参数注入，入口点只传生产实现（confirmDialog / fileWriteApi），
 * 语义因此可以被独立钉住：空 ids 与用户取消都不产生任何写盘调用。
 */
export interface WriteFileDeps {
  /** 确认框（生产传入 confirmDialog）；返回 false = 用户取消 */
  confirm: (o: ConfirmOpts) => Promise<boolean>;
  /** 提交写盘作业；返回 job_id */
  apply: (ids: number[]) => Promise<{ job_id: number }>;
  /** 等待作业完成；返回已写入首数 */
  wait: (jobId: number) => Promise<{ written: number }>;
}

export interface WriteFileInput {
  ids: number[];
  /** 确认框标题 */
  title: string;
  /** 确认框正文 */
  body: string;
  okText?: string;
}

export interface WriteFileOutcome {
  confirmed: boolean;
  jobId: number | null;
  written: number;
}

/** 先确认再落盘。空选择 / 用户取消都返回 confirmed:false，且不调用 apply / wait。
 *  apply 抛错时原样向上抛：调用点已有 try/catch 负责报错。 */
export async function runWriteFile(
  deps: WriteFileDeps,
  input: WriteFileInput,
): Promise<WriteFileOutcome> {
  if (input.ids.length === 0) return { confirmed: false, jobId: null, written: 0 };
  const ok = await deps.confirm({ title: input.title, body: input.body, okText: input.okText });
  if (!ok) return { confirmed: false, jobId: null, written: 0 };
  const { job_id } = await deps.apply(input.ids);
  const { written } = await deps.wait(job_id);
  return { confirmed: true, jobId: job_id, written };
}

/**
 * 除「写入文件」之外的落盘动作（封面写音频等）的统一确认闸（#487 验收 1）。
 *
 * 与 `runWriteFile` 同口径：**用户取消就一个副作用都不发生**。
 * 区别只在这里的动作是单个请求、没有后台作业，所以闸只需要「确认 + 执行」两步。
 * 依赖与动作都由调用点注入，语义因此可被独立钉住；接线层由 e2e 钉（#527 R1）。
 */
export interface ConfirmGateDeps {
  /** 确认框（生产传入 confirmDialog）；返回 false = 用户取消 */
  confirm: (o: ConfirmOpts) => Promise<boolean>;
}

export interface ConfirmGateInput {
  title: string;
  body: string;
  okText?: string;
  danger?: boolean;
}

export interface ConfirmGateOutcome {
  confirmed: boolean;
}

/** 先确认再动作。取消 → `confirmed:false` 且 `action` 一次都不调用；
 *  `action` 抛错原样向上抛（调用点已有 try/catch 负责报错）。 */
export async function runConfirmedAction(
  deps: ConfirmGateDeps,
  input: ConfirmGateInput,
  action: () => Promise<void>,
): Promise<ConfirmGateOutcome> {
  const ok = await deps.confirm({
    title: input.title,
    body: input.body,
    okText: input.okText,
    danger: input.danger,
  });
  if (!ok) return { confirmed: false };
  await action();
  return { confirmed: true };
}

type State =
  | { kind: "confirm"; opts: ConfirmOpts; resolve: (v: boolean) => void }
  | { kind: "form"; opts: FormOpts; resolve: (v: Record<string, string> | null) => void };

export function DialogHost() {
  const [state, setState] = useState<State | null>(null);
  const [values, setValues] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const firstRef = useRef<HTMLInputElement | HTMLSelectElement | null>(null);

  useEffect(() => {
    const resolver: Resolver = {
      confirm: (opts) =>
        new Promise<boolean>((resolve) => {
          setError(null);
          setState({ kind: "confirm", opts, resolve });
        }),
      form: (opts) =>
        new Promise<Record<string, string> | null>((resolve) => {
          const init: Record<string, string> = {};
          for (const f of opts.fields) {
            init[f.name] = f.defaultValue ?? (f.type === "select" ? f.options?.[0]?.value ?? "" : "");
          }
          setValues(init);
          setError(null);
          setState({ kind: "form", opts, resolve });
        }),
    };
    api = resolver;
    return () => {
      if (api === resolver) api = null;
    };
  }, []);

  useEffect(() => {
    if (!state) return;
    const t = window.setTimeout(() => firstRef.current?.focus(), 40);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        close(false);
      } else if (e.key === "Enter" && state.kind === "form") {
        e.preventDefault();
        // 表单字段用输入法输入中文时，确认候选字的 Enter 不能提交。
        if (e.isComposing || e.keyCode === 229) return;
        submit();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.clearTimeout(t);
      window.removeEventListener("keydown", onKey);
    };
  });

  const close = (ok: boolean) => {
    if (!state) return;
    if (state.kind === "confirm") state.resolve(ok);
    else state.resolve(ok ? values : null);
    setState(null);
    setError(null);
  };

  const submit = () => {
    if (!state || state.kind !== "form") return;
    for (const f of state.opts.fields) {
      if (f.required && !(values[f.name] ?? "").trim()) {
        setError(`请填写「${f.label}」`);
        return;
      }
    }
    close(true);
  };

  if (!state) return null;

  const isConfirm = state.kind === "confirm";
  const title = t(state.opts.title);
  const body = state.opts.body;
  const okText = t(state.opts.okText ?? "确定");
  const cancelText = t(state.opts.cancelText ?? "取消");
  const danger = isConfirm ? state.opts.danger : false;

  return (
    <div className="dlg-backdrop" onMouseDown={() => close(false)}>
      <div
        className="dlg"
        role="dialog"
        aria-modal="true"
        aria-label={title}
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="dlg-head">
          <h2>{title}</h2>
        </div>

        {body && <div className="dlg-body">{body}</div>}

        {state.kind === "form" && (
          <div className="dlg-form">
            {state.opts.fields.map((f, i) => (
              <label className="dlg-field" key={f.name}>
                <span className="dlg-label">{t(f.label)}</span>
                {f.type === "select" ? (
                  <select
                    ref={i === 0 ? (el) => { firstRef.current = el; } : undefined}
                    className="dlg-input"
                    value={values[f.name] ?? ""}
                    onChange={(e) => setValues((v) => ({ ...v, [f.name]: e.target.value }))}
                  >
                    {f.options?.map((o) => (
                      <option key={o.value} value={o.value}>
                        {t(o.label)}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    ref={i === 0 ? (el) => { firstRef.current = el; } : undefined}
                    className="dlg-input"
                    value={values[f.name] ?? ""}
                    placeholder={f.placeholder === undefined ? undefined : t(f.placeholder)}
                    onChange={(e) => setValues((v) => ({ ...v, [f.name]: e.target.value }))}
                  />
                )}
                {f.help && <span className="dlg-help">{t(f.help)}</span>}
              </label>
            ))}
          </div>
        )}

        {error && <div className="dlg-error">{error}</div>}

        <div className="dlg-foot">
          <button data-testid="dlg-cancel" className="btn btn-ghost" onClick={() => close(false)}>{cancelText}</button>
          <button
            data-testid="dlg-confirm"
            className={`btn ${danger ? "btn-danger" : "btn-primary"}`}
            onClick={() => (isConfirm ? close(true) : submit())}
          >
            {okText}
          </button>
        </div>
      </div>
    </div>
  );
}