#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() -> std::io::Result<()> {
    let storage = nexora_storage::Portable::beside_executable()?;
    let (commands, events, worker) = nexora_core::start(storage)?;
    nexora_ui::run(commands, events);
    // 主循环结束后等待队列排空，避免最后一次保存丢失。
    worker
        .shutdown()
        .map_err(|_| std::io::Error::other("IO worker stopped"))
}
