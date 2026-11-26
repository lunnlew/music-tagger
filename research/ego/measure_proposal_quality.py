"""量化刮削建议的错配率。

真值口径（这个库）：根目录 = 歌手目录，路径第一段 = 专辑目录。
  \\...\02.周杰伦 29张 wma 320kbps (转存即听)\2011.01.25 - 超时代演唱会 2CD\CD1\01. xxx.wma
  → 歌手真值 = 周杰伦（根目录名去掉序号前缀）
  → 专辑真值 = 2011.01.25 - 超时代演唱会 2CD
"""
import io
import json
import os
import re
import sqlite3
import sys

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

DB = sys.argv[1] if len(sys.argv) > 1 else r"D:\workspace\music-tagger\target\verify-final\music-shelf.db"

import ctypes
LCMAP_SIMPLIFIED_CHINESE = 0x02000000
_k32 = ctypes.WinDLL("kernel32", use_last_error=True)
_k32.LCMapStringEx.argtypes = [ctypes.c_wchar_p, ctypes.c_uint, ctypes.c_wchar_p,
    ctypes.c_int, ctypes.c_wchar_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p]
_k32.LCMapStringEx.restype = ctypes.c_int


def simp(s):
    if not s:
        return s
    n = _k32.LCMapStringEx("zh-CN", LCMAP_SIMPLIFIED_CHINESE, s, len(s), None, 0, None, None, None)
    if n <= 0:
        return s
    buf = ctypes.create_unicode_buffer(n)
    _k32.LCMapStringEx("zh-CN", LCMAP_SIMPLIFIED_CHINESE, s, len(s), buf, n, None, None, None)
    return buf[:n]

TRUE_ARTIST = "周杰伦"


def norm(s):
    if not s:
        return ""
    # 先简繁归一：库里的标签常是繁体（周杰倫），目录/真值是简体（周杰伦）。
    # 不归一就会把「只是简繁写法不同」算成错配，错配率虚高。
    return re.sub(r"[\s\-_·・．.,，、!！?？'\"“”‘’()（）\[\]【】/\\]+", "", simp(str(s))).lower()


def strip_index(s):
    return re.sub(r"^\d+[\.\s、]*", "", s or "").strip()


tmp = os.path.join(os.path.dirname(DB), "_qz.db")
src = sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=60)
dst = sqlite3.connect(tmp)
src.backup(dst)
src.close()
c = dst

rows = c.execute(
    "select sp.track_id, sp.status, sp.score, sp.payload, t.rel_path "
    "from scrape_proposal sp join track t on t.id=sp.track_id").fetchall()
print(f"建议总数 {len(rows)}（状态：{ {s: sum(1 for r in rows if r[1]==s) for s in {r[1] for r in rows} } }）\n")

stat = {"artist_total": 0, "artist_wrong": 0, "album_total": 0, "album_wrong": 0,
        "title_total": 0, "year_total": 0}
wrong_samples = []
for tid, status, score, payload, rel in rows:
    try:
        props = (json.loads(payload or "{}") or {}).get("proposals") or []
    except Exception:
        props = []
    if not props:
        continue
    segs = rel.replace("\\", "/").split("/")
    album_truth = strip_index(segs[0]) if segs else ""
    for p in props:
        f, to, src_name, conf = p.get("field"), p.get("to"), p.get("source"), p.get("confidence")
        if f == "artist":
            stat["artist_total"] += 1
            if norm(to) != norm(TRUE_ARTIST):
                stat["artist_wrong"] += 1
                if len(wrong_samples) < 8:
                    wrong_samples.append((tid, f, to, TRUE_ARTIST, src_name, conf, score, rel[:60]))
        elif f == "album":
            stat["album_total"] += 1
            if norm(to) != norm(album_truth) and norm(album_truth) not in norm(to):
                stat["album_wrong"] += 1
                if len(wrong_samples) < 12:
                    wrong_samples.append((tid, f, to, album_truth, src_name, conf, score, rel[:60]))
        elif f == "title":
            stat["title_total"] += 1
        elif f == "year":
            stat["year_total"] += 1

print("字段级：")
for k in ("artist", "album", "title", "year"):
    t = stat[f"{k}_total"]
    w = stat.get(f"{k}_wrong", 0)
    print(f"  {k:7s} 建议 {t:4d} 条，错 {w:3d} 条" + (f"（错配率 {w*100.0/t:.1f}%）" if t else ""))
print()
print("错配样例：")
for s in wrong_samples:
    print(f"  track={s[0]:4d} {s[1]:6s} 建议={str(s[2])[:20]:22s} 真值={str(s[3])[:22]:24s} "
          f"来源={s[4]} 置信={s[5]} score={s[6]}")
dst.close()
os.remove(tmp)
