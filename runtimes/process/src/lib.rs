//! 基于标准管道（`stdin`/`stdout`/`stderr`）的独立子进程运行时适配器。

mod adapter;
mod client;

pub use adapter::{ProcessRuntime, ProcessSession};
pub use client::ProcessHostClient;

#[cfg(test)]
mod tests {
    use super::*;
    use nexora_runtime::{LaunchSpec, PluginRuntime, RuntimeError};

    #[test]
    fn process_runtime_rejects_missing_executable_without_spawning() {
        let spec = LaunchSpec::new("nexora.sample", "s-missing", "definitely-not-here-xyz.exe");
        let err = ProcessSession::spawn(spec).err();
        assert!(matches!(err, Some(RuntimeError::InvalidLaunchSpec(_))));
        let _ = ProcessRuntime;
        let _ = <ProcessRuntime as PluginRuntime>::spawn;
    }
}
