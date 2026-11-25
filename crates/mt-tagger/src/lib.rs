//! mt-tagger: 标签读写、编码修复、原子写。spec/SPEC-m-tagger.md
//!
//! 原则：不写坏文件是最高优先级；任何不确定的情况宁可不写。

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

pub mod asf;
pub mod encoding;
pub mod journal;
pub mod read;
pub mod write;

pub use encoding::{AMBIGUITY_THRESHOLD, EncCandidate, EncDecision, detect_and_fix};
pub use journal::{Journal, JournalEntry, RecoveryReport, SNAPSHOT_LIMIT, snapshot};
pub use read::{
    ReadError, ReadResult, map_tag, read_bytes, read_duration, read_file, read_head_tail,
    read_head_tail_open, read_open,
};
pub use write::{
    WriteContext, WriteError, WriteOptions, WriteOutcome, apply_patch_to_tag, describe, is_noop,
    item_key, write_tags, write_tags_inner,
};
