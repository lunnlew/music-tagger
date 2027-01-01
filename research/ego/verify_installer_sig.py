"""独立验签：按 minisign 规范校验安装包的 updater 签名。

不依赖 Tauri CLI（它没有 verify 子命令），直接：
1. 从 tauri.conf.json 取 pubkey（base64 的公钥文件全文）→ 解出 32 字节公钥
2. 读 .sig（base64 的 minisign 签名文本）→ 取出签名 blob（74 字节：算法2+keyid8+sig64）
3. 按 minisign 规范验签：Ed25519 over BLAKE2b-512(file)，再比 key id

只有这一条链通了，用户端「检查更新 → 验签 → 安装」才不会被拒。
"""
import base64
import hashlib
import json
import sys
from pathlib import Path

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

ROOT = Path(r"<LOCAL_WORK>\music-tagger")
BUNDLE = ROOT / "target" / "release" / "bundle"

conf = json.loads((ROOT / "crates" / "mt-app" / "tauri.conf.json").read_text(encoding="utf-8"))
pub_text = base64.b64decode(conf["plugins"]["updater"]["pubkey"]).decode("utf-8")
pub_line = [l for l in pub_text.splitlines() if l.strip() and not l.startswith("untrusted")][-1]
pub_blob = base64.b64decode(pub_line)       # 42 bytes: "ED" + key_id(8) + pubkey(32)
pub_bytes = pub_blob[10:42]                 # the raw 32-byte ed25519 public key
key_id = pub_blob[2:10]
print(f"公钥: {pub_bytes.hex()}  key_id: {key_id.hex()}")

# minisign 签名文件：第 1 行注释，第 2 行 base64(算法2 + keyid8 + 签名64)
targets = sorted(BUNDLE.rglob("*.sig"))
ok_all = True
for sig_path in targets:
    artifact = sig_path.with_suffix("")           # 去掉 .sig
    sig_text = base64.b64decode(sig_path.read_text().strip()).decode("utf-8")
    sig_line = [l for l in sig_text.splitlines() if l.strip() and not l.startswith("untrusted")][0]
    blob = base64.b64decode(sig_line)
    if len(blob) < 74:
        print(f"[FAIL] {artifact.name}: 签名 blob 太短 ({len(blob)})")
        ok_all = False
        continue
    alg = blob[:2]
    sig_key_id = blob[2:10]
    signature = blob[10:74]

    # minisign 规范：Ed25519 签的是 BLAKE2b-512(文件) 的 64 字节摘要
    digest = hashlib.blake2b(artifact.read_bytes(), digest_size=64).digest()
    try:
        Ed25519PublicKey.from_public_bytes(pub_bytes).verify(signature, digest)
        verified = True
    except Exception as e:
        verified = False
        print(f"        验签异常: {e}")

    key_id_ok = sig_key_id == key_id
    status = "PASS" if (verified and key_id_ok) else "FAIL"
    if status == "FAIL":
        ok_all = False
    print(f"[{status}] {artifact.name}")
    print(f"        大小 {artifact.stat().st_size:,} 字节；算法 {alg!r}；"
          f"key_id 匹配 {key_id_ok}；Ed25519 验签 {verified}")

print()
print("结论:", "全部签名有效，用户端可验签通过" if ok_all else "存在无效签名")
sys.exit(0 if ok_all else 1)
