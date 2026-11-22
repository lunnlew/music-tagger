import { useEffect, useState } from "react";

/** 短暂的提示消息：4 秒后自动消失（错误类消息建议单独长驻）。 */
export function useTransientMessage(timeoutMs = 4000) {
  const [msg, setMsg] = useState<string | null>(null);
  useEffect(() => {
    if (!msg) return;
    const t = window.setTimeout(() => setMsg(null), timeoutMs);
    return () => window.clearTimeout(t);
  }, [msg, timeoutMs]);
  return [msg, setMsg] as const;
}