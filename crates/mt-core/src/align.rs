//! 专辑级全局对齐：匈牙利算法 + 时长硬约束（§7.1）。
//! 不做逐曲独立决策——整张专辑一起分配，避免「轨号整体错位」这类系统性错误。
//!
//! 但「整张专辑一起算」**不等于**每一首都可以不挑自己的：匈牙利最小化的是
//! **整张专辑的总代价**，因此可能为「别的首更划算」而牺牲某一首。
//! 那正是 #13 说的「最差的那一首被整张专辑的平均分掩盖过去」。
//! 分配之后逐首复核（见 [`align`] 的「逐首自己的门槛」）——被牺牲的那一首
//! 判「配不上」，不产出结论。

use crate::score::{TrackMeta, Weights, score};

/// 时长差超过该值不允许配对（硬约束）。
pub const MAX_DURATION_DIFF: u32 = 10;

const FORBIDDEN_COST: f64 = 1_000_000.0;
const PAD_COST: f64 = 100.0;

/// 逐首自己的门槛比较用的容差。
///
/// **不是业务阈值**：只用来挡浮点噪声（同一个 `score()` 调用两次应当逐位相同）。
const OWN_GATE_EPS: f32 = 1e-6;

#[derive(Debug, Clone, PartialEq)]
pub struct AlignResult {
    /// 每个本地曲目 → 远端下标；None 表示本专辑没有对应曲目
    pub pairs: Vec<Option<usize>>,
    /// 已配对曲目的总分（用于和次优方案比较）
    pub total: f32,
}

pub fn align(local: &[TrackMeta], remote: &[TrackMeta], w: &Weights) -> AlignResult {
    let n = local.len();
    let m = remote.len();
    if n == 0 || m == 0 {
        return AlignResult {
            pairs: vec![None; n],
            total: 0.0,
        };
    }

    let size = n.max(m);
    let mut cost = vec![vec![PAD_COST; size]; size];
    // 每一首**自己**能拿到的最好分：这一行里所有没被硬约束拦掉的候选里的最高分。
    // 它是这一首自己的门槛（#13 AC2），与整张专辑的总分无关。
    let mut own_best = vec![f32::NEG_INFINITY; n];

    for i in 0..n {
        for j in 0..m {
            let dur_ok = local[i].duration_sec == 0
                || remote[j].duration_sec == 0
                || local[i].duration_sec.abs_diff(remote[j].duration_sec) <= MAX_DURATION_DIFF;
            cost[i][j] = if dur_ok {
                let s = score(&local[i], &remote[j], w).total;
                if s > own_best[i] {
                    own_best[i] = s;
                }
                (1.0 - s as f64) * 100.0
            } else {
                FORBIDDEN_COST
            };
        }
    }

    let assign = hungarian(&cost);

    let mut pairs = vec![None; n];
    let mut total = 0.0f32;
    for (i, slot) in pairs.iter_mut().enumerate() {
        let j = assign[i];
        if j >= m || cost[i][j] >= FORBIDDEN_COST {
            continue;
        }
        let s = score(&local[i], &remote[j], w).total;
        // **逐首自己的门槛**（#13 AC2）。
        //
        // 匈牙利最小化的是整张专辑的总代价，所以它可能把某一首配到**比它自己能
        // 拿到的更差**的那一首上（两首抢一首时，被牺牲的那首总分低、换给别人更划算）。
        // 那一首不是「自己认出来的」，是**整张专辑的合计分替它挑的** ——
        // 也就是 #13 说的「最差的那一首被整张专辑的平均分掩盖过去」。
        //
        // 达不到自己的门槛 ⇒ 这一首判「配不上」：不产出对齐结论
        // （不知道该对到哪一首就不要猜，与 `align_conclusions` 同一口径）。
        if s + OWN_GATE_EPS < own_best[i] {
            continue;
        }
        *slot = Some(j);
        total += s;
    }

    AlignResult { pairs, total }
}

/// 经典 O(n²m) 匈牙利（最小代价），要求 rows <= cols；方阵直接可用。
fn hungarian(a: &[Vec<f64>]) -> Vec<usize> {
    let n = a.len();
    let m = a[0].len();
    let mut u = vec![0.0f64; n + 1];
    let mut v = vec![0.0f64; m + 1];
    let mut p = vec![0usize; m + 1];
    let mut way = vec![0usize; m + 1];

    for i in 1..=n {
        p[0] = i;
        let mut j0 = 0usize;
        let mut minv = vec![f64::INFINITY; m + 1];
        let mut used = vec![false; m + 1];

        loop {
            used[j0] = true;
            let i0 = p[j0];
            let mut delta = f64::INFINITY;
            let mut j1 = 0usize;
            for j in 1..=m {
                if !used[j] {
                    let cur = a[i0 - 1][j - 1] - u[i0] - v[j];
                    if cur < minv[j] {
                        minv[j] = cur;
                        way[j] = j0;
                    }
                    if minv[j] < delta {
                        delta = minv[j];
                        j1 = j;
                    }
                }
            }
            for j in 0..=m {
                if used[j] {
                    u[p[j]] += delta;
                    v[j] -= delta;
                } else {
                    minv[j] -= delta;
                }
            }
            j0 = j1;
            if p[j0] == 0 {
                break;
            }
        }

        loop {
            let j1 = way[j0];
            p[j0] = p[j1];
            j0 = j1;
            if j0 == 0 {
                break;
            }
        }
    }

    let mut ans = vec![usize::MAX; n];
    for j in 1..=m {
        if p[j] != 0 && p[j] - 1 < n {
            ans[p[j] - 1] = j - 1;
        }
    }
    ans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, no: u32, dur: u32) -> TrackMeta {
        TrackMeta {
            title: Some(title.into()),
            artist: Some("陆云舟".into()),
            album: Some("晨雾岭".into()),
            duration_sec: dur,
            track_no: Some(no),
            year: Some(2003),
            source_trust: 0.9,
            album_artist: None,
            disc_no: None,
        }
    }

    #[test]
    fn picks_by_duration_when_track_numbers_shifted() {
        // 本地轨号 1..3，远端整体错位为 2..4：应对上真实曲目而不是按轨号硬配
        let local = vec![
            track("长夜将明", 1, 342),
            track("旅人", 2, 231),
            track("晚风", 3, 269),
        ];
        let remote = vec![
            track("旅人", 2, 231),
            track("晚风", 3, 269),
            track("长夜将明", 4, 342),
        ];
        let r = align(&local, &remote, &Weights::default());
        assert_eq!(r.pairs, vec![Some(2), Some(0), Some(1)]);
        assert!(r.total > 2.4, "total={}", r.total);
    }

    #[test]
    fn missing_track_leaves_none() {
        let local = vec![track("晚风", 1, 269), track("西窗烛", 2, 320)];
        let remote = vec![track("晚风", 1, 269)];
        let r = align(&local, &remote, &Weights::default());
        assert_eq!(r.pairs, vec![Some(0), None]);
    }

    #[test]
    fn duration_hard_constraint_blocks() {
        let local = vec![track("晚风", 1, 269)];
        let remote = vec![track("晚风", 1, 400)]; // 差 131s
        let r = align(&local, &remote, &Weights::default());
        assert_eq!(r.pairs, vec![None]);
    }

    #[test]
    fn empty_sides_are_safe() {
        let r = align(&[], &[track("x", 1, 100)], &Weights::default());
        assert!(r.pairs.is_empty());
        let r2 = align(&[track("x", 1, 100)], &[], &Weights::default());
        assert_eq!(r2.pairs, vec![None]);
    }

    /// #13 AC2：最差的那一首要有自己的**独立阈值**，不被整张专辑的平均分掩盖。
    ///
    /// 夹具：两首抢一首 —— 本地两首同名曲（正式版 + 伴奏版），远端只有一首同名曲。
    /// 整张专辑的最优分配会把远端那一首让给分数更高的那首，另一首被分到剩下的
    /// 那首（分数明显更低）。那一首被牺牲了：它不是自己认出来的。
    #[test]
    fn sacrificed_track_gets_no_pair() {
        let local = vec![track("长夜将明", 1, 342), track("长夜将明", 2, 340)];
        let remote = vec![track("长夜将明", 1, 342), track("旅人", 2, 340)];
        let r = align(&local, &remote, &Weights::default());
        assert_eq!(
            r.pairs[0],
            Some(0),
            "拿到自己最好配对的那首照旧配上：{:?}",
            r.pairs
        );
        assert_eq!(
            r.pairs[1], None,
            "被整张专辑牺牲的那首不许拿到那首更差的配对：{:?}",
            r.pairs
        );
        assert!(r.total < 1.5, "total 只累加真正配上的曲目：{}", r.total);
    }

    /// 回归：每一首都拿到自己最好的配对时，**一首都不许少**（门槛不许误伤）。
    #[test]
    fn every_track_keeps_its_own_best_pair() {
        let local = vec![
            track("长夜将明", 1, 342),
            track("旅人", 2, 231),
            track("晚风", 3, 269),
        ];
        let remote = vec![
            track("长夜将明", 1, 342),
            track("旅人", 2, 231),
            track("晚风", 3, 269),
        ];
        let r = align(&local, &remote, &Weights::default());
        assert_eq!(r.pairs, vec![Some(0), Some(1), Some(2)]);
        assert!(r.total > 2.9, "total={}", r.total);
    }
}
