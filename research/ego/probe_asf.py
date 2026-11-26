"""直接解析 NAS 上那个 wma 的 ASF 头，定位应用解析失败的原因。"""
import io
import struct
import sys

try:
    sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")
except Exception:
    pass

F = (r"\\192.168.3.10\usbshare1\backup-20261121\music"
     r"\02.周杰伦 29张 wma 320kbps (转存即听)"
     r"\2011.01.25 - 超时代演唱会 2CD\CD1\01. 龙战骑士(Live).wma")

ASF_HEADER_GUID = bytes([0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11,
                         0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C])

with open(F, "rb") as fh:
    head = fh.read(1024 * 1024)
print("读到 head:", len(head), "字节")

guid = head[:16]
print("GUID 匹配 ASF Header:", guid == ASF_HEADER_GUID)
print("前 16 字节:", guid.hex())
size_field = struct.unpack("<Q", head[16:24])[0]
print("Header Object size 字段:", size_field, "字节")
print("实际文件大小:", __import__("os").path.getsize(F))
print("header 是否装得下 1MB head:", size_field <= len(head))

# 遍历 Header Object 内的子对象
pos = 30  # 24 字节头 + 6 字节（子对象数量 4 + 保留 2）
count = struct.unpack("<I", head[24:28])[0]
print("子对象个数:", count)
GUIDS = {
    "asf_file_props": bytes([0xA1, 0xDC, 0xAB, 0x8C, 0x47, 0xA9, 0xCF, 0x11,
                             0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65]),
    "asf_content_desc": bytes([0x33, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11,
                               0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C]),
    "asf_ext_content": bytes([0x40, 0xA4, 0xD0, 0xD2, 0x07, 0xE3, 0xD2, 0x11,
                              0x97, 0xF0, 0x00, 0xA0, 0xC9, 0x5E, 0xA8, 0x50]),
    "asf_header_ext": bytes([0xB5, 0x03, 0xBF, 0x5F, 0x2E, 0xA9, 0xCF, 0x11,
                             0x8E, 0xE3, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65]),
}
for i in range(min(count, 12)):
    if pos + 24 > len(head):
        print(f"  #{i}: 超出 head")
        break
    g = head[pos:pos + 16]
    sz = struct.unpack("<Q", head[pos + 16:pos + 24])[0]
    name = next((k for k, v in GUIDS.items() if v == g), g.hex())
    print(f"  #{i}: {name}  offset={pos}  size={sz}")
    if sz < 24:
        print("     size 异常，停止")
        break
    pos += sz
print()
print("=> 若 file_props / content_desc 都在头部 1MB 内，则应用解析失败不是『头不全』")
