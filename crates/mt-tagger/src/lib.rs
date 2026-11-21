//! mt-tagger: 标签读写、编码修复、原子写。spec/SPEC-m-tagger.md
//!
//! 原则：不写坏文件是最高优先级；任何不确定的情况宁可不写。

#![forbid(unsafe_code)]

pub mod encoding;
pub mod journal;
pub mod read;
pub mod write;

pub use encoding::{detect_and_fix, EncCandidate, EncDecision, AMBIGUITY_THRESHOLD};
pub use journal::{snapshot, Journal, JournalEntry, RecoveryReport, SNAPSHOT_LIMIT};
pub use read::{map_tag, read_duration, read_file, ReadError, ReadResult};
pub use write::{
    apply_patch_to_tag, describe, is_noop, item_key, write_tags, write_tags_inner, WriteContext,
    WriteError, WriteOptions, WriteOutcome,
};