//! アプリケーション UI: 状態、再生ロジック、フレームごとの layout。
//!
//! Layout: アニメーションする album-art 背景 (shader.rs) → sidebar、top bar、page
//! content → player bar → now-playing overlay (上に slide) → toasts。

mod ab_loop;
mod account;
mod actions;
mod arrive;
mod autoscroll;
mod bar_swipe;
mod collections;
mod colorpick;
mod comments;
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
    /// browse params で指定される Moods & genres category。
    Mood(String),
    Library(LibTab),
    Search(String),
    Album(String),
    Playlist(String),
    Artist(String),
    Settings,
    /// Spotify からの転送。
    Transfer,
    /// 一緒に聴く。
    Jam,
}

#[derive(Clone, Copy, PartialEq, Hash, Debug)]
pub enum LibTab {
    Playlists,
    /// library に保存されたすべての曲 (`LIBRARY_SONGS`)。website の Songs と同じ。
    Saved,
    /// 高評価した曲: Liked Music playlist。
    Songs,
    Albums,
    /// 登録した artists。
    Artists,
    /// 保存した podcast shows (Settings › Playback › Show podcasts が on の場合)。
    Podcasts,
    History,
    Uploads,
    /// この computer に保存された曲: file から再生するため、offline でも sign out 中でも再生できる。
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
    Comments,
    /// どちらの panel でもない: artwork のみ。
    Art,
}

pub use mini::{init_pill, set_hwnd as set_mini_hwnd};

/// Settings › General › Window › Open on: app が開始できる pages。保存形式および
/// 一覧表示の順序のまま。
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

/// 開くときに選ばれた page。保存された `start_page` key から取得する (不明な値はすべて Home)。
fn start_choice(saved: &str) -> Page {
    START_PAGES.into_iter().find(|(k, ..)| *k == saved).map_or(Page::Home, |(.., p)| p)
}

/// app が開く page: 選ばれたもの、または今回は表示できない場合の Home (account の
/// Library から sign out 中、Podcasts が非表示)。選択自体は次回のために残る。
fn start_page(choice: &Page, logged_in: bool, podcasts: bool) -> Page {
    match choice {
        Page::Library(LibTab::Podcasts) if !podcasts => Page::Home,
        Page::Library(t) if !logged_in && *t != LibTab::Downloads => Page::Home,
        p => p.clone(),
    }
}

/// accent colour の取得元 (Settings › Appearance › Accent colour)。
#[derive(Clone, Copy, PartialEq)]
pub enum AccentSource {
    /// theme 自身のもの: 固定色、cover の色、または system の色。
    Theme,
    /// theme に関係なく system accent colour。
    System,
    /// data folder 内の `theme.conf` (すべての色) または `accent.txt` (この色のみ)。
    /// wallust、pywal などが書き込むためのもの。
    File,
    Custom(Color32),
}

impl AccentSource {
    /// "" (theme)、"system"、"file"、"#rrggbb" のいずれかで保存される。旧 version は "system"
    /// と "file" を theme のものとして読む。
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

/// 描画中に収集された user の意図。frame の UI pass の後に適用される。
pub enum Action {
    Play(Vec<Track>, usize),
    /// list が絞り込まれた曲: list の続きがどれだけ届いても、queue 全体として残る。
    /// の list が届いても同様。
    PlayFound(Vec<Track>, usize),
    /// page の Shuffle button: その曲を shuffle し、shuffle を on にする。
    Shuffle(Vec<Track>),
    PlayCollection(Target, bool),
    /// card の click: 曲は radio を開始し、それ以外はその page を開く。
    Open(Target),
    /// 貼り付けられた link: 曲は再生され (true の場合は queue の末尾へ)、残りは開かれる。
    OpenLink(Link, bool),
    PlayNext(Track),
    Enqueue(Track),
    Radio(Track),
    Go(Page),
    QueueJump(usize),
    QueueRemove(usize),
    /// 再生中の曲を除く queue 内のすべてが対象。
    QueueClear,
    /// 現在表示中の toast が伝えた操作を取り消す。
    Undo,
    /// 曲と曲の間隔へ drag された次に来る曲 (参照: `Queue::move_track`)。ただし
    /// 曲 `id` がまだ `from` にある場合。
    QueueMove { from: usize, gap: usize, id: String },
    /// 別の list から drag され、曲と曲の間隔 `gap` で離された曲 (参照:
    /// `Queue::insert_at`)。
    QueueInsert { gap: usize, track: Track },
    Seek(f32),
    /// A-B repeat: 再生中の曲の loop がこの秒数で始まる、または終わる。
    LoopStart(f32),
    LoopEnd(f32),
    LoopClear,
    /// music videos 用の動画または画像の移動。
    ToggleVideo,
    /// 曲の Song/Video switch: 代わりにその music video (`true`)、または
    /// 再びその曲。
    SongVideo(bool),
    Like(Track, bool),
    /// 再生中のものに対する heart。player bar、mini player、Now playing の menu 内。
    LikeHeard { like: bool, video_id: String, generation: u64 },
    /// 選択した曲への like (または unlike)。
    LikeMany(Vec<Track>, bool),
    Dislike(Track),
    RemoveLike(Track),
    RemoveDislike(String),
    Share(Target),
    /// playlist を sidebar と Library › Playlists の先頭に固定する (true) かどうか。
    Pin(String, bool),
    AddToPlaylist(Vec<Track>),
    /// 開いている playlist から取り除く rows (その playlist への indices)。
    RemoveFromPlaylist(Vec<usize>),
    /// 自分の playlist の曲が行と行の間隔へ drag されたもの。`id` がまだ `from` にある場合。
    PlaylistMove { from: usize, gap: usize, id: String },
    Download(Track),
    /// album または playlist を download する (曲が `None` の場合は全体を取得)、または
    /// 選択範囲 (target なし) を、その名前で download する。
    DownloadMany(Option<Target>, String, Option<Vec<Track>>),
    /// 多数の曲の download を、その `DownloadRun::key` で停止する。
    CancelDownload(String),
    /// playlist を download 済みに保つ (その曲と、後から加わる曲)、または停止する。
    KeepDownloaded(String, bool),
    NewPlaylist(Vec<Track>),
    EditPlaylist,
    /// 自分の playlist の sort orders の1つをそれに保存する: (playlist id、送信する内容)。
    SortPlaylist(String, serde_json::Value),
    /// 開いている playlist の collaboration settings。
    Collaborate,
    DeletePlaylist,
    /// 確認後に、upload した曲を account から削除する。
    DeleteUpload(Track),
    SaveCollection(String, bool),
    /// 開いている artist を subscribe する (true)、または unsubscribe する。
    Subscribe(bool),
    HomeChip(Option<String>),
    OpenNowPlaying(bool),
    /// mini player へ入る (true)、または full window に戻る。
    Mini(bool),
    /// 既に読み込まれているものを play/pause する (再生中の item 上の card の button)。
    TogglePlay,
    /// Spotify transfer の一致候補として search page で選ばれた曲。
    TransferPick(Track),
}

enum Unlike {
    Track(Track),
    Versions(Track, Track),
    Selection(Vec<Track>),
    Rating(Track),
}

/// Edit playlist の picture。変更されたもの。
enum NewCover {
    /// 選ばれた picture。その image URI と送信する JPEG を伴う。
    Picked(String, Arc<[u8]>),
    /// YouTube Music 自身の cover に戻す。
    Removed,
}

enum Dialog {
    /// `query` は、名前にその単語を含む playlists へ list を絞り込む。
    PickPlaylist { tracks: Vec<Track>, query: String },
    NewPlaylist { title: String, tracks: Vec<Track> },
    /// `thumbs`: 現在の cover。`cover`: Save がそれに対して行うこと。
    EditPlaylist { id: String, title: String, description: String, privacy: Option<String>, thumbs: Vec<crate::model::Thumb>, cover: Option<NewCover> },
    ConfirmDelete { id: String, title: String },
    /// upload した曲 (`Track::upload`) の削除。事前に確認する。
    ConfirmDeleteUpload { entity: String, title: String },
    /// cache の消去 (Settings › Storage)。事前に確認する。
    ConfirmClearCache,
    /// 大規模な download (残り `count` 曲)。開始前に確認する。
    ConfirmDownload { target: Option<Target>, title: String, tracks: Vec<Track>, count: usize },
    /// YouTube Music が拒否した追加。`tracks` の一部が既に playlist 内にあるため:
    /// それでも追加するか、それらを skip するか、追加しないか。`duplicates` は判明している場合に title でそれらを示す。
    ConfirmAddDuplicates { playlist_id: String, playlist_title: String, tracks: Vec<Track>, duplicates: Vec<String> },
    /// 読み込みまでは `info`、変更の送信中は `busy`、`confirm_off` は
    /// collaboration を off にする前に確認する (collaborators が削除されるため)。
    Collaborate { id: String, info: Option<crate::ytm::Collaboration>, busy: bool, confirm_off: bool },
}

#[derive(Default, PartialEq, Eq)]
enum BackupPrompt {
    #[default]
    Hidden,
    Open,
    Dismissed,
}

/// 一括操作のために list で選ばれた曲: Ctrl-click で1つを toggle、Shift-click で範囲を、
/// または Select button ですべての click を選択にする。
#[derive(Default)]
pub struct Selection {
    /// 選択が属する page。他の page では何もない。
    pub page: Option<Page>,
    /// その page の list への row indices。
    pub rows: std::collections::BTreeSet<usize>,
    pub anchor: Option<usize>,
    /// Select mode: 通常の click では再生せず選択する。
    pub active: bool,
}

impl Selection {
    pub fn on(&self, page: &Page) -> bool {
        self.page.as_ref() == Some(page) && (self.active || !self.rows.is_empty())
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// `page` で select mode を開始する。まだ何も選ばれていない状態で。
    pub fn start(&mut self, page: &Page) {
        *self = Self { page: Some(page.clone()), active: true, ..Self::default() };
    }

    /// row `i` を toggle する。または `range` の場合は最後に toggle した row からそれまでのすべての row を、
    /// `shown` のとおりに選ぶ (検索または sort された list。`None` は元の順序の list 全体)。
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
    /// 次の shelves が request された時刻 (app time、秒)。読み込み中の間保持される。
    pub loading_more: Option<f64>,
    pub picks_loading: bool,
    pub picks_expanded: bool,
}

pub struct Channels {
    pub resp_rx: Receiver<Resp>,
    pub audio_rx: Receiver<AudioEvent>,
    pub media_rx: Receiver<MediaControlEvent>,
}

/// Settings › Network の connection test: 未実行 (`None`)、実行中 (`Some(None)`)、または
/// その結果 (動作するか、message)。
type ProxyTest = Option<Option<(bool, String)>>;
type PickedCover = (String, anyhow::Result<Vec<u8>>);

pub struct App {
    backend: Backend,
    audio: AudioHandle,
    ch: Channels,
    media: Option<Media>,
    /// 再生中は computer を awake に保つ。
    awake: Option<crate::awake::Awake>,
    discord: Option<crate::discord::Discord>,
    discord_enabled: bool,
    /// Discord へ最後に送信した状態。実際の変更のみを送るため。
    discord_sent: Option<crate::discord::Card>,
    /// card の見た目: Settings › Connections › Discord。
    discord_prefs: crate::discord::Prefs,
    /// card の badge 用の artists の pictures。artist id ごと。要求中または存在しない場合は `None`。
    /// 存在しない場合も同様。
    artist_pics: HashMap<String, Option<crate::discord::Badge>>,
    /// Stream Deck plugin 用の local WebSocket。Connections で有効化されるまで off。
    remote: crate::remote::Remote,
    remote_enabled: bool,
    /// scrobbles の送信先 Last.fm account。進行中の sign-in とその結果。
    lastfm_user: Option<String>,
    lastfm_busy: Arc<AtomicBool>,
    lastfm_result: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    /// listens の送信先 ListenBrainz account。入力中の token、その確認の
    /// 進行状況と結果。
    listenbrainz_user: Option<String>,
    listenbrainz_token: String,
    listenbrainz_busy: Arc<AtomicBool>,
    listenbrainz_result: Arc<std::sync::Mutex<Option<Result<String, String>>>>,
    /// Last.fm と ListenBrainz が最後に把握した play generation と、それが
    /// scrobble されたかどうか。
    scrobble: Option<(u64, bool)>,
    /// 前回 session の曲。一時停止状態で復元される: Play はここから開始する。
    resume_at: Option<Duration>,
    /// その曲は別の device の queue から来たため、ここでの再生は新しい play になる。
    resume_counts: bool,
    /// 一時停止中に music video の switch で選ばれた曲: Play はその曲の
    /// version を開始する。再生中に switch が行うのと同じ。
    resume_as_song: bool,
    /// ここで最後に何かが再生された時刻 (unix seconds)。別の
    /// device がその後に再生したかを判断するため。cross-device queue を最後に要求した時刻 (`now`)。
    listened_at: u64,
    queue_checked: Option<f64>,
    was_focused: bool,
    /// 前 frame の `shell::phone_layout`。横向き (`false`) から縦画面 (`true`) への
    /// 遷移を検出してドロワー自動展開を行うために保持する。
    was_phone_layout: Option<bool>,
    /// この frame の `shell::sidebar_narrow`。`ctx` を渡せない code (特に
    /// queue/playback layer) でも読めるよう cache される。例えば、
    /// 再生を開始したばかりの曲が Now Playing を開くべきかを判断するため (`playback::start_queue`)。
    narrow: bool,
    /// 最後の page 変更 (`page_changed`) は `back` から戻る step であり、より深く進む step では
    /// なかった: phone (`pages::page`) では右からではなく左から slide in する。
    /// `edge_swipe::back` 自身の方向と一致する。`page_loaded` 自身によって `false` に reset されるため、
    /// `page_loaded` 自身によって設定されるため、設定が必要なのは `nav_back` 自身の branch のみ。
    page_back: bool,
    /// queue の開始元となった Album / playlist / artist。その card が pause を表示するため。
    queue_source: Option<Target>,
    /// card から直接再生された source の名前。保持されない (参照: `playing_from`)。
    played_title: Option<(Target, String)>,
    /// 曲がまだ届く前に再生 (shuffle するか?) を要求されたもの: playlist の最初の page、または
    /// album や artist の曲 (`Req::PlayCollection`)。
    play_pending: Option<(Target, bool)>,
    /// 再生または開くための最後の link。その回答 (`Req::Link`) はまだ届いていない。
    link_pending: Option<Link>,
    /// search box で検索された最後の曲 link: その曲、または存在しない理由。
    link_preview: Option<(Link, Result<Track, String>)>,
    bg: Option<Background>,

    // ナビゲーション
    page: Page,
    /// Settings › General › Window › Open on: app が開始する page。
    start_page: Page,
    back: Vec<Page>,
    forward: Vec<Page>,
    page_changed: f64,
    /// page が上下に残す余白。その下を scroll する glass のため。
    page_insets: [f32; 2],
    /// video の picture が最後に背景へ移った時刻と、戻るための cover。
    video_art_at: f64,
    track_art: Option<crate::art::Art>,
    /// page がどれだけ scroll されているか。
    page_scrolled: f32,
    loading: bool,
    /// 現在の page の request が失敗し cache がない: skeleton ではなく retry を表示する。
    load_failed: bool,
    /// YouTube Music に到達できないために失敗した: retry はその旨を表示し、
    /// それなしで再生できる Downloads を提示する。
    offline: bool,
    /// 再び到達可能か次に確認する時刻 (`Req::Reachable`)。到達できないと表示されている間:
    /// page がしばらくその旨を表示するまでは `None`。
    online_check: Option<f64>,
    /// その次の確認までの間隔。[`ONLINE_WAIT_MOST`] を上限に毎回2倍になる。
    online_wait: f64,
    search_text: String,
    /// 入力された内容、それに対する search terms、それが最も可能性高く意味する曲、artists、albums。
    /// 最も可能性が高いもの。
    suggestions: (String, Vec<crate::ytm::Suggestion>, Vec<Card>),
    /// arrow keys で選ばれた suggestion。Enter で検索する (または terms を過ぎると
    /// 再生または開く)。
    suggest_sel: Option<usize>,
    /// 過去の search が削除されたとき、または account が変わったときに増加する: それ以前に request された suggestions は
    /// 到着時に破棄され、それを復活させない。
    suggest_round: u64,
    /// 送信済みで未確認の removals: 完了後に list を再要求する。
    forgets_pending: u32,
    suggest_due: Option<f64>,

    // ページデータ
    home: Option<HomeState>,
    home_loading: bool,
    /// 最後に要求された Home は通常の feed ではなく mood のもの (次回起動のために保持)。
    home_mood: bool,
    explore: Option<Explore>,
    /// 最後に開いた Moods & genres category。
    mood: Option<crate::ytm::MoodPage>,
    search: Option<SearchResults>,
    /// 選ばれた search tab (YT Music、Library、Uploads) と、それが選ばれた search:
    /// 別の search は YT Music から始まる。
    search_scope: (String, Scope),
    /// 表示中の search に対する Library と Uploads の結果。各 tab が最初に選ばれたときに読み込まれる。
    scoped: Vec<SearchResults>,
    /// search の Show all と、それが開かれた search: その曲または video の完全な list。
    /// scroll に応じてさらに読み込む。Back で閉じ、別の search はそれなしで始まる。
    search_all: Option<(String, Scope, crate::backend::SearchSection)>,
    /// 最近開いた Albums と playlists。戻るとすぐに表示され
    /// (静かに refresh される) ためと、進行中のそれらの読み込み。
    lists: Lists,
    /// sort が要求された Playlists。その順序で読み込まれるまで (または失敗するまで)。
    sorting: HashMap<String, lists::SortWait>,
    artist: Option<ArtistPage>,
    /// Subscribes と unsubscribes: 進行中のものと、確定した内容。
    subscriptions: actions::Subscriptions,
    library: Option<Library>,
    /// library が最後に要求された時刻。sidebar spinner はしばらくすると諦める。
    library_requested: std::time::Instant,
    history: Option<Vec<Track>>,
    uploads: Option<Vec<Track>>,
    /// Library › Downloads。tab が開かれたときに download index から読まれる。
    downloads: Option<Vec<Track>>,
    /// この session の saves のうち `downloads` が持つ数 (`downloads::saved_since`)。
    downloads_seen: usize,
    /// 現在 download 中の Albums、playlists、selections。
    download_runs: Vec<crate::backend::DownloadRun>,
    /// collection の曲がすべて download 済みかどうか。その id ごと、page が最後に
    /// 確認した時点のもの (当時の曲数も含む)。download 完了時に clear される。
    all_downloaded: HashMap<String, (u64, bool)>,
    /// upload dialog で選ばれた files。その thread から渡される。
    picked_uploads: Arc<std::sync::Mutex<Option<Vec<std::path::PathBuf>>>>,
    /// Edit playlist のために選ばれた picture。cover 化される (`art::playlist_cover`)。picker の
    /// thread 上で、対象の playlist とともに。
    picked_cover: Arc<std::sync::Mutex<Option<PickedCover>>>,
    /// Settings › Lyrics › LyricSlide: import/update picker で選ばれた files。
    picked_lyricslide: Arc<std::sync::Mutex<Option<pages::LyricSlidePick>>>,
    /// その picker が開いている間設定される。2回目の click で別の picker を開かないため。
    lyricslide_picking: Arc<std::sync::atomic::AtomicBool>,
    liked: HashSet<String>,
    /// Settings › Downloads › Download liked songs: Liked Music を download 済みに保つ。
    download_liked: bool,
    /// download 済みに保たれる他の playlists (その page の More › Keep downloaded): それらに
    /// 加わる曲も download される。
    kept_downloaded: Vec<String>,
    /// download 済みに保たれる各 list について、起動後に queue へ入れられた曲。(list、曲) ごと:
    /// 各1回のみ。そのため download できない曲が読み込みのたびに失敗せず、ある曲をある
    /// list が download しなかった場合 (その大規模 download が辞退された) でも別の list では対象になる。
    kept_queued: HashSet<(String, String)>,
    ratings: ratings::Ratings,
    rating_settings: ratings::Settings,
    selection: Selection,
    find: find::ListFind,
    account_name: Option<String>,
    account_avatar: Option<String>,
    /// sign in した account の channels と使用中のもの。Settings が要求した後に得られる。
    channels: Option<crate::backend::Channels>,
    /// それらが最後に要求された時刻 (`ui.input` time)。
    channels_asked: Option<f64>,
    /// 切り替え先の channel。完了後に toast で名前を示すため。
    switching_to: Option<String>,
    /// 前回起動時の playlists。library が届くまで sidebar に表示される。
    sidebar_cache: Option<Vec<Card>>,
    /// sidebar と Library › Playlists の先頭に固定された Playlists。最後に pinned されたものが先。
    pinned: Vec<String>,

    // 再生
    /// 長い tracks (podcast episodes、mixes) がどこまで再生されたか。そこから再開するため。
    resume: resume::Points,
    /// 再生中の track。開始後に保持され、別の track が始まるときに中断位置を記録するため。
    left_from: Option<String>,
    /// 開始されようとしている track は選ばれたもの (click、list の再生、queue 内での jump) であり、
    /// Next、queue の継続、radio で来たものではない: その場合のみ
    /// 長いものは中断位置から再開する。
    picked: bool,
    queue: Queue,
    generation: u64,
    /// play と staged-gapless の generation numbers を衝突なく割り当てるための単調 counter。
    gen_counter: u64,
    /// gapless playback のため、現在の track の終了前に audio engine へ staging された次の曲。
    staged: Option<StagedNext>,
    buffering: bool,
    /// 連続して skip された再生できない曲。連続すると queue を高速に進むのではなく
    /// 再生を停止する。
    skip_streak: u32,
    /// 現在の曲の download が失敗した後に再び開かれた回数。
    recoveries: u32,
    autoplay: bool,
    /// volume normalization が曲を合わせる level。
    normalize: crate::audio::Normalize,
    log_volume: bool,
    /// 一時停止と再開は fade し、即座に切断・開始しない。
    pause_fade: bool,
    /// 曲は完全に無音になる箇所で終わる。
    skip_silence: bool,
    /// video だけでなく、音楽も screen を on で unlocked に保つ。
    keep_screen_on: bool,
    high_quality: bool,
    backup_stream: bool,
    /// Settings › Playback › Find speakers on your network。network speakers に必要。
    local_network: bool,
    backup_prompt: BackupPrompt,
    reveal_backup_setting: bool,
    backup_setting_highlight_until: f64,
    /// official music video が見つかった場合、それを曲 version として再生する。
    play_songs: bool,
    /// music videos を動画として表示し、同期のため自身の audio を再生する。
    show_video: bool,
    /// music video が再生される最大の height。[`VIDEO_QUALITIES`] の1つ。
    video_quality: u32,
    /// 表示中または取得中の video。id ごと。
    video: Option<(String, Option<crate::video::Player>)>,
    video_frame: Option<egui::TextureHandle>,
    /// Full screen は付属の black bars を越えて video で screen を満たす。
    video_fill: bool,
    /// それらの bars 内側の video の picture。frame に対する割合で、frame ごとに
    /// 広げられる。最後に確認された時刻も保持する。
    video_content: Option<egui::Rect>,
    video_content_at: f64,
    /// video の周囲の glow。その色から得られる。
    ambient_light: bool,
    glow: Option<layout::Glow>,
    /// Now playing 内の animated covers。Apple Music にその曲のものがある場合。
    animated_covers: bool,
    /// 曲の animated cover: 検索された後、再生される。
    cover_clip: Option<layout::CoverClip>,
    /// animated cover の最初の frame (とその曲) の色: 表示中の accent と
    /// background。
    clip_art: Option<(String, crate::art::Art)>,
    hide_search_videos: bool,
    /// explicit な曲を lists と queue から除外する。
    hide_explicit: bool,
    /// Home、search、library 内の Podcast shows と episodes。
    show_podcasts: bool,
    /// Now playing の Comments panel。default では off。
    show_comments: bool,
    /// それらとともに、YouTube にも Restricted Mode を要求する。
    restricted_mode: bool,
    /// Settings › Song info: titles と names が提供される language と country。
    locale: crate::locale::Locale,
    /// 現在の music video の代わりに再生されている曲 version、または現在の曲の代わりに
    /// 再生されている music video。
    playing_as: Option<PlayingAs>,
    /// Song/Video switch 用の曲の music videos: 各1回だけ検索される (`None`: 存在しない、
    /// または回答がまだ来ていない)。
    music_videos: std::collections::HashMap<String, Option<crate::ytm::MusicVideo>>,
    /// 音楽が再生される場所 ("Play on") とその名前。存在しない場合のため。および
    /// そこに最後に列挙された sound cards。
    destination: crate::destination::Destination,
    destination_name: String,
    output_devices: Vec<crate::audio::OutputDevice>,
    /// Settings で選ばれた language (`None`: system のもの)。保存される。この run では次回起動まで
    /// [`crate::i18n::current`] が表示される。
    language: Option<String>,
    radio_pending: bool,
    /// Smart shuffle (Settings › Playback): shuffle 中に radio の曲を混ぜる。および
    /// そのために radio を取得中の曲。
    smart_shuffle: bool,
    smart_seed: Option<String>,
    /// 最後の曲が終わり後続がない: radio がそこから続ける。
    ended: bool,
    seek_drag: Option<f32>,
    /// seek bar 上の mouse wheel: 静止するまで seek 先として保持される位置。
    seek_wheel: seek_wheel::SeekWheel,

    // ビジュアル
    art_key: Option<String>,
    /// `art_key` の曲に cover がなかった: network が原因だった場合に備え、次回再要求する。
    art_uncovered: bool,
    art_changed: f64,
    art_brightness: f32,
    accent: Color32,
    /// 選択された theme (参照: `preset.rs`)。
    theme_id: String,
    /// chrome (glass、corner radius) が egui style に install されている Preset。
    chrome_applied: Option<String>,
    /// Light または dark pages (ytm-rs theme のもの。参照: `light_pages`)。
    appearance: theme::Appearance,
    /// theme の accent colour、system のもの、または listener 自身のもの。
    accent_source: AccentSource,
    /// progress line と同様に、play button と volume slider を accent colour にする。
    accent_controls: bool,
    anim_bg: bool,
    /// animated background の speed と brightness。theme の値に対する倍率。
    bg_speed: f32,
    bg_brightness: f32,
    /// interface の animation 速度。theme の値に対する倍率。
    anim_speed: f32,
    /// album art や gradient の代わりに、pages と Now playing の背後に置く単一色。
    flat_bg: bool,
    /// 選ばれた後の色。None の場合は theme 自身の flat colour を使う。
    flat_color: Option<egui::Color32>,
    /// そうする theme では、Panels が背後のものを frost する。
    glass_on: bool,
    /// app 自身の title bar: window buttons は右上の notch 内ではなく上端に沿って四角く並ぶ。
    classic_titlebar: bool,
    reactive_bg: bool,
    /// now playing の下部に沿い音楽に合わせて動く Bars。on にしない限り off。
    visualizer: bool,
    /// ビジュアライザーの棒の本数（`spectrum::BAR_COUNTS` のどれか）。
    visualizer_bars: usize,
    /// 明るい album art は now playing と pages の背後で、その上の text のために暗くされる。
    dim_bright: bool,
    /// mouse wheel の notches が glide するかどうか (#447)。Touchpads は従来どおり scroll する。
    smooth_scroll: bool,
    /// progress line の knob を hover 時だけでなく常に表示する。
    seek_knob_always: bool,
    /// 実行中の時刻の横に、曲の長さの代わりに残り時間を表示する (時刻を click)。
    time_left: bool,
    /// SponsorBlock が音楽でないと mark した music videos の部分を skip する。
    sponsorblock: bool,
    /// 連続する曲を間隔なく再生する (Settings › Playback)。
    gapless: bool,
    /// 曲間の Crossfade と、その秒数。
    crossfade: bool,
    crossfade_secs: u32,
    /// skip 時や曲の選択時にも crossfade する。
    crossfade_skips: bool,
    /// equalizer: on かどうか、その bands (dB)、clipping を避けるかどうか。
    eq_on: bool,
    eq_gains: crate::audio::eq::Gains,
    eq_no_clip: bool,
    /// Crossfeed、mono、balance。
    stereo: crate::audio::stereo::Settings,
    /// Playback speed: on かどうか (保存され、player bar に button を置く)、
    /// および speed (保存されない: 起動ごとに 1×)。
    tempo_on: bool,
    speed: f32,
    /// Speed は pitch ではなく tempo のみを変更する (保存される。off にしない限り on)。
    keep_pitch: bool,
    /// speed button の card からの Transpose (semitones 単位): tempo を変えない pitch
    /// (保存されない: speed と同様に起動ごとに 0)。
    transpose: i32,
    /// この曲が終わりかけているため次の曲が始まる: それへ crossfade する。
    handoff: bool,
    /// sleep timer。設定された時刻 (保存されない)。
    sleep: Option<Sleep>,
    /// video に対する SponsorBlock segments と、最後に skip された時刻。
    segments: Option<(String, Vec<crate::sponsorblock::Segment>)>,
    segment_skipped: f64,
    /// A-B repeat の区間と、最後にその開始位置へ戻った時刻。
    ab_loop: Option<ab_loop::AbLoop>,
    loop_sought: Option<std::time::Instant>,
    /// system 全体の media shortcuts。
    hotkeys: hotkeys::State,
    /// Background animation clock: 音楽の再生中のみ進むため、一時停止すると
    /// 再開時に jump せず motion が freeze する。
    bg_time: f64,
    /// theme の回転または pulse する cover の Clock。Background speed で進む。
    layer_time: f64,
    last_frame: f64,
    search_rect: Option<egui::Rect>,
    search_focused: bool,
    /// search box に focus を戻す (過去の search の削除で失われる)。
    search_refocus: bool,
    /// 現在の press 中に過去の search が削除された: 下の rows が保持中の pointer の下へ slide up するため、
    /// それらも削除されてはならない。
    forget_held: bool,
    /// 削除中の過去の search (その token) と時刻: まず fold away する。
    forgetting: Option<(String, f64)>,
    /// Smooth scrolling: まだ scroll すべき wheel distance、または touchpad の coast。
    wheel: wheel::Glide,
    /// 中央 click の autoscroll (#478)。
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
    queue_open: bool,
    /// 側面の Up next の width。左端が最後に drag された位置のとおり。
    queue_w: f32,
    /// 狭い window で queue が page 上に float する位置。最後に描画されたとおり。
    queue_float: Option<egui::Rect>,
    /// drag 中の曲 row。
    row_drag: Option<row_drag::RowDrag>,
    /// デスクトップ: 設定が page の上の sheet として開いているか。iOS は通常の page
    /// (`Page::Settings`) として開くため使わない (`settings_as_sheet`)。
    settings_open: bool,
    /// Settings: 表示中の category、その search box が探している内容。
    /// iOS は設定自体を通常の page (`Page::Settings`) として開く。
    settings_tab: pages::SettingsTab,
    settings_query: String,
    /// 狭い window では、list ではなく category を表示する。
    settings_page: bool,
    palette: palette::Palette,
    fullscreen: bool,
    /// Full screen は video のみ。pointer が動く間 controls が表示される。
    video_full: bool,
    /// mini player: strip 状に縮小された window。
    mini: mini::Mini,
    /// 現在の曲に対するすべての source の lyrics (video ID ごと)。
    lyrics: Option<(String, LyricsSet)>,
    /// 1つの source の lines に対する Romanization/translation: (video ID、source key、language、extras)。
    lyrics_extras: Option<(String, String, String, crate::translate::Extras)>,
    /// 最後に要求された extras。各1回だけ要求されるため。
    extras_asked: Option<(String, String, String)>,
    show_roman: bool,
    show_trans: bool,
    /// extension の方式で、theme の timing に関係なく Lines が速く進む。
    quick_lyric_scroll: bool,
    /// Synced lyrics は 60 fps ではなく screen の refresh rate で animate する。
    lyrics_full_rate: bool,
    /// 前の frame の lyrics が次のものを screen の rate で要求した: `frame_pace` はそれを保持しない。
    full_rate_frame: bool,
    lyric_prefs: lyric_prefs::Prefs,
    lyric_view: karaoke::View,
    lyric_clock: lyric_prefs::Clock,
    lyricslide_files: Option<Vec<crate::lyrics::SlideFileInfo>>,
    lyricslide_status: Option<(bool, String)>,
    /// "record" cover の Rotation (radians)。再生中のみ進む。
    record_angle: f64,

    // account / その他
    logged_in: bool,
    /// Spotify transfer。network runtime 上で実行される。
    transfer: Arc<crate::transfer::Transfer>,
    xfer: transfer::Setup,
    /// Recognize song (Shazam): 実行中の内容または見つけた内容。
    recognize: Arc<crate::recognize::Recognizer>,
    /// 聴取のために再生を一時停止した。結果が得られたら再び再生する。
    recognizing: recognize::Recognizing,
    /// Listen together: 参加中の room (ある場合)。
    jam: jam::Session,
    /// Listen together: 端末 (相手の表示名) ごとの共有設定。保存される。
    jam_share: std::collections::HashMap<String, jam::ShareSetting>,
    signing_in: Arc<AtomicBool>,
    toast: Option<(String, f64)>,
    toast_after_unlike: Option<String>,
    /// 現在表示中の toast が undo できる内容。
    undo: Option<undo::Undo>,

    // アップデート
    updater: Option<crate::update::Updater>,
    /// Settings › Storage が測定し消去する cache。
    storage: crate::cache::Storage,
    auto_update: bool,
    /// stable ではなく nightly channel からの Updates。
    update_nightly: bool,
    /// 最後の自動 update check が実行された時刻 (app time、秒)。
    update_checked: Option<f64>,
    update_announced: bool,
    /// .deb copy が最後に伝えた公開済み version。version ごとに1回だけ伝えるため。
    update_seen: Option<String>,
    /// Release notes dialog (update ready、または "See all notes")。
    notes_dialog: Option<notes::NotesDialog>,
    /// "Updated to" card が表示されている Version。update 後の最初の起動時。
    whats_new: Option<String>,
    /// user が "Restart to update" を選んだ: 終了時に install し、再起動する。
    restart_for_update: bool,
    /// Settings › Network: 保存された proxy setting (`proxy::active()` はこの run のもの)、
    /// page で選ばれた mode、入力中の custom address、その error、
    /// 最後の connection test (`Some(None)` は実行中)。
    proxy_saved: crate::proxy::Setting,
    proxy_mode: crate::proxy::Setting,
    proxy_url: String,
    proxy_error: Option<String>,
    proxy_test: Arc<std::sync::Mutex<ProxyTest>>,
    /// 閉じて再起動する (proxy が変更された)。
    restart_app: bool,
    /// media controls の cover を local file として保持する (video id、`file://` path)。proxy 経由で取得される:
    /// そうしないと Windows が URL を直接 download する。
    media_cover: Arc<std::sync::Mutex<Option<(String, String)>>>,

    // ウィンドウ
    /// × の Click で終了せず window を tray へ隠す。
    close_to_tray: bool,
    /// Settings › General › Open when you sign in。
    autostart: crate::autostart::Start,
    /// system の起動時 apps list を変更できなかった理由。setting の下に表示される。
    autostart_error: Option<String>,
    /// sign-in 時の起動で、最初の frame が実行するまで minimized または tray 内で開くもの。
    start_hidden: Option<crate::autostart::Start>,
    /// tray icon の left click で window を戻さず play または pause する
    /// (Windows と macOS: Linux では click は常に icon の menu を開く)。
    tray_click_plays: bool,
    /// play または pause する tray click が来た時刻。まだ double-click になる可能性がある間保持する。
    tray_click: Option<std::time::Instant>,
    /// Linux、Wayland session: 次回起動から X11 window にする。mini player が
    /// 他の windows の上に残れるようにするため。
    mini_x11: bool,
    /// Settings › Advanced: 次回起動から wgpu (Vulkan) で描画する (renderer.rs)。
    pub(super) wgpu_renderer: bool,
    /// Settings › Advanced: Windows 上の RivaTuner Statistics Server overlay を opt out する (rtss.rs)。
    pub(super) disable_rtss: bool,
    /// Settings › App icon (`appicon::ALL` id)。
    app_icon: &'static str,
    /// tray icon。"Close to tray" が on の間保持される。
    tray: Option<crate::tray::Tray>,
    /// 最後に設定された window の title (`sync_title`)。
    window_title: String,
    /// Settings › Window: window が background にある間、新しい曲ごとに notification を出す。
    song_notifications: bool,
    /// 初めて必要になったときに作成される。
    notifier: Option<crate::notify::Notifier>,
    /// notification のために最後に確認した playback generation とその曲。
    notified: Option<(u64, String)>,
    /// tray icon を作成できなかった (例: GTK がない): 再試行せず、× で終了する。
    tray_failed: bool,
    /// この system で tray が動作しない理由 (`tray::Unsupported`)。setting の下に表示される。
    /// その setting 自体は off になった。
    tray_error: Option<String>,
    /// × により window が tray icon の背後に隠された。
    in_tray: bool,
    /// Wayland: minimized window が focus を失ったため、focus は復帰を意味する。
    tray_left_focus: bool,
    /// 実際に閉じる (tray からの Quit、update のための restart): 隠さない。
    exiting: bool,
    /// Minimized または tray 内に隠れている: window の geometry は保存する価値がない。
    window_hidden: bool,
    /// 前回 visible だったときの eframe の保存済み window geometry ("window")。
    good_window: Option<String>,
    /// sidebar が狭い icon rail になっている。
    sidebar_collapsed: bool,
    actions: Vec<Action>,
    dialog: Option<Dialog>,
    share_pending: Option<String>,
    smoke: Option<String>,
    /// 保存される egui の memory の唯一の部分 (参照: `save`)。
    zoom: f32,
}

/// 提供される最長 crossfade。秒単位。
pub(super) const CROSSFADE_MAX: u32 = 12;

/// 保存形式の equalizer の bands: comma で区切られた10個の dB values。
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
        // Dev hook: YTM_FONT=<font name> は保存せずに font を試す。
        theme::set_font_choice(&dev_var("YTM_FONT").map(str::to_owned).or_else(|| get("font")).unwrap_or_default());
        let discord_enabled = get("discord_enabled").is_none_or(|v| v == "1");
        let remote_enabled = get("remote_enabled").is_some_and(|v| v == "1");
        let app_icon = crate::appicon::load(backend.data_dir());
        let wgpu_renderer = crate::renderer::load(backend.data_dir()) == crate::renderer::Renderer::Wgpu;
        let disable_rtss = crate::rtss::load(backend.data_dir());
        // Updates は classic icon で shortcuts を再 install する。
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
        // あらゆる request の前: 起動時に開始された曲 (dev hooks) はこの setting を参照しなければならない。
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
        // Library で開く場合は、page への訪問時と同様に、下でそれを要求する。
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
            was_focused: false,
            was_phone_layout: None,
            narrow: false,
            page_back: false,
            queue_source: None,
            played_title: None,
            play_pending: None,
            link_pending: None,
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
            download_runs: Vec::new(),
            all_downloaded: HashMap::new(),
            picked_uploads: Default::default(),
            picked_cover: Default::default(),
            picked_lyricslide: Default::default(),
            lyricslide_picking: Default::default(),
            liked: HashSet::new(),
            download_liked: get("download_liked").is_some_and(|v| v == "1"),
            kept_downloaded: get("kept_downloaded").and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default(),
            kept_queued: HashSet::new(),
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
            // nightly build は指示されるまで nightlies に留まる。Flatpak では、
            // Flatpak が version を選ぶため、この build のものになる。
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
            // 前回より新しい version の最初の起動: 変更内容を表示する。
            // YTM_WHATS_NEW=1 は version に関係なくこの version の card を表示する。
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
            radio_pending: false,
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
            // Dev hook: YTM_THEME=<preset id> は保存せずに theme を試す。
            // 旧 "Classic theme" switch は現在 Classic theme である。
            theme_id: std::env::var("YTM_THEME").ok().or_else(|| get("default_theme").filter(|v| v == "1").map(|_| "classic".to_owned())).or_else(|| get("theme")).unwrap_or_else(|| crate::preset::DEFAULT_ID.to_owned()),
            chrome_applied: None,
            // Dev hook: YTM_APPEARANCE=light|dark|system は保存せずに mode を試す。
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
            queue_open: false,
            queue_w: shell::load_queue_w(get("queue_width")),
            queue_float: None,
            row_drag: None,
            settings_open: false,
            settings_tab: Default::default(),
            settings_query: String::new(),
            settings_page: false,
            palette: Default::default(),
            // Dev hook: full screen layout。window は現在の位置に残す。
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
                // Downloaded files の lyrics は同じ source order と picks に従う。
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
        // Settings › Open on: 訪問ではなくその場で (戻る先がない)、page transition なしで。
        // page transition も行わない。
        if start != Page::Home {
            app.page = start;
            app.page_loaded();
            app.page_changed = 0.0;
        }
        // Dev hooks: YTM_SMOKE="query" は検索して最初の曲を再生する ("id:<videoId>[,<videoId>…]"
        // はその video を再生する。YTM_VIDEO がある場合は video として表示)。YTM_SEARCH
        // は検索のみ。YTM_PAGE は page を開く。YTM_NOWPLAYING は overlay を開く。
        if let Some(s) = get(SESSION_KEY).filter(|_| std::env::var_os("YTM_SMOKE").is_none()) {
            app.restore_session(&s);
        }
        let smoke = std::env::var("YTM_SMOKE").ok().filter(|q| !q.is_empty());
        if let Some(ids) = smoke.as_deref().and_then(|q| q.strip_prefix("id:")) {
            // "id:a,b,c" は複数を queue に入れる。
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
        // YTM_UPLOAD=<file>[|<file>…] は、それらの files をまとめて選ばれたものとして upload する。
        if let Some(f) = std::env::var("YTM_UPLOAD").ok().filter(|f| !f.is_empty()) {
            *app.picked_uploads.lock().unwrap() = Some(f.split('|').map(Into::into).collect());
        }
        // Dev hook: YTM_PROXY_INPUT=<address> は Settings › Network を Custom で開き、それを入力する。
        if let Some(v) = dev_var("YTM_PROXY_INPUT") {
            app.settings_tab = pages::SettingsTab::Advanced;
            app.settings_page = true;
            app.proxy_mode = crate::proxy::Setting::Custom(String::new());
            app.proxy_url = v.to_owned();
        }
        if std::env::var("YTM_NOWPLAYING").is_ok() {
            app.np_open = true;
        }
        // Dev hook: YTM_NP_TAB=comments|upnext|art はその panel を開く。
        match std::env::var("YTM_NP_TAB").as_deref() {
            Ok("comments") => app.np_tab = NpTab::Comments,
            Ok("upnext") => app.np_tab = NpTab::UpNext,
            Ok("art") => app.np_tab = NpTab::Art,
            _ => {}
        }
        app.jam.name = get("jam_name").unwrap_or_default();
        // 前回起動時の name、picture、playlists。すぐに表示するため。account
        // menu と library が届くとそれらに置き換わる。
        if app.logged_in
            && let Some(c) = get("account_cache").and_then(|j| serde_json::from_str::<AccountCache>(&j).ok())
        {
            app.account_name = c.name;
            app.account_avatar = c.avatar;
            app.sidebar_cache = Some(c.playlists).filter(|p| !p.is_empty());
        }
        // 前回起動時の Home。すぐに表示するため。上記の request がそれに置き換わる。
        if let Some(c) = std::fs::read(app.backend.data_dir().join(HOME_CACHE))
            .ok()
            .and_then(|b| serde_json::from_slice::<HomeCache>(&b).ok())
            .filter(|c| c.logged_in == app.logged_in && c.hl == app.locale.hl && c.gl == app.locale.gl && !c.shelves.is_empty())
        {
            app.home = Some(HomeState { chips: c.chips, shelves: c.shelves, continuation: None, loading_more: None, picks_loading: false, picks_expanded: false });
        }
        // Dev hook: YTM_QUEUE は queue drawer を開く。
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
        // entry はそれを書いた copy から始まる: 移動した場合に備え、この copy を指すようにする。
        if app.autostart != crate::autostart::Start::Off
            && crate::autostart::supported()
            && let Err(e) = crate::autostart::set(true)
        {
            log::warn!("open when signing in: {e:#}");
            app.autostart_error = Some(crate::tr!("settings-autostart-failed", error = format!("{e:#}")));
        }
        // 保存された repeat は最初の frame ではなく今送信される: name が表示され次第 widget が要求できる。
        // name が表示され次第要求できるため。
        if let Some(m) = &mut app.media {
            m.sync_modes(app.queue.shuffled(), app.queue.repeat);
        }
        app
    }

    // ---------------------------------------------------------------- ナビゲーション

    fn go(&mut self, page: Page) {
        // episode の show は曲の artist の位置に立つ。それが playlist であるものとして開く。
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
            // 現在いる page を click すると refresh される。
            self.refresh();
            return;
        }
        let from = shell::bottom_tab_index(&self.page);
        let prev = std::mem::replace(&mut self.page, page);
        self.back.push(prev);
        self.forward.clear();
        self.page_loaded();
        // bottom tab bar 自身の2つの sections の間 (それを表示する window だけでなくあらゆる window で。
        // 別の方法でそこへ移動した場合 — sidebar link、shortcut — も
        // 同じに読めるため): どちら側から slide in するかは tabs 自身の左から
        // 右への順序に従い、drill-down が使う back-stack の forward/back の感覚には従わない。
        if let (Some(from), Some(to)) = (from, shell::bottom_tab_index(&self.page)) {
            self.page_back = to < from;
        }
    }

    /// full screen では、Esc と同様に back で抜ける。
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

    /// 現在の page の data をその場で reload する: page transition はなく、新しい data が届くまで page は
    /// そのまま。訪問とは異なり、ここ数分保持された list と既に表示された search も reload する。
    /// search も同様。
    fn refresh(&mut self) {
        let liked_out = matches!(self.page, Page::Library(LibTab::Songs | LibTab::Saved)) && !self.logged_in;
        if let Some(id) = self.page_list().filter(|_| !liked_out).map(str::to_owned)
            && let Some(s) = self.lists.load(&id, matches!(self.page, Page::Album(_)), false)
        {
            self.start_load(s);
        }
        // 表示中の search tab。まだ届いていないものは page の load によって要求される。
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

    /// search box は、現在いる search page の query を保持し、それ以外では空である。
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

    /// page transition を開始し、page の data を (再) 読み込む。すべての page は訪問のたびに refresh される
    /// (app の外部で変化するため: likes、他の devices、新しい releases)。
    /// その間 cache された copy を表示する。
    fn page_loaded(&mut self) {
        self.page_changed = -1.0; // 次の pass で frame time が刻まれる
        self.page_back = false;
        // その marker は去った page の上にあった。
        self.autoscroll.cancel();
        // 新たに要求された page は、すぐに再び戻ってきたかを確認する。
        self.online_check = None;
        self.online_wait = ONLINE_WAIT_FIRST;
        self.reset_search();
        // link からまだ検索中の page は、最新の移動先ではなくなった。
        self.link_pending.take_if(|l| matches!(l, Link::Resolve(_)));
        self.settings_query.clear();
        // transfer match の選択は検索中のみ持続する。他の page で終了する。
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
            // この computer 上: request はなく、files は訪問のたびに再読される。
            Page::Library(LibTab::Downloads) => {
                self.read_downloads();
                self.all_downloaded.clear();
                None
            }
            Page::Library(_) if self.logged_in => Some(Req::Library),
            _ => None,
        };
        // spinner は、まだ表示するものがない page のためのみ。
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
        // search の Library または Uploads tab: 選ばれたときにのみ要求される。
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

    /// 表示中の search page で開いている Show all。
    fn search_all_shown(&self) -> Option<crate::backend::SearchSection> {
        match (&self.page, &self.search_all) {
            // それが開かれた tab がなくなった (signed out) 場合、またはその videos が隠された場合は対象外。
            (Page::Search(q), Some((on, scope, section)))
                if on == q && *scope == self.scope_for(q) && !(*section == crate::backend::SearchSection::Videos && self.hide_search_videos) =>
            {
                Some(*section)
            }
            _ => None,
        }
    }

    /// 表示中の search page で Show all を開く、または閉じる。自身の page が届くのに合わせて。
    fn show_search_all(&mut self, section: Option<crate::backend::SearchSection>) {
        self.search_all = match (&self.page, section) {
            (Page::Search(q), Some(section)) => {
                // page へ移動するのと同様: その先にあったものはもう先ではない。
                self.forward.clear();
                Some((q.clone(), self.scope_for(q), section))
            }
            _ => None,
        };
        self.page_changed = -1.0;
    }

    /// search `q` に対して表示される search tab: sign in 中にそれで選ばれたもの。
    fn scope_for(&self, q: &str) -> Scope {
        match &self.search_scope {
            (on, scope) if on == q && self.logged_in => *scope,
            _ => Scope::Everywhere,
        }
    }

    /// page が表示する album または playlist (Library の liked songs は Liked Music)。
    fn page_list(&self) -> Option<&str> {
        match &self.page {
            Page::Album(id) | Page::Playlist(id) => Some(id),
            Page::Library(LibTab::Songs) => Some(LIKED_MUSIC),
            Page::Library(LibTab::Saved) => Some(LIBRARY_SONGS),
            _ => None,
        }
    }

    /// "From file" accent colour の読み込み元。
    fn accent_file(&self) -> std::path::PathBuf {
        self.backend.data_dir().join("accent.txt")
    }

    /// "From file" が残りの colours を読み込む元 (accent がそこにある場合はそれも)。
    fn theme_file(&self) -> std::path::PathBuf {
        self.backend.data_dir().join("theme.conf")
    }

    /// theme file の colours。"From file" が選ばれている間保持される。
    fn file_theme(&self) -> theme::FileTheme {
        if self.accent_source == AccentSource::File { theme::file_theme(&self.theme_file()) } else { theme::FileTheme::default() }
    }

    /// `accent_color` が light pages 用に深める前の accent。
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
        // 淡い cover colour は light pages ではほとんど見えない: 深める。
        if theme::light() { theme::deepen(c, theme::bg(), 3.0) } else { c }
    }

    /// pages が light で描画されるかどうか: Settings › Appearance › Mode。あらゆる theme で。
    fn light_pages(&self, ctx: &egui::Context) -> bool {
        // theme file の background がどちらかを示す。
        if let Some(light) = theme::file_light() {
            return light;
        }
        self.appearance.is_light(ctx)
    }

    /// active theme。frame ごとに1回 sync される (`sync_look`) ため、これは検索ではなく単純な index である。
    fn look(&self) -> &'static crate::preset::Preset {
        crate::preset::active()
    }

    fn sync_look(&self) {
        if crate::preset::active().id != self.theme_id {
            crate::preset::set_active(&self.theme_id);
        }
    }

    /// bottom player area の Height (floating bar は周囲に margin を残す)。
    /// video が背景を占めた後に cover へ戻る。
    fn restore_art(&mut self) {
        if self.look().background.video_backdrop
            && let Some(art) = self.cover_colours().cloned()
            && let Some(bg) = &self.bg
        {
            self.art_brightness = art.brightness;
            bg.set_live(art);
        }
    }

    /// 画面上の cover の colours: 表示中は animated cover のもの、それ以外は
    /// still cover のもの (再生中の曲のものである場合)。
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

    /// [`Self::cover_colours`] への accent と background。そこへ crossfading する。
    fn show_cover_colours(&mut self, now: f64) {
        let Some(art) = self.cover_colours().cloned() else { return };
        self.accent = art.accent;
        self.art_brightness = art.brightness;
        if let Some(bg) = &self.bg {
            bg.set_art(art);
        }
        self.art_changed = now;
    }

    /// animated cover が停止する (Now playing が閉じる、window が隠れる): colours は
    /// それがその曲のものだった場合は still cover のものへ戻る。
    fn drop_cover_clip(&mut self, now: f64) {
        if self.cover_clip.take().is_some_and(|c| c.showing() && self.clip_art.as_ref().is_some_and(|(id, _)| *id == c.id)) {
            self.show_cover_colours(now);
        }
    }

    /// 狭い window の sidebar は代わりに bottom tab bar になる (`shell::bottom_tab_bar`):
    /// その playlists と settings row の余地がないため、少数の top-level
    /// destinations のみを保持し、thumb で届く範囲に置く。sidebar と同様に隠される: full
    /// screen、または Now Playing が完全に上がった場合 (`covered`、bar を含むすべての上に)。
    fn shows_nav_tabs(&self, ctx: &egui::Context) -> bool {
        shell::sidebar_narrow(ctx) && !self.fullscreen
    }

    /// tab bar 自身の height。home-indicator の余白を含む (その場合は window の真の
    /// bottom edge にあるものであり、player bar ではない)。tab bar がない場合は 0。
    /// 余白は2つ分ある: safe area 分そのもの (panel 側では egui が差し引いて
    /// いない分だけが `extra` として現れるため、予約としては全量を見込む) と、
    /// 下端に確保する追加の余白 (safe area と同量。player bar と tab bar の
    /// 全体をその分だけ持ち上げるためのもの)。
    fn nav_tabs_height(&self, ctx: &egui::Context) -> f32 {
        if self.shows_nav_tabs(ctx) { shell::NAV_TABS_H + safe_area::insets(ctx).bottom * 2.0 } else { 0.0 }
    }

    /// screen の safe area のための `ctx`: player bar は window の bottom edge まで届き、
    /// home indicator を含み、`player_bar` は controls をそれから離して保つ — ただし
    /// tab bar も表示されている場合は、そちらが代わりに真の edge にある。
    fn player_bar_height(&self, ctx: &egui::Context) -> f32 {
        let c = &self.look().chrome;
        let base = if c.player_bar == crate::preset::PlayerBar::Floating { c.bar_height + c.bar_margin[1] } else { c.bar_height };
        // 余分な余白は controls の下で空白である: `player_bar` は controls をそれから離して保つ。
        base + if self.shows_nav_tabs(ctx) { 0.0 } else { safe_area::insets(ctx).bottom }
    }

    /// player bar と、狭い window ではその下の tab bar を合わせたもの: 他のすべての
    /// caller (Now Playing、Settings、floating queue、toasts...) は両方を
    /// この1回の call でまとめて避け、各々が tab bar を加えることはしない。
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

    /// toast が fade するまで表示される時間: Undo がある場合はそれに届くのに十分な長さ。
    fn toast_hold(&self) -> f32 {
        let secs = self.look().app.toast_look.secs.max(1.5);
        if self.undo.is_some() { secs.max(7.0) } else { secs }
    }

    /// Settings › Storage の Clear cache。確認後。download 中または install 待ちの update は
    /// その files を保持する。
    fn clear_cache(&mut self, ctx: &egui::Context) {
        use crate::update::State;
        let keep_updates = self.updater.as_ref().is_some_and(|u| matches!(u.state(), State::Downloading { .. } | State::Ready { .. }));
        self.storage.clear(ctx, self.backend.data_dir(), keep_updates);
    }


}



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
        let len = self.queue.tracks.len();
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
    /// window material がある場合、pages の下にはそれらが描くもの以外何もない。
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.mini.pill_showing() || crate::backdrop::active() != crate::backdrop::Backdrop::None {
            return [0.0; 4];
        }
        // Opaque: pill のために作られた see-through window はここで desktop を見せてはならない。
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
        // この frame で何かが timing される前: toasts と recognize window はここで期限切れになる。
        theme::set_anim_speed(ctx, self.anim_speed);
        self.lyric_view.release_hidden(ctx.cumulative_pass_nr());
        let now = ctx.input(|i| i.time);
        let focused = ctx.input(|i| i.focused);
        let refocused = window_refocused(&mut self.was_focused, focused);
        if refocused && self.ratings.refresh_if_stale(now) {
            // Liked Music も Refresh する。その entries が個別の rating reads の代わりになる。
            self.request_liked(false);
        }
        self.sync_look();
        self.pump(ctx, now);
        self.sync_sleep();
        self.sync_staged();
        // しばらくして再び読み込まれる sorted playlist。その新しい順序のため。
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
        // System media controls と taskbar buttons は、player の変化に追従する。
        let playing = self.playing() || self.buffering;
        if let Some(m) = &mut self.media {
            // OS からの Play と pause は、`toggle` が行うことをする間は frame を skip する。
            m.set_direct(self.queue.index.is_some() && self.resume_at.is_none() && !self.jam.guest());
            // 読み込まずに表示された曲については対象外。前のものがまだ停止中の可能性があるため。
            if self.resume_at.is_none() {
                m.sync_length(self.audio.status.stream_duration(self.generation));
            }
            // まだ読み込まれていない曲はその開始位置にある。player はまだ停止中の可能性がある。
            m.sync(playing, self.buffering, self.resume_at.unwrap_or_else(|| self.audio.status.position()));
            if let Some(wait) = m.sync_volume(self.audio.volume()) {
                ctx.request_repaint_after(wait);
            }
            m.sync_modes(self.queue.shuffled(), self.queue.repeat);
        }
        // 再生中は sleep せず、表示中の video では screen を on に保つ: この曲のもの
        // (picture in picture は後の曲のために最後のものの player を保持する)、または
        // Settings › Playback › Keep the screen on while music plays を持つあらゆる曲のため。
        let video = self.shown_video().is_some_and(|t| {
            self.video.as_ref().is_some_and(|(id, p)| *id == t.id && p.as_ref().is_some_and(|p| !p.failed()))
        });
        if let Some(a) = &mut self.awake {
            a.set(crate::awake::Keep::of(playing, video, self.keep_screen_on));
        }
        self.request_lyric_extras();
        // Upload: picker からの files、または window 上に dropped されたもの。
        let mut files = self.picked_uploads.lock().unwrap().take().unwrap_or_default();
        files.extend(ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_owned()).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<_>>()));
        if !files.is_empty() {
            self.upload_files(files);
        }
        self.apply_lyricslide_pick();
        transfer::poll(self, ctx, now);
        let wayland = integrations::is_wayland(frame);
        // sign-in 時の起動が自身を隠す前に、再び開かれた、または link が来た場合: 表示されたままになる。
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
        self.seek_wheel_rest(ctx, now);
        jam::dev_script(self, ctx, now);
        self.dev_skip(ctx, now);
        self.stamp_page_change(now);
        // Dev hook: YTM_FAKE_FULLSCREEN=<secs> はその時点から window に触れずに full screen として layout する。
        if let Some(t) = dev_var("YTM_FAKE_FULLSCREEN").and_then(|v| v.parse::<f64>().ok()) {
            self.fullscreen = now >= t;
        }
        // Dev hook: YTM_NP_TOGGLE_AT=<secs>[,<secs>…] はそれらの時刻に Lyrics chip を click する。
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
        // Dev hook: YTM_MINI=<secs>[,<secs>…] はそれらの時刻に mini player と
        // full window を切り替える (YTM_MINI=1: 1秒後に mini player)。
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
        // 現在 video の frames を受け取るものはない。その decoder は断続的に動作し続ける。
        if self.window_hidden || self.mini.busy() {
            self.drop_cover_clip(now);
        }
        // Picture in picture は video とともに継続する。そこへの移動と戻りも含む。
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
        self.sync_server_queue(refocused, now);
        self.tick_updates(ctx, now);
        let np = widgets::NowPlaying {
            song: self.playing_song(),
            // Autoplay がそれから進んだことを伝える: その play button が再び開始する。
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
                // toast は、その Undo が pointer の下にある間利用可能に留まる。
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
            // 他に何も描画されない場合でも、window が隠れている間にその時間は経過する。
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        recognize::tick(self, ctx);
        // Frame pacing: idle の cost はゼロ。背景はゆっくり drift するため、pages では約15 fps で
        // 滑らかに読める。now-playing view と再生中
        // row の bars を表示する page は 30 fps で動作し、synced lyrics は animate 中に 60 を要求する
        // (karaoke sweep は滑らかでなければならない)。または "Lyrics at the
        // screen's refresh rate" が on の場合は screen の rate。各 egui frame は UI を再 layout するため、frame rate が主な CPU cost である。
        let playing = self.playing();
        if self.window_hidden {
            // tray 内または minimized: 描画するものはなく、player の bookkeeping のみ。
            if playing || self.buffering {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        } else if self.np_open && playing && !self.mini.busy() {
            pace::repaint_after(ctx, Duration::from_millis(33));
        } else if playing && widgets::equalizer_shown(ctx) {
            // 再生中 row の bars は滑らかに読めるため、安定した full rate が必要。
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
        // Full screen は now playing のもの: それを閉じるもの (L、page への link、queue が
        // その下で空になる) は full screen も抜ける。そうしないと window が full screen のまま
        // 中身が何もなくなる (#239)。
        if self.fullscreen && !(self.np_open && self.current().is_some()) && dev_var("YTM_FAKE_FULLSCREEN").is_none() {
            self.set_fullscreen(&ctx, false);
        }
        self.rating_settings.share_unlike_settings(&ctx, self.backend.api().epoch());
        crate::shader::set_glass_on(self.glass_on);
        let now = ctx.input(|i| i.time);
        self.sync_ratings(&ctx, now);
        recognize::popout(self, &ctx);
        // tray 内、または minimized: 何も見えないため、何も描画されない。eframe は
        // minimized window 自体は skip するが、tray に隠れたものは skip しない (Windows や
        // X11 では判別できない)。そうしないと player が要求する frame ごとに、背景と glass を含む window 全体を描画する。
        // player の bookkeeping はすべて `logic` 内にある。
        if self.window_hidden {
            return;
        }
        let screen = ctx.viewport_rect();

        self.sync_look();
        let look = self.look();
        // spring の overshoot はこれには向かない: 実際になる前に "covered" と伝えてしまう。
        let np = theme::anim_bool_timed(&ctx, "np-open", self.np_open && self.current().is_some(), look.app.np_open_secs).min(1.0);
        // pages は now playing がその上に slide する間 mode を保持する。Now playing は dark である。
        // それが大部分上がると、player bar とその上に開くものも dark になる。
        theme::set_file_theme(&ctx, self.file_theme());
        let light = self.light_pages(&ctx) && !self.fullscreen;
        let bar_light = light && np < 0.5;
        theme::set_mode(&ctx, light);
        // mini player、または window の size 変更中は背景のみ。
        let layout = self.mini.layout(&ctx);
        // pages が覆われた後は、player bar のみが window の material を表示する。
        crate::backdrop::follow(crate::backdrop::shows() && !self.mini.pill_showing(), light && (np < 1.0 || layout != mini::Layout::Full));
        #[cfg(target_os = "linux")]
        theme::sync_window_theme(&ctx, self.light_pages(&ctx));
        // install された fonts が届いた: theme のものを今読み込める。最初の frame ではない。
        // それは適用中であり texture loader を追加するため。
        if self.chrome_applied.is_some() && theme::fonts_became_ready() {
            self.chrome_applied = Some(String::new());
        }
        // listener が選んだ lyrics look または font とともに。その font も別のものの場合がある。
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
        // download 中の各 album または playlist がどこまで進んだか。その cover の veil のため。
        let progress: Arc<Vec<(String, f32)>> = Arc::new(self.download_runs.iter().filter(|r| !r.title.is_empty()).map(|r| (r.key.clone(), r.done as f32 / r.total.max(1) as f32)).collect());
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("download-progress"), progress));
        // download 済みに保たれる playlists。その rows と cards 上の mark のため。
        let kept: Arc<Vec<String>> = Arc::new(match self.logged_in {
            true => self.kept_downloaded.iter().cloned().chain(self.download_liked.then(|| lists::LIKED_MUSIC.to_owned())).collect(),
            false => Vec::new(),
        });
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("kept-downloaded"), kept));
        // file はここで他に何も起きていなくても変化し得る。
        if self.accent_source == AccentSource::File {
            ctx.request_repaint_after(Duration::from_secs(2));
        }
        let app_style = &look.app;
        // now playing が完全に上がると、player
        // bar 以外すべてを隠すため、その下の pages と full-screen background は描画されない。
        // ただしドラッグでシートが下がっている間は覆われていない: 追従量が
        // 残っている間は pages と background を通常どおり描き、背面が黒く
        // 塗られた状態にならないようにする。追従量は App フィールド
        // (`np_drag`) を読むだけ (更新は logic 側)。
        let covered = !self.fullscreen && np >= 1.0 && self.np_drag.follow <= 0.5;
        titlebar::set_fullscreen(&ctx, self.fullscreen);
        titlebar::set_classic(&ctx, self.classic_titlebar);
        // mini player への切り替え途中、またはそこからの切り替え途中は、frame はそのまま。
        titlebar::sync(&ctx, (layout != mini::Layout::Blank).then_some(layout == mini::Layout::Full));
        dev::dev_memory(&ctx, now);
        dev::dev_probe(&ctx);
        if layout == mini::Layout::Mini && mini::video_active() {
            mini::video_pip(self, ui, now);
            // あらゆる shape: strip とは異なり、すべての edge と corner で。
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
                // "Sign in to like songs" など: 見えないまま timeout せず、ここにも表示される。
                shell::toast(self, &ctx, now);
                self.mini.fade_in(&ctx, now, shell::base_color(self));
            }
            dev_screenshot(&ctx, now);
            // mini player の middle clicks も同様。
            self.autoscroll.after_frame(&ctx);
            return;
        }
        // Now playing が完全に上がると、player bar の下も含め、すべての上に描画される。
        if covered {
            // 描画されないが、now playing 自身の backdrop は同じ clock で動作する。
            shell::background_clock(self, now);
        } else {
            shell::background(self, ui, screen, now);
        }
        if !self.fullscreen && !covered {
            // window の上部から search box の row まで: その上にあるものは後に来る。
            titlebar::drag_area(ui, egui::Rect::from_min_size(screen.min, egui::vec2(screen.width(), titlebar::HEIGHT)), "main");
        }
        let mut floating_slot = None;
        // now playing が上がっている、または上がる途中は、window 全体に対する1枚の sheet であり、
        // player bar の下の部分も含む。広い window では bar はその後
        // 自身の layer 上に置かれ、そのすぐ上に保持されるため、sheet は bar の背後へ slide up する。
        // bar の上へではなく — そこでは Now Playing の上に覗くことが要点である。狭い
        // window では、Now Playing は bar を覗かせるものではなく full-screen の占有であり、
        // それは代わりに、本物の下に固まった2つ目の mini player として読める: そのままにされ、
        // bar は tab bar (そのような trick はない) と同様に opaque で上に留まる — それは
        // 単に Now Playing 自身の sheet によって描画され、画面を覆う他のすべての狭い window の chrome と同じである。
        // chrome と同様。
        let over_np = (!self.fullscreen && np > 0.001 && !self.shows_nav_tabs(&ctx)).then(|| {
            let bar = egui::LayerId::new(egui::Order::Middle, egui::Id::unique("player-bar"));
            ctx.set_sublayer(layout::layer(), bar);
            bar
        });
        if !self.fullscreen {
            let pages = theme::set_mode(&ctx, bar_light);
            let floating = look.chrome.player_bar == crate::preset::PlayerBar::Floating;
            // translucent bar (default theme 自身の `bar_alpha: 0.55`) は、広い window では page 自身の content 上の frosted
            // look である — 狭い window の opaque な
            // tab bar のすぐ上では、代わりに2つが重なる箇所の seam として読める。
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
                            // それが frost するために、page が下がった後にその上に描画される。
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
                    // now playing の上では、その fill は残りとともに bar 自身の layer 上に置かれる。
                    .frame(if over_np.is_some() && !floating { egui::Frame::new() } else { frame })
                    .show_separator_line(false)
                    .show(ui, |ui| {
                        if bar_light != light {
                            ui.style_mut().visuals = ctx.global_style().visuals.clone();
                        }
                        if floating {
                            // それが frost するために、page が下がった後にその上に描画される。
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
            // 狭い window では固定 sidebar column は一切ない: navigation は
            // 代わりに bottom tab bar (`shows_nav_tabs`) であり、左端付近の finger は
            // drawer を開く代わりに page を戻る。
            let narrow = shell::sidebar_narrow(&ctx);
            if narrow {
                edge_swipe::back(self, &ctx, screen);
            }
            let side_alpha = app_style.sidebar_alpha.clamp(0.0, 1.0);
            // page の上部を clear し、scroll に応じて埋まる。
            let side_alpha = if app_style.nav_item.scroll_fill { side_alpha * (self.page_scrolled / 40.0).clamp(0.0, 1.0) } else { side_alpha };
            // logo の row は 32 points の高さ。
            // macOS では traffic lights の下から始まる。それらは top row を占有する。
            let below = titlebar::below_lights(&ctx) as i8;
            let safe = safe_area::insets(&ctx);
            // iOS では、これが狭い window でなる drawer (下記) は自身を
            // notch と home indicator から離して保つ。固定 column も同様。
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
            // 描画される幅のとおり: collapsed 時の rail の width。sidebar が
            // 代わりに drawer である間は閉じられる: page がその分の余白を使う。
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
                            // sidebar の上部を通して見える cover の blur。fade out する。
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
                // 完全に開いた後、かつ Now Playing がその上にない場合: その edge が drag される。
                if shell::sidebar_collapse(self, &ctx) < 0.01 && !shell::is_rail(self) && (np == 0.0 || shell::sidebar_resizing(&ctx)) {
                    shell::sidebar_resize_handle(self, &ctx, side.response.rect - side_frame.outer_margin);
                } else {
                    shell::sidebar_resize_settle(self, &ctx);
                }
                side_w
            };
            let q = theme::anim_bool(&ctx, "queue-drawer", self.queue_open && !self.np_open, 0.25).min(1.0);
            if q > 0.01 && screen.width() < 1000.0 {
                // page を圧迫せずに与える余地がない: 代わりにその上に float し、
                // ここでは drag して狭める edge がないため、default より広くはならない。
                let w = shell::queue_w(self, (screen.width() - 40.0).min(shell::QUEUE_W.1));
                let r = egui::Rect::from_min_size(egui::pos2(screen.right() - w * q, screen.top()), egui::vec2(w, screen.height() - self.bar_height(&ctx)));
                self.queue_float = Some(r);
                egui::Area::new(egui::Id::unique("queue-float")).order(egui::Order::Middle).fixed_pos(r.min).constrain(false).show(&ctx, |ui| {
                    ui.set_clip_rect(r);
                    ui.allocate_rect(r, egui::Sense::click_and_drag());
                    ui.painter().rect_filled(r, 0.0, theme::panel(0.94));
                    // その上部は依然として window の上部: window は heading の周りでそれによって動く。
                    titlebar::drag_area(ui, egui::Rect::from_min_size(r.min, egui::vec2(r.width(), titlebar::HEIGHT)), "queue-float");
                    let inner_rect = egui::Rect::from_min_max(egui::pos2(r.left() + 14.0, r.top() + 16.0 + safe.top), egui::pos2(r.right() - 14.0, r.bottom() - 16.0));
                    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(inner_rect));
                    inner.set_clip_rect(r);
                    shell::queue_drawer(self, &mut inner);
                });
            } else if q > 0.01 {
                // drag された幅のとおり。page の余白を横に残す。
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
                // 完全に外へ出た後: 左 edge が drag される。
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
                    // page はどちらの配置でも1つの場所であるため、scroll 位置 (および
                    // それが記憶する残り) は theme がそれらを切り替えても保持される。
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
                    // まず page が glass の下を動作し、次にその上にあるもの。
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
                        // そこに scroll されたものの上でも window の dragging は動作する。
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
                // Now playing は閉じられ、その自身の cleanup は描画されている間のみ動作する。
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
        if let Some(url) = self.share_pending.take() { ctx.copy_text(url); }
        shell::suggestions(self, &ctx);
        recognize::inline(self, &ctx);
        shell::toast(self, &ctx, now);

        // Full screen はこの frame で来た、または去った可能性があり、buttons はそれに伴う。
        titlebar::set_fullscreen(&ctx, self.fullscreen);
        titlebar::window_buttons(&ctx);
        titlebar::resize_edges(&ctx);
        // mini player から戻る。
        self.mini.fade_in(&ctx, now, shell::base_color(self));

        if dev_var("YTM_THEME_TOUR").is_some() {
            self.theme_tour(&ctx, now);
        } else {
            dev_screenshot(&ctx, now);
        }
        // iOS touch-offset probe。他のすべてのものの上。
        dev::touch_probe(&ctx);
        // autoscroll の nudge を何かが受けたかどうかと、すべての上にあるその marker。
        self.autoscroll.after_frame(&ctx);
        // 次の frame の root は pages の mode から始まる。
        theme::set_mode(&ctx, light);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.zoom = ctx.zoom_factor();
        dev::dev_script(ctx, raw);
        // YTM_SIMULATE_IOS 時はマウスを touch としても届ける (dev::simulate_ios_touch を参照)。
        // note_pointer より前に行い、指判定にも touch として伝わるようにする。
        dev::simulate_ios_touch(ctx, raw);
        row_drag::note_pointer(ctx, &raw.events);
        // Dev hook: YTM_LOG_WHEEL=1 は window が送る wheel events を log する。
        if dev_var("YTM_LOG_WHEEL").is_some() {
            for e in raw.events.iter().filter(|e| matches!(e, egui::Event::MouseWheel { .. })) {
                log::info!("wheel t={:.3} {e:?}", raw.time.unwrap_or(0.0));
            }
        }
        // smooth scrolling より前: seek bar 上の wheel は scroll ではなく seek する。
        // autoscroll が on の間は対象外。それは wheel を落とす。
        if !self.autoscroll.active() {
            self.seek_by_wheel(ctx, &mut raw.events, raw.time.unwrap_or(0.0));
        }
        let viewport_h = raw.screen_rect.map_or(800.0, |r| r.height());
        self.wheel.smooth = self.smooth_scroll;
        if self.wheel.filter(&mut raw.events, raw.time.unwrap_or(0.0), raw.predicted_dt, viewport_h) {
            ctx.request_repaint();
        }
        // wheel の glide の後。その moves はそのままにする。自身のものは直接 egui へ行く。
        self.autoscroll.smooth = self.smooth_scroll;
        if self.autoscroll.filter(&mut raw.events, raw.time, raw.predicted_dt) {
            ctx.request_repaint();
        }
        // その間に回された wheel は落とされ、それが終わった後も glide しない。
        if self.autoscroll.active() {
            self.wheel.stop();
        }
        self.autoscroll.tell(ctx);
        frame_pace(raw, std::mem::take(&mut self.full_rate_frame));
    }

    /// egui の memory は約 200 KB の scroll offsets と text cursors で、30秒ごとに書かれ
    /// 起動のたびに parse される。それを必要とするのは zoom のみで、`save` に保存される。
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        // eframe がそれを読み戻す場所。window の size 決定前: 保存された size は
        // この zoom における points 単位。egui の memory の他のすべては新しく始まる。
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
        // eframe は window の geometry を保存したばかり。Minimized または tray 内ではそれは
        // -32000 における 0×0 であり、小さな点として再び開いてしまう: 代わりに最後の実際のものを保持する。
        if self.window_hidden {
            if let Some(w) = &self.good_window {
                storage.set_string("window", w.clone());
            }
        } else {
            self.good_window = storage.get_string("window");
        }
        // mini player では、full window の場所が再び開く場所である。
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
        // Pretend versions (dev hook) は実際の "what's new" を決めてはならない。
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
        storage.set_string("show_roman", b(self.show_roman));
        storage.set_string("show_trans", b(self.show_trans));
        storage.set_string("quick_lyric_scroll", b(self.quick_lyric_scroll));
        storage.set_string("lyrics_full_rate", b(self.lyrics_full_rate));
        // Background test runs は listener の sources や曲ごとの picks を変更してはならない。
        if std::env::var_os("YTM_BACKGROUND").is_none() || std::env::var_os("YTM_SAVE_SESSION").is_some() {
            self.lyric_prefs.save(storage);
        }
        storage.set_string("np_art", b(self.np_tab == NpTab::Art));
        // Background test runs は、要求されない限り user の実際の "last song" をそのままにし、
        // 長い tracks が中断された場所も同様。
        let test_run = std::env::var_os("YTM_BACKGROUND").is_some() && std::env::var_os("YTM_SAVE_SESSION").is_none();
        if let Some(s) = self.session_json().filter(|_| !test_run) {
            storage.set_string(SESSION_KEY, s);
        }
        if !test_run {
            self.note_where_left();
            storage.set_string("resume_points", serde_json::to_string(&self.resume).unwrap_or_default());
        }
    }

    /// iOS には `glow` がないため、`eframe::App::on_exit` はそこでは context を一切受け取らない。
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
    /// GL context に紐付かない shutdown の部分。
    fn on_exit_common(&mut self) {
        // download された update は app が閉じるときに install される (user が restart を要求した場合は
        // 再起動もする)。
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

/// music videos に提供される heights。Decoding は CPU 上: 720p は容易で、1080p は
/// 約3倍かかる。
const VIDEO_QUALITIES: [u32; 4] = [1080, 720, 480, 360];

/// pointer の移動は event ごとに frame を起こし、monitor の rate まで上がる。それらの各々が
/// さらに要求する: listener がすべての frame を必要とする操作 (click、typing、scroll、window の移動や resize) をしていない限り、frames は 60 fps を待ち、または lyrics が
/// すべての frame を必要とする場合、または lyrics が screen の rate で動作する場合。
/// screen の rate で動作する場合。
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

/// この process が保存して終了した後、この exe を再び開始する。
fn relaunch() {
    let Ok(exe) = std::env::current_exe() else { return };
    log::info!("restarting");
    crate::update::start_after_exit(&exe);
}

/// 最後の filter されていない Home feed。新しいものが届くまで起動時に表示される。
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct HomeCache {
    pub logged_in: bool,
    /// それが提供された Song info language と country (古い caches: English、US)。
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
    /// それを書く (`None` は削除する)。UI thread の外で。後から開始された write が常に勝ち、
    /// 書きかけの file が残ることはない。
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

/// sidebar と account button が表示する内容。次回起動のために保持される。
#[derive(serde::Serialize, serde::Deserialize)]
struct AccountCache {
    name: Option<String>,
    avatar: Option<String>,
    playlists: Vec<Card>,
}

/// 起動間に保存され、player が中断位置から再開するための内容。
#[derive(serde::Serialize, serde::Deserialize)]
struct Session {
    queue: Vec<Track>,
    index: usize,
    position_ms: u64,
    duration_ms: u64,
    #[serde(default)]
    listened_at: u64,
    /// 現在の music video に対して再生されていた曲 version (または現在の曲に対する music video):
    /// position はそのもののものである。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    playing_as: Option<Track>,
    /// Shuffled: 戻るための順序。restart 後も shuffle が on のままになるため。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unshuffled: Option<Vec<String>>,
    /// Shuffled: Smart shuffle が混ぜた曲。shuffle を off にすると取り除かれる。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    mixed: Vec<String>,
    /// アプリが自動で生成した曲 (autoplay の radio、Smart shuffle)。確定した
    /// queue ではないため、共有の対象にもならない (`Queue::is_generated`)。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    generated: Vec<String>,
}

/// sleep timer が一時停止する時期: ある時刻 (audio thread がそのとき一時停止する。参照:
/// `AudioCmd::SleepAt`)、または再生中の曲が終わったとき。次の曲をその開始位置で保持する。
#[derive(Clone, Copy, PartialEq)]
enum Sleep {
    At(std::time::Instant),
    SongEnd,
}

/// music video `listed` の代わりに再生される曲 version。play `generation` におけるもの。
/// または曲 `listed` の代わりに再生される music video。その switch で選ばれたもの。
struct PlayingAs {
    generation: u64,
    listed: String,
    song: Track,
}

/// gapless handoff のため、`after` の背後で audio engine へ staging された次の track。
struct StagedNext {
    after: u64,
    generation: u64,
    repeat_one: bool,
    want_song: bool,
    track: Track,
    song: Option<Track>,
}

/// 復元された window size は monitor を超える場合があり (例: maximizing 後に保存)、
/// player bar が部分的に画面外になる。startup 時に1回だけ、代わりに maximize する。
fn fit_window_to_monitor(ctx: &egui::Context) {
    let done = egui::Id::unique("fit-window-checked");
    if ctx.data(|d| d.get_temp::<bool>(done).unwrap_or(false)) {
        return;
    }
    if std::env::var_os("YTM_BACKGROUND").is_some() {
        // eframe は builder に関係なく保存された (多くは maximized の) window state を再適用するため、
        // 表示される前に、ここで test window を画面外へ押し出す。
        ctx.data_mut(|d| d.insert_temp(done, true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(-4000.0, 0.0)));
        // YTM_SIZE=WxH は他の window sizes を test する (例: narrow layout)。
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
    // 保存された size が minimum 未満 (minimized のまま閉じると小さなものが保存され、
    // eframe はそのまま復元する) だと、見えないほど小さい window が開く: 中央に配置してやり直す。
    // `YTM_SIMULATE_IOS` の phone size の window (参照: `lib.rs`) は desktop の
    // `MIN_SIZE`/`DEFAULT_SIZE` より意図的に小さい — これは起動直後に動作し、この check がないと
    // 最初の frame で静かに desktop size へ戻してしまう。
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

/// `size` の window が `monitor` size の monitor に収まらないかどうか。Sizes のみ: 
/// window の position は desktop 全体に対するものであるため、origin (0, 0) の monitor 以外の
/// monitor 上の window は画面外ではない。(eframe は保存されたものを Windows では monitor 上へ戻し、Mac では画面外のものを落とす。X11 ではそれは window manager の役割。)
/// monitor 上へ戻し、Mac では画面外のものを落とす。X11 では window manager の役割である。)
fn too_big(size: egui::Vec2, monitor: egui::Vec2) -> bool {
    // Windows が frame の周囲に加える不可視の resize borders のための少しの slack。
    size.x > monitor.x + 24.0 || size.y > monitor.y + 24.0
}

/// これが installed または portable app か、.deb、Arch package、Flatpak のいずれか (新しい version があることのみを伝える): updates はそこでのみ適用される。これは
/// か (新しい version があることのみを伝える): updates はそこでのみ適用される。これは
/// 実行中は変化せず、check は disk に触れるため、1回だけ実行される。
fn updatable() -> bool {
    static UPDATABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *UPDATABLE.get_or_init(|| crate::update::installed() || crate::update::portable_dir().is_some() || crate::update::packaged())
}

pub fn fmt_time(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// 残り時間 ("-0:51")。`left` と、count down 元の length を伴う。両方の whole
/// seconds。そのため経過時間と残り時間の合計が length になり、それを
/// 超えることはない。
fn fmt_left(pos: f32, total: f32, left: bool) -> Option<String> {
    (left && total > 0.0).then(|| format!("-{}", fmt_time((total as u32).saturating_sub(pos as u32))))
}

/// seek bar に沿った time split の右端: 曲の length、または `left` がある場合は
/// 残り時間 ("0:36 ... -0:51")。
pub fn fmt_end(pos: f32, total: f32, left: bool) -> String {
    fmt_left(pos, total, left).unwrap_or_else(|| fmt_time(total as u32))
}

/// 1つの label としての実行時間: "0:36 / 1:27"、または `left` がある場合は length の残り時間
/// ("-0:51 / 1:27")。そのため一方は進み、もう一方はどちらの場合も固定される。
pub fn fmt_running(pos: f32, total: f32, left: bool) -> String {
    format!("{} / {}", fmt_left(pos, total, left).unwrap_or_else(|| fmt_time(pos as u32)), fmt_time(total as u32))
}

/// page が YouTube Music に到達できないと表示している間、再び到達可能かを最初に確認するまでの時間。
/// その表示の後の秒数と、checks の間の最長 wait (#366)。
const ONLINE_WAIT_FIRST: f64 = 5.0;
const ONLINE_WAIT_MOST: f64 = 60.0;

/// YouTube Music に到達できないときに伝える内容 (`Resp::Offline`)。`on_downloads`: 
/// page は Library › Downloads であり、そこを指す必要はない。proxy 経由では、それが
/// より可能性の高い原因であり、確認すべき場所である。
fn offline_text(on_downloads: bool) -> &'static str {
    if crate::proxy::in_use() {
        crate::tr!("backend-offline-proxy")
    } else if on_downloads {
        crate::tr!("backend-offline-in-downloads")
    } else {
        crate::tr!("backend-offline")
    }
}

/// reqwest の errors が示す request URLs を除いた `msg` ("… for url (https://…)")。それらは
/// listener に何も伝えず、toast を window 全体に広げる (#361)。log にはそれらが残る。
fn without_urls(mut msg: String) -> String {
    const AT: &str = " for url (";
    while let Some(start) = msg.find(AT) {
        // それを閉じる bracket まで。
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
        // すべてのものと、その周囲のものは残る。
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
        // ちょうど末尾と、それをわずかに過ぎた position。
        assert_eq!(fmt_end(87.9, 87.9, true), "-0:00");
        assert_eq!(fmt_end(90.0, 87.9, true), "-0:00");
        // 1秒未満の既知の length も依然として1つであり、その残り時間を伴う。
        assert_eq!(fmt_end(0.2, 0.9, true), "-0:00");
        // length がない (live stream、またはまだ不明): 負の値にはならない。
        assert_eq!(fmt_end(12.0, 0.0, true), "0:00");
        assert_eq!(fmt_end(f32::NAN, f32::NAN, true), "0:00");
    }

    #[test]
    fn one_label_counts_down_its_left_side() {
        assert_eq!(fmt_running(193.4, 236.2, false), "3:13 / 3:56");
        assert_eq!(fmt_running(193.4, 236.2, true), "-0:43 / 3:56");
        assert_eq!(fmt_running(240.0, 236.2, true), "-0:00 / 3:56");
        // length がない: 従来どおり経過時間。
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
        // 曲 (または曲 version のない session) は従来どおり保存されるため、古い
        // version、またはその上の jam guest もそれを読める。
        let saved = serde_json::to_string(&s).unwrap();
        assert!(!saved.contains("music_video") && !saved.contains("explicit") && !saved.contains("playing_as"), "{saved}");
        let video = Track { music_video: true, explicit: true, ..s.queue[0].clone() };
        let back: Track = serde_json::from_str(&serde_json::to_string(&video).unwrap()).unwrap();
        assert!(back.music_video && back.explicit);
        // liked video の代わりになる曲は、その video を起動をまたいで保持する。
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
        // floating window。desktop 上のどこにあっても (#99: 2つ目の monitor 上では
        // 画面外とみなされ、app は maximized で開き、その状態で自身を保存した)。
        assert!(!too_big(vec2(1216.0, 819.0), monitor));
        // slack の範囲内、または screen の edge を1 pixel 過ぎた位置 (video full screen で終了)。
        assert!(!too_big(vec2(1935.0, 1090.0), monitor));
        assert!(!too_big(vec2(1920.0, 1081.0), monitor));
        // より大きな monitor で保存された。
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

/// player bar 自身の layer。now playing の上にあり、`rect` 上の pointer をその下の sheet から奪う。
/// sheet から奪う。`Area` ではない layer は、frame ごとに自身の位置を伝える必要がある。
fn bar_layer_state(ctx: &egui::Context, layer: egui::LayerId, rect: egui::Rect) {
    ctx.memory_mut(|m| m.areas_mut().set_state(layer, egui::AreaState { pivot_pos: Some(rect.min), size: Some(rect.size()), interactable: true, ..Default::default() }));
}
