# NAS 只读验证（2026-12-13/14）

- 环境：`Z:\backup-20261121\music`（`\\192.168.3.10\usbshare1`），只读挂载
- 二进制：`target/release/mt-server.exe`（含本轮改动，2026-12-13 重编）
- 数据目录：`target/nas-validate`（本地可写）
- 脚本：`research/ego/nas_validate_v2.py`；补充用同一 release 手工重启验证
- 结论：**扫描通过；补标签/指纹在首批后停住，全量验证未通过。准确率样本无效。**

## 1. 冷启动与扫描

| 项 | 结果 |
|---|---|
| 冷启动到 `/healthz` | 552 ms（预算 800 ms） |
| 扫描 | 70,775 / 70,738，1011 s，**70.0 首/秒** |
| 目录遍历 | 114,732 文件 / 70,778 音频，179.3 s，640 文件/秒 |
| `counts` | total 70,738；missing 42,128；no_cover 70,738；tag_pending 70,545 |

扫描路径没有暴露 SMB 挂死，速度达标。

## 2. 补标签/指纹：首批后停住

`counts_after_backfill`（脚本给 12 分钟）：

- `tag_pending` 70,449；`noop` 343；`unreadable` 5
- 指纹：`done=32`，`pending=70,706`

手工重启（同一 DB、read-only、不跑抽样）：

| 时间 | tag 进度 | fingerprint |
|---|---|---|
| 3 min | written=50 | 128 |
| 再 5 min | 无新进度 | 128 |

三次复现（全量脚本内、清空 proposal 后、pause scrape 后）都是**首批 ~50 条后 tag/fp 同时停止推进**。

`/healthz?deep=1`：

```json
{"ok":false,"status":"degraded","stalled":["fp","tags"],
 "workers_age_secs":{"fp":196,"scrape":18,"tags":206},
 "watchdog":{"active":0,"timed_out":0}}
```

说明：

- 深度探针**正确报 degraded**（#1024 的观测部分有效）；
- `watchdog.active=0`、`timed_out=0` → 不是读线程卡在 SMB 上；
- 另开连接 `BEGIN IMMEDIATE` 立即成功 → 不是外部 SQLite 写锁；
- 无 panic/ERROR 日志。

卡点最可能在**首批提交后的版本写入路径**（`record_backfill_versions` / `search_keys`）或 worker 内部等待；需要加阶段日志/超时后复现。

## 3. 准确率样本：无效

脚本抽 200 首（`/api/scrape/batch`）：

- `ok=true` 190（95%），但 **`proposals=0` 190 条**；
- 10 条失败原因：无 Chromaprint 指纹；
- `agreement_with_file_tags` 全 0，score 全 null。

因为补标签/指纹没完成，这 190 条只是“请求成功、没有可写建议”，**不能算 95% 覆盖率，更不能算精度**。

## 4. 判定

- **#1021（7 万首全量）未通过**：扫描通过，后台补标签/指纹卡死，全量刮削不可用。
- **#1023（精度证据）仍不成立**：没有有效样本。
- **#1024（看门狗）部分有效**：healthz 能报 stalled；但这次不是读阻塞，watchdog 没抓到；需要补 worker 级推进超时/重启。
- 下一步（代码）：
  1. 给 `record_backfill_versions`、`search_keys`、tag/fp writer 加阶段日志与超时；
  2. 复现首批 50 的卡点；
  3. 修复后重跑全量，再抽样准确率。

原始数据：`target/nas-validate-report.json`；服务日志：`target/nas-validate/server.out`。

## 5. �޸����ԣ�2026-12-14 02:xx��

���ύ��`143d7f4`��`90d3176`����

- ��־ֻд�����ļ���`lossy` ��������stdout ͬ��д���ٿ��ܿ�סȫ����־����
- tag �Ȱ�һ����������꣬�ٿ� `BEGIN IMMEDIATE`��ÿ 50 ��/ÿ���ó�д�������� fp writer ��������
- SMB �� `exists` / `metadata` / ����̽�ⶼ�׿��Ź���
- fp �������� 180s �ܳ�ʱ���ף�missing + �������ԣ���
- ����Ӧ�������� 2��4��

״̬��release �ɱ��룻**��δ����������֤**��Docker ���Ի��������ã�����һ������ binary ���� tag-only/fp-only��ȷ�ϲ�������ͣס������ȫ����

## 6. ������λ��2026-12-14 02:4x��

�ؼ����֣�**UNC ·���������**��

- ����� `\\192.168.3.10\usbshare1\backup-20261121\music`��ͬһ�ļ��� `Z:` �� 1MB ֻҪ 0.38 s���� UNC ���Ῠס��`os.listdir` Ҳ >120 s �����أ���
- ���� tag/fp �Ķ���ʱ���ǲ������⣬�� UNC ����·����`Z:` ��ӳ�䣬Ӧ�����̷�·����
- �ֹ��� `library_root.path` �ĳ� `Z:\backup-20261121\music` ��
  - tag ����û�пɲ�����ʵ��ǩ��`non_inferred` ͣ�� 11,687������ 59k ���ƶ�/����Ƕ��ǩ���ȴ�ָ�ƣ���
  - fp ����ͣ�� 448����Ҫ���������飨����ʱ���� UNC���� fp �� claim/д·���������⣩��
- ���ύ�Ĳ��������ս���fp=8/tags=12������������ SMB ������ʱ����������·���������߳�����

��һ����fp-only �� `Z:` ���ܲ�ץ claim/д����־��ȷ�Ϻ���ȫ����
