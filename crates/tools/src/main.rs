//! Developer CLI utilities and wallpaper worker (`frame-tools`).

#[cfg(not(windows))]
mod linux_main;
#[cfg(windows)]
mod live2d;
#[cfg(windows)]
mod phase3;
mod phase4a;
#[cfg(windows)]
mod phase4b;
#[cfg(windows)]
mod phase5;
#[cfg(windows)]
mod win_main;

#[cfg(windows)]
pub(crate) use win_main::*;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    win_main::run()
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    linux_main::run()
}
