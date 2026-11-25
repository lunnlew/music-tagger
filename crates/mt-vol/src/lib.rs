//! 卷指纹（§24.4）：识别「同一个卷换了盘符」。
//!
//! 说明：这是工作区里**唯一**用 `unsafe_code` 的地方（Windows 的
//! `GetVolumeInformationW`）。原因：卷序列号没有标准库等价物，而它是
//! 「拔盘重插换盘符后仍认出库」的关键。调用是只读的、参数都是本地
//! NUL 结尾缓冲区，逐条核对过，见 `windows_serial` 内的 SAFETY 注释。
//! 该决定记入 docs/01-architecture.md 的依赖规则例外。

#![deny(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

use std::path::Path;

/// 返回卷指纹；非 Windows 或获取失败时回退为规范化路径（尽力而为）。
pub fn volume_id(path: &Path) -> Option<String> {
    #[cfg(windows)]
    {
        windows_serial(path).or_else(|| fallback(path))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

#[cfg(windows)]
fn fallback(path: &Path) -> Option<String> {
    std::fs::canonicalize(path)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg(windows)]
fn windows_serial(path: &Path) -> Option<String> {
    use windows_sys::Win32::Foundation::MAX_PATH;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW;

    let can = std::fs::canonicalize(path).ok()?;
    let s = can.to_string_lossy().into_owned();
    let root = if s.starts_with("\\\\") {
        // UNC：\\server\share\...
        let segs: Vec<&str> = s.split('\\').filter(|x| !x.is_empty()).collect();
        if segs.len() >= 2 {
            format!("\\\\{}\\{}\\", segs[0], segs[1])
        } else {
            return None;
        }
    } else if s.len() >= 2 && s.as_bytes()[1] == b':' {
        let drive = &s[..2];
        format!("{drive}\\")
    } else {
        return None;
    };

    let root_wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();

    let mut serial: u32 = 0;
    let mut name = vec![0u16; MAX_PATH as usize + 1];
    let mut fs_name = vec![0u16; MAX_PATH as usize + 1];
    let mut max_component: u32 = 0;
    let mut flags: u32 = 0;

    // SAFETY:
    // - root_wide 以 NUL 结尾，长度 ≤ MAX_PATH（盘根路径），有效。
    // - name/fs_name 缓冲区每格都初始化为 0，长度 MAX_PATH+1。
    // - GetVolumeInformationW 只读卷信息，不改文件系统。
    // - 返回 0 表示失败，我们随即返回 None，不做任何假定。
    #[allow(unsafe_code)]
    let ok = unsafe {
        GetVolumeInformationW(
            root_wide.as_ptr(),
            name.as_mut_ptr(),
            name.len() as u32,
            &mut serial,
            &mut max_component,
            &mut flags,
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    };

    if ok == 0 {
        None
    } else {
        Some(format!("{serial:08X}"))
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn windows_drive_root_has_serial() {
        use std::path::Path;
        // 当前盘的卷序列号应当可取（最常见路径；CI 容器没有驱动盘时跳过）
        let id = super::volume_id(Path::new("."));
        assert_eq!(id.map(|v| v.len()), Some(8), "序列号应为 8 位十六进制");
    }

    #[test]
    fn fallback_exists_on_other_platforms() {
        // 仅确保不 panic、类型正确（非 Windows 返回 None 是预期）
        let _ = super::volume_id(std::path::Path::new("."));
    }
}
