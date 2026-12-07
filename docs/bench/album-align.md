# 专辑级对齐：规模-耗时基准（#13 AC4 / #664 R3）

> 目的：让「大库性能可接受、不阻塞主流程」这句话有数字，而不是印象。
> **本基准不接合并门禁**（机器差异会变假红），只在需要时手动跑一次。

## 怎么复现

容器内跑被 `#[ignore]` 的基准用例（`crates/mt-core/src/candidates.rs`）：

```powershell
docker run --rm -v "<worktree>:/app" `
  -v mt-cargo-reg:/usr/local/cargo/registry -v mt-rustup:/usr/local/rustup `
  -v mt-target:/target -e CARGO_TARGET_DIR=/target -w /app rust:1.96 `
  cargo test -p mt-core --lib -- --ignored --nocapture bench_album_align
```

用例只调 `mt_core::align::align`（本地曲目全对得上、全同元数据的最坏输入之一：
每条都是一次 `score()` 调用），测的是「一张专辑对齐一次」的墙钟。
注意：它测的是 `align()` 本身，**不含** `score_album` 在 `#[ignore]` 之外逐对重算的那一次
`score()`（同量级，未单独计时）。

## 数字（2026-12-07，`rust:1.96` 容器，**debug** profile，宿主 Windows 11）

| 专辑曲目数 N | align 耗时 |
|---|---|
| 10 | 14.6 ms |
| 30 | 71.1 ms |
| 100 | 499 ms |
| 200 | 1.80 s |
| 1000 | 45.1 s |

复杂度是 `align.rs` 里匈牙利算法的 **O(n²m)**（N 首本地 × M 首候选，方阵时 O(n³)）。
10 → 1000 曲目数涨 **100 倍**，耗时涨约 **3090 倍**；按实测反推幂次约 1.75
（`log(3090)/log(100)`），介于平方与立方之间 —— 系数项与缓存效应都在，别把这个幂次当常数用。

## 结论

- **真实专辑规模（≤30 首）在 debug 下 ≤ 71 ms**，release 还会明显更低；
  一张专辑要对齐的候选通常只有个位数 ⇒ 整库扫描时这一项不是瓶颈。
- **「大库」不会把专辑对齐变成 1000 首的调用**：`score_album` 是**按专辑**调用一次，
  曲目数 N 是这张专辑的曲目数，不是曲库曲目数。7 万首的曲库 = 几千张专辑 × 几十毫秒。
- 因此 #13 AC4「大库性能可接受、不阻塞主流程」**成立**，前提是调用方按专辑切分
  （现在 `mt-eval` 的 replay / shadow 正是这样）。
- 若将来出现「整库一次性全局对齐」的调用方，1000 首量级下 45 s（debug）会卡住主流程，
  那时需要先把 `align()` 换成稀疏/贪心预筛（**不在本单范围**，这里只留数字）。
