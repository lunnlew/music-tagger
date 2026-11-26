"""刮削建议质量（口径修正版）。

album 的真值要分三类，否则会把「源更准」算成错：
  A 正常专辑目录（如 叶惠美、魔天伦演唱会）→ 源应给出同一个专辑；
    现场/合辑/演唱会目录属此类但**不应采用源录音室专辑**（本项目的规矩）
  B 杂项目录（其他单曲 / 未分类 / 单曲 / 杂）→ 目录本身不是专辑，源更准，
    不算错
  C 无法判断 → 跳过

artist 的真值 = 库根目录推出来的歌手（这个库是「周杰伦」）。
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

import ctypes

LCMAP_SIMPLIFIED_CHINESE = 0x02000000
_k32 = ctypes.WinDLL("kernel32", use_last_error=True)
_k32.LCMapStringEx.argtypes = [
    ctypes.c_wchar_p, ctypes.c_uint, ctypes.c_wchar_p, ctypes.c_int,
    ctypes.c_wchar_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p, ctypes.c_void_p,
]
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


DB = sys.argv[1] if len(sys.argv) > 1 else r"D:\workspace\music-tagger\target\verify-final\music-shelf.db"
TRUE_ARTIST = "周杰伦"
CATCHALL = ("其他单曲", "未分类", "单曲", "杂项", "其他", "unknown")
LIVE = ("live", "concert", "演唱会", "现场", "合辑", "精选", "巡回", "纪念")


def norm(s):
    if not s:
        return ""
    return re.sub(r"[\s\-_·・．.,，、!！?？'\"“”‘’()（）\[\]【】/\\]+", "", simp(str(s))).lower()


def strip_index(s):
    return re.sub(r"^\d+[\.\s、]*", "", s or "").strip()


tmp = os.path.join(os.path.dirname(DB), "_qz2.db")
src = sqlite3.connect(f"file:{DB}?mode=ro", uri=True, timeout=60)
dst = sqlite3.connect(tmp)
src.backup(dst)
src.close()
c = dst

rows = c.execute(
    "select sp.track_id, sp.score, sp.payload, t.rel_path, coalesce(g.artist,'') "
    "from scrape_proposal sp join track t on t.id=sp.track_id "
    "left join tag g on g.track_id=t.id").fetchall()

art = {"total": 0, "wrong": 0, "known_artist": 0, "wrong_with_known": 0}
alb = {"normal": 0, "normal_wrong": 0, "live": 0, "live_proposed": 0, "catchall": 0}
samples = []

for tid, score, payload, rel, cur_artist in rows:
    try:
        props = (json.loads(payload or "{}") or {}).get("proposals") or []
    except Exception:
        props = []
    segs = rel.replace("\\", "/").split("/")
    album_dir = strip_index(segs[0]) if segs else ""
    is_catchall = any(k in album_dir for k in CATCHALL)
    is_live = any(k in f"{album_dir} {os.path.basename(rel)}".lower() for k in LIVE)
    for p in props:
        f, to = p.get("field"), str(p.get("to") or "")
        if f == "artist":
            art["total"] += 1
            known = bool((cur_artist or "").strip())
            if known:
                art["known_artist"] += 1
            if norm(to) != norm(TRUE_ARTIST):
                art["wrong"] += 1
                if known:
                    art["wrong_with_known"] += 1
                if len(samples) < 6:
                    samples.append(("artist", to, TRUE_ARTIST, p.get("source"), score, rel[:52], known))
        elif f == "album":
            if is_catchall:
                alb["catchall"] += 1
            elif is_live:
                alb["live"] += 1
                alb["live_proposed"] += 1
                if len(samples) < 10:
                    samples.append(("album(现场/合辑不该给)", to, album_dir, p.get("source"), score, rel[:52], False))
            else:
                alb["normal"] += 1
                if norm(to) != norm(album_dir) and norm(album_dir) not in norm(to) and norm(to) not in norm(album_dir):
                    alb["normal_wrong"] += 1
                    if len(samples) < 14:
                        samples.append(("album(正常专辑)", to, album_dir, p.get("source"), score, rel[:52], False))

print(f"建议总数 {len(rows)}")
print("\nartist：")
print(f"  建议 {art['total']} 条，与目录真值不符 {art['wrong']} 条"
      f"（{art['wrong']*100.0/max(art['total'],1):.1f}%）")
print(f"  其中「曲目本来就有歌手」的 {art['known_artist']} 条里不符 {art['wrong_with_known']} 条"
      f" ← 新加的 same_artist 守卫只在这类上生效")
print("\nalbum：")
print(f"  正常专辑目录 {alb['normal']} 条，与目录不符 {alb['normal_wrong']} 条")
print(f"  现场/合辑目录 {alb['live']} 条，仍然给出专辑建议 {alb['live_proposed']} 条（应尽量为 0）")
print(f"  杂项目录 {alb['catchall']} 条（目录本身不是专辑，源更准，不计错）")
print("\n样例：")
for s in samples:
    print(f"  {s[0]:22s} 建议={s[1][:18]:20s} 目录={s[2][:20]:22s} {s[3]} score={s[4]} {s[5]}")
dst.close()
os.remove(tmp)
