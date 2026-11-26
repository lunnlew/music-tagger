"""NAS IO 并发扩展性基准：读标签是「头 1MB + 尾 64KB」模式（与 read_head_tail 同形）。

问题：补标签实测 ~1.07 首/秒（8 线程），指纹 ~0.04 首/秒（2 线程）。
要先知道 NAS 的读延迟与并发扩展曲线，才知道该调到多少线程。
"""
import os
import sys
import time
from concurrent.futures import ThreadPoolExecutor

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass

NAS = r"\\192.168.3.10\usbshare1\backup-20261121\music"
HEAD = 1024 * 1024
TAIL = 64 * 1024


def collect(n=400):
    files = []
    for root, dirs, names in os.walk(NAS):
        for name in names:
            if name.lower().endswith((".mp3", ".flac", ".wma", ".ape", ".m4a")):
                p = os.path.join(root, name)
                try:
                    sz = os.path.getsize(p)
                except OSError:
                    continue
                files.append((sz, p))
                if len(files) >= n:
                    return files
    return files


def read_head_tail(path):
    """与应用 read_head_tail 同形：开文件 → 读头 → seek 尾 → 读尾。"""
    t = time.time()
    with open(path, "rb") as fh:
        head = fh.read(HEAD)
        try:
            fh.seek(-TAIL, os.SEEK_END)
            tail = fh.read(TAIL)
        except OSError:
            tail = b""
    return len(head) + len(tail), time.time() - t


def bench(files, threads, label):
    t0 = time.time()
    total_bytes = 0
    lat = []
    with ThreadPoolExecutor(max_workers=threads) as ex:
        for nbytes, dt in ex.map(lambda f: read_head_tail(f[1]), files):
            total_bytes += nbytes
            lat.append(dt)
    wall = time.time() - t0
    lat.sort()
    n = len(lat)
    print(f"  {label:10s} 线程{threads:3d}  {n:4d} 首  用时 {wall:7.2f}s  "
          f"→ {n/wall:7.2f} 首/秒 | 延迟 p50 {lat[n//2]*1000:7.1f}ms "
          f"p90 {lat[int(n*0.9)]*1000:7.1f}ms | {total_bytes/1e6/wall:6.1f} MB/s")
    return n / wall


def main():
    print("收集样本…", flush=True)
    files = collect(600)
    print(f"样本 {len(files)} 个（大小中位 {sorted(f[0] for f in files)[len(files)//2]/1e6:.1f} MB）\n")
    # 单线程延迟基线
    print("=== 并发扩展曲线（读头 1MB + 尾 64KB）===")
    results = {}
    for th in (1, 2, 4, 8, 16, 32):
        subset = files[:200]
        results[th] = bench(subset, th, "read")
    print("\n=== 结论 ===")
    base = results[1]
    for th, r in results.items():
        print(f"  {th:2d} 线程: {r:7.2f} 首/秒  (相对单线程 ×{r/base:.1f})")


if __name__ == "__main__":
    main()
