"""列出 NAS 顶层目录的音频格式构成，用来挑「不同格式」的验证目录。"""
import io
import os
import sys
from collections import Counter

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

NAS = r"\\192.168.3.10\usbshare1\backup-20261121\music"
WANT = (".mp3", ".flac", ".wma", ".ape", ".m4a")

names = sorted(os.listdir(NAS))
picked = 0
for n in names:
    p = os.path.join(NAS, n)
    if not os.path.isdir(p):
        continue
    exts = Counter()
    files = 0
    for root, dirs, fs in os.walk(p):
        for f in fs:
            e = os.path.splitext(f)[1].lower()
            if e in WANT:
                exts[e] += 1
                files += 1
        if files > 400:
            break
    if files < 20:
        continue
    print(f"{n[:56]:58s} 共 {files:4d}  {dict(exts)}")
    picked += 1
    if picked >= 10:
        break
