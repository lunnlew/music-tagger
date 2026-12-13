import { useEffect, useRef, useState } from "react";

/**
 * 受控输入的本地草稿 + 延迟提交（#1028）。
 *
 * 设置页的滑杆/时段输入原来每按一次键就 PUT 一次：拖动 70→100 会发 30 个请求，
 * 服务端回读还会把滑块拽回去。这里让 UI 立即跟手，停顿 `delay` 毫秒后才落库；
 * 落库后查询刷新，`value` 变化会把草稿同步成服务端真值。
 */
export function useDebouncedDraft<T>(
  value: T,
  commit: (next: T) => void,
  delay = 400,
): [T, (next: T) => void] {
  const [draft, setDraft] = useState(value);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const commitRef = useRef(commit);
  commitRef.current = commit;

  useEffect(() => {
    // 有未提交的草稿时不覆盖；提交后定时器清空，下一次 value 变化再同步。
    if (timer.current === null) setDraft(value);
  }, [value]);

  useEffect(
    () => () => {
      if (timer.current !== null) clearTimeout(timer.current);
    },
    [],
  );

  const update = (next: T) => {
    setDraft(next);
    if (timer.current !== null) clearTimeout(timer.current);
    timer.current = setTimeout(() => {
      timer.current = null;
      commitRef.current(next);
    }, delay);
  };

  return [draft, update];
}
