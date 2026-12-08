//! egui loaders for `https://` thumbnails: the download (on the backend runtime), and
//! the textures made from them, kept under a memory budget.
//!
//! Reusing the backend's reqwest client avoids a second HTTP/TLS stack in the binary.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::load::{Bytes, BytesLoadResult, BytesLoader, BytesPoll, ImagePoll, LoadError, SizeHint, SizedTexture, TextureLoadResult, TextureLoader, TexturePoll};
use egui::{TextureHandle, TextureOptions, Vec2};

use crate::backend::Backend;

/// A failed download is tried again when it's next needed after this long.
const RETRY_AFTER: Duration = Duration::from_secs(30);
/// Thumbnails up to this size are also kept on disk, so the next launch shows them at
/// once (the account picture, playlist covers, the home feed).
const DISK_MAX_FILE: usize = 256 * 1024;
/// The disk cache is trimmed to this, oldest first, at launch.
const DISK_BUDGET: u64 = 64 * 1024 * 1024;
/// A page full of covers doesn't ask for them all at once.
const MAX_DOWNLOADS: usize = 8;
/// Downloaded pictures not made into textures yet, kept in memory.
const BYTES_BUDGET: usize = 32 * 1024 * 1024;

enum Entry {
    Pending,
    Ready(Arc<[u8]>, Option<String>),
    Failed(String, Instant),
}

fn is_http(uri: &str) -> bool {
    uri.starts_with("https://") || uri.starts_with("http://")
}

/// このアプリがデコードできる画像 (JPEG / PNG / WebP) のマジックバイトを持つか。
/// 中継や CDN が 200 でエラーページ等の画像でない本文を返すことがあり、それを
/// そのまま Ready として保持すると、デコード側のキャッシュに失敗が残り続け、
/// ディスクキャッシュにも書かれるため、そのカバーは再起動後も含めて二度と
/// 読み込まれなくなる。画像でない本文はダウンロード失敗として扱い、保持しない。
fn looks_like_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xff\xd8\xff") // JPEG
        || bytes.starts_with(b"\x89PNG\r\n\x1a\n") // PNG
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP") // WebP
}

/// Whether a picture that passes the magic-byte check is nonetheless not a cover:
/// (nearly) a single flat colour, white included. A relay or CDN sometimes
/// answers a cover request with a blank image; kept, it would sit in the disk
/// cache for good — reads touch its mtime, so trimming never drops it and the
/// bytes are never fetched again — and the cover shows white forever. The bar
/// is strict (the whole picture's per-channel range within a few values of one
/// colour, read off a downscaled copy so a small mark on a plain field still
/// spreads over enough pixels to count), so a genuinely minimal cover is not
/// mistaken for a blank one.
fn is_solid_image(bytes: &[u8]) -> bool {
    let Ok(img) = image::load_from_memory(bytes) else { return false };
    let small = img.thumbnail(48, 48).to_rgb8();
    let (mut lo, mut hi) = ([u8::MAX; 3], [0u8; 3]);
    for p in small.pixels() {
        for c in 0..3 {
            lo[c] = lo[c].min(p[c]);
            hi[c] = hi[c].max(p[c]);
        }
    }
    (0..3).all(|c| hi[c] - lo[c] <= 8)
}

/// A downloaded song's cover, read from its file: this and the song's id.
pub const FILE_COVER: &str = "song-cover://";

pub struct HttpImages {
    backend: Backend,
    cache: Arc<Mutex<HashMap<String, Entry>>>,
    dir: std::path::PathBuf,
    /// Downloads wait for one of these.
    turns: Arc<tokio::sync::Semaphore>,
}

impl HttpImages {
    pub fn new(backend: Backend) -> Self {
        let dir = backend.data_dir().join("thumbs");
        let _ = std::fs::create_dir_all(&dir);
        trim(&dir);
        Self { backend, cache: Default::default(), dir, turns: Arc::new(tokio::sync::Semaphore::new(MAX_DOWNLOADS)) }
    }
}

/// A download's outcome, unless `uri` was forgotten while in flight. Pictures that never
/// become a texture (one that can't be decoded) would otherwise stay: past the budget,
/// others go. One still wanted just comes again, mostly from the disk.
fn store(cache: &Mutex<HashMap<String, Entry>>, uri: &str, entry: Entry) {
    let mut cache = cache.lock().unwrap();
    let Some(slot) = cache.get_mut(uri) else { return };
    *slot = entry;
    let mut total: usize = cache.values().map(|e| if let Entry::Ready(b, _) = e { b.len() } else { 0 }).sum();
    if total <= BYTES_BUDGET {
        return;
    }
    cache.retain(|k, e| {
        let Entry::Ready(b, _) = e else { return true };
        if total <= BYTES_BUDGET || k == uri {
            return true;
        }
        total -= b.len();
        false
    });
}

/// Where `uri` is kept on disk. Thumbnail URLs change when the picture does.
fn disk_path(dir: &std::path::Path, uri: &str) -> std::path::PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    uri.hash(&mut h);
    dir.join(format!("{:016x}", h.finish()))
}

/// The file in the thumbs folder listing cover URIs pinned against trimming
/// (the covers of songs that have been played: see [`pin_cover`]).
const PIN_FILE: &str = "pinned.txt";
/// Lines kept in the pin list when it is pruned back (the newest ones).
const PIN_KEEP: usize = 4096;

/// The file names pinned covers are kept under, read from the pin list.
fn pinned_names(dir: &std::path::Path) -> std::collections::HashSet<std::ffi::OsString> {
    let Ok(list) = std::fs::read_to_string(dir.join(PIN_FILE)) else { return Default::default() };
    list.lines()
        .filter(|l| !l.is_empty())
        .map(|uri| disk_path(dir, uri).file_name().unwrap_or_default().to_os_string())
        .collect()
}

/// Pin a cover URI against the disk cache's trimming, so the picture stays on
/// disk however long it goes undrawn. Called when a song is played (the backend
/// pins every size the UI asks its cover at, so whichever copy is on disk is
/// the one kept).
pub fn pin_cover(data_dir: &std::path::Path, uri: &str) {
    let dir = data_dir.join("thumbs");
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(PIN_FILE);
    let mut lines: Vec<String> = std::fs::read_to_string(&file).map(|s| s.lines().map(str::to_owned).collect()).unwrap_or_default();
    if lines.iter().any(|l| l == uri) {
        return;
    }
    lines.push(uri.to_owned());
    if lines.len() > PIN_KEEP * 2 {
        lines.drain(..lines.len() - PIN_KEEP);
    }
    let _ = std::fs::write(&file, lines.join("\n"));
}

/// Whether `uri`'s picture is already in the disk cache.
pub fn cover_cached(data_dir: &std::path::Path, uri: &str) -> bool {
    disk_path(&data_dir.join("thumbs"), uri).exists()
}

/// Put a fetched cover into the disk cache under `uri`, unless a copy is there
/// already. For pinned covers, whose larger sizes the loader's own size cap
/// would keep off the disk. Returns whether a usable copy is on disk after.
pub fn store_cover(data_dir: &std::path::Path, uri: &str, bytes: &[u8]) -> bool {
    let dir = data_dir.join("thumbs");
    let file = disk_path(&dir, uri);
    if file.exists() {
        return true;
    }
    if !looks_like_image(bytes) || is_solid_image(bytes) {
        return false;
    }
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(&file, bytes).is_ok()
}

/// Keep the disk cache under its budget, dropping the least recently used files.
/// Pinned covers (and the pin list itself) are never dropped.
fn trim(dir: &std::path::Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let pinned = pinned_names(dir);
    let mut files: Vec<_> = rd
        .flatten()
        .filter_map(|f| {
            let m = f.metadata().ok()?;
            Some((m.modified().ok()?, m.len(), f.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    files.sort();
    for (_, len, path) in files {
        if total <= DISK_BUDGET {
            break;
        }
        if path.file_name().is_some_and(|n| n == PIN_FILE || pinned.contains(n)) {
            continue;
        }
        if std::fs::remove_file(path).is_ok() {
            total -= len;
        }
    }
}

impl BytesLoader for HttpImages {
    fn id(&self) -> &str {
        egui::generate_loader_id!(HttpImages)
    }

    fn load(&self, _ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        if !is_http(uri) && !uri.starts_with(FILE_COVER) {
            return Err(LoadError::NotSupported);
        }
        let mut cache = self.cache.lock().unwrap();
        match cache.get(uri) {
            Some(Entry::Ready(bytes, mime)) => {
                return Ok(BytesPoll::Ready {
                    size: None,
                    bytes: Bytes::Shared(bytes.clone()),
                    mime: mime.clone(),
                });
            }
            Some(Entry::Pending) => return Ok(BytesPoll::Pending { size: None }),
            Some(Entry::Failed(e, at)) if at.elapsed() < RETRY_AFTER => return Err(LoadError::Loading(e.clone())),
            Some(Entry::Failed(..)) | None => {}
        }
        cache.insert(uri.to_owned(), Entry::Pending);
        drop(cache);

        let (http, cache, uri, backend) =
            (self.backend.http(), self.cache.clone(), uri.to_owned(), self.backend.clone());
        let turns = self.turns.clone();
        let file = disk_path(&self.dir, &uri);
        self.backend.spawn(async move {
            // From the song's file, which is kept anyway: not copied to the disk cache.
            if let Some(id) = uri.strip_prefix(FILE_COVER).map(str::to_owned) {
                let entry = match tokio::task::spawn_blocking(move || crate::downloads::cover(&id)).await {
                    Ok(Some(bytes)) => Entry::Ready(Arc::from(bytes), None),
                    _ => Entry::Failed("no cover in the file".into(), Instant::now()),
                };
                store(&cache, &uri, entry);
                backend.wake();
                return;
            }
            if let Ok(bytes) = std::fs::read(&file) {
                if looks_like_image(&bytes) && !is_solid_image(&bytes) {
                    // Touch it, so trimming drops pictures that aren't used any more.
                    let _ = std::fs::File::options().write(true).open(&file).and_then(|f| f.set_modified(std::time::SystemTime::now()));
                    store(&cache, &uri, Entry::Ready(Arc::from(bytes), None));
                    backend.wake();
                    return;
                }
                // 使えない内容がキャッシュされている (画像でない応答や、白一色等の
                // 単色画像を掴んだ等): そのまま出すと表示が固定化するため、捨てて
                // ネットワークから取り直す。
                let _ = std::fs::remove_file(&file);
            }
            let res = async {
                let _turn = turns.acquire().await;
                let resp = http.get(&uri).send().await?.error_for_status()?;
                let mime = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                Ok::<_, reqwest::Error>((resp.bytes().await?, mime))
            }
            .await;
            let entry = match res {
                Ok((bytes, mime)) => {
                    if looks_like_image(&bytes) && !is_solid_image(&bytes) {
                        if bytes.len() <= DISK_MAX_FILE {
                            let _ = std::fs::write(&file, &bytes);
                        }
                        Entry::Ready(Arc::from(&bytes[..]), mime)
                    } else {
                        // 使えない応答 (中継のエラーページ等の画像でない本文や、
                        // 白一色等の単色画像): 保持すると表示の失敗が固定化する
                        // ため、失敗として扱い、RETRY_AFTER 後の再試行に委ねる。
                        // ディスクにも書かない。
                        Entry::Failed("response was not a usable image".to_owned(), Instant::now())
                    }
                }
                Err(e) => Entry::Failed(e.to_string(), Instant::now()),
            };
            store(&cache, &uri, entry);
            backend.wake();
        });
        Ok(BytesPoll::Pending { size: None })
    }

    fn forget(&self, uri: &str) {
        self.cache.lock().unwrap().remove(uri);
    }

    fn forget_all(&self) {
        self.cache.lock().unwrap().clear();
    }

    fn byte_size(&self) -> usize {
        self.cache
            .lock()
            .unwrap()
            .values()
            .map(|e| match e {
                Entry::Ready(b, _) => b.len(),
                _ => 0,
            })
            .sum()
    }

    fn has_pending(&self) -> bool {
        self.cache.lock().unwrap().values().any(|e| matches!(e, Entry::Pending))
    }
}

/// GPU memory the thumbnails may keep before the least recently drawn are dropped.
const TEXTURE_BUDGET: usize = 64 * 1024 * 1024;
/// A big picture (now playing's cover, a banner: 3.5 MB at 960 px) not drawn for this
/// long is dropped even under the budget: one per song played would otherwise pile up
/// until it. It comes back from the disk cache when it's next shown.
const BIG: usize = 1024 * 1024;
const BIG_UNUSED: Duration = Duration::from_secs(30);

struct Texture {
    handle: TextureHandle,
    options: TextureOptions,
    size: Vec2,
    last_used: u64,
    /// When it was last drawn.
    drawn: Instant,
}

#[derive(Default)]
struct TextureState {
    pass: u64,
    cache: HashMap<String, Texture>,
}

/// Texture loader for `https://` images (and bundled previews). Unlike egui's default one it drops the
/// downloaded and decoded copies once the texture exists (only the GPU copy is
/// needed), and it keeps the textures under [`TEXTURE_BUDGET`] by evicting the ones
/// not drawn for longest, so browsing for hours doesn't grow without bound and nothing
/// on screen is ever thrown away.
#[derive(Default)]
pub struct Textures {
    state: Mutex<TextureState>,
}

impl TextureLoader for Textures {
    fn id(&self) -> &str {
        egui::generate_loader_id!(Textures)
    }

    fn load(&self, ctx: &egui::Context, uri: &str, options: TextureOptions, size_hint: SizeHint) -> TextureLoadResult {
        // Also the bundled theme covers and icon previews: egui's own loader would keep
        // each one decoded, as well as its texture, until the app closes.
        if !is_http(uri) && !uri.starts_with(FILE_COVER) && !uri.starts_with("bytes://theme-cover/") && !uri.starts_with("bytes://app-icon/") {
            return Err(LoadError::NotSupported);
        }
        {
            let mut state = self.state.lock().unwrap();
            let pass = state.pass;
            if let Some(t) = state.cache.get_mut(uri).filter(|t| t.options == options) {
                t.last_used = pass;
                t.drawn = Instant::now();
                return Ok(TexturePoll::Ready { texture: SizedTexture::new(t.handle.id(), t.size) });
            }
        }
        match ctx.try_load_image(uri, size_hint)? {
            ImagePoll::Pending { size } => Ok(TexturePoll::Pending { size }),
            ImagePoll::Ready { image } => {
                let size = image.source_size;
                let handle = ctx.load_texture(uri, image, options);
                let texture = SizedTexture::new(handle.id(), size);
                let loaders = ctx.loaders();
                for l in loaders.bytes.lock().iter() {
                    l.forget(uri);
                }
                for l in loaders.image.lock().iter() {
                    l.forget(uri);
                }
                let mut state = self.state.lock().unwrap();
                let last_used = state.pass;
                state.cache.insert(uri.to_owned(), Texture { handle, options, size, last_used, drawn: Instant::now() });
                Ok(TexturePoll::Ready { texture })
            }
        }
    }

    fn forget(&self, uri: &str) {
        self.state.lock().unwrap().cache.remove(uri);
    }

    fn forget_all(&self) {
        self.state.lock().unwrap().cache.clear();
    }

    fn end_pass(&self, pass_index: u64) {
        let mut state = self.state.lock().unwrap();
        state.pass = pass_index;
        state.cache.retain(|_, t| t.handle.byte_size() < BIG || t.drawn.elapsed() < BIG_UNUSED);
        let mut total = state.cache.values().map(|t| t.handle.byte_size()).sum::<usize>();
        if total <= TEXTURE_BUDGET {
            return;
        }
        // Oldest first; anything drawn in the last couple of frames stays.
        let mut old: Vec<(u64, String)> = state.cache.iter().filter(|(_, t)| t.last_used + 2 < pass_index).map(|(k, t)| (t.last_used, k.clone())).collect();
        old.sort_unstable();
        for (_, uri) in old {
            if total <= TEXTURE_BUDGET * 3 / 4 {
                break;
            }
            if let Some(t) = state.cache.remove(&uri) {
                total -= t.handle.byte_size();
            }
        }
    }

    fn byte_size(&self) -> usize {
        self.state.lock().unwrap().cache.values().map(|t| t.handle.byte_size()).sum()
    }
}
