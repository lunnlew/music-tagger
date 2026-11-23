//! 自动更新（走 GitHub Releases）。
//!
//! - 清单地址：`https://github.com/lunnlew/music-tagger/releases/latest/download/latest.json`
//!   （由 CI 的 tauri-action 产出并挂到 Release 上）
//! - 校验：minisign 签名，公钥写在 `tauri.conf.json` 的 `plugins.updater.pubkey`
//! - 私钥只存在 GitHub Actions secret `TAURI_SIGNING_PRIVATE_KEY`，不进仓库

use mt_core::{describe_update_error, version_is_newer};
use serde::Serialize;
use tauri_plugin_updater::UpdaterExt;

/// 给前端的更新信息。
#[derive(Debug, Serialize)]
pub struct UpdateInfo {
    pub version: String,
    pub current_version: String,
    pub date: Option<String>,
    pub notes: Option<String>,
}

/// 检查是否有新版本。没有新版本返回 None。
#[tauri::command]
pub async fn check_update(app: tauri::AppHandle) -> Result<Option<UpdateInfo>, String> {
    let current_version = app.package_info().version.to_string();
    let updater = app.updater().map_err(|e| e.to_string())?;
    let update = updater
        .check()
        .await
        .map_err(|e| describe_update_error(&e.to_string()))?;
    let Some(update) = update else {
        return Ok(None);
    };
    // 插件在部分平台会返回「同版本」的更新；这里再挡一次
    if !version_is_newer(&update.version, &current_version) {
        return Ok(None);
    }
    Ok(Some(UpdateInfo {
        version: update.version.clone(),
        current_version,
        date: update.date.map(|d| d.to_string()),
        notes: update.body.clone(),
    }))
}

/// 下载并安装更新，然后重启应用。
#[tauri::command]
pub async fn install_update(app: tauri::AppHandle) -> Result<(), String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    let update = updater
        .check()
        .await
        .map_err(|e| describe_update_error(&e.to_string()))?
        .ok_or_else(|| "没有可安装的更新".to_string())?;
    // 下载进度/完成回调先留空：界面只显示「正在更新…」
    update
        .download_and_install(|_chunk, _total| {}, || {})
        .await
        .map_err(|e| e.to_string())?;
    // 装完重启：Tauri 2 核心里就有 AppHandle::restart()（不需要 process 插件）
    app.restart();
}
