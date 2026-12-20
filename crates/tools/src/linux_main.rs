//! Linux CLI entry point for `frame-tools`.
//!
//! Provides cross-platform asset/shader/render tools plus an X11 desktop live video
//! wallpaper runner (LXQt / Openbox / EWMH-compliant window managers via `libmpv.so.2`).

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use frame_render::{
    GpuContext, GpuContextConfig, GpuPowerProfile, GraphicsBackendPreference, Live2DRenderer,
    SceneAssetSource, SceneRenderer, compare_png_files, parse_live2d_bg_color,
};
use frame_scene::{AppSettings, scan_wallpaper_library};
use frame_video::{MpvLibrary, MpvRenderBackend, VideoPlayer, VideoPlayerConfig, VideoScaleMode};

use crate::phase4a;

pub fn run() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("help");

    let result = match cmd {
        "probe-x11" => cmd_probe_x11(),
        "run-video" => cmd_run_video(&args[1..]),
        "run-live2d" => cmd_run_live2d(&args[1..]),
        "pkg-extract" => phase4a::cmd_pkg_extract(&args[1..]),
        "tex-to-png" => phase4a::cmd_tex_to_png(&args[1..]),
        "scene-dump" => phase4a::cmd_scene_dump(&args[1..]),
        "shader-audit" => phase4a::cmd_shader_audit(&args[1..]),
        "render-scene" => cmd_render_scene(&args[1..]),
        "render-live2d" => cmd_render_live2d(&args[1..]),
        "compare" => cmd_compare(&args[1..]),
        "list-library" => cmd_list_library(),
        "show-config" => cmd_show_config(),
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        other => {
            eprintln!("Unknown subcommand on Linux: {other}");
            print_help();
            Err(format!("unknown command: {other}"))
        }
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "\
frame-tools (Linux) — live wallpaper engine CLI & X11 video runner

USAGE:
  frame-tools <COMMAND> [ARGS...]

COMMANDS:
  probe-x11                           Inspect active X11 display and screen geometry
  run-video <file> [OPTIONS]          Play a looping video wallpaper on X11 desktop (libmpv)
      --seconds <N>                   Stop automatically after N seconds (0 = until Ctrl+C)
      --scale <fill|fit|stretch|center>  Aspect scaling mode (default: fill)
      --backend <auto|vaapi|vaapi-copy|sw>  mpv hwdec backend (default: auto)
      --no-pause                      Disable auto-pause on fullscreen/maximized apps
      --pause-on-battery              Pause automatically when running on battery power
      --stats                         Print live mpv hwdec/FPS telemetry every 3 seconds
      --unmute                        Start with audio unmuted
      --no-loop                       Do not loop video
  run-live2d <model3.json> [OPTIONS]  Run a Live2D Cubism 3/4/5 wallpaper on X11 via Vulkan
      --fps <N>                       Target frame rate (default: 30)
      --bg-color <#RRGGBB>            Background color (default: #161820)
      --seconds <N>                   Stop automatically after N seconds (0 = until Ctrl+C)
      --no-pause                      Disable auto-pause on fullscreen/maximized apps
      --pause-on-battery              Pause automatically when running on battery power
  pkg-extract <scene.pkg> <out_dir>   Extract Wallpaper Engine .pkg archive
  tex-to-png <file.tex> <out_dir>     Convert Wallpaper Engine .tex to PNG
  scene-dump <scene_dir>              Inspect scene.json / project.json structure
  shader-audit [assets_dir]           Audit GLSL -> WGSL shader compilation
  render-scene <scene_dir> [OPTIONS]  Render a WE scene offscreen via Vulkan to PNG
      --out <path.png>                Output PNG path (default: out.png)
      --size <WxH>                    Resolution (default: 1280x720)
      --time <sec>                    Timestamp in seconds (default: 0.0)
  render-live2d <model3|dir> [OPTIONS] Render a Live2D Cubism 3/4/5 model via Vulkan to PNG
      --out <path.png>                Output PNG path (default: live2d.png)
      --size <WxH>                    Resolution (default: 1024x1024)
  compare <ref.png> <cand.png>        Compute PSNR / SSIM diff between two PNGs
      --diff-out <path.png>           Optional amplified diff PNG path
  list-library                        List discovered Steam Workshop / local wallpapers
  show-config                         Print resolved config path and current settings"
    );
}

#[cfg(target_os = "linux")]
fn cmd_probe_x11() -> Result<(), String> {
    let info = frame_desktop_host::probe_x11()?;
    println!("X11 display reachable:");
    println!("  screen:      {}", info.screen_num);
    println!("  root window: 0x{:x}", info.root_window);
    println!("  resolution:  {}x{}", info.width, info.height);
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn cmd_probe_x11() -> Result<(), String> {
    Err("probe-x11 is only supported on Linux".to_string())
}

#[cfg(target_os = "linux")]
fn cmd_run_video(args: &[String]) -> Result<(), String> {
    let video_path = args
        .first()
        .filter(|s| !s.starts_with("--"))
        .ok_or_else(|| "usage: frame-tools run-video <video_file> [options]".to_string())?;
    let path = PathBuf::from(video_path);
    if !path.is_file() {
        return Err(format!("video file not found: {}", path.display()));
    }

    let seconds = parse_u64_flag(&args[1..], "--seconds", 0);
    let scale_str = parse_str_flag(&args[1..], "--scale").unwrap_or("fill");
    let scale_mode = VideoScaleMode::parse(scale_str)
        .ok_or_else(|| format!("invalid --scale value: {scale_str}"))?;
    let backend_str = parse_str_flag(&args[1..], "--backend").unwrap_or("auto");
    let backend = MpvRenderBackend::parse(backend_str)
        .ok_or_else(|| format!("invalid --backend value: {backend_str}"))?;
    let muted = !has_flag(&args[1..], "--unmute");
    let loop_file = !has_flag(&args[1..], "--no-loop");
    let auto_pause = !has_flag(&args[1..], "--no-pause");
    let pause_on_battery = has_flag(&args[1..], "--pause-on-battery");
    let show_stats = has_flag(&args[1..], "--stats");

    let mpv_lib = MpvLibrary::load(None).map_err(|e| format!("failed to load libmpv: {e}"))?;
    let mut win = frame_desktop_host::X11DesktopWindow::create_desktop_window()?;

    let config = VideoPlayerConfig {
        backend,
        scale_mode,
        muted,
        loop_file,
        ..VideoPlayerConfig::default()
    };
    let mut player = VideoPlayer::attach_to_hwnd(&mpv_lib, win.window_id() as isize, config)
        .map_err(|e| format!("failed to initialize libmpv player: {e}"))?;
    player
        .load_file(&path)
        .map_err(|e| format!("failed to load video `{}`: {e}", path.display()))?;

    println!(
        "Playing video wallpaper `{}` on X11 window 0x{:x} ({}x{}). auto_pause={} battery_pause={}. Press Ctrl+C to stop.",
        path.display(),
        win.window_id(),
        win.width(),
        win.height(),
        auto_pause,
        pause_on_battery
    );

    let running = Arc::new(AtomicBool::new(true));
    let running_sig = Arc::clone(&running);
    let _ = ctrlc::set_handler(move || {
        running_sig.store(false, Ordering::SeqCst);
    });

    let start = Instant::now();
    let mut last_policy_check = Instant::now();
    let mut last_battery_check = Instant::now();
    let mut last_stats = Instant::now();
    let mut on_battery = pause_on_battery && frame_desktop_host::query_on_battery_linux();
    let mut is_paused = false;
    let deadline = (seconds > 0).then_some(Duration::from_secs(seconds));
    while running.load(Ordering::SeqCst) {
        let pumped = win.pump_events_ex();
        if !pumped.keep_running || player.drain_events() {
            break;
        }
        if let Some((rx, ry)) = pumped.right_click {
            use std::io::Write;
            println!("[event] right-click {rx} {ry}");
            let _ = std::io::stdout().flush();
        }
        if pause_on_battery && last_battery_check.elapsed() >= Duration::from_secs(10) {
            last_battery_check = Instant::now();
            on_battery = frame_desktop_host::query_on_battery_linux();
        }
        if (auto_pause || pause_on_battery)
            && last_policy_check.elapsed() >= Duration::from_millis(350)
        {
            last_policy_check = Instant::now();
            let should_pause = (pause_on_battery && on_battery)
                || (auto_pause && win.is_active_window_occluding());
            if should_pause != is_paused {
                is_paused = should_pause;
                if let Err(err) = player.set_paused(is_paused) {
                    eprintln!("[pause] failed to toggle pause: {err}");
                } else if is_paused {
                    let reason = if pause_on_battery && on_battery {
                        "on battery"
                    } else {
                        "fullscreen/maximized app active"
                    };
                    println!("[pause] paused ({reason})");
                } else {
                    println!("[pause] resumed");
                }
            }
        }
        if show_stats && !is_paused && last_stats.elapsed() >= Duration::from_secs(3) {
            last_stats = Instant::now();
            let s = player.query_stats();
            println!(
                "[stats] hwdec={} vo={} res={}x{} fps={:.1} dropped={}",
                s.active_hwdec.as_deref().unwrap_or("none"),
                s.active_vo.as_deref().unwrap_or("?"),
                s.video_width.unwrap_or(0),
                s.video_height.unwrap_or(0),
                s.estimated_fps.unwrap_or(0.0),
                s.dropped_frames.unwrap_or(0),
            );
        }
        if let Some(limit) = deadline
            && start.elapsed() >= limit
        {
            break;
        }
        let sleep_ms = if is_paused { 250 } else { 100 };
        thread::sleep(Duration::from_millis(sleep_ms));
    }

    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn cmd_run_video(_args: &[String]) -> Result<(), String> {
    Err("run-video X11 desktop runner is only supported on Linux".to_string())
}

#[cfg(target_os = "linux")]
fn cmd_run_live2d(args: &[String]) -> Result<(), String> {
    let model_path = args
        .first()
        .filter(|s| !s.starts_with("--"))
        .ok_or_else(|| "usage: frame-tools run-live2d <model3.json> [options]".to_string())?;
    let path = PathBuf::from(model_path);
    if !path.is_file() {
        return Err(format!("Live2D model file not found: {}", path.display()));
    }

    let fps = parse_u64_flag(&args[1..], "--fps", 30).clamp(1, 144);
    let seconds = parse_u64_flag(&args[1..], "--seconds", 0);
    let auto_pause = !has_flag(&args[1..], "--no-pause");
    let pause_on_battery = has_flag(&args[1..], "--pause-on-battery");
    let bg_color = parse_str_flag(&args[1..], "--bg-color")
        .and_then(parse_live2d_bg_color)
        .unwrap_or([0.086, 0.094, 0.125]);

    let mut win = frame_desktop_host::X11DesktopWindow::create_desktop_window()?;
    let cfg = GpuContextConfig {
        backend: GraphicsBackendPreference::Vulkan,
        power_profile: GpuPowerProfile::LowPower,
        allow_software_fallback: true,
        ..GpuContextConfig::default()
    };
    let instance = GpuContext::create_instance(cfg);
    // SAFETY: `surface` is created from `win` and dropped before `win` returns.
    let surface = instance
        .create_surface(&win)
        .map_err(|e| format!("failed to create Vulkan X11 surface: {e}"))?;
    let gpu = GpuContext::new(instance, Some(&surface), cfg)
        .map_err(|e| format!("failed to create Vulkan GPU context: {e}"))?;

    let mut cur_w = u32::from(win.width().max(1));
    let mut cur_h = u32::from(win.height().max(1));
    let mut surf_cfg = gpu
        .build_unorm_surface_config(&surface, cur_w, cur_h)
        .map_err(|e| format!("failed to configure Vulkan surface: {e}"))?;
    surface.configure(gpu.device(), &surf_cfg);

    let mut renderer = Live2DRenderer::load(&gpu, &path, surf_cfg.format, bg_color, None)
        .map_err(|e| format!("failed to load Live2D model `{}`: {e}", path.display()))?;

    println!(
        "Running Live2D wallpaper `{}` on X11 window 0x{:x} ({cur_w}x{cur_h} @ {fps} FPS). Press Ctrl+C to stop.",
        path.display(),
        win.window_id()
    );

    let running = Arc::new(AtomicBool::new(true));
    let running_sig = Arc::clone(&running);
    let _ = ctrlc::set_handler(move || {
        running_sig.store(false, Ordering::SeqCst);
    });

    let frame_interval = Duration::from_secs_f64(1.0 / fps as f64);
    let start = Instant::now();
    let mut last_frame = Instant::now();
    let mut last_policy_check = Instant::now();
    let mut last_battery_check = Instant::now();
    let mut on_battery = pause_on_battery && frame_desktop_host::query_on_battery_linux();
    let mut is_paused = false;
    let deadline = (seconds > 0).then_some(Duration::from_secs(seconds));

    while running.load(Ordering::SeqCst) {
        let pumped = win.pump_events_ex();
        if !pumped.keep_running {
            break;
        }
        if let Some((rx, ry)) = pumped.right_click {
            use std::io::Write;
            println!("[event] right-click {rx} {ry}");
            let _ = std::io::stdout().flush();
        }
        if let Some(limit) = deadline
            && start.elapsed() >= limit
        {
            break;
        }
        if pause_on_battery && last_battery_check.elapsed() >= Duration::from_secs(10) {
            last_battery_check = Instant::now();
            on_battery = frame_desktop_host::query_on_battery_linux();
        }
        if (auto_pause || pause_on_battery)
            && last_policy_check.elapsed() >= Duration::from_millis(350)
        {
            last_policy_check = Instant::now();
            let should_pause = (pause_on_battery && on_battery)
                || (auto_pause && win.is_active_window_occluding());
            if should_pause != is_paused {
                is_paused = should_pause;
                if is_paused {
                    let reason = if pause_on_battery && on_battery {
                        "on battery"
                    } else {
                        "fullscreen/maximized app active"
                    };
                    println!("[pause] paused ({reason})");
                } else {
                    last_frame = Instant::now();
                    println!("[pause] resumed");
                }
            }
        }
        if is_paused {
            thread::sleep(Duration::from_millis(200));
            continue;
        }

        let new_w = u32::from(win.width().max(1));
        let new_h = u32::from(win.height().max(1));
        if new_w != cur_w || new_h != cur_h {
            cur_w = new_w;
            cur_h = new_h;
            surf_cfg.width = cur_w;
            surf_cfg.height = cur_h;
            surface.configure(gpu.device(), &surf_cfg);
        }

        if let Some((nx, ny)) = win.query_pointer_norm() {
            renderer.set_mouse_norm(nx, ny);
        }

        let now = Instant::now();
        let dt = now.duration_since(last_frame).as_secs_f32().clamp(0.0, 0.1);
        last_frame = now;
        renderer.step(dt);

        let (frame, reconfigure_after) = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex) => (Some(tex), false),
            wgpu::CurrentSurfaceTexture::Suboptimal(tex) => (Some(tex), true),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                surface.configure(gpu.device(), &surf_cfg);
                (None, false)
            }
            _ => (None, false),
        };
        if let Some(frame) = frame {
            let view = frame
                .texture
                .create_view(&wgpu::TextureViewDescriptor::default());
            renderer.render_to_view(&gpu, &view, cur_w, cur_h);
            gpu.queue().present(frame);
            if reconfigure_after {
                surface.configure(gpu.device(), &surf_cfg);
            }
        }

        let spent = now.elapsed();
        if spent < frame_interval {
            thread::sleep(frame_interval - spent);
        }
    }

    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn cmd_run_live2d(_args: &[String]) -> Result<(), String> {
    Err("run-live2d X11 desktop runner is only supported on Linux".to_string())
}

fn cmd_render_scene(args: &[String]) -> Result<(), String> {
    let dir = args
        .first()
        .filter(|s| !s.starts_with("--"))
        .ok_or_else(|| {
            "usage: frame-tools render-scene <scene_dir> [--out path.png] [--size WxH] [--time sec]"
                .to_string()
        })?;
    let out = PathBuf::from(parse_str_flag(&args[1..], "--out").unwrap_or("out.png"));
    let (width, height) = parse_size_flag(&args[1..], "--size", (1280, 720))?;
    let time_sec = parse_f32_flag(&args[1..], "--time", 0.0);

    let gpu = create_vulkan_gpu_context()?;
    let assets = SceneAssetSource::open(Path::new(dir), None)
        .map_err(|e| format!("failed to open scene `{dir}`: {e}"))?;
    let renderer = SceneRenderer::load_offscreen(&gpu, &assets)
        .map_err(|e| format!("failed to load scene: {e}"))?;
    let rgba = renderer
        .render_to_rgba(&gpu, width, height, time_sec, None)
        .map_err(|e| format!("failed to render scene: {e}"))?;
    save_rgba_png(&out, width, height, &rgba)?;
    println!(
        "Rendered scene ({width}x{height} @ {time_sec}s) -> {}",
        out.display()
    );
    Ok(())
}

fn cmd_render_live2d(args: &[String]) -> Result<(), String> {
    let target = args
        .first()
        .filter(|s| !s.starts_with("--"))
        .ok_or_else(|| {
            "usage: frame-tools render-live2d <model3.json|dir> [--out path.png] [--size WxH]"
                .to_string()
        })?;
    let out = PathBuf::from(parse_str_flag(&args[1..], "--out").unwrap_or("live2d.png"));
    let (width, height) = parse_size_flag(&args[1..], "--size", (1024, 1024))?;

    let gpu = create_vulkan_gpu_context()?;
    let mut renderer =
        Live2DRenderer::load_offscreen(&gpu, Path::new(target), [0.1, 0.1, 0.12], None)
            .map_err(|e| format!("failed to load Live2D model `{target}`: {e}"))?;
    let rgba = renderer
        .render_to_rgba(&gpu, width, height)
        .map_err(|e| format!("failed to render Live2D model: {e}"))?;
    save_rgba_png(&out, width, height, &rgba)?;
    println!("Rendered Live2D ({width}x{height}) -> {}", out.display());
    Ok(())
}

fn cmd_compare(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err(
            "usage: frame-tools compare <ref.png> <cand.png> [--diff-out path.png]".to_string(),
        );
    }
    let diff_out = parse_str_flag(&args[2..], "--diff-out").map(Path::new);
    let report = compare_png_files(Path::new(&args[0]), Path::new(&args[1]), diff_out)
        .map_err(|e| format!("compare failed: {e}"))?;
    println!("{report:#?}");
    Ok(())
}

fn cmd_list_library() -> Result<(), String> {
    let settings = AppSettings::load_or_default(&AppSettings::default_path())?;
    let scan = scan_wallpaper_library(&settings.extra_library_dirs, None);
    println!("Discovered {} wallpaper(s):", scan.entries.len());
    for entry in scan.entries {
        println!(
            "  [{}] {} ({}) -> {}",
            entry.id,
            entry.title,
            entry.type_label(),
            entry.dir.display()
        );
    }
    Ok(())
}

fn cmd_show_config() -> Result<(), String> {
    let path = AppSettings::default_path();
    let settings = AppSettings::load_or_default(&path)?;
    println!("Config path: {}", path.display());
    println!("{settings:#?}");
    Ok(())
}

fn create_vulkan_gpu_context() -> Result<GpuContext, String> {
    let cfg = GpuContextConfig {
        backend: GraphicsBackendPreference::Vulkan,
        power_profile: GpuPowerProfile::LowPower,
        allow_software_fallback: true,
        ..GpuContextConfig::default()
    };
    let instance = GpuContext::create_instance(cfg);
    GpuContext::new(instance, None, cfg)
        .map_err(|e| format!("failed to create Vulkan GPU context: {e}"))
}

fn save_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory `{}`: {e}", parent.display()))?;
    }
    let img = image::RgbaImage::from_raw(width, height, rgba.to_vec())
        .ok_or_else(|| format!("invalid RGBA buffer size for {width}x{height}"))?;
    img.save(path)
        .map_err(|e| format!("failed to save PNG `{}`: {e}", path.display()))
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn parse_str_flag<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().map(String::as_str);
        }
    }
    None
}

fn parse_u64_flag(args: &[String], flag: &str, default_val: u64) -> u64 {
    parse_str_flag(args, flag)
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(default_val)
}

fn parse_f32_flag(args: &[String], flag: &str, default_val: f32) -> f32 {
    parse_str_flag(args, flag)
        .and_then(|v| v.parse::<f32>().ok())
        .unwrap_or(default_val)
}

fn parse_size_flag(
    args: &[String],
    flag: &str,
    default_val: (u32, u32),
) -> Result<(u32, u32), String> {
    let Some(raw) = parse_str_flag(args, flag) else {
        return Ok(default_val);
    };
    let (w, h) = raw
        .split_once('x')
        .ok_or_else(|| format!("invalid --size `{raw}`, expected WxH"))?;
    let width = w
        .parse::<u32>()
        .map_err(|_| format!("invalid width in --size `{raw}`"))?;
    let height = h
        .parse::<u32>()
        .map_err(|_| format!("invalid height in --size `{raw}`"))?;
    Ok((width, height))
}
