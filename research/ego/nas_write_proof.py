"""NAS 非写入举证：抽样文件的 (路径, 大小, mtime) 基线/复核。

用法:
  python nas_write_proof.py baseline   -> 存基线
  python nas_write_proof.py check      -> 与基线比对，报告任何变化
"""
import io
import json
import os
import sys
import time
from pathlib import Path

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

NAS = r"\\192.168.3.10\usbshare1\backup-20261121\music"
# 可选：只对某个范围取样（argv[2]），默认整个 NAS 根。
# 范围化更有说服力：证明「这次操作真正碰过的目录」零改动。
SCOPE = sys.argv[2] if len(sys.argv) > 2 else NAS
BASE = Path(r"D:\workspace\music-tagger\target\nas-write-proof.json")
PER_DIR = 15
DIRS = 25


def sample():
    """对 SCOPE 取样：范围内的**全部**音频文件（size+mtime）。

    范围小的时候（一个歌手目录）就全量取样，比抽样更有说服力。
    """
    out = []
    scope = SCOPE
    if os.path.isfile(scope):
        st = os.stat(scope)
        return [{"path": scope, "size": st.st_size, "mtime": int(st.st_mtime)}]
    for root, dirs, files in os.walk(scope):
        for name in files:
            if not name.lower().endswith((".mp3", ".flac", ".wma", ".ape", ".m4a", ".m4b",
                                          ".ogg", ".opus", ".wav", ".aiff", ".wv", ".dsf")):
                continue
            p = os.path.join(root, name)
            try:
                st = os.stat(p)
            except OSError:
                continue
            out.append({"path": p, "size": st.st_size, "mtime": int(st.st_mtime)})
    return out


def main():
    mode = sys.argv[1] if len(sys.argv) > 1 else "baseline"
    if mode == "baseline":
        rows = sample()
        BASE.write_text(json.dumps(rows, ensure_ascii=False, indent=1), encoding="utf-8")
        print(f"基线已存: {len(rows)} 个文件 -> {BASE}")
        dirs = len({os.path.dirname(r["path"]) for r in rows})
        print(f"覆盖 {dirs} 个目录")
        return
    base = json.loads(BASE.read_text(encoding="utf-8"))
    now = {r["path"]: r for r in sample()}
    changed, missing, added = [], [], []
    for r in base:
        cur = now.get(r["path"])
        if cur is None:
            missing.append(r["path"])
        elif cur["size"] != r["size"] or cur["mtime"] != r["mtime"]:
            changed.append((r["path"], r["size"], cur["size"], r["mtime"], cur["mtime"]))
    known = {r["path"] for r in base}
    added = [p for p in now if p not in known]
    print(f"对比样本 {len(base)} 个文件")
    print(f"  被修改(大小/时间变化): {len(changed)}")
    for p, s0, s1, m0, m1 in changed[:10]:
        print(f"    {p}\n      size {s0} -> {s1}; mtime {m0} -> {m1}")
    print(f"  消失: {len(missing)}")
    for p in missing[:5]:
        print(f"    {p}")
    print(f"  新增: {len(added)}")
    for p in added[:5]:
        print(f"    {p}")
    ok = not changed and not missing
    print()
    print("结论:", "NAS 文件零改动" if ok else "NAS 文件发生变化")
    sys.exit(0 if ok else 2)


if __name__ == "__main__":
    main()
