"""读取已安装应用的数据库状态（只读；用 backup API 以免 WAL 造成误判）。"""
import io
import json
import shutil
import sqlite3
import sys
from pathlib import Path

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

DB = Path(r"C:\Users\liuqiang\AppData\Local\MusicShelf\music-shelf.db")
TMP = Path(r"D:\workspace\music-tagger\target\_installed.db")
TMP.parent.mkdir(parents=True, exist_ok=True)

src = sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=30)
dst = sqlite3.connect(TMP)
src.backup(dst)
src.close()

c = dst
tables = [r[0] for r in c.execute("select name from sqlite_master where type='table' order by name")]
print(f"表 {len(tables)} 个: {', '.join(tables[:24])}\n")


def q(sql, args=()):
    try:
        return c.execute(sql, args).fetchone()[0]
    except Exception as e:
        return f"ERR {e}"


print("迁移版本:", q("select value from preference where key='schema.version'")
      or q("select max(version) from schema_version") or "见 user_version=" + str(q("pragma user_version")))
print("库(library):")
for r in c.execute("select * from library"):
    print("   ", r)
print("根(library_root):")
for r in c.execute("select * from library_root"):
    print("   ", r)
print()
print("track:", q("select count(*) from track"))
print("tag:", q("select count(*) from tag"))
print("fingerprint:", q("select count(*) from fingerprint"))
print("scrape_proposal:", q("select count(*) from scrape_proposal"))
print("lock:", q("select count(*) from lock"))
print("job:", q("select count(*) from job"))
print()
print("preference 键:", [r[0] for r in c.execute("select key from preference order by key")][:40])
print()
print("job 明细:")
for r in c.execute("select id, kind, status, progress, total, created_at from job order by id desc limit 10"):
    print("   ", r)
print()
print("op_log 最近:")
for r in c.execute("select id, track_id, op, substr(detail,1,60) from op_log order by id desc limit 8"):
    print("   ", r)

dst.close()
TMP.unlink(missing_ok=True)
