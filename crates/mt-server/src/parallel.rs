//! 受控并行的通用件：把一批任务按上限并发跑完，结果按输入顺序返回。
//!
//! 用途：批量刮削（#105）这类「一批曲目、每首都要发网络请求」的场景。
//! 逐曲串行时，一块 10 首 = 10 × (AcoustID 1–4s + MB 1.1s) ≈ 30–50 秒；
//! 受控并发后，同一块的墙钟时间由最慢的一路决定。
//!
//! 三条不变式（由本模块的用例钉住）：
//!
//! 1. **并发有上限**：`concurrency` 是硬上限，超出的任务一律排队。
//! 2. **结果按输入顺序**：第 n 项结果对应第 n 个 id（调用方按位置消费）。
//! 3. **失败被隔离**：某一路返回 `Err` 只影响它自己，其余照常产出。

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// 受控并行地跑一批任务，结果按输入顺序返回。
///
/// - `concurrency`：并发上限（`<1` 当 `1`）。实际并发数 = `min(concurrency, ids.len())`。
/// - `open_conn`：**每个 worker 线程各开一次**连接。`rusqlite::Connection` 不是
///   `Sync`，不能跨线程共享，所以连接必须在线程内开、在线程内用。
/// - `run`：真正的活。返回 `Err` 表示「这一项失败」，不影响其它项。
///
/// 某一路开不出连接时，它**不领活**（免得把整批拖下水）：还能连上的路接手，
/// 批次的其余部分照常产出结果。全部路都开不出时，剩下的项按开连接失败的原因如实失败。
pub(crate) fn map_bounded<T, C, F>(
    ids: &[i64],
    concurrency: usize,
    open_conn: C,
    run: F,
) -> Vec<Result<T, String>>
where
    T: Send,
    C: Fn() -> Result<rusqlite::Connection, String> + Sync,
    F: Fn(&rusqlite::Connection, i64) -> Result<T, String> + Sync,
{
    if ids.is_empty() {
        return Vec::new();
    }
    let workers = concurrency.max(1).min(ids.len());
    let slots: Mutex<Vec<Option<Result<T, String>>>> =
        Mutex::new((0..ids.len()).map(|_| None).collect());
    // 开不出连接时记下原因：全都开不出时，剩下的项按这个原因如实失败。
    let conn_error: Mutex<Option<String>> = Mutex::new(None);
    // 任务由各路自取：某一路慢，另一路还能继续领下一项（动态负载）。
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let conn = match open_conn() {
                    Ok(c) => c,
                    Err(e) => {
                        let mut slot = conn_error.lock().unwrap_or_else(|e| e.into_inner());
                        slot.get_or_insert(e);
                        // 这一路**不领活**：还能连上的路接手，别把整批拖下水。
                        return;
                    }
                };
                loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= ids.len() {
                        break;
                    }
                    let out = run(&conn, ids[idx]);
                    slots.lock().unwrap_or_else(|e| e.into_inner())[idx] = Some(out);
                }
            });
        }
    });
    let fallback = conn_error
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .unwrap_or_else(|| "并行任务没有产出结果".to_string());
    slots
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .map(|slot| slot.unwrap_or_else(|| Err(fallback.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn mem_conn() -> Result<rusqlite::Connection, String> {
        rusqlite::Connection::open_in_memory().map_err(|e| e.to_string())
    }

    /// 结果按输入顺序返回：第 n 项必须对应第 n 个 id。
    #[test]
    fn results_keep_input_order() {
        let ids = vec![7i64, 3, 9, 1];
        let out = map_bounded(&ids, 4, mem_conn, |_conn, id| Ok(id * 10));
        assert_eq!(
            out,
            vec![Ok(70), Ok(30), Ok(90), Ok(10)],
            "并行结果必须按输入顺序"
        );
    }

    /// 并发有上限：同时在跑的活不得超过 `concurrency`。
    /// 确定性并发闸门：等至少 `target` 个 worker 同时进入后再放行（替代固定 sleep）。
    /// 超时只作兜底防死锁：真没起够线程时让下面的峰值断言如实变红，而不是挂住测试。
    fn wait_for_entrants(gate: &(std::sync::Mutex<usize>, std::sync::Condvar), target: usize) {
        let (lock, cv) = gate;
        let mut entered = lock.lock().unwrap_or_else(|e| e.into_inner());
        *entered += 1;
        cv.notify_all();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while *entered < target {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                break;
            };
            entered = cv
                .wait_timeout(entered, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    #[test]
    fn concurrency_never_exceeds_the_cap() {
        let ids: Vec<i64> = (0..24).collect();
        let live = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let gate = (std::sync::Mutex::new(0usize), std::sync::Condvar::new());
        let out = map_bounded(&ids, 3, mem_conn, |_conn, _id| {
            let now = live.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            wait_for_entrants(&gate, 3);
            live.fetch_sub(1, Ordering::SeqCst);
            Ok(now)
        });
        assert_eq!(out.len(), ids.len(), "每一项都要有结果");
        assert!(
            peak.load(Ordering::SeqCst) <= 3,
            "并发不得超过上限 3，实测峰值 {}",
            peak.load(Ordering::SeqCst)
        );
    }

    /// 反过来也要成立：上限 > 1 时**真的**并发（否则上一条只是「压根没并发」的假绿）。
    #[test]
    fn concurrency_above_one_actually_runs_in_parallel() {
        let ids: Vec<i64> = (0..8).collect();
        let live = AtomicUsize::new(0);
        let peak = AtomicUsize::new(0);
        let gate = (std::sync::Mutex::new(0usize), std::sync::Condvar::new());
        let _ = map_bounded(&ids, 4, mem_conn, |_conn, _id| {
            let now = live.fetch_add(1, Ordering::SeqCst) + 1;
            peak.fetch_max(now, Ordering::SeqCst);
            wait_for_entrants(&gate, 2);
            live.fetch_sub(1, Ordering::SeqCst);
            Ok(now)
        });
        assert!(
            peak.load(Ordering::SeqCst) >= 2,
            "上限 4 时应当真的并发，实测峰值 {}",
            peak.load(Ordering::SeqCst)
        );
    }

    /// 失败被隔离：一项失败，其余照常产出，且失败项仍占着自己的位置。
    #[test]
    fn one_failure_does_not_affect_the_rest() {
        let ids = vec![1i64, 2, 3, 4, 5];
        let out = map_bounded(&ids, 5, mem_conn, |_conn, id| {
            if id == 3 {
                Err(format!("track {id} failed"))
            } else {
                Ok(id)
            }
        });
        assert_eq!(out.len(), 5);
        assert_eq!(out[2], Err("track 3 failed".to_string()));
        for (i, id) in ids.iter().enumerate() {
            if *id == 3 {
                continue;
            }
            assert_eq!(out[i], Ok(*id), "第 {i} 项不该被别人的失败牵连");
        }
    }

    /// 开不出连接时：领到的那几项按同一原因失败，但整批不塌。
    #[test]
    fn connection_failure_is_isolated_to_that_worker() {
        let ids = vec![1i64, 2, 3, 4];
        let out = map_bounded(
            &ids,
            2,
            || Err("打不开数据库".to_string()),
            |_conn, id| Ok(id),
        );
        assert_eq!(out.len(), 4, "每一项都要有结果（失败的也要有）");
        assert!(
            out.iter().all(|r| r == &Err("打不开数据库".to_string())),
            "全部项都应按开连接失败的原因失败：{out:?}"
        );
    }

    /// 空输入不炸，也不开线程。
    #[test]
    fn empty_input_returns_empty() {
        let out = map_bounded(&[] as &[i64], 4, || panic!("不该开连接"), |_c, _id| Ok(1));
        assert!(out.is_empty());
    }
}
