//! mt-scan: 遍历、增量、脏检查。spec/SPEC-m-scan.md
//!
//! 不依赖 DB：上次索引以 `HashMap<path_key, (size, mtime)>` 传入，
//! 持久化与对账由调用方（mt-server / mt-db）负责。

#![forbid(unsafe_code)]

pub mod detect;
pub mod nested;
pub mod offline;
pub mod scan;

pub use detect::{detect, ChangeKind, IndexChange, PrevIndex};
pub use nested::is_nested;
pub use offline::{offline_state, OfflineCheck, OfflineState};
pub use scan::{is_cloud_placeholder, normalize_key, scan, ScanEntry, ScanRules, ScanStats};