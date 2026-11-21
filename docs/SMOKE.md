# 冒烟总清单（T50）

发布前逐项过；每项写明「怎么点 / 期望什么 / 出问题看哪里」。UI 项用真实浏览器（ego-browser 或 Tauri 窗口），后端项以容器为准。

## A. 冷启动与部署

- [ ] `docker compose up -d --build` 后 `curl -fsS http://127.0.0.1:8080/healthz` 返回 `"ok":true`
- [ ] 首次日志打印管理员密码；不带 MT_TOKEN/MT_PASSWORD 且非 loopback 时服务拒绝启动（安全）
- [ ] 浏览器打开 `http://127.0.0.1:8080` 落在登录页；登录后进曲库（SPA 深链 `/library` 刷新不 404）
- [ ] `cargo run -p mt-app` 打开桌面窗口，窗口标题「音橱 Music Shelf」（沙箱环境预期失败，需真实桌面）

## B. 曲库与多库

- [ ] 曲库 11 首专辑渲染与设计一致；`?all=1` 5 万行滚动 55fps+（Playwright bench）
- [ ] 切换器三库可切；选「老歌备份」出现离线横幅「只读浏览、索引保留」，切回消失；刷新后记住选择
- [ ] 侧栏库项 active 跟随切换；添加根目录对话框可加/去重/移除，刷新后仍在（localStorage）

## C. 匹配与复核

- [ ] `/match` 对齐表 11 行、2 处「差 9s」标黄；候选 pill 可切换视觉
- [ ] `/review` 队列 J/K 切换条目；A/R/S 后状态栏显示操作结果；`mchips` 全部/冲突/抽检可点
- [ ] 复核页 diff 行：`→` 与 `=` 区分，mini 徽标不溢出（390 宽检查）

## D. 写入安全（关键，任何一条不过都不能发布）

- [ ] 非空字段被建议覆盖时，界面要求逐条确认；未确认不写入
- [ ] 批量写入前出现预演/确认摘要；任务中心能暂停/继续/取消
- [ ] 写入中途 kill 进程再启动：journal 恢复，文件要么旧要么新，不出现半写
- [ ] 历史页可回退任一版本；回退生成**新**记录、不删历史
- [ ] 锁：库级锁存在时，曲目级解锁被拒（父锁继承）

## E. 编码与整理

- [ ] `/encoding` 预演显示 312/2204、bad→good 对照；歧义样本（分差<0.15）不被勾选
- [ ] `/organize` 目标模板变量全部替换，无 `{...}` 残留；冲突项标「已存在/跳过」
- [ ] 执行后逐条回读校验；整批失败可反向移动

## F. 导入导出与回收区

- [ ] 导出 CSV：UTF-8 BOM（Excel 打开不乱码）；以 `=` 开头的值在文件里是 `'=...`（公式注入防护）
- [ ] 导出 JSON 无损；`.mtlib` 含 version/libraries；M3U8 只有路径与顺序
- [ ] 导入预演：path 精确 / 重映射 / 字段匹配 / 未匹配 四种状态正确；仅填空默认
- [ ] 删除进回收区（`.mt-trash/<batch>/`），文件立即不可见；恢复回原路径；重名加 `(2)`
- [ ] 回收区恢复不会覆盖同名现有文件

## G. 后台与通知

- [ ] 任务中心 SSE 进度条动、暂停后进度冻结、取消落 `cancelled`
- [ ] 熔断：模拟精度跌破 → 自动化状态 `Suspended`，通知中心出现 error 条目
- [ ] 心跳：任务运行中 `heartbeat_at` 10s 内刷新

## H. 工程门禁

- [ ] `cargo fmt --check` 绿
- [ ] `cargo clippy --workspace --exclude mt-app --all-targets -- -D warnings` 绿（本地容器）
- [ ] `cargo test --workspace --exclude mt-app` 绿（win/mac/linux）
- [ ] `cargo run -p mt-eval -- gate` recall ≥ 0.95
- [ ] `scripts/check-versions.ps1` 三处版本一致
- [ ] `cargo deny check` 通过（许可证白名单）
- [ ] web `npm ci && npm run build` 绿；TS 类型由 mt-api 生成，无手改

## I. 视觉回归

- [ ] 21 屏 `compare_design` 全部 <3%（当前基线：10 屏 0.0%、曲库 0.1%）
- [ ] 断点 1200/1080/900/640/390 无横向溢出；固定底栏不压内容（滚动到底 gap ≥ 0）
- [ ] 设计稿自带 4 处断点问题（库 1200 行溢出、复核/任务 900 压 11px）已知，不当作实现回归

## 记录

发现问题就写进 `tasks/todo.md` 的「冒烟发现」，附复现步骤与证据路径；修完在提交信息里引用条目。
