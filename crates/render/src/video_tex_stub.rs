//! Non-Windows stub for `VideoTexturePlayer` (embedded MP4 `.tex` video textures).
//!
//! To be replaced with an FFmpeg/VAAPI or GStreamer decoder on Linux.

use crate::context::GpuContext;
use crate::texture::GpuTexture;

/// Placeholder embedded MP4 texture player on non-Windows platforms.
pub struct VideoTexturePlayer;

impl VideoTexturePlayer {
    /// Returns an unsupported-platform error on non-Windows targets.
    pub fn from_mp4_bytes(
        _gpu: &GpuContext,
        _mp4_bytes: &[u8],
        _flags_raw: u32,
        _label: &str,
    ) -> Result<(Self, GpuTexture), String> {
        Err("embedded MP4 .tex decoding is not yet implemented on this platform".to_string())
    }

    /// Width of the decoded video texture.
    #[must_use]
    pub const fn width(&self) -> u32 {
        0
    }

    /// Height of the decoded video texture.
    #[must_use]
    pub const fn height(&self) -> u32 {
        0
    }

    /// No-op seek stub.
    pub fn request_time(&self, _time_sec: f32) {}

    /// No-op upload stub.
    pub fn upload_ready(
        &self,
        _gpu: &GpuContext,
        _encoder: &mut wgpu::CommandEncoder,
        _target: &GpuTexture,
    ) {
    }
}
