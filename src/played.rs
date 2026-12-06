//! Songs that have been played, kept with the little a listing needs (title,
//! artists, cover), newest first. The record behind pinning a played song's
//! cover in the thumbnail cache: the songs a listener plays often stay on
//! disk, quick to show, instead of being fetched again or trimmed away.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::model::{self, Track};

const FILE: &str = "played.json";
/// Songs kept; older plays past this fall off.
const MAX_SONGS: usize = 500;

#[derive(Clone, Serialize, Deserialize)]
pub struct PlayedSong {
    /// The video id of the song that played.
    pub id: String,
    pub title: String,
    /// The artists as one line, as listings show them.
    pub artists: String,
    /// The cover's base thumbnail URL (before any size is asked for).
    pub cover: Option<String>,
    /// Seconds, when the listing knew it.
    pub duration: Option<u32>,
    /// Unix seconds of the most recent play.
    pub played_at: u64,
}

/// The songs played, newest first. Empty when none were recorded (or the file
/// is unreadable: the store is a cache, never worth failing over).
pub fn load(data_dir: &Path) -> Vec<PlayedSong> {
    let Ok(bytes) = std::fs::read(data_dir.join(FILE)) else { return Vec::new() };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

/// Record a play of `track`: it becomes the newest entry, and the store is
/// rewritten capped at [`MAX_SONGS`].
pub fn record(data_dir: &Path, track: &Track) {
    let mut songs = load(data_dir);
    songs.retain(|s| s.id != track.id);
    songs.insert(
        0,
        PlayedSong {
            id: track.id.clone(),
            title: track.title.clone(),
            artists: track.artist_line(),
            cover: model::pick(&track.thumbs, 544).map(str::to_owned),
            duration: track.duration,
            played_at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
        },
    );
    songs.truncate(MAX_SONGS);
    let Ok(json) = serde_json::to_vec(&songs) else { return };
    let file = data_dir.join(FILE);
    let tmp = file.with_extension("json.tmp");
    if std::fs::write(&tmp, json).is_ok() {
        let _ = std::fs::rename(&tmp, &file);
    }
}
