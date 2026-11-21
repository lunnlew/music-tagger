//! 写前 journal 与快照（§6.3 / T21）。
//!
//! 目的：即使进程在任意时刻被杀，**原文件要么完好、要么是新版本**，
//! 并且残留的临时文件能被下次启动清扫干净。
//!
//! 崩溃窗口分析（配合 T19 的「复制→改→原子替换」）：
//! | 时刻 | 磁盘状态 | 恢复动作 |
//! |---|---|---|
//! | 复制中 | 原文件完好，tmp 半截 | 删 tmp |
//! | save 后、替换前 | 原文件完好，tmp 完整 | 删 tmp |
//! | 替换中 | 原子库保证 old 或 new | 校验可读，保留 |
//! | 替换后、journal done 前 | 新文件在 | 补 done |

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use mt_core::stable_fnv1a;

/// 超过该大小的文件不复制整份快照，只留下 TagSet 版本（在 DB 里）。
pub const SNAPSHOT_LIMIT: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JournalEntry {
    pub id: String,
    pub path: String,
    pub tmp: String,
    pub backup: Option<String>,
    /// prepared | swapped | done | aborted
    pub state: String,
    /// unix 毫秒
    pub at: i64,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct RecoveryReport {
    /// 被清理的半成品临时文件
    pub removed_tmps: Vec<String>,
    /// 未完成但目标文件可读的条目（已补记 done）
    pub completed: Vec<String>,
    /// 目标文件缺失或不可读、需要人工关注的条目
    pub suspicious: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Journal {
    dir: PathBuf,
}

impl Journal {
    pub fn new(dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    fn file(&self) -> PathBuf {
        self.dir.join("journal.jsonl")
    }

    fn append(&self, e: &JournalEntry) -> io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.file())?;
        let line = serde_json::to_string(e).map_err(io::Error::other)?;
        f.write_all(line.as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        Ok(())
    }

    pub fn prepared(
        &self,
        path: &Path,
        tmp: &Path,
        backup: Option<&Path>,
    ) -> io::Result<String> {
        let id = format!(
            "{}-{}",
            std::process::id(),
            now_ms()
        );
        self.append(&JournalEntry {
            id: id.clone(),
            path: path.to_string_lossy().into_owned(),
            tmp: tmp.to_string_lossy().into_owned(),
            backup: backup.map(|p| p.to_string_lossy().into_owned()),
            state: "prepared".into(),
            at: now_ms(),
        })?;
        Ok(id)
    }

    pub fn mark(&self, id: &str, path: &Path, tmp: &Path, backup: Option<&Path>, state: &str) -> io::Result<()> {
        self.append(&JournalEntry {
            id: id.to_string(),
            path: path.to_string_lossy().into_owned(),
            tmp: tmp.to_string_lossy().into_owned(),
            backup: backup.map(|p| p.to_string_lossy().into_owned()),
            state: state.into(),
            at: now_ms(),
        })
    }

    /// 读取全部条目（坏行跳过）。
    pub fn entries(&self) -> io::Result<Vec<JournalEntry>> {
        let f = self.file();
        if !f.exists() {
            return Ok(Vec::new());
        }
        let text = fs::read_to_string(f)?;
        Ok(text
            .lines()
            .filter_map(|l| serde_json::from_str::<JournalEntry>(l).ok())
            .collect())
    }

    /// 启动时恢复：清理半成品 tmp、补齐 done、标出可疑项。
    pub fn recover(&self) -> io::Result<RecoveryReport> {
        let mut report = RecoveryReport::default();
        let mut last: std::collections::HashMap<String, JournalEntry> =
            std::collections::HashMap::new();
        for e in self.entries()? {
            last.insert(e.path.clone(), e);
        }

        for (path, e) in last {
            match e.state.as_str() {
                "prepared" => {
                    let tmp = PathBuf::from(&e.tmp);
                    if tmp.exists() {
                        let _ = fs::remove_file(&tmp);
                        report.removed_tmps.push(e.tmp.clone());
                    }
                    // 目标文件若仍可读 → 说明替换没发生，原文件安全
                    if Path::new(&path).exists() {
                        let _ = self.mark(&e.id, Path::new(&path), Path::new(&e.tmp), None, "aborted");
                    } else {
                        report.suspicious.push(path);
                    }
                }
                "swapped" => {
                    if Path::new(&path).exists() {
                        let _ = self.mark(&e.id, Path::new(&path), Path::new(&e.tmp), None, "done");
                        report.completed.push(path);
                    } else if let Some(backup) = e.backup.as_deref() {
                        // 目标消失但有快照 → 恢复快照
                        if Path::new(backup).exists() {
                            let _ = fs::copy(backup, &path);
                            let _ = self.mark(&e.id, Path::new(&path), Path::new(&e.tmp), None, "done");
                            report.completed.push(path);
                        } else {
                            report.suspicious.push(path);
                        }
                    } else {
                        report.suspicious.push(path);
                    }
                }
                _ => {}
            }
        }

        // 清扫目录中无主的 .mtpart
        if let Ok(rd) = fs::read_dir(&self.dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.to_string_lossy().ends_with(".mtpart") {
                    let _ = fs::remove_file(&p);
                    report
                        .removed_tmps
                        .push(p.to_string_lossy().into_owned());
                }
            }
        }
        Ok(report)
    }
}

/// 写前快照：小文件整份复制；大文件返回 None（依赖 DB 版本回滚）。
pub fn snapshot(dir: &Path, path: &Path) -> io::Result<Option<PathBuf>> {
    let meta = fs::metadata(path)?;
    if meta.len() > SNAPSHOT_LIMIT {
        return Ok(None);
    }
    fs::create_dir_all(dir)?;
    let name = format!(
        "{}-{}",
        stable_fnv1a(&path.to_string_lossy()),
        now_ms()
    );
    let dst = dir.join(name);
    fs::copy(path, &dst)?;
    Ok(Some(dst))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::current_dir()
            .unwrap()
            .join("target")
            .join("tmp-test")
            .join(format!("mt-journal-{name}"));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn append_and_read_entries() {
        let d = dir("append");
        let j = Journal::new(&d).unwrap();
        let file = d.join("a.flac");
        fs::write(&file, b"x").unwrap();
        let tmp = d.join("a.flac.mtpart");
        let id = j.prepared(&file, &tmp, None).unwrap();
        j.mark(&id, &file, &tmp, None, "swapped").unwrap();
        j.mark(&id, &file, &tmp, None, "done").unwrap();
        let es = j.entries().unwrap();
        assert_eq!(es.len(), 3);
        assert_eq!(es[2].state, "done");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn recover_cleans_prepared_tmp_and_keeps_original() {
        let d = dir("recover-prepared");
        let j = Journal::new(&d).unwrap();
        let file = d.join("b.flac");
        fs::write(&file, b"original").unwrap();
        let tmp = d.join("b.flac.mtpart");
        fs::write(&tmp, b"half").unwrap();
        let _id = j.prepared(&file, &tmp, None).unwrap();

        let r = j.recover().unwrap();
        assert!(!tmp.exists(), "半成品必须删掉");
        assert!(file.exists());
        assert_eq!(fs::read(&file).unwrap(), b"original", "原文件必须完好");
        assert_eq!(r.removed_tmps.len(), 1);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn recover_marks_swapped_as_done_when_target_readable() {
        let d = dir("recover-swapped");
        let j = Journal::new(&d).unwrap();
        let file = d.join("c.flac");
        fs::write(&file, b"new").unwrap();
        let tmp = d.join("c.flac.mtpart");
        let id = j.prepared(&file, &tmp, None).unwrap();
        j.mark(&id, &file, &tmp, None, "swapped").unwrap();

        let r = j.recover().unwrap();
        assert_eq!(r.completed, vec![file.to_string_lossy().to_string()]);
        assert_eq!(fs::read(&file).unwrap(), b"new");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn snapshot_small_file_and_skip_large() {
        let d = dir("snapshot");
        let small = d.join("small.bin");
        fs::write(&small, vec![7u8; 1024]).unwrap();
        let s = snapshot(&d.join("snaps"), &small).unwrap();
        assert!(s.is_some());
        assert_eq!(fs::read(s.unwrap()).unwrap().len(), 1024);

        let big = d.join("big.bin");
        fs::write(&big, vec![0u8; (SNAPSHOT_LIMIT + 1) as usize]).unwrap();
        assert!(snapshot(&d.join("snaps"), &big).unwrap().is_none());
        let _ = fs::remove_dir_all(&d);
    }
}