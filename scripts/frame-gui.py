#!/usr/bin/env python3
"""Lightweight PyQt6 manager, system tray, and desktop-icon overlay for frame-rust (Linux X11)."""

from __future__ import annotations

import configparser
import json
import os
import shlex
import signal
import subprocess
import sys
from dataclasses import asdict, dataclass
from pathlib import Path
from typing import Optional

from PyQt6.QtCore import QPoint, QRect, QSize, Qt, QTimer
from PyQt6.QtGui import (
    QAction,
    QCloseEvent,
    QColor,
    QFontMetrics,
    QIcon,
    QMouseEvent,
    QPainter,
    QPainterPath,
    QRegion,
)
from PyQt6.QtWidgets import (
    QApplication,
    QCheckBox,
    QComboBox,
    QFileDialog,
    QFormLayout,
    QGroupBox,
    QHBoxLayout,
    QLabel,
    QLineEdit,
    QMainWindow,
    QMenu,
    QMessageBox,
    QPushButton,
    QSystemTrayIcon,
    QVBoxLayout,
    QWidget,
)

CONFIG_DIR = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "frame-rust"
CONFIG_FILE = CONFIG_DIR / "gui-settings.json"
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
        valid = {f for f in cls.__dataclass_fields__}
        filtered = {k: v for k, v in raw.items() if k in valid}
        return cls(**filtered)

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
    is_desktop_file: bool = False


def parse_desktop_file(path: Path) -> DesktopEntry:
    parser = configparser.ConfigParser(interpolation=None)
    try:
        parser.read(path, encoding="utf-8")
        section = parser["Desktop Entry"]
        name = section.get("Name", path.stem)
        icon = section.get("Icon", "application-x-executable")
        exec_line = section.get("Exec", "").strip()
        if exec_line:
            # Strip freedesktop field codes (%u, %U, %f, %F, etc.).
            parts = [tok for tok in shlex.split(exec_line) if not tok.startswith("%")]
            exec_clean = shlex.join(parts) if parts else None
        else:
            exec_clean = None
        return DesktopEntry(
            label=name,
            icon_name=icon,
            exec_cmd=exec_clean,
            open_path=path,
            is_desktop_file=True,
        )
    except Exception:
        return DesktopEntry(
            label=path.stem,
            icon_name="text-x-generic",
            open_path=path,
            is_desktop_file=False,
        )


def collect_desktop_entries() -> list[DesktopEntry]:
    entries = [
        DesktopEntry(label="Home", icon_name="user-home", open_path=Path.home()),
        DesktopEntry(label="Trash", icon_name="user-trash", open_path=None),
    ]
    if DESKTOP_DIR.is_dir():
        items = sorted(DESKTOP_DIR.iterdir(), key=lambda p: p.name.lower())
        for item in items:
            if item.name.startswith("."):
                continue
            if item.suffix.lower() == ".desktop" and item.is_file():
                entries.append(parse_desktop_file(item))
            elif item.is_dir():
                entries.append(
                    DesktopEntry(label=item.name, icon_name="folder", open_path=item)
                )
            else:
                entries.append(
                    DesktopEntry(label=item.name, icon_name="text-x-generic", open_path=item)
                )
    return entries


def launch_entry(entry: DesktopEntry) -> None:
    if entry.label == "Trash" and entry.open_path is None:
        subprocess.Popen(["xdg-open", "trash:///"], start_new_session=True)
        return
    if entry.exec_cmd:
        subprocess.Popen(shlex.split(entry.exec_cmd), start_new_session=True)
        return
    if entry.open_path is not None:
        subprocess.Popen(["xdg-open", str(entry.open_path)], start_new_session=True)


def open_terminal_at(directory: Path) -> None:
    for term in ("qterminal", "alacritty", "kitty", "konsole", "xfce4-terminal", "xterm"):
        if shutil_which(term):
            subprocess.Popen([term], cwd=str(directory), start_new_session=True)
            return


def shutil_which(name: str) -> Optional[str]:
    for base in os.environ.get("PATH", "").split(os.pathsep):
        cand = Path(base) / name
        if cand.is_file() and os.access(cand, os.X_OK):
            return str(cand)
    return None


class IconTile(QWidget):
    """Single compact X11 desktop-layer icon tile (works with zero compositor overhead)."""

    TILE_W = 86
    TILE_H = 88

    def __init__(self, entry: DesktopEntry, controller: "WallpaperController") -> None:
        super().__init__(None)
        self.entry = entry
        self.controller = controller
        self._hovered = False

        self.setWindowFlags(
            Qt.WindowType.FramelessWindowHint
            | Qt.WindowType.WindowStaysOnBottomHint
            | Qt.WindowType.Tool
            | Qt.WindowType.WindowDoesNotAcceptFocus
        )
        self.setAttribute(Qt.WidgetAttribute.WA_ShowWithoutActivating, True)
        self.setFixedSize(self.TILE_W, self.TILE_H)
        self.setToolTip(entry.label)
        self.setCursor(Qt.CursorShape.PointingHandCursor)

        # Shape mask clips the window to a clean rounded tile even without picom.
        path = QPainterPath()
        path.addRoundedRect(0.0, 0.0, float(self.TILE_W), float(self.TILE_H), 10.0, 10.0)
        self.setMask(QRegion(path.toFillPolygon().toPolygon()))

    def enterEvent(self, event) -> None:  # type: ignore[override]
        self._hovered = True
        self.update()
        super().enterEvent(event)

    def leaveEvent(self, event) -> None:  # type: ignore[override]
        self._hovered = False
        self.update()
        super().leaveEvent(event)

    def mouseDoubleClickEvent(self, event: QMouseEvent) -> None:
        if event.button() == Qt.MouseButton.LeftButton:
            launch_entry(self.entry)
            event.accept()
            return
        super().mouseDoubleClickEvent(event)

    def contextMenuEvent(self, event) -> None:  # type: ignore[override]
        menu = QMenu(self)
        open_act = menu.addAction("Open")
        open_dir_act = None
        if self.entry.open_path is not None:
            open_dir_act = menu.addAction("Open Folder")
        term_act = menu.addAction("Open Terminal on Desktop")
        menu.addSeparator()
        refresh_act = menu.addAction("Refresh Icons")
        manager_act = menu.addAction("Open frame-rust Manager")
        stop_act = menu.addAction("Stop Live Wallpaper")

        chosen = menu.exec(event.globalPos())
        if chosen is open_act:
            launch_entry(self.entry)
        elif open_dir_act is not None and chosen is open_dir_act and self.entry.open_path:
            target = self.entry.open_path if self.entry.open_path.is_dir() else self.entry.open_path.parent
            subprocess.Popen(["xdg-open", str(target)], start_new_session=True)
        elif chosen is term_act:
            open_terminal_at(DESKTOP_DIR if DESKTOP_DIR.is_dir() else Path.home())
        elif chosen is refresh_act:
            self.controller.rebuild_icons()
        elif chosen is manager_act:
            self.controller.show_manager()
        elif chosen is stop_act:
            self.controller.stop_wallpaper()

    def paintEvent(self, event) -> None:  # type: ignore[override]
        painter = QPainter(self)
        painter.setRenderHint(QPainter.RenderHint.Antialiasing)

        bg = QColor(30, 34, 42, 230) if not self._hovered else QColor(48, 56, 72, 245)
        border = QColor(255, 255, 255, 40) if not self._hovered else QColor(120, 175, 255, 160)
        painter.setBrush(bg)
        painter.setPen(border)
        painter.drawRoundedRect(self.rect().adjusted(0, 0, -1, -1), 10.0, 10.0)

        icon = QIcon.fromTheme(self.entry.icon_name)
        if icon.isNull():
            icon = QIcon.fromTheme("application-x-executable")
        if not icon.isNull():
            pix = icon.pixmap(QSize(38, 38))
            ix = (self.TILE_W - pix.width()) // 2
            painter.drawPixmap(ix, 10, pix)

        painter.setPen(QColor(238, 242, 248))
        fm = QFontMetrics(self.font())
        text = fm.elidedText(self.entry.label, Qt.TextElideMode.ElideRight, self.TILE_W - 10)
        text_rect = QRect(4, 52, self.TILE_W - 8, 30)
        painter.drawText(
            text_rect,
            Qt.AlignmentFlag.AlignHCenter | Qt.AlignmentFlag.AlignTop | Qt.TextFlag.TextWordWrap,
            text,
        )


class WallpaperController:
    """Owns the running `frame-tools` process, optional icon tiles, and `pcmanfm-qt` lifecycle."""

    def __init__(self, on_state_changed) -> None:
        self.on_state_changed = on_state_changed
        self.proc: Optional[subprocess.Popen[str]] = None
        self.tiles: list[IconTile] = []
        self.hid_pcmanfm = False
        self.show_manager_cb = lambda: None
        self.settings = GuiSettings.load()

        self._watch_timer = QTimer()
        self._watch_timer.setInterval(1000)
        self._watch_timer.timeout.connect(self._poll_process)
        self._watch_timer.start()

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

        if settings.manage_pcmanfm and shutil_which("pcmanfm-qt"):
            subprocess.run(
                ["pcmanfm-qt", "--desktop-off"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
            self.hid_pcmanfm = True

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
        if not settings.auto_pause:
            cmd.append("--no-pause")
        if settings.pause_on_battery:
            cmd.append("--pause-on-battery")
        if settings.show_stats:
            cmd.append("--stats")

        try:
            self.proc = subprocess.Popen(
                cmd,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
                start_new_session=True,
            )
        except OSError as exc:
            self._restore_pcmanfm()
            return f"Failed to start frame-tools: {exc}"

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
        if self.hid_pcmanfm and shutil_which("pcmanfm-qt"):
            subprocess.Popen(
                ["pcmanfm-qt", "--desktop", "--profile=lxqt"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                start_new_session=True,
            )
            self.hid_pcmanfm = False

    def rebuild_icons(self) -> None:
        self.clear_icons()
        screen = QApplication.primaryScreen()
        avail = screen.availableGeometry() if screen is not None else QRect(0, 0, 1280, 690)

        entries = collect_desktop_entries()
        margin_x, margin_y = 14, 14
        gap_x, gap_y = 10, 10
        col_step = IconTile.TILE_W + gap_x
        row_step = IconTile.TILE_H + gap_y
        max_rows = max(1, (avail.height() - margin_y * 2) // row_step)

        for idx, entry in enumerate(entries):
            col = idx // max_rows
            row = idx % max_rows
            x = avail.x() + margin_x + col * col_step
            y = avail.y() + margin_y + row * row_step
            if x + IconTile.TILE_W > avail.x() + avail.width():
                break
            tile = IconTile(entry, self)
            tile.move(QPoint(x, y))
            tile.show()
            self.tiles.append(tile)

    def clear_icons(self) -> None:
        for tile in self.tiles:
            tile.close()
            tile.deleteLater()
        self.tiles.clear()

    def toggle_icons(self, show: bool) -> None:
        self.settings.show_icons = show
        self.settings.save()
        if self.is_running() and show:
            self.rebuild_icons()
        else:
            self.clear_icons()

    def _poll_process(self) -> None:
        if self.proc is not None and self.proc.poll() is not None:
            self.proc = None
            self.clear_icons()
            self._restore_pcmanfm()
            self.on_state_changed()


class MainWindow(QMainWindow):
    def __init__(self, controller: WallpaperController) -> None:
        super().__init__()
        self.controller = controller
        self.controller.show_manager_cb = self.restore_from_tray
        self._quitting = False

        self.setWindowTitle("frame-rust — Live Wallpaper (Linux)")
        self.setMinimumWidth(460)
        icon = QIcon.fromTheme("preferences-desktop-wallpaper")
        if not icon.isNull():
            self.setWindowIcon(icon)

        s = controller.settings
        root = QWidget()
        layout = QVBoxLayout(root)
        layout.setSpacing(12)
        layout.setContentsMargins(16, 16, 16, 16)

        # File picker row
        src_group = QGroupBox("Wallpaper Source")
        src_layout = QHBoxLayout(src_group)
        self.path_edit = QLineEdit(s.video_path)
        self.path_edit.setPlaceholderText("Choose a video file (.mp4, .mkv, .webm, .mov, .avi)")
        browse_btn = QPushButton("Browse…")
        browse_btn.clicked.connect(self._browse_video)
        src_layout.addWidget(self.path_edit, 1)
        src_layout.addWidget(browse_btn)
        layout.addWidget(src_group)

        # Playback & performance settings
        opt_group = QGroupBox("Playback & Low-End Tuning")
        form = QFormLayout(opt_group)
        self.scale_combo = QComboBox()
        self.scale_combo.addItems(["fill", "fit", "stretch", "center"])
        self.scale_combo.setCurrentText(s.scale)
        form.addRow("Scale mode:", self.scale_combo)

        self.backend_combo = QComboBox()
        self.backend_combo.addItems(["auto", "vaapi", "vaapi-copy", "sw"])
        self.backend_combo.setCurrentText(s.backend)
        form.addRow("Decode backend:", self.backend_combo)

        self.mute_cb = QCheckBox("Mute audio")
        self.mute_cb.setChecked(s.muted)
        self.loop_cb = QCheckBox("Loop video seamlessly")
        self.loop_cb.setChecked(s.loop)
        self.autopause_cb = QCheckBox("Auto-pause on maximized / fullscreen apps")
        self.autopause_cb.setChecked(s.auto_pause)
        self.battery_cb = QCheckBox("Pause automatically on battery power")
        self.battery_cb.setChecked(s.pause_on_battery)
        self.icons_cb = QCheckBox("Show clickable desktop icon overlay (~/Desktop)")
        self.icons_cb.setChecked(s.show_icons)
        self.pcmanfm_cb = QCheckBox("Temporarily hide pcmanfm-qt desktop while running")
        self.pcmanfm_cb.setChecked(s.manage_pcmanfm)
        self.autostart_cb = QCheckBox("Start automatically with LXQt login")
        self.autostart_cb.setChecked(AUTOSTART_FILE.is_file())
        self.autostart_cb.toggled.connect(self._sync_autostart)

        for cb in (
            self.mute_cb,
            self.loop_cb,
            self.autopause_cb,
            self.battery_cb,
            self.icons_cb,
            self.pcmanfm_cb,
            self.autostart_cb,
        ):
            form.addRow(cb)
        layout.addWidget(opt_group)

        # Status + action buttons
        self.status_label = QLabel("Stopped")
        layout.addWidget(self.status_label)

        btn_row = QHBoxLayout()
        self.start_btn = QPushButton("Start Wallpaper")
        self.start_btn.setDefault(True)
        self.start_btn.clicked.connect(self._on_start)
        self.stop_btn = QPushButton("Stop")
        self.stop_btn.clicked.connect(self._on_stop)
        self.quit_btn = QPushButton("Quit")
        self.quit_btn.clicked.connect(self.quit_app)
        btn_row.addWidget(self.start_btn, 1)
        btn_row.addWidget(self.stop_btn)
        btn_row.addWidget(self.quit_btn)
        layout.addLayout(btn_row)

        self.setCentralWidget(root)
        self._build_tray()
        self.update_state()

    def _build_tray(self) -> None:
        self.tray = QSystemTrayIcon(self)
        icon = QIcon.fromTheme("preferences-desktop-wallpaper")
        if icon.isNull():
            icon = QIcon.fromTheme("video-display")
        self.tray.setIcon(icon)
        self.tray.setToolTip("frame-rust Live Wallpaper")

        menu = QMenu()
        show_act = QAction("Open Manager", self)
        show_act.triggered.connect(self.restore_from_tray)
        self.tray_toggle_act = QAction("Start Wallpaper", self)
        self.tray_toggle_act.triggered.connect(self._toggle_from_tray)
        self.tray_icons_act = QAction("Show Desktop Icons", self)
        self.tray_icons_act.setCheckable(True)
        self.tray_icons_act.setChecked(self.controller.settings.show_icons)
        self.tray_icons_act.triggered.connect(
            lambda checked: (
                self.icons_cb.setChecked(checked),
                self.controller.toggle_icons(checked),
            )
        )
        quit_act = QAction("Quit", self)
        quit_act.triggered.connect(self.quit_app)

        menu.addAction(show_act)
        menu.addAction(self.tray_toggle_act)
        menu.addAction(self.tray_icons_act)
        menu.addSeparator()
        menu.addAction(quit_act)

        self.tray.setContextMenu(menu)
        self.tray.activated.connect(self._on_tray_activated)
        self.tray.show()

    def _on_tray_activated(self, reason: QSystemTrayIcon.ActivationReason) -> None:
        if reason in (
            QSystemTrayIcon.ActivationReason.Trigger,
            QSystemTrayIcon.ActivationReason.DoubleClick,
        ):
            self.restore_from_tray()

    def _browse_video(self) -> None:
        start_dir = str(Path(self.path_edit.text()).parent) if self.path_edit.text() else str(Path.home())
        file_path, _ = QFileDialog.getOpenFileName(
            self,
            "Select Wallpaper Video",
            start_dir,
            "Videos (*.mp4 *.mkv *.webm *.mov *.avi *.gif);;All Files (*)",
        )
        if file_path:
            self.path_edit.setText(file_path)

    def _collect_settings(self) -> GuiSettings:
        return GuiSettings(
            video_path=self.path_edit.text().strip(),
            scale=self.scale_combo.currentText(),
            backend=self.backend_combo.currentText(),
            muted=self.mute_cb.isChecked(),
            loop=self.loop_cb.isChecked(),
            auto_pause=self.autopause_cb.isChecked(),
            pause_on_battery=self.battery_cb.isChecked(),
            show_icons=self.icons_cb.isChecked(),
            manage_pcmanfm=self.pcmanfm_cb.isChecked(),
            frame_tools_bin=self.controller.settings.frame_tools_bin,
        )

    def _on_start(self) -> None:
        err = self.controller.start_wallpaper(self._collect_settings())
        if err:
            QMessageBox.warning(self, "frame-rust", err)
            return
        self.tray_icons_act.setChecked(self.icons_cb.isChecked())

    def _on_stop(self) -> None:
        self.controller.stop_wallpaper()

    def _toggle_from_tray(self) -> None:
        if self.controller.is_running():
            self._on_stop()
        else:
            self._on_start()

    def _sync_autostart(self, enabled: bool) -> None:
        if enabled:
            AUTOSTART_FILE.parent.mkdir(parents=True, exist_ok=True)
            script = Path(__file__).resolve()
            content = (
                "[Desktop Entry]\n"
                "Type=Application\n"
                "Name=frame-rust Live Wallpaper\n"
                f"Exec=python3 {script} --autostart\n"
                "Icon=preferences-desktop-wallpaper\n"
                "Terminal=false\n"
                "X-LXQt-Need-Tray=true\n"
            )
            AUTOSTART_FILE.write_text(content, encoding="utf-8")
        elif AUTOSTART_FILE.is_file():
            AUTOSTART_FILE.unlink()

    def update_state(self) -> None:
        running = self.controller.is_running()
        self.start_btn.setText("Restart Wallpaper" if running else "Start Wallpaper")
        self.stop_btn.setEnabled(running)
        self.tray_toggle_act.setText("Stop Wallpaper" if running else "Start Wallpaper")
        if running:
            name = Path(self.controller.settings.video_path).name
            self.status_label.setText(f"Running: {name} (auto-pause enabled)")
        else:
            self.status_label.setText("Stopped")

    def restore_from_tray(self) -> None:
        self.showNormal()
        self.raise_()
        self.activateWindow()

    def closeEvent(self, event: QCloseEvent) -> None:
        if not self._quitting and self.controller.is_running() and self.tray.isVisible():
            self.hide()
            event.ignore()
            return
        self.controller.stop_wallpaper()
        event.accept()

    def quit_app(self) -> None:
        self._quitting = True
        self.controller.stop_wallpaper()
        self.tray.hide()
        QApplication.quit()


def main() -> int:
    app = QApplication(sys.argv)
    app.setQuitOnLastWindowClosed(False)
    app.setApplicationName("frame-rust")

    window_ref: list[MainWindow] = []
    controller = WallpaperController(
        on_state_changed=lambda: window_ref[0].update_state() if window_ref else None
    )
    window = MainWindow(controller)
    window_ref.append(window)

    if "--autostart" in sys.argv and controller.settings.video_path:
        controller.start_wallpaper(controller.settings)
    else:
        window.show()

    return app.exec()


if __name__ == "__main__":
    raise SystemExit(main())
