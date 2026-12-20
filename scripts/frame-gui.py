#!/usr/bin/env python3
"""Lightweight GTK3 manager, system tray, and desktop-icon overlay for frame-rust (Linux X11)."""

from __future__ import annotations

import configparser
import json
import os
import shlex
import signal
import subprocess
import sys
import threading
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Optional

import cairo
import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
gi.require_version("GdkPixbuf", "2.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk, Pango  # noqa: E402

CONFIG_DIR = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "frame-rust"
CONFIG_FILE = CONFIG_DIR / "gui-settings.json"
POSITIONS_FILE = CONFIG_DIR / "icon-positions.json"
AUTOSTART_FILE = (
    Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config"))
    / "autostart"
    / "frame-rust.desktop"
)
DEFAULT_BIN = Path.home() / "frame-rust" / "dist" / "frame-tools"
DESKTOP_DIR = Path.home() / "Desktop"


@dataclass
class GuiSettings:
    video_path: str = ""
    scale: str = "fill"
    backend: str = "auto"
    muted: bool = True
    loop: bool = True
    auto_pause: bool = True
    pause_on_battery: bool = True
    show_icons: bool = True
    show_stats: bool = False
    manage_pcmanfm: bool = True
    frame_tools_bin: str = str(DEFAULT_BIN)

    @classmethod
    def load(cls) -> "GuiSettings":
        if not CONFIG_FILE.is_file():
            return cls()
        try:
            raw = json.loads(CONFIG_FILE.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return cls()
        valid = set(cls.__dataclass_fields__)
        return cls(**{k: v for k, v in raw.items() if k in valid})

    def save(self) -> None:
        CONFIG_DIR.mkdir(parents=True, exist_ok=True)
        tmp = CONFIG_FILE.with_suffix(".json.tmp")
        tmp.write_text(json.dumps(asdict(self), indent=2) + "\n", encoding="utf-8")
        tmp.replace(CONFIG_FILE)


@dataclass
class DesktopEntry:
    label: str
    icon_name: str
    exec_cmd: Optional[str] = None
    open_path: Optional[Path] = None


def which(name: str) -> Optional[str]:
    for base in os.environ.get("PATH", "").split(os.pathsep):
        cand = Path(base) / name
        if cand.is_file() and os.access(cand, os.X_OK):
            return str(cand)
    return None


def parse_desktop_file(path: Path) -> DesktopEntry:
    parser = configparser.ConfigParser(interpolation=None)
    try:
        parser.read(path, encoding="utf-8")
        section = parser["Desktop Entry"]
        name = section.get("Name", path.stem)
        icon = section.get("Icon", "application-x-executable")
        exec_line = section.get("Exec", "").strip()
        if exec_line:
            parts = [tok for tok in shlex.split(exec_line) if not tok.startswith("%")]
            exec_clean = shlex.join(parts) if parts else None
        else:
            exec_clean = None
        return DesktopEntry(label=name, icon_name=icon, exec_cmd=exec_clean, open_path=path)
    except Exception:
        return DesktopEntry(label=path.stem, icon_name="text-x-generic", open_path=path)


def collect_desktop_entries() -> list[DesktopEntry]:
    desktop_items: list[DesktopEntry] = []
    if DESKTOP_DIR.is_dir():
        for item in sorted(DESKTOP_DIR.iterdir(), key=lambda p: p.name.lower()):
            if item.name.startswith("."):
                continue
            if item.suffix.lower() == ".desktop" and item.is_file():
                desktop_items.append(parse_desktop_file(item))
            elif item.is_dir():
                desktop_items.append(DesktopEntry(label=item.name, icon_name="folder", open_path=item))
            else:
                desktop_items.append(
                    DesktopEntry(label=item.name, icon_name="text-x-generic", open_path=item)
                )

    lower_labels = {e.label.lower() for e in desktop_items}
    defaults: list[DesktopEntry] = []
    if not any(lbl == "home" or lbl.startswith("home ") for lbl in lower_labels):
        defaults.append(DesktopEntry(label="Home", icon_name="user-home", open_path=Path.home()))
    if not any(lbl == "trash" or lbl.startswith("trash ") or lbl.startswith("trash (") for lbl in lower_labels):
        defaults.append(DesktopEntry(label="Trash", icon_name="user-trash", open_path=None))

    return defaults + desktop_items


def build_icon_widget(icon_name: str, size: int = 36) -> Gtk.Image:
    raw = icon_name.strip()
    if raw.startswith("file://"):
        raw = raw[7:]

    candidates: list[Path] = []
    if raw:
        p = Path(raw).expanduser()
        if p.is_absolute():
            candidates.append(p)
        else:
            # Check pixmaps and user icon dirs for non-themed icon filenames.
            for base in (
                Path.home() / ".local/share/icons",
                Path.home() / ".local/share/pixmaps",
                Path("/usr/share/pixmaps"),
                Path("/usr/share/icons/hicolor/256x256/apps"),
                Path("/usr/share/icons/hicolor/128x128/apps"),
                Path("/usr/share/icons/hicolor/scalable/apps"),
            ):
                candidates.append(base / raw)
                if not p.suffix:
                    for ext in (".png", ".svg", ".ico", ".jpg", ".xpm"):
                        candidates.append(base / f"{raw}{ext}")

    for cand in candidates:
        if cand.is_file():
            try:
                pix = GdkPixbuf.Pixbuf.new_from_file_at_scale(str(cand), size, size, True)
                return Gtk.Image.new_from_pixbuf(pix)
            except Exception:
                continue

    theme = Gtk.IconTheme.get_default()
    if theme is not None and raw and theme.has_icon(raw):
        img = Gtk.Image.new_from_icon_name(raw, Gtk.IconSize.DIALOG)
        img.set_pixel_size(size)
        return img

    img = Gtk.Image.new_from_icon_name("application-x-executable", Gtk.IconSize.DIALOG)
    img.set_pixel_size(size)
    return img


def launch_entry(entry: DesktopEntry) -> None:
    if entry.label == "Trash" and entry.open_path is None:
        subprocess.Popen(["xdg-open", "trash:///"], start_new_session=True)
        return
    if entry.exec_cmd:
        subprocess.Popen(shlex.split(entry.exec_cmd), start_new_session=True)
        return
    if entry.open_path is not None:
        subprocess.Popen(["xdg-open", str(entry.open_path)], start_new_session=True)


def open_terminal_on_desktop() -> None:
    cwd = DESKTOP_DIR if DESKTOP_DIR.is_dir() else Path.home()
    for term in ("qterminal", "alacritty", "kitty", "konsole", "xfce4-terminal", "xterm"):
        if which(term):
            subprocess.Popen([term], cwd=str(cwd), start_new_session=True)
            return


def load_icon_positions() -> dict[str, list[int]]:
    if not POSITIONS_FILE.is_file():
        return {}
    try:
        raw = json.loads(POSITIONS_FILE.read_text(encoding="utf-8"))
        if isinstance(raw, dict):
            return {
                str(k): [int(v[0]), int(v[1])]
                for k, v in raw.items()
                if isinstance(v, list) and len(v) == 2
            }
    except Exception:
        pass
    return {}


def save_icon_positions(positions: dict[str, list[int]]) -> None:
    CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    tmp = POSITIONS_FILE.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(positions, indent=2) + "\n", encoding="utf-8")
    tmp.replace(POSITIONS_FILE)


class IconTile(Gtk.Window):
    """Compact X11 desktop-layer icon tile (draggable, works with or without a compositor)."""

    TILE_W = 82
    TILE_H = 84

    def __init__(self, entry: DesktopEntry, controller: "WallpaperController") -> None:
        super().__init__(type=Gtk.WindowType.TOPLEVEL)
        self.entry = entry
        self.controller = controller
        self._hovered = False
        self._dragging = False
        self._drag_offset_x = 0.0
        self._drag_offset_y = 0.0

        self.set_decorated(False)
        self.set_skip_taskbar_hint(True)
        self.set_skip_pager_hint(True)
        self.set_keep_below(True)
        self.stick()
        self.set_accept_focus(False)
        self.set_resizable(False)
        self.set_default_size(self.TILE_W, self.TILE_H)
        self.set_size_request(self.TILE_W, self.TILE_H)
        self.set_app_paintable(True)
        self.set_tooltip_text(entry.label)

        box = Gtk.EventBox()
        box.set_visible_window(False)
        box.add_events(
            Gdk.EventMask.BUTTON_PRESS_MASK
            | Gdk.EventMask.BUTTON_RELEASE_MASK
            | Gdk.EventMask.POINTER_MOTION_MASK
            | Gdk.EventMask.ENTER_NOTIFY_MASK
            | Gdk.EventMask.LEAVE_NOTIFY_MASK
        )
        box.connect("button-press-event", self._on_button_press)
        box.connect("button-release-event", self._on_button_release)
        box.connect("motion-notify-event", self._on_motion)
        box.connect("enter-notify-event", self._on_enter)
        box.connect("leave-notify-event", self._on_leave)

        vbox = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        vbox.set_margin_top(10)
        vbox.set_margin_bottom(6)
        vbox.set_margin_start(6)
        vbox.set_margin_end(6)

        icon = build_icon_widget(entry.icon_name, 36)
        vbox.pack_start(icon, False, False, 0)

        label = Gtk.Label(label=entry.label)
        label.set_line_wrap(True)
        label.set_line_wrap_mode(Pango.WrapMode.WORD_CHAR)
        label.set_max_width_chars(11)
        label.set_lines(2)
        label.set_ellipsize(Pango.EllipsizeMode.END)
        label.set_justify(Gtk.Justification.CENTER)
        label.get_style_context().add_class("frame-icon-label")
        vbox.pack_start(label, True, True, 0)

        box.add(vbox)
        self.add(box)

        self.connect("draw", self._on_draw)
        self.connect("realize", self._apply_round_mask)

    def _apply_round_mask(self, _widget) -> None:
        surface = cairo.ImageSurface(cairo.FORMAT_A1, self.TILE_W, self.TILE_H)
        cr = cairo.Context(surface)
        r = 10.0
        w, h = float(self.TILE_W), float(self.TILE_H)
        cr.new_sub_path()
        cr.arc(w - r, r, r, -1.5708, 0.0)
        cr.arc(w - r, h - r, r, 0.0, 1.5708)
        cr.arc(r, h - r, r, 1.5708, 3.1416)
        cr.arc(r, r, r, 3.1416, 4.7124)
        cr.close_path()
        cr.set_source_rgba(1, 1, 1, 1)
        cr.fill()
        region = Gdk.cairo_region_create_from_surface(surface)
        self.shape_combine_region(region)
        self.input_shape_combine_region(region)

    def _on_draw(self, _widget, cr: cairo.Context) -> bool:
        if self._hovered:
            cr.set_source_rgb(0.18, 0.23, 0.32)
        else:
            cr.set_source_rgb(0.09, 0.11, 0.15)
        cr.paint()

        if self._hovered:
            cr.set_source_rgb(0.45, 0.68, 1.0)
            cr.set_line_width(2.0)
            cr.rectangle(1, 1, self.TILE_W - 2, self.TILE_H - 2)
            cr.stroke()
        return False

    def _on_enter(self, _widget, _event) -> bool:
        self._hovered = True
        self.queue_draw()
        return False

    def _on_leave(self, _widget, _event) -> bool:
        self._hovered = False
        self.queue_draw()
        return False

    def _on_button_press(self, _widget, event: Gdk.EventButton) -> bool:
        if event.button == 1 and event.type == Gdk.EventType.DOUBLE_BUTTON_PRESS:
            self._dragging = False
            launch_entry(self.entry)
            return True
        if event.button == 1 and event.type == Gdk.EventType.BUTTON_PRESS:
            win_x, win_y = self.get_position()
            self._dragging = True
            self._drag_offset_x = event.x_root - win_x
            self._drag_offset_y = event.y_root - win_y
            return True
        if event.button == 3 and event.type == Gdk.EventType.BUTTON_PRESS:
            self._show_context_menu(event)
            return True
        return False

    def _on_motion(self, _widget, event: Gdk.EventMotion) -> bool:
        if self._dragging and (event.state & Gdk.ModifierType.BUTTON1_MASK):
            new_x = int(event.x_root - self._drag_offset_x)
            new_y = int(event.y_root - self._drag_offset_y)
            self.move(new_x, new_y)
            return True
        return False

    def _on_button_release(self, _widget, event: Gdk.EventButton) -> bool:
        if event.button == 1 and self._dragging:
            self._dragging = False
            x, y = self.get_position()
            self.controller.save_tile_position(self.entry.label, x, y)
            return True
        return False

    def _show_context_menu(self, event: Gdk.EventButton) -> None:
        menu = Gtk.Menu()

        open_item = Gtk.MenuItem(label="Open")
        open_item.connect("activate", lambda _w: launch_entry(self.entry))
        menu.append(open_item)

        if self.entry.open_path is not None:
            target = (
                self.entry.open_path
                if self.entry.open_path.is_dir()
                else self.entry.open_path.parent
            )
            folder_item = Gtk.MenuItem(label="Open Folder")
            folder_item.connect(
                "activate",
                lambda _w, t=target: subprocess.Popen(["xdg-open", str(t)], start_new_session=True),
            )
            menu.append(folder_item)

        term_item = Gtk.MenuItem(label="Open Terminal on Desktop")
        term_item.connect("activate", lambda _w: open_terminal_on_desktop())
        menu.append(term_item)

        menu.append(Gtk.SeparatorMenuItem())

        hide_item = Gtk.MenuItem(label="Hide Desktop Icons")
        hide_item.connect("activate", lambda _w: self.controller.hide_icons_from_menu())
        menu.append(hide_item)

        reset_item = Gtk.MenuItem(label="Reset Icon Layout")
        reset_item.connect("activate", lambda _w: self.controller.reset_icon_positions())
        menu.append(reset_item)

        refresh_item = Gtk.MenuItem(label="Refresh Icons")
        refresh_item.connect("activate", lambda _w: self.controller.rebuild_icons())
        menu.append(refresh_item)

        menu.append(Gtk.SeparatorMenuItem())

        mgr_item = Gtk.MenuItem(label="Open frame-rust Manager")
        mgr_item.connect("activate", lambda _w: self.controller.show_manager())
        menu.append(mgr_item)

        stop_item = Gtk.MenuItem(label="Stop Live Wallpaper")
        stop_item.connect("activate", lambda _w: self.controller.stop_wallpaper())
        menu.append(stop_item)

        self._desktop_menu = menu
        menu.show_all()
        menu.popup_at_pointer(event)


class WallpaperController:
    """Owns the running `frame-tools` process, optional icon tiles, and `pcmanfm-qt` lifecycle."""

    def __init__(self, on_state_changed) -> None:
        self.on_state_changed = on_state_changed
        self.show_manager_cb = lambda: None
        self.proc: Optional[subprocess.Popen[str]] = None
        self.tiles: list[IconTile] = []
        self.hid_pcmanfm = False
        self.settings = GuiSettings.load()
        self.icon_positions = load_icon_positions()
        self.sync_icons_cb = lambda _show: None
        GLib.timeout_add(1000, self._poll_process)

    def is_running(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    def show_manager(self) -> None:
        self.show_manager_cb()

    def start_wallpaper(self, settings: GuiSettings) -> Optional[str]:
        self.settings = settings
        settings.save()

        video = Path(settings.video_path).expanduser()
        if not settings.video_path.strip() or not video.is_file():
            return "Please select a valid video file first."

        bin_path = Path(settings.frame_tools_bin).expanduser()
        if not bin_path.is_file():
            return f"frame-tools binary not found: {bin_path}"

        self.stop_wallpaper(restore_pcmanfm=False)

        if settings.manage_pcmanfm and which("pcmanfm-qt"):
            subprocess.run(
                ["pcmanfm-qt", "--desktop-off"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
            self.hid_pcmanfm = True

        is_live2d = video.name.lower().endswith(".model3.json")
        if is_live2d:
            cmd = [str(bin_path), "run-live2d", str(video), "--fps", "30"]
        else:
            cmd = [
                str(bin_path),
                "run-video",
                str(video),
                "--scale",
                settings.scale,
                "--backend",
                settings.backend,
            ]
            if not settings.muted:
                cmd.append("--unmute")
            if not settings.loop:
                cmd.append("--no-loop")
            if settings.show_stats:
                cmd.append("--stats")
        if not settings.auto_pause:
            cmd.append("--no-pause")
        if settings.pause_on_battery:
            cmd.append("--pause-on-battery")

        try:
            self.proc = subprocess.Popen(
                cmd,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                bufsize=1,
                start_new_session=True,
            )
        except OSError as exc:
            self._restore_pcmanfm()
            return f"Failed to start frame-tools: {exc}"

        proc_ref = self.proc
        if proc_ref.stdout is not None:
            threading.Thread(
                target=self._watch_stdout, args=(proc_ref,), daemon=True
            ).start()

        if settings.show_icons:
            self.rebuild_icons()
        else:
            self.clear_icons()

        self.on_state_changed()
        return None

    def stop_wallpaper(self, restore_pcmanfm: bool = True) -> None:
        if self.proc is not None:
            if self.proc.poll() is None:
                try:
                    os.killpg(os.getpgid(self.proc.pid), signal.SIGTERM)
                    self.proc.wait(timeout=2.0)
                except Exception:
                    try:
                        os.killpg(os.getpgid(self.proc.pid), signal.SIGKILL)
                    except Exception:
                        pass
            self.proc = None

        self.clear_icons()
        if restore_pcmanfm:
            self._restore_pcmanfm()
        self.on_state_changed()

    def _restore_pcmanfm(self) -> None:
        if self.hid_pcmanfm and which("pcmanfm-qt"):
            subprocess.Popen(
                ["pcmanfm-qt", "--desktop", "--profile=lxqt"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            self.hid_pcmanfm = False

    def rebuild_icons(self) -> None:
        self.clear_icons()
        display = Gdk.Display.get_default()
        monitor = display.get_primary_monitor() if display else None
        if monitor is None and display and display.get_n_monitors() > 0:
            monitor = display.get_monitor(0)
        geom = monitor.get_workarea() if monitor else Gdk.Rectangle()
        if geom.width <= 0 or geom.height <= 0:
            geom.x, geom.y, geom.width, geom.height = 0, 0, 1280, 690

        margin_x, margin_y = 12, 12
        gap_x, gap_y = 8, 8
        col_step = IconTile.TILE_W + gap_x
        row_step = IconTile.TILE_H + gap_y
        max_rows = max(1, (geom.height - margin_y * 2) // row_step)

        saved_positions = self.icon_positions
        for idx, entry in enumerate(collect_desktop_entries()):
            if entry.label in saved_positions:
                x, y = saved_positions[entry.label]
            else:
                col = idx // max_rows
                row = idx % max_rows
                x = geom.x + margin_x + col * col_step
                y = geom.y + margin_y + row * row_step
                if x + IconTile.TILE_W > geom.x + geom.width:
                    break
            tile = IconTile(entry, self)
            tile.move(x, y)
            tile.show_all()
            tile.get_window()
            self.tiles.append(tile)

    def save_tile_position(self, label: str, x: int, y: int) -> None:
        self.icon_positions[label] = [x, y]
        save_icon_positions(self.icon_positions)

    def reset_icon_positions(self) -> None:
        self.icon_positions.clear()
        save_icon_positions(self.icon_positions)
        self.rebuild_icons()

    def hide_icons_from_menu(self) -> None:
        self.toggle_icons(False)
        self.sync_icons_cb(False)

    def _watch_stdout(self, proc: subprocess.Popen[str]) -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            if line.startswith("[event] right-click"):
                parts = line.strip().split()
                if len(parts) >= 4:
                    try:
                        rx, ry = int(parts[2]), int(parts[3])
                    except ValueError:
                        rx, ry = 100, 100
                else:
                    rx, ry = 100, 100
                GLib.timeout_add(40, self.show_desktop_menu, rx, ry)

    def show_desktop_menu(self, rx: Optional[int] = None, ry: Optional[int] = None) -> bool:
        menu = Gtk.Menu()

        term_item = Gtk.MenuItem(label="Open Terminal on Desktop")
        term_item.connect("activate", lambda _w: open_terminal_on_desktop())
        menu.append(term_item)

        menu.append(Gtk.SeparatorMenuItem())

        if self.settings.show_icons:
            toggle_item = Gtk.MenuItem(label="Hide Desktop Icons")
            toggle_item.connect("activate", lambda _w: self.hide_icons_from_menu())
        else:
            toggle_item = Gtk.MenuItem(label="Show Desktop Icons")
            toggle_item.connect(
                "activate",
                lambda _w: (self.toggle_icons(True), self.sync_icons_cb(True)),
            )
        menu.append(toggle_item)

        reset_item = Gtk.MenuItem(label="Reset Icon Layout")
        reset_item.connect("activate", lambda _w: self.reset_icon_positions())
        menu.append(reset_item)

        refresh_item = Gtk.MenuItem(label="Refresh Icons")
        refresh_item.connect("activate", lambda _w: self.rebuild_icons())
        menu.append(refresh_item)

        menu.append(Gtk.SeparatorMenuItem())

        mgr_item = Gtk.MenuItem(label="Open frame-rust Manager")
        mgr_item.connect("activate", lambda _w: self.show_manager())
        menu.append(mgr_item)

        stop_item = Gtk.MenuItem(label="Stop Live Wallpaper")
        stop_item.connect("activate", lambda _w: self.stop_wallpaper())
        menu.append(stop_item)

        self._desktop_menu = menu
        menu.show_all()
        if rx is not None and ry is not None:
            menu.popup(
                None,
                None,
                lambda _m, _d, x=rx, y=ry: (x, y, True),
                None,
                0,
                Gtk.get_current_event_time(),
            )
        else:
            menu.popup(None, None, None, None, 0, Gtk.get_current_event_time())
        return False

    def clear_icons(self) -> None:
        for tile in self.tiles:
            tile.destroy()
        self.tiles.clear()

    def toggle_icons(self, show: bool) -> None:
        self.settings.show_icons = show
        self.settings.save()
        if self.is_running() and show:
            self.rebuild_icons()
        else:
            self.clear_icons()

    def _poll_process(self) -> bool:
        if self.proc is not None and self.proc.poll() is not None:
            self.proc = None
            self.clear_icons()
            self._restore_pcmanfm()
            self.on_state_changed()
        return True


class MainWindow(Gtk.Window):
    def __init__(self, controller: WallpaperController) -> None:
        super().__init__(title="frame-rust — Live Wallpaper (Linux)")
        self.controller = controller
        self.controller.show_manager_cb = self.restore_from_tray
        self._syncing_icons = False
        self.controller.sync_icons_cb = self._set_icons_checkbox_silently
        self._quitting = False

        self.set_default_size(480, -1)
        self.set_border_width(14)
        self.set_icon_name("preferences-desktop-wallpaper")
        self.connect("delete-event", self._on_delete_event)

        s = controller.settings
        root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=12)
        self.add(root)

        # Source picker
        src_frame = Gtk.Frame(label="Wallpaper Source")
        src_box = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        src_box.set_border_width(10)
        self.path_edit = Gtk.Entry()
        self.path_edit.set_text(s.video_path)
        self.path_edit.set_placeholder_text("Choose a video (.mp4, .mkv, .webm) or Live2D (.model3.json)")
        browse_btn = Gtk.Button(label="Browse…")
        browse_btn.connect("clicked", self._browse_video)
        src_box.pack_start(self.path_edit, True, True, 0)
        src_box.pack_start(browse_btn, False, False, 0)
        src_frame.add(src_box)
        root.pack_start(src_frame, False, False, 0)

        # Options
        opt_frame = Gtk.Frame(label="Playback & Low-End Tuning")
        opt_box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8)
        opt_box.set_border_width(10)

        grid = Gtk.Grid(column_spacing=12, row_spacing=8)
        grid.attach(Gtk.Label(label="Scale mode:", xalign=0), 0, 0, 1, 1)
        self.scale_combo = Gtk.ComboBoxText()
        for item in ("fill", "fit", "stretch", "center"):
            self.scale_combo.append_text(item)
        self.scale_combo.set_active(["fill", "fit", "stretch", "center"].index(s.scale) if s.scale in ("fill", "fit", "stretch", "center") else 0)
        grid.attach(self.scale_combo, 1, 0, 1, 1)

        grid.attach(Gtk.Label(label="Decode backend:", xalign=0), 0, 1, 1, 1)
        self.backend_combo = Gtk.ComboBoxText()
        for item in ("auto", "vaapi", "vaapi-copy", "sw"):
            self.backend_combo.append_text(item)
        self.backend_combo.set_active(["auto", "vaapi", "vaapi-copy", "sw"].index(s.backend) if s.backend in ("auto", "vaapi", "vaapi-copy", "sw") else 0)
        grid.attach(self.backend_combo, 1, 1, 1, 1)
        opt_box.pack_start(grid, False, False, 0)

        self.mute_cb = Gtk.CheckButton(label="Mute audio")
        self.mute_cb.set_active(s.muted)
        self.loop_cb = Gtk.CheckButton(label="Loop video seamlessly")
        self.loop_cb.set_active(s.loop)
        self.autopause_cb = Gtk.CheckButton(label="Auto-pause on maximized / fullscreen apps")
        self.autopause_cb.set_active(s.auto_pause)
        self.battery_cb = Gtk.CheckButton(label="Pause automatically on battery power")
        self.battery_cb.set_active(s.pause_on_battery)
        self.icons_cb = Gtk.CheckButton(label="Show clickable desktop icon overlay (~/Desktop)")
        self.icons_cb.set_active(s.show_icons)
        self.icons_cb.connect("toggled", self._on_icons_cb_toggled)
        self.pcmanfm_cb = Gtk.CheckButton(label="Temporarily hide pcmanfm-qt desktop while running")
        self.pcmanfm_cb.set_active(s.manage_pcmanfm)
        self.autostart_cb = Gtk.CheckButton(label="Start automatically with LXQt login")
        self.autostart_cb.set_active(AUTOSTART_FILE.is_file())
        self.autostart_cb.connect("toggled", self._sync_autostart)

        for cb in (
            self.mute_cb,
            self.loop_cb,
            self.autopause_cb,
            self.battery_cb,
            self.icons_cb,
            self.pcmanfm_cb,
            self.autostart_cb,
        ):
            opt_box.pack_start(cb, False, False, 0)

        opt_frame.add(opt_box)
        root.pack_start(opt_frame, False, False, 0)

        self.status_label = Gtk.Label(label="Stopped", xalign=0)
        root.pack_start(self.status_label, False, False, 0)

        btn_row = Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL, spacing=8)
        self.start_btn = Gtk.Button(label="Start Wallpaper")
        self.start_btn.connect("clicked", self._on_start)
        self.stop_btn = Gtk.Button(label="Stop")
        self.stop_btn.connect("clicked", self._on_stop)
        quit_btn = Gtk.Button(label="Quit")
        quit_btn.connect("clicked", self.quit_app)
        btn_row.pack_start(self.start_btn, True, True, 0)
        btn_row.pack_start(self.stop_btn, False, False, 0)
        btn_row.pack_start(quit_btn, False, False, 0)
        root.pack_start(btn_row, False, False, 0)

        self._build_tray()
        self.update_state()

    def _build_tray(self) -> None:
        self.tray = Gtk.StatusIcon.new_from_icon_name("preferences-desktop-wallpaper")
        self.tray.set_tooltip_text("frame-rust Live Wallpaper")
        self.tray.connect("activate", lambda _i: self.restore_from_tray())
        self.tray.connect("popup-menu", self._on_tray_popup)

    def _on_tray_popup(self, _icon, button: int, activate_time: int) -> None:
        menu = Gtk.Menu()
        open_item = Gtk.MenuItem(label="Open Manager")
        open_item.connect("activate", lambda _w: self.restore_from_tray())
        menu.append(open_item)

        toggle_label = "Stop Wallpaper" if self.controller.is_running() else "Start Wallpaper"
        toggle_item = Gtk.MenuItem(label=toggle_label)
        toggle_item.connect("activate", lambda _w: self._toggle_from_tray())
        menu.append(toggle_item)

        icons_item = Gtk.CheckMenuItem(label="Show Desktop Icons")
        icons_item.set_active(self.controller.settings.show_icons)
        icons_item.connect(
            "toggled",
            lambda w: self._apply_icons_visible(w.get_active()),
        )
        menu.append(icons_item)

        menu.append(Gtk.SeparatorMenuItem())
        quit_item = Gtk.MenuItem(label="Quit")
        quit_item.connect("activate", self.quit_app)
        menu.append(quit_item)

        self._desktop_menu = menu
        menu.show_all()
        menu.popup(None, None, Gtk.StatusIcon.position_menu, self.tray, button, activate_time)

    def _browse_video(self, _btn) -> None:
        dialog = Gtk.FileChooserDialog(
            title="Select Wallpaper Video",
            parent=self,
            action=Gtk.FileChooserAction.OPEN,
        )
        dialog.add_buttons(
            Gtk.STOCK_CANCEL,
            Gtk.ResponseType.CANCEL,
            Gtk.STOCK_OPEN,
            Gtk.ResponseType.OK,
        )
        filt = Gtk.FileFilter()
        filt.set_name("Videos & Live2D (*.mp4, *.mkv, *.webm, *.model3.json)")
        for pat in ("*.mp4", "*.mkv", "*.webm", "*.mov", "*.avi", "*.gif", "*.model3.json"):
            filt.add_pattern(pat)
        dialog.add_filter(filt)
        all_filt = Gtk.FileFilter()
        all_filt.set_name("All Files")
        all_filt.add_pattern("*")
        dialog.add_filter(all_filt)

        if dialog.run() == Gtk.ResponseType.OK:
            self.path_edit.set_text(dialog.get_filename())
        dialog.destroy()

    def _collect_settings(self) -> GuiSettings:
        return GuiSettings(
            video_path=self.path_edit.get_text().strip(),
            scale=self.scale_combo.get_active_text() or "fill",
            backend=self.backend_combo.get_active_text() or "auto",
            muted=self.mute_cb.get_active(),
            loop=self.loop_cb.get_active(),
            auto_pause=self.autopause_cb.get_active(),
            pause_on_battery=self.battery_cb.get_active(),
            show_icons=self.icons_cb.get_active(),
            manage_pcmanfm=self.pcmanfm_cb.get_active(),
            frame_tools_bin=self.controller.settings.frame_tools_bin,
        )

    def _on_start(self, _btn=None) -> None:
        err = self.controller.start_wallpaper(self._collect_settings())
        if err:
            dlg = Gtk.MessageDialog(
                transient_for=self,
                flags=0,
                message_type=Gtk.MessageType.WARNING,
                buttons=Gtk.ButtonsType.OK,
                text=err,
            )
            dlg.run()
            dlg.destroy()

    def _set_icons_checkbox_silently(self, show: bool) -> None:
        self._syncing_icons = True
        try:
            self.icons_cb.set_active(show)
        finally:
            self._syncing_icons = False

    def _on_icons_cb_toggled(self, widget: Gtk.CheckButton) -> None:
        if self._syncing_icons:
            return
        self.controller.toggle_icons(widget.get_active())

    def _apply_icons_visible(self, show: bool) -> None:
        self._set_icons_checkbox_silently(show)
        self.controller.toggle_icons(show)

    def _on_stop(self, _btn=None) -> None:
        self.controller.stop_wallpaper()

    def _toggle_from_tray(self) -> None:
        if self.controller.is_running():
            self._on_stop()
        else:
            self._on_start()

    def _sync_autostart(self, widget: Gtk.CheckButton) -> None:
        if widget.get_active():
            AUTOSTART_FILE.parent.mkdir(parents=True, exist_ok=True)
            script = Path(__file__).resolve()
            AUTOSTART_FILE.write_text(
                "[Desktop Entry]\n"
                "Type=Application\n"
                "Name=frame-rust Live Wallpaper\n"
                f"Exec=python3 {script} --autostart\n"
                "Icon=preferences-desktop-wallpaper\n"
                "Terminal=false\n"
                "X-LXQt-Need-Tray=true\n",
                encoding="utf-8",
            )
        elif AUTOSTART_FILE.is_file():
            AUTOSTART_FILE.unlink()

    def update_state(self) -> None:
        running = self.controller.is_running()
        self.start_btn.set_label("Restart Wallpaper" if running else "Start Wallpaper")
        self.stop_btn.set_sensitive(running)
        if running:
            name = Path(self.controller.settings.video_path).name
            self.status_label.set_text(f"Running: {name} (auto-pause enabled)")
        else:
            self.status_label.set_text("Stopped")

    def restore_from_tray(self) -> None:
        self.show_all()
        self.deiconify()
        self.present()

    def _on_delete_event(self, _widget, _event) -> bool:
        if not self._quitting and self.controller.is_running():
            self.hide()
            return True
        self.controller.stop_wallpaper()
        Gtk.main_quit()
        return False

    def quit_app(self, _btn=None) -> None:
        self._quitting = True
        self.controller.stop_wallpaper()
        Gtk.main_quit()


def install_css() -> None:
    css = b"""
    .frame-icon-label {
        color: #eef2f8;
        font-size: 11px;
    }
    """
    provider = Gtk.CssProvider()
    provider.load_from_data(css)
    screen = Gdk.Screen.get_default()
    if screen is not None:
        Gtk.StyleContext.add_provider_for_screen(
            screen, provider, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION
        )


def main() -> int:
    install_css()
    window_ref: list[MainWindow] = []
    controller = WallpaperController(
        on_state_changed=lambda: window_ref[0].update_state() if window_ref else None
    )
    window = MainWindow(controller)
    window_ref.append(window)

    if "--autostart" in sys.argv and controller.settings.video_path:
        controller.start_wallpaper(controller.settings)
    else:
        window.show_all()

    Gtk.main()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
