//! Non-Windows stub for OS media session monitoring (`SmtcMediaMonitor`).
//!
//! To be replaced with an MPRIS (D-Bus) backend on Linux.

/// Playback state mapped to Wallpaper Engine's documented media event integers
/// (`PLAYBACK_STOPPED = 0`, `PLAYBACK_PLAYING = 1`, `PLAYBACK_PAUSED = 2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaPlaybackState {
    /// No active media session or playback stopped (`0`).
    #[default]
    Stopped = 0,
    /// Media is actively playing (`1`).
    Playing = 1,
    /// Media is paused (`2`).
    Paused = 2,
}

impl MediaPlaybackState {
    /// Returns the integer state value expected by Wallpaper Engine's
    /// `mediaPlaybackChanged(event.state)` and `wallpaperRegisterMediaStatusListener`.
    #[must_use]
    pub const fn as_we_u32(self) -> u32 {
        self as u32
    }
}

/// Snapshot of currently playing media metadata, playback state, and timeline.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaMetadataSnapshot {
    /// Track title (`event.title`).
    pub title: String,
    /// Track artist (`event.artist`).
    pub artist: String,
    /// Subtitle (`event.subTitle`).
    pub sub_title: String,
    /// Album title (`event.albumTitle`).
    pub album_title: String,
    /// Album artist (`event.albumArtist`).
    pub album_artist: String,
    /// Current playback state (`0=Stopped`, `1=Playing`, `2=Paused`).
    pub state: MediaPlaybackState,
    /// Current playback position in seconds.
    pub position_sec: f64,
    /// Total track duration in seconds.
    pub duration_sec: f64,
}

impl MediaMetadataSnapshot {
    /// Returns `true` if track metadata or playback state differs (ignoring timeline position ticks).
    #[must_use]
    pub fn metadata_or_state_differs(&self, other: &Self) -> bool {
        self.title != other.title
            || self.artist != other.artist
            || self.sub_title != other.sub_title
            || self.album_title != other.album_title
            || self.album_artist != other.album_artist
            || self.state != other.state
    }
}

/// Placeholder media monitor on non-Windows platforms.
#[derive(Debug, Default)]
pub struct SmtcMediaMonitor;

impl SmtcMediaMonitor {
    /// Creates an inactive media monitor stub.
    #[must_use]
    pub fn start() -> Self {
        Self
    }

    /// Always returns `None` on non-Windows platforms until MPRIS support is added.
    #[must_use]
    pub fn snapshot_if_changed(&self, _last_rev: &mut u64) -> Option<MediaMetadataSnapshot> {
        None
    }

    /// Always returns `None` on non-Windows platforms until MPRIS support is added.
    #[must_use]
    pub fn timeline_if_changed(&self, _last_rev: &mut u64) -> Option<(f64, f64)> {
        None
    }

    /// Returns a default stopped snapshot.
    #[must_use]
    pub fn latest(&self) -> MediaMetadataSnapshot {
        MediaMetadataSnapshot::default()
    }

    /// No-op stop method matching the Windows API.
    pub fn stop(&mut self) {}
}
