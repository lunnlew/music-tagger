//! mt-core: 领域模型、打分、模板、版本语义。spec/SPEC-m-core.md
//!
//! 依赖规则：本 crate 不依赖 IO / DB / HTTP / UI。

#![forbid(unsafe_code)]

pub mod align;
pub mod candidates;
pub mod diff;
pub mod hash;
pub mod ids;
pub mod model;
pub mod quality;
pub mod score;
pub mod search;
pub mod template;

pub use align::{align, AlignResult, MAX_DURATION_DIFF};
pub use candidates::{
    decide, query_variants, score_album, AlbumScore, Decision, ReleaseCandidate,
};
pub use diff::{apply, diff, ApplyError};
pub use hash::{stable_fnv1a, stable_fnv1a_bytes};
pub use ids::{AlbumId, CommitId, LibraryId, TrackId, VersionId};
pub use model::{
    apply_confirmed, ConfirmSource, ConfirmedPatch, Field, FieldChange, TagPatch, TagSet,
};
pub use quality::{next_state, wilson_lower, BreakCfg, CircuitState};
pub use score::{normalize, score, similarity, ScoreBreakdown, TrackMeta, Weights};
pub use search::{normalized, pinyin_key, search_keys, SearchKeys};
pub use template::{sanitize_component, Template, TemplateError};