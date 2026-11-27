//! Windows 下启动外部命令时隐藏控制台窗口。
//!
//! 桌面版是 GUI 程序：直接 `Command::new("fpcalc").output()` 会为子进程
//! 创建可见控制台，指纹/刮削 worker 每首歌都弹一个一闪而过的黑框。
//! 这里统一设置 `CREATE_NO_WINDOW`；非 Windows 平台原样返回 Command。

use std::ffi::OsStr;
use std::process::Command;

#[cfg(windows)]
pub fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new(program);
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

#[cfg(not(windows))]
pub fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    Command::new(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_command_builds_command() {
        // Windows 上是否真的隐藏窗口只能靠安装版人工验证；
        // 这里只保证 helper 可构造命令且不改动参数行为。
        let cmd = hidden_command(if cfg!(windows) { "cmd.exe" } else { "true" });
        assert!(!format!("{cmd:?}").is_empty());
    }
}
