//! Time-synced lyrics from every source the Better Lyrics extension uses, parsed the way
//! its parsers (`@braccato/parsers`) parse them, so any of them can be shown and the
//! listener can switch between them.
//!
//! - The Better Lyrics API streams its providers as server-sent events: Better Lyrics
//!   (Apple-style TTML), BiniLyrics (TTML), Musixmatch (word-by-word and line LRC), LRCLib
//!   (LRC and plain), Legato (KuGou LRC) and Portato (QQ QRC).
//! - Unison, the community lyrics service, answers a plain GET.
//! - YouTube Music's own Lyrics tab, plain text (see `ytm::lyrics`).
//! - LRCLib directly, by the song's bare title, when the stream brought nothing from it.
//!
//! The API needs a JWT, obtained by exchanging a Cloudflare Turnstile token (see
//! turnstile.rs). JWTs last 24 h and are cached on disk.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

const API: &str = "https://lyrics.api.dacubeking.com/";
const UNISON_API: &str = "https://unison.betterlyrics.org/lyrics";
const LRCLIB_SEARCH: &str = "https://lrclib.net/api/search";

/// One source of lyrics, in the extension's default priority order (its
/// `PROVIDER_CONFIGS`, with YouTube Music's own plain lyrics last instead of its two
/// YouTube sources).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum Provider {
    /// 自作の歌詞（LyricSlide のエクスポート JSON）。ネットワークからは取得しない。
    LyricSlide,
    BLyricsRich,
    UnisonRich,
    BinimumRich,
    UnisonWord,
    PortatoRich,
    MusixmatchRich,
    BLyricsSynced,
    UnisonSynced,
    BinimumSynced,
    LrclibSynced,
    LegatoSynced,
    MusixmatchSynced,
    UnisonPlain,
    LrclibPlain,
    YoutubePlain,
}

/// How finely a provider's lyrics are timed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SyncKind {
    Syllable,
    Word,
    Line,
    Unsynced,
}

impl Provider {
    pub const ALL: [Provider; 16] = [
        Provider::LyricSlide,
        Provider::BLyricsRich,
        Provider::UnisonRich,
        Provider::BinimumRich,
        Provider::UnisonWord,
        Provider::PortatoRich,
        Provider::MusixmatchRich,
        Provider::BLyricsSynced,
        Provider::UnisonSynced,
        Provider::BinimumSynced,
        Provider::LrclibSynced,
        Provider::LegatoSynced,
        Provider::MusixmatchSynced,
        Provider::UnisonPlain,
        Provider::LrclibPlain,
        Provider::YoutubePlain,
    ];

    /// The extension's key for it (also how the order is stored).
    pub fn key(self) -> &'static str {
        match self {
            Provider::LyricSlide => "lyricslide",
            Provider::BLyricsRich => "bLyrics-richsynced",
            Provider::UnisonRich => "unison-richsynced",
            Provider::BinimumRich => "binimum-richsynced",
            Provider::UnisonWord => "unison-wordsynced",
            Provider::PortatoRich => "portato-richsynced",
            Provider::MusixmatchRich => "musixmatch-richsync",
            Provider::BLyricsSynced => "bLyrics-synced",
            Provider::UnisonSynced => "unison-synced",
            Provider::BinimumSynced => "binimum-synced",
            Provider::LrclibSynced => "lrclib-synced",
            Provider::LegatoSynced => "legato-synced",
            Provider::MusixmatchSynced => "musixmatch-synced",
            Provider::UnisonPlain => "unison-plain",
            Provider::LrclibPlain => "lrclib-plain",
            Provider::YoutubePlain => "yt-lyrics",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    pub fn name(self) -> &'static str {
        match self {
            Provider::LyricSlide => "LyricSlide",
            Provider::BLyricsRich | Provider::BLyricsSynced => "Better Lyrics",
            Provider::UnisonRich | Provider::UnisonWord | Provider::UnisonSynced | Provider::UnisonPlain => "Unison",
            Provider::BinimumRich | Provider::BinimumSynced => "BiniLyrics",
            // Named by where they come from, as Musixmatch and LRCLib through the same API
            // are: Better Lyrics' names for them don't say it (#507).
            Provider::PortatoRich => "QQ Music (Portato)",
            Provider::MusixmatchRich | Provider::MusixmatchSynced => "Musixmatch",
            Provider::LrclibSynced | Provider::LrclibPlain => "LRCLib",
            Provider::LegatoSynced => "KuGou (Legato)",
            Provider::YoutubePlain => "YouTube Music",
        }
    }

    pub fn is_unison(self) -> bool {
        matches!(self, Provider::UnisonRich | Provider::UnisonWord | Provider::UnisonSynced | Provider::UnisonPlain)
    }

    pub fn sync(self) -> SyncKind {
        match self {
            Provider::BLyricsRich | Provider::UnisonRich | Provider::BinimumRich => SyncKind::Syllable,
            Provider::UnisonWord | Provider::PortatoRich | Provider::MusixmatchRich => SyncKind::Word,
            Provider::LyricSlide
            | Provider::BLyricsSynced
            | Provider::UnisonSynced
            | Provider::BinimumSynced
            | Provider::LrclibSynced
            | Provider::LegatoSynced
            | Provider::MusixmatchSynced => SyncKind::Line,
            Provider::UnisonPlain | Provider::LrclibPlain | Provider::YoutubePlain => SyncKind::Unsynced,
        }
    }
}

/// How a set of lines is timed, decided from the lines themselves (`deriveSyncType`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
pub enum Sync {
    None,
    Line,
    Word,
}

/// A timed piece of a line: a syllable, a word or several words.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub start: i32,
    pub dur: i32,
    pub text: String,
    /// Background vocals, shown on their own row under the line.
    pub bg: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub start: i32,
    pub dur: i32,
    pub text: String,
    /// Empty for line-synced and plain lyrics.
    pub parts: Vec<Part>,
    /// Singer: `v1`, `v2`, … or `v1000` for everyone.
    pub agent: Option<String>,
    /// A gap of more than five seconds nobody sings over.
    pub instrumental: bool,
    /// Translations shipped with the lyrics, by language.
    pub translations: Vec<(String, String)>,
    /// Romanization shipped with the lyrics, and its timing when it has some.
    pub romanization: Option<String>,
    pub timed_roman: Vec<Part>,
}

impl Line {
    pub fn end(&self) -> i32 {
        self.start + self.dur
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Lyrics {
    pub lines: Vec<Line>,
    pub sync: Sync,
    pub provider: Provider,
    /// Language the source says the lyrics are in.
    pub language: Option<String>,
    pub songwriters: Vec<String>,
    /// Unison's credit: its song page and who submitted the lyrics.
    #[serde(default)]
    pub unison: Option<UnisonCredit>,
}

/// Unison asks every app to credit it and the lyrics' submitter, both linked.
#[derive(Clone, Debug, PartialEq, Hash, Serialize, Deserialize)]
pub struct UnisonCredit {
    pub video_id: String,
    /// `submitter.displayName` and `submitter.keyId`.
    pub submitter: Option<(String, String)>,
}

impl UnisonCredit {
    pub fn song_url(&self) -> String {
        format!("https://unison.betterlyrics.org/song/{}", self.video_id)
    }

    pub fn submitter_url(key_id: &str) -> String {
        format!("https://unison.betterlyrics.org/curator/{key_id}")
    }
}

impl Lyrics {
    fn new(provider: Provider, lines: Vec<Line>, language: Option<String>, songwriters: Vec<String>) -> Option<Self> {
        if lines.is_empty() {
            return None;
        }
        let sync = derive_sync(&lines);
        Some(Self { lines, sync, provider, language, songwriters, unison: None })
    }
}

/// `deriveSyncType`: richsync if any sung line has a part with a duration.
fn derive_sync(lines: &[Line]) -> Sync {
    if lines.iter().any(|l| !l.instrumental && l.parts.iter().any(|p| p.dur != 0)) {
        Sync::Word
    } else if lines.iter().all(|l| l.start == 0) {
        Sync::None
    } else {
        Sync::Line
    }
}

/// Every source that had lyrics for a song, in default priority order.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LyricsSet {
    pub sources: Vec<Lyrics>,
}

impl LyricsSet {
    pub fn get(&self, p: Provider) -> Option<&Lyrics> {
        self.sources.iter().find(|l| l.provider == p)
    }

    /// Unison lyrics saved before they carried its credit get one crediting Unison alone,
    /// linked to `video_id`'s page there: who submitted them comes with the next fresh look.
    pub fn credit_unison(&mut self, video_id: &str) {
        for l in self.sources.iter_mut().filter(|l| l.provider.is_unison() && l.unison.is_none()) {
            l.unison = Some(UnisonCredit { video_id: video_id.to_owned(), submitter: None });
        }
    }

    /// LyricSlide の歌詞を `local` に差し替える。保存済みやキャッシュに残っていた分は捨て、
    /// 最新のファイル内容だけを先頭（`Provider::ALL` の順）に置く。
    pub fn set_local(&mut self, local: Option<Lyrics>) {
        self.sources.retain(|l| l.provider != Provider::LyricSlide);
        if let Some(l) = local {
            self.sources.insert(0, l);
        }
    }
}

/// Lyrics worth showing: some line is sung (the extension's `hideInstrumentalOnly`).
pub fn usable(l: &Lyrics) -> bool {
    l.lines.iter().any(|x| !x.instrumental && !x.text.trim().is_empty())
}

/// Sources that have lyrics for a song, in the listener's `order` (switched-off ones
/// left out).
pub fn available(order: &[(Provider, bool)], set: &LyricsSet) -> Vec<Provider> {
    order.iter().filter(|(p, on)| *on && set.get(*p).is_some_and(usable)).map(|(p, _)| *p).collect()
}

/// The source a song's lyrics come from: its pick when that has lyrics, else the first
/// in the listener's order that does (`orderByPin`, then fall through on failure).
pub fn choose(order: &[(Provider, bool)], pins: &HashMap<String, Provider>, video_id: &str, set: &LyricsSet) -> Option<Provider> {
    let available = available(order, set);
    pins.get(video_id).filter(|p| available.contains(p)).copied().or_else(|| available.first().copied())
}

/// Lyrics as LRC, a `[mm:ss.xx]` line each, for players that read timed lyrics from a
/// file's lyrics tag. A break nobody sings over is an empty timed line, so the last
/// line sung doesn't stay up through it. Lyrics without timing are just their words.
/// `shift_ms` is added to every stamp: the song's own timing, as set in the app.
pub fn to_lrc(l: &Lyrics, shift_ms: i32) -> String {
    if l.sync == Sync::None {
        return plain_words(l);
    }
    let stamp = |ms: i32| {
        let cs = (ms + shift_ms).max(0) / 10;
        format!("[{:02}:{:02}.{:02}]", cs / 6000, cs / 100 % 60, cs % 100)
    };
    let mut out = Vec::with_capacity(l.lines.len());
    for (i, line) in l.lines.iter().enumerate() {
        if line.instrumental {
            out.push(stamp(line.start));
            continue;
        }
        let text = line.text.trim();
        if text.is_empty() {
            out.push(stamp(line.start));
            continue;
        }
        out.push(format!("{}{text}", stamp(line.start)));
        // A long quiet after this line that the lyrics don't mark: clear it at its end.
        let next = l.lines.get(i + 1);
        let quiet = next.map_or(line.dur > 0, |n| !n.instrumental && line.dur > 0 && n.start - line.end() > 5000);
        if quiet {
            out.push(stamp(line.end()));
        }
    }
    out.join("\n")
}

/// The words, a sung line each.
pub fn plain_words(l: &Lyrics) -> String {
    l.lines.iter().filter(|l| !l.instrumental).map(|l| l.text.trim()).collect::<Vec<_>>().join("\n").trim().to_owned()
}

// ------------------------------------------------------------------- API client

pub struct Client {
    http: reqwest::Client,
    jwt_file: PathBuf,
    webview_profile: PathBuf,
    jwt: tokio::sync::Mutex<Option<String>>,
    /// When the Turnstile challenge last failed; it isn't retried for a while, so
    /// every new song doesn't start another WebView2.
    challenge_failed: std::sync::Mutex<Option<std::time::Instant>>,
    /// The last few songs' lyrics, for replays and going back.
    recent: std::sync::Mutex<std::collections::VecDeque<(String, LyricsSet)>>,
}

const CHALLENGE_RETRY: Duration = Duration::from_secs(15 * 60);
const RECENT: usize = 8;

pub struct Query<'a> {
    pub video_id: &'a str,
    pub song: &'a str,
    pub artist: &'a str,
    pub album: Option<&'a str>,
    pub duration: Option<u32>,
    /// The title and artist to match by name alone (LRCLib): see `ytm::lyrics_names`.
    pub bare_song: &'a str,
    pub main_artist: &'a str,
}

impl Client {
    pub fn new(http: reqwest::Client, data_dir: &Path) -> Self {
        let jwt_file = data_dir.join("lyrics_jwt");
        let cached = std::fs::read_to_string(&jwt_file).ok().filter(|t| jwt_seconds_left(t) > 3600);
        Self {
            http,
            jwt_file,
            webview_profile: data_dir.join("webview-lyrics"),
            jwt: tokio::sync::Mutex::new(cached),
            challenge_failed: Default::default(),
            recent: Default::default(),
        }
    }

    /// Every source's lyrics for a song: the Better Lyrics stream, Unison and `youtube`
    /// (YouTube Music's own, from `ytm::lyrics`) together, then LRCLib directly if the
    /// stream brought nothing from it.
    pub async fn fetch(&self, q: &Query<'_>, youtube: impl Future<Output = anyhow::Result<Option<String>>>) -> anyhow::Result<LyricsSet> {
        if let Some((_, l)) = self.recent.lock().unwrap().iter().find(|(id, _)| id == q.video_id) {
            return Ok(l.clone());
        }
        let (stream, unison, youtube) = tokio::join!(self.fetch_stream(q), self.fetch_unison(q), youtube);
        let mut sources = Vec::new();
        match stream {
            Ok(s) => sources.extend(s),
            Err(e) => log::warn!("better lyrics failed: {e:#}"),
        }
        match unison {
            Ok(s) => sources.extend(s),
            Err(e) => log::info!("unison: {e:#}"),
        }
        match youtube {
            Ok(text) => sources.extend(text.and_then(|t| Lyrics::new(Provider::YoutubePlain, parse_plain(&t), None, vec![]))),
            Err(e) => log::info!("youtube lyrics: {e:#}"),
        }
        // The stream asks LRCLib by YouTube's own title, which misses "Song (Official
        // Video)" and "Artist - Song"; and when the stream fails, LRCLib still answers.
        if !sources.iter().any(|l| matches!(l.provider, Provider::LrclibSynced | Provider::LrclibPlain)) {
            match self.fetch_lrclib(q).await {
                Ok(s) => sources.extend(s),
                Err(e) => log::info!("lrclib: {e:#}"),
            }
        }
        if sources.is_empty() {
            return Ok(LyricsSet::default());
        }
        sources.sort_by_key(|l| Provider::ALL.iter().position(|p| *p == l.provider));
        let set = LyricsSet { sources };
        let mut recent = self.recent.lock().unwrap();
        if recent.len() == RECENT {
            recent.pop_front();
        }
        recent.push_back((q.video_id.to_owned(), set.clone()));
        Ok(set)
    }

    async fn fetch_stream(&self, q: &Query<'_>) -> anyhow::Result<Vec<Lyrics>> {
        let mut jwt = self.token(false).await?;
        for attempt in 0..2 {
            let mut form = vec![("videoId", q.video_id.to_owned())];
            if !q.song.is_empty() {
                form.push(("song", q.song.to_owned()));
            }
            if !q.artist.is_empty() {
                form.push(("artist", q.artist.to_owned()));
            }
            if let Some(d) = q.duration.filter(|d| *d > 0) {
                form.push(("duration", d.to_string()));
            }
            if let Some(a) = q.album {
                form.push(("album", a.to_owned()));
            }
            form.push(("alwaysFetchMetadata", "false".to_owned()));
            form.push(("token", jwt.clone()));
            let resp = self.http.post(format!("{API}v2/lyrics")).form(&form).timeout(Duration::from_secs(20)).send().await?;
            if resp.status() == reqwest::StatusCode::FORBIDDEN && attempt == 0 {
                jwt = self.token(true).await?;
                continue;
            }
            let body = resp.error_for_status()?.text().await?;
            return Ok(from_stream(&body, q));
        }
        unreachable!()
    }

    async fn fetch_unison(&self, q: &Query<'_>) -> anyhow::Result<Vec<Lyrics>> {
        let mut params = vec![("v", q.video_id.to_owned()), ("song", q.song.to_owned()), ("artist", q.artist.to_owned())];
        params.push(("duration", q.duration.unwrap_or(0).to_string()));
        if let Some(a) = q.album {
            params.push(("album", a.to_owned()));
        }
        let resp = self.http.get(UNISON_API).query(&params).timeout(Duration::from_secs(10)).send().await?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(vec![]);
        }
        let v: Value = resp.error_for_status()?.json().await?;
        Ok(from_unison(&v["data"], q.video_id, q.duration.unwrap_or(0) as i32 * 1000))
    }

    /// LRCLib's best match by bare title and first artist: within 3 s of the song's length
    /// (names alone could be a cover's), synced lyrics over plain, then the closest.
    async fn fetch_lrclib(&self, q: &Query<'_>) -> anyhow::Result<Vec<Lyrics>> {
        if q.bare_song.is_empty() || q.main_artist.is_empty() || q.duration.is_none_or(|d| d == 0) {
            return Ok(vec![]);
        }
        let hits: Vec<Value> = self
            .http
            .get(LRCLIB_SEARCH)
            .query(&[("track_name", q.bare_song), ("artist_name", q.main_artist)])
            // LRCLib asks clients to say who they are.
            .header(reqwest::header::USER_AGENT, concat!("ytm-rs/", env!("CARGO_PKG_VERSION"), " (https://github.com/grapedjuice/ytm-rs)"))
            .timeout(Duration::from_secs(10))
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(from_lrclib(&hits, q.duration.unwrap_or(0) as i32 * 1000))
    }

    /// A valid JWT, from cache or by running the Turnstile challenge.
    async fn token(&self, force_new: bool) -> anyhow::Result<String> {
        let mut slot = self.jwt.lock().await;
        if let Some(t) = slot.as_ref().filter(|t| !force_new && jwt_seconds_left(t) > 60) {
            return Ok(t.clone());
        }
        if self.challenge_failed.lock().unwrap().is_some_and(|at| at.elapsed() < CHALLENGE_RETRY) {
            anyhow::bail!("lyrics verification failed recently; retrying later");
        }
        let profile = self.webview_profile.clone();
        let turnstile = match tokio::task::spawn_blocking(move || crate::turnstile::obtain(profile)).await? {
            Ok(t) => t,
            Err(e) => {
                *self.challenge_failed.lock().unwrap() = Some(std::time::Instant::now());
                return Err(e);
            }
        };
        // A failed token exchange is a failed challenge like any webview error; without
        // stamping the backoff here, every song re-ran the whole popup.
        let jwt = async {
            let resp: Value = self
                .http
                .post(format!("{API}verify-turnstile"))
                .json(&serde_json::json!({ "token": turnstile }))
                .timeout(Duration::from_secs(15))
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            anyhow::Ok(resp["jwt"].as_str().ok_or_else(|| anyhow::anyhow!("no JWT in response"))?.to_owned())
        }
        .await
        .inspect_err(|_| *self.challenge_failed.lock().unwrap() = Some(std::time::Instant::now()))?;
        let _ = std::fs::write(&self.jwt_file, &jwt);
        log::info!("lyrics: new access token ({}h)", jwt_seconds_left(&jwt) / 3600);
        *slot = Some(jwt.clone());
        Ok(jwt)
    }
}

fn jwt_seconds_left(jwt: &str) -> i64 {
    use base64::Engine;
    let Some(payload) = jwt.split('.').nth(1) else { return 0 };
    let Ok(bytes) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')) else {
        return 0;
    };
    let exp = serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| v["exp"].as_i64()).unwrap_or(0);
    let now = crate::unix_secs() as i64;
    exp - now
}

// ------------------------------------------------------------------- provider results

/// Every provider's lyrics out of a complete SSE response (`processStreamData`).
pub fn from_stream(body: &str, q: &Query) -> Vec<Lyrics> {
    let mut out: Vec<Lyrics> = Vec::new();
    let mut dur_ms = q.duration.unwrap_or(0) as i32 * 1000;
    let (mut title, mut artist) = (q.song.to_owned(), q.artist.to_owned());
    for block in body.split("\n\n").flat_map(|b| b.split("\r\n\r\n")) {
        let mut event = "";
        let mut data = String::new();
        for line in block.lines() {
            if let Some(e) = line.strip_prefix("event:") {
                event = e.trim();
            } else if let Some(d) = line.strip_prefix("data:") {
                data.push_str(d.trim());
            }
        }
        if data.is_empty() || data == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&data) else { continue };
        if event == "metadata" {
            if let Some(d) = v["duration"].as_str().and_then(|d| d.parse::<f64>().ok()).or_else(|| v["duration"].as_f64()) {
                dur_ms = (d * 1000.0) as i32;
            }
            if let Some(s) = v["song"].as_str() {
                title = s.to_owned();
            }
            if let Some(a) = v["artist"].as_str() {
                artist = a.to_owned();
            }
            continue;
        }
        let r = &v["results"];
        let s = |k: &str| r[k].as_str().filter(|s| !s.is_empty());
        let mut push = |p: Provider, lines: Vec<Line>, lang: Option<String>, writers: Vec<String>| {
            if let Some(l) = Lyrics::new(p, lines, lang, writers) {
                out.retain(|o| o.provider != p);
                out.push(l);
            }
        };
        match v["provider"].as_str().unwrap_or_default() {
            "musixmatch" => {
                if let Some(t) = s("wordByWord") {
                    let mut lines = parse_lrc(t, dur_ms);
                    lrc_fixers(&mut lines);
                    push(Provider::MusixmatchRich, lines, None, lrc_songwriters(t));
                }
                if let Some(t) = s("synced") {
                    push(Provider::MusixmatchSynced, parse_lrc(t, dur_ms), None, lrc_songwriters(t));
                }
            }
            "lrclib" => {
                if let Some(t) = s("synced") {
                    push(Provider::LrclibSynced, parse_lrc(t, dur_ms), None, lrc_songwriters(t));
                }
                if let Some(t) = s("plain") {
                    push(Provider::LrclibPlain, parse_plain(t), None, vec![]);
                }
            }
            "kugou" => {
                if let Some(t) = s("lyrics").and_then(|t| serde_json::from_str::<Value>(t).ok()).and_then(|j| j["lyrics"].as_str().map(str::to_owned)) {
                    push(Provider::LegatoSynced, parse_lrc(&t, dur_ms), None, lrc_songwriters(&t));
                }
            }
            "qq" => {
                if let Some(t) = s("lyrics").and_then(|t| serde_json::from_str::<Value>(t).ok()).and_then(|j| j["lyrics"].as_str().map(str::to_owned)) {
                    push(Provider::PortatoRich, parse_qrc(&t, dur_ms, Some((&title, &artist))), None, qrc_songwriters(&t));
                }
            }
            "golyrics" => {
                if let Some(raw) = s("lyrics") {
                    let ttml = serde_json::from_str::<Value>(raw).ok().and_then(|j| j["ttml"].as_str().map(str::to_owned)).unwrap_or_else(|| raw.to_owned());
                    let t = parse_ttml(&ttml, dur_ms);
                    let p = if t.word_synced { Provider::BLyricsRich } else { Provider::BLyricsSynced };
                    push(p, t.lines, t.language, t.songwriters);
                }
            }
            "binimum" => {
                if let Some(raw) = s("lyrics") {
                    let t = parse_ttml(raw, dur_ms);
                    let word = match r["timingType"].as_str() {
                        Some("syllable") => true,
                        Some("line") => false,
                        _ => t.word_synced,
                    };
                    let p = if word { Provider::BinimumRich } else { Provider::BinimumSynced };
                    push(p, t.lines, t.language, t.songwriters);
                }
            }
            _ => {}
        }
    }
    out
}

/// The best of LRCLib's search hits for a song `dur_ms` long.
fn from_lrclib(hits: &[Value], dur_ms: i32) -> Vec<Lyrics> {
    let off = |h: &Value| h["duration"].as_f64().map_or(i32::MAX, |d| ((d * 1000.0) as i32 - dur_ms).abs());
    let text = |h: &Value, k: &str| h[k].as_str().filter(|t| !t.trim().is_empty()).map(str::to_owned);
    let Some(best) = hits
        .iter()
        .filter(|h| h["instrumental"] != true && off(h) <= 3000)
        .min_by_key(|h| (text(h, "syncedLyrics").is_none(), off(h)))
    else {
        return vec![];
    };
    let mut out = Vec::new();
    if let Some(t) = text(best, "syncedLyrics") {
        out.extend(Lyrics::new(Provider::LrclibSynced, parse_lrc(&t, dur_ms), None, lrc_songwriters(&t)));
    }
    if let Some(t) = text(best, "plainLyrics") {
        out.extend(Lyrics::new(Provider::LrclibPlain, parse_plain(&t), None, vec![]));
    }
    out
}

/// A Unison answer (`unison.ts`): TTML, LRC or plain text.
fn from_unison(data: &Value, video_id: &str, dur_ms: i32) -> Vec<Lyrics> {
    let (Some(format), Some(text)) = (data["format"].as_str(), data["lyrics"].as_str()) else { return vec![] };
    let lyrics = match format {
        "ttml" => {
            let t = parse_ttml(text, dur_ms);
            let p = if t.word_synced { Provider::UnisonRich } else { Provider::UnisonSynced };
            Lyrics::new(p, t.lines, t.language, t.songwriters)
        }
        "lrc" => {
            let p = if data["syncType"] == "richsync" { Provider::UnisonWord } else { Provider::UnisonSynced };
            Lyrics::new(p, parse_lrc(text, dur_ms), data["language"].as_str().map(str::to_owned), lrc_songwriters(text))
        }
        "plain" => Lyrics::new(Provider::UnisonPlain, parse_plain(text), None, vec![]),
        _ => None,
    };
    let s = |v: &Value| v.as_str().filter(|t| !t.trim().is_empty()).map(str::to_owned);
    let sub = &data["submitter"];
    let credit = UnisonCredit {
        video_id: s(&data["videoId"]).unwrap_or_else(|| video_id.to_owned()),
        submitter: s(&sub["displayName"]).zip(s(&sub["keyId"])),
    };
    lyrics.into_iter().map(|l| Lyrics { unison: Some(credit.clone()), ..l }).collect()
}

// ------------------------------------------------------------------- LyricSlide

/// LyricSlide の JSON を置くフォルダ: `<data dir>/lyricslide`。`lyrics/` はダウンロード曲用。
pub const LYRICSLIDE_DIR: &str = "lyricslide";

/// 行の開始時刻のキー。`timestamp` が今の形式で、残りは古いデータ向け（拡張機能と同じ順で見る）。
const SLIDE_START_KEYS: [&str; 5] = ["timestamp", "at", "timeMs", "ms", "time"];
/// 単語の開始時刻のキー。`startMs` を優先し、互換キーも受け付ける。
const SLIDE_WORD_START_KEYS: [&str; 3] = ["startMs", "start", "timestamp"];
/// 単語の終了時刻のキー。`endMs` を優先し、互換キーも受け付ける。
const SLIDE_WORD_END_KEYS: [&str; 3] = ["endMs", "end", "endTimestamp"];
/// 最終単語の終了時刻・行末・曲長すべて不明時のデフォルト長 (ms)。
const SLIDE_DEFAULT_WORD_DUR_MS: i32 = 300;

/// LyricSlide の1単語分。時刻は単位の補正前のまま持つ。
#[derive(Debug, Clone)]
struct SlideWord {
    start: f64,
    end: Option<f64>,
    text: String,
    bg: bool,
}

/// LyricSlide の1行分。時刻は単位の補正前のまま持つ。
#[derive(Debug)]
struct SlideLine {
    start: f64,
    end: Option<f64>,
    text: String,
    words: Vec<SlideWord>,
}

/// LyricSlide の1曲分。時刻は単位の補正前のまま持つ。
#[derive(Debug)]
struct SlideEntry {
    video_id: String,
    updated_at: f64,
    lines: Vec<SlideLine>,
}

/// JSON の数値。拡張機能の `Number()` に合わせて数字の文字列も受け付け、有限でなければ `None`。
fn slide_num(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn slide_words(v: &Value) -> Vec<SlideWord> {
    let Some(items) = v.as_array() else { return Vec::new() };
    items
        .iter()
        .filter(|w| w.is_object())
        .filter_map(|w| {
            let start = SLIDE_WORD_START_KEYS.iter().map(|k| &w[*k]).find(|x| !x.is_null()).and_then(slide_num)?;
            let end = SLIDE_WORD_END_KEYS.iter().map(|k| &w[*k]).find(|x| !x.is_null()).and_then(slide_num);
            let raw_text = [&w["text"], &w["word"]].into_iter().find_map(|x| match x {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })?;
            let text = raw_text.replace("\r\n", " ").replace(['\r', '\n'], " ");
            if text.is_empty() {
                return None;
            }
            let bg = w["bg"].as_bool().unwrap_or(false);
            Some(SlideWord { start, end, text, bg })
        })
        .collect()
}

fn slide_entry(v: &Value) -> Option<SlideEntry> {
    let video_id = v["videoId"].as_str().filter(|id| !id.is_empty())?.to_owned();
    let lines = v["lines"]
        .as_array()
        .map(|lines| {
            lines
                .iter()
                .filter(|l| l.is_object())
                .map(|l| {
                    let words = slide_words(&l["words"]);
                    // `??` と同じく、null でない最初のキーを使う。無ければ先頭単語、それも無ければ 0。
                    let start = SLIDE_START_KEYS
                        .iter()
                        .map(|k| &l[*k])
                        .find(|x| !x.is_null())
                        .and_then(slide_num)
                        .or_else(|| words.iter().map(|w| w.start).reduce(f64::min))
                        .unwrap_or(0.0);
                    let text = match &l["text"] {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => String::new(),
                    };
                    SlideLine { start, end: slide_num(&l["endTimestamp"]), text, words }
                })
                .collect()
        })
        .unwrap_or_default();
    Some(SlideEntry { video_id, updated_at: slide_num(&v["updatedAt"]).unwrap_or(0.0), lines })
}

/// 1ファイルの中身: オブジェクト1件か、その配列。
fn slide_entries(text: &str) -> serde_json::Result<Vec<SlideEntry>> {
    // Windows のエディタが付ける BOM は serde_json が読めない。
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))?;
    Ok(match &v {
        Value::Array(items) => items.iter().filter_map(slide_entry).collect(),
        Value::Object(_) => slide_entry(&v).into_iter().collect(),
        _ => vec![],
    })
}

/// `line_text[*cursor..]` から `word_text` の位置を探して `*cursor` を進める。
/// `word_text` の直前に空白を跨いだ場合は `true` を返す。
fn consume_word_from_line(line_text: &str, cursor: &mut usize, word_text: &str) -> bool {
    let rest = &line_text[*cursor..];
    if rest.is_empty() || word_text.is_empty() {
        return false;
    }
    if rest.starts_with(word_text) {
        *cursor += word_text.len();
        return false;
    }
    let trimmed = rest.trim_start();
    let ws_len = rest.len() - trimmed.len();
    if ws_len > 0 && trimmed.starts_with(word_text) {
        *cursor += ws_len + word_text.len();
        return true;
    }
    if word_text.is_ascii()
        && trimmed.len() >= word_text.len()
        && trimmed.is_char_boundary(word_text.len())
        && trimmed[..word_text.len()].eq_ignore_ascii_case(word_text)
    {
        *cursor += ws_len + word_text.len();
        return ws_len > 0;
    }
    if let Some(pos) = rest.find(word_text) {
        let skipped = &rest[..pos];
        if skipped.chars().count() <= 8 {
            *cursor += pos + word_text.len();
            return skipped.chars().any(char::is_whitespace);
        }
    }
    false
}

/// 1行分の `SlideWord` 配列から `karaoke.rs` 向けの `Vec<Part>` を組み立てる。
/// 英語などで単語テキスト自体に空白が含まれない場合は、元テキスト `line_text` に従い空白 `Part` を補完する。
fn build_slide_parts(words: &[SlideWord], line_text: &str, line_cap: Option<i32>) -> Vec<Part> {
    if !words.iter().any(|w| !w.text.trim().is_empty()) {
        return Vec::new();
    }
    let ms = |x: f64| x.round().clamp(0.0, f64::from(i32::MAX)) as i32;
    let mut sorted = words.to_vec();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let starts: Vec<i32> = sorted.iter().map(|w| ms(w.start)).collect();

    let mut parts = Vec::with_capacity(sorted.len() * 2);
    let mut cursor = 0usize;
    let mut last_ends_ws: [Option<bool>; 2] = [None, None];

    for (i, w) in sorted.iter().enumerate() {
        let start = starts[i];
        let had_ws = consume_word_from_line(line_text, &mut cursor, &w.text);
        let ch = usize::from(w.bg);
        let starts_ws = w.text.chars().next().is_some_and(char::is_whitespace);
        if had_ws && !starts_ws && last_ends_ws[ch] == Some(false) {
            parts.push(Part { start, dur: 0, text: " ".into(), bg: w.bg });
        }

        let dur = if w.text.trim().is_empty() {
            0
        } else {
            let cap = line_cap.filter(|&c| c > start);
            match w.end.map(ms).filter(|&e| e > start) {
                Some(e) => {
                    let end = cap.map_or(e, |c| e.min(c));
                    (end - start).max(1)
                }
                None => {
                    let next_start = sorted[i + 1..]
                        .iter()
                        .enumerate()
                        .find(|(j, nw)| nw.bg == w.bg && starts[i + 1 + j] > start)
                        .or_else(|| sorted[i + 1..].iter().enumerate().find(|(j, _)| starts[i + 1 + j] > start))
                        .map(|(j, _)| starts[i + 1 + j]);
                    match next_start {
                        Some(n) => {
                            let end = cap.map_or(n, |c| n.min(c));
                            (end - start).max(1)
                        }
                        None => match cap {
                            Some(c) => (c - start).max(1),
                            None => SLIDE_DEFAULT_WORD_DUR_MS,
                        },
                    }
                }
            }
        };

        last_ends_ws[ch] = Some(w.text.chars().last().is_some_and(char::is_whitespace));
        parts.push(Part { start, dur, text: w.text.clone(), bg: w.bg });
    }
    parts
}

/// 1曲分を歌詞行にする。`song_ms` は曲の長さ（不明なら 0）。
fn slide_lines(e: &SlideEntry, song_ms: i32) -> Vec<Line> {
    let clean = |t: &str| t.replace("\r\n", " ").replace(['\r', '\n'], " ").trim().to_owned();
    let mut raw: Vec<SlideLine> = e
        .lines
        .iter()
        .filter_map(|l| {
            let mut words: Vec<SlideWord> = l
                .words
                .iter()
                .map(|w| SlideWord { start: w.start.max(0.0), end: w.end, text: w.text.clone(), bg: w.bg })
                .collect();
            words.sort_by(|a, b| a.start.total_cmp(&b.start));
            let text = clean(&l.text);
            let text = if !text.is_empty() {
                text
            } else {
                let joined: String = words.iter().map(|w| w.text.as_str()).collect();
                clean(&joined)
            };
            if text.is_empty() {
                return None;
            }
            Some(SlideLine { start: l.start.max(0.0), end: l.end, text, words })
        })
        .collect();
    // 拡張機能と同じ補正: 最大の開始時刻が曲の秒数の2倍 + 5 以下なら秒単位で書かれている。
    let max_start = raw.iter().flat_map(|l| std::iter::once(l.start).chain(l.words.iter().map(|w| w.start))).fold(0.0, f64::max);
    if song_ms > 0 && max_start > 0.0 && max_start <= f64::from(song_ms) / 1000.0 * 2.0 + 5.0 {
        for l in &mut raw {
            l.start *= 1000.0;
            l.end = l.end.map(|e| e * 1000.0);
            for w in &mut l.words {
                w.start *= 1000.0;
                w.end = w.end.map(|e| e * 1000.0);
            }
        }
    }
    raw.sort_by(|a, b| a.start.total_cmp(&b.start));
    let ms = |x: f64| x.round().clamp(0.0, f64::from(i32::MAX)) as i32;
    let starts: Vec<i32> = raw.iter().map(|l| ms(l.start)).collect();
    raw.iter()
        .enumerate()
        .map(|(i, l)| {
            let start = starts[i];
            let next = starts.get(i + 1).copied();
            let mut dur = match l.end.map(ms).filter(|e| *e > start) {
                // 終了時刻があっても次の行には重ねない。
                Some(e) => next.map_or(e, |n| e.min(n)) - start,
                // 無ければ次の行まで。最終行は曲の終わりまで（長さが不明なら 0）。
                None => next.map_or_else(|| if song_ms > 0 { (song_ms - start).max(0) } else { 0 }, |n| n - start),
            };
            let line_cap = if dur > 0 { Some(start + dur) } else { next };
            let parts = build_slide_parts(&l.words, &l.text, line_cap);
            if dur == 0 && !parts.is_empty() {
                let parts_end = parts.iter().map(|p| p.start + p.dur).max().unwrap_or(start);
                let end = next.map_or(parts_end, |n| parts_end.min(n));
                dur = (end - start).max(0);
            }
            Line { start, dur, text: l.text.clone(), parts, ..Default::default() }
        })
        .collect()
}

/// `files`（ファイル名と中身）から `video_id` の歌詞を作る。同じ曲が複数あれば `updatedAt`
/// が最大のもの。壊れた JSON は警告を出して飛ばす。
pub fn lyricslide_from<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>, video_id: &str, song_ms: i32) -> Option<Lyrics> {
    let mut best: Option<SlideEntry> = None;
    for (name, text) in files {
        let entries = match slide_entries(text) {
            Ok(e) => e,
            Err(e) => {
                log::warn!("lyricslide: {name} is not valid JSON, skipped: {e}");
                continue;
            }
        };
        for e in entries.into_iter().filter(|e| e.video_id == video_id) {
            if best.as_ref().is_none_or(|b| e.updated_at >= b.updated_at) {
                best = Some(e);
            }
        }
    }
    let lines = slide_lines(&best?, song_ms);
    if lines.is_empty() {
        return None;
    }
    let lines = insert_instrumentals(lines, song_ms);
    let sync = derive_sync(&lines).max(Sync::Line);
    Some(Lyrics { lines, sync, provider: Provider::LyricSlide, language: None, songwriters: vec![], unison: None })
}

/// `dir` の `*.json` を全て読んで [`lyricslide_from`] に渡す。ブロッキング I/O なので
/// 非同期処理からは `spawn_blocking` で呼ぶ。フォルダが無ければ何もしない。
pub fn load_lyricslide(dir: &Path, video_id: &str, song_ms: i32) -> Option<Lyrics> {
    let rd = std::fs::read_dir(dir).ok()?;
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json"))).collect();
    paths.sort();
    let files: Vec<(String, String)> = paths
        .iter()
        .filter_map(|p| match std::fs::read_to_string(p) {
            Ok(text) => Some((p.display().to_string(), text)),
            Err(e) => {
                log::warn!("lyricslide: couldn't read {}: {e}", p.display());
                None
            }
        })
        .collect();
    lyricslide_from(files.iter().map(|(n, t)| (n.as_str(), t.as_str())), video_id, song_ms)
}

/// インポートした LyricSlide JSON に含まれる1曲分の概要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlideSongMeta {
    pub video_id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub line_count: usize,
}

/// `<data dir>/lyricslide` に保存されている1ファイル分の情報。
#[derive(Debug, Clone)]
pub struct SlideFileInfo {
    pub file_name: String,
    pub path: PathBuf,
    pub songs: Vec<SlideSongMeta>,
}

/// 複数ファイルのインポート結果。
#[derive(Debug, Default, Clone)]
pub struct SlideImportReport {
    pub imported: usize,
    pub updated: usize,
    pub rejected: Vec<(String, String)>,
}

fn validate_slide_entry(v: &Value) -> Result<SlideSongMeta, String> {
    if !v.is_object() {
        return Err("entry is not a JSON object".into());
    }
    let video_id = v["videoId"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "missing or empty videoId".to_owned())?
        .to_owned();
    let lines = v["lines"].as_array().ok_or_else(|| "missing lines array".to_owned())?;
    let mut line_count = 0usize;
    for l in lines {
        if !l.is_object() {
            return Err("line entry is not a JSON object".to_owned());
        }
        let has_text = match &l["text"] {
            Value::String(s) => !s.trim().is_empty(),
            Value::Number(_) => true,
            _ => false,
        };
        let has_words = slide_words(&l["words"]).iter().any(|w| !w.text.trim().is_empty());
        if has_text || has_words {
            line_count += 1;
        }
    }
    if line_count == 0 {
        return Err("no non-empty lyric lines".to_owned());
    }
    let title = v["title"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let artist = v["artist"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    Ok(SlideSongMeta { video_id, title, artist, line_count })
}

/// LyricSlide JSON の形式を検証し、含まれる曲の概要を返す。形式が違えば `Err`。
pub fn validate_lyricslide_json(text: &str) -> Result<Vec<SlideSongMeta>, String> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| format!("invalid JSON: {e}"))?;
    match &v {
        Value::Object(_) => Ok(vec![validate_slide_entry(&v)?]),
        Value::Array(items) => {
            if items.is_empty() {
                return Err("empty JSON array".into());
            }
            items.iter().map(validate_slide_entry).collect()
        }
        _ => Err("expected a JSON object or array".into()),
    }
}

/// `<data dir>/lyricslide` 内の `*.json` 一覧をファイル名順で返す。
pub fn list_lyricslide_files(dir: &Path) -> Vec<SlideFileInfo> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json"))).collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let songs = std::fs::read_to_string(&path).ok().and_then(|t| validate_lyricslide_json(&t).ok()).unwrap_or_default();
            SlideFileInfo { file_name, path, songs }
        })
        .collect()
}

/// 複数の JSON ファイルを検証し、有効なものだけを `dir` に保存（同名ファイルは上書き）する。
pub fn import_lyricslide_files(dir: &Path, paths: &[PathBuf]) -> SlideImportReport {
    let mut report = SlideImportReport::default();
    if let Err(e) = std::fs::create_dir_all(dir) {
        for p in paths {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.display().to_string());
            report.rejected.push((name, e.to_string()));
        }
        return report;
    }
    for src in paths {
        let Some(raw_name) = src.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|n| !n.is_empty()) else {
            report.rejected.push((src.display().to_string(), "invalid file name".into()));
            continue;
        };
        let file_name = if raw_name.to_ascii_lowercase().ends_with(".json") { raw_name } else { format!("{raw_name}.json") };
        let text = match std::fs::read_to_string(src) {
            Ok(t) => t,
            Err(e) => {
                report.rejected.push((file_name, e.to_string()));
                continue;
            }
        };
        if let Err(e) = validate_lyricslide_json(&text) {
            report.rejected.push((file_name, e));
            continue;
        }
        let dest = dir.join(&file_name);
        let existed = dest.exists();
        if let Err(e) = std::fs::write(&dest, text.as_bytes()) {
            report.rejected.push((file_name, e.to_string()));
            continue;
        }
        if existed {
            report.updated += 1;
        } else {
            report.imported += 1;
        }
    }
    report
}

/// 既存の LyricSlide ファイル `dest` を、検証済みの `src` で上書き更新する。
pub fn overwrite_lyricslide_file(dest: &Path, src: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(src).map_err(|e| e.to_string())?;
    validate_lyricslide_json(&text)?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(dest, text.as_bytes()).map_err(|e| e.to_string())
}

/// 保存済みの LyricSlide ファイルを削除する。
pub fn delete_lyricslide_file(path: &Path) -> std::io::Result<()> {
    if path.is_file() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

// ------------------------------------------------------------------- shared helpers

/// Gaps over this long between sung lines become instrumental lines.
const INSTRUMENTAL_GAP_MS: i32 = 5000;

/// `et`: instrumental lines for long gaps before, between and after the sung lines.
fn insert_instrumentals(mut lines: Vec<Line>, song_ms: i32) -> Vec<Line> {
    if lines.is_empty() {
        return lines;
    }
    // A line that ends before it starts (a TTML line with no `end`, or `end="00:00:00.000"`
    // as on Unison's "Cinderella", #254) runs to the next line, the last to the song's end.
    for i in 0..lines.len() {
        if lines[i].dur < 0 {
            let until = lines.get(i + 1).map_or(song_ms, |n| n.start);
            lines[i].dur = (until - lines[i].start).max(0);
        }
    }
    let gap = |start: i32, dur: i32| Line { start, dur, instrumental: true, ..Default::default() };
    let mut out = Vec::with_capacity(lines.len() + 4);
    if lines[0].start > INSTRUMENTAL_GAP_MS {
        out.push(gap(0, lines[0].start));
    }
    let n = lines.len();
    // The latest end, not the last line's: one with a bad end would otherwise put a
    // break spanning the whole song at the bottom, which the view follows all along.
    let last_end = lines.iter().map(Line::end).max().unwrap_or(0);
    for (i, l) in lines.iter().enumerate() {
        out.push(l.clone());
        if i + 1 < n {
            let end = l.end();
            let f = lines[i + 1].start - end;
            if f > INSTRUMENTAL_GAP_MS {
                out.push(gap(end, f));
            }
        }
    }
    if song_ms - last_end > INSTRUMENTAL_GAP_MS {
        out.push(gap(last_end, song_ms - last_end));
    }
    out
}

// Credit lines ("作词 : …", "Written by: …") that some providers put in the lyrics.
const WRITER_TAGS: &[&str] = &["词", "詞", "作词", "作詞", "曲", "作曲", "词曲", "詞曲", "作词作曲", "作詞作曲", "writtenby", "lyricsby", "composedby", "lyricist", "composer"];
const CREDIT_TAGS: &[&str] = &[
    "编曲", "編曲", "和声", "和聲", "混音", "吉他", "制作人", "製作人", "演唱", "原唱", "翻唱", "后期", "後期", "和音", "录音", "錄音", "策划", "策劃", "伴奏", "美工", "海报", "海報", "旁白", "producedby",
    "arrangedby", "mixing", "mastering", "vocal", "vocals", "guitar", "bass", "drums", "producer", "arranger",
];
const CREDIT_SUFFIXES: &[char] = &['词', '詞', '曲', '声', '聲', '音'];

fn norm_tag(t: &str) -> String {
    t.to_lowercase().split_whitespace().collect()
}

fn is_credit_tag(t: &str) -> bool {
    WRITER_TAGS.contains(&t) || CREDIT_TAGS.contains(&t) || (t.chars().count() <= 4 && t.ends_with(CREDIT_SUFFIXES))
}

fn tag_pieces(n: &str) -> Vec<String> {
    let no_latin: String = n.chars().filter(|c| !c.is_ascii_lowercase()).collect();
    no_latin.split(['/', '&', '、', ',', '，', '・', '·']).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// `X`: a label that only names credits.
fn is_credit_label(t: &str) -> bool {
    let n = norm_tag(t);
    if WRITER_TAGS.contains(&n.as_str()) || CREDIT_TAGS.contains(&n.as_str()) {
        return true;
    }
    let pieces = tag_pieces(&n);
    !pieces.is_empty() && pieces.iter().all(|p| is_credit_tag(p))
}

fn is_writer_label(t: &str) -> bool {
    let n = norm_tag(t);
    WRITER_TAGS.contains(&n.as_str()) || (is_credit_label(t) && tag_pieces(&n).iter().any(|p| WRITER_TAGS.contains(&p.as_str())))
}

fn split_label(t: &str) -> Option<(&str, &str)> {
    let i = t.find([':', '：'])?;
    let sep = t[i..].chars().next()?.len_utf8();
    let (name, rest) = (&t[..i], t[i + sep..].trim_start());
    (!name.is_empty() && !rest.is_empty()).then_some((name, rest))
}

/// `yt`: a "Label: names" credit line rather than a lyric.
fn is_credit_line(t: &str) -> bool {
    split_label(t.trim()).is_some_and(|(name, _)| is_credit_label(name))
}

fn split_names(t: &str) -> Vec<String> {
    t.split(['/', '、', '，', ',']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

/// `tt`: the writers named on a credit line.
fn writers_on(t: &str) -> Vec<String> {
    match split_label(t.trim()) {
        Some((name, rest)) if is_writer_label(name) => split_names(rest),
        _ => vec![],
    }
}

fn dedup(names: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let n = n.trim().to_owned();
        if !n.is_empty() && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

// ------------------------------------------------------------------- LRC

/// `V`: an LRC timestamp (`mm:ss.xx`, `h:mm:ss.xx` or seconds) in ms.
fn lrc_time(t: &str) -> i32 {
    let p: Vec<&str> = t.split(':').collect();
    let s = match p.len() {
        1 => p[0].parse::<f64>().unwrap_or(0.0) * 1000.0,
        2 => p[0].parse::<f64>().unwrap_or(0.0).trunc() * 60_000.0 + p[1].parse::<f64>().unwrap_or(0.0) * 1000.0,
        3 => p[0].parse::<f64>().unwrap_or(0.0).trunc() * 3_600_000.0 + p[1].parse::<f64>().unwrap_or(0.0).trunc() * 60_000.0 + p[2].parse::<f64>().unwrap_or(0.0) * 1000.0,
        _ => 0.0,
    };
    s.round() as i32
}

const LRC_META_TAGS: &[&str] = &["ti", "ar", "al", "au", "lr", "length", "by", "offset", "re", "tool", "ve", "#"];

/// `[mm:ss.xx]` tags: (byte range, time text).
fn line_stamps(s: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    stamps(s, '[', ']')
}

/// `<mm:ss.xx>` word stamps.
fn word_stamps(s: &str) -> Vec<(std::ops::Range<usize>, &str)> {
    stamps(s, '<', '>')
}

fn stamps(s: &str, open: char, close: char) -> Vec<(std::ops::Range<usize>, &str)> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(o) = s[i..].find(open) {
        let o = i + o;
        let Some(c) = s[o + 1..].find(close) else { break };
        let inner = &s[o + 1..o + 1 + c];
        let is_time = inner.split_once(':').is_some_and(|(m, sec)| {
            !m.is_empty() && m.bytes().all(|b| b.is_ascii_digit()) && sec.split_once('.').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|b| b.is_ascii_digit()))
        });
        if is_time {
            out.push((o..o + c + 2, inner));
            i = o + c + 2;
        } else {
            i = o + open.len_utf8();
        }
    }
    out
}

/// Text and stamps alternating, the way JS `split` with a capture group returns them.
fn split_stamps(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut at = 0;
    for (r, t) in word_stamps(s) {
        out.push(&s[at..r.start]);
        out.push(t);
        at = r.end;
    }
    out.push(&s[at..]);
    out
}

fn remove_ranges(s: &str, ranges: &[(std::ops::Range<usize>, &str)]) -> String {
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for (r, _) in ranges {
        out.push_str(&s[at..r.start]);
        at = r.end;
    }
    out.push_str(&s[at..]);
    out
}

/// `parseLRC`: line LRC, enhanced (word-by-word) LRC and `[bg: …]` background vocals.
pub fn parse_lrc(text: &str, song_ms: i32) -> Vec<Line> {
    let mut lines: Vec<Line> = Vec::new();
    let mut meta: HashMap<String, String> = HashMap::new();
    for raw in text.split('\n') {
        let a = raw.trim();
        if let Some(inner) = a.strip_prefix('[').and_then(|r| r.strip_suffix(']'))
            && let Some((tag, val)) = inner.split_once(':')
            && !tag.is_empty()
            && tag.chars().all(|c| c.is_alphanumeric() || c == '_')
            && LRC_META_TAGS.contains(&tag)
        {
            meta.insert(tag.to_owned(), val.to_owned());
            continue;
        }
        let ls = line_stamps(a);
        if ls.is_empty() {
            continue;
        }
        let times: Vec<i32> = ls.iter().map(|(_, t)| lrc_time(t)).collect();
        let (c, u) = (*times.iter().min().unwrap(), *times.iter().max().unwrap());
        let g = remove_ranges(a, &ls).trim().to_owned();
        // `[bg: …]` at the end of the line.
        let (main, bg) = match g.rfind("[bg:") {
            Some(i) if g[i..].trim_end().ends_with(']') => {
                let inner = g[i + 4..].trim_end();
                (g[..i].to_owned(), Some(inner[..inner.len() - 1].to_owned()))
            }
            _ => (g.clone(), None),
        };
        let o = split_stamps(&main);
        // Whitespace-only text between two stamps: the words are spaced by their own segments.
        let spaced = o.iter().enumerate().any(|(e, w)| e % 2 == 0 && e > 0 && e < o.len() - 1 && !w.is_empty() && w.trim().is_empty());
        let mut parts: Vec<Part> = Vec::new();
        let mut prev: Option<i32> = None;
        let mut b = String::new();
        let mut walk = |w: &str, is_bg: bool, parts: &mut Vec<Part>, b: &mut String| {
            for (m, seg) in split_stamps(w).into_iter().enumerate() {
                if m % 2 == 0 {
                    let mut d = seg.to_owned();
                    if spaced {
                        let t = d.trim();
                        d = if t.is_empty() && !d.is_empty() { " ".to_owned() } else { t.to_owned() };
                    }
                    b.push_str(&d);
                    if let Some(last) = parts.last_mut() {
                        last.text.push_str(&d);
                    }
                } else {
                    let d = lrc_time(seg);
                    if let (Some(p), Some(last)) = (prev, parts.last_mut()) {
                        last.dur = d - p;
                    }
                    parts.push(Part { start: d, dur: 0, text: String::new(), bg: is_bg });
                    prev = Some(d);
                }
            }
        };
        walk(&main, false, &mut parts, &mut b);
        if let Some(bg) = &bg {
            walk(bg, true, &mut parts, &mut b);
        }
        let plain: String = remove_ranges(&main, &word_stamps(&main));
        if is_credit_line(&plain) {
            continue;
        }
        lines.push(Line { start: c, dur: u - c, text: b.trim().to_owned(), parts, ..Default::default() });
    }
    let n = lines.len();
    for l in 0..n {
        if l + 1 < n {
            let next_start = lines[l + 1].start;
            let a = &mut lines[l];
            if a.dur == 0 {
                a.dur = (next_start - a.start).max(0);
            }
            if !a.parts.is_empty() {
                let mut c = next_start;
                for f in &a.parts {
                    c = c.max(f.start);
                }
                let last = a.parts.last_mut().unwrap();
                last.dur = (next_start - last.start).max(0);
                a.dur = (c - a.start).max(0);
            }
        } else {
            let a = &mut lines[l];
            let i = song_ms - a.start;
            if a.dur == 0 && i > 0 {
                a.dur = i;
            }
            if let Some(last) = a.parts.last_mut() {
                let u = song_ms - last.start;
                if u > 0 {
                    last.dur = u;
                }
            }
        }
    }
    if let Some(off) = meta.get("offset") {
        let off = (off.trim().parse::<f64>().unwrap_or(0.0) * 1000.0) as i32;
        for a in &mut lines {
            a.start -= off;
            for p in &mut a.parts {
                p.start -= off;
            }
        }
    }
    lines
}

/// `lrcFixers`: Musixmatch word-by-word quirks (spaces carrying a word's tail, and
/// files where most words were given a token 0–100 ms).
pub fn lrc_fixers(lines: &mut [Line]) {
    for e in lines.iter_mut() {
        for r in 1..e.parts.len() {
            let (l, o) = {
                let (a, b) = e.parts.split_at_mut(r);
                (&mut a[r - 1], &mut b[0])
            };
            if o.text == " " && l.text != " " {
                let a = o.dur - l.dur;
                if a.abs() <= 15 || o.dur <= 100 {
                    let i = o.dur;
                    l.dur += i;
                    o.dur -= i;
                    o.start += i;
                }
            }
        }
    }
    let (mut short, mut total) = (0, 0);
    for e in lines.iter() {
        if e.parts.is_empty() {
            continue;
        }
        for o in e.parts.iter().take(e.parts.len().saturating_sub(2)) {
            if o.text != " " {
                if o.dur <= 100 {
                    short += 1;
                }
                total += 1;
            }
        }
    }
    if total > 0 && short as f32 / total as f32 > 0.5 {
        for e in 0..lines.len() {
            for o in 0..lines[e].parts.len() {
                if lines[e].parts[o].text == " " || lines[e].parts[o].dur > 400 {
                    continue;
                }
                let next = if o + 1 < lines[e].parts.len() {
                    Some((e, o + 1))
                } else if e + 1 < lines.len() && !lines[e + 1].parts.is_empty() {
                    Some((e + 1, 0))
                } else {
                    None
                };
                match next {
                    None => lines[e].parts[o].dur = 300,
                    Some((ne, no)) => {
                        let a = lines[ne].parts[no].clone();
                        if a.text == " " {
                            lines[e].parts[o].dur += a.dur;
                            let a = &mut lines[ne].parts[no];
                            a.start += a.dur;
                            a.dur = 0;
                        } else {
                            lines[e].parts[o].dur = a.start - lines[e].parts[o].start;
                        }
                    }
                }
            }
        }
    }
}

fn lrc_songwriters(text: &str) -> Vec<String> {
    let mut n = Vec::new();
    for s in text.split('\n') {
        let e = s.trim();
        if let Some(inner) = e.strip_prefix('[').and_then(|r| r.strip_suffix(']'))
            && let Some((tag, val)) = inner.split_once(':')
            && (tag == "au" || tag == "lr")
        {
            n.extend(split_names(val));
            continue;
        }
        let ls = line_stamps(e);
        if !ls.is_empty() {
            let o = remove_ranges(e, &ls);
            let o = match o.rfind("[bg:") {
                Some(i) => o[..i].to_owned(),
                None => o,
            };
            n.extend(writers_on(&remove_ranges(&o, &word_stamps(&o))));
        }
    }
    dedup(n)
}

pub fn parse_plain(text: &str) -> Vec<Line> {
    text.split('\n').map(|s| Line { text: s.to_owned(), ..Default::default() }).collect()
}

// ------------------------------------------------------------------- QRC

struct QrcLine {
    time: i32,
    duration: i32,
    text: String,
    syllables: Vec<(String, i32, i32)>,
    agent: Option<String>,
}

struct Singers {
    aliases: HashMap<String, String>,
    next: u32,
    current: Option<String>,
}

fn qrc_content(t: &str) -> String {
    let Some(i) = t.find("LyricContent=\"") else { return t.to_owned() };
    let rest = &t[i + 14..];
    // Up to the closing quote that ends the attribute (`"/>`, `">` or `" name=`).
    let mut end = None;
    for (j, _) in rest.match_indices('"') {
        let after = rest[j + 1..].trim_start();
        if after.starts_with("/>") || after.starts_with('>') || after.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphabetic())) {
            end = Some(j);
            break;
        }
    }
    let Some(end) = end else { return t.to_owned() };
    rest[..end].replace("&quot;", "\"").replace("&amp;", "&")
}

/// `[start,duration]` at the start of a QRC line.
fn qrc_header(t: &str) -> Option<(i32, i32, &str)> {
    let inner = t.strip_prefix('[')?;
    let close = inner.find(']')?;
    let (a, b) = inner[..close].split_once(',')?;
    Some((a.parse().ok()?, b.parse().ok()?, &inner[close + 1..]))
}

/// `lt`: `text(start,duration)` syllables.
fn qrc_syllables(t: &str) -> Vec<(String, i32, i32)> {
    let mut out = Vec::new();
    let mut s = 0;
    let mut i = 0;
    while let Some(o) = t[i..].find('(') {
        let o = i + o;
        let parsed = t[o + 1..].find(')').and_then(|c| {
            let (a, b) = t[o + 1..o + 1 + c].split_once(',')?;
            let ok = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
            (ok(a) && ok(b)).then(|| (a.parse::<i32>().ok(), b.parse::<i32>().ok(), o + 2 + c))
        });
        match parsed {
            Some((Some(a), Some(b), end)) => {
                out.push((t[s..o].to_owned(), a, b));
                s = end;
                i = end;
            }
            _ => i = o + 1,
        }
    }
    out
}

fn assign_singer(name: &str, line: &mut QrcLine, st: &mut Singers) {
    if !st.aliases.contains_key(name) {
        let up = name.to_uppercase();
        let group = up == "合" || up == "ALL" || up == "合唱";
        let id = if group {
            "v1000".to_owned()
        } else {
            let id = format!("v{}", st.next);
            st.next += 1;
            id
        };
        st.aliases.insert(name.to_owned(), id);
    }
    line.agent = st.aliases.get(name).cloned();
}

fn retime(line: &mut QrcLine) {
    if let (Some(f), Some(l)) = (line.syllables.first(), line.syllables.last()) {
        line.time = f.1;
        line.duration = l.1 + l.2 - f.1;
    }
}

/// `jt`: Sørensen–Dice similarity of character bigrams.
fn similarity(a: &str, b: &str) -> f32 {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.to_lowercase().chars().collect());
    if a.len() < 2 || b.len() < 2 {
        return 0.0;
    }
    let mut map: HashMap<(char, char), i32> = HashMap::new();
    for w in a.windows(2) {
        *map.entry((w[0], w[1])).or_default() += 1;
    }
    let mut hits = 0;
    for w in b.windows(2) {
        if let Some(c) = map.get_mut(&(w[0], w[1]))
            && *c > 0
        {
            *c -= 1;
            hits += 1;
        }
    }
    hits as f32 * 2.0 / (a.len() + b.len() - 2) as f32
}

/// `Bt`: keep a QRC line? Drops title/credit lines and pulls "Singer: …" prefixes into agents.
fn keep_qrc_line(t: &mut QrcLine, st: &mut Singers, early: bool, meta: Option<(&str, &str)>) -> bool {
    if t.syllables.is_empty() {
        if let Some(c) = &st.current {
            t.agent = Some(c.clone());
        }
        return true;
    }
    if early {
        if let Some((title, artist)) = meta
            && (!title.is_empty() || !artist.is_empty())
        {
            let b = |p: &str| p.to_lowercase().chars().filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || ('\u{3000}'..='\u{9fff}').contains(c) || ('\u{ac00}'..='\u{d7af}').contains(c)).collect::<String>();
            let (h, tt, r) = (b(&t.text), b(title), b(artist));
            if (!tt.is_empty() && h.contains(&tt) && !r.is_empty() && h.contains(&r))
                || (!tt.is_empty() && h.contains(&tt) && r.is_empty() && h.chars().count() < tt.chars().count() + 15)
                || (!r.is_empty() && h == r)
            {
                return false;
            }
            if similarity(&t.text, &format!("{title} {artist}")) > 0.5 {
                return false;
            }
        }
        if t.syllables.len() > 2 && t.syllables.iter().all(|s| (s.2 - t.syllables[0].2).abs() < 10) {
            return false;
        }
    }
    if let Some(c) = &st.current {
        t.agent = Some(c.clone());
    }
    let mut r = String::new();
    let mut o = 0;
    for p in &t.syllables {
        r.push_str(&p.0);
        o += 1;
        if r.contains(':') || r.contains('：') {
            break;
        }
        if r.chars().count() > 40 {
            return true;
        }
    }
    let colon = r.find([':', '：']);
    let Some(ci) = colon else { return true };
    let name = r[..ci].trim().to_owned();
    let after = &r[ci + r[ci..].chars().next().unwrap().len_utf8()..];
    if name.is_empty() {
        return true;
    }
    if after.trim().is_empty() {
        // "Singer:" on its own.
        if is_credit_label(&name) {
            return false;
        }
        if name.chars().count() <= 30 {
            t.syllables.drain(..o);
            t.text = t.text.get(r.len()..).unwrap_or_default().to_owned();
            assign_singer(&name, t, st);
            st.current = st.aliases.get(&name).cloned();
            retime(t);
        }
        return true;
    }
    if is_credit_label(&name) {
        return false;
    }
    if name.chars().count() > 20 {
        return true;
    }
    let rest = after.trim_start().to_owned();
    let u = o - 1;
    let tail = t.syllables[u].0.find([':', '：']).map(|i| t.syllables[u].0[i..].chars().skip(1).collect::<String>().trim_start().to_owned()).unwrap_or_default();
    if !tail.is_empty() {
        t.syllables[u].0 = tail;
        t.syllables.drain(..u);
    } else {
        t.syllables.drain(..o);
    }
    assign_singer(&name, t, st);
    st.current = st.aliases.get(&name).cloned();
    t.text = rest;
    retime(t);
    true
}

/// `parseQRC`: QQ Music's syllable format.
pub fn parse_qrc(text: &str, song_ms: i32, meta: Option<(&str, &str)>) -> Vec<Line> {
    if text.is_empty() {
        return vec![];
    }
    let content = qrc_content(text);
    let mut r: Vec<QrcLine> = Vec::new();
    let mut st = Singers { aliases: HashMap::new(), next: 1, current: None };
    for a in content.split('\n') {
        let i = a.trim();
        if i.is_empty() || (i.starts_with('[') && i[1..].find(':').is_some_and(|c| c > 0 && i[1..1 + c].chars().all(|ch| ch.is_ascii_alphabetic()))) {
            continue;
        }
        let Some((time, duration, rest)) = qrc_header(i) else { continue };
        let syllables = qrc_syllables(rest);
        let text = syllables.iter().map(|s| s.0.as_str()).collect::<String>();
        let mut g = QrcLine { time, duration, text, syllables, agent: None };
        let early = r.len() < 5;
        if keep_qrc_line(&mut g, &mut st, early, meta) {
            r.push(g);
        }
    }
    if r.is_empty() {
        return vec![];
    }
    let n = r.len();
    let lines = (0..n)
        .map(|i| {
            let a = &r[i];
            let mut parts: Vec<Part> = a.syllables.iter().map(|(t, s, d)| Part { start: *s, dur: *d, text: t.clone(), bg: false }).collect();
            let mut u = a.duration;
            if u == 0 && i + 1 < n {
                u = (r[i + 1].time - a.time).max(0);
            } else if u == 0 {
                u = song_ms - a.time;
            }
            if let Some(f) = parts.last_mut()
                && f.dur == 0
            {
                f.dur = if i + 1 < n { (r[i + 1].time - f.start).max(0) } else { song_ms - f.start };
            }
            Line { start: a.time, dur: u, text: a.text.clone(), parts, agent: a.agent.clone(), ..Default::default() }
        })
        .collect();
    insert_instrumentals(lines, song_ms)
}

fn qrc_songwriters(text: &str) -> Vec<String> {
    let mut n = Vec::new();
    for s in qrc_content(text).split('\n') {
        if let Some((_, _, rest)) = qrc_header(s.trim()) {
            let t: String = qrc_syllables(rest).into_iter().map(|s| s.0).collect();
            n.extend(writers_on(&t));
        }
    }
    dedup(n)
}

// ------------------------------------------------------------------- TTML

pub struct Ttml {
    pub lines: Vec<Line>,
    pub word_synced: bool,
    pub language: Option<String>,
    pub songwriters: Vec<String>,
}

/// `C` (parseTTMLTime): `1.5s` / `2m` / `1h` / `250ms`, or `h:m:s.fff`.
pub fn ttml_time(t: &str) -> i32 {
    let t = t.trim();
    if t.is_empty() {
        return 0;
    }
    for (suffix, mul) in [("ms", 1.0), ("h", 3_600_000.0), ("m", 60_000.0), ("s", 1000.0)] {
        if let Some(n) = t.strip_suffix(suffix)
            && !n.is_empty()
            && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        {
            return (n.parse::<f64>().unwrap_or(0.0) * mul).round() as i32;
        }
    }
    let s: Vec<f64> = t.split(':').map(|p| p.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect::<String>().parse::<f64>().unwrap_or(0.0)).collect();
    let ms = match s.len() {
        1 => s[0] * 1000.0,
        2 => s[0].trunc() * 60_000.0 + s[1] * 1000.0,
        3 => s[0].trunc() * 3_600_000.0 + s[1].trunc() * 60_000.0 + s[2] * 1000.0,
        _ => 0.0,
    };
    ms.round() as i32
}

/// `At`: declare prefixes the file uses without binding (an XML parser refuses them).
fn bind_prefixes(t: &str) -> String {
    let Some(start) = t.find("<tt") else { return t.to_owned() };
    let Some(len) = t[start..].find('>') else { return t.to_owned() };
    let tag = &t[start..start + len + 1];
    let mut declared: Vec<String> = vec!["xml".into(), "xmlns".into()];
    for (i, _) in tag.match_indices("xmlns:") {
        let name: String = tag[i + 6..].chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-')).collect();
        declared.push(name);
    }
    let mut used: Vec<String> = Vec::new();
    let bytes: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        // `<prefix:` / `</prefix:` and ` prefix:attr=`
        let at_tag = bytes[i] == '<' || (bytes[i] == '/' && i > 0 && bytes[i - 1] == '<');
        let at_attr = bytes[i].is_whitespace();
        if at_tag || at_attr {
            let mut j = i + 1;
            let mut name = String::new();
            while j < bytes.len() && (bytes[j].is_alphanumeric() || matches!(bytes[j], '_' | '.' | '-')) {
                name.push(bytes[j]);
                j += 1;
            }
            if !name.is_empty() && name.starts_with(|c: char| c.is_ascii_alphabetic()) && j < bytes.len() && bytes[j] == ':' {
                let ok = if at_attr {
                    let mut k = j + 1;
                    while k < bytes.len() && (bytes[k].is_alphanumeric() || matches!(bytes[k], '_' | '.' | '-')) {
                        k += 1;
                    }
                    while k < bytes.len() && bytes[k].is_whitespace() {
                        k += 1;
                    }
                    k < bytes.len() && bytes[k] == '='
                } else {
                    true
                };
                if ok && !used.contains(&name) {
                    used.push(name);
                }
            }
        }
        i += 1;
    }
    let missing: Vec<&String> = used.iter().filter(|u| !declared.contains(u)).collect();
    if missing.is_empty() {
        return t.to_owned();
    }
    let extra: String = missing.iter().map(|m| format!(" xmlns:{m}=\"urn:braccato:unbound:{m}\"")).collect();
    let new_tag = format!("{}{}>", &tag[..tag.len() - 1], extra);
    t.replacen(tag, &new_tag, 1)
}

fn attr<'a>(n: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    n.attributes().find(|a| a.name() == name).map(|a| a.value())
}

/// `D`: text of a node and its spans.
fn span_text(n: roxmltree::Node) -> String {
    let mut s = String::new();
    for c in n.children() {
        if let Some(t) = c.text().filter(|_| c.is_text()) {
            s.push_str(t);
        } else if c.is_element() && c.tag_name().name() == "span" {
            s.push_str(&span_text(c));
        }
    }
    s
}

/// `U`: a paragraph's (or transliteration's) children as parts and text.
fn ttml_parts(node: roxmltree::Node, line_start: i32) -> (Vec<Part>, String, bool) {
    let mut s = String::new();
    let mut e: Vec<Part> = Vec::new();
    let mut timed = false;
    for u in node.children() {
        let bg = u.is_element() && attr(u, "role") == Some("x-bg");
        let group: Vec<roxmltree::Node> = if bg { u.children().collect() } else { vec![u] };
        for m in group {
            if m.is_text() {
                let t = m.text().unwrap_or_default();
                if t.is_empty() {
                    continue;
                }
                s.push_str(t);
                let start = e.last().map_or(line_start, |p| p.start + p.dur);
                e.push(Part { start, dur: 0, text: t.to_owned(), bg });
            } else if m.is_element() && m.tag_name().name() == "span" {
                let p = span_text(m);
                if p.is_empty() {
                    continue;
                }
                let b = ttml_time(attr(m, "begin").unwrap_or_default());
                let h = ttml_time(attr(m, "end").unwrap_or_default());
                e.push(Part { start: b, dur: h - b, text: p.clone(), bg });
                s.push_str(&p);
                timed = true;
            }
        }
    }
    if !timed {
        e.clear();
    }
    (e, s, timed)
}

/// `parseTTMLContent`: Apple-style TTML with agents, background vocals, and the
/// translations and transliterations in its iTunes metadata.
pub fn parse_ttml(text: &str, song_ms: i32) -> Ttml {
    let empty = |language| Ttml { lines: vec![], word_synced: false, language, songwriters: vec![] };
    let src = bind_prefixes(&text.replace("\\\"", "\""));
    let Ok(doc) = roxmltree::Document::parse_with_options(&src, roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }) else {
        return empty(None);
    };
    let tt = doc.root_element();
    if tt.tag_name().name() != "tt" {
        return empty(None);
    }
    let body = tt.children().find(|n| n.tag_name().name() == "body");
    let language = attr(tt, "lang").or_else(|| body.and_then(|b| attr(b, "lang"))).map(str::to_owned);
    let Some(body) = body else { return empty(language) };
    let head_meta = tt.children().find(|n| n.tag_name().name() == "head").and_then(|h| h.children().find(|n| n.tag_name().name() == "metadata"));
    // Agents: people and characters are v1, v2, …; anything else sings for everyone.
    let mut agents: HashMap<String, String> = HashMap::new();
    if let Some(m) = head_meta {
        let mut k = 0;
        for a in m.children().filter(|n| n.tag_name().name() == "agent") {
            let Some(id) = attr(a, "id") else { continue };
            let kind = attr(a, "type").unwrap_or_default();
            if kind == "person" || kind == "character" {
                k += 1;
                agents.insert(id.to_owned(), format!("v{k}"));
            } else {
                agents.insert(id.to_owned(), "v1000".to_owned());
            }
        }
    }
    let ps: Vec<roxmltree::Node> = body.children().filter(|n| n.tag_name().name() == "div").flat_map(|d| d.children().filter(|n| n.tag_name().name() == "p")).collect();
    if ps.is_empty() {
        return empty(language);
    }
    let mut lines: Vec<Line> = Vec::new();
    let mut keys: HashMap<String, Vec<usize>> = HashMap::new();
    let mut word_synced = false;
    for p in ps {
        let Some(begin) = attr(p, "begin") else { continue };
        let start = ttml_time(begin);
        let end = ttml_time(attr(p, "end").unwrap_or_default());
        let (parts, text, timed) = ttml_parts(p, start);
        word_synced |= timed;
        let agent = attr(p, "agent").map(|a| agents.get(a).cloned().unwrap_or_else(|| a.to_owned()));
        if let Some(k) = attr(p, "key") {
            keys.entry(k.to_owned()).or_default().push(lines.len());
        }
        lines.push(Line { start, dur: end - start, text, parts, agent, ..Default::default() });
    }
    // Translations and transliterations, matched to lines by key.
    let meta_root = head_meta.and_then(|m| m.descendants().find(|n| n.tag_name().name() == "iTunesMetadata")).or(head_meta);
    if let Some(m) = meta_root {
        if let Some(ts) = m.descendants().find(|n| n.tag_name().name() == "translations") {
            let default_lang = attr(ts, "lang");
            for t in ts.children().filter(|n| n.tag_name().name() == "translation") {
                let lang = attr(t, "lang").or(default_lang);
                for item in t.children().filter(|n| n.is_element()) {
                    let Some(key) = attr(item, "for").or_else(|| attr(t, "for")) else { continue };
                    let txt = span_text(item);
                    let (Some(lang), false) = (lang, txt.is_empty()) else { continue };
                    for &i in keys.get(key).map(Vec::as_slice).unwrap_or_default() {
                        lines[i].translations.push((lang.to_owned(), txt.clone()));
                    }
                }
            }
        }
        if let Some(ts) = m.descendants().find(|n| n.tag_name().name() == "transliterations") {
            for t in ts.children().filter(|n| n.tag_name().name() == "transliteration") {
                for item in t.children().filter(|n| n.is_element()) {
                    let Some(key) = attr(item, "for") else { continue };
                    for &i in keys.get(key).map(Vec::as_slice).unwrap_or_default() {
                        let (parts, text, _) = ttml_parts(item, lines[i].start);
                        if text.is_empty() {
                            continue;
                        }
                        lines[i].romanization = Some(text);
                        lines[i].timed_roman = parts;
                    }
                }
            }
        }
    }
    let song = attr(body, "dur").map(ttml_time).unwrap_or(song_ms);
    let songwriters = {
        let mut n = Vec::new();
        if let Some(m) = head_meta {
            if let Some(sw) = m.descendants().find(|n| n.tag_name().name() == "songwriters") {
                for w in sw.children().filter(|n| n.tag_name().name() == "songwriter") {
                    n.push(span_text(w));
                }
            }
            for meta in m.children().filter(|n| n.tag_name().name() == "meta") {
                if matches!(attr(meta, "key"), Some("songwriter" | "songwriters"))
                    && let Some(v) = attr(meta, "value")
                {
                    n.push(v.to_owned());
                }
            }
        }
        dedup(n)
    };
    Ttml { lines: insert_instrumentals(lines, song), word_synced, language, songwriters }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timed(lines: &[(i32, i32, &str, bool)], sync: Sync) -> Lyrics {
        let lines = lines.iter().map(|&(start, dur, text, instrumental)| Line { start, dur, text: text.into(), instrumental, ..Default::default() }).collect();
        Lyrics { lines, sync, provider: Provider::LrclibSynced, language: None, songwriters: vec![], unison: None }
    }

    #[test]
    fn lrc_has_a_timed_line_each_and_clears_the_quiet() {
        let l = timed(
            &[(1500, 2000, " Hello ", false), (3500, 1000, "world", false), (4500, 8000, "", true), (12500, 1000, "again", false), (61_230, 500, "late", false)],
            Sync::Line,
        );
        assert_eq!(to_lrc(&l, 0), "[00:01.50]Hello
[00:03.50]world
[00:04.50]
[00:12.50]again
[00:13.50]
[01:01.23]late
[01:01.73]");
        // Shown 0.5 s later in the app: so in the file; never before the start.
        assert_eq!(to_lrc(&l, 500).lines().next(), Some("[00:02.00]Hello"));
        assert_eq!(to_lrc(&l, -2000).lines().next(), Some("[00:00.00]Hello"));
        // Word-timed lyrics go in by line: what every LRC reader takes.
        assert_eq!(to_lrc(&timed(&[(0, 900, "Hi", false)], Sync::Word), 0), "[00:00.00]Hi
[00:00.90]");
        // Without timing, just the words.
        assert_eq!(to_lrc(&timed(&[(0, 0, "One", false), (0, 0, "Two", false)], Sync::None), 0), "One
Two");
    }

    #[test]
    fn enhanced_lrc_parts() {
        let l = parse_lrc("[00:31.69] <00:31.69> Like <00:35.63>   <00:35.64> the <00:35.69>\n[00:40.00] Next", 60_000);
        assert_eq!(l[0].text, "Like the");
        assert_eq!(l[0].parts[0].start, 31690);
        // Spaced files: word segments are trimmed, spaces get their own parts.
        assert_eq!(l[0].parts[0].text, "Like");
        assert_eq!(l[0].parts[1].text, " ");
        assert_eq!(l[0].parts[0].dur, 3940);
        assert_eq!(l[1].start, 40000);
        // Last line runs to the end of the song.
        assert_eq!(l[1].dur, 20000);
    }

    #[test]
    fn lrc_skips_credits_and_reads_offset() {
        // The extension reads `offset` in seconds.
        let l = parse_lrc("[offset:+0.5]\n[00:01.00]作词 : 野田洋次郎\n[00:05.00]Hello\n[00:07.00]World", 10_000);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].start, 4500);
        assert_eq!(lrc_songwriters("[00:01.00]作词 : 野田洋次郎\n"), vec!["野田洋次郎"]);
    }

    #[test]
    fn lrc_fixers_move_space_time_to_word() {
        let mut l = parse_lrc("[00:01.00]<00:01.00>a<00:01.50> <00:02.00>b<00:02.50>\n[00:03.00]x", 5000);
        lrc_fixers(&mut l);
        assert_eq!(l[0].parts[0].dur, 1000);
    }

    #[test]
    fn qrc_drops_title_and_reads_syllables() {
        let xml = "<Lyric_1 LyricContent=\"[ti:x]\n[0,6350]Song - Artist(0,198)\n[1000,2000]Get(1000,500) (1500,10)Lucky(1510,490)\n\"/>";
        let l = parse_qrc(xml, 3000, Some(("Song", "Artist")));
        let sung: Vec<&Line> = l.iter().filter(|l| !l.instrumental).collect();
        assert_eq!(sung.len(), 1);
        assert_eq!(sung[0].text, "Get Lucky");
        assert_eq!(sung[0].parts[2].start, 1510);
    }

    #[test]
    fn ttml_parts_background_agents_and_extras() {
        let xml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:itunes="http://music.apple.com/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" xml:lang="ja"><head><metadata><ttm:agent type="person" xml:id="v1"/><ttm:agent type="person" xml:id="v2"/><iTunesMetadata xmlns="http://music.apple.com/lyric-ttml-internal"><translations><translation xml:lang="en"><text for="L1">Hello world</text></translation></translations><songwriters><songwriter>野田洋次郎</songwriter></songwriters><transliterations><transliteration xml:lang="ja-Latn"><text for="L1"><span begin="1.0" end="2.0">kon</span> <span begin="2.0" end="3.0">nichiwa</span></text></transliteration></transliterations></iTunesMetadata></metadata></head><body dur="20.0"><div>
<p begin="1.0" end="3.0" itunes:key="L1" ttm:agent="v1"><span begin="1.0" end="1.5">こん</span><span begin="1.5" end="2.0">に</span> <span begin="2.0" end="3.0">ちは</span><span ttm:role="x-bg"><span begin="2.5" end="3.5">(yeah)</span></span></p>
<p begin="10.0" end="11.0" itunes:key="L2" ttm:agent="v2">Line two</p></div></body></tt>"#;
        let t = parse_ttml(xml, 0);
        assert!(t.word_synced);
        assert_eq!(t.language.as_deref(), Some("ja"));
        assert_eq!(t.songwriters, vec!["野田洋次郎"]);
        let l = &t.lines[0];
        assert_eq!(l.text, "こんに ちは(yeah)");
        assert_eq!(l.parts.len(), 5);
        assert_eq!(l.parts[2], Part { start: 2000, dur: 0, text: " ".into(), bg: false });
        assert!(l.parts[4].bg && l.parts[4].start == 2500);
        assert_eq!(l.agent.as_deref(), Some("v1"));
        assert_eq!(l.translations, vec![("en".to_owned(), "Hello world".to_owned())]);
        assert_eq!(l.romanization.as_deref(), Some("kon nichiwa"));
        assert_eq!(l.timed_roman.len(), 3);
        // A gap of more than five seconds becomes an instrumental line.
        assert!(t.lines[1].instrumental && t.lines[1].start == 3000);
        assert_eq!(t.lines[2].agent.as_deref(), Some("v2"));
        assert!(t.lines[2].parts.is_empty());
        assert!(t.lines.last().unwrap().instrumental);
    }

    #[test]
    fn ttml_line_ending_before_it_starts_runs_to_the_next() {
        // Unison's "Cinderella" (#254) ends on an empty line whose end is 0: the break
        // after the last line must come after it, not span the whole song from 0.
        let xml = r#"<tt xmlns="http://www.w3.org/ns/ttml"><body dur="00:08:00.000"><div>
<p begin="00:07:48.320" end="00:07:54.200"><span begin="00:07:48.320" end="00:07:54.200">rain</span></p>
<p begin="00:07:54.200"><span begin="00:07:54.200" end="00:07:55.000">la</span></p>
<p begin="00:07:56.000" end="00:00:00.000"></p></div></body></tt>"#;
        let lines = parse_ttml(xml, 0).lines;
        assert!(lines.windows(2).all(|w| w[0].start <= w[1].start), "{lines:?}");
        assert!(lines.iter().all(|l| l.dur >= 0), "{lines:?}");
        // (lines[0] is the break before the first line.) A line without an end runs to
        // the next one, and the empty last line to the song's end.
        assert_eq!((lines[2].start, lines[2].dur), (474_200, 1800));
        assert_eq!((lines[3].start, lines[3].dur), (476_000, 4000));
        assert_eq!(lines.len(), 4);
    }

    #[test]
    fn break_after_the_last_line_follows_the_latest_end() {
        // The last line ends inside the one before it.
        let line = |start, dur| Line { start, dur, text: "x".into(), ..Default::default() };
        let out = insert_instrumentals(vec![line(1000, 20_000), line(2000, 1000)], 60_000);
        let gap = out.last().unwrap();
        assert!(gap.instrumental && gap.start == 21_000 && gap.dur == 39_000, "{out:?}");
    }

    #[test]
    fn lrclib_picks_the_closest_synced_hit() {
        let hits: Vec<Value> = serde_json::from_value(serde_json::json!([
            { "duration": 200.0, "plainLyrics": "far off" },
            { "duration": 181.0, "plainLyrics": "plain only" },
            { "duration": 182.5, "syncedLyrics": "[00:01.00]synced", "plainLyrics": "synced" },
            { "duration": 180.0, "instrumental": true },
        ]))
        .unwrap();
        let got = from_lrclib(&hits, 180_000);
        assert_eq!(got.iter().map(|l| l.provider).collect::<Vec<_>>(), [Provider::LrclibSynced, Provider::LrclibPlain]);
        assert_eq!(got[0].lines.iter().find(|l| !l.instrumental).unwrap().text, "synced");
        // Nothing within 3 s: nothing, rather than another song's lyrics.
        assert!(from_lrclib(&hits, 120_000).is_empty());
    }

    #[test]
    fn ttml_times() {
        assert_eq!(ttml_time("1:02.345"), 62345);
        assert_eq!(ttml_time("12.5s"), 12500);
        assert_eq!(ttml_time("250ms"), 250);
        assert_eq!(ttml_time("01:00:01.000"), 3_601_000);
    }

    #[test]
    fn unison_lyrics_saved_without_a_credit_credit_unison_alone() {
        let lyrics = |provider, unison| Lyrics { lines: vec![], sync: Sync::None, provider, language: None, songwriters: vec![], unison };
        let had = UnisonCredit { video_id: "v".into(), submitter: Some(("boidu".into(), "k".into())) };
        let mut set = LyricsSet { sources: vec![lyrics(Provider::UnisonSynced, None), lyrics(Provider::UnisonPlain, Some(had.clone())), lyrics(Provider::LrclibSynced, None)] };
        set.credit_unison("v");
        assert_eq!(set.sources[0].unison, Some(UnisonCredit { video_id: "v".into(), submitter: None }));
        // One that has its credit keeps it, and other sources get none.
        assert_eq!((set.sources[1].unison.as_ref(), set.sources[2].unison.as_ref()), (Some(&had), None));
    }

    #[test]
    fn unison_credits_the_song_and_submitter() {
        let v: Value = serde_json::from_str(include_str!("testdata/unison-hey-boyyy.json")).unwrap();
        let got = from_unison(&v["data"], "asked", 180_000);
        let c = got[0].unison.as_ref().unwrap();
        assert_eq!(got[0].provider, Provider::UnisonRich);
        assert_eq!(c.song_url(), "https://unison.betterlyrics.org/song/Xk_vH2uOb2c");
        let (name, key) = c.submitter.as_ref().unwrap();
        assert_eq!(name, "boidu");
        assert_eq!(UnisonCredit::submitter_url(key), "https://unison.betterlyrics.org/curator/a80e8e35cf2d400a2d6a52abb66118690f0c81a7bfad4c4a1603d61e85ae6ea2");
        // No submitter or video id: Unison alone, linked to the song asked for.
        let bare = serde_json::json!({ "format": "plain", "lyrics": "la la" });
        let c = from_unison(&bare, "asked", 0)[0].unison.clone().unwrap();
        assert_eq!(c, UnisonCredit { video_id: "asked".into(), submitter: None });
    }

    /// LyricSlide の歌詞の、歌われる行だけを (開始, 長さ, 歌詞) で。
    fn slide(files: &[&str], video_id: &str, song_ms: i32) -> Option<Vec<(i32, i32, String)>> {
        let l = lyricslide_from(files.iter().map(|t| ("test.json", *t)), video_id, song_ms)?;
        assert_eq!((l.provider, l.sync), (Provider::LyricSlide, Sync::Line));
        assert!(l.lines.iter().all(|x| x.parts.is_empty()));
        Some(l.lines.iter().filter(|x| !x.instrumental).map(|x| (x.start, x.dur, x.text.clone())).collect())
    }

    #[test]
    fn lyricslide_reads_one_object_or_an_array() {
        let one = r#"{"videoId":"a","title":"t","lines":[{"timestamp":1000,"text":"one"},{"timestamp":3000,"text":"two"}],"createdAt":1,"updatedAt":1}"#;
        assert_eq!(slide(&[one], "a", 60_000).unwrap(), [(1000, 2000, "one".into()), (3000, 57_000, "two".into())]);
        let many = r#"[{"videoId":"a","title":"t","lines":[{"timestamp":1000,"text":"a"}],"createdAt":1,"updatedAt":1},
                       {"videoId":"b","title":"t","artist":"x","lines":[{"timestamp":2000,"text":"b"}],"createdAt":1,"updatedAt":1}]"#;
        assert_eq!(slide(&[many], "b", 0).unwrap(), [(2000, 0, "b".into())]);
        // videoId の完全一致だけで照合し、題名や歌手名は見ない。
        assert!(slide(&[many], "B", 0).is_none());
        assert!(slide(&[many], "c", 0).is_none());
        // 歌詞の無いもの、空や空白だけの行しかないものは無い扱い。
        assert!(slide(&[r#"{"videoId":"a","lines":[{"timestamp":0,"text":"  "}]}"#], "a", 0).is_none());
        assert!(slide(&[r#"{"videoId":"a"}"#], "a", 0).is_none());
    }

    #[test]
    fn lyricslide_lines_are_cleaned_sorted_and_timed() {
        let j = r#"{"videoId":"a","lines":[
            {"timestamp":9000.6,"text":"third\r\nline"},
            {"timestamp":-50,"text":"first"},
            {"timestamp":4000,"text":"   "},
            {"timestamp":2000,"text":"second\nline"}]}"#;
        // 負の時刻は 0、空白だけの行は除き、開始時刻順、改行は空白に。小数は四捨五入。
        assert_eq!(slide(&[j], "a", 0).unwrap(), [(0, 2000, "first".into()), (2000, 7001, "second line".into()), (9001, 0, "third line".into())]);
        // 曲の長さが分かれば、最終行は曲の終わりまで。後ろに間奏が入る。
        let l = lyricslide_from([("f", j)], "a", 20_000).unwrap();
        assert_eq!(l.lines.iter().find(|x| x.text == "third line").unwrap().dur, 10_999);
        // 前の間奏は insert_instrumentals が補う。
        let late = r#"{"videoId":"a","lines":[{"timestamp":10000,"text":"x"}]}"#;
        let l = lyricslide_from([("f", late)], "a", 60_000).unwrap();
        assert!(l.lines[0].instrumental && l.lines[0].dur == 10_000);
    }

    #[test]
    fn lyricslide_end_timestamps() {
        let j = r#"{"videoId":"a","lines":[
            {"timestamp":1000,"endTimestamp":2500,"text":"ends early"},
            {"timestamp":10000,"endTimestamp":30000,"text":"runs over the next"},
            {"timestamp":12000,"endTimestamp":11000,"text":"ends before it starts"},
            {"timestamp":20000,"endTimestamp":"abc","text":"bad end"},
            {"timestamp":25000,"endTimestamp":null,"text":"no end"},
            {"timestamp":40000,"endTimestamp":45000,"text":"last"}]}"#;
        let got = slide(&[j], "a", 50_000).unwrap();
        let durs: Vec<i32> = got.iter().map(|x| x.1).collect();
        // 終了時刻が開始より後ならそれを使い、次の行は超えない。不正値は次の行まで。
        assert_eq!(durs, [1500, 2000, 8000, 5000, 15_000, 5000]);
        // 終了時刻の後に5秒を超える空きがあれば間奏になる。
        let l = lyricslide_from([("f", j)], "a", 50_000).unwrap();
        assert!(l.lines.iter().any(|x| x.instrumental && x.start == 2500));
    }

    #[test]
    fn lyricslide_seconds_are_made_milliseconds() {
        // 曲が 120 秒なら、開始時刻の最大値が 245 以下のものは秒単位。
        let j = r#"{"videoId":"a","lines":[{"timestamp":1.5,"endTimestamp":3,"text":"a"},{"timestamp":110,"text":"b"}]}"#;
        assert_eq!(slide(&[j], "a", 120_000).unwrap(), [(1500, 1500, "a".into()), (110_000, 10_000, "b".into())]);
        let edge = r#"{"videoId":"a","lines":[{"timestamp":245,"text":"a"}]}"#;
        assert_eq!(slide(&[edge], "a", 120_000).unwrap()[0].0, 245_000);
        let ms = r#"{"videoId":"a","lines":[{"timestamp":246,"text":"a"}]}"#;
        assert_eq!(slide(&[ms], "a", 120_000).unwrap()[0].0, 246);
        // 長さが分からなければ補正しない。全て 0 でも補正しない。
        assert_eq!(slide(&[j], "a", 0).unwrap()[1].0, 110);
        let zero = r#"{"videoId":"a","lines":[{"timestamp":0,"text":"a"}]}"#;
        assert_eq!(slide(&[zero], "a", 120_000).unwrap(), [(0, 120_000, "a".into())]);
    }

    #[test]
    fn lyricslide_reads_older_start_keys() {
        let j = r#"{"videoId":"a","lines":[
            {"at":1000,"text":"at"},{"timeMs":2000,"text":"timeMs"},{"ms":3000,"text":"ms"},
            {"time":4000,"text":"time"},{"timestamp":null,"at":5000,"text":"null falls through"},
            {"timestamp":"6000","text":"string"},{"text":"none"}]}"#;
        let got = slide(&[j], "a", 0).unwrap();
        let starts: Vec<(i32, &str)> = got.iter().map(|x| (x.0, x.2.as_str())).collect();
        assert_eq!(starts, [(0, "none"), (1000, "at"), (2000, "timeMs"), (3000, "ms"), (4000, "time"), (5000, "null falls through"), (6000, "string")]);
    }

    #[test]
    fn lyricslide_takes_the_latest_of_the_same_song() {
        let at = |updated: i64, text: &str| format!(r#"{{"videoId":"a","lines":[{{"timestamp":1000,"text":"{text}"}}],"createdAt":0,"updatedAt":{updated}}}"#);
        let (old, new, other) = (at(100, "old"), at(300, "new"), at(200, "middle"));
        let list = format!("[{new},{old}]");
        // 同じファイルの中でも、別のファイルとの間でも、ファイルの順に関係なく。
        assert_eq!(slide(&[&list], "a", 0).unwrap()[0].2, "new");
        assert_eq!(slide(&[&old, &other, &new], "a", 0).unwrap()[0].2, "new");
        assert_eq!(slide(&[&new, &other, &old], "a", 0).unwrap()[0].2, "new");
    }

    #[test]
    fn lyricslide_skips_broken_files() {
        let good = r#"{"videoId":"a","lines":[{"timestamp":1000,"text":"ok"}]}"#;
        let bom = "\u{feff}{\"videoId\":\"b\",\"lines\":[{\"timestamp\":1000,\"text\":\"bom\"}]}";
        let files = ["{ not json", good, "", "42", r#"[1, "x", {"videoId":5}]"#, bom];
        assert_eq!(slide(&files, "a", 0).unwrap()[0].2, "ok");
        assert_eq!(slide(&files, "b", 0).unwrap()[0].2, "bom");
    }

    #[test]
    fn lyricslide_loads_every_json_file_in_its_folder() {
        let dir = std::env::temp_dir().join(format!("ytm-rs-lyricslide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(load_lyricslide(&dir, "a", 0).is_none());
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("broken.json"), "{").unwrap();
        std::fs::write(dir.join("Mine.JSON"), r#"{"videoId":"a","lines":[{"timestamp":1000,"text":"ok"}]}"#).unwrap();
        std::fs::write(dir.join("notes.txt"), r#"{"videoId":"b","lines":[{"timestamp":1000,"text":"no"}]}"#).unwrap();
        assert_eq!(load_lyricslide(&dir, "a", 0).unwrap().lines[0].text, "ok");
        assert!(load_lyricslide(&dir, "b", 0).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_lyrics_replace_what_was_kept() {
        let lyrics = |provider, text: &str| Lyrics { lines: vec![Line { start: 1, dur: 1, text: text.into(), ..Default::default() }], sync: Sync::Line, provider, language: None, songwriters: vec![], unison: None };
        let mut set = LyricsSet { sources: vec![lyrics(Provider::LyricSlide, "stale"), lyrics(Provider::LrclibSynced, "net")] };
        set.set_local(Some(lyrics(Provider::LyricSlide, "fresh")));
        assert_eq!(set.sources.iter().map(|l| l.lines[0].text.as_str()).collect::<Vec<_>>(), ["fresh", "net"]);
        set.set_local(None);
        assert_eq!(set.sources.len(), 1);
        // ネットワークが全て失敗しても、ローカルの歌詞は残る。
        let mut empty = LyricsSet::default();
        empty.set_local(Some(lyrics(Provider::LyricSlide, "mine")));
        assert_eq!(empty.get(Provider::LyricSlide).unwrap().lines[0].text, "mine");
        assert_eq!(Provider::from_key("lyricslide"), Some(Provider::LyricSlide));
        assert_eq!((Provider::ALL[0], Provider::LyricSlide.name(), Provider::LyricSlide.sync()), (Provider::LyricSlide, "LyricSlide", SyncKind::Line));
    }

    #[test]
    fn real_stream_parses_every_provider() {
        let Ok(body) = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/research/nandemonaiya.sse")) else { return };
        let q = Query { video_id: "n89SKAymNfA", song: "Nandemonaiya - movie ver.", artist: "RADWIMPS", album: None, duration: Some(343), bare_song: "", main_artist: "" };
        let got = from_stream(&body, &q);
        let keys: Vec<&str> = got.iter().map(|l| l.provider.key()).collect();
        assert!(keys.contains(&"bLyrics-richsynced"), "{keys:?}");
        let bl = got.iter().find(|l| l.provider == Provider::BLyricsRich).unwrap();
        assert_eq!(bl.sync, Sync::Word);
        assert!(bl.lines.iter().any(|l| l.timed_roman.len() > 3));
        assert_eq!(bl.songwriters, vec!["野田洋次郎"]);
    }

    #[test]
    fn lyricslide_validation_rejects_invalid_formats() {
        assert!(validate_lyricslide_json(r#"{"videoId":"a","title":"Song","artist":"Artist","lines":[{"timestamp":1000,"text":"hi"}]}"#).is_ok());
        assert!(validate_lyricslide_json("\u{feff}[{\"videoId\":\"a\",\"lines\":[{\"timestamp\":0,\"text\":\"ok\"}]}]").is_ok());
        assert!(validate_lyricslide_json("{ not json").is_err());
        assert!(validate_lyricslide_json("42").is_err());
        assert!(validate_lyricslide_json("[]").is_err());
        assert!(validate_lyricslide_json(r#"{"title":"no video id","lines":[{"timestamp":0,"text":"hi"}]}"#).is_err());
        assert!(validate_lyricslide_json(r#"{"videoId":"a"}"#).is_err());
        assert!(validate_lyricslide_json(r#"{"videoId":"a","lines":[{"timestamp":0,"text":"  "}]}"#).is_err());
        assert!(validate_lyricslide_json(r#"[{"videoId":"a","lines":[{"timestamp":0,"text":"ok"}]},{"foo":"bar"}]"#).is_err());
    }

    #[test]
    fn lyricslide_import_list_overwrite_and_delete() {
        let base = std::env::temp_dir().join(format!("ytm-rs-lyricslide-mgr-{}", std::process::id()));
        let src_dir = base.join("src");
        let store_dir = base.join("store");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&src_dir).unwrap();

        let valid1 = src_dir.join("song1.json");
        let valid2 = src_dir.join("song2.json");
        let invalid = src_dir.join("bad.json");
        std::fs::write(&valid1, r#"{"videoId":"v1","title":"One","lines":[{"timestamp":1000,"text":"hello"}]}"#).unwrap();
        std::fs::write(&valid2, r#"[{"videoId":"v2","lines":[{"timestamp":2000,"text":"world"}]}]"#).unwrap();
        std::fs::write(&invalid, r#"{"not":"lyricslide"}"#).unwrap();

        let report = import_lyricslide_files(&store_dir, &[valid1.clone(), valid2.clone(), invalid.clone()]);
        assert_eq!(report.imported, 2);
        assert_eq!(report.updated, 0);
        assert_eq!(report.rejected.len(), 1);
        assert_eq!(report.rejected[0].0, "bad.json");

        let list = list_lyricslide_files(&store_dir);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].file_name, "song1.json");
        assert_eq!(list[0].songs[0].title.as_deref(), Some("One"));
        assert_eq!(list[1].file_name, "song2.json");

        // Re-importing counts as update, invalid overwrite is rejected without clobbering.
        let report2 = import_lyricslide_files(&store_dir, std::slice::from_ref(&valid1));
        assert_eq!((report2.imported, report2.updated), (0, 1));
        assert!(overwrite_lyricslide_file(&list[0].path, &invalid).is_err());
        assert_eq!(load_lyricslide(&store_dir, "v1", 0).unwrap().lines[0].text, "hello");

        let v1_new = src_dir.join("v1_new.json");
        std::fs::write(&v1_new, r#"{"videoId":"v1","lines":[{"timestamp":1000,"text":"updated"}]}"#).unwrap();
        overwrite_lyricslide_file(&list[0].path, &v1_new).unwrap();
        assert_eq!(load_lyricslide(&store_dir, "v1", 0).unwrap().lines[0].text, "updated");

        delete_lyricslide_file(&list[0].path).unwrap();
        assert_eq!(list_lyricslide_files(&store_dir).len(), 1);
        assert!(load_lyricslide(&store_dir, "v1", 0).is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn lyricslide_real_export_shape_imports_and_lists() {
        let base = std::env::temp_dir().join(format!("ytm-rs-lyricslide-real-{}", std::process::id()));
        let src_dir = base.join("src");
        let store_dir = base.join("store");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&src_dir).unwrap();

        // Same schema as an app export: top-level array, camelCase keys, optional endTimestamp.
        let json = r#"[
            {
                "videoId": "EGo_m887aJg",
                "title": "Dummy Song",
                "lines": [
                    {"timestamp": 1000, "endTimestamp": 2500, "text": "first line"},
                    {"timestamp": 2500, "text": "second line"}
                ],
                "createdAt": 1700000000000,
                "updatedAt": 1700000100000
            }
        ]"#;
        let file = src_dir.join("lyricslide-EGo_m887aJg.json");
        std::fs::write(&file, json).unwrap();

        let report = import_lyricslide_files(&store_dir, std::slice::from_ref(&file));
        assert!(report.rejected.is_empty(), "rejected: {:?}", report.rejected);
        assert_eq!((report.imported, report.updated), (1, 0));

        let list = list_lyricslide_files(&store_dir);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].file_name, "lyricslide-EGo_m887aJg.json");
        assert_eq!(list[0].songs.len(), 1);
        assert_eq!(list[0].songs[0].title.as_deref(), Some("Dummy Song"));
        assert_eq!(load_lyricslide(&store_dir, "EGo_m887aJg", 0).unwrap().lines.len(), 2);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn lyricslide_words_japanese_and_compat_keys() {
        let j = r#"{
            "videoId": "dQw4w9WgXcQ",
            "title": "Sample",
            "lines": [
                {
                    "timestamp": 12400,
                    "endTimestamp": 15800,
                    "text": "遠い未来の夢を描いて",
                    "words": [
                        { "text": "遠い", "startMs": 12400, "endMs": 13100 },
                        { "text": "未来の", "startMs": 13100, "endMs": 14000 },
                        { "text": "", "startMs": 13900, "endMs": 14000 },
                        null,
                        { "text": "夢を", "start": 14000, "end": 14800 },
                        { "word": "描いて", "timestamp": "14800", "endTimestamp": "15800" }
                    ]
                },
                {
                    "timestamp": 16000,
                    "text": "",
                    "words": [
                        { "text": "先へ", "startMs": 16600, "endMs": 17200 },
                        { "text": "もっと", "startMs": 16000, "endMs": 16600 }
                    ]
                }
            ]
        }"#;
        let l = lyricslide_from([("ja.json", j)], "dQw4w9WgXcQ", 60_000).unwrap();
        assert_eq!((l.provider, l.sync), (Provider::LyricSlide, Sync::Word));
        let sung: Vec<&Line> = l.lines.iter().filter(|x| !x.instrumental).collect();
        assert_eq!(sung.len(), 2);
        assert_eq!(sung[0].text, "遠い未来の夢を描いて");
        assert_eq!(
            sung[0].parts,
            vec![
                Part { start: 12400, dur: 700, text: "遠い".into(), bg: false },
                Part { start: 13100, dur: 900, text: "未来の".into(), bg: false },
                Part { start: 14000, dur: 800, text: "夢を".into(), bg: false },
                Part { start: 14800, dur: 1000, text: "描いて".into(), bg: false },
            ]
        );
        // text が空でも words を時刻順に結合して行テキストを補完する。
        assert_eq!(sung[1].text, "もっと先へ");
        assert_eq!(sung[1].parts.iter().map(|p| p.text.as_str()).collect::<String>(), "もっと先へ");
        // validate_lyricslide_json も words のみの行を受理する。
        let meta = validate_lyricslide_json(j).unwrap();
        assert_eq!(meta[0].line_count, 2);
    }

    #[test]
    fn lyricslide_words_english_preserves_spaces() {
        let j = r#"{
            "videoId": "en",
            "lines": [
                {
                    "timestamp": 1000,
                    "endTimestamp": 3000,
                    "text": "Hello world again",
                    "words": [
                        { "text": "Hello", "startMs": 1000, "endMs": 1500 },
                        { "text": "world", "startMs": 1500, "endMs": 2200 },
                        { "text": "again", "startMs": 2200, "endMs": 3000 }
                    ]
                },
                {
                    "timestamp": 4000,
                    "endTimestamp": 6000,
                    "text": "Hello world",
                    "words": [
                        { "text": "Hello ", "startMs": 4000, "endMs": 5000 },
                        { "text": "world", "startMs": 5000, "endMs": 6000 }
                    ]
                },
                {
                    "timestamp": 7000,
                    "endTimestamp": 9000,
                    "text": "Never gonna give",
                    "words": [
                        { "text": "Nev", "startMs": 7000, "endMs": 7300 },
                        { "text": "er", "startMs": 7300, "endMs": 7600 },
                        { "text": "gon", "startMs": 7600, "endMs": 8000 },
                        { "text": "na", "startMs": 8000, "endMs": 8300 },
                        { "text": "give", "startMs": 8300, "endMs": 9000 }
                    ]
                },
                {
                    "timestamp": 10000,
                    "endTimestamp": 12000,
                    "text": "Keep space",
                    "words": [
                        { "text": "Keep", "startMs": 10000, "endMs": 10800 },
                        { "text": " ", "startMs": 10800, "endMs": 11000 },
                        { "text": "space", "startMs": 11000, "endMs": 12000 }
                    ]
                }
            ]
        }"#;
        let l = lyricslide_from([("en.json", j)], "en", 30_000).unwrap();
        assert_eq!(l.sync, Sync::Word);
        let sung: Vec<&Line> = l.lines.iter().filter(|x| !x.instrumental).collect();
        // スペース無しの words でも元テキストに従い空白 Part が補完される（Helloworld にならない）。
        assert_eq!(sung[0].parts.iter().map(|p| p.text.as_str()).collect::<String>(), "Hello world again");
        assert_eq!(sung[0].parts[1], Part { start: 1500, dur: 0, text: " ".into(), bg: false });
        // 既に末尾スペースを含む words には二重スペースを入れない。
        assert_eq!(sung[1].parts.len(), 2);
        assert_eq!(sung[1].parts.iter().map(|p| p.text.as_str()).collect::<String>(), "Hello world");
        // 音節分割された英単語は単語内をくっつけ、単語間だけ空白を補完する。
        assert_eq!(sung[2].parts.iter().map(|p| p.text.as_str()).collect::<String>(), "Never gonna give");
        // 明示的な空白単語も二重にせず保持する。
        assert_eq!(sung[3].parts.len(), 3);
        assert_eq!(sung[3].parts[1], Part { start: 10800, dur: 0, text: " ".into(), bg: false });
        assert_eq!(sung[3].parts.iter().map(|p| p.text.as_str()).collect::<String>(), "Keep space");
    }

    #[test]
    fn lyricslide_words_end_fallbacks_and_clamping() {
        let j = r#"{
            "videoId": "fb",
            "lines": [
                {
                    "timestamp": 1000,
                    "endTimestamp": 3000,
                    "text": "遠い未来",
                    "words": [
                        { "text": "遠い", "startMs": 1000 },
                        { "text": "未来", "startMs": 1800 }
                    ]
                },
                {
                    "timestamp": 4000,
                    "endTimestamp": 5500,
                    "text": "超える",
                    "words": [
                        { "text": "超える", "startMs": 4000, "endMs": 9000 }
                    ]
                },
                {
                    "timestamp": 6000,
                    "text": "最後",
                    "words": [
                        { "text": "最", "startMs": 6000 },
                        { "text": "後", "startMs": 6500 }
                    ]
                }
            ]
        }"#;
        // song_ms = 0（曲長不明）でも最終単語に正の dur が付き Sync::Word になる。
        let l = lyricslide_from([("fb.json", j)], "fb", 0).unwrap();
        assert_eq!(l.sync, Sync::Word);
        let sung: Vec<&Line> = l.lines.iter().filter(|x| !x.instrumental).collect();
        // 1行目: 次単語 start まで、最終単語は行末まで。
        assert_eq!((sung[0].parts[0].dur, sung[0].parts[1].dur), (800, 1200));
        // 2行目: 明示 endMs が行末を超える場合は行末でクランプ。
        assert_eq!(sung[1].parts[0].dur, 1500);
        // 3行目: 行末も曲長も不明な最終単語は正のデフォルト長。
        assert_eq!(sung[2].parts[0].dur, 500);
        assert!(sung[2].parts[1].dur > 0);
        assert!(sung[2].dur >= 500 + sung[2].parts[1].dur);
    }

    #[test]
    fn lyricslide_words_scale_seconds_to_milliseconds() {
        let j = r#"{
            "videoId": "sec",
            "lines": [
                {
                    "timestamp": 1.5,
                    "endTimestamp": 3.5,
                    "text": "遠い未来",
                    "words": [
                        { "text": "遠い", "startMs": 1.5, "endMs": 2.4 },
                        { "text": "未来", "startMs": 2.4, "endMs": 3.5 }
                    ]
                }
            ]
        }"#;
        let l = lyricslide_from([("sec.json", j)], "sec", 120_000).unwrap();
        assert_eq!(l.sync, Sync::Word);
        let sung: Vec<&Line> = l.lines.iter().filter(|x| !x.instrumental).collect();
        assert_eq!((sung[0].start, sung[0].dur), (1500, 2000));
        assert_eq!(
            sung[0].parts,
            vec![
                Part { start: 1500, dur: 900, text: "遠い".into(), bg: false },
                Part { start: 2400, dur: 1100, text: "未来".into(), bg: false },
            ]
        );
    }

    #[test]
    fn lyricslide_words_background_vocals() {
        let j = r#"{
            "videoId": "bg",
            "lines": [
                {
                    "timestamp": 1000,
                    "endTimestamp": 4000,
                    "text": "Hello world (oh yeah)",
                    "words": [
                        { "text": "Hello", "startMs": 1000, "endMs": 1600 },
                        { "text": "world", "startMs": 1600, "endMs": 2400, "bg": false },
                        { "text": "(oh", "startMs": 2500, "endMs": 3100, "bg": true },
                        { "text": "yeah)", "startMs": 3100, "endMs": 3800, "bg": true }
                    ]
                }
            ]
        }"#;
        let l = lyricslide_from([("bg.json", j)], "bg", 10_000).unwrap();
        assert_eq!(l.sync, Sync::Word);
        let sung: Vec<&Line> = l.lines.iter().filter(|x| !x.instrumental).collect();
        let main: String = sung[0].parts.iter().filter(|p| !p.bg).map(|p| p.text.as_str()).collect();
        let bg: String = sung[0].parts.iter().filter(|p| p.bg).map(|p| p.text.as_str()).collect();
        assert_eq!(main, "Hello world");
        assert_eq!(bg, "(oh yeah)");
    }

    #[test]
    fn lyricslide_line_only_remains_line_sync_and_empty_parts() {
        let j = r#"{"videoId":"old","lines":[{"timestamp":1000,"endTimestamp":3000,"text":"legacy line"},{"timestamp":4000,"text":"second line","words":[]}]}"#;
        let l = lyricslide_from([("old.json", j)], "old", 30_000).unwrap();
        assert_eq!((l.provider, l.sync), (Provider::LyricSlide, Sync::Line));
        assert!(l.lines.iter().all(|x| x.parts.is_empty()));
    }
}
