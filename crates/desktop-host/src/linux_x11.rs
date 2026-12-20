//! Linux X11 desktop wallpaper window backend (LXQt / Openbox / EWMH-compliant WMs).
//!
//! Creates a borderless window tagged with `_NET_WM_WINDOW_TYPE_DESKTOP` and lowered
//! beneath desktop icons via `StackMode::BELOW`. Provides cached-atom EWMH queries for
//! automatic pause when a fullscreen or maximized application is active.

use std::fs;
use std::num::NonZeroU32;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU16, Ordering};

use raw_window_handle::{
    DisplayHandle, HandleError, HasDisplayHandle, HasWindowHandle, RawDisplayHandle,
    RawWindowHandle, WindowHandle, XcbDisplayHandle, XcbWindowHandle,
};
use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ButtonIndex, ConfigureWindowAux, ConnectionExt, CreateWindowAux, EventMask, GrabMode,
    ModMask, PropMode, StackMode, WindowClass,
};
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;

/// Minimal X11 screen snapshot returned by [`probe_x11`].
#[derive(Debug, Clone)]
pub struct X11ProbeInfo {
    /// X11 screen index.
    pub screen_num: usize,
    /// Root window XID.
    pub root_window: u32,
    /// Full screen width in pixels.
    pub width: u16,
    /// Full screen height in pixels.
    pub height: u16,
}

/// Connects to the active X11 display and returns basic screen geometry.
pub fn probe_x11() -> Result<X11ProbeInfo, String> {
    let (conn, screen_num) =
        x11rb::connect(None).map_err(|e| format!("failed to connect to X11 display: {e}"))?;
    let screen = &conn.setup().roots[screen_num];
    Ok(X11ProbeInfo {
        screen_num,
        root_window: screen.root,
        width: screen.width_in_pixels,
        height: screen.height_in_pixels,
    })
}

/// Checks Linux sysfs power supplies and returns `true` when running on battery power.
#[must_use]
pub fn query_on_battery_linux() -> bool {
    let Ok(entries) = fs::read_dir(Path::new("/sys/class/power_supply")) else {
        return false;
    };
    let mut saw_battery = false;
    let mut discharging = false;
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(kind) = fs::read_to_string(dir.join("type")) else {
            continue;
        };
        if kind.trim().eq_ignore_ascii_case("Mains")
            && let Ok(online) = fs::read_to_string(dir.join("online"))
            && online.trim() == "1"
        {
            return false;
        }
        if kind.trim().eq_ignore_ascii_case("Battery") {
            saw_battery = true;
            if let Ok(status) = fs::read_to_string(dir.join("status"))
                && status.trim().eq_ignore_ascii_case("Discharging")
            {
                discharging = true;
            }
        }
    }
    saw_battery && discharging
}

struct CachedAtoms {
    wm_type: u32,
    wm_type_desktop: u32,
    wm_state: u32,
    wm_state_fullscreen: u32,
    wm_state_max_vert: u32,
    wm_state_max_horiz: u32,
    active_window: u32,
    wm_delete_window: u32,
}

/// Result of draining pending X11 events.
#[derive(Debug, Clone, Copy)]
pub struct X11PumpResult {
    /// `false` if window close or destruction was requested.
    pub keep_running: bool,
    /// Root `(x, y)` coordinates if a right-click (`Button3`) was detected.
    pub right_click: Option<(i16, i16)>,
}

/// Borderless EWMH desktop wallpaper window backed by `x11rb` XCB connection.
///
/// Implements [`HasWindowHandle`] and [`HasDisplayHandle`] so `wgpu` can create a
/// Vulkan `VK_KHR_xcb_surface` directly on this window.
pub struct X11DesktopWindow {
    conn: XCBConnection,
    screen_num: i32,
    root: u32,
    window: u32,
    atoms: CachedAtoms,
    width: AtomicU16,
    height: AtomicU16,
}

impl X11DesktopWindow {
    /// Creates and maps a fullscreen desktop-layer X11 window spanning the primary screen.
    pub fn create_desktop_window() -> Result<Self, String> {
        let (conn, screen_num) = XCBConnection::connect(None)
            .map_err(|e| format!("failed to connect to X11 display via XCB: {e}"))?;
        let screen = &conn.setup().roots[screen_num];
        let root = screen.root;
        let width = screen.width_in_pixels;
        let height = screen.height_in_pixels;

        let window = conn
            .generate_id()
            .map_err(|e| format!("failed to allocate X11 window id: {e}"))?;

        let aux = CreateWindowAux::new()
            .background_pixel(screen.black_pixel)
            .border_pixel(screen.black_pixel)
            .event_mask(
                x11rb::protocol::xproto::EventMask::STRUCTURE_NOTIFY
                    | x11rb::protocol::xproto::EventMask::EXPOSURE
                    | x11rb::protocol::xproto::EventMask::BUTTON_PRESS,
            );

        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            width,
            height,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &aux,
        )
        .map_err(|e| format!("failed to create X11 desktop window: {e}"))?;

        let atoms = CachedAtoms {
            wm_type: intern(&conn, b"_NET_WM_WINDOW_TYPE")?,
            wm_type_desktop: intern(&conn, b"_NET_WM_WINDOW_TYPE_DESKTOP")?,
            wm_state: intern(&conn, b"_NET_WM_STATE")?,
            wm_state_fullscreen: intern(&conn, b"_NET_WM_STATE_FULLSCREEN")?,
            wm_state_max_vert: intern(&conn, b"_NET_WM_STATE_MAXIMIZED_VERT")?,
            wm_state_max_horiz: intern(&conn, b"_NET_WM_STATE_MAXIMIZED_HORZ")?,
            active_window: intern(&conn, b"_NET_ACTIVE_WINDOW")?,
            wm_delete_window: intern(&conn, b"WM_DELETE_WINDOW")?,
        };

        conn.change_property32(
            PropMode::REPLACE,
            window,
            atoms.wm_type,
            AtomEnum::ATOM,
            &[atoms.wm_type_desktop],
        )
        .map_err(|e| format!("failed to set _NET_WM_WINDOW_TYPE: {e}"))?;

        let state_atoms = [
            intern(&conn, b"_NET_WM_STATE_BELOW")?,
            intern(&conn, b"_NET_WM_STATE_STICKY")?,
            intern(&conn, b"_NET_WM_STATE_SKIP_TASKBAR")?,
            intern(&conn, b"_NET_WM_STATE_SKIP_PAGER")?,
        ];
        conn.change_property32(
            PropMode::REPLACE,
            window,
            atoms.wm_state,
            AtomEnum::ATOM,
            &state_atoms,
        )
        .map_err(|e| format!("failed to set _NET_WM_STATE: {e}"))?;

        let wm_protocols = intern(&conn, b"WM_PROTOCOLS")?;
        conn.change_property32(
            PropMode::REPLACE,
            window,
            wm_protocols,
            AtomEnum::ATOM,
            &[atoms.wm_delete_window],
        )
        .map_err(|e| format!("failed to set WM_PROTOCOLS: {e}"))?;

        conn.change_property8(
            PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            b"frame-rust wallpaper",
        )
        .map_err(|e| format!("failed to set WM_NAME: {e}"))?;

        conn.map_window(window)
            .map_err(|e| format!("failed to map X11 desktop window: {e}"))?;

        conn.configure_window(
            window,
            &ConfigureWindowAux::new().stack_mode(StackMode::BELOW),
        )
        .map_err(|e| format!("failed to lower X11 desktop window: {e}"))?;

        // Passive grab on Button3 catches right-clicks even inside libmpv's child subwindow,
        // without affecting any window stacked above the wallpaper (apps or icon tiles).
        let _ = conn.grab_button(
            false,
            window,
            EventMask::BUTTON_PRESS,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            x11rb::NONE,
            x11rb::NONE,
            ButtonIndex::M3,
            ModMask::ANY,
        );

        conn.flush()
            .map_err(|e| format!("failed to flush X11 requests: {e}"))?;

        tracing::info!(
            window,
            width,
            height,
            "created X11 desktop wallpaper window"
        );
        Ok(Self {
            conn,
            screen_num: screen_num as i32,
            root,
            window,
            atoms,
            width: AtomicU16::new(width),
            height: AtomicU16::new(height),
        })
    }

    /// Returns the X11 window ID (`Window` / XID).
    #[must_use]
    pub const fn window_id(&self) -> u32 {
        self.window
    }

    /// Returns the window width in pixels.
    #[must_use]
    pub fn width(&self) -> u16 {
        self.width.load(Ordering::Relaxed)
    }

    /// Returns the window height in pixels.
    #[must_use]
    pub fn height(&self) -> u16 {
        self.height.load(Ordering::Relaxed)
    }

    /// Returns normalized cursor coordinates in `[-1.0, 1.0]` for Live2D eye/head tracking.
    #[must_use]
    pub fn query_pointer_norm(&self) -> Option<(f32, f32)> {
        let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        let w = f32::from(self.width.load(Ordering::Relaxed).max(1));
        let h = f32::from(self.height.load(Ordering::Relaxed).max(1));
        let nx = (f32::from(reply.root_x) / w * 2.0 - 1.0).clamp(-1.0, 1.0);
        let ny = (1.0 - f32::from(reply.root_y) / h * 2.0).clamp(-1.0, 1.0);
        Some((nx, ny))
    }

    /// Returns `true` when the currently focused X11 window is fullscreen or maximized
    /// (excluding our own window and desktop-layer windows).
    pub fn is_active_window_occluding(&self) -> bool {
        let Some(active) = self.read_u32_property(self.root, self.atoms.active_window) else {
            return false;
        };
        if active == 0 || active == self.root || active == self.window {
            return false;
        }
        if let Some(types) = self.read_u32_list_property(active, self.atoms.wm_type)
            && types.contains(&self.atoms.wm_type_desktop)
        {
            return false;
        }
        let Some(states) = self.read_u32_list_property(active, self.atoms.wm_state) else {
            return false;
        };
        let fullscreen = states.contains(&self.atoms.wm_state_fullscreen);
        let maximized = states.contains(&self.atoms.wm_state_max_vert)
            && states.contains(&self.atoms.wm_state_max_horiz);
        fullscreen || maximized
    }

    /// Drains pending X11 events without blocking. Returns `false` if close was requested.
    pub fn pump_events(&self) -> bool {
        self.pump_events_ex().keep_running
    }

    /// Drains pending X11 events without blocking, returning close and right-click events.
    pub fn pump_events_ex(&self) -> X11PumpResult {
        let mut keep_running = true;
        let mut right_click = None;
        while let Ok(Some(event)) = self.conn.poll_for_event() {
            match event {
                Event::ConfigureNotify(ev) if ev.window == self.window => {
                    self.width.store(ev.width, Ordering::Relaxed);
                    self.height.store(ev.height, Ordering::Relaxed);
                }
                Event::ButtonPress(ev) if ev.detail == 3 => {
                    right_click = Some((ev.root_x, ev.root_y));
                }
                Event::ClientMessage(ev) => {
                    let data = ev.data.as_data32();
                    if data[0] == self.atoms.wm_delete_window {
                        keep_running = false;
                    }
                }
                Event::DestroyNotify(ev) if ev.window == self.window => {
                    keep_running = false;
                }
                _ => {}
            }
        }
        X11PumpResult {
            keep_running,
            right_click,
        }
    }

    fn read_u32_property(&self, window: u32, property: u32) -> Option<u32> {
        let reply = self
            .conn
            .get_property(false, window, property, AtomEnum::WINDOW, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        reply.value32()?.next()
    }

    fn read_u32_list_property(&self, window: u32, property: u32) -> Option<Vec<u32>> {
        let reply = self
            .conn
            .get_property(false, window, property, AtomEnum::ATOM, 0, 32)
            .ok()?
            .reply()
            .ok()?;
        Some(reply.value32()?.collect())
    }
}

impl HasWindowHandle for X11DesktopWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let win_id = NonZeroU32::new(self.window).ok_or(HandleError::Unavailable)?;
        let handle = XcbWindowHandle::new(win_id);
        // SAFETY: `self.window` stays alive for the lifetime of `&self`.
        Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Xcb(handle)) })
    }
}

impl HasDisplayHandle for X11DesktopWindow {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        let raw = NonNull::new(self.conn.get_raw_xcb_connection());
        let handle = XcbDisplayHandle::new(raw, self.screen_num);
        // SAFETY: `self.conn` stays alive and connected for the lifetime of `&self`.
        Ok(unsafe { DisplayHandle::borrow_raw(RawDisplayHandle::Xcb(handle)) })
    }
}

impl Drop for X11DesktopWindow {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.window);
        let _ = self.conn.flush();
    }
}

fn intern(conn: &XCBConnection, name: &[u8]) -> Result<u32, String> {
    let cookie = conn
        .intern_atom(false, name)
        .map_err(|e| format!("intern_atom send failed: {e}"))?;
    let reply = cookie
        .reply()
        .map_err(|e| format!("intern_atom reply failed: {e}"))?;
    Ok(reply.atom)
}
