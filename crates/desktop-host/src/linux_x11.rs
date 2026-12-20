//! Linux X11 desktop wallpaper window backend (LXQt / Openbox / EWMH-compliant WMs).
//!
//! Creates a borderless window tagged with `_NET_WM_WINDOW_TYPE_DESKTOP` and lowered
//! beneath desktop icons via `StackMode::BELOW`. Exposes its X11 window ID for `libmpv`
//! (`wid` embedding) or external X11 renderers.

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ConfigureWindowAux, ConnectionExt, CreateWindowAux, PropMode, StackMode, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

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

/// Borderless EWMH desktop wallpaper window backed by a pure-Rust `x11rb` connection.
pub struct X11DesktopWindow {
    conn: RustConnection,
    window: u32,
    wm_delete_window: u32,
    width: u16,
    height: u16,
}

impl X11DesktopWindow {
    /// Creates and maps a fullscreen desktop-layer X11 window spanning the primary screen.
    pub fn create_desktop_window() -> Result<Self, String> {
        let (conn, screen_num) =
            x11rb::connect(None).map_err(|e| format!("failed to connect to X11 display: {e}"))?;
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
                    | x11rb::protocol::xproto::EventMask::EXPOSURE,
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

        let wm_type = intern(&conn, b"_NET_WM_WINDOW_TYPE")?;
        let wm_type_desktop = intern(&conn, b"_NET_WM_WINDOW_TYPE_DESKTOP")?;
        conn.change_property32(
            PropMode::REPLACE,
            window,
            wm_type,
            AtomEnum::ATOM,
            &[wm_type_desktop],
        )
        .map_err(|e| format!("failed to set _NET_WM_WINDOW_TYPE: {e}"))?;

        let wm_state = intern(&conn, b"_NET_WM_STATE")?;
        let state_atoms = [
            intern(&conn, b"_NET_WM_STATE_BELOW")?,
            intern(&conn, b"_NET_WM_STATE_STICKY")?,
            intern(&conn, b"_NET_WM_STATE_SKIP_TASKBAR")?,
            intern(&conn, b"_NET_WM_STATE_SKIP_PAGER")?,
        ];
        conn.change_property32(
            PropMode::REPLACE,
            window,
            wm_state,
            AtomEnum::ATOM,
            &state_atoms,
        )
        .map_err(|e| format!("failed to set _NET_WM_STATE: {e}"))?;

        let wm_protocols = intern(&conn, b"WM_PROTOCOLS")?;
        let wm_delete_window = intern(&conn, b"WM_DELETE_WINDOW")?;
        conn.change_property32(
            PropMode::REPLACE,
            window,
            wm_protocols,
            AtomEnum::ATOM,
            &[wm_delete_window],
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
            window,
            wm_delete_window,
            width,
            height,
        })
    }

    /// Returns the X11 window ID (`Window` / XID).
    #[must_use]
    pub const fn window_id(&self) -> u32 {
        self.window
    }

    /// Returns the window width in pixels.
    #[must_use]
    pub const fn width(&self) -> u16 {
        self.width
    }

    /// Returns the window height in pixels.
    #[must_use]
    pub const fn height(&self) -> u16 {
        self.height
    }

    /// Drains pending X11 events without blocking. Returns `false` if close was requested.
    pub fn pump_events(&mut self) -> bool {
        while let Ok(Some(event)) = self.conn.poll_for_event() {
            match event {
                Event::ConfigureNotify(ev) if ev.window == self.window => {
                    self.width = ev.width;
                    self.height = ev.height;
                }
                Event::ClientMessage(ev) => {
                    let data = ev.data.as_data32();
                    if data[0] == self.wm_delete_window {
                        return false;
                    }
                }
                Event::DestroyNotify(ev) if ev.window == self.window => {
                    return false;
                }
                _ => {}
            }
        }
        true
    }
}

impl Drop for X11DesktopWindow {
    fn drop(&mut self) {
        let _ = self.conn.destroy_window(self.window);
        let _ = self.conn.flush();
    }
}

fn intern(conn: &RustConnection, name: &[u8]) -> Result<u32, String> {
    let cookie = conn
        .intern_atom(false, name)
        .map_err(|e| format!("intern_atom send failed: {e}"))?;
    let reply = cookie
        .reply()
        .map_err(|e| format!("intern_atom reply failed: {e}"))?;
    Ok(reply.atom)
}
