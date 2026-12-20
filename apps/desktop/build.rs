//! 为 Windows 桌面入口显式设置 8 MiB 主线程栈保留空间。
//!
//! MSVC 默认仅保留 1 MiB 栈，而 macOS / Linux 默认均为 8 MiB；
//! 调试构建下 GPUI 深度元素树（含固定列 `DataTable` 与浮层菜单）布局递归易触发栈溢出。

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    match target_env.as_str() {
        "msvc" => println!("cargo:rustc-link-arg=/STACK:8388608"),
        "gnu" => println!("cargo:rustc-link-arg=-Wl,--stack,8388608"),
        _ => {}
    }
}
