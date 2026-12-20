//! Windows desktop wallpaper window hosting (Progman/WorkerW embedding,
//! multi-monitor lifecycle, DPI handling, fullscreen/battery pause, and input forwarding).

#[cfg(windows)]
pub mod app_embed;
#[cfg(windows)]
pub mod embed;
#[cfg(windows)]
pub mod error;
#[cfg(windows)]
pub mod host;
#[cfg(windows)]
pub mod input;
#[cfg(target_os = "linux")]
pub mod linux_x11;
#[cfg(windows)]
pub mod monitor;
#[cfg(windows)]
pub mod pause;
#[cfg(windows)]
pub mod raii;
#[cfg(windows)]
pub mod tray;
#[cfg(windows)]
pub mod window;

#[cfg(windows)]
pub use app_embed::{AppWallpaperConfig, EmbeddedAppWallpaper, reparent_window_into_host};
#[cfg(windows)]
pub use embed::{
    DesktopEmbedTarget, DesktopHierarchySnapshot, EmbeddingMode, SurfaceCompositionHint,
    attach_window_to_desktop, inspect_desktop_hierarchy, list_top_level_shell_windows,
    probe_and_prepare_desktop, refresh_desktop_surface,
};
#[cfg(windows)]
pub use error::{DesktopHostError, Result};
#[cfg(windows)]
pub use host::{DesktopHost, DesktopHostConfig, HostFrameEvents};
#[cfg(windows)]
pub use input::{
    CursorSnapshot, poll_left_mouse_button, project_cursor_to_monitors, register_raw_mouse_input,
    sample_cursor_snapshot,
};
#[cfg(target_os = "linux")]
pub use linux_x11::{
    X11DesktopWindow, X11ProbeInfo, X11PumpResult, probe_x11, query_on_battery_linux,
};
#[cfg(windows)]
pub use monitor::{
    DEFAULT_DPI, MonitorInfo, MonitorTopologyDiff, PixelRect, enable_per_monitor_dpi_awareness,
    enumerate_monitors, map_screen_rect_to_parent,
};
#[cfg(windows)]
pub use pause::{
    AppPauseRule, AppRuleBehavior, FullscreenPauseScope, PausePolicy, PauseReason, PauseSignals,
    evaluate_app_rule_mute, evaluate_pause_states, query_battery_saver_active,
    query_on_battery_power, sample_live_pause_signals,
};
#[cfg(windows)]
pub use tray::{SystemTrayIcon, TrayCommand};
#[cfg(windows)]
pub use window::{EmbeddedWindowInspection, Synthetic24h2Host, WallpaperWindow};

/// Hints Windows to trim unused load-time heap pages from this process's working set
/// (via `SetProcessWorkingSetSizeEx(GetCurrentProcess(), usize::MAX, usize::MAX, 0)`).
///
/// Safe to call once after heavy one-time scene loading (`.pkg` parsing, image decoding,
/// shader compilation) has dropped its temporary buffers.
#[cfg(windows)]
pub fn trim_process_working_set() {
    use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    // SAFETY: `GetCurrentProcess()` returns a pseudo-handle valid for the calling process,
    // and passing `usize::MAX` for both min and max sizes is the documented Win32 signal
    // asking the OS memory manager to trim unused load-time pages from the working set.
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

/// Drops the calling worker process to `BELOW_NORMAL_PRIORITY_CLASS` once initial heavy
/// asset/shader loading has finished, so steady-state wallpaper rendering yields gracefully
/// to foreground games and `frame-ui` while initial switches still run at full CPU speed.
#[cfg(windows)]
pub fn lower_process_priority_below_normal() {
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, SetPriorityClass,
    };
    // SAFETY: `GetCurrentProcess()` returns a valid pseudo-handle for the current process.
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), BELOW_NORMAL_PRIORITY_CLASS);
    }
}

#[cfg(windows)]
fn collect_descendant_pids(root_pid: u32) -> Vec<u32> {
    use std::mem::size_of;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` takes a read-only process snapshot.
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    if snap.is_invalid() {
        return Vec::new();
    }

    let mut edges: Vec<(u32, u32)> = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: `snap` is a valid snapshot handle and `entry.dwSize` matches `PROCESSENTRY32W`.
    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            edges.push((entry.th32ParentProcessID, entry.th32ProcessID));
            // SAFETY: Continuing iteration over the same valid snapshot handle.
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }
    // SAFETY: Closing the snapshot handle acquired above.
    unsafe {
        let _ = CloseHandle(snap);
    }

    let mut descendants = Vec::new();
    let mut frontier = vec![root_pid];
    while let Some(parent) = frontier.pop() {
        for &(ppid, pid) in &edges {
            if ppid == parent && pid != root_pid && !descendants.contains(&pid) {
                descendants.push(pid);
                frontier.push(pid);
            }
        }
    }
    descendants
}

/// Trims unused working-set pages for the calling process **and** all descendant child processes
/// (such as WebView2's `msedgewebview2.exe` browser, renderer, and GPU sub-processes).
#[cfg(windows)]
pub fn trim_process_tree_working_sets() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, PROCESS_SET_QUOTA, SetProcessWorkingSetSize,
    };

    trim_process_working_set();
    // SAFETY: `GetCurrentProcessId()` is a pure read-only Win32 query.
    let self_pid = unsafe { GetCurrentProcessId() };
    for pid in collect_descendant_pids(self_pid) {
        // SAFETY: Requesting only `PROCESS_SET_QUOTA` for our own descendant process.
        if let Ok(handle) = unsafe { OpenProcess(PROCESS_SET_QUOTA, false, pid) }
            && !handle.is_invalid()
        {
            // SAFETY: `usize::MAX` min/max requests Windows to trim idle working-set pages.
            unsafe {
                let _ = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
                let _ = CloseHandle(handle);
            }
        }
    }
}

/// Trims unused working-set pages for the calling process and any direct `msedgewebview2.exe`
/// child sub-tree (without touching sibling non-WebView2 children such as `frame-tools.exe`).
#[cfg(windows)]
pub fn trim_webview_children_working_sets() {
    use std::mem::size_of;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcessId, OpenProcess, PROCESS_SET_QUOTA, SetProcessWorkingSetSize,
    };

    trim_process_working_set();
    // SAFETY: `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)` takes a read-only process snapshot.
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return;
    };
    if snap.is_invalid() {
        return;
    }

    let mut rows: Vec<(u32, u32, String)> = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: `snap` is valid and `entry.dwSize` matches `PROCESSENTRY32W`.
    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase();
            rows.push((entry.th32ParentProcessID, entry.th32ProcessID, name));
            // SAFETY: Continuing iteration over the same valid snapshot handle.
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }
    // SAFETY: Closing the snapshot handle acquired above.
    unsafe {
        let _ = CloseHandle(snap);
    }

    // SAFETY: `GetCurrentProcessId()` is a pure read-only Win32 query.
    let self_pid = unsafe { GetCurrentProcessId() };
    let mut frontier: Vec<u32> = rows
        .iter()
        .filter(|(ppid, pid, name)| {
            *ppid == self_pid && *pid != self_pid && name == "msedgewebview2.exe"
        })
        .map(|(_, pid, _)| *pid)
        .collect();
    let mut targets = frontier.clone();
    while let Some(parent) = frontier.pop() {
        for (ppid, pid, _) in &rows {
            if *ppid == parent && *pid != self_pid && !targets.contains(pid) {
                targets.push(*pid);
                frontier.push(*pid);
            }
        }
    }

    for pid in targets {
        // SAFETY: Requesting only `PROCESS_SET_QUOTA` for our own WebView2 sub-process.
        if let Ok(handle) = unsafe { OpenProcess(PROCESS_SET_QUOTA, false, pid) }
            && !handle.is_invalid()
        {
            // SAFETY: `usize::MAX` min/max requests Windows to trim idle working-set pages.
            unsafe {
                let _ = SetProcessWorkingSetSize(handle, usize::MAX, usize::MAX);
                let _ = CloseHandle(handle);
            }
        }
    }
}

/// Drops the calling process and all descendant child processes (e.g. `msedgewebview2.exe`)
/// to `BELOW_NORMAL_PRIORITY_CLASS` so background web wallpapers yield CPU to foreground apps.
#[cfg(windows)]
pub fn lower_process_tree_priority_below_normal() {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcessId, OpenProcess, PROCESS_SET_INFORMATION,
        SetPriorityClass,
    };

    lower_process_priority_below_normal();
    // SAFETY: `GetCurrentProcessId()` is a pure read-only Win32 query.
    let self_pid = unsafe { GetCurrentProcessId() };
    for pid in collect_descendant_pids(self_pid) {
        // SAFETY: Requesting only `PROCESS_SET_INFORMATION` for our own descendant process.
        if let Ok(handle) = unsafe { OpenProcess(PROCESS_SET_INFORMATION, false, pid) }
            && !handle.is_invalid()
        {
            // SAFETY: Lowering priority class of a descendant process owned by this session.
            unsafe {
                let _ = SetPriorityClass(handle, BELOW_NORMAL_PRIORITY_CLASS);
                let _ = CloseHandle(handle);
            }
        }
    }
}

/// Signals an existing named Win32 event (used by background wallpaper workers to notify
/// `WallpaperSupervisor` that frame 1 has presented so any retiring worker can exit with
/// zero blank-desktop gap).
#[cfg(windows)]
pub fn signal_named_event(name: &str) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{EVENT_MODIFY_STATE, OpenEventW, SetEvent};
    use windows::core::PCWSTR;

    if name.is_empty() {
        return;
    }
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `wide` is NUL-terminated UTF-16 valid across the `OpenEventW` call; if a valid
    // handle is returned we signal it and close it immediately before returning.
    unsafe {
        if let Ok(handle) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR::from_raw(wide.as_ptr())) {
            let _ = SetEvent(handle);
            let _ = CloseHandle(handle);
        }
    }
}

/// No-op process working-set hint on non-Windows platforms.
#[cfg(not(windows))]
pub fn trim_process_working_set() {}

/// No-op process priority hint on non-Windows platforms.
#[cfg(not(windows))]
pub fn lower_process_priority_below_normal() {}

/// No-op process-tree working-set hint on non-Windows platforms.
#[cfg(not(windows))]
pub fn trim_process_tree_working_sets() {}

/// No-op webview child working-set hint on non-Windows platforms.
#[cfg(not(windows))]
pub fn trim_webview_children_working_sets() {}

/// No-op process-tree priority hint on non-Windows platforms.
#[cfg(not(windows))]
pub fn lower_process_tree_priority_below_normal() {}

/// No-op named event signal on non-Windows platforms.
#[cfg(not(windows))]
pub fn signal_named_event(_name: &str) {}

/// Returns the crate identifier for smoke testing the workspace layout.
#[must_use]
pub const fn crate_name() -> &'static str {
    "frame-desktop-host"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_smoke_test() {
        assert_eq!(crate_name(), "frame-desktop-host");
    }
}
