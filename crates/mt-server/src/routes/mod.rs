//! 按领域拆分的 HTTP 路由 handlers（T97/T98：从 lib.rs 逐字搬迁）。

pub(crate) mod config;
pub(crate) mod jobs;
pub(crate) mod library;
pub(crate) mod scrape;
pub(crate) mod tracks;
