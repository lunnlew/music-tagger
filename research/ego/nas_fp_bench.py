"""决定指纹提速方案的两个关键测量：

A) NAS 大文件顺序读带宽（16MB/文件）× 并发 → 拷贝路径的天花板
B) fpcalc 直接读 UNC vs 先拷到本地再算 → 能不能省掉拷贝

fpcalc 路径：MT_FPCALC 环境变量或 PATH 上的 fpcalc。
"""
import io
import os
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor

try:
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
except Exception:
    pass

NAS = r"\\192.168.3.10\usbshare1\backup-20261121\music"
CHUNK = 16 * 1024 * 1024


def find_fpcalc():
    p = os.environ.get("MT_FPCALC")
    if p and os.path.exists(p):
        return p
    w = shutil.which("fpcalc")
    if w:
        return w
    for base in (r"D:\workspace\music-tagger", r"C:\Program Files"):
        for root, dirs, files in os.walk(base):
            for f in files:
                if f.lower() == "fpcalc.exe":
                    return os.path.join(root, f)
            if root.count(os.sep) > 6:
                dirs[:] = []
    return None


def collect(n=120, min_mb=2):
    out = []
    for root, dirs, names in os.walk(NAS):
        for name in names:
            if name.lower().endswith((".mp3", ".flac", ".wma", ".ape", ".m4a")):
                p = os.path.join(root, name)
                try:
                    sz = os.path.getsize(p)
                except OSError:
                    continue
                if sz >= min_mb * 1024 * 1024:
                    out.append((sz, p))
                    if len(out) >= n:
                        return out
    return out


def read16(p):
    t = time.time()
    n = 0
    with open(p, "rb") as fh:
        while n < CHUNK:
            b = fh.read(1024 * 1024)
            if not b:
                break
            n += len(b)
    return n, time.time() - t


def bench_big(files, threads):
    t0 = time.time()
    tot = 0
    with ThreadPoolExecutor(max_workers=threads) as ex:
        for n, _ in ex.map(lambda f: read16(f[1]), files):
            tot += n
    wall = time.time() - t0
    print(f"  {threads:2d} 线程: {tot/1e6/wall:6.1f} MB/s  "
          f"→ {len(files)/wall:5.2f} 文件/秒 (16MB/文件)   {wall:6.1f}s", flush=True)
    return tot / 1e6 / wall, len(files) / wall


def main():
    print("fpcalc:", find_fpcalc(), flush=True)
    files = collect(100)
    print(f"样本 {len(files)} 个，中位 {sorted(f[0] for f in files)[len(files)//2]/1e6:.1f} MB", flush=True)

    print("\n=== A) 大文件顺序读（16MB/文件）===", flush=True)
    for th in (1, 4, 8, 16):
        bench_big(files[:40], th)

    fp = find_fpcalc()
    if not fp:
        print("没有 fpcalc，跳过 B")
        return
    print("\n=== B) fpcalc：直接读 UNC vs 拷到本地再算 ===", flush=True)
    sample = files[:6]
    t0 = time.time()
    direct = []
    for sz, p in sample:
        t = time.time()
        r = subprocess.run([fp, "-json", p], capture_output=True, timeout=120)
        direct.append(time.time() - t)
    wall_direct = time.time() - t0
    print(f"  直接读 UNC: 单首 {min(direct):.2f}~{max(direct):.2f}s，"
          f"6 首串行 {wall_direct:.1f}s", flush=True)

    tmp = tempfile.mkdtemp(prefix="fpbench-")
    t0 = time.time()
    copied = []
    for sz, p in sample:
        t = time.time()
        dst = os.path.join(tmp, os.path.basename(p))
        shutil.copyfile(p, dst)
        copied.append(time.time() - t)
    wall_copy = time.time() - t0
    t0 = time.time()
    calc = []
    for sz, p in sample:
        dst = os.path.join(tmp, os.path.basename(p))
        t = time.time()
        subprocess.run([fp, "-json", dst], capture_output=True, timeout=120)
        calc.append(time.time() - t)
    wall_calc = time.time() - t0
    print(f"  拷贝整份: 单首 {min(copied):.2f}~{max(copied):.2f}s，6 首 {wall_copy:.1f}s", flush=True)
    print(f"  本地算:   单首 {min(calc):.2f}~{max(calc):.2f}s，6 首 {wall_calc:.1f}s", flush=True)
    shutil.rmtree(tmp, ignore_errors=True)
    print(f"\n  串行 6 首总耗时：直接 {wall_direct:.1f}s vs 拷贝+算 {wall_copy+wall_calc:.1f}s")


if __name__ == "__main__":
    main()
