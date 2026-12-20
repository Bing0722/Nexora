//! 桌面端单实例守护与已有窗口前置激活。
//!
//! Windows 使用命名互斥体（`Local\Nexora.SingleInstance`），确保同一用户会话内只运行一个实例；
//! 若检测到已有实例，则尝试恢复并前置现有 `"Nexora"` 主窗口后正常退出。
//! 全部 `unsafe` Win32 FFI 调用均严格收口于本模块。

use std::io;

/// 默认单实例命名互斥体名称（作用域限定在当前登录用户会话）。
pub const DEFAULT_MUTEX_NAME: &str = "Local\\Nexora.SingleInstance";
/// 用于查找并激活既有实例主窗口的窗口标题。
pub const MAIN_WINDOW_TITLE: &str = "Nexora";

/// 尝试获取单实例锁的结果。
pub enum AcquireOutcome {
    /// 当前进程成功获得单实例所有权。
    Acquired(SingleInstanceGuard),
    /// 同一会话内已有实例正在运行。
    AlreadyRunning,
}

/// 持有单实例锁所有权的 RAII 守卫；`Drop` 时自动释放底层句柄。
pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: *mut std::ffi::c_void,
    #[cfg(not(windows))]
    name: String,
}

// SAFETY: Windows 内核互斥体句柄仅在 AcquireOutcome 中移交并在 Drop 时调用 CloseHandle 关闭，
// 不对外暴露原始指针，跨线程转移所有权安全。
#[cfg(windows)]
unsafe impl Send for SingleInstanceGuard {}

/// 使用默认名称获取桌面端单实例锁。
pub fn acquire_default() -> io::Result<AcquireOutcome> {
    SingleInstanceGuard::acquire_named(DEFAULT_MUTEX_NAME)
}

#[cfg(windows)]
mod win32 {
    use std::ffi::c_void;

    pub const ERROR_ALREADY_EXISTS: u32 = 183;
    pub const SW_RESTORE: i32 = 9;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        pub fn CreateMutexW(
            lp_mutex_attributes: *mut c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        pub fn GetLastError() -> u32;
        pub fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> *mut c_void;
        pub fn IsIconic(h_wnd: *mut c_void) -> i32;
        pub fn ShowWindow(h_wnd: *mut c_void, n_cmd_show: i32) -> i32;
        pub fn SetForegroundWindow(h_wnd: *mut c_void) -> i32;
    }

    pub fn to_wide_null(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

#[cfg(windows)]
impl SingleInstanceGuard {
    /// 获取指定名称的 Windows 会话级命名互斥体。
    ///
    /// 若系统已存在同名互斥体，会立即关闭重复句柄并返回 [`AcquireOutcome::AlreadyRunning`]。
    pub fn acquire_named(name: &str) -> io::Result<AcquireOutcome> {
        let wide = win32::to_wide_null(name);
        // SAFETY: `wide` 为以 NUL 结尾的有效 UTF-16 切片，且在调用期间保持存活；
        // 安全属性指针传空使用进程默认安全描述符。
        let handle = unsafe { win32::CreateMutexW(std::ptr::null_mut(), 0, wide.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: 紧随 CreateMutexW 读取当前线程最后错误码，无中间 Win32 调用干扰。
        let err = unsafe { win32::GetLastError() };
        if err == win32::ERROR_ALREADY_EXISTS {
            // SAFETY: `handle` 为刚由 CreateMutexW 返回的非空有效内核句柄，仅关闭一次。
            unsafe {
                win32::CloseHandle(handle);
            }
            return Ok(AcquireOutcome::AlreadyRunning);
        }
        Ok(AcquireOutcome::Acquired(Self { handle }))
    }
}

#[cfg(windows)]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` 由 CreateMutexW 创建且在此之后不会再次使用或关闭。
            unsafe {
                win32::CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

/// 尝试查找既有实例的主窗口，若最小化则还原并前置显示。
#[cfg(windows)]
pub fn activate_existing_window(title: &str) {
    let wide = win32::to_wide_null(title);
    // SAFETY: `wide` 为 NUL 结尾的有效 UTF-16 字符串；类名传空按窗口标题匹配。
    let hwnd = unsafe { win32::FindWindowW(std::ptr::null(), wide.as_ptr()) };
    if hwnd.is_null() {
        return;
    }
    // SAFETY: `hwnd` 为 FindWindowW 返回的非空窗口句柄；即使目标窗口刚关闭，
    // 这些 user32 调用也仅返回 0 而不会引发未定义行为。
    unsafe {
        if win32::IsIconic(hwnd) != 0 {
            win32::ShowWindow(hwnd, win32::SW_RESTORE);
        }
        win32::SetForegroundWindow(hwnd);
    }
}

#[cfg(not(windows))]
static FALLBACK_LOCKS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashSet::new()));

#[cfg(not(windows))]
impl SingleInstanceGuard {
    /// 非 Windows 平台占位实现（进程内互斥集合，便于跨平台编译与单元测试）。
    pub fn acquire_named(name: &str) -> io::Result<AcquireOutcome> {
        let mut guard = FALLBACK_LOCKS
            .lock()
            .map_err(|_| io::Error::other("single-instance lock poisoned"))?;
        if guard.insert(name.to_owned()) {
            Ok(AcquireOutcome::Acquired(Self {
                name: name.to_owned(),
            }))
        } else {
            Ok(AcquireOutcome::AlreadyRunning)
        }
    }
}

#[cfg(not(windows))]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = FALLBACK_LOCKS.lock() {
            guard.remove(&self.name);
        }
    }
}

#[cfg(not(windows))]
pub fn activate_existing_window(_title: &str) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_with_same_name_reports_already_running_until_dropped() {
        let name = format!("Local\\Nexora.Test.SingleInstance.{}", std::process::id());
        let first = match SingleInstanceGuard::acquire_named(&name).expect("首次加锁应成功")
        {
            AcquireOutcome::Acquired(guard) => guard,
            AcquireOutcome::AlreadyRunning => panic!("首次加锁不应报告已运行"),
        };

        let second = SingleInstanceGuard::acquire_named(&name).expect("二次探测不应报错");
        assert!(matches!(second, AcquireOutcome::AlreadyRunning));

        drop(first);

        let third = SingleInstanceGuard::acquire_named(&name).expect("释放后再次加锁应成功");
        assert!(matches!(third, AcquireOutcome::Acquired(_)));
    }
}
