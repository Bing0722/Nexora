#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() -> std::io::Result<()> {
    let storage = nexora_storage::Portable::beside_executable()?;
    let root = storage.root().to_path_buf();
    nexora_core::cleanup_stale_updates(&root);
    let (commands, events, worker) = nexora_core::start(storage)?;
    let (updates, update_events, update_worker) =
        nexora_core::start_updates(root.join("updates"), env!("CARGO_PKG_VERSION"))?;
    nexora_ui::run(commands, events, updates, update_events);
    // 主循环结束后先等待配置保存队列排空，再退出更新线程并按需拉起外部替换脚本。
    worker
        .shutdown()
        .map_err(|_| std::io::Error::other("IO worker stopped"))?;
    let _ = update_worker.shutdown_and_apply()?;
    Ok(())
}
