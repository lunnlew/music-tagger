import { useEffect, useRef, useState, type ReactNode } from "react";

/** 应用内对话框：替代 window.confirm / window.prompt，样式跟随主题。 */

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
  const title = state.opts.title;
  const body = state.opts.body;
  const okText = state.opts.okText ?? (isConfirm ? "确定" : "确定");
  const cancelText = state.opts.cancelText ?? "取消";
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
                <span className="dlg-label">{f.label}</span>
                {f.type === "select" ? (
                  <select
                    ref={i === 0 ? (el) => { firstRef.current = el; } : undefined}
                    className="dlg-input"
                    value={values[f.name] ?? ""}
                    onChange={(e) => setValues((v) => ({ ...v, [f.name]: e.target.value }))}
                  >
                    {f.options?.map((o) => (
                      <option key={o.value} value={o.value}>
                        {o.label}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    ref={i === 0 ? (el) => { firstRef.current = el; } : undefined}
                    className="dlg-input"
                    value={values[f.name] ?? ""}
                    placeholder={f.placeholder}
                    onChange={(e) => setValues((v) => ({ ...v, [f.name]: e.target.value }))}
                  />
                )}
                {f.help && <span className="dlg-help">{f.help}</span>}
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