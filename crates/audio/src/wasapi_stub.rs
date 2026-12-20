//! Non-Windows stub for `WasapiLoopbackCapture` and `OtherAudioMonitor`.
//!
//! To be replaced with a PipeWire / PulseAudio loopback backend on Linux.

use crate::fft::AudioSpectrumSnapshot;

/// Placeholder loopback audio capture on non-Windows platforms.
#[derive(Debug, Default)]
pub struct WasapiLoopbackCapture;

impl WasapiLoopbackCapture {
    /// Creates an inactive audio capture stub.
    #[must_use]
    pub fn start() -> Self {
        Self
    }

    /// No-op on non-Windows platforms until a native audio backend is implemented.
    pub fn set_paused(&self, _paused: bool) {}

    /// Returns a silent spectrum snapshot.
    #[must_use]
    pub fn snapshot(&self) -> AudioSpectrumSnapshot {
        AudioSpectrumSnapshot::default()
    }

    /// No-op stop method matching the Windows API.
    pub fn stop(&mut self) {}
}

/// Placeholder monitor for other applications playing audio on non-Windows platforms.
#[derive(Debug, Default)]
pub struct OtherAudioMonitor;

impl OtherAudioMonitor {
    /// Creates an inactive monitor stub.
    #[must_use]
    pub fn start() -> Self {
        Self
    }

    /// Always returns `false` on non-Windows platforms until MPRIS/PipeWire monitoring is added.
    #[must_use]
    pub fn is_other_app_playing(&self) -> bool {
        false
    }

    /// No-op stop method matching the Windows API.
    pub fn stop(&mut self) {}
}
