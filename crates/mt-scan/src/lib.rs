//! mt-scan: 遍历、增量、脏检查。spec/SPEC-m-scan.md
//!
//! 不依赖 DB：上次索引以 `HashMap<path_key, (size, mtime)>` 传入，
//! 持久化与对账由调用方（mt-server / mt-db）负责。

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

pub mod detect;
pub mod nested;
pub mod offline;
pub mod scan;

pub use detect::{ChangeKind, IndexChange, PrevIndex, detect};
pub use nested::is_nested;
pub use offline::{OfflineCheck, OfflineState, offline_state};
pub use scan::{
    ScanEntry, ScanRules, ScanStats, is_cloud_placeholder, normalize_key, scan, scan_controlled,
    scan_controlled_with, scan_streaming, scan_streaming_with, scan_with, walk_index,
    walk_index_detailed, walk_index_with,
};
