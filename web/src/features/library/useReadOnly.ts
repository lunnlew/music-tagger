import { useQuery } from "@tanstack/react-query";
import { systemApi } from "../../api/client";

/** 库以只读方式打开时，写入必然失败（后端 403）。界面要提前告诉用户，而不是让他点了再报错。 */
export function useReadOnly(): boolean {
  const q = useQuery({
    queryKey: ["me"],
    queryFn: () => systemApi.me(),
    staleTime: Infinity,
    retry: 0,
  });
  return q.data?.read_only ?? false;
}
