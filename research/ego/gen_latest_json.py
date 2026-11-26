"""生成 updater 用的 latest.json（CI 里由 tauri-action 生成，本地手动补）。

格式要求见 docs/AUTO-UPDATE.md；应用从
https://github.com/lunnlew/music-tagger/releases/latest/download/latest.json 取。
"""
import base64
import json
import time
from pathlib import Path

ROOT = Path(r"D:\workspace\music-tagger")
BUNDLE = ROOT / "target" / "release" / "bundle"
VERSION = "0.2.4"
TAG = f"v{VERSION}"
REPO = "lunnlew/music-tagger"

notes = (
    "0.2.4：NAS 真实库实测驱动的刮削提速。"
    "后台并发按实测带宽自适应；匹配队列纳入无指纹曲目；"
    "限流器与缓存改为进程级共享（匹配吞吐 0.027 → 0.66 首/秒）；"
    "源韧性：QQ 冷却、MB 熔断期直接跳过。"
)

platforms = {}
for sig in sorted(BUNDLE.rglob("*.sig")):
    artifact = sig.with_suffix("")
    if artifact.suffix.lower() != ".exe":
        continue
    url = (f"https://github.com/{REPO}/releases/download/{TAG}/"
           + artifact.name.replace(" ", "%20"))
    platforms["windows-x86_64"] = {
        "signature": base64.b64encode(sig.read_bytes()).decode("ascii"),
        "url": url,
    }

manifest = {
    "version": VERSION,
    "notes": notes,
    "pub_date": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
    "platforms": platforms,
}
out = BUNDLE / "latest.json"
out.write_text(json.dumps(manifest, ensure_ascii=False, indent=2), encoding="utf-8")
print(f"已写 {out}")
print(json.dumps(manifest, ensure_ascii=False, indent=2)[:600])
