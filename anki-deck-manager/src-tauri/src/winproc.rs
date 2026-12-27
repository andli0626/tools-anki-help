//! Windows 下启动控制台子进程时隐藏黑色终端窗口。
//!
//! AnkiHub 以 GUI 子系统（`windows_subsystem = "windows"`）运行。若直接 `Command::new("tasklist")`
//! `taskkill` / `powershell` / Anki 自带 `python.exe` 等控制台程序而不带 `CREATE_NO_WINDOW`，
//! Windows 会为每个子进程新建一个可见的控制台窗口；轮询 Anki 进程、刷新同步服务概览时
//! 这些黑框会反复闪现。统一通过本模块构造/修饰 Command 以加上隐藏标志。

/// 给 `Command` 加上「不创建控制台窗口」标志（Windows 的 `CREATE_NO_WINDOW`）；非 Windows 平台无操作。
pub fn hide_console(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}