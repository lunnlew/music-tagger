//! mt-core: 领域模型、打分、模板、版本语义。spec/SPEC-m-core.md
//!
//! 依赖规则：本 crate 不依赖 IO / DB / HTTP / UI。

#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

pub mod align;
pub mod batch;
pub mod candidates;
pub mod diff;
pub mod disambiguate;
pub mod fusion;
pub mod hash;
pub mod ids;
pub mod infer;
pub mod model;
pub mod nametag;
pub mod quality;
pub mod recognize;
pub mod score;
pub mod search;
pub mod template;
pub mod version;

pub use align::{AlignResult, MAX_DURATION_DIFF, align};
pub use candidates::{AlbumScore, Decision, ReleaseCandidate, decide, query_variants, score_album};
pub use diff::{ApplyError, apply, diff};
pub use disambiguate::{artist_set_similarity, version_markers};
pub use fusion::FieldCandidate;
pub use hash::{stable_fnv1a, stable_fnv1a_bytes};
pub use ids::{AlbumId, CommitId, LibraryId, TrackId, VersionId};
pub use model::{
    ConfirmSource, ConfirmedPatch, Field, FieldChange, TagPatch, TagSet, apply_confirmed,
};
pub use quality::{BreakCfg, CircuitState, next_state, wilson_lower};
pub use recognize::{MIN_MARGIN, MIN_SCORE, Recognition, Scored, recognize, score_pair};
pub use score::{
    ScoreBreakdown, TrackMeta, Weights, normalize, score, similarity, text_similarity,
};
pub use search::{SearchKeys, normalized, pinyin_key, search_keys};
pub use template::{Template, TemplateError, sanitize_component};
pub use version::{describe_update_error, version_is_newer};
