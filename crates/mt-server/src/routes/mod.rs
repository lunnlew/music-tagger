//! 按领域拆分的 HTTP 路由 handlers（T97/T98：从 lib.rs 逐字搬迁）。

pub(crate) mod batch;
pub(crate) mod config;
pub(crate) mod cover;
pub(crate) mod covers;
pub(crate) mod fingerprint;
pub(crate) mod gaps;
pub(crate) mod infra;
pub(crate) mod jobs;
pub(crate) mod library;
pub(crate) mod locks;
pub(crate) mod misc;
pub(crate) mod nametag;
pub(crate) mod ops;
pub(crate) mod organize;
pub(crate) mod review;
pub(crate) mod scan;
pub(crate) mod scrape;
pub(crate) mod static_assets;
pub(crate) mod tracks;
pub(crate) mod watch;
