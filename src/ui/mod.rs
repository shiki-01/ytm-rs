//! The application UI: state, playback logic and the per-frame layout.
//!
//! Layout: animated album-art background (shader.rs) → sidebar, top bar and page
//! content → player bar → now-playing overlay (slides up) → toasts.

mod ab_loop;
mod watchdog;
mod account;
mod actions;
mod arrive;
mod autoscroll;
mod bar_swipe;
mod collections;
mod colorpick;
mod comments;
mod related;
pub(crate) mod dev;
mod dialogs;
mod find;
mod hotkeys;
mod integrations;
mod jam;
mod karaoke;
mod lists;
mod lyric_prefs;
mod mini;
mod notes;
mod presence;
mod layout;
mod offline_playlists;
mod pace;
mod pages;
mod palette;
mod playback;
mod queue;
mod ratings;
mod responses;
mod resume;
mod row_drag;
mod safe_area;
mod seek_wheel;
mod shell;
mod shuffle;
mod edge_swipe;
mod titlebar;
pub use titlebar::{custom as custom_titlebar, init as init_titlebar, inset as titlebar_inset, set_hwnd as set_titlebar_hwnd};
#[cfg(target_os = "macos")]
pub use titlebar::set_view as set_titlebar_view;
mod transfer;
mod recognize;
mod undo;
mod vector;
mod wheel;
mod widgets;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crossbeam_channel::Receiver;
use egui::{Color32, Ui};

use crate::audio::{AudioEvent, AudioHandle};
use crate::backend::{ArtistPage, Backend, Explore, Library, Req, Resp, SearchResults};
use crate::link::Link;
use crate::lyrics::LyricsSet;
use crate::media::{Media, MediaControlEvent};
use crate::model::{Card, Chip, Shelf, Target, Track};
use crate::shader::Background;
use crate::theme;
use crate::ytm::Scope;
use lists::{LIBRARY_SONGS, LIKED_MUSIC, Lists};
use queue::Queue;
use shuffle::{shuffle, shuffle_to_play};
use dev::{dev_screenshot, dev_var};
use dialogs::text_field;
pub use queue::Repeat;

#[derive(Clone, PartialEq, Hash, Debug)]
pub enum Page {
    Home,
    Explore,
    /// A Moods & genres category, by its browse params.
    Mood(String),
    Library(LibTab),
    Search(String),
    Album(String),
    Playlist(String),
    Artist(String),
    Settings,
    /// Transfer from Spotify.
    Transfer,
    /// Listen together.
    Jam,
}

#[derive(Clone, Copy, PartialEq, Hash, Debug)]
pub enum LibTab {
    Playlists,
    /// Every song saved to the library (`LIBRARY_SONGS`), as the website's Songs.
    Saved,
    /// Liked songs: the Liked Music playlist.
    Songs,
    Albums,
    /// Subscribed artists.
    Artists,
    /// Saved podcast shows (with Settings › Playback › Show podcasts on).
    Podcasts,
    History,
    Uploads,
    /// Songs saved on this computer: played from their files, so offline and signed out too.
    Downloads,
}

impl LibTab {
    pub(super) const ALL: [Self; 9] = [
        Self::Playlists, Self::Saved, Self::Songs, Self::Albums, Self::Artists,
        Self::Podcasts, Self::History, Self::Uploads, Self::Downloads,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Playlists => crate::tr!("nav-playlists"),
            Self::Saved => crate::tr!("nav-songs"),
            Self::Songs => crate::tr!("nav-liked-songs"),
            Self::Albums => crate::tr!("nav-albums"),
            Self::Artists => crate::tr!("nav-artists"),
            Self::Podcasts => crate::tr!("nav-podcasts"),
            Self::History => crate::tr!("nav-history"),
            Self::Uploads => crate::tr!("nav-uploads"),
            Self::Downloads => crate::tr!("settings-downloads"),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum NpTab {
    Lyrics,
    UpNext,
    Related,
    Comments,
    /// Neither panel: just the artwork.
    Art,
}

pub use mini::{init_pill, set_hwnd as set_mini_hwnd};

/// Settings › General › Window › Open on: the pages the app can start on, as saved and
/// as listed.
pub(super) const START_PAGES: [(&str, Page); 11] = [
    ("home", Page::Home),
    ("explore", Page::Explore),
    ("library", Page::Library(LibTab::Playlists)),
    ("songs", Page::Library(LibTab::Saved)),
    ("liked", Page::Library(LibTab::Songs)),
    ("albums", Page::Library(LibTab::Albums)),
    ("artists", Page::Library(LibTab::Artists)),
    ("podcasts", Page::Library(LibTab::Podcasts)),
    ("history", Page::Library(LibTab::History)),
    ("uploads", Page::Library(LibTab::Uploads)),
    ("downloads", Page::Library(LibTab::Downloads)),
];

/// 設定をページの上の sheet として開くかどうか。デスクトップは sheet、iOS は通常の page。
fn settings_as_sheet() -> bool {
    !shell::ios_ui()
}

fn start_page_label(page: &Page) -> String {
    match page {
        Page::Explore => crate::tr!("nav-explore").to_owned(),
        Page::Library(tab) => crate::tr!("nav-library-section", tab = tab.label()),
        _ => crate::tr!("settings-home").to_owned(),
    }
}

/// The page picked to open on, from the saved `start_page` key (Home for anything unknown).
fn start_choice(saved: &str) -> Page {
    START_PAGES.into_iter().find(|(k, ..)| *k == saved).map_or(Page::Home, |(.., p)| p)
}

/// The page the app opens on: the one picked, or Home when it can't show this time (the
/// account's Library signed out, Podcasts hidden). The pick itself stays for next time.
fn start_page(choice: &Page, logged_in: bool, podcasts: bool) -> Page {
    match choice {
        Page::Library(LibTab::Podcasts) if !podcasts => Page::Home,
        Page::Library(t) if !logged_in && *t != LibTab::Downloads => Page::Home,
        p => p.clone(),
    }
}

/// Where the accent colour comes from (Settings › Appearance › Accent colour).
#[derive(Clone, Copy, PartialEq)]
pub enum AccentSource {
    /// The theme's own: a fixed colour, the cover's, or the system's.
    Theme,
    /// The system accent colour, whatever the theme.
    System,
    /// `theme.conf` (every colour) or `accent.txt` (just this one) in the data folder, for
    /// wallust, pywal and the like to write.
    File,
    Custom(Color32),
}

impl AccentSource {
    /// Saved as "" (theme), "system", "file" or "#rrggbb"; older versions read "system"
    /// and "file" as the theme's.
    fn from_key(v: &str) -> Self {
        match v {
            "system" => Self::System,
            "file" => Self::File,
            v => crate::preset::hex(v).map_or(Self::Theme, Self::Custom),
        }
    }

    fn key(self) -> String {
        match self {
            Self::Theme => String::new(),
            Self::System => "system".into(),
            Self::File => "file".into(),
            Self::Custom(c) => egui::ecolor::HexColor::Hex6(c).to_string(),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Theme => crate::tr!("ui-theme"),
            Self::System => crate::tr!("ui-system"),
            Self::File => crate::tr!("ui-from-file"),
            Self::Custom(_) => crate::tr!("settings-custom"),
        }
    }
}

/// The narrow window's queue, floating over the page: the player bar's seek strip goes
/// above it.
pub(super) fn queue_float_layer() -> egui::LayerId {
    egui::LayerId::new(egui::Order::Middle, egui::Id::unique("queue-float"))
}

/// User intents collected while drawing; applied after the frame's UI pass.
pub enum Action {
    Play(Vec<Track>, usize),
    /// The songs a list was narrowed to: they stay the whole queue, however much more of
    /// the list comes in.
    PlayFound(Vec<Track>, usize),
    PlayOffline(Vec<Track>, usize),
    /// A page's Shuffle button: its songs shuffled, with shuffle on.
    Shuffle(Vec<Track>),
    PlayCollection(Target, bool),
    /// An album's or playlist's songs after the current one (`true`), or at the end of the queue.
    QueueCollection(Target, bool),
    /// Click on a card: songs start a radio, everything else opens its page.
    Open(Target),
    /// A pasted link: a song plays (with true, it goes to the queue's end), the rest opens.
    OpenLink(Link, bool),
    PlayNext(Track),
    Enqueue(Track),
    Radio(Track),
    /// An album's, playlist's or artist's own mix: its first song, then the mix.
    Mix(Track, String),
    /// Its length and credits, in a dialog.
    SongInfo(Track),
    Go(Page),
    QueueJump(usize),
    QueueRemove(usize),
    /// Everything in the queue but the song playing goes.
    QueueClear,
    /// Take back what the toast up now says was done.
    Undo,
    /// A song to come dragged to the gap between songs (see `Queue::move_track`), if the
    /// song and its room occurrence, if any, are still at `from`.
    QueueMove { from: usize, gap: usize, id: String, entry: Option<String> },
    /// A song dragged in from another list, let go at the gap between songs `gap` (see
    /// `Queue::insert_at`).
    QueueInsert { gap: usize, track: Track },
    Seek(f32),
    /// A-B repeat: the playing song's loop starts, or ends, at this many seconds.
    LoopStart(f32),
    LoopEnd(f32),
    LoopClear,
    /// Moving video or the picture, for music videos.
    ToggleVideo,
    /// The Song/Video switch on a song: its music video in its place (`true`), or the
    /// song again.
    SongVideo(bool),
    Like(Track, bool),
    /// The heart of what's playing, in the player bar, the mini player and Now playing's menu.
    LikeHeard { like: bool, video_id: String, generation: u64 },
    /// Like (or unlike) a selection of songs.
    LikeMany(Vec<Track>, bool),
    Dislike(Track),
    RemoveLike(Track),
    RemoveDislike(String),
    Share(Target),
    /// Keep a playlist at the top of the sidebar and Library › Playlists (true), or not.
    Pin(String, bool),
    AddToPlaylist(Vec<Track>),
    /// Rows (indices into the open playlist) to take out of it.
    RemoveFromPlaylist(Vec<usize>),
    /// A song of your own playlist dragged to the gap between rows, if `id` is still at `from`.
    PlaylistMove { from: usize, gap: usize, id: String },
    Download(Track),
    /// Download an album or playlist (fetched whole when the songs are `None`), or a
    /// selection (no target), by its name.
    DownloadMany(Option<Target>, String, Option<Vec<Track>>),
    /// Stop a download of many songs, by its `DownloadRun::key`.
    CancelDownload(String),
    /// Keep a playlist downloaded (its songs, and those that join it), or stop.
    KeepDownloaded(String, bool),
    NewPlaylist(Vec<Track>),
    EditPlaylist,
    /// Save one of your playlist's sort orders to it: (playlist id, what to send).
    SortPlaylist(String, serde_json::Value),
    /// The open playlist's collaboration settings.
    Collaborate,
    DeletePlaylist,
    /// Delete an uploaded song from the account, after asking.
    DeleteUpload(Track),
    SaveCollection(String, bool),
    /// Subscribe to the open artist (true), or unsubscribe.
    Subscribe(bool),
    HomeChip(Option<String>),
    OpenNowPlaying(bool),
    /// Into the mini player (true) or back to the full window.
    Mini(bool),
    /// Play/pause what's already loaded (a card's button on the playing item).
    TogglePlay,
    /// A song chosen on the search page as the Spotify transfer's match.
    TransferPick(Track),
}

enum Unlike {
    Track(Track),
    Versions(Track, Track),
    Selection(Vec<Track>),
    Rating(Track),
}

/// Edit playlist's picture, changed.
enum NewCover {
    /// A picture picked, with its image URI and the JPEG to send.
    Picked(String, Arc<[u8]>),
    /// Back to YouTube Music's own cover.
    Removed,
}

enum Dialog {
    /// `query` narrows the list down to the playlists whose names have its words.
    PickPlaylist { tracks: Vec<Track>, query: String, ticks: dialogs::Ticks },
    NewPlaylist { title: String, tracks: Vec<Track> },
    /// `thumbs`: its cover now; `cover`: what Save does to it.
    EditPlaylist { id: String, title: String, description: String, privacy: Option<String>, thumbs: Vec<crate::model::Thumb>, cover: Option<NewCover> },
    ConfirmDelete { id: String, title: String },
    /// Deleting an uploaded song (`Track::upload`), asked about first.
    ConfirmDeleteUpload { entity: String, title: String },
    /// Clearing the cache (Settings › Storage), asked about first.
    ConfirmClearCache,
    /// An add YouTube Music refused, as some of `tracks` are in the playlist already:
    /// add them anyway, skip those, or not. `duplicates` names them, by title, when known.
    ConfirmAddDuplicates { playlist_id: String, playlist_title: String, tracks: Vec<Track>, duplicates: Vec<String> },
    /// `info` until it loads; `busy` while a change is on its way; `confirm_off` asks
    /// before turning collaboration off (that removes the collaborators).
    Collaborate { id: String, info: Option<crate::ytm::Collaboration>, busy: bool, confirm_off: bool },
    /// A song's length and credits (`track`).
    SongInfo { track: Track, credits: SongCredits },
}

/// Song info's credits: none to ask for (an upload), on their way, or as they came.
enum SongCredits {
    None,
    Loading,
    Loaded(Vec<crate::ytm::Credit>),
    Failed,
}

#[derive(Default, PartialEq, Eq)]
enum BackupPrompt {
    #[default]
    Hidden,
    Open,
    Dismissed,
}

/// Songs picked in a list for a batch action: Ctrl-click toggles one, Shift-click a range,
/// or the Select button makes every click pick.
#[derive(Default)]
pub struct Selection {
    /// The page the picks belong to; on any other page there are none.
    pub page: Option<Page>,
    /// Row indices into that page's list.
    pub rows: std::collections::BTreeSet<usize>,
    pub anchor: Option<usize>,
    /// Select mode: a plain click picks instead of playing.
    pub active: bool,
}

impl Selection {
    pub fn on(&self, page: &Page) -> bool {
        self.page.as_ref() == Some(page) && (self.active || !self.rows.is_empty())
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Start select mode on `page` with nothing picked yet.
    pub fn start(&mut self, page: &Page) {
        *self = Self { page: Some(page.clone()), active: true, ..Self::default() };
    }

    /// Toggle row `i`, or with `range` pick every row from the last one toggled to it, as
    /// they're `shown` (a list found in or sorted; `None` is the whole list in its order).
    pub fn pick(&mut self, page: &Page, i: usize, range: bool, shown: Option<&[usize]>) {
        if self.page.as_ref() != Some(page) {
            *self = Self { page: Some(page.clone()), ..Self::default() };
        }
        match self.anchor.filter(|_| range) {
            Some(a) => self.rows.extend(find::run(shown, a, i)),
            None => {
                if !self.rows.remove(&i) {
                    self.rows.insert(i);
                }
                self.anchor = Some(i);
            }
        }
    }
}

pub struct HomeState {
    pub chips: Vec<Chip>,
    pub shelves: Vec<Shelf>,
    pub continuation: Option<String>,
    /// When the next shelves were requested (app time, s), while they load.
    pub loading_more: Option<f64>,
    pub picks_loading: bool,
    pub picks_expanded: bool,
}

pub struct Channels {
    pub resp_rx: Receiver<Resp>,
    pub audio_rx: Receiver<AudioEvent>,
    pub media_rx: Receiver<MediaControlEvent>,
}

/// Settings › Network's connection test: not run (`None`), running (`Some(None)`), or
/// its answer (works, message).
type ProxyTest = Option<Option<(bool, String)>>;
type PickedCover = (String, anyhow::Result<Vec<u8>>);

pub struct App {
    backend: Backend,
    audio: AudioHandle,
    ch: Channels,
    media: Option<Media>,
    /// Keeps the computer awake while playing.
    awake: Option<crate::awake::Awake>,
    discord: Option<crate::discord::Discord>,
    discord_enabled: bool,
    /// Last state sent to Discord, to send only real changes.
    discord_sent: Option<crate::discord::Card>,
    /// How the card looks: Settings › Connections › Discord.
    discord_prefs: crate::discord::Prefs,
    /// Artists' pictures for the card's badge, by artist id; `None` while asked or when
    /// there's none.
    artist_pics: HashMap<String, Option<crate::discord::Badge>>,
    /// Local WebSocket for a Stream Deck plugin. Off until Connections enables it.
    remote: crate::remote::Remote,
    remote_enabled: bool,
    /// The Last.fm account scrobbles go to; a sign-in in progress and its outcome.
    lastfm_user: Option<String>,
    lastfm_busy: Arc<AtomicBool>,
    lastfm_result: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    /// The ListenBrainz account listens go to; the token being typed, a check of it in
    /// progress and its outcome.
    listenbrainz_user: Option<String>,
    listenbrainz_token: String,
    listenbrainz_busy: Arc<AtomicBool>,
    listenbrainz_result: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    /// The play generation Last.fm and ListenBrainz last heard about, and whether it was
    /// scrobbled.
    scrobble: Option<(u64, bool)>,
    /// Last session's song, restored paused: Play starts it from here.
    resume_at: Option<Duration>,
    /// That song came from another device's queue, so playing it here is a new play.
    resume_counts: bool,
    /// Song picked on a music video's switch while it was paused: Play starts its song
    /// version, as the switch does while it plays.
    resume_as_song: bool,
    /// When something last played here (unix seconds), to tell whether another
    /// device has played since. When the cross-device queue was last asked for (`now`).
    listened_at: u64,
    queue_checked: Option<f64>,
    /// When the window last came back into focus, until the work that waits for the
    /// system to settle after it (see `REFOCUS_SETTLE`) has been started.
    refocus_pending: Option<f64>,
    was_focused: bool,
    /// 前 frame の `shell::phone_layout`。横向き (`false`) から縦画面 (`true`) への
    /// 遷移を検出してドロワー自動展開を行うために保持する。
    was_phone_layout: Option<bool>,
    /// This frame's `shell::sidebar_narrow`, cached so code without a `ctx` to hand (the
    /// queue/playback layer, in particular) can read it too, such as to decide whether a
    /// freshly started song should open Now Playing (`playback::start_queue`).
    narrow: bool,
    /// The last page change (`page_changed`) was a step back out of `back`, not a step
    /// deeper: on a phone (`pages::page`) that slides in from the left instead of the
    /// right, matching `edge_swipe::back`'s own direction. Reset to `false` by
    /// `page_loaded` itself, so only `nav_back`'s own branch needs to set it.
    page_back: bool,
    /// Album / playlist / artist the queue was started from, so its card shows pause.
    queue_source: Option<Target>,
    /// The name of a source played straight from its card, which isn't kept (see `playing_from`).
    played_title: Option<(Target, String)>,
    /// Asked to play (shuffled?) before its songs are here: a playlist's first page, or
    /// an album's or artist's songs (`Req::PlayCollection`).
    play_pending: Option<(Target, bool)>,
    /// Albums and playlists asked to go next (`true`) or into the queue before their songs
    /// are here (`Req::PlayCollection`), in the order asked.
    queue_pending: Vec<(Target, bool)>,
    /// The last link to play or open whose answer (`Req::Link`) isn't here yet.
    link_pending: Option<Link>,
    /// The song a link is playing and where in it the link starts it, while it's started
    /// (`play_from_link`).
    link_start: Option<(String, Duration)>,
    /// The last song link in the search box that was looked up: its song, or why there's none.
    link_preview: Option<(Link, Result<Track, String>)>,
    bg: Option<Background>,

    // navigation
    page: Page,
    /// Settings › General › Window › Open on: the page the app starts on.
    start_page: Page,
    back: Vec<Page>,
    forward: Vec<Page>,
    page_changed: f64,
    /// Room the page leaves at its top and bottom for glass it scrolls under.
    page_insets: [f32; 2],
    /// When a video's picture last went to the background, and the cover to go back to.
    video_art_at: f64,
    track_art: Option<crate::art::Art>,
    /// How far the page is scrolled.
    page_scrolled: f32,
    loading: bool,
    /// The current page's request failed with nothing cached: show a retry, not a skeleton.
    load_failed: bool,
    /// It failed because YouTube Music can't be reached: the retry says so, and offers
    /// Downloads, which play without it.
    offline: bool,
    /// When to next ask whether it can be reached again (`Req::Reachable`), while it says
    /// so: `None` until the page has said so a while.
    online_check: Option<f64>,
    /// How long until the check after that, doubling each time up to [`ONLINE_WAIT_MOST`].
    online_wait: f64,
    search_text: String,
    /// What was typed, the search terms for it, and the songs, artists and albums it
    /// most likely means.
    suggestions: (String, Vec<crate::ytm::Suggestion>, Vec<Card>),
    /// The suggestion picked with the arrow keys, which Enter searches (or, past the
    /// terms, plays or opens).
    suggest_sel: Option<usize>,
    /// Bumped when a past search is removed or the account changes: suggestions
    /// requested before that are dropped when they arrive, rather than bring it back.
    suggest_round: u64,
    /// Removals sent and not yet confirmed: the list is asked for again once they're done.
    forgets_pending: u32,
    suggest_due: Option<f64>,

    // page data
    home: Option<HomeState>,
    home_loading: bool,
    /// The Home last asked for is a mood's, not the plain feed (kept for the next launch).
    home_mood: bool,
    explore: Option<Explore>,
    /// The Moods & genres category last opened.
    mood: Option<crate::ytm::MoodPage>,
    search: Option<SearchResults>,
    /// The search tab picked (YT Music, Library, Uploads) and the search it was picked on:
    /// another search starts on YT Music.
    search_scope: (String, Scope),
    /// Library and Uploads results for the search shown, each loaded when its tab is first picked.
    scoped: Vec<SearchResults>,
    /// A search's Show all, and the search it was opened on: its full song or video list,
    /// loading more as it's scrolled. Back closes it; another search starts without it.
    search_all: Option<(String, Scope, crate::backend::SearchSection)>,
    /// Albums and playlists opened lately, so going back to one shows it at once (and
    /// refreshes it quietly), and their loads under way.
    lists: Lists,
    /// Playlists a sort was asked of, until they load in that order (or it fails).
    sorting: HashMap<String, lists::SortWait>,
    artist: Option<ArtistPage>,
    /// Subscribes and unsubscribes: the one under way, and what they settled.
    subscriptions: actions::Subscriptions,
    library: Option<Library>,
    /// When the library was last requested; the sidebar spinner gives up after a while.
    library_requested: std::time::Instant,
    history: Option<Vec<Track>>,
    uploads: Option<Vec<Track>>,
    /// Library › Downloads, read from the download index when the tab opens.
    downloads: Option<Vec<Track>>,
    /// How many of this session's saves `downloads` has (`downloads::saved_since`).
    downloads_seen: usize,
    offline_playlists: offline_playlists::Snapshots,
    offline_playlist_scope: Option<(String, String)>,
    offline_playlist: Option<String>,
    offline_play_pending: Option<offline_playlists::PendingPlay>,
    /// Albums, playlists and selections downloading now.
    download_runs: Vec<crate::backend::DownloadRun>,
    /// Songs a playlist kept downloaded couldn't download as it caught up, this session:
    /// said once, not each time it tries them again.
    kept_failed: HashSet<String>,
    /// Whether a collection's songs are all downloaded, by its id, as its page last
    /// found (with how many songs it had then); cleared when a download finishes.
    all_downloaded: HashMap<String, (u64, bool)>,
    /// Files chosen in the upload dialog, handed over from its thread.
    picked_uploads: Arc<std::sync::Mutex<Option<Vec<std::path::PathBuf>>>>,
    /// A picture chosen for Edit playlist, made a cover (`art::playlist_cover`) on the
    /// picker's thread, with the playlist it's for.
    picked_cover: Arc<std::sync::Mutex<Option<PickedCover>>>,
    /// Settings › Lyrics › LyricSlide: files chosen in the import/update picker.
    picked_lyricslide: Arc<std::sync::Mutex<Option<pages::LyricSlidePick>>>,
    /// Set while that picker is open, so a second click doesn't open another.
    lyricslide_picking: Arc<std::sync::atomic::AtomicBool>,
    /// Result of an async lyrics export dialog (`file_picker::save`).
    lyrics_export_result: Arc<std::sync::Mutex<Option<crate::file_picker::SaveOutcome>>>,
    /// Set while the lyrics export dialog is open.
    lyrics_exporting: Arc<std::sync::atomic::AtomicBool>,
    liked: HashSet<String>,
    /// Settings › Downloads › Download liked songs: Liked Music kept downloaded.
    download_liked: bool,
    /// The other playlists kept downloaded (their page's More › Keep downloaded): songs
    /// that join them are downloaded too.
    kept_downloaded: Vec<String>,
    /// Kept downloads being checked or waiting for confirmation.
    kept_pending: HashMap<String, crate::backend::KeptDownload>,
    /// Songs added while the list's check or confirmation was pending.
    kept_followup: HashMap<String, Vec<Track>>,
    /// Playlists just turned on, kept once their first download is checked (and, when
    /// it's large, confirmed): until then they aren't saved as kept.
    kept_asking: HashSet<String>,
    ratings: ratings::Ratings,
    rating_settings: ratings::Settings,
    selection: Selection,
    find: find::ListFind,
    account_name: Option<String>,
    account_avatar: Option<String>,
    /// The signed-in account's channels and which one is used, once Settings asked.
    channels: Option<crate::backend::Channels>,
    /// When they were last asked for (`ui.input` time).
    channels_asked: Option<f64>,
    /// The channel being switched to, named for the toast once it's done.
    switching_to: Option<String>,
    /// Last launch's playlists, shown in the sidebar until the library arrives.
    sidebar_cache: Option<Vec<Card>>,
    /// Playlists kept at the top of the sidebar and Library › Playlists, last pinned first.
    pinned: Vec<String>,

    // playback
    /// Where long tracks (podcast episodes, mixes) were left, to pick up from there.
    resume: resume::Points,
    /// The track playing, once it has started, for where it's left to be noted when another starts.
    left_from: Option<String>,
    /// The track about to start was picked (clicked, a list played, one jumped to in the
    /// queue), rather than come to by Next, the queue running on or radio: only then
    /// does a long one pick up where it was left.
    picked: bool,
    queue: Queue,
    generation: u64,
    /// Monotonic counter for assigning play and staged-gapless generation numbers without collisions.
    gen_counter: u64,
    /// Next song staged into the audio engine ahead of the current track's end for gapless playback.
    staged: Option<StagedNext>,
    buffering: bool,
    /// Unplayable songs skipped in a row; a run of them stops playback instead of
    /// racing through the queue.
    skip_streak: u32,
    /// Times the current song was reopened after its download failed.
    recoveries: u32,
    autoplay: bool,
    /// Settings › Playback: bring in the queue another device played last.
    pick_up_queue: bool,
    /// Settings › Playback: report this device's plays to YouTube Music.
    share_playback: bool,
    /// Settings › Playback: this fork's queue sync server, kept on this device only.
    sync_url: String,
    sync_token: String,
    sync_device_id: String,
    /// The signature of the queue last sent or received; 0 before the first look.
    sync_sig: u64,
    sync_dirty_at: Option<f64>,
    sync_last_push: f64,
    sync_was_playing: bool,
    /// The pass in which a sync field last had the keyboard.
    sync_editing: Option<u64>,
    /// The level volume normalization brings songs to.
    normalize: crate::audio::Normalize,
    log_volume: bool,
    /// Pausing and playing again fade, rather than cut off and start at once.
    pause_fade: bool,
    /// Songs end where they go silent for good.
    skip_silence: bool,
    /// Music keeps the screen on and unlocked too, not only a video.
    keep_screen_on: bool,
    high_quality: bool,
    backup_stream: bool,
    /// Settings › Playback › Find speakers on your network, which network speakers need.
    local_network: bool,
    backup_prompt: BackupPrompt,
    reveal_backup_setting: bool,
    backup_setting_highlight_until: f64,
    /// Play an official music video as its song version when one is found.
    play_songs: bool,
    /// Show music videos moving, playing their own audio to stay in time.
    show_video: bool,
    /// The tallest a music video plays at, one of [`VIDEO_QUALITIES`].
    video_quality: u32,
    /// The video on show or on its way, by id.
    video: Option<(String, Option<crate::video::Player>)>,
    video_frame: Option<egui::TextureHandle>,
    /// Full screen fills the screen with the video, past the black bars that came with it.
    video_fill: bool,
    /// The video's picture inside those bars, as a fraction of the frame, widened frame by
    /// frame, and when it was last looked at.
    video_content: Option<egui::Rect>,
    video_content_at: f64,
    /// The glow around a video, from its colours.
    ambient_light: bool,
    glow: Option<layout::Glow>,
    /// Animated covers in Now playing, where Apple Music has one for the song.
    animated_covers: bool,
    /// The song's animated cover: looked up, then playing.
    cover_clip: Option<layout::CoverClip>,
    /// The colours of the animated cover's first frame (and its song's): the accent and
    /// background while it's on screen.
    clip_art: Option<(String, crate::art::Art)>,
    hide_search_videos: bool,
    /// Leave explicit songs out of lists and the queue.
    hide_explicit: bool,
    /// Podcast shows and episodes on Home, in search and in the library.
    show_podcasts: bool,
    /// Now playing's Comments panel. Off by default.
    show_comments: bool,
    /// With them, ask YouTube for its Restricted Mode too.
    restricted_mode: bool,
    /// Settings › Song info: the language and country titles and names come in.
    locale: crate::locale::Locale,
    /// The song version playing in place of the current music video, or the music video
    /// playing in place of the current song.
    playing_as: Option<PlayingAs>,
    /// Songs' music videos, for the Song/Video switch: looked up once each (`None`: it has
    /// none, or the answer hasn't come yet).
    music_videos: std::collections::HashMap<String, Option<crate::ytm::MusicVideo>>,
    /// Where the music plays ("Play on"), and its name, for when it's not there; and the
    /// sound cards last listed there.
    destination: crate::destination::Destination,
    destination_name: String,
    output_devices: Vec<crate::audio::OutputDevice>,
    /// The language picked in Settings (`None`: the system's), saved; this run shows
    /// [`crate::i18n::current`] until the next start.
    language: Option<String>,
    /// The radio asked for and not answered yet, by its ask (`Req::Radio`). An answer for
    /// any other is for a queue since replaced.
    radio_pending: Option<u64>,
    /// How many radios have been asked for: the last one's ask.
    radio_asks: u64,
    /// Smart shuffle (Settings › Playback): songs from a radio mixed in while shuffled; and
    /// the song whose radio is on its way for it.
    smart_shuffle: bool,
    smart_seed: Option<String>,
    /// The last song ended with nothing after it: radio carries on from there.
    ended: bool,
    seek_drag: Option<f32>,
    /// The mouse wheel over a seek bar: where it's seeking to until it rests.
    seek_wheel: seek_wheel::SeekWheel,

    // visuals
    art_key: Option<String>,
    /// `art_key`'s song got no cover: asked again next time, in case it was the network.
    art_uncovered: bool,
    art_changed: f64,
    art_brightness: f32,
    accent: Color32,
    /// Selected theme (see `preset.rs`).
    theme_id: String,
    /// Preset whose chrome (glass, corner radius) is installed in the egui style.
    chrome_applied: Option<String>,
    /// Light or dark pages (the ytm-rs theme's; see `light_pages`).
    appearance: theme::Appearance,
    /// The theme's accent colour, the system's or the listener's own.
    accent_source: AccentSource,
    /// The play button and volume slider in the accent colour, like the progress line.
    accent_controls: bool,
    anim_bg: bool,
    /// The animated background's speed and brightness, as multiples of the theme's.
    bg_speed: f32,
    bg_brightness: f32,
    /// How fast the interface animates, as a multiple of the theme's.
    anim_speed: f32,
    /// One colour behind the pages and Now playing, instead of the album art or gradient.
    flat_bg: bool,
    /// The colour, once picked. None uses the theme's own flat colour.
    flat_color: Option<egui::Color32>,
    /// Panels frost what's behind them, in themes that have them do so.
    glass_on: bool,
    /// The app's own title bar: the window buttons square along the top right, not in a notch.
    classic_titlebar: bool,
    reactive_bg: bool,
    /// Bars along the bottom of now playing that move with the music (off unless switched on).
    visualizer: bool,
    /// ビジュアライザーの棒の本数（`spectrum::BAR_COUNTS` のどれか）。
    visualizer_bars: usize,
    /// Bright album art is darkened behind now playing and the pages, for the text over it.
    dim_bright: bool,
    /// Whether a mouse wheel's notches glide (#447). Touchpads scroll as before.
    smooth_scroll: bool,
    /// The progress line's knob shown all the time, not only on hover.
    seek_knob_always: bool,
    /// Center the search box in the top bar when there is room.
    centered_search_bar: bool,
    /// The time left in place of the song's length beside a running time (click the time).
    time_left: bool,
    /// Skip the parts of music videos SponsorBlock marks as not music.
    sponsorblock: bool,
    /// Play consecutive songs without a pause between them (Settings › Playback).
    gapless: bool,
    /// Crossfade between songs, and over how many seconds.
    crossfade: bool,
    crossfade_secs: u32,
    /// Also crossfade when skipping or picking a song.
    crossfade_skips: bool,
    /// The equalizer: whether it's on, its bands (dB) and whether it keeps clear of clipping.
    eq_on: bool,
    eq_gains: crate::audio::eq::Gains,
    eq_no_clip: bool,
    /// Crossfeed, mono and balance.
    stereo: crate::audio::stereo::Settings,
    /// Playback speed: whether it's on (saved, and it puts a button in the player bar),
    /// and the speed (not saved: 1× each launch).
    tempo_on: bool,
    speed: f32,
    /// Speed changes the tempo only, not the pitch (saved; on unless switched off).
    keep_pitch: bool,
    /// Transpose, in semitones, from the speed button's card: the pitch without the
    /// tempo (not saved: 0 each launch, like the speed).
    transpose: i32,
    /// The reverb, 0 (off) to 100: not saved either, so it's never left on unnoticed
    /// for every song. Its room is saved, as a taste.
    reverb: u8,
    reverb_room: crate::audio::reverb::RoomSize,
    /// The next song starts because this one is ending: crossfade into it.
    handoff: bool,
    /// The sleep timer, when it's set (not saved).
    sleep: Option<Sleep>,
    /// SponsorBlock segments for a video, and when one was last skipped.
    segments: Option<(String, Vec<crate::sponsorblock::Segment>)>,
    segment_skipped: f64,
    /// A-B repeat's stretch, and when it last went back to its start.
    ab_loop: Option<ab_loop::AbLoop>,
    loop_sought: Option<std::time::Instant>,
    /// The system-wide media shortcuts.
    hotkeys: hotkeys::State,
    /// Background animation clock: advances only while music plays, so pausing
    /// freezes the motion instead of jumping when resumed.
    bg_time: f64,
    /// Clock of a theme's turning or pulsing cover, at Background speed.
    layer_time: f64,
    last_frame: f64,
    search_rect: Option<egui::Rect>,
    search_focused: bool,
    /// Give the search box its focus back (removing a past search takes it away).
    search_refocus: bool,
    /// A past search was removed during the current press: the rows below slide up
    /// under the held pointer, and must not go too.
    forget_held: bool,
    /// A suggested song's or album's menu is open over the dropdown, which stays for it.
    search_menu: bool,
    /// The past search being removed (its token) and when: it folds away first.
    forgetting: Option<(String, f64)>,
    /// Smooth scrolling: wheel distance still to be scrolled, or a touchpad coast.
    wheel: wheel::Glide,
    /// Middle-click autoscroll (#478).
    autoscroll: autoscroll::Autoscroll,

    // now playing
    np_open: bool,
    np_tab: NpTab,
    /// Now Playing シートの下ドラッグ追従。状態はこのフィールドにだけ保持し、
    /// 追従量の更新は `logic` の `update_drag_follow` が担う。描画側
    /// (overlay) は原点と目標を書き込み、`follow` を読むだけ。
    np_drag: DragFollow,
    /// 歌詞ドロワーの下ドラッグ追従。同上 (描画側は lyrics_drawer)。
    drawer_drag: DragFollow,
    /// スマートフォン向け Now Playing で最後に描画された「次の曲」バーの
    /// 上端 (画面座標)。ビジュアライザーの下端の基準に使う: バーの描画位置は
    /// 列のレイアウト (glide や info card の調整) で変わるため、コンテンツ
    /// 領域の下端から逆算せず、実際の描画位置をそのまま記録する。
    up_next_bar_top: Option<f32>,
    /// 曲切り替え時の slide のヒント: 切り替え先の track id と方向
    /// (-1.0 = 次の曲、1.0 = 前の曲)。記録は切り替えの経路ではなく、
    /// `logic` の `watch_track_slide` が実際の曲の変化を観測して行い、
    /// `bar_swipe::track_swipe` が同じ frame の描画で消費する。消費され
    /// なかったヒントは次の `logic` で破棄されるため、Now Playing を
    /// 閉じている間に起きた切り替えが後から誤って slide することはない。
    track_slide: Option<(String, f32)>,
    /// 前 frame に観測した現在の曲と queue 内の位置。`watch_track_slide`
    /// が曲の変化と方向を判定するためのもので、App フィールドに保持する。
    slide_watch: Option<(String, Option<usize>)>,
    /// 前 frame の開閉状態。開閉の遷移検出用 (`update_drag_follow`) で、
    /// temp data ではなくフィールドに保持する。
    drag_prev_open: bool,
    drag_prev_tab: NpTab,
    related: related::State,
    queue_open: bool,
    /// The side Up next's width, as its left edge was last dragged to.
    queue_w: f32,
    /// Where the queue floats over the page in a narrow window, as last drawn.
    queue_float: Option<egui::Rect>,
    /// A song row being dragged.
    row_drag: Option<row_drag::RowDrag>,
    /// デスクトップ: 設定が page の上の sheet として開いているか。iOS は通常の page
    /// (`Page::Settings`) として開くため使わない (`settings_as_sheet`)。
    settings_open: bool,
    /// Settings: 表示中の category、その search box が探している内容。
    /// iOS は設定自体を通常の page (`Page::Settings`) として開く。
    settings_tab: pages::SettingsTab,
    settings_query: String,
    /// In a narrow window, a category rather than the list of them.
    settings_page: bool,
    palette: palette::Palette,
    fullscreen: bool,
    /// Full screen is the video alone, its controls showing while the pointer moves.
    video_full: bool,
    /// The mini player: the window shrunk to a strip.
    mini: mini::Mini,
    /// Every source's lyrics for the current song (by video ID).
    lyrics: Option<(String, LyricsSet)>,
    /// Romanization/translation for one source's lines: (video ID, source key, language, extras).
    lyrics_extras: Option<(String, String, String, crate::translate::Extras)>,
    /// The extras last asked for, so each is requested once.
    extras_asked: Option<(String, String, String)>,
    show_roman: bool,
    show_trans: bool,
    /// Lines move on quickly, the extension's way, whatever the theme's timing.
    quick_lyric_scroll: bool,
    /// Synced lyrics animate at the screen's refresh rate rather than 60 fps.
    lyrics_full_rate: bool,
    /// The last frame's lyrics asked for the next at the screen's rate: `frame_pace` doesn't hold it.
    full_rate_frame: bool,
    lyric_prefs: lyric_prefs::Prefs,
    lyric_view: karaoke::View,
    lyric_clock: lyric_prefs::Clock,
    lyricslide_files: Option<Vec<crate::lyrics::SlideFileInfo>>,
    lyricslide_status: Option<(bool, String)>,
    /// Rotation of a "record" cover (radians); advances only while playing.
    record_angle: f64,

    // account / misc
    logged_in: bool,
    /// The Spotify transfer, running on the network runtime.
    transfer: Arc<crate::transfer::Transfer>,
    xfer: transfer::Setup,
    /// Recognize song (Shazam): what it's doing or found.
    recognize: Arc<crate::recognize::Recognizer>,
    /// It paused our playback to listen; play again once it has.
    recognizing: recognize::Recognizing,
    /// Listen together: the room we're in, if any.
    jam: jam::Session,
    /// Listen together: 端末 (相手の表示名) ごとの共有設定。保存される。
    jam_share: std::collections::HashMap<String, jam::ShareSetting>,
    signing_in: Arc<AtomicBool>,
    toast: Option<(String, f64)>,
    toast_after_unlike: Option<String>,
    /// What the toast up now can undo.
    undo: Option<undo::Undo>,

    // updates
    updater: Option<crate::update::Updater>,
    /// The cache Settings › Storage measures and clears.
    storage: crate::cache::Storage,
    auto_update: bool,
    /// Updates from the nightly channel rather than stable.
    update_nightly: bool,
    /// When the last automatic update check ran (app time, s).
    update_checked: Option<f64>,
    update_announced: bool,
    /// The last version a packaged copy said was out, so it says so once per version.
    update_seen: Option<String>,
    /// Release notes dialog (update ready, or "See all notes").
    notes_dialog: Option<notes::NotesDialog>,
    /// Version whose "Updated to" card is showing, on the first launch after an update.
    whats_new: Option<String>,
    /// The user picked "Restart to update": install on exit, then relaunch.
    restart_for_update: bool,
    /// Settings › Network: the saved proxy setting (`proxy::active()` is this run's),
    /// the mode picked on the page, the custom address being typed, its error, and
    /// the last connection test (`Some(None)` while one runs).
    proxy_saved: crate::proxy::Setting,
    proxy_mode: crate::proxy::Setting,
    proxy_url: String,
    proxy_error: Option<String>,
    proxy_test: Arc<std::sync::Mutex<ProxyTest>>,
    /// Close and start again (the proxy changed).
    restart_app: bool,
    /// The media controls' cover as a local file (video id, `file://` path), fetched
    /// through the proxy: Windows would otherwise download the URL itself, directly.
    media_cover: Arc<std::sync::Mutex<Option<(String, String)>>>,

    // window
    /// Clicking × hides the window to the tray instead of quitting.
    close_to_tray: bool,
    /// Settings › General › Open when you sign in.
    autostart: crate::autostart::Start,
    /// Why the system's list of apps to start couldn't be changed, shown under the setting.
    autostart_error: Option<String>,
    /// A launch at sign-in that opens minimized or in the tray, until the first frame does it.
    start_hidden: Option<crate::autostart::Start>,
    /// A left click on the tray icon plays or pauses instead of bringing the window back
    /// (Windows and macOS: on Linux a click always opens the icon's menu).
    tray_click_plays: bool,
    /// When a tray click that plays or pauses came, while it may still turn out a double-click.
    tray_click: Option<std::time::Instant>,
    /// Linux, Wayland session: an X11 window from the next start, so the mini player can
    /// stay above other windows.
    mini_x11: bool,
    /// Settings › Advanced: draw with wgpu (Vulkan) from the next start (renderer.rs).
    pub(super) wgpu_renderer: bool,
    /// Settings › Advanced: opt out of RivaTuner Statistics Server overlay on Windows (rtss.rs).
    pub(super) disable_rtss: bool,
    /// Settings › App icon (`appicon::ALL` id).
    app_icon: &'static str,
    /// The tray icon, while "Close to tray" is on.
    tray: Option<crate::tray::Tray>,
    /// The window's title as last set (`sync_title`).
    window_title: String,
    /// Settings › Window: a notification for each new song while the window is in the background.
    song_notifications: bool,
    /// Made when first needed.
    notifier: Option<crate::notify::Notifier>,
    /// The playback generation last looked at for a notification, and its song.
    notified: Option<(u64, String)>,
    /// The tray icon couldn't be made (e.g. no GTK): don't try again, × quits.
    tray_failed: bool,
    /// Why the tray can't work on this system (`tray::Unsupported`), shown under the
    /// setting, which turned itself off.
    tray_error: Option<String>,
    /// × has hidden the window behind the tray icon.
    in_tray: bool,
    /// Wayland: the minimized window has lost focus, so focus means it's back.
    tray_left_focus: bool,
    /// Closing for real (Quit from the tray, restart to update): don't hide.
    exiting: bool,
    /// Minimized, or hidden in the tray: the window's geometry isn't worth saving.
    window_hidden: bool,
    /// eframe's saved window geometry ("window") from the last time it was visible.
    good_window: Option<String>,
    /// The sidebar is a narrow icon rail.
    sidebar_collapsed: bool,
    actions: Vec<Action>,
    dialog: Option<Dialog>,
    download_confirmations: dialogs::DownloadConfirmations,
    share_pending: Option<String>,
    smoke: Option<String>,
    /// The one part of egui's memory that's saved (see `save`).
    zoom: f32,
}

/// Longest crossfade offered, in seconds.
pub(super) const CROSSFADE_MAX: u32 = 12;

/// The equalizer's bands as saved: ten comma-separated dB values.
fn parse_gains(s: &str) -> Option<crate::audio::eq::Gains> {
    let mut out = [0.0; 10];
    let mut parts = s.split(',');
    for g in &mut out {
        *g = parts.next()?.trim().parse::<f32>().ok().filter(|v| v.is_finite())?.clamp(-crate::audio::eq::MAX_DB, crate::audio::eq::MAX_DB);
    }
    parts.next().is_none().then_some(out)
}

impl App {
    pub fn new(
        backend: Backend,
        audio: AudioHandle,
        ch: Channels,
        media: Option<Media>,
        bg: Option<Background>,
        storage: Option<&dyn eframe::Storage>,
        language: Option<String>,
    ) -> Self {
        let get = |k: &str| storage.and_then(|s| s.get_string(k));
        // Dev hook: YTM_FONT=<font name> tries a font without saving it.
        theme::set_font_choice(&dev_var("YTM_FONT").map(str::to_owned).or_else(|| get("font")).unwrap_or_default());
        let discord_enabled = get("discord_enabled").is_none_or(|v| v == "1");
        let remote_enabled = get("remote_enabled").is_some_and(|v| v == "1");
        let app_icon = crate::appicon::load(backend.data_dir());
        let offline_playlist_scope = backend.playlist_cache_scope();
        let offline_playlists = offline_playlists::Snapshots::load(backend.data_dir(), offline_playlist_scope.as_ref());
        let wgpu_renderer = crate::renderer::load(backend.data_dir()) == crate::renderer::Renderer::Wgpu;
        let disable_rtss = crate::rtss::load(backend.data_dir());
        // Updates reinstall the shortcuts with the classic icon.
        if app_icon != crate::appicon::CLASSIC {
            crate::appicon::sync_shortcuts(app_icon, backend.data_dir());
        }
        crate::downloads::init(
            backend.data_dir(),
            &get("download_dir").unwrap_or_default(),
            get("download_folder_per_list").is_some_and(|v| v == "1"),
            crate::downloads::FileLyrics::from_key(&get("download_lyrics").unwrap_or_default()),
            crate::downloads::FileFormat::from_key(&get("download_format").unwrap_or_default()),
            get("download_opus_only").is_some_and(|v| v == "1"),
        );
        crate::lastfm::init(backend.data_dir());
        let logged_in = backend.is_logged_in();
        // Before any request: a song started at launch (dev hooks) must see this setting.
        backend.set_high_quality(get("high_quality").is_none_or(|v| v == "1"));
        let backup_stream = get("backup_stream").is_some_and(|v| v == "1");
        backend.set_backup_stream(backup_stream);
        let hide_explicit = get("hide_explicit").is_some_and(|v| v == "1");
        crate::listenbrainz::init(backend.data_dir());
        let restricted_mode = get("restricted_mode").is_some_and(|v| v == "1");
        backend.set_hide_explicit(hide_explicit, restricted_mode);
        let locale = crate::locale::Locale::from_codes(get("content_language").as_deref(), get("content_country").as_deref());
        backend.set_locale(locale);
        let show_podcasts = get("podcasts").is_some_and(|v| v == "1");
        let show_comments = get("comments").is_some_and(|v| v == "1");
        crate::ytm::set_podcasts(show_podcasts);
        backend.request(Req::Home(None));
        let start_choice = start_choice(&get("start_page").unwrap_or_default());
        let start = start_page(&start_choice, logged_in, show_podcasts);
        // Opening on the Library asks for it below, as visiting the page does.
        let start_asks_library = matches!(start, Page::Library(LibTab::Playlists | LibTab::Albums | LibTab::Artists | LibTab::Podcasts));
        if logged_in {
            if !start_asks_library {
                backend.request(Req::Library);
            }
            backend.request(Req::Account);
            backend.warm_signed_in();
        }
        let transfer_handle = {
            let b = backend.clone();
            crate::transfer::Transfer::new(backend.data_dir(), Arc::new(move || b.wake()))
        };
        let hotkeys = hotkeys::State::new(backend.data_dir());
        let mut app = Self {
            backend,
            audio,
            ch,
            media,
            awake: crate::awake::Awake::spawn(),
            discord: discord_enabled.then(crate::discord::Discord::spawn).flatten(),
            discord_enabled,
            discord_sent: None,
            discord_prefs: get("discord").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            artist_pics: HashMap::new(),
            remote: crate::remote::Remote::new(),
            remote_enabled,
            lastfm_user: crate::lastfm::user(),
            lastfm_busy: Default::default(),
            lastfm_result: Default::default(),
            scrobble: None,
            resume_at: None,
            resume_counts: false,
            resume_as_song: false,
            listened_at: 0,
            listenbrainz_user: crate::listenbrainz::user(),
            listenbrainz_token: String::new(),
            listenbrainz_busy: Default::default(),
            listenbrainz_result: Default::default(),
            queue_checked: None,
            refocus_pending: None,
            was_focused: false,
            was_phone_layout: None,
            narrow: false,
            page_back: false,
            queue_source: None,
            played_title: None,
            play_pending: None,
            queue_pending: Vec::new(),
            link_pending: None,
            link_start: None,
            link_preview: None,
            bg,
            page: Page::Home,
            start_page: start_choice,
            back: Vec::new(),
            forward: Vec::new(),
            page_changed: 0.0,
            page_insets: [0.0, 0.0],
            page_scrolled: 0.0,
            video_art_at: 0.0,
            track_art: None,
            loading: false,
            load_failed: false,
            offline: false,
            online_check: None,
            online_wait: ONLINE_WAIT_FIRST,
            search_text: String::new(),
            suggestions: Default::default(),
            suggest_sel: None,
            suggest_round: 0,
            forgets_pending: 0,
            suggest_due: None,
            home: None,
            home_loading: true,
            explore: None,
            mood: None,
            search: None,
            search_scope: Default::default(),
            scoped: Vec::new(),
            search_all: None,
            lists: Lists::default(),
            sorting: HashMap::new(),
            artist: None,
            subscriptions: actions::Subscriptions::default(),
            library: None,
            library_requested: std::time::Instant::now(),
            history: None,
            uploads: None,
            downloads: None,
            downloads_seen: 0,
            offline_playlists,
            offline_playlist_scope,
            offline_playlist: None,
            offline_play_pending: None,
            download_runs: Vec::new(),
            kept_failed: HashSet::new(),
            all_downloaded: HashMap::new(),
            picked_uploads: Default::default(),
            picked_cover: Default::default(),
            picked_lyricslide: Default::default(),
            lyricslide_picking: Default::default(),
            lyrics_export_result: Default::default(),
            lyrics_exporting: Default::default(),
            liked: HashSet::new(),
            download_liked: get("download_liked").is_some_and(|v| v == "1"),
            kept_downloaded: get("kept_downloaded").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default(),
            kept_pending: HashMap::new(),
            kept_followup: HashMap::new(),
            kept_asking: HashSet::new(),
            ratings: Default::default(),
            rating_settings: ratings::Settings::load(get),
            selection: Selection::default(),
            find: Default::default(),
            account_name: None,
            account_avatar: None,
            channels: None,
            channels_asked: None,
            switching_to: None,
            sidebar_cache: None,
            pinned: get("pinned_playlists").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default(),
            resume: get("resume_points").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default(),
            left_from: None,
            picked: false,
            queue: Queue::new(match get("repeat").as_deref() {
                Some("all") => Repeat::All,
                Some("one") => Repeat::One,
                _ => Repeat::Off,
            }),
            generation: 0,
            gen_counter: 0,
            staged: None,
            buffering: false,
            skip_streak: 0,
            recoveries: 0,
            autoplay: get("autoplay").is_none_or(|v| v == "1"),
            pick_up_queue: get("pick_up_queue").is_none_or(|v| v == "1"),
            share_playback: get("share_playback").is_none_or(|v| v == "1"),
            sync_url: get("sync_url").unwrap_or_default(),
            sync_token: get("sync_token").unwrap_or_default(),
            sync_device_id: get("sync_device_id").filter(|v| !v.is_empty()).unwrap_or_else(crate::sync::new_device_id),
            sync_sig: 0,
            sync_dirty_at: None,
            sync_last_push: 0.0,
            sync_was_playing: false,
            sync_editing: None,
            normalize: get("normalize").map_or_else(Default::default, |v| crate::audio::Normalize::from_key(&v)),
            log_volume: get("log_volume").is_none_or(|v| v == "1"),
            pause_fade: get("pause_fade").is_none_or(|v| v == "1"),
            skip_silence: get("skip_silence").is_some_and(|v| v == "1"),
            keep_screen_on: get("keep_screen_on").is_some_and(|v| v == "1"),
            high_quality: get("high_quality").is_none_or(|v| v == "1"),
            backup_stream,
            local_network: get("local_network").is_some_and(|v| v == "1"),
            backup_prompt: BackupPrompt::default(),
            reveal_backup_setting: false,
            backup_setting_highlight_until: 0.0,
            play_songs: get("play_songs").is_none_or(|v| v == "1"),
            show_video: dev_var("YTM_VIDEO").is_some() || get("show_video").is_some_and(|v| v == "1"),
            video_quality: get("video_quality").and_then(|v| v.parse().ok()).filter(|h| VIDEO_QUALITIES.contains(h)).unwrap_or(720),
            video: None,
            video_frame: None,
            video_fill: get("video_fill").is_some_and(|v| v == "1"),
            video_content: None,
            video_content_at: 0.0,
            ambient_light: get("ambient_light").is_none_or(|v| v == "1"),
            glow: None,
            animated_covers: std::env::var_os("YTM_CANVAS").is_some() || get("animated_covers").is_some_and(|v| v == "1"),
            cover_clip: None,
            clip_art: None,
            hide_search_videos: get("hide_search_videos").is_some_and(|v| v == "1"),
            hide_explicit,
            show_podcasts,
            show_comments,
            restricted_mode,
            locale,
            playing_as: None,
            music_videos: Default::default(),
            destination: crate::destination::Destination::parse(&get("output_device").unwrap_or_default()),
            destination_name: get("output_device_name").unwrap_or_default(),
            output_devices: Vec::new(),
            language,
            updater: None,
            storage: Default::default(),
            auto_update: get("auto_update").is_none_or(|v| v == "1"),
            // A nightly build stays on nightlies until told otherwise. In a Flatpak,
            // Flatpak picks the version, so it's whichever this build is.
            update_nightly: get("update_channel")
                .filter(|_| !crate::update::flatpak())
                .map_or_else(|| crate::update::is_nightly(&crate::update::build_version()), |v| v == "nightly"),
            close_to_tray: get("close_to_tray").is_some_and(|v| v == "1"),
            autostart: crate::autostart::Start::from_key(&get("autostart").unwrap_or_default()),
            autostart_error: None,
            start_hidden: Some(crate::autostart::Start::from_key(&get("autostart").unwrap_or_default()))
                .filter(|s| crate::autostart::launched() && matches!(s, crate::autostart::Start::Minimized | crate::autostart::Start::Tray)),
            tray_click_plays: get("tray_click_plays").is_some_and(|v| v == "1"),
            tray_click: None,
            mini_x11: get("mini_x11").is_some_and(|v| v == "1"),
            wgpu_renderer,
            disable_rtss,
            app_icon,
            tray: None,
            window_title: "YT Music".to_owned(),
            song_notifications: get("song_notifications").is_some_and(|v| v == "1"),
            notifier: None,
            notified: None,
            tray_failed: false,
            tray_error: None,
            in_tray: false,
            tray_left_focus: false,
            exiting: false,
            window_hidden: false,
            good_window: get("window"),
            sidebar_collapsed: get("sidebar_collapsed").is_some_and(|v| v == "1"),
            update_checked: None,
            update_announced: false,
            update_seen: get("update_seen"),
            notes_dialog: None,
            // First launch of a newer version than last time: show what changed.
            // YTM_WHATS_NEW=1 shows the card for this version regardless.
            whats_new: {
                let current = crate::update::current_version();
                let last = get("last_version");
                (std::env::var_os("YTM_WHATS_NEW").is_some() || last.is_some_and(|v| crate::update::newer(&current, &v))).then_some(current)
            },
            restart_for_update: false,
            proxy_saved: crate::proxy::active().clone(),
            proxy_mode: crate::proxy::active().clone(),
            proxy_url: match crate::proxy::active() {
                crate::proxy::Setting::Custom(u) => u.clone(),
                _ => String::new(),
            },
            proxy_error: None,
            proxy_test: Default::default(),
            restart_app: false,
            media_cover: Default::default(),
            radio_pending: None,
            radio_asks: 0,
            smart_shuffle: get("smart_shuffle").is_some_and(|v| v == "1"),
            smart_seed: None,
            ended: false,
            seek_drag: None,
            seek_wheel: seek_wheel::SeekWheel::default(),
            art_key: None,
            art_uncovered: false,
            art_changed: -10.0,
            art_brightness: 0.0,
            accent: theme::RED,
            // Dev hook: YTM_THEME=<preset id> tries a theme without saving it.
            // The old "Classic theme" switch is the Classic theme now.
            theme_id: std::env::var("YTM_THEME").ok().or_else(|| get("default_theme").filter(|v| v == "1").map(|_| "classic".to_owned())).or_else(|| get("theme")).unwrap_or_else(|| crate::preset::DEFAULT_ID.to_owned()),
            chrome_applied: None,
            // Dev hook: YTM_APPEARANCE=light|dark|system tries a mode without saving it.
            appearance: theme::Appearance::from_key(&dev_var("YTM_APPEARANCE").map(str::to_owned).or_else(|| get("appearance")).unwrap_or_default()),
            accent_source: AccentSource::from_key(&get("custom_accent").unwrap_or_default()),
            accent_controls: get("accent_controls").is_some_and(|v| v == "1"),
            anim_bg: get("anim_bg").is_none_or(|v| v == "1"),
            bg_speed: shell::load_factor(get("bg_speed"), shell::BG_SPEED),
            bg_brightness: shell::load_factor(get("bg_brightness"), shell::BG_BRIGHTNESS),
            anim_speed: shell::load_anim_speed(get("anim_speed")),
            flat_bg: get("flat_bg").is_some_and(|v| v == "1"),
            flat_color: get("flat_color").as_deref().and_then(crate::preset::hex),
            glass_on: get("glass_on").is_none_or(|v| v == "1"),
            classic_titlebar: get("classic_titlebar").is_some_and(|v| v == "1"),
            reactive_bg: get("reactive_bg").is_none_or(|v| v == "1"),
            visualizer: get("visualizer").is_some_and(|v| v == "1"),
            visualizer_bars: crate::audio::spectrum::bar_count(get("visualizer_bars").and_then(|v| v.parse().ok()).unwrap_or(crate::audio::spectrum::DEFAULT_BARS)),
            dim_bright: get("dim_bright").is_none_or(|v| v == "1"),
            smooth_scroll: get("smooth_scroll").is_none_or(|v| v == "1"),
            seek_knob_always: get("seek_knob_always").is_some_and(|v| v == "1"),
            centered_search_bar: get("centered_search_bar").is_some_and(|v| v == "1"),
            time_left: get("time_left").is_some_and(|v| v == "1"),
            sponsorblock: get("sponsorblock").is_some_and(|v| v == "1"),
            gapless: get("gapless").is_none_or(|v| v == "1"),
            crossfade: get("crossfade").is_some_and(|v| v == "1"),
            handoff: false,
            sleep: None,
            crossfade_skips: get("crossfade_skips").is_some_and(|v| v == "1"),
            crossfade_secs: get("crossfade_secs").and_then(|v| v.parse().ok()).unwrap_or(5).clamp(1, CROSSFADE_MAX),
            eq_on: get("eq").is_some_and(|v| v == "1"),
            eq_gains: get("eq_gains").and_then(|v| parse_gains(&v)).unwrap_or_default(),
            eq_no_clip: get("eq_no_clip").is_none_or(|v| v == "1"),
            stereo: crate::audio::stereo::Settings {
                crossfeed: get("crossfeed").map(|v| crate::audio::stereo::Crossfeed::from_key(&v)).unwrap_or_default(),
                mono: get("mono").is_some_and(|v| v == "1"),
                balance: get("balance").and_then(|v| v.parse::<i8>().ok()).unwrap_or(0).clamp(-100, 100),
            },
            tempo_on: get("tempo").is_some_and(|v| v == "1"),
            speed: 1.0,
            keep_pitch: get("keep_pitch").is_none_or(|v| v == "1"),
            transpose: 0,
            reverb: 0,
            reverb_room: get("reverb_room").map(|v| crate::audio::reverb::RoomSize::from_key(&v)).unwrap_or_default(),
            segments: None,
            segment_skipped: f64::NEG_INFINITY,
            ab_loop: None,
            loop_sought: None,
            hotkeys,
            bg_time: 0.0,
            layer_time: 0.0,
            last_frame: 0.0,
            search_rect: None,
            search_focused: false,
            search_refocus: false,
            forget_held: false,
            search_menu: false,
            forgetting: None,
            wheel: wheel::Glide::default(),
            autoscroll: autoscroll::Autoscroll::default(),
            np_open: false,
            np_tab: if get("np_art").is_some_and(|v| v == "1") { NpTab::Art } else { NpTab::Lyrics },
            np_drag: DragFollow::default(),
            drawer_drag: DragFollow::default(),
            up_next_bar_top: None,
            track_slide: None,
            slide_watch: None,
            drag_prev_open: false,
            drag_prev_tab: NpTab::Art,
            related: Default::default(),
            queue_open: false,
            queue_w: shell::load_queue_w(get("queue_width")),
            queue_float: None,
            row_drag: None,
            settings_open: false,
            settings_tab: Default::default(),
            settings_query: String::new(),
            settings_page: false,
            palette: Default::default(),
            // Dev hook: the full screen layout, leaving the window where it is.
            fullscreen: dev_var("YTM_FAKE_FULLSCREEN").is_some(),
            video_full: false,
            mini: mini::Mini::load(get),
            lyrics: None,
            lyrics_extras: None,
            extras_asked: None,
            show_roman: get("show_roman").is_none_or(|v| v == "1"),
            show_trans: get("show_trans").is_none_or(|v| v == "1"),
            quick_lyric_scroll: get("quick_lyric_scroll").is_some_and(|v| v == "1"),
            lyrics_full_rate: get("lyrics_full_rate").is_some_and(|v| v == "1"),
            full_rate_frame: false,
            lyric_prefs: {
                // Downloaded files' lyrics follow the same source order and picks.
                let p = lyric_prefs::Prefs::load(&get);
                p.share();
                p
            },
            lyric_view: Default::default(),
            lyric_clock: Default::default(),
            lyricslide_files: None,
            lyricslide_status: None,
            record_angle: 0.0,
            logged_in,
            signing_in: Default::default(),
            transfer: transfer_handle,
            xfer: Default::default(),
            recognize: crate::recognize::Recognizer::new(),
            recognizing: Default::default(),
            jam: Default::default(),
            jam_share: get("jam_share").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default(),
            toast: None,
            toast_after_unlike: None,
            undo: None,
            actions: Vec::new(),
            dialog: None,
            download_confirmations: Default::default(),
            share_pending: None,
            smoke: None,
            zoom: 1.0,
            home_mood: false,
        };
        app.queue.hide_explicit = hide_explicit;
        app.find.hide_explicit = hide_explicit;
        app.find.sorts = get("list_sorts").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
        app.request_liked(false);
        app.load_kept_downloaded();
        // Settings › Open on: in place, not a visit (nothing to go back to), and without
        // the page transition.
        if start != Page::Home {
            app.page = start;
            app.page_loaded();
            app.page_changed = 0.0;
        }
        // Dev hooks: YTM_SMOKE="query" searches and plays the first song ("id:<videoId>[,<videoId>…]"
        // plays that video; with YTM_VIDEO, shown as a video); YTM_SEARCH
        // only searches; YTM_PAGE opens a page; YTM_NOWPLAYING opens the overlay.
        if let Some(s) = get(SESSION_KEY).filter(|_| std::env::var_os("YTM_SMOKE").is_none()) {
            app.restore_session(&s);
        }
        let smoke = std::env::var("YTM_SMOKE").ok().filter(|q| !q.is_empty());
        if let Some(ids) = smoke.as_deref().and_then(|q| q.strip_prefix("id:")) {
            // "id:a,b,c" queues several.
            let track = |id: &str| Track { id: id.to_owned(), title: id.to_owned(), music_video: dev_var("YTM_VIDEO").is_some(), ..Default::default() };
            app.play_list(ids.split(',').map(track).collect(), 0);
        } else if let Some(q) = smoke {
            app.go(Page::Search(q.clone()));
            app.smoke = Some(q);
        } else if let Some(q) = std::env::var("YTM_SEARCH").ok().filter(|q| !q.is_empty()) {
            app.go(Page::Search(q));
        }
        match std::env::var("YTM_PAGE").as_deref() {
            Ok("home") => app.go(Page::Home),
            Ok("explore") => app.go(Page::Explore),
            Ok("library") => app.go(Page::Library(LibTab::Playlists)),
            Ok("artists") => app.go(Page::Library(LibTab::Artists)),
            Ok("uploads") => app.go(Page::Library(LibTab::Uploads)),
            Ok("songs") => app.go(Page::Library(LibTab::Saved)),
            Ok("liked") => app.go(Page::Library(LibTab::Songs)),
            Ok("history") => app.go(Page::Library(LibTab::History)),
            Ok("downloads") => app.go(Page::Library(LibTab::Downloads)),
            Ok("settings") => app.go(Page::Settings),
            Ok("transfer") => app.go(Page::Transfer),
            Ok("jam") => app.go(Page::Jam),
            Ok(p) if p.starts_with("album:") => app.go(Page::Album(p[6..].to_owned())),
            Ok(p) if p.starts_with("mood:") => app.go(Page::Mood(p[5..].to_owned())),
            Ok(p) if p.starts_with("artist:") => app.go(Page::Artist(p[7..].to_owned())),
            Ok(p) if p.starts_with("playlist:") => app.go(Page::Playlist(p[9..].to_owned())),
            Ok(p) if p.starts_with("search:") => app.go(Page::Search(p[7..].to_owned())),
            _ => {}
        }
        // YTM_UPLOAD=<file>[|<file>…] uploads those files as if they had been picked together.
        if let Some(f) = std::env::var("YTM_UPLOAD").ok().filter(|f| !f.is_empty()) {
            *app.picked_uploads.lock().unwrap() = Some(f.split('|').map(Into::into).collect());
        }
        // Dev hook: YTM_PROXY_INPUT=<address> opens Settings › Network on Custom with it typed in.
        if let Some(v) = dev_var("YTM_PROXY_INPUT") {
            app.settings_tab = pages::SettingsTab::Advanced;
            app.settings_page = true;
            app.proxy_mode = crate::proxy::Setting::Custom(String::new());
            app.proxy_url = v.to_owned();
        }
        if std::env::var("YTM_NOWPLAYING").is_ok() {
            app.np_open = true;
        }
        // Dev hook: YTM_NP_TAB=comments|upnext|art opens that panel.
        match std::env::var("YTM_NP_TAB").as_deref() {
            Ok("comments") => app.np_tab = NpTab::Comments,
            Ok("related") => app.np_tab = NpTab::Related,
            Ok("upnext") => app.np_tab = NpTab::UpNext,
            Ok("art") => app.np_tab = NpTab::Art,
            _ => {}
        }
        app.jam.name = get("jam_name").unwrap_or_default();
        // Last launch's name, picture and playlists, so they show at once; the account
        // menu and the library replace them when they arrive.
        if app.logged_in
            && let Some(c) = get("account_cache").and_then(|j| serde_json::from_str::<AccountCache>(&j).ok())
        {
            app.account_name = c.name;
            app.account_avatar = c.avatar;
            app.sidebar_cache = Some(c.playlists).filter(|p| !p.is_empty());
        }
        // Last launch's Home, so it shows at once; the request above replaces it.
        if let Some(c) = std::fs::read(app.backend.data_dir().join(HOME_CACHE))
            .ok()
            .and_then(|b| serde_json::from_slice::<HomeCache>(&b).ok())
            .filter(|c| c.logged_in == app.logged_in && c.hl == app.locale.hl && c.gl == app.locale.gl && !c.shelves.is_empty())
        {
            app.home = Some(HomeState { chips: c.chips, shelves: c.shelves, continuation: None, loading_more: None, picks_loading: false, picks_expanded: false });
        }
        // Dev hook: YTM_QUEUE opens the queue drawer.
        if std::env::var_os("YTM_QUEUE").is_some() {
            app.queue_open = true;
        }
        jam::dev_hooks(&mut app);
        app.audio.set_normalize(app.normalize);
        app.set_gapless();
        app.audio.set_spectrum(app.visualizer);
        app.audio.set_spectrum_bars(app.visualizer_bars);
        app.set_crossfade();
        app.audio.set_pause_fade(app.pause_fade);
        app.audio.set_skip_silence(app.skip_silence);
        app.set_eq();
        app.audio.set_stereo(app.stereo);
        // The entry starts the copy that wrote it: point it at this one, in case it moved.
        if app.autostart != crate::autostart::Start::Off
            && crate::autostart::supported()
            && let Err(e) = crate::autostart::set(true)
        {
            log::warn!("open when signing in: {e:#}");
            app.autostart_error = Some(crate::tr!("settings-autostart-failed", error = format!("{e:#}")));
        }
        // The saved repeat goes out now, not on the first frame: a widget can ask as soon
        // as the name appears.
        if let Some(m) = &mut app.media {
            m.sync_modes(app.queue.shuffled(), app.queue.repeat);
        }
        app
    }

    // ---------------------------------------------------------------- navigation

    fn go(&mut self, page: Page) {
        // An episode's show stands where a song's artist does; it opens as the playlist it is.
        let page = match page {
            Page::Artist(id) if crate::ytm::list_id(&id) != id => Page::Playlist(id),
            p => p,
        };
        self.np_open = false;
        // デスクトップの Settings は page の上に開き、page は現在の位置に留まる。
        // iOS は通常の page として遷移する。
        if page == Page::Settings && settings_as_sheet() {
            self.settings_open = true;
            self.settings_query.clear();
            return;
        }
        self.settings_open = false;
        if matches!(page, Page::Search(_)) {
            self.search_all = None;
        }
        if page == self.page {
            // Clicking the page you're on refreshes it.
            self.refresh();
            return;
        }
        let from = shell::bottom_tab_index(&self.page);
        let prev = std::mem::replace(&mut self.page, page);
        self.back.push(prev);
        self.forward.clear();
        self.page_loaded();
        // Between two of the bottom tab bar's own sections (on any window, not only one
        // that shows it, so going there some other way — a sidebar link, a shortcut —
        // reads the same): which side it slides in from follows the tabs' own left-to-
        // right order, not the back-stack's forward/back sense a drill-down uses.
        if let (Some(from), Some(to)) = (from, shell::bottom_tab_index(&self.page)) {
            self.page_back = to < from;
        }
    }

    /// In full screen, back leaves it, as Esc does.
    fn nav_back(&mut self, ctx: &egui::Context) {
        if self.np_open && self.np_tab != NpTab::Art && (shell::phone_layout(ctx)) {
            // スマートフォンのドロワー (歌詞 / 次の曲 / コメント) が開いている間は、
            // back はまずドロワーだけを閉じる。プレイヤー自体は次の back で閉じる。
            self.np_tab = NpTab::Art;
        } else if self.fullscreen {
            self.set_fullscreen(ctx, false);
        } else if self.np_open {
            self.np_open = false;
        } else if (self.page == Page::Settings || self.settings_open) && self.settings_page {
            // まず category の detail から抜ける。その自身の back chevron と同じ:
            // 設定自体は2回目の back で閉じる。
            self.settings_page = false;
        } else if self.settings_open {
            self.settings_open = false;
        } else if self.search_all_shown().is_some() {
            self.show_search_all(None);
        } else if let Some(p) = self.back.pop() {
            self.forward.push(std::mem::replace(&mut self.page, p));
            self.page_loaded();
            self.page_back = true;
        }
    }

    fn nav_forward(&mut self) {
        if let Some(p) = self.forward.pop() {
            self.back.push(std::mem::replace(&mut self.page, p));
            self.page_loaded();
        }
    }

    /// 設定ボタンのトグル動作です。設定ページを開いている場合は
    /// `leave_settings` で遷移元へ戻り、それ以外は設定ページを開きます。
    fn toggle_settings(&mut self) {
        if self.settings_open {
            self.settings_open = false;
        } else if self.page == Page::Settings {
            self.leave_settings();
        } else {
            self.go(Page::Settings);
        }
    }

    /// 設定ページを閉じ、遷移元へ戻る (header の閉じるボタンと Esc 用)。
    /// back stack がない場合は何もしない。
    fn leave_settings(&mut self) {
        if self.settings_open {
            self.settings_open = false;
        } else if self.page == Page::Settings
            && let Some(p) = self.back.pop()
        {
            self.forward.push(std::mem::replace(&mut self.page, p));
            self.page_loaded();
            self.page_back = true;
        }
    }

    /// Reload the current page's data in place: no page transition, the page stays as
    /// it is until the new data arrives. Unlike a visit, it also reloads a list kept from
    /// the last few minutes and the search already shown.
    fn refresh(&mut self) {
        let liked_out = matches!(self.page, Page::Library(LibTab::Songs | LibTab::Saved)) && !self.logged_in;
        if let Some(id) = self.page_list().filter(|_| !liked_out).map(str::to_owned)
            && let Some(s) = self.lists.load(&id, matches!(self.page, Page::Album(_)), false)
        {
            self.start_load(s);
        }
        // The search tab shown; one not in yet is asked for by the page's load.
        if let Page::Search(q) = &self.page {
            match self.scope_for(q) {
                Scope::Everywhere if self.search.as_ref().is_some_and(|s| &s.query == q) => self.backend.request(Req::Search(q.clone())),
                Scope::Everywhere => {}
                scope if self.scoped.iter().any(|r| &r.query == q && r.scope == scope) => self.backend.request(Req::SearchIn { query: q.clone(), scope }),
                _ => {}
            }
        }
        let changed = self.page_changed;
        self.page_loaded();
        self.page_changed = changed;
    }

    /// The search box holds the query of the search page you're on, and is empty elsewhere.
    fn reset_search(&mut self) {
        self.search_text = match &self.page {
            Page::Search(q) => q.clone(),
            _ => String::new(),
        };
        self.suggestions = Default::default();
        self.suggest_sel = None;
    }

    /// `page_changed` が未刻印 (-1) の間は、この pass の時刻で刻印する。
    /// 遷移が描画中の操作 (設定 button の click 等) で起きると、刻印は
    /// 次の logic pass まで遅れ、その間の最初の1フレームが遷移の終了位置
    /// (t=1) で描かれてちらつく。page を描く直前にも呼ぶことで、最初の
    /// フレームから遷移の offset が効いた状態で描かれる。
    fn stamp_page_change(&mut self, now: f64) {
        if self.page_changed < 0.0 {
            self.page_changed = now;
        }
    }

    /// Start the page transition and (re)load the page's data. Every page refreshes on
    /// each visit (things change outside the app: likes, other devices, new releases),
    /// showing the cached copy meanwhile.
    fn page_loaded(&mut self) {
        self.offline_play_pending = None;
        self.page_changed = -1.0; // stamped with the frame time on the next pass
        self.page_back = false;
        // Its marker was over the page that went.
        self.autoscroll.cancel();
        // A page asked for afresh checks whether it's back soon again.
        self.online_check = None;
        self.online_wait = ONLINE_WAIT_FIRST;
        self.reset_search();
        // A page still looked up from a link isn't the newest place to go any more.
        self.link_pending.take_if(|l| matches!(l, Link::Resolve(_)));
        self.settings_query.clear();
        // Choosing a transfer match lasts while searching; any other page ends it.
        if !matches!(self.page, Page::Search(_)) {
            self.xfer.picking = None;
        }
        if let Some(id) = self.page_list().map(str::to_owned) {
            self.lists.move_to_front(&id);
        }
        let req = match &self.page.clone() {
            Page::Home if !self.home_loading => {
                self.home_loading = true;
                self.home_mood = false;
                Some(Req::Home(None))
            }
            Page::Explore => Some(Req::Explore(self.preferred_artist_ids())),
            Page::Mood(p) if self.mood.as_ref().is_none_or(|m| &m.params != p) => Some(Req::Mood(p.clone())),
            Page::Search(q) if self.search.as_ref().is_none_or(|s| &s.query != q) => Some(Req::Search(q.clone())),
            Page::Album(id) | Page::Playlist(id) => {
                self.visit_list(id, matches!(self.page, Page::Album(_)));
                None
            }
            Page::Artist(id) => Some(Req::Artist(id.clone())),
            Page::Library(LibTab::History) if self.logged_in => Some(Req::History),
            Page::Library(LibTab::Uploads) if self.logged_in => Some(Req::Uploads),
            Page::Library(LibTab::Songs) => {
                if self.logged_in {
                    self.visit_list(LIKED_MUSIC, false);
                }
                None
            }
            Page::Library(LibTab::Saved) => {
                if self.logged_in {
                    self.visit_list(LIBRARY_SONGS, false);
                }
                None
            }
            // On this computer: no request, and the files are read again on each visit.
            Page::Library(LibTab::Downloads) => {
                self.read_downloads();
                self.all_downloaded.clear();
                None
            }
            Page::Library(_) if self.logged_in => Some(Req::Library),
            _ => None,
        };
        // The spinner is only for a page with nothing to show yet.
        let cached = match &self.page {
            Page::Home => self.home.is_some(),
            Page::Explore => self.explore.is_some(),
            Page::Mood(p) => self.mood.as_ref().is_some_and(|m| &m.params == p),
            Page::Album(id) | Page::Playlist(id) => self.opened(id).is_some(),
            Page::Artist(id) => self.artist.as_ref().is_some_and(|a| &a.id == id),
            Page::Library(LibTab::History) => self.history.is_some(),
            Page::Library(LibTab::Uploads) => self.uploads.is_some(),
            Page::Library(LibTab::Songs) => self.opened(LIKED_MUSIC).is_some(),
            Page::Library(LibTab::Saved) => self.opened(LIBRARY_SONGS).is_some(),
            Page::Library(LibTab::Downloads) => true,
            Page::Library(_) => self.library.is_some(),
            _ => false,
        };
        let coming = self.page_list().is_some_and(|id| self.lists.loading(id));
        self.loading = (req.is_some() || coming) && !cached;
        self.load_failed = false;
        self.offline = false;
        match req {
            Some(Req::Library) => self.request_library(),
            Some(r) => self.backend.request(r),
            None => {}
        }
        // The Library or Uploads tab of a search: only asked for once it's picked.
        if let Page::Search(q) = &self.page {
            let q = q.clone();
            self.scoped.retain(|r| r.query == q);
            let scope = self.scope_for(&q);
            if scope != Scope::Everywhere && !self.scoped.iter().any(|r| r.scope == scope) {
                self.loading = true;
                self.backend.request(Req::SearchIn { query: q, scope });
            }
        }
    }

    /// The Show all open on the search page shown.
    fn search_all_shown(&self) -> Option<crate::backend::SearchSection> {
        match (&self.page, &self.search_all) {
            // Not once the tab it was opened on is gone (signed out), or its videos are hidden.
            (Page::Search(q), Some((on, scope, section)))
                if on == q && *scope == self.scope_for(q) && !(*section == crate::backend::SearchSection::Videos && self.hide_search_videos) =>
            {
                Some(*section)
            }
            _ => None,
        }
    }

    /// Open a Show all on the search page shown, or close it, as a page of its own arrives.
    fn show_search_all(&mut self, section: Option<crate::backend::SearchSection>) {
        self.search_all = match (&self.page, section) {
            (Page::Search(q), Some(section)) => {
                // Like going to a page: what was ahead of it isn't any more.
                self.forward.clear();
                Some((q.clone(), self.scope_for(q), section))
            }
            _ => None,
        };
        self.page_changed = -1.0;
    }

    /// The search tab shown for the search `q`: the one picked on it, while signed in.
    fn scope_for(&self, q: &str) -> Scope {
        match &self.search_scope {
            (on, scope) if on == q && self.logged_in => *scope,
            _ => Scope::Everywhere,
        }
    }

    /// The album or playlist the page shows (the Library's liked songs are Liked Music).
    fn page_list(&self) -> Option<&str> {
        match &self.page {
            Page::Album(id) | Page::Playlist(id) => Some(id),
            Page::Library(LibTab::Songs) => Some(LIKED_MUSIC),
            Page::Library(LibTab::Saved) => Some(LIBRARY_SONGS),
            _ => None,
        }
    }

    /// Where the "From file" accent colour is read from.
    fn accent_file(&self) -> std::path::PathBuf {
        self.backend.data_dir().join("accent.txt")
    }

    /// Where "From file" reads the rest of the colours from (and the accent, if it's there).
    fn theme_file(&self) -> std::path::PathBuf {
        self.backend.data_dir().join("theme.conf")
    }

    /// The theme file's colours, while "From file" is picked.
    fn file_theme(&self) -> theme::FileTheme {
        if self.accent_source == AccentSource::File { theme::file_theme(&self.theme_file()) } else { theme::FileTheme::default() }
    }

    /// The accent before `accent_color` deepens it for light pages.
    fn base_accent(&self) -> Color32 {
        match self.accent_source {
            AccentSource::Custom(c) => c,
            AccentSource::System => theme::system_accent().unwrap_or_else(|| self.look().accent(self.accent)),
            AccentSource::File => (self.file_theme().accent).or_else(|| theme::file_accent(&self.accent_file())).unwrap_or_else(|| self.look().accent(self.accent)),
            AccentSource::Theme => self.look().accent(self.accent),
        }
    }

    fn accent_color(&self) -> Color32 {
        let c = self.base_accent();
        // A pale cover colour would barely show on light pages: deepen it.
        if theme::light() { theme::deepen(c, theme::bg(), 3.0) } else { c }
    }

    /// Whether pages draw light: Settings › Appearance › Mode, in any theme.
    fn light_pages(&self, ctx: &egui::Context) -> bool {
        // A theme file's background says which it is.
        if let Some(light) = theme::file_light() {
            return light;
        }
        self.appearance.is_light(ctx)
    }

    /// The active theme. Synced once per frame (`sync_look`), so this is a plain index, not a search.
    fn look(&self) -> &'static crate::preset::Preset {
        crate::preset::active()
    }

    fn sync_look(&self) {
        if crate::preset::active().id != self.theme_id {
            crate::preset::set_active(&self.theme_id);
        }
    }

    /// Height of the bottom player area (a floating bar leaves a margin around it).
    /// Back to the cover after a video had the background.
    fn restore_art(&mut self) {
        if self.look().background.video_backdrop
            && let Some(art) = self.cover_colours().cloned()
            && let Some(bg) = &self.bg
        {
            self.art_brightness = art.brightness;
            bg.set_live(art);
        }
    }

    /// The colours of the cover on screen: the animated cover's while it's up, else the
    /// still cover's (when it's the song playing's).
    fn cover_colours(&self) -> Option<&crate::art::Art> {
        let id = self.current_id()?;
        self.cover_clip
            .as_ref()
            .filter(|c| c.id == id && c.showing())
            .and(self.clip_art.as_ref())
            .filter(|(clip, _)| clip == id)
            .map(|(_, art)| art)
            .or_else(|| self.track_art.as_ref().filter(|_| self.art_key.as_deref() == Some(id)))
    }

    /// The accent and background to [`Self::cover_colours`], crossfading there.
    fn show_cover_colours(&mut self, now: f64) {
        let Some(art) = self.cover_colours().cloned() else { return };
        self.accent = art.accent;
        self.art_brightness = art.brightness;
        if let Some(bg) = &self.bg {
            bg.set_art(art);
        }
        self.art_changed = now;
    }

    /// The animated cover stops (Now playing closed, the window hidden): the colours go
    /// back to the still cover's if they were its.
    fn drop_cover_clip(&mut self, now: f64) {
        if self.cover_clip.take().is_some_and(|c| c.showing() && self.clip_art.as_ref().is_some_and(|(id, _)| *id == c.id)) {
            self.show_cover_colours(now);
        }
    }

    /// A narrow window's sidebar is a bottom tab bar instead (`shell::bottom_tab_bar`):
    /// no room for its playlists and settings row, so it keeps the handful of top-level
    /// destinations, in reach with a thumb. Hidden the same as the sidebar would be: full
    /// screen, or Now Playing fully up (`covered`, over everything including the bar).
    fn shows_nav_tabs(&self, ctx: &egui::Context) -> bool {
        shell::sidebar_narrow(ctx) && !self.fullscreen
    }

    /// The tab bar's own height, home-indicator room included (it's then the one at the
    /// window's true bottom edge, not the player bar). 0 where there is no tab bar.
    /// 余白は2つ分ある: safe area 分そのもの (panel 側では egui が差し引いて
    /// いない分だけが `extra` として現れるため、予約としては全量を見込む) と、
    /// 下端に確保する追加の余白 (safe area と同量。player bar と tab bar の
    /// 全体をその分だけ持ち上げるためのもの)。
    fn nav_tabs_height(&self, ctx: &egui::Context) -> f32 {
        if self.shows_nav_tabs(ctx) { shell::NAV_TABS_H + safe_area::insets(ctx).bottom * 2.0 } else { 0.0 }
    }

    /// `ctx` for the screen's safe area: the player bar reaches the window's bottom edge,
    /// home indicator included, and `player_bar` keeps its controls clear of it — unless
    /// the tab bar is also up, in which case that's the one at the true edge instead.
    fn player_bar_height(&self, ctx: &egui::Context) -> f32 {
        let c = &self.look().chrome;
        let base = if c.player_bar == crate::preset::PlayerBar::Floating { c.bar_height + c.bar_margin[1] } else { c.bar_height };
        // The extra room is blank, under the controls: `player_bar` keeps them clear of it.
        base + if self.shows_nav_tabs(ctx) { 0.0 } else { safe_area::insets(ctx).bottom }
    }

    /// The player bar and, on a narrow window, the tab bar under it combined: every
    /// other caller (Now Playing, Settings, the floating queue, toasts...) clears both
    /// through this one call, unchanged, rather than each adding the tab bar itself.
    fn bar_height(&self, ctx: &egui::Context) -> f32 {
        self.player_bar_height(ctx) + self.nav_tabs_height(ctx)
    }

    fn toast(&mut self, msg: impl Into<String>) {
        let msg = without_urls(msg.into());
        if !self.pending_unlikes().is_empty() {
            self.toast_after_unlike = Some(msg);
            return;
        }
        self.settle();
        self.toast_after_unlike = None;
        self.toast = Some((msg, -1.0));
    }

    pub(super) fn start_lyrics_export(&self, ctx: &egui::Context, track: &Track, format: crate::lyrics_export::ExportFormat) {
        use std::sync::atomic::Ordering;
        let Some((id, set)) = self.lyrics.as_ref() else { return };
        let Some(provider) = self.lyric_prefs.choose(id, set) else { return };
        let Some(lyrics) = set.get(provider) else { return };
        if self.lyrics_exporting.swap(true, Ordering::AcqRel) {
            return;
        }
        let shift_ms = (self.lyric_prefs.song_offset(id, provider) * 1000.0).round() as i32;
        let meta = crate::lyrics_export::ExportMeta::from_track(track, shift_ms);
        let content = crate::lyrics_export::format_lyrics(lyrics, &meta, format);
        let suggested = crate::lyrics_export::suggested_filename(&meta, format);
        let title = crate::tr!("player-download-lyrics").to_owned();
        let (slot, busy, ctx) = (self.lyrics_export_result.clone(), self.lyrics_exporting.clone(), ctx.clone());
        crate::file_picker::save(title, suggested, format.filter_name(), format.extension(), content.into_bytes(), Box::new(move |outcome| {
            *slot.lock().unwrap() = Some(outcome);
            busy.store(false, Ordering::Release);
            ctx.request_repaint();
        }));
    }

    fn apply_lyrics_export(&mut self) {
        let Some(outcome) = self.lyrics_export_result.lock().unwrap().take() else { return };
        match outcome {
            crate::file_picker::SaveOutcome::Saved => self.toast(crate::tr!("toast-lyrics-saved")),
            crate::file_picker::SaveOutcome::Cancelled => {}
            crate::file_picker::SaveOutcome::Failed(error) => {
                log::warn!("lyrics export failed: {error}");
                self.toast(crate::tr!("toast-lyrics-save-failed", error = error));
            }
        }
    }

    /// How long the toast stays before it fades: long enough to reach its Undo, if it has one.
    fn toast_hold(&self) -> f32 {
        let secs = self.look().app.toast_look.secs.max(1.5);
        if self.undo.is_some() { secs.max(7.0) } else { secs }
    }

    /// Settings › Storage's Clear cache, once asked. An update that's downloading or
    /// waiting to install keeps its files.
    fn clear_cache(&mut self, ctx: &egui::Context) {
        use crate::update::State;
        let keep_updates = self.updater.as_ref().is_some_and(|u| matches!(u.state(), State::Downloading { .. } | State::Ready { .. }));
        self.storage.clear(ctx, self.backend.data_dir(), keep_updates);
    }


}

/// Seconds the refreshes wait after the window comes back into focus.
const REFOCUS_SETTLE: f64 = 3.0;

fn window_refocused(was_focused: &mut bool, focused: bool) -> bool {
    let previous = std::mem::replace(was_focused, focused);
    focused && !previous
}

/// 横向き (`!phone_layout`) から縦画面 (`phone_layout`) へ戻った際の遷移処理。
/// 遷移を検出したときだけ状態を更新し、縦画面のまま毎 frame 上書きしない。
fn sync_phone_layout_transition(
    was_phone_layout: &mut Option<bool>,
    phone_layout: bool,
    has_current: bool,
    np_open: &mut bool,
    np_tab: &mut NpTab,
    queue_open: &mut bool,
    drawer_drag: &mut DragFollow,
) {
    let prev = was_phone_layout.replace(phone_layout);
    if prev == Some(false) && phone_layout {
        if !*np_open && *queue_open && has_current {
            *queue_open = false;
            *np_open = true;
            *np_tab = NpTab::UpNext;
            drawer_drag.reset();
        } else if *np_open && *np_tab != NpTab::Art {
            drawer_drag.reset();
        }
    }
}

/// シート／ドロワーの下ドラッグ追従の状態。指に同期するための原点と目標、
/// 現在の追従量を保持する。状態は App のフィールドにだけ置き、追従量の
/// 更新は `logic` の `App::update_drag_follow` が dt を使って行う。描画側
/// (overlay / lyrics_drawer) は入力から原点と目標を書き込み、`follow` を
/// 読むだけ。以前は egui の temp data と `animate_value_with_time` の保存値に
/// 状態が分散し、破棄の経路が描画条件に依存して残留が再発したため、この形に
/// 置き換えた。
#[derive(Default)]
struct DragFollow {
    /// ドラッグ開始時点の pointer の y。ドラッグ中のみ `Some`。
    origin: Option<f32>,
    /// 原点からの下方向の移動量 (0 以上)。ドラッグ中のみ意味を持つ。
    target: f32,
    /// 現在の追従量 (シート／ドロワーを下げる px)。
    follow: f32,
    /// 解放後の減衰速度 (px/秒)。解放時点の `follow` から決まる。
    decay: f32,
    /// 閉じる結果で解放され、格納中であること。この間 `follow` は解放位置に
    /// 保持され、シート／ドロワー自体の閉アニメーションがその位置から連続
    /// して進む。閉じ切った時点の後始末 (`reset`) で解除される。
    closing: bool,
}

impl DragFollow {
    /// ドラッグ開始: 原点を記録する。格納中の保持は新しいドラッグで解除する。
    fn begin(&mut self, y: f32) {
        self.origin = Some(y);
        self.closing = false;
    }

    /// ドラッグ中: 目標を pointer の位置から更新する。
    fn drag_to(&mut self, y: f32) {
        if let Some(y0) = self.origin {
            self.target = (y - y0).max(0.0);
        }
    }

    /// ドラッグ中かどうか (原点がある間)。
    fn active(&self) -> bool {
        self.origin.is_some()
    }

    /// 現在の目標 (解放時の閉じる判定に使う)。
    fn target(&self) -> f32 {
        self.target
    }

    /// 解放 (元の位置へ戻る結果): 原点と目標はその場で破棄する。追従量は
    /// 現在値から 0 へ 0.22 秒で減衰させる (従来の `animate_value_with_time`
    /// の戻りと同じ速さ)。
    fn release(&mut self) {
        self.origin = None;
        self.target = 0.0;
        self.decay = if self.follow > 0.0 { self.follow / 0.22 } else { 0.0 };
    }

    /// 解放 (閉じる結果): 原点と目標はその場で破棄するが、追従量は解放位置
    /// のまま保持する。シート／ドロワーの位置は「閉アニメーションの分 +
    /// follow」で決まるため、follow を保持すれば格納は解放位置から連続して
    /// 進む。follow を 0 へ減衰させると、その分だけ先に上へ移動してから
    /// 格納される動きになっていた。保持は閉じ切った時点の `reset` で解ける。
    fn release_close(&mut self) {
        self.origin = None;
        self.target = 0.0;
        self.decay = 0.0;
        self.closing = true;
    }

    /// 全状態を初期値に戻す (開く操作のたび、閉じ切った時点の後始末)。
    fn reset(&mut self) {
        self.origin = None;
        self.target = 0.0;
        self.follow = 0.0;
        self.decay = 0.0;
        self.closing = false;
    }

    /// 追従量の更新。`logic` から毎 frame、dt (秒) で呼ぶ。ドラッグ中は目標へ
    /// 即時に追いつき、戻る結果の解放後は減衰速度で 0 へ戻る。閉じる結果の
    /// 解放後は格納が終わるまで解放位置に保持する。
    fn update(&mut self, dt: f32) {
        if self.origin.is_some() {
            self.follow = self.target;
        } else if !self.closing && self.follow > 0.0 {
            self.follow = (self.follow - self.decay * dt).max(0.0);
        }
    }
}

impl App {
    /// ドラッグ追従の開閉遷移の検出と、追従量の更新。前 frame の開閉状態は
    /// App フィールド (`drag_prev_open` / `drag_prev_tab`) に保持する。
    /// `logic` は毎 frame 必ず通り、action 適用の直後で ui より前に走るため、
    /// ここで検出すればどの経路で開閉しても取りこぼさない。開く操作では
    /// 追従の全フィールドを初期化し、開くときは必ず完全な開位置から始まる。
    /// NP を開くときはドロワー側も初期化する: ドロワーは NP が閉じている間は
    /// 描かれず、その追従状態が凍結したまま残るため。ドロワーを開く遷移
    /// (Art から他のタブへ) と閉じる遷移でもドロワー側を初期化する。
    fn update_drag_follow(&mut self, ctx: &egui::Context) {
        if self.np_open && !self.drag_prev_open {
            self.np_drag.reset();
            self.drawer_drag.reset();
        } else if !self.np_open && self.drag_prev_open {
            self.drawer_drag.reset();
        }
        if self.np_open && self.drag_prev_tab == NpTab::Art && self.np_tab != NpTab::Art {
            self.drawer_drag.reset();
        }
        if self.np_tab == NpTab::Art && self.drag_prev_tab != NpTab::Art && !self.drawer_drag.closing {
            // ドロワーを閉じる遷移。ただしドラッグで閉じる場合は解放位置から
            // 格納を続けるため、ここでは初期化しない (保持の解除は閉じ切った
            // 時点の後始末で行う)。ここで follow を 0 に戻すと、ドロワーが
            // 一番上まで跳ねてから格納し直す動きになっていた。
            self.drawer_drag.reset();
        }
        self.drag_prev_open = self.np_open;
        self.drag_prev_tab = self.np_tab;
        let dt = ctx.input(|i| i.unstable_dt).min(0.1);
        self.np_drag.update(dt);
        self.drawer_drag.update(dt);
        // 減衰の途中では、次の frame でも更新と再描画が要る。
        if self.np_drag.follow > 0.0 || self.drawer_drag.follow > 0.0 {
            ctx.request_repaint();
        }
    }

    /// 曲の変化を観測し、slide のヒントを記録する。`logic` は毎 frame
    /// 必ず通り、audio event の処理 (`pump`) と action の適用がどちらも
    /// 終わった後で ui より前に走るため、ボタン操作・曲の終了による
    /// 自動送り・crossfade・gapless など、どの経路で queue が進んでも
    /// ここで一括して検出できる。方向は前後の queue 位置から決める:
    /// 隣接する次位置は前方向、隣接する前位置は後方向、末尾から先頭への
    /// 繰り越しは前方向、先頭から末尾への移動は後方向、それ以外は
    /// 前方向を既定とする。ヒントの寿命は記録した frame の中だけで、
    /// 変化がなかった frame では前 frame の未消費分を破棄する。
    fn watch_track_slide(&mut self) {
        let current = self.current().map(|t| (t.id.clone(), self.queue.index));
        let Some((new_id, new_index)) = current.clone() else {
            self.slide_watch = None;
            self.track_slide = None;
            return;
        };
        let Some((old_id, old_index)) = self.slide_watch.take() else {
            self.slide_watch = current;
            self.track_slide = None;
            return;
        };
        if new_id == old_id {
            self.track_slide = None;
            self.slide_watch = current;
            return;
        }
        let len = self.queue.entries.len();
        let dir = match (old_index, new_index) {
            (Some(old), Some(new)) if len > 1 && old == len - 1 && new == 0 => -1.0,
            (Some(old), Some(new)) if len > 1 && old == 0 && new == len - 1 => 1.0,
            (Some(old), Some(new)) if new < old => 1.0,
            _ => -1.0,
        };
        self.track_slide = Some((new_id, dir));
        self.slide_watch = current;
    }
}

impl eframe::App for App {
    /// With a window material, nothing under the pages but what they paint.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.mini.pill_showing() || crate::backdrop::active() != crate::backdrop::Backdrop::None {
            return [0.0; 4];
        }
        // Opaque: a see-through window (made for the pill) mustn't show the desktop here.
        let [r, g, b, _] = Color32::from_rgba_unmultiplied(12, 12, 12, 180).to_normalized_gamma_f32();
        [r, g, b, 1.0]
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        pace::frame(ctx);
        self.narrow = shell::sidebar_narrow(ctx);
        if !self.mini.busy() {
            let has_current = self.current().is_some();
            sync_phone_layout_transition(
                &mut self.was_phone_layout,
                shell::phone_layout(ctx),
                has_current,
                &mut self.np_open,
                &mut self.np_tab,
                &mut self.queue_open,
                &mut self.drawer_drag,
            );
        }
        // Before anything is timed this frame: toasts and the recognize window expire here.
        theme::set_anim_speed(ctx, self.anim_speed);
        self.lyric_view.release_hidden(ctx.cumulative_pass_nr());
        let now = ctx.input(|i| i.time);
        let focused = ctx.input(|i| i.focused);
        let watch_active = focused
            && !self.in_tray
            && ctx.input(|i| i.viewport().occluded != Some(true) && i.viewport().minimized != Some(true));
        watchdog::set_focused(watch_active);
        let lost_focus = self.was_focused && !focused;
        let refocused = window_refocused(&mut self.was_focused, focused);
        // Coming back from the background (iOS can hold the app suspended for hours) is
        // when the system is busiest with it: the network, audio session and surface are
        // being brought back. The refreshes wait a moment instead of all landing in the
        // first frames, while the main thread has little time before the system gives up.
        if refocused {
            log::info!("window refocused");
            self.refocus_pending = Some(now);
        } else if lost_focus {
            self.refocus_pending = None;
        }
        let settled = match self.refocus_pending {
            Some(t) if now - t >= REFOCUS_SETTLE => {
                self.refocus_pending = None;
                true
            }
            Some(t) => {
                ctx.request_repaint_after(Duration::from_secs_f64(REFOCUS_SETTLE - (now - t)));
                false
            }
            None => false,
        };
        if settled && self.ratings.refresh_if_stale(now) {
            // Refresh Liked Music too. Its entries stand in for individual rating reads.
            self.request_liked(false);
        }
        self.sync_look();
        self.pump(ctx, now);
        self.sync_sleep();
        self.sync_staged();
        // A sorted playlist that loads again in a while, for its new order.
        if let Some(t) = self.sorting.values().filter_map(lists::SortWait::due).reduce(f64::min) {
            ctx.request_repaint_after(Duration::from_secs_f64((t - now).max(0.0)));
        }
        self.skip_segments(ctx, now);
        self.keep_looping(ctx);
        if !self.hotkeys.capturing() {
            dev::simulate_ios_rotate_toggle(ctx);
        }
        hotkeys::poll(self, ctx, frame);
        #[cfg(debug_assertions)]
        dev::debug_inspection_toggle(ctx);
        // System media controls and taskbar buttons follow the player however it changed.
        let playing = self.playing() || self.buffering;
        if let Some(m) = &mut self.media {
            // Play and pause from the OS skip the frame while they'd do what `toggle` does.
            m.set_direct(self.queue.index.is_some() && self.resume_at.is_none() && !self.jam.guest());
            // Not for a song shown without loading, while the last one may still be stopping.
            if self.resume_at.is_none() {
                m.sync_length(self.audio.status.stream_duration(self.generation));
            }
            // A song not loaded yet is at its start point; the player may still be stopping.
            m.sync(playing, self.buffering, self.resume_at.unwrap_or_else(|| self.audio.status.position()));
            if let Some(wait) = m.sync_volume(self.audio.volume()) {
                ctx.request_repaint_after(wait);
            }
            m.sync_modes(self.queue.shuffled(), self.queue.repeat);
        }
        // No sleep while playing, and the screen stays on for a video on show: this song's
        // (picture in picture keeps the last one's player for a song after it), or for
        // any song with Settings › Playback › Keep the screen on while music plays.
        let video = self.shown_video().is_some_and(|t| {
            self.video.as_ref().is_some_and(|(id, p)| *id == t.id && p.as_ref().is_some_and(|p| !p.failed()))
        });
        if let Some(a) = &mut self.awake {
            a.set(crate::awake::Keep::of(playing, video, self.keep_screen_on));
        }
        self.request_lyric_extras();
        // Upload: files from the picker, or dropped onto the window.
        let mut files = self.picked_uploads.lock().unwrap().take().unwrap_or_default();
        files.extend(ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>()));
        if !files.is_empty() {
            self.upload_files(files);
        }
        self.apply_lyricslide_pick();
        self.apply_lyrics_export();
        transfer::poll(self, ctx, now);
        let wayland = integrations::is_wayland(frame);
        // Opened again, or a link, before a launch at sign-in has hidden itself: it stays out.
        if crate::deeplink::take_show() {
            self.start_hidden = None;
            self.bring_back(ctx, wayland);
        }
        for code in crate::deeplink::take() {
            self.start_hidden = None;
            self.bring_back(ctx, wayland);
            jam::open_link(self, code);
        }
        for a in std::mem::take(&mut self.actions) {
            self.apply(a);
        }
        // ドラッグ追従の状態は App フィールドにだけあり、遷移検出と追従量の
        // 更新はここで行う。解放時点の破棄 (overlay の drag_stopped / drawer
        // の settle_drag) が本筋で、開閉の遷移を見た初期化がそれを補う。
        self.update_drag_follow(ctx);
        // 曲の変化の観測もここで行う: この時点では pump と action 適用が
        // どちらも終わっているため、発生経路によらず同じ frame の描画へ
        // ヒントを渡せる。
        self.watch_track_slide();
        jam::tick(self);
        self.poll_offline_play();
        self.seek_wheel_rest(ctx, now);
        jam::dev_script(self, ctx, now);
        self.dev_skip(ctx, now);
        self.stamp_page_change(now);
        // Dev hook: YTM_FAKE_FULLSCREEN=<secs> lays out as full screen from then on, without touching the window.
        if let Some(t) = dev_var("YTM_FAKE_FULLSCREEN").and_then(|v| v.parse::<f64>().ok()) {
            self.fullscreen = now >= t;
        }
        // Dev hook: YTM_NP_TOGGLE_AT=<secs>[,<secs>…] clicks the Lyrics chip at those times.
        if let Some(v) = dev_var("YTM_NP_TOGGLE_AT") {
            let times: Vec<f64> = v.split(',').filter_map(|t| t.parse().ok()).collect();
            let id = egui::Id::unique("dev-np-toggles");
            let done: usize = ctx.data(|d| d.get_temp(id)).unwrap_or(0);
            if let Some(&t) = times.get(done) {
                if now >= t {
                    ctx.data_mut(|d| d.insert_temp(id, done + 1));
                    self.np_tab = if self.np_tab == NpTab::Lyrics { NpTab::Art } else { NpTab::Lyrics };
                } else {
                    ctx.request_repaint_after(Duration::from_secs_f64(t - now));
                }
            }
        }
        fit_window_to_monitor(ctx);
        // Dev hook: YTM_MINI=<secs>[,<secs>…] switches between the mini player and the
        // full window at those times (YTM_MINI=1: the mini player after a second).
        if let Some(v) = dev_var("YTM_MINI") {
            let times: Vec<f64> = v.split(',').filter_map(|t| t.parse().ok()).collect();
            let id = egui::Id::unique("dev-mini");
            let done: usize = ctx.data(|d| d.get_temp(id)).unwrap_or(0);
            if let Some(&t) = times.get(done) {
                if now >= t {
                    ctx.data_mut(|d| d.insert_temp(id, done + 1));
                    self.mini.request(done.is_multiple_of(2));
                } else {
                    ctx.request_repaint_after(Duration::from_secs_f64((t - now).min(0.2)));
                }
            }
        }
        if let Some(on) = self.mini.take_request() {
            self.set_mini(ctx, on, now);
        }
        self.mini.tick(ctx, now);
        self.tray_window(ctx, frame);
        self.sync_title(ctx);
        self.window_hidden = self.in_tray || ctx.input(|i| i.viewport().minimized == Some(true));
        // Nothing takes a video's frames now, while its decoder would go on working in bursts.
        if self.window_hidden || self.mini.busy() {
            self.drop_cover_clip(now);
        }
        // Picture in picture goes on with the video, on the way there and back included.
        if (self.window_hidden || (self.mini.busy() && !mini::video_active())) && self.video.take().is_some() {
            self.video_frame = None;
            self.glow = None;
            self.restore_art();
        }
        self.sync_remote(ctx);
        self.sync_tempo();
        self.sync_discord(ctx);
        self.sync_song_notification(ctx);
        self.sync_scrobbles();
        // Typing a URL must not send the token to each half-typed host.
        let editing = self.sync_editing.is_some_and(|pass| ctx.cumulative_pass_nr() <= pass + 1);
        if !editing {
            self.sync_server_queue(settled, now);
        }
        // Up next counts as seen only where it's actually on screen.
        let queue_seen = self.queue_shown()
            && !self.window_hidden
            && !self.mini.active()
            && !(self.fullscreen && self.video_full && self.shown_video().is_some());
        if queue_seen && self.queue.confirm_generated() && !self.buffering {
            self.prefetch_next();
        }
        if !editing {
            self.tick_sync_push(lost_focus, now);
        }
        if let Some(at) = self.sync_dirty_at {
            ctx.request_repaint_after(Duration::from_secs_f64((at + playback::SYNC_DEBOUNCE - now).max(0.1)));
        }
        self.tick_updates(ctx, now);
        let np = widgets::NowPlaying {
            song: self.playing_song(),
            // Autoplay moved on from it, say: its play button starts it again.
            source: self.queue_source.clone().filter(|_| !self.queue.plays_elsewhere()),
            playing: self.playing() || self.buffering,
        };
        ctx.data_mut(|d| d.insert_temp(widgets::NowPlaying::id(), np));
        let hold = f64::from(self.toast_hold()) + theme::secs(0.4);
        let toast_hovered = !self.window_hidden && shell::toast_hovered(ctx);
        if let Some((_, t)) = &mut self.toast {
            if *t < 0.0 {
                *t = now;
            } else if toast_hovered && now - *t > 0.25 {
                // The toast stays available while its Undo is under the pointer.
                *t = now - 0.25;
            } else if now - *t > hold {
                self.toast = None;
            }
        }
        if self.toast.is_none() {
            self.settle();
            if let Some(msg) = self.toast_after_unlike.take() {
                self.toast = Some((msg, now));
                ctx.request_repaint();
            }
        } else if self.undo.is_some() {
            // Its time runs out even with the window hidden, when nothing else draws.
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        recognize::tick(self, ctx);
        // Frame pacing: idle costs nothing. The background drifts slowly, so ~15 fps
        // reads as smooth on pages; the now-playing view and a page showing the playing
        // row's bars run at 30 fps, and the synced lyrics ask for 60 while they animate
        // (the karaoke sweep must be smooth), or the screen's rate with "Lyrics at the
        // screen's refresh rate" on. Each egui frame re-lays-out the UI, so frame rate is the main CPU cost.
        let playing = self.playing();
        if self.window_hidden {
            // In the tray or minimized: nothing to draw, only the player bookkeeping.
            if playing || self.buffering {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        } else if self.np_open && playing && !self.mini.busy() {
            pace::repaint_after(ctx, Duration::from_millis(33));
        } else if playing && widgets::equalizer_shown(ctx) {
            // The playing row's bars need a steady, full rate to read as smooth.
            pace::repaint_after(ctx, Duration::from_millis(16));
        } else if playing && self.anim_bg && !self.flat_bg && shell::pages_bg_moves(self.look()) {
            pace::repaint_after(ctx, Duration::from_millis(66));
        } else if playing || self.buffering {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }

    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.shortcuts(&ctx);
        // Full screen is now playing's: whatever closes it (L, a link to a page, the queue
        // emptied under it) leaves full screen too, or the window would stay full screen
        // with nothing in it (#239).
        if self.fullscreen && !(self.np_open && self.current().is_some()) && dev_var("YTM_FAKE_FULLSCREEN").is_none() {
            self.set_fullscreen(&ctx, false);
        }
        self.rating_settings.share_unlike_settings(&ctx, self.backend.api().epoch());
        crate::shader::set_glass_on(self.glass_on);
        let now = ctx.input(|i| i.time);
        self.sync_ratings(&ctx, now);
        recognize::popout(self, &ctx);
        // In the tray, or minimized: nothing would be seen, so nothing is drawn. eframe skips
        // a minimized window itself, but not one hidden in the tray (it can't tell on Windows
        // or X11), and would otherwise draw the whole window, background and glass included,
        // for every frame the player asks for. The player's bookkeeping is all in `logic`.
        if self.window_hidden {
            return;
        }
        watchdog::beat();
        let screen = ctx.viewport_rect();

        self.sync_look();
        let look = self.look();
        // A spring's overshoot isn't for this: it would say "covered" before it is.
        let np = theme::anim_bool_timed(&ctx, "np-open", self.np_open && self.current().is_some(), look.app.np_open_secs).min(1.0);
        // The pages keep their mode while now playing slides over them. Now playing is dark;
        // once it's most of the way up, so are the player bar and what opens over it.
        theme::set_file_theme(&ctx, self.file_theme());
        let light = self.light_pages(&ctx) && !self.fullscreen;
        let bar_light = light && np < 0.5;
        theme::set_mode(&ctx, light);
        // The mini player, or nothing but the background while the window changes size.
        let layout = self.mini.layout(&ctx);
        // Only the player bar shows the window's material once the pages are covered.
        crate::backdrop::follow(crate::backdrop::shows() && !self.mini.pill_showing(), light && (np < 1.0 || layout != mini::Layout::Full));
        #[cfg(target_os = "linux")]
        theme::sync_window_theme(&ctx, self.light_pages(&ctx));
        // The installed fonts arrived: the theme's can be loaded now. Not the first frame,
        // which is applying anyway and adds a texture loader.
        if self.chrome_applied.is_some() && theme::fonts_became_ready() {
            self.chrome_applied = Some(String::new());
        }
        // With the lyrics look or font picked by the listener, whose font may be another too.
        let chrome = format!("{}|{}|{}", look.id, self.lyric_prefs.look.as_deref().unwrap_or_default(), self.lyric_prefs.font.as_deref().unwrap_or_default());
        if self.chrome_applied.as_deref() != Some(chrome.as_str()) {
            if self.chrome_applied.is_none() {
                ctx.add_texture_loader(Arc::new(crate::images::Textures::default()));
            }
            theme::apply_chrome(&ctx, look, self.lyric_prefs.style(look), self.lyric_prefs.font.as_deref());
            self.chrome_applied = Some(chrome);
        }
        let accent = self.accent_color();
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("accent"), accent));
        // How far each album or playlist being downloaded has got, for its cover's veil.
        let progress: Arc<Vec<(String, f32)>> = Arc::new(self.download_runs.iter().filter(|r| !r.title.is_empty()).map(|r| (r.key.clone(), r.done as f32 / r.total.max(1) as f32)).collect());
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("download-progress"), progress));
        // The playlists kept downloaded, for the mark on their rows and cards.
        let kept: Arc<Vec<String>> = Arc::new(match self.logged_in {
            true => self.kept_downloaded.iter().cloned().chain(self.download_liked.then(|| lists::LIKED_MUSIC.to_owned())).collect(),
            false => Vec::new(),
        });
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("kept-downloaded"), kept));
        // The file can change with nothing else going on here.
        if self.accent_source == AccentSource::File {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
        // Before the mini player's early returns: its card's menu copies links too.
        if let Some(url) = self.share_pending.take() { ctx.copy_text(url); }
        let app_style = &look.app;
        // Once now playing has slid all the way up it hides everything but the player
        // bar, so the pages and the full-screen background under it aren't drawn.
        // ただしドラッグでシートが下がっている間は覆われていない: 追従量が
        // 残っている間は pages と background を通常どおり描き、背面が黒く
        // 塗られた状態にならないようにする。追従量は App フィールド
        // (`np_drag`) を読むだけ (更新は logic 側)。
        let covered = !self.fullscreen && np >= 1.0 && self.np_drag.follow <= 0.5;
        titlebar::set_fullscreen(&ctx, self.fullscreen);
        titlebar::set_classic(&ctx, self.classic_titlebar);
        // Mid-switch to or from the mini player, the frame stays as it is.
        titlebar::sync(&ctx, (layout != mini::Layout::Blank).then_some(layout == mini::Layout::Full));
        dev::dev_memory(&ctx, now);
        dev::dev_probe(&ctx);
        if layout == mini::Layout::Mini && mini::video_active() {
            mini::video_pip(self, ui, now);
            // Any shape: by every edge and corner, unlike the strip.
            titlebar::resize_edges(&ctx);
            shell::toast(self, &ctx, now);
            self.mini.fade_in(&ctx, now, Color32::BLACK);
            dev_screenshot(&ctx, now);
            self.autoscroll.after_frame(&ctx);
            return;
        }
        if layout == mini::Layout::Mini && mini::pill_active() {
            mini::pill(self, ui, now);
            dev_screenshot(&ctx, now);
            self.autoscroll.after_frame(&ctx);
            return;
        }
        if layout != mini::Layout::Full {
            shell::background(self, ui, screen, now);
            if layout == mini::Layout::Mini {
                mini::strip(self, ui, now);
                titlebar::resize_sides(&ctx);
                // "Sign in to like songs" and such: shown here too, not timed out unseen.
                shell::toast(self, &ctx, now);
                self.mini.fade_in(&ctx, now, shell::base_color(self));
            }
            dev_screenshot(&ctx, now);
            // The mini player's middle clicks too.
            self.autoscroll.after_frame(&ctx);
            return;
        }
        // Now playing all the way up paints over all of it, under the player bar too.
        if covered {
            // Not drawn, but now playing's own backdrop runs on the same clock.
            shell::background_clock(self, now);
        } else {
            shell::background(self, ui, screen, now);
        }
        if !self.fullscreen && !covered {
            // The top of the window, down to the search box's row: what's on it comes after.
            titlebar::drag_area(ui, egui::Rect::from_min_size(screen.min, egui::vec2(screen.width(), titlebar::HEIGHT)), "main");
        }
        let mut floating_slot = None;
        // While now playing is up or on its way, it's one sheet over the whole window, the
        // part under the player bar included. On a wide window the bar then goes on a
        // layer of its own, kept just above it, so the sheet slides up behind the bar
        // instead of over it — peeking above Now Playing is the point there. On a narrow
        // one, where Now Playing is a full-screen take rather than a bar peeked over,
        // that reads instead as a second, stuck mini player under the real one: left
        // alone, the bar stays opaque and on top the same way the tab bar (no such
        // trick) doesn't — it's simply painted over by Now Playing's own sheet, same as
        // every other narrow-window chrome once that covers the screen.
        let over_np = (!self.fullscreen && np > 0.001 && !self.shows_nav_tabs(&ctx)).then(|| {
            let bar = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("player-bar"));
            ctx.set_sublayer(layout::layer(), bar);
            bar
        });
        if !self.fullscreen {
            let pages = theme::set_mode(&ctx, bar_light);
            let floating = look.chrome.player_bar == crate::preset::PlayerBar::Floating;
            // A translucent bar (the default theme's own `bar_alpha: 0.55`) is a frosted
            // look over a page's own content on a wide window — right over the opaque
            // tab bar on a narrow one, it instead reads as a seam where the two overlap.
            let bar_alpha = if self.shows_nav_tabs(&ctx) { 1.0 } else { app_style.bar_alpha.clamp(0.0, 1.0) };
            // バーを完全透過に指定したテーマ (bar_alpha 0) では、背面がそのまま
            // 読めて seek knob やボタンが埋もれるため、テーマの表面色の高めの
            // alpha で描く。部分的な透過 (既定テーマの 0.55 等) はテーマの
            // 意図としてそのまま残す。
            let bar_alpha = if shell::ios_ui() && bar_alpha <= 0.0 { 0.88 } else { bar_alpha };
            let frame = if floating {
                let [x, y] = look.chrome.bar_margin;
                egui::Frame::new().inner_margin(egui::Margin { left: x as i8, right: x as i8, top: 0, bottom: y as i8 })
            } else {
                let fill = match look.chrome.bar_np_alpha.filter(|_| self.np_open) {
                    Some(a) => theme::shade(if shell::ios_ui() { a.max(0.88) } else { a }),
                    None => shell::bar_fill(look, bar_alpha),
                };
                let mut f = egui::Frame::new().fill(fill);
                if (app_style.bar_border || look.chrome.bar_border_alpha.is_some()) && (look.chrome.bar_np_border || !self.np_open) && !look.chrome.bar_edge_top {
                    f = f.stroke(egui::Stroke::new(1.0, theme::glass(look.chrome.bar_border_alpha.unwrap_or(0.1))));
                }
                f
            };
            if self.shows_nav_tabs(&ctx) {
                // スマートフォン表示では、player bar と tab bar を1つの bottom panel に
                // まとめ、中で明示的な矩形に上下配置する。2つの Panel を重ねて積むと、
                // safe area の扱い (egui が root Ui を content_rect に内包させる分と、
                // アプリ側が加える分の二重計算) によって、bar 同士が重なったり、
                // tab bar の塗りが画面の真の下端まで届かなかったりしたため。
                // tab bar の行は、実際に塗られる領域全体 (panel 内の矩形 + 画面の
                // 真の下端までの伸長分) の垂直中央に置く。配置は panel の子 Ui では
                // なく、その塗り領域を矩形とする独立した Area で行う (下記)。
                let egui_bottom = (screen.bottom() - ctx.content_rect().bottom()).max(0.0);
                let extra = (safe_area::insets(&ctx).bottom - egui_bottom).max(0.0);
                // 下端の余白として safe area と同量をさらに足す: panel 全体が
                // その分だけ高くなり、player bar と tab bar が持ち上がる。
                // tab bar の中身は、その余白を除いた領域を基準に置かれる
                // (`shell::bottom_tab_bar`)。
                let tabs_h = shell::NAV_TABS_H + extra + safe_area::insets(&ctx).bottom;
                egui::Panel::bottom("chrome").resizable(false)
                    .exact_size(self.player_bar_height(&ctx) + tabs_h)
                    .frame(egui::Frame::new())
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        if bar_light != light {
                            ui.style_mut().visuals = ctx.global_style().visuals.clone();
                        }
                        let full_r = ui.max_rect();
                        let tabs_r = egui::Rect::from_min_max(egui::pos2(full_r.left(), full_r.bottom() - tabs_h), full_r.max);
                        let player_r = egui::Rect::from_min_max(full_r.min, egui::pos2(full_r.right(), tabs_r.top()));
                        // tab bar の塗りは panel の下端まで。egui が safe area 分を
                        // 差し引いている場合は、画面の真の下端まで塗りを伸ばす。
                        ui.painter().rect_filled(tabs_r, 0.0, theme::panel(1.0));
                        if egui_bottom > 0.5 {
                            let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Background, egui::Id::unique("nav-tabs-fill"))).with_clip_rect(egui::Rect::EVERYTHING);
                            p.rect_filled(egui::Rect::from_min_max(egui::pos2(tabs_r.left(), tabs_r.bottom()), egui::pos2(tabs_r.right(), screen.bottom())), 0.0, theme::panel(1.0));
                        }
                        if floating {
                            // Drawn over the page once that's down, for it to frost.
                            // 角丸の浮いたバーが画面の左右端や tab bar に接しないよう、
                            // テーマの bar_margin を左右と下に適用する (広い window では
                            // Panel の frame が同じ余白を付けている)。slot の高さには
                            // 下余白が既に含まれている (player_bar_height)。seek knob の
                            // 位置はバーの矩形から導かれるため、この余白に自動で整合する。
                            let [mx, my] = look.chrome.bar_margin;
                            floating_slot = Some(egui::Rect::from_min_max(
                                egui::pos2(player_r.left() + mx, player_r.top()),
                                egui::pos2(player_r.right() - mx, player_r.bottom() - my),
                            ));
                        } else {
                            let mut bar = ui.new_child(egui::UiBuilder::new().max_rect(player_r));
                            // player bar の背景は不透明に塗る: frame の塗りだけに頼ると、
                            // 背後の tab bar のアイコン等が透けて見える場合があるため、
                            // 先に bar 自身の色 (alpha 1.0) で矩形を埋めてから frame を重ねる。
                            bar.painter().rect_filled(player_r, 0.0, shell::bar_fill(look, 1.0));
                            bar.painter().add(frame.paint(player_r));
                            shell::player_bar(self, &mut bar, now);
                        }
                        // tab bar の中身は、panel の子 Ui ではなく、実際に塗られて
                        // いる領域 (panel 内の矩形 + 画面の真の下端までの伸長分) を
                        // そのまま矩形とする独立した Area で描く。panel の子 Ui は
                        // panel の矩形の範囲でしか配置できず、画面下端までの余白
                        // 全体を基準にした中央寄せが効かなかったため。行の位置は
                        // この塗り領域を基準に決める (`shell::bottom_tab_bar`)。
                        let painted = egui::Rect::from_min_max(tabs_r.min, egui::pos2(tabs_r.right(), screen.bottom()));
                        egui::Area::new(egui::Id::unique("nav-tabs")).order(egui::Order::Background).fixed_pos(painted.min).constrain(false).show(&ctx, |ui| {
                            ui.set_clip_rect(painted);
                            shell::bottom_tab_bar(self, ui, painted);
                        });
                    });
            } else {
                egui::Panel::bottom("player").resizable(false)
                    .exact_size(self.player_bar_height(&ctx))
                    // Over now playing its fill goes on the bar's own layer, with the rest of it.
                    .frame(if over_np.is_some() && !floating { egui::Frame::new() } else { frame })
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        if bar_light != light {
                            ui.style_mut().visuals = ctx.global_style().visuals.clone();
                        }
                        if floating {
                            // Drawn over the page once that's down, for it to frost.
                            floating_slot = Some(ui.max_rect());
                            return;
                        }
                        match over_np {
                            Some(layer) => {
                                let r = ui.max_rect();
                                let mut bar = ui.new_child(egui::UiBuilder::new().layer_id(layer).max_rect(r));
                                bar.painter().add(frame.paint(r));
                                bar_layer_state(&ctx, layer, r);
                                shell::player_bar(self, &mut bar, now)
                            }
                            None => shell::player_bar(self, ui, now),
                        }
                    });
            }
            theme::set_mode(&ctx, pages);
        }
        self.queue_float = None;
        if self.fullscreen || covered {
            shell::sidebar_resize_settle(self, &ctx);
        }
        if !self.fullscreen && !covered {
            use crate::preset::SidebarStyle;
            // On a narrow window there's no fixed sidebar column at all: navigation is
            // the bottom tab bar (`shows_nav_tabs`) instead, and a finger near the left
            // edge goes back a page rather than opening a drawer.
            let narrow = shell::sidebar_narrow(&ctx);
            if narrow {
                edge_swipe::back(self, &ctx, screen);
            }
            let side_alpha = app_style.sidebar_alpha.clamp(0.0, 1.0);
            // Clear over the top of a page, filling in as it scrolls.
            let side_alpha = if app_style.nav_item.scroll_fill { side_alpha * (self.page_scrolled / 40.0).clamp(0.0, 1.0) } else { side_alpha };
            // The logo's row is 32 points tall.
            // On macOS it starts below the traffic lights, which have the top row to themselves.
            let below = titlebar::below_lights(&ctx) as i8;
            let safe = safe_area::insets(&ctx);
            // On iOS, the drawer this becomes on a narrow window (below) keeps its own
            // clear of the notch and the home indicator; so does the fixed column.
            let safe_top_i8 = safe.top.clamp(0.0, 100.0) as i8;
            let safe_bottom_i8 = safe.bottom.clamp(0.0, 100.0) as i8;
            let side_margin = egui::Margin {
                left: 14,
                right: 14,
                top: titlebar::top_margin(16, 32.0).saturating_add(below).saturating_add(safe_top_i8),
                bottom: 16_i8.saturating_add(safe_bottom_i8),
            };
            let border = egui::Stroke::new(if app_style.sidebar_border > 0.0 { 1.0 } else { 0.0 }, theme::glass(app_style.sidebar_border));
            // glass の sidebar を完全透過 (alpha 0) に指定したテーマでは、背面に
            // ナビのラベルがそのまま重なって読めなくなるため、テーマの表面色の
            // 高めの alpha で描く (部分的な透過はテーマの意図として残す)。
            let side_fill_alpha = if shell::ios_ui() && side_alpha <= 0.0 { 0.88 } else { side_alpha };
            let side_frame = match app_style.sidebar {
                SidebarStyle::Glass => egui::Frame::new().fill(theme::panel(side_fill_alpha)).inner_margin(side_margin),
                SidebarStyle::Transparent => egui::Frame::new().inner_margin(side_margin),
                SidebarStyle::Solid => egui::Frame::new().fill(look.solid()).stroke(border).inner_margin(side_margin),
                SidebarStyle::Floating => egui::Frame::new()
                    .fill(theme::panel(side_alpha.max(0.3)))
                    .stroke(egui::Stroke::new(1.0, theme::glass_panel(0.08)))
                    .corner_radius(egui::CornerRadius::same(theme::panel_radius().max(12)))
                    .outer_margin(egui::Margin {
                        left: 10,
                        right: 4,
                        top: 10_i8.saturating_add(below).saturating_add(safe_top_i8),
                        bottom: 10_i8.saturating_add(safe_bottom_i8),
                    })
                    .inner_margin(egui::Margin::symmetric(12, 14)),
            };
            // As wide as it's drawn: the rail's width once collapsed. Shut while the
            // sidebar is a drawer instead: the page takes the room it would have.
            let side_w = if narrow {
                shell::sidebar_resize_settle(self, &ctx);
                0.0
            } else {
                let full_side = shell::sidebar_w(self, &ctx);
                let side_w = full_side - (full_side - shell::rail_w(self)) * shell::sidebar_collapse(self, &ctx);
                let side = egui::Panel::left("nav").resizable(false)
                    .exact_size(side_w)
                    .frame(side_frame)
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        if let (Some([a, px]), Some(bg)) = (app_style.nav_item.cover_tint.filter(|_| !light && !self.flat_bg), self.bg.as_ref()) {
                            // The cover's blur showing through the top of the sidebar, fading out.
                            let r = ui.max_rect().expand2(egui::vec2(14.0, 0.0));
                            let band = egui::Rect::from_min_size(egui::pos2(r.left(), screen.top()), egui::vec2(r.width(), px));
                            let b = &look.background;
                            bg.paint(&ui.painter().with_clip_rect(band), screen, crate::shader::Params { time: 0.0, blend: 1.0, intensity: 0.0, saturation: b.saturation, dim: a, scale: b.scale, contrast: 1.0, dither: b.dither, rotate: 0.0, alpha: 1.0 });
                            shell::vgradient(ui.painter(), band, Color32::TRANSPARENT, shell::base_color(self));
                        }
                        if shell::ios_ui()
                            && side_alpha <= 0.0
                            && matches!(app_style.sidebar, SidebarStyle::Glass)
                            && let Some(g) = look.app.glass.top_bar.filter(|_| crate::shader::glass_ready() && !theme::light())
                        {
                            // 完全透過だった sidebar の背面を、テーマの glass でぼかす。
                            // frame 側の塗り (panel(0.88)) は、frost が使えない場合の受け皿。
                            let r = ui.max_rect().expand2(egui::vec2(14.0, 16.0));
                            crate::shader::frost(ui.painter(), r, crate::shader::Frost { look: g, radius: 0.0, opacity: 1.0, fade: 0.0 });
                        }
                        shell::sidebar(self, ui)
                    });
                // Once it's all the way open, and Now Playing isn't over it: its edge drags.
                if shell::sidebar_collapse(self, &ctx) < 0.01 && !shell::is_rail(self) && (np == 0.0 || shell::sidebar_resizing(&ctx)) {
                    shell::sidebar_resize_handle(self, &ctx, side.response.rect - side_frame.outer_margin);
                } else {
                    shell::sidebar_resize_settle(self, &ctx);
                }
                side_w
            };
            let q = theme::anim_bool(&ctx, "queue-drawer", self.queue_open && !self.np_open, 0.25).min(1.0);
            if q > 0.01 && screen.width() < 1000.0 {
                // No room to give it without crushing the page: it floats over that instead,
                // no wider than its default, since it has no edge to drag narrower here.
                let w = shell::queue_w(self, (screen.width() - 40.0).min(shell::QUEUE_W.1));
                let r = egui::Rect::from_min_size(egui::pos2(screen.right() - w * q, screen.top()), egui::vec2(w, screen.height() - self.bar_height(&ctx)));
                self.queue_float = Some(r);
                egui::Area::new(queue_float_layer().id).order(egui::Order::Middle).fixed_pos(r.min).constrain(false).show(&ctx, |ui| {
                    ui.set_clip_rect(r);
                    ui.allocate_rect(r, egui::Sense::click_and_drag());
                    ui.painter().rect_filled(r, 0.0, theme::panel(0.94));
                    // Its top is still the window's top: the window moves by it, around the heading.
                    titlebar::drag_area(ui, egui::Rect::from_min_size(r.min, egui::vec2(r.width(), titlebar::HEIGHT)), "queue-float");
                    let inner_rect = egui::Rect::from_min_max(egui::pos2(r.left() + 14.0, r.top() + 16.0 + safe.top), egui::pos2(r.right() - 14.0, r.bottom() - 16.0));
                    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
                    inner.set_clip_rect(r);
                    shell::queue_drawer(self, &mut inner);
                });
            } else if q > 0.01 {
                // As wide as it was dragged, leaving the page room beside it.
                let room = screen.width() - side_w - shell::QUEUE_PAGE_MIN;
                let w = shell::queue_w(self, room);
                let panel = egui::Panel::right("queue").resizable(false)
                    .exact_size(w * q)
                    .frame(egui::Frame::new().fill(theme::panel(0.42)).inner_margin(egui::Margin {
                        left: 14,
                        right: 14,
                        top: 16_i8.saturating_add(safe_top_i8),
                        bottom: 16,
                    }))
                    .show_separator_line(false)
                    .show(ui, |ui| shell::queue_drawer(self, ui));
                // Once it's all the way out: the left edge drags.
                if q >= 1.0 {
                    shell::queue_resize_handle(self, &ctx, panel.response.rect, room);
                }
            }
            let sheet = app_style.sheet.map_or((Color32::TRANSPARENT, 0), |[a, r]| (theme::glass(a), r as u8));
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(sheet.0).corner_radius(egui::CornerRadius { nw: sheet.1, ne: 0, sw: 0, se: 0 }).inner_margin(egui::Margin {
                    left: if narrow { 16 } else { 28 },
                    right: 0,
                    top: titlebar::top_margin(14, 42.0).saturating_add(safe_top_i8),
                    bottom: 0,
                }))
                .show(ui, |ui| {
                    let glass = crate::shader::glass_ready() && !light;
                    let under_top = glass && app_style.glass.top_bar.is_some();
                    let under_bar = glass && app_style.glass.bar.is_some() && floating_slot.is_some();
                    // The page is one place in either arrangement, so where it's scrolled to (and
                    // the rest of what it remembers) stays when a theme switches between them.
                    let page_id = egui::Id::unique("main-page");
                    if !under_top && !under_bar {
                        self.page_insets = [0.0, 0.0];
                        shell::top_bar(self, ui);
                        ui.add_space(6.0);
                        if shell::ios_ui() {
                            self.stamp_page_change(now);
                        }
                        ui.scope_builder(egui::UiBuilder::new().scope_id(page_id), |ui| pages::page(self, ui, now));
                        return;
                    }
                    // The page first, running under the glass, then what's over it.
                    let panel = ui.max_rect();
                    let row_h = app_style.search_look.height.max(42.0) + 6.0;
                    let top = if under_top { screen.top() + safe.top } else { panel.top() + row_h };
                    let bottom = if under_bar { screen.bottom() - safe.bottom } else { panel.bottom() };
                    let page_rect = egui::Rect::from_min_max(egui::pos2(panel.left(), top), egui::pos2(panel.right(), bottom));
                    self.page_insets = [if under_top { panel.top() + row_h - screen.top() } else { 0.0 }, if under_bar { self.bar_height(ui.ctx()) } else { 0.0 }];
                    let mut page_ui = ui.new_child(egui::UiBuilder::new().scope_id(page_id).max_rect(page_rect));
                    page_ui.set_clip_rect(page_rect);
                    if shell::ios_ui() {
                        self.stamp_page_change(now);
                    }
                    pages::page(self, &mut page_ui, now);
                    if under_top {
                        // Dragging the window still works over what's scrolled up there.
                        titlebar::drag_area(ui, egui::Rect::from_min_size(screen.min, egui::vec2(screen.width(), titlebar::HEIGHT)), "main-over");
                    }
                    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(panel));
                    row.set_clip_rect(egui::Rect::from_min_max(screen.min, panel.max));
                    shell::top_bar(self, &mut row);
                });
        }
        if let Some(r) = floating_slot {
            let mut builder = egui::UiBuilder::new().max_rect(r);
            if let Some(layer) = over_np {
                builder = builder.layer_id(layer);
                bar_layer_state(&ctx, layer, shell::floating_rect(self.look(), r));
            }
            let mut bar = ui.new_child(builder);
            bar.set_clip_rect(screen);
            let pages = theme::set_mode(&ctx, bar_light);
            if bar_light != light {
                bar.style_mut().visuals = ctx.global_style().visuals.clone();
            }
            shell::floating_bar(self, &mut bar, r, now);
            theme::set_mode(&ctx, pages);
        }
        // デスクトップの Settings は pages の上の sheet。下の player bar は届く範囲に残る。
        // Now playing がその上に開くと sheet は閉じる。iOS は通常の page (`Page::Settings`)
        // として pages 側で描かれる。
        if settings_as_sheet() {
            if self.np_open {
                self.settings_open = false;
            }
            let under_bar = if self.fullscreen { 0.0 } else { self.bar_height(&ctx) };
            pages::settings_sheet(self, &ctx, screen.with_max_y(screen.bottom() - under_bar));
        }
        if np > 0.001 {
            theme::set_mode(&ctx, false);
            layout::overlay(self, &ctx, now);
        } else {
            // 閉じ切った状態では overlay は呼ばれない。ドラッグで閉じた際に
            // 解放位置へ保持した追従量は、ここで初期化して保持を解く。
            self.np_drag.reset();
            self.drawer_drag.reset();
            if self.cover_clip.is_some() || self.video.is_some() {
                // Now playing's closed, and its own cleanup only runs while it's drawn.
                self.drop_cover_clip(now);
                self.video = None;
                self.video_frame = None;
                self.glow = None;
                self.restore_art();
            }
        }
        theme::set_mode(&ctx, bar_light);
        self.draw_dialog(&ctx);
        palette::show(self, &ctx);
        hotkeys::capture_dialog(self, &ctx);
        notes::card(self, &ctx);
        notes::dialog(self, &ctx);
        shell::suggestions(self, &ctx);
        recognize::inline(self, &ctx);
        shell::toast(self, &ctx, now);

        // Full screen may have come or gone this frame, and the buttons go with it.
        titlebar::set_fullscreen(&ctx, self.fullscreen);
        titlebar::window_buttons(&ctx);
        titlebar::resize_edges(&ctx);
        // Back from the mini player.
        self.mini.fade_in(&ctx, now, shell::base_color(self));

        if dev_var("YTM_THEME_TOUR").is_some() {
            self.theme_tour(&ctx, now);
        } else {
            dev_screenshot(&ctx, now);
        }
        // The iOS touch-offset probe, over everything else it's about.
        dev::touch_probe(&ctx);
        // Whether anything took the autoscroll's nudge, and its marker over everything.
        self.autoscroll.after_frame(&ctx);
        // Next frame's root starts from the pages' mode.
        theme::set_mode(&ctx, light);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.zoom = ctx.zoom_factor();
        dev::dev_script(ctx, raw);
        // YTM_SIMULATE_IOS 時はマウスを touch としても届ける (dev::simulate_ios_touch を参照)。
        // note_pointer より前に行い、指判定にも touch として伝わるようにする。
        dev::simulate_ios_touch(ctx, raw);
        row_drag::note_pointer(ctx, &raw.events);
        // Dev hook: YTM_LOG_WHEEL=1 logs the wheel events the window sends.
        if dev_var("YTM_LOG_WHEEL").is_some() {
            for e in raw.events.iter().filter(|e| matches!(e, egui::Event::MouseWheel { .. })) {
                log::info!("wheel t={:.3} {e:?}", raw.time.unwrap_or(0.0));
            }
        }
        // Ahead of smooth scrolling: the wheel over a seek bar seeks rather than scrolls.
        // Not while autoscroll is on, which drops the wheel.
        if !self.autoscroll.active() {
            self.seek_by_wheel(ctx, &mut raw.events, raw.time.unwrap_or(0.0));
        }
        let viewport_h = raw.screen_rect.map_or(800.0, |r| r.height());
        self.wheel.smooth = self.smooth_scroll;
        if self.wheel.filter(&mut raw.events, raw.time.unwrap_or(0.0), raw.predicted_dt, viewport_h) {
            ctx.request_repaint();
        }
        // After the wheel's glide, whose moves it leaves alone; its own go straight to egui.
        self.autoscroll.smooth = self.smooth_scroll;
        if self.autoscroll.filter(&mut raw.events, raw.time, raw.predicted_dt) {
            ctx.request_repaint();
        }
        // A wheel turned meanwhile is dropped, and doesn't glide on once it's over.
        if self.autoscroll.active() {
            self.wheel.stop();
        }
        self.autoscroll.tell(ctx);
        frame_pace(raw, std::mem::take(&mut self.full_rate_frame));
    }

    /// egui's memory is ~200 KB of scroll offsets and text cursors, written every 30 s
    /// and parsed at every launch. Nothing needs it back but the zoom, saved in `save`.
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        // Where eframe reads it back from, before it sizes the window: the saved size is
        // in points at this zoom. Everything else in egui's memory starts fresh.
        storage.set_string("egui", format!("(options:(zoom_factor:{:?}))", self.zoom));
        if std::env::var_os("YTM_MUTE").is_none() {
            storage.set_string("volume", self.audio.own_volume().to_string());
        }
        let repeat = match self.queue.repeat {
            Repeat::Off => "off",
            Repeat::All => "all",
            Repeat::One => "one",
        };
        storage.set_string("repeat", repeat.into());
        let b = |v: bool| if v { "1" } else { "0" }.to_owned();
        storage.set_string("autoplay", b(self.autoplay));
        storage.set_string("pick_up_queue", b(self.pick_up_queue));
        storage.set_string("share_playback", b(self.share_playback));
        storage.set_string("sync_url", self.sync_url.clone());
        storage.set_string("sync_token", self.sync_token.clone());
        storage.set_string("sync_device_id", self.sync_device_id.clone());
        storage.set_string("smart_shuffle", b(self.smart_shuffle));
        storage.set_string("jam_name", self.jam.name.clone());
        storage.set_string("jam_share", serde_json::to_string(&self.jam_share).unwrap_or_default());
        let cache = self.logged_in.then(|| AccountCache {
            name: self.account_name.clone(),
            avatar: self.account_avatar.clone(),
            playlists: self.library.as_ref().map(|l| l.playlists.clone()).or_else(|| self.sidebar_cache.clone()).unwrap_or_default(),
        });
        storage.set_string("account_cache", cache.and_then(|c| serde_json::to_string(&c).ok()).unwrap_or_default());
        storage.set_string("normalize", self.normalize.key().to_owned());
        storage.set_string("log_volume", b(self.log_volume));
        storage.set_string("pause_fade", b(self.pause_fade));
        storage.set_string("skip_silence", b(self.skip_silence));
        storage.set_string("keep_screen_on", b(self.keep_screen_on));
        storage.set_string("high_quality", b(self.high_quality));
        storage.set_string("backup_stream", b(self.backup_stream));
        storage.set_string("local_network", b(self.local_network));
        storage.set_string("play_songs", b(self.play_songs));
        storage.set_string("show_video", b(self.show_video));
        storage.set_string("video_quality", self.video_quality.to_string());
        storage.set_string("video_fill", b(self.video_fill));
        storage.set_string("ambient_light", b(self.ambient_light));
        storage.set_string("animated_covers", b(self.animated_covers));
        storage.set_string("hide_search_videos", b(self.hide_search_videos));
        storage.set_string("hide_explicit", b(self.hide_explicit));
        self.rating_settings.save(storage);
        storage.set_string("list_sorts", serde_json::to_string(&self.find.sorts).unwrap_or_default());
        storage.set_string("pinned_playlists", serde_json::to_string(&self.pinned).unwrap_or_default());
        storage.set_string("podcasts", b(self.show_podcasts));
        storage.set_string("comments", b(self.show_comments));
        storage.set_string("restricted_mode", b(self.restricted_mode));
        storage.set_string("content_language", self.locale.hl.to_owned());
        storage.set_string("content_country", self.locale.gl.to_owned());
        let folder = crate::downloads::folder();
        storage.set_string("download_dir", if folder == crate::downloads::default_folder() { String::new() } else { folder.display().to_string() });
        storage.set_string("download_folder_per_list", b(crate::downloads::per_list()));
        storage.set_string("download_lyrics", crate::downloads::file_lyrics().key().to_owned());
        storage.set_string("download_format", crate::downloads::format().key().to_owned());
        storage.set_string("download_opus_only", b(crate::downloads::opus_only()));
        storage.set_string("output_device", self.destination.key());
        storage.set_string("output_device_name", self.destination_name.clone());
        storage.set_string("language", self.language.clone().unwrap_or_default());
        storage.set_string("auto_update", b(self.auto_update));
        storage.set_string("update_channel", if self.update_nightly { "nightly" } else { "stable" }.to_owned());
        // eframe has just saved the window's geometry. Minimized or in the tray that's
        // 0×0 at -32000, which would reopen as a speck: keep the last real one instead.
        if self.window_hidden {
            if let Some(w) = &self.good_window {
                storage.set_string("window", w.clone());
            }
        } else {
            self.good_window = storage.get_string("window");
        }
        // In the mini player, the full window's place is the one to reopen at.
        self.mini.save(storage);
        if let Some(w) = self.mini.full_window() {
            storage.set_string("window", w.clone());
            self.good_window = Some(w);
        }
        storage.set_string("close_to_tray", b(self.close_to_tray));
        storage.set_string("autostart", self.autostart.key().to_owned());
        storage.set_string("tray_click_plays", b(self.tray_click_plays));
        storage.set_string("mini_x11", b(self.mini_x11));
        storage.set_string("song_notifications", b(self.song_notifications));
        let start = START_PAGES.iter().find(|(.., p)| *p == self.start_page).map_or("home", |(k, ..)| k);
        storage.set_string("start_page", start.to_owned());
        storage.set_string("sidebar_collapsed", b(self.sidebar_collapsed));
        // Pretend versions (dev hook) mustn't decide the real "what's new".
        if std::env::var_os("YTM_UPDATE_AS").is_none() {
            storage.set_string("last_version", crate::update::current_version());
        }
        if let Some(v) = &self.update_seen {
            storage.set_string("update_seen", v.clone());
        }
        storage.set_string("discord_enabled", b(self.discord_enabled));
        storage.set_string("discord", serde_json::to_string(&self.discord_prefs).unwrap_or_default());
        storage.set_string("remote_enabled", b(self.remote_enabled));
        storage.set_string("default_theme", b(false));
        if dev_var("YTM_APPEARANCE").is_none() {
            storage.set_string("appearance", self.appearance.key().to_owned());
            storage.set_string("custom_accent", self.accent_source.key());
        }
        if std::env::var_os("YTM_THEME").is_none() {
            storage.set_string("theme", self.theme_id.clone());
        }
        if dev_var("YTM_FONT").is_none() {
            storage.set_string("font", theme::font_choice());
        }
        storage.set_string("accent_controls", b(self.accent_controls));
        storage.set_string("anim_bg", b(self.anim_bg));
        storage.set_string("queue_width", format!("{:.0}", self.queue_w));
        storage.set_string("bg_speed", format!("{:.2}", self.bg_speed));
        storage.set_string("bg_brightness", format!("{:.2}", self.bg_brightness));
        storage.set_string("anim_speed", shell::save_anim_speed(self.anim_speed));
        storage.set_string("flat_bg", b(self.flat_bg));
        if let Some(c) = self.flat_color {
            storage.set_string("flat_color", format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b()));
        }
        storage.set_string("glass_on", b(self.glass_on));
        storage.set_string("classic_titlebar", b(self.classic_titlebar));
        storage.set_string("reactive_bg", b(self.reactive_bg));
        storage.set_string("visualizer", b(self.visualizer));
        storage.set_string("visualizer_bars", self.visualizer_bars.to_string());
        storage.set_string("dim_bright", b(self.dim_bright));
        storage.set_string("smooth_scroll", b(self.smooth_scroll));
        storage.set_string("seek_knob_always", b(self.seek_knob_always));
        storage.set_string("centered_search_bar", b(self.centered_search_bar));
        storage.set_string("time_left", b(self.time_left));
        storage.set_string("sponsorblock", b(self.sponsorblock));
        storage.set_string("download_liked", b(self.download_liked));
        storage.set_string("kept_downloaded", serde_json::to_string(&self.kept_downloaded).unwrap_or_default());
        storage.set_string("gapless", b(self.gapless));
        storage.set_string("crossfade", b(self.crossfade));
        storage.set_string("crossfade_secs", self.crossfade_secs.to_string());
        storage.set_string("crossfade_skips", b(self.crossfade_skips));
        storage.set_string("eq", b(self.eq_on));
        storage.set_string("eq_gains", self.eq_gains.map(|g| g.to_string()).join(","));
        storage.set_string("eq_no_clip", b(self.eq_no_clip));
        storage.set_string("crossfeed", self.stereo.crossfeed.key().to_owned());
        storage.set_string("mono", b(self.stereo.mono));
        storage.set_string("balance", self.stereo.balance.to_string());
        storage.set_string("tempo", b(self.tempo_on));
        storage.set_string("keep_pitch", b(self.keep_pitch));
        storage.set_string("reverb_room", self.reverb_room.key().to_owned());
        storage.set_string("show_roman", b(self.show_roman));
        storage.set_string("show_trans", b(self.show_trans));
        storage.set_string("quick_lyric_scroll", b(self.quick_lyric_scroll));
        storage.set_string("lyrics_full_rate", b(self.lyrics_full_rate));
        // Background test runs mustn't change the listener's sources or per-song picks.
        if std::env::var_os("YTM_BACKGROUND").is_none() || std::env::var_os("YTM_SAVE_SESSION").is_some() {
            self.lyric_prefs.save(storage);
        }
        storage.set_string("np_art", b(self.np_tab == NpTab::Art));
        // Background test runs leave the user's real "last song" alone unless asked, and
        // where long tracks were left.
        let test_run = std::env::var_os("YTM_BACKGROUND").is_some() && std::env::var_os("YTM_SAVE_SESSION").is_none();
        if let Some(s) = self.session_json().filter(|_| !test_run) {
            storage.set_string(SESSION_KEY, s);
        }
        if !test_run {
            self.note_where_left();
            storage.set_string("resume_points", serde_json::to_string(&self.resume).unwrap_or_default());
        }
    }

    /// iOS has no `glow`, so `eframe::App::on_exit` takes no context there at all.
    #[cfg(target_os = "ios")]
    fn on_exit(&mut self) {
        self.settle_now();
        self.on_exit_common();
    }

    #[cfg(not(target_os = "ios"))]
    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.settle_now();
        if let (Some(bg), Some(gl)) = (&self.bg, gl) {
            bg.destroy(gl);
            crate::shader::destroy_glass(gl);
        }
        self.on_exit_common();
    }
}

impl App {
    /// The part of shutdown that isn't tied to the GL context.
    fn on_exit_common(&mut self) {
        // A downloaded update installs as the app closes (and relaunches it when the
        // user asked to restart).
        let update_ready = self.updater.as_ref().is_some_and(|u| matches!(u.state(), crate::update::State::Ready { .. }));
        if let Some(u) = &self.updater
            && (self.restart_for_update || self.auto_update || (self.restart_app && update_ready))
        {
            u.install(self.restart_for_update || self.restart_app);
        }
        if self.restart_app && !update_ready {
            relaunch();
        }
    }
}

const SESSION_KEY: &str = "session";

/// The heights offered for music videos. Decoding is on the CPU: 720p is easy, 1080p takes
/// about three times as much.
const VIDEO_QUALITIES: [u32; 4] = [1080, 720, 480, 360];

/// The pointer moving wakes a frame per event, up to the monitor's rate, and each of those
/// asks for more: frames wait for 60 fps unless the listener is doing something that wants
/// every frame (clicking, typing, scrolling, moving or resizing the window), or the lyrics
/// run at the screen's rate.
fn frame_pace(raw: &egui::RawInput, full_rate: bool) {
    use egui::Event as E;
    struct State {
        last: Option<std::time::Instant>,
        geometry: Option<(Option<egui::Rect>, Option<egui::Rect>)>,
    }
    static STATE: std::sync::Mutex<State> = std::sync::Mutex::new(State { last: None, geometry: None });
    let mut state = STATE.lock().unwrap();
    let geometry = (raw.screen_rect, raw.viewport().outer_rect);
    let geometry_changed = state.geometry.replace(geometry).is_some_and(|g| g != geometry);
    let acting = full_rate
        || geometry_changed
        || mini::moving()
        || raw.events.iter().any(|e| matches!(e, E::PointerButton { .. } | E::MouseWheel { .. } | E::Key { .. } | E::Text(_) | E::Ime(_) | E::Zoom(_) | E::Touch { .. }));
    if !acting && let Some(wait) = state.last.and_then(|l| Duration::from_millis(16).checked_sub(l.elapsed())) {
        std::thread::sleep(wait);
    }
    state.last = Some(std::time::Instant::now());
}

/// Start this exe again once this process has saved and exited.
fn relaunch() {
    let Ok(exe) = std::env::current_exe() else { return };
    log::info!("restarting");
    crate::update::start_after_exit(&exe);
}

/// The last unfiltered Home feed, shown at launch until the new one arrives.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct HomeCache {
    pub logged_in: bool,
    /// The Song info language and country it came in (older caches: English, US).
    #[serde(default = "english")]
    pub hl: String,
    #[serde(default = "us")]
    pub gl: String,
    pub chips: Vec<crate::model::Chip>,
    pub shelves: Vec<crate::model::Shelf>,
}

fn english() -> String {
    crate::locale::ENGLISH.hl.to_owned()
}

fn us() -> String {
    crate::locale::ENGLISH.gl.to_owned()
}

impl HomeCache {
    /// Writes it (`None` removes it) off the UI thread. A write started later always wins,
    /// and a half-written file is never left behind.
    pub(super) fn store(dir: &std::path::Path, cache: Option<Self>) {
        static STARTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        static WRITTEN: std::sync::Mutex<u64> = std::sync::Mutex::new(0);
        let n = STARTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let path = dir.join(HOME_CACHE);
        std::thread::spawn(move || {
            let mut written = WRITTEN.lock().unwrap_or_else(|e| e.into_inner());
            if *written > n {
                return;
            }
            *written = n;
            match cache.and_then(|c| serde_json::to_vec(&c).ok()) {
                Some(json) => {
                    let tmp = path.with_extension("json.tmp");
                    let _ = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &path));
                }
                None => {
                    let _ = std::fs::remove_file(&path);
                }
            }
        });
    }
}

const HOME_CACHE: &str = "home.json";

/// What the sidebar and the account button show, kept for the next launch.
#[derive(serde::Serialize, serde::Deserialize)]
struct AccountCache {
    name: Option<String>,
    avatar: Option<String>,
    playlists: Vec<Card>,
}

/// What's saved between launches so the player picks up where it left off.
#[derive(serde::Serialize, serde::Deserialize)]
struct Session {
    queue: Vec<Track>,
    index: usize,
    position_ms: u64,
    duration_ms: u64,
    #[serde(default)]
    listened_at: u64,
    /// The song version that was playing for the current music video (or the music video
    /// for the current song): the position is its.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    playing_as: Option<Track>,
    /// Shuffled: the order to go back to, so shuffle is still on after a restart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unshuffled: Option<Vec<String>>,
    /// Shuffled: the songs Smart shuffle mixed in, which shuffle going off takes out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mixed: Vec<String>,
    /// アプリが自動で生成した曲 (autoplay の radio、Smart shuffle)。確定した
    /// queue ではないため、共有の対象にもならない (`Queue::is_generated`)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    generated: Vec<String>,
}

/// When the sleep timer pauses: at a moment (the audio thread pauses then, see
/// `AudioCmd::SleepAt`), or once the song playing ends, holding the next one at its start.
#[derive(Clone, Copy, PartialEq)]
enum Sleep {
    At(std::time::Instant),
    SongEnd,
}

/// The song version playing in place of the music video `listed`, in play `generation`;
/// or the music video playing in place of the song `listed`, picked on its switch.
struct PlayingAs {
    generation: u64,
    listed: String,
    song: Track,
}

/// The next track staged into the audio engine for gapless handoff behind `after`.
struct StagedNext {
    after: u64,
    generation: u64,
    repeat_one: bool,
    want_song: bool,
    track: Track,
    song: Option<Track>,
}

/// A restored window size can exceed the monitor (e.g. saved after maximizing),
/// leaving the player bar partly off-screen. Once at startup, maximize instead.
fn fit_window_to_monitor(ctx: &egui::Context) {
    if cfg!(target_os = "ios") {
        return;
    }
    let done = egui::Id::unique("fit-window-checked");
    if ctx.data(|d| d.get_temp::<bool>(done).unwrap_or(false)) {
        return;
    }
    if std::env::var_os("YTM_BACKGROUND").is_some() {
        // eframe re-applies the saved (often maximized) window state regardless of the
        // builder, so push the test window off-screen here, before it's ever shown.
        ctx.data_mut(|d| d.insert_temp(done, true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(-4000.0, 0.0)));
        // YTM_SIZE=WxH tests other window sizes (e.g. the narrow layout).
        let size = std::env::var("YTM_SIZE").ok().and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some(egui::vec2(w.parse().ok()?, h.parse().ok()?))
        });
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size.unwrap_or(egui::vec2(1920.0, 1057.0))));
        return;
    }
    let (outer, monitor, maximized) = ctx.input(|i| (i.viewport().outer_rect, i.viewport().monitor_size, i.viewport().maximized));
    let (Some(outer), Some(monitor)) = (outer, monitor) else { return };
    ctx.data_mut(|d| d.insert_temp(done, true));
    // A saved size below the minimum (closed while minimized saves a tiny one, which
    // eframe restores as-is) would open a window too small to see: start over centred.
    // `YTM_SIMULATE_IOS`'s phone-sized window (see `lib.rs`) is below the desktop
    // `MIN_SIZE`/`DEFAULT_SIZE` on purpose — this ran right after launch and silently
    // reset it back to desktop size on the very first frame without this check.
    let (min, default) = if dev::simulate_ios_landscape() {
        (egui::vec2(480.0, 320.0), egui::vec2(844.0, 390.0))
    } else if dev::simulate_ios() {
        (egui::vec2(320.0, 480.0), egui::vec2(390.0, 844.0))
    } else {
        (egui::Vec2::from(crate::MIN_SIZE), egui::Vec2::from(crate::DEFAULT_SIZE))
    };
    if maximized != Some(true) && (outer.width() < min.x || outer.height() < min.y) {
        let size = default.min(monitor * 0.9).max(min);
        log::info!("window {outer:?} is below the minimum size; resetting to {size:?}");
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(((monitor - size) / 2.0).max(egui::Vec2::ZERO).to_pos2()));
        return;
    }
    if maximized != Some(true) && too_big(outer.size(), monitor) {
        log::info!("window {outer:?} exceeds monitor {monitor:?}; maximizing");
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
    }
}

/// Whether a window of `size` can't fit on a monitor of `monitor` size. Sizes only: the
/// window's position is on the whole desktop, so a window on a monitor other than the
/// one at its origin (0, 0) isn't off-screen. (eframe pulls a saved one back onto a
/// monitor on Windows and drops an off-screen one on a Mac; on X11 that's the window manager's.)
fn too_big(size: egui::Vec2, monitor: egui::Vec2) -> bool {
    // A little slack for the invisible resize borders Windows adds around the frame.
    size.x > monitor.x + 24.0 || size.y > monitor.y + 24.0
}

/// Whether this is the installed or the portable app, or the .deb, the .rpm, the Arch
/// package or a Flatpak (which only say a new version is out): updates only apply there.
/// It can't change while running, and the check touches the disk, so it runs once.
fn updatable() -> bool {
    static UPDATABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *UPDATABLE.get_or_init(|| crate::update::installed() || crate::update::portable_dir().is_some() || crate::update::packaged())
}

pub fn fmt_time(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// The time still to go ("-0:51"), with `left` and a length to count down from. Whole
/// seconds of both, so the time so far and the time left add up to the length; never
/// past it.
fn fmt_left(pos: f32, total: f32, left: bool) -> Option<String> {
    (left && total > 0.0).then(|| format!("-{}", fmt_time((total as u32).saturating_sub(pos as u32))))
}

/// The right end of a time split along a seek bar: the song's length, or with `left` the
/// time still to go ("0:36 ... -0:51").
pub fn fmt_end(pos: f32, total: f32, left: bool) -> String {
    fmt_left(pos, total, left).unwrap_or_else(|| fmt_time(total as u32))
}

/// A running time as one label: "0:36 / 1:27", or with `left` the time still to go of
/// the length ("-0:51 / 1:27"), so one side runs and the other stays put either way.
pub fn fmt_running(pos: f32, total: f32, left: bool) -> String {
    format!("{} / {}", fmt_left(pos, total, left).unwrap_or_else(|| fmt_time(pos as u32)), fmt_time(total as u32))
}

/// While a page says YouTube Music can't be reached, the first check whether it can be
/// again, seconds after it said so, and the longest wait between checks (#366).
const ONLINE_WAIT_FIRST: f64 = 5.0;
const ONLINE_WAIT_MOST: f64 = 60.0;

/// What to say when YouTube Music can't be reached (`Resp::Offline`). `on_downloads`: the
/// page is Library › Downloads, which it needn't point to. Through a proxy, that's the
/// likelier cause, and where to look.
fn offline_text(on_downloads: bool) -> &'static str {
    if crate::proxy::in_use() {
        crate::tr!("backend-offline-proxy")
    } else if on_downloads {
        crate::tr!("backend-offline-in-downloads")
    } else {
        crate::tr!("backend-offline")
    }
}

/// `msg` without the request URLs reqwest's errors name ("… for url (https://…)"), which
/// tell a listener nothing and run a toast across the window (#361). The log keeps them.
fn without_urls(mut msg: String) -> String {
    const AT: &str = " for url (";
    while let Some(start) = msg.find(AT) {
        // Up to the bracket that closes it.
        let open = start + AT.len() - 1;
        let mut depth = 0;
        let end = msg[open..].char_indices().find_map(|(i, c)| {
            depth += match c {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
            (depth == 0).then_some(open + i + 1)
        });
        let Some(end) = end else { break };
        msg.replace_range(start..end, "");
    }
    msg
}

#[cfg(test)]
mod toast_tests {
    #[test]
    fn toasts_leave_request_urls_out() {
        let msg = "Home failed: error sending request for url (https://music.youtube.com/youtubei/v1/browse?prettyPrint=false)";
        assert_eq!(super::without_urls(msg.into()), "Home failed: error sending request");
        // Every one, and what's around them stays.
        let chain = "HTTP status server error (500 Internal Server Error) for url (https://a.example/x?q=(1)): retried for url (http://b.example/)";
        assert_eq!(super::without_urls(chain.into()), "HTTP status server error (500 Internal Server Error): retried");
        for kept in ["Couldn't play “Song”: no data for 20 s", "Added to (my) playlist", "a for url (unclosed"] {
            assert_eq!(super::without_urls(kept.into()), kept);
        }
    }
}

#[cfg(test)]
mod time_tests {
    use super::{fmt_end, fmt_running};

    #[test]
    fn the_time_left_adds_up_to_the_length() {
        assert_eq!(fmt_end(36.7, 87.9, false), "1:27");
        assert_eq!(fmt_end(36.7, 87.9, true), "-0:51");
        assert_eq!(fmt_end(0.0, 3725.0, true), "-62:05");
        // At the very end, and a position a hair past it.
        assert_eq!(fmt_end(87.9, 87.9, true), "-0:00");
        assert_eq!(fmt_end(90.0, 87.9, true), "-0:00");
        // A known length under a second is still one, with its time left.
        assert_eq!(fmt_end(0.2, 0.9, true), "-0:00");
        // No length (a live stream, or not known yet): nothing negative.
        assert_eq!(fmt_end(12.0, 0.0, true), "0:00");
        assert_eq!(fmt_end(f32::NAN, f32::NAN, true), "0:00");
    }

    #[test]
    fn one_label_counts_down_its_left_side() {
        assert_eq!(fmt_running(193.4, 236.2, false), "3:13 / 3:56");
        assert_eq!(fmt_running(193.4, 236.2, true), "-0:43 / 3:56");
        assert_eq!(fmt_running(240.0, 236.2, true), "-0:00 / 3:56");
        // No length: the time so far, as before.
        assert_eq!(fmt_running(12.0, 0.0, true), "0:12 / 0:00");
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    #[test]
    fn sessions_saved_before_song_versions_still_load() {
        let old = r#"{"queue":[{"id":"a","title":"A","artists":[],"album":null,"duration":null,"thumbs":[],"track_nr":null,"plays":null}],"index":0,"position_ms":5000,"duration_ms":0}"#;
        let s: Session = serde_json::from_str(old).unwrap();
        assert!(!s.queue[0].music_video && !s.queue[0].explicit && s.playing_as.is_none());
        // A song (or a session without a song version) saves as before, so an older
        // version, or a jam guest on one, reads it too.
        let saved = serde_json::to_string(&s).unwrap();
        assert!(!saved.contains("music_video") && !saved.contains("explicit") && !saved.contains("playing_as"), "{saved}");
        let video = Track { music_video: true, explicit: true, ..s.queue[0].clone() };
        let back: Track = serde_json::from_str(&serde_json::to_string(&video).unwrap()).unwrap();
        assert!(back.music_video && back.explicit);
        // A song standing in for a liked video keeps that video across launches.
        assert!(!saved.contains("stands_for"), "{saved}");
        let stand_in = Track { stands_for: Some("u6Pr452s_2s".into()), ..s.queue[0].clone() };
        let back: Track = serde_json::from_str(&serde_json::to_string(&stand_in).unwrap()).unwrap();
        assert_eq!(back.stands_for.as_deref(), Some("u6Pr452s_2s"));
    }
}

#[cfg(test)]
mod window_tests {
    use super::too_big;
    use egui::vec2;

    #[test]
    fn only_a_window_larger_than_its_monitor_is_maximized_at_start() {
        let monitor = vec2(1920.0, 1080.0);
        // A floating window, wherever it is on the desktop (#99: on a second monitor it was
        // taken for off-screen, so the app opened maximized and saved itself that way).
        assert!(!too_big(vec2(1216.0, 819.0), monitor));
        // Within the slack, or a pixel past the screen's edge (quit in video full screen).
        assert!(!too_big(vec2(1935.0, 1090.0), monitor));
        assert!(!too_big(vec2(1920.0, 1081.0), monitor));
        // Saved on a bigger monitor.
        assert!(too_big(vec2(2576.0, 1408.0), monitor));
        assert!(too_big(vec2(1200.0, 1200.0), monitor));
    }
}

#[cfg(test)]
mod eq_tests {
    use super::parse_gains;

    #[test]
    fn stored_gains_read_back_or_fall_back_to_flat() {
        let g = [1.5, -2.25, 0.0, 12.0, -12.0, 0.1, 0.0, 3.0, 0.0, -0.5];
        assert_eq!(parse_gains(&g.map(|g| g.to_string()).join(",")), Some(g));
        assert_eq!(parse_gains("40,-40,0,0,0,0,0,0,0,0").map(|g| (g[0], g[1])), Some((12.0, -12.0)));
        for bad in ["", "0,0,0,0,0,0,0,0,0", "0,0,0,0,0,0,0,0,0,0,0", "NaN,0,0,0,0,0,0,0,0,0", "inf,0,0,0,0,0,0,0,0,0", "x,0,0,0,0,0,0,0,0,0"] {
            assert_eq!(parse_gains(bad), None, "{bad}");
        }
    }
}

#[cfg(test)]
mod start_page_tests {
    use super::*;

    #[test]
    fn opens_on_the_picked_page_or_home_when_it_cant_show() {
        for (key, page) in START_PAGES {
            assert_eq!(start_choice(key), page, "{key}");
        }
        assert_eq!(start_choice(""), Page::Home);
        assert_eq!(start_choice("nowhere"), Page::Home);
        let lib = |t| Page::Library(t);
        assert_eq!(start_page(&lib(LibTab::Playlists), true, false), lib(LibTab::Playlists));
        assert_eq!(start_page(&lib(LibTab::Playlists), false, false), Page::Home);
        assert_eq!(start_page(&lib(LibTab::Downloads), false, false), lib(LibTab::Downloads));
        assert_eq!(start_page(&Page::Explore, false, false), Page::Explore);
        assert_eq!(start_page(&lib(LibTab::Podcasts), true, false), Page::Home);
        assert_eq!(start_page(&lib(LibTab::Podcasts), true, true), lib(LibTab::Podcasts));
    }

    #[test]
    fn landscape_to_portrait_expands_queue_or_preserves_drawer() {
        let mut was = Some(false);
        let mut np_open = false;
        let mut np_tab = NpTab::Art;
        let mut queue_open = true;
        let mut drag = DragFollow { follow: 50.0, closing: true, ..DragFollow::default() };

        // 横向き -> 縦画面で再生中の曲があり queue_open だった場合は NP の UpNext ドロワーへ遷移
        sync_phone_layout_transition(&mut was, true, true, &mut np_open, &mut np_tab, &mut queue_open, &mut drag);
        assert!(!queue_open);
        assert!(np_open);
        assert!(np_tab == NpTab::UpNext);
        assert_eq!(drag.follow, 0.0);
        assert!(!drag.closing);

        // 縦画面のまま次 frame で queue_open になっても強制上書きしない
        np_open = false;
        np_tab = NpTab::Art;
        queue_open = true;
        sync_phone_layout_transition(&mut was, true, true, &mut np_open, &mut np_tab, &mut queue_open, &mut drag);
        assert!(queue_open);
        assert!(!np_open);

        // 横向き -> 縦画面でも未再生 (has_current == false) なら np_open を立てない
        was = Some(false);
        np_open = false;
        np_tab = NpTab::Art;
        queue_open = true;
        sync_phone_layout_transition(&mut was, true, false, &mut np_open, &mut np_tab, &mut queue_open, &mut drag);
        assert!(queue_open);
        assert!(!np_open);
        assert!(np_tab == NpTab::Art);

        // 横向き -> 縦画面で NP が開いていて Art 以外 (Lyrics / Comments 等) の場合は drawer_drag をリセット
        for tab in [NpTab::Lyrics, NpTab::UpNext, NpTab::Comments] {
            was = Some(false);
            np_open = true;
            np_tab = tab;
            queue_open = false;
            drag.follow = 80.0;
            drag.closing = true;
            sync_phone_layout_transition(&mut was, true, true, &mut np_open, &mut np_tab, &mut queue_open, &mut drag);
            assert!(np_open);
            assert!(np_tab == tab);
            assert_eq!(drag.follow, 0.0);
            assert!(!drag.closing);
        }
    }
}

/// The player bar's own layer, over now playing, takes the pointer over `rect` from the
/// sheet under it. A layer that isn't an `Area` needs telling where it is, every frame.
fn bar_layer_state(ctx: &egui::Context, layer: egui::LayerId, rect: egui::Rect) {
    ctx.memory_mut(|m| m.areas_mut().set_state(layer, egui::AreaState { pivot_pos: Some(rect.min), size: Some(rect.size()), interactable: true, ..Default::default() }));
}
