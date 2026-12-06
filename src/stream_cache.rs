//! Streams that arrived whole while playing, kept on disk: a song whose
//! buffer filled completely is promoted here, and the next play of it starts
//! from the disk copy instead of resolving (and re-downloading) a fresh URL.
//! That is also what carries playback over a brief loss of network on a
//! replay. Not the downloads folder: nothing here was explicitly saved, it
//! is a cache (Settings › Storage clears it), trimmed least-recently-used
//! first to a budget.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::stream::Shared;

/// The folder in the data folder holding the cached streams.
pub const DIR: &str = "streamcache";
/// The cache is trimmed to this, least recently used first.
const BUDGET: u64 = 512 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Meta {
    duration_ms: u64,
    loudness_db: Option<f32>,
    /// Byte length of the audio file, checked on load.
    size: u64,
}

/// The paths of a cached stream: the audio, and its metadata sidecar.
fn paths(data_dir: &Path, video_id: &str) -> (PathBuf, PathBuf) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    video_id.hash(&mut h);
    let base = data_dir.join(DIR).join(format!("{:016x}", h.finish()));
    (base.with_extension("audio"), base.with_extension("json"))
}

/// A cached stream for `video_id`, as a complete buffer, when one is on disk
/// and intact. A hit touches both files, so trimming drops the streams not
/// played for longest.
pub fn load(data_dir: &Path, video_id: &str) -> Option<Arc<Shared>> {
    let (audio, sidecar) = paths(data_dir, video_id);
    let meta: Meta = serde_json::from_slice(&std::fs::read(&sidecar).ok()?).ok()?;
    let bytes = std::fs::read(&audio).ok()?;
    if bytes.len() as u64 != meta.size {
        return None;
    }
    for file in [&audio, &sidecar] {
        let _ = std::fs::File::options().write(true).open(file).and_then(|f| f.set_modified(std::time::SystemTime::now()));
    }
    Some(Shared::from_bytes(bytes, meta.duration_ms, meta.loudness_db))
}

/// Keep a fully buffered stream on disk for its next play.
pub fn store(data_dir: &Path, video_id: &str, bytes: &[u8], duration_ms: u64, loudness_db: Option<f32>) {
    let dir = data_dir.join(DIR);
    let _ = std::fs::create_dir_all(&dir);
    let (audio, sidecar) = paths(data_dir, video_id);
    let part = audio.with_extension("part");
    if std::fs::write(&part, bytes).and_then(|()| std::fs::rename(&part, &audio)).is_err() {
        return;
    }
    let meta = Meta { duration_ms, loudness_db, size: bytes.len() as u64 };
    if let Ok(json) = serde_json::to_vec(&meta) {
        let tmp = sidecar.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &sidecar);
        }
    }
    trim(&dir);
}

/// Keep the cache under its budget, dropping the least recently played
/// streams (audio and sidecar together).
fn trim(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = rd
        .flatten()
        .filter(|f| f.path().extension().is_some_and(|e| e == "audio"))
        .filter_map(|f| {
            let m = f.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), f.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, len, path) in files {
        if total <= BUDGET {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
        let _ = std::fs::remove_file(path.with_extension("json"));
    }
}
