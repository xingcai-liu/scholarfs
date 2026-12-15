use std::path::Path;

pub mod detail;
mod settings;
pub mod sidebar;
pub mod table;

/// 调用系统默认程序打开文件或文件夹
pub(crate) fn open_path(path: &Path) {
    #[cfg(target_os = "windows")]
    let spawned = std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(path)
        .spawn();
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let spawned = std::process::Command::new("xdg-open").arg(path).spawn();

    if let Err(err) = spawned {
        eprintln!("打开路径失败: {err}");
    }
}
