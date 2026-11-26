"""只读检查已安装应用的库数据（时长/标签标记/扩展名）。"""
import io
import os
import sqlite3
import sys

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

DB = "C:/Users/liuqiang/AppData/Local/MusicShelf/music-shelf.db"
TMP = "D:/workspace/music-tagger/target/_inst2.db"
src = sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=30)
dst = sqlite3.connect(TMP)
src.backup(dst)
src.close()
c = dst

print("库2 曲目:", c.execute("select count(*) from track where library_id=2").fetchone()[0])
print("有时长(库2):", c.execute(
    "select count(*) from track where library_id=2 and coalesce(duration_sec,0)>0").fetchone()[0])
print("有时长(全库):", c.execute(
    "select count(*) from track where coalesce(duration_sec,0)>0").fetchone()[0])
print()
print("UnreadableFormat 标记:", c.execute(
    "select count(*) from tag where coalesce(extras_json,'') like '%UnreadableFormat%'").fetchone()[0])
print("InferredFrom 标记:", c.execute(
    "select count(*) from tag where coalesce(extras_json,'') like '%InferredFrom%'").fetchone()[0])
print()
print("扩展名分布:")
for r in c.execute(
        "select lower(substr(rel_path, length(rel_path)-3)) ext, count(*) n "
        "from track where library_id=2 group by ext order by n desc"):
    print("   ", r)
print()
print("op_log 最近 6 条:")
for r in c.execute("select id, track_id, op, substr(detail,1,70) from op_log order by id desc limit 6"):
    print("   ", r)
print()
print("scrape_proposal 状态:", c.execute(
    "select status, count(*) from scrape_proposal group by status").fetchall())
print("fingerprint 行数:", c.execute("select count(*) from fingerprint").fetchone()[0])
print("job 列表:", c.execute("select id, kind, status, progress, total from job order by id").fetchall())

dst.close()
os.remove(TMP)
