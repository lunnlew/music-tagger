"""看每个目录里「不可读」标记的具体错误文本，区分是解析失败还是无标签。"""
import io
import json
import os
import sqlite3
import sys

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

ROOT = r"D:\workspace\music-tagger\target"
for port, label in ((8660, "wma"), (8661, "flac+mp3+ape"), (8662, "mp3+flac")):
    db = os.path.join(ROOT, f"mw-{port}", "music-shelf.db")
    if not os.path.exists(db):
        print(f"[{label}] 无数据库")
        continue
    tmp = os.path.join(ROOT, "_mk.db")
    src = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=60)
    dst = sqlite3.connect(tmp)
    src.backup(dst)
    src.close()
    c = dst
    print(f"\n=== {label} ===")
    print("曲目总数:", c.execute("select count(*) from track").fetchone()[0])
    print("有时长  :", c.execute("select count(*) from track where coalesce(duration_sec,0)>0").fetchone()[0])
    rows = c.execute(
        "select g.extras_json, lower(substr(t.rel_path, length(t.rel_path)-3)) "
        "from tag g join track t on t.id=g.track_id "
        "where coalesce(g.extras_json,'') like '%UnreadableFormat%'").fetchall()
    from collections import Counter
    reasons = Counter()
    exts = Counter()
    for extras, ext in rows:
        try:
            r = json.loads(extras).get("UnreadableFormat", "?")
        except Exception:
            r = "?"
        reasons[r[:60]] += 1
        exts[ext] += 1
    print("不可读原因分布:")
    for r, n in reasons.most_common(6):
        print(f"   {n:4d}  {r}")
    print("不可读的扩展名:", dict(exts))
    # 已成功读到标签的样例
    ok = c.execute(
        "select t.rel_path, coalesce(g.title,''), coalesce(g.artist,''), t.duration_sec "
        "from tag g join track t on t.id=g.track_id "
        "where coalesce(t.duration_sec,0)>0 and coalesce(g.extras_json,'') not like '%UnreadableFormat%' limit 3").fetchall()
    print("读到时长+标签的样例:")
    for r in ok:
        print("   ", r)
    dst.close()
    os.remove(tmp)
