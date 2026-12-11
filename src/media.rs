//! OS media integration (Windows SMTC / MPRIS / macOS Now Playing via souvlaki; iOS
//! `AVAudioSession` + `MPNowPlayingInfoCenter` / `MPRemoteCommandCenter` via Swift),
//! plus the previous / play-pause / next buttons on the Windows taskbar thumbnail.

#[cfg(windows)]
mod thumbbar;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Sender;
#[cfg(not(target_os = "ios"))]
pub use souvlaki::{LoopStatus, MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};

use crate::ui::Repeat;

/// iOS has no `souvlaki` backend (its vendored copy doesn't build there; see
/// docs/ios/feasibility-deps.md §3). Lock-screen media control there is implemented by
/// the native host (`ios/Sources/MediaSession.swift`) through `MPNowPlayingInfoCenter` /
/// `MPRemoteCommandCenter`; these are the message shapes the rest of the app passes
/// around, so that code doesn't need its own iOS branch.
#[cfg(target_os = "ios")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekDirection {
    Forward,
    Backward,
}

#[cfg(target_os = "ios")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MediaPosition(pub Duration);

#[cfg(target_os = "ios")]
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopStatus {
    None,
    Track,
    Playlist,
}

#[cfg(target_os = "ios")]
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub enum MediaControlEvent {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    Raise,
    Quit,
    Seek(SeekDirection),
    SeekBy(SeekDirection, Duration),
    SetPosition(MediaPosition),
    OpenUri(String),
    SetVolume(f64),
    SetShuffle(bool),
    SetLoopStatus(LoopStatus),
    /// The audio session was interrupted (another app or a call taking the
    /// output, media services resetting): not something the listener did, and
    /// not forwarded to the UI — the engine lets go of the output device for it
    /// (see `AudioCmd::SessionInterrupted`), and hears the pause that comes with
    /// it as its own event.
    SessionInterrupted,
}

/// How far a seek from the OS without an amount of its own goes (fast forward and rewind).
const SEEK_STEP: Duration = Duration::from_secs(10);

/// How far the position may wander while playing from where the OS has it before it's
/// sent again.
const DRIFT: Duration = Duration::from_secs(1);

/// The same where the OS keeps it still: there it falls behind as the song goes, and
/// each resend tells every media widget about it.
const STILL_DRIFT: Duration = Duration::from_secs(5);

/// How long the volume has to stay put before it's reported, so a slider drag, here or
/// in the OS's own, sends only where it ends: otherwise the OS's slider would jump back
/// to a value from mid-drag.
#[cfg(any(not(target_os = "ios"), test))]
const VOLUME_SETTLE: Duration = Duration::from_millis(500);

/// Linux and the BSDs, where souvlaki goes through MPRIS.
const MPRIS: bool = cfg!(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))));

/// Whether the OS moves the position on by itself while playing. souvlaki's MPRIS answers
/// a query with the position last sent, so there it's sent again as the song goes.
const MOVES_ON: bool = !MPRIS;

/// Play and pause from the OS's media controls go straight to the player, the way psst,
/// spotify-player and festival handle souvlaki's events, rather than waiting for a frame
/// of the window: one that's covered or in the tray can be held back for up to a second
/// (Xwayland under GNOME, #144). Only while the plain player is what they'd reach anyway.
#[derive(Clone)]
pub struct Direct {
    audio: crate::audio::AudioHandle,
    open: Arc<AtomicBool>,
}

impl Direct {
    pub fn new(audio: crate::audio::AudioHandle) -> Self {
        Self { audio, open: Arc::new(AtomicBool::new(false)) }
    }

    /// Whether play and pause are only the player's now: something is queued and loaded,
    /// and this isn't a guest's end of a jam (whose host plays). Kept up by the UI.
    pub fn set_open(&self, open: bool) {
        self.open.store(open, Ordering::Relaxed);
    }

    /// Handles `ev` if it's play or pause and those are the player's: whether it did.
    fn handle(&self, ev: &MediaControlEvent) -> bool {
        use crate::audio::AudioCmd;
        if !self.open.load(Ordering::Relaxed) {
            return false;
        }
        let cmd = match ev {
            MediaControlEvent::Pause | MediaControlEvent::Stop => AudioCmd::Pause,
            MediaControlEvent::Play => AudioCmd::Resume,
            MediaControlEvent::Toggle if self.audio.status.playing.load(Ordering::Relaxed) => AudioCmd::Pause,
            MediaControlEvent::Toggle => AudioCmd::Resume,
            _ => return false,
        };
        log::debug!("media controls: {ev:?} straight to the player");
        self.audio.send(cmd);
        true
    }

    /// The iOS audio session was interrupted: the player lets go of the output
    /// device, so the next play opens it afresh (see
    /// `AudioCmd::SessionInterrupted`).
    #[cfg_attr(not(target_os = "ios"), allow(dead_code))]
    pub fn interrupt(&self) {
        log::debug!("media controls: session interrupted, telling the player");
        self.audio.send(crate::audio::AudioCmd::SessionInterrupted);
    }
}

pub struct Media {
    #[cfg(not(target_os = "ios"))]
    controls: MediaControls,
    direct: Direct,
    /// What was last sent, so the per-frame sync only reports changes.
    sent: Option<Sent>,
    /// New metadata went out, which the position has to follow.
    resend: bool,
    /// The play state last shown on the taskbar buttons (and on iOS, to re-activate
    /// `AVAudioSession` on transitions into playing).
    playing: Option<bool>,
    /// The app's volume, and since when (only MPRIS shows it).
    #[cfg(not(target_os = "ios"))]
    volume: Option<(f32, Instant)>,
    /// The volume last reported.
    #[cfg(not(target_os = "ios"))]
    reported: Option<f32>,
    /// The song the OS was last told about.
    track: Option<Track>,
    /// Shuffle and repeat as the OS was last told them (only MPRIS shows them).
    #[cfg(not(target_os = "ios"))]
    shuffle: Option<bool>,
    #[cfg(not(target_os = "ios"))]
    repeat: Option<LoopStatus>,
    #[cfg(windows)]
    thumbbar: Option<Box<std::cell::RefCell<Option<thumbbar::ThumbBar>>>>,
}

impl Media {
    pub fn new(
        hwnd: Option<*mut std::ffi::c_void>,
        tx: Sender<MediaControlEvent>,
        direct: Direct,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Option<Self> {
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(wake);
        #[cfg(not(target_os = "ios"))]
        {
            let config = PlatformConfig { display_name: "YT Music", dbus_name: "ytm_rs", desktop_entry: Some("ytm-rs"), hwnd };
            let mut controls = MediaControls::new(config)
                .map_err(|e| log::warn!("media controls unavailable: {e:?}"))
                .ok()?;
            let (smtc_tx, smtc_wake, smtc_direct) = (tx.clone(), wake.clone(), direct.clone());
            controls
                .attach(move |ev| {
                    // Either way the window catches up, to show the new state.
                    if !smtc_direct.handle(&ev) {
                        let _ = smtc_tx.send(ev);
                    }
                    smtc_wake();
                })
                .map_err(|e| log::warn!("media controls attach failed: {e:?}"))
                .ok()?;
            #[cfg(windows)]
            let thumbbar = hwnd.and_then(|h| thumbbar::ThumbBar::install(h, tx, wake));
            #[cfg(not(windows))]
            let _ = (tx, wake);
            Some(Self {
                controls,
                direct,
                sent: None,
                resend: false,
                playing: None,
                volume: None,
                reported: None,
                track: None,
                shuffle: None,
                repeat: None,
                #[cfg(windows)]
                thumbbar,
            })
        }
        #[cfg(target_os = "ios")]
        {
            let _ = hwnd;
            let ios_direct = direct.clone();
            ios::attach(move |ev| {
                // An interruption isn't a control event and isn't the UI's: the
                // player lets go of the output device for it, and hears the
                // pause that comes with it as its own event.
                if matches!(ev, MediaControlEvent::SessionInterrupted) {
                    ios_direct.interrupt();
                    return;
                }
                if !ios_direct.handle(&ev) {
                    let _ = tx.send(ev);
                }
                wake();
            });
            Some(Self {
                direct,
                sent: None,
                resend: false,
                playing: None,
                track: None,
            })
        }
    }

    /// See `Direct::set_open`.
    pub fn set_direct(&self, open: bool) {
        self.direct.set_open(open);
    }

    pub fn set_track(&mut self, title: &str, artist: &str, album: Option<&str>, cover: Option<&str>, secs: Option<u32>) {
        self.track = Some(Track {
            title: title.into(),
            artist: artist.into(),
            album: album.map(Into::into),
            cover: cover.map(Into::into),
            listed: secs.is_some(),
            len: secs.map(|s| Duration::from_secs(s as u64)),
        });
        self.show();
    }

    /// The song's cover as a local file, once downloaded (where the OS can't fetch it).
    pub fn set_cover(&mut self, file: &str) {
        if let Some(t) = &mut self.track {
            t.cover = Some(file.into());
            self.show();
        }
    }

    /// The stream's length for the song, for one listed without a length. A length the
    /// player only falls back to (a music video's, standing in) isn't the song's.
    pub fn sync_length(&mut self, len: Option<Duration>) {
        if let Some(t) = &mut self.track
            && takes_length(t.listed, t.len, len)
        {
            t.len = len;
            self.show();
        }
    }

    fn show(&mut self) {
        if let Some(t) = &self.track {
            #[cfg(not(target_os = "ios"))]
            let _ = self.controls.set_metadata(MediaMetadata {
                title: Some(&t.title),
                artist: Some(&t.artist),
                album: t.album.as_deref(),
                cover_url: t.cover.as_deref(),
                duration: t.len,
            });
            #[cfg(target_os = "ios")]
            ios::set_metadata(t);
        }
        // Windows puts back the position it had before and macOS/iOS need it sent again.
        self.resend = true;
    }

    /// A song starts playing at `at`.
    pub fn start(&mut self, at: Duration) {
        #[cfg(target_os = "ios")]
        {
            self.playing = None;
        }
        self.send(true, at, Instant::now());
    }

    /// Called every frame with the player's state, so pausing or seeking from anywhere (a
    /// headset, the Windows media flyout, a song ending, a SponsorBlock skip) reaches the
    /// OS and the taskbar. The OS moves the position on by itself while playing, so it's
    /// only sent again when that goes wrong. `loading`: a song is starting, and the
    /// player's position is still the last one's.
    pub fn sync(&mut self, playing: bool, loading: bool, pos: Duration) {
        let now = Instant::now();
        // MPRIS widgets count on from the last position by themselves, so a jump goes out
        // at once, with `Seeked`: one shorter than STILL_DRIFT wouldn't otherwise count.
        let jumped = MPRIS && jumped(self.sent.as_ref(), loading, pos, now);
        if let Some(pos) = due(self.sent.as_ref(), self.resend, playing, loading, pos, now, MOVES_ON).or(jumped.then_some(pos)) {
            self.send(playing, pos, now);
            #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
            if jumped {
                let _ = self.controls.seeked(pos);
            }
        }
    }

    fn send(&mut self, playing: bool, pos: Duration, now: Instant) {
        self.resend = false;
        self.sent = Some(Sent { playing, pos, at: now });
        let changed = self.playing != Some(playing);
        self.playing = Some(playing);
        #[cfg(target_os = "ios")]
        {
            if changed && playing {
                ios::ensure_active();
            }
            ios::set_playback(playing, pos);
        }
        #[cfg(not(target_os = "ios"))]
        {
            let progress = Some(MediaPosition(pos));
            let _ = self.controls.set_playback(if playing { MediaPlayback::Playing { progress } } else { MediaPlayback::Paused { progress } });
            #[cfg(windows)]
            if changed
                && let Some(bar) = self.thumbbar.as_ref().and_then(|c| c.try_borrow_mut().ok()).as_mut().and_then(|b| b.as_mut())
            {
                bar.set_playing(playing);
            }
            #[cfg(not(windows))]
            let _ = changed;
        }
    }

    /// The app's volume (the slider's 0–1), where the OS shows it: only MPRIS does. Gives
    /// how soon to call again while a change settles.
    pub fn sync_volume(&mut self, volume: f32) -> Option<Duration> {
        #[cfg(target_os = "ios")]
        {
            let _ = volume;
            None
        }
        #[cfg(not(target_os = "ios"))]
        {
            if !MPRIS {
                return None;
            }
            let now = Instant::now();
            let since = match self.volume {
                Some((v, at)) if v == volume => at,
                _ => self.volume.insert((volume, now)).1,
            };
            let wait = volume_wait(self.reported, volume, since, now)?;
            if !wait.is_zero() {
                return Some(wait);
            }
            self.reported = Some(volume);
            #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
            let _ = self.controls.set_volume(volume as f64);
            None
        }
    }

    /// The app's shuffle and repeat, where the OS shows them: only MPRIS does. Each goes
    /// out when it changes.
    pub fn sync_modes(&mut self, shuffle: bool, repeat: Repeat) {
        #[cfg(target_os = "ios")]
        let _ = (shuffle, repeat);
        #[cfg(not(target_os = "ios"))]
        {
            if !MPRIS {
                return;
            }
            let repeat = loop_status(repeat);
            if self.shuffle.replace(shuffle) != Some(shuffle) {
                #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
                let _ = self.controls.set_shuffle(shuffle);
            }
            if self.repeat.replace(repeat) != Some(repeat) {
                #[cfg(all(unix, not(any(target_os = "macos", target_os = "ios", target_os = "android"))))]
                let _ = self.controls.set_loop_status(repeat);
            }
        }
    }

    /// The OS asked for shuffle: it goes out again on the next sync, changed or not, so a
    /// widget that showed it before the app said no (a jam guest) goes back to what the
    /// app has.
    pub fn resend_shuffle(&mut self) {
        #[cfg(not(target_os = "ios"))]
        {
            self.shuffle = None;
        }
    }

    /// As `resend_shuffle`, for repeat.
    pub fn resend_repeat(&mut self) {
        #[cfg(not(target_os = "ios"))]
        {
            self.repeat = None;
        }
    }
}

/// The app's repeat as MPRIS has it: Repeat all repeats the queue, MPRIS's "playlist".
#[cfg(any(not(target_os = "ios"), test))]
pub fn loop_status(repeat: Repeat) -> LoopStatus {
    match repeat {
        Repeat::Off => LoopStatus::None,
        Repeat::One => LoopStatus::Track,
        Repeat::All => LoopStatus::Playlist,
    }
}

/// The app's repeat for one the OS asked for.
pub fn repeat_from_os(status: LoopStatus) -> Repeat {
    match status {
        LoopStatus::None => Repeat::Off,
        LoopStatus::Track => Repeat::One,
        LoopStatus::Playlist => Repeat::All,
    }
}

/// The song as the OS was told it.
struct Track {
    title: String,
    artist: String,
    album: Option<String>,
    cover: Option<String>,
    /// The song came with a length, which the OS keeps: the player's can still be the
    /// last song's or a music video's when its stream doesn't say.
    listed: bool,
    len: Option<Duration>,
}

/// Whether the OS is to take the stream's `len` for a song: only one not `listed` with a
/// length, and when it differs (to the second) from what the OS has.
fn takes_length(listed: bool, shown: Option<Duration>, len: Option<Duration>) -> bool {
    !listed && len.is_some_and(|l| shown.is_none_or(|s| s.as_secs() != l.as_secs()))
}

/// What the OS was told: playing or paused, at `pos`, at `at`.
struct Sent {
    playing: bool,
    pos: Duration,
    at: Instant,
}

impl Sent {
    /// Where the OS has the position by `now`. `moves_on`: it counts on while playing.
    fn shown(&self, now: Instant, moves_on: bool) -> Duration {
        if self.playing && moves_on { self.pos + now.saturating_duration_since(self.at) } else { self.pos }
    }
}

/// The position to send, if the OS needs telling. `resend`: new metadata went out.
fn due(sent: Option<&Sent>, resend: bool, playing: bool, loading: bool, pos: Duration, now: Instant, moves_on: bool) -> Option<Duration> {
    // Until the song plays, the OS keeps the position `start` gave it.
    let pos = match sent {
        Some(s) if loading => s.shown(now, moves_on),
        _ => pos,
    };
    (resend || stale(sent, playing, pos, now, moves_on)).then_some(pos)
}

/// Whether the OS needs telling: nothing sent yet, play or pause, or a position away
/// from where the OS has it by now (a seek, a stall). Paused, any move is a seek.
fn stale(sent: Option<&Sent>, playing: bool, pos: Duration, now: Instant, moves_on: bool) -> bool {
    sent.is_none_or(|s| {
        let slack = match (s.playing, moves_on) {
            (false, _) => Duration::ZERO,
            (true, true) => DRIFT,
            (true, false) => STILL_DRIFT,
        };
        s.playing != playing || pos.abs_diff(s.shown(now, moves_on)) > slack
    })
}

/// Whether `pos` is away from where the song would be by now (a seek, a skip, a stall, a
/// song slow to start), not the song going on: what MPRIS's `Seeked` is for. Not while
/// a song is loading, when the player's position is still the last one's.
fn jumped(sent: Option<&Sent>, loading: bool, pos: Duration, now: Instant) -> bool {
    !loading && sent.is_some_and(|s| pos.abs_diff(s.shown(now, true)) > DRIFT)
}

/// How long until `volume`, unchanged `since`, is to be reported (zero: now). `None` if
/// the OS has it already.
#[cfg(any(not(target_os = "ios"), test))]
fn volume_wait(reported: Option<f32>, volume: f32, since: Instant, now: Instant) -> Option<Duration> {
    (reported != Some(volume)).then(|| VOLUME_SETTLE.saturating_sub(now.saturating_duration_since(since)))
}

/// Maps the C ABI event codes (`ytm_rs_ios_media_event`) onto [`MediaControlEvent`].
/// Unknown codes and negative, non-finite or overflowing second arguments are rejected.
#[cfg(any(target_os = "ios", test))]
fn decode_ios_event(kind: u32, arg_secs: f64) -> Option<MediaControlEvent> {
    let secs = || Duration::try_from_secs_f64(arg_secs).ok();
    let seek = |dir| {
        let d = secs()?;
        Some(if d.is_zero() { MediaControlEvent::Seek(dir) } else { MediaControlEvent::SeekBy(dir, d) })
    };
    match kind {
        0 => Some(MediaControlEvent::Play),
        1 => Some(MediaControlEvent::Pause),
        2 => Some(MediaControlEvent::Toggle),
        3 => Some(MediaControlEvent::Next),
        4 => Some(MediaControlEvent::Previous),
        5 => Some(MediaControlEvent::Stop),
        6 => secs().map(|d| MediaControlEvent::SetPosition(MediaPosition(d))),
        7 => seek(SeekDirection::Forward),
        8 => seek(SeekDirection::Backward),
        #[cfg(target_os = "ios")]
        9 => Some(MediaControlEvent::SessionInterrupted),
        _ => None,
    }
}

#[cfg(any(target_os = "ios", test))]
mod ios {
    use super::{MediaControlEvent, Track, decode_ios_event};
    use std::ffi::{CStr, CString, c_char};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    pub(super) type SetMetadataFn = extern "C" fn(*const c_char, *const c_char, *const c_char, *const c_char, f64);
    pub(super) type SetPlaybackFn = extern "C" fn(u8, f64);
    pub(super) type EnsureActiveFn = extern "C" fn();
    type EventHandler = Arc<dyn Fn(MediaControlEvent) + Send + Sync>;

    #[derive(Clone, Copy)]
    struct Callbacks {
        set_metadata: Option<SetMetadataFn>,
        set_playback: Option<SetPlaybackFn>,
        ensure_active: Option<EnsureActiveFn>,
    }

    static CALLBACKS: Mutex<Callbacks> = Mutex::new(Callbacks {
        set_metadata: None,
        set_playback: None,
        ensure_active: None,
    });
    static HANDLER: Mutex<Option<EventHandler>> = Mutex::new(None);

    pub(super) fn attach(handler: impl Fn(MediaControlEvent) + Send + Sync + 'static) {
        *HANDLER.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(handler));
    }

    fn c_string(s: &str) -> CString {
        CString::new(s).unwrap_or_else(|_| CString::new(s.replace('\0', "")).unwrap_or_default())
    }

    pub(super) fn set_metadata(t: &Track) {
        let cb = CALLBACKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).set_metadata;
        let Some(cb) = cb else { return };
        let title = c_string(&t.title);
        let artist = c_string(&t.artist);
        let album = t.album.as_deref().map(c_string);
        let cover = t.cover.as_deref().map(c_string);
        let ptr = |s: &Option<CString>| s.as_deref().map_or(std::ptr::null(), CStr::as_ptr);
        let duration_secs = t.len.map_or(-1.0, |d| d.as_secs_f64());
        cb(title.as_ptr(), artist.as_ptr(), ptr(&album), ptr(&cover), duration_secs);
    }

    pub(super) fn set_playback(playing: bool, pos: Duration) {
        let cb = CALLBACKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).set_playback;
        if let Some(cb) = cb {
            cb(u8::from(playing), pos.as_secs_f64());
        }
    }

    pub(super) fn ensure_active() {
        let cb = CALLBACKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).ensure_active;
        if let Some(cb) = cb {
            cb();
        }
    }

    #[cfg_attr(target_os = "ios", unsafe(no_mangle))]
    pub extern "C" fn ytm_rs_register_ios_media(
        set_metadata_fn: Option<SetMetadataFn>,
        set_playback_fn: Option<SetPlaybackFn>,
        ensure_active_fn: Option<EnsureActiveFn>,
    ) {
        *CALLBACKS.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Callbacks {
            set_metadata: set_metadata_fn,
            set_playback: set_playback_fn,
            ensure_active: ensure_active_fn,
        };
    }

    #[cfg_attr(target_os = "ios", unsafe(no_mangle))]
    pub extern "C" fn ytm_rs_ios_media_event(kind: u32, arg_secs: f64) {
        let Some(ev) = decode_ios_event(kind, arg_secs) else {
            log::debug!("ios media: ignoring unknown or invalid event ({kind}, {arg_secs})");
            return;
        };
        // Cloned under the lock, invoked outside it.
        let handler = HANDLER.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        if let Some(handler) = handler {
            handler(ev);
        }
    }
}

/// Where a seek from the OS lands: at a position, or by an amount from `pos`, kept
/// within the song's `len`. `None` for other events.
pub fn seek_target(ev: &MediaControlEvent, pos: Duration, len: Duration) -> Option<Duration> {
    let by = |dir, step| match dir {
        SeekDirection::Forward => pos.saturating_add(step),
        SeekDirection::Backward => pos.saturating_sub(step),
    };
    let to = match *ev {
        MediaControlEvent::SetPosition(MediaPosition(at)) => at,
        MediaControlEvent::Seek(dir) => by(dir, SEEK_STEP),
        MediaControlEvent::SeekBy(dir, step) => by(dir, step),
        _ => return None,
    };
    Some(to.min(len))
}

/// The slider's volume for one the OS asked for, which can be anything.
pub fn volume_from_os(v: f64) -> Option<f32> {
    v.is_finite().then(|| v.clamp(0.0, 1.0) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{CStr, c_char};
    use std::sync::Mutex;

    fn s(secs: u64) -> Duration {
        Duration::from_secs(secs)
    }

    #[test]
    fn seeks_land_within_the_song() {
        let to = |ev, pos| seek_target(&ev, s(pos), s(200));
        assert_eq!(to(MediaControlEvent::SetPosition(MediaPosition(s(42))), 100), Some(s(42)));
        assert_eq!(to(MediaControlEvent::SetPosition(MediaPosition(s(500))), 100), Some(s(200)));
        assert_eq!(to(MediaControlEvent::Seek(SeekDirection::Forward), 100), Some(s(110)));
        assert_eq!(to(MediaControlEvent::Seek(SeekDirection::Backward), 5), Some(s(0)));
        assert_eq!(to(MediaControlEvent::SeekBy(SeekDirection::Forward, s(30)), 195), Some(s(200)));
        assert_eq!(to(MediaControlEvent::SeekBy(SeekDirection::Backward, s(30)), 100), Some(s(70)));
        assert_eq!(to(MediaControlEvent::Next, 100), None);
    }

    #[test]
    fn repeat_maps_both_ways_onto_mpris_loop_status() {
        for (repeat, status) in [(Repeat::Off, LoopStatus::None), (Repeat::One, LoopStatus::Track), (Repeat::All, LoopStatus::Playlist)] {
            assert!(loop_status(repeat) == status);
            assert!(repeat_from_os(status) == repeat);
        }
        // The names on the bus, and nothing else.
        #[cfg(not(target_os = "ios"))]
        {
            for status in [LoopStatus::None, LoopStatus::Track, LoopStatus::Playlist] {
                assert_eq!(LoopStatus::from_name(status.as_str()), Some(status));
            }
            assert_eq!(LoopStatus::from_name("track"), None);
            assert_eq!(LoopStatus::from_name(""), None);
        }
    }

    #[test]
    fn volume_is_reported_once_it_settles() {
        let t = Instant::now();
        let ms = Duration::from_millis;
        assert_eq!(volume_wait(None, 0.5, t, t), Some(ms(500)));
        assert_eq!(volume_wait(Some(0.4), 0.5, t, t + ms(200)), Some(ms(300)));
        assert_eq!(volume_wait(Some(0.4), 0.5, t, t + s(1)), Some(Duration::ZERO));
        assert_eq!(volume_wait(Some(0.5), 0.5, t, t), None);
    }

    #[test]
    fn the_streams_length_fills_in_for_a_song_listed_without_one() {
        let ms = Duration::from_millis;
        assert!(takes_length(false, None, Some(ms(160_400))));
        assert!(takes_length(false, Some(s(158)), Some(ms(160_400))));
        assert!(!takes_length(false, Some(s(160)), Some(ms(160_400))));
        assert!(!takes_length(false, None, None));
        // A listed length stays, whatever the stream says.
        assert!(!takes_length(true, Some(s(181)), Some(s(300))));
    }

    #[test]
    fn a_loading_song_keeps_its_start_and_new_metadata_resends() {
        let t = Instant::now();
        let started = Sent { playing: true, pos: s(0), at: t };
        // Loading, the player still has the last song's 3:00: the OS keeps the start.
        assert_eq!(due(Some(&started), false, true, true, s(180), t + s(2), true), None);
        assert_eq!(due(Some(&started), false, true, true, s(180), t + s(2), false), None);
        // New metadata mid-load: the start point again, not the last song's position.
        assert_eq!(due(Some(&started), true, true, true, s(180), t + s(2), true), Some(s(2)));
        assert_eq!(due(Some(&started), true, true, true, s(180), t + s(2), false), Some(s(0)));
        // Playing, it goes by the player.
        assert_eq!(due(Some(&started), true, true, false, s(1), t + s(2), true), Some(s(1)));
        assert_eq!(due(None, false, false, false, s(30), t, true), Some(s(30)));
    }

    #[test]
    fn os_volume_is_kept_to_the_slider() {
        assert_eq!(volume_from_os(0.5), Some(0.5));
        assert_eq!(volume_from_os(1.7), Some(1.0));
        assert_eq!(volume_from_os(-0.2), Some(0.0));
        assert_eq!(volume_from_os(f64::NAN), None);
    }

    #[test]
    fn position_is_sent_only_when_the_os_has_it_wrong() {
        let t = Instant::now();
        let playing = Sent { playing: true, pos: s(10), at: t };
        let paused = Sent { playing: false, pos: s(10), at: t };
        assert!(stale(None, true, s(0), t, true));
        // Playing on as the OS expects, or near enough.
        assert!(!stale(Some(&playing), true, s(15), t + s(5), true));
        assert!(!stale(Some(&playing), true, Duration::from_millis(14_500), t + s(5), true));
        // A seek, or a stall the OS kept counting through.
        assert!(stale(Some(&playing), true, s(60), t + s(5), true));
        assert!(stale(Some(&playing), true, s(10), t + s(5), true));
        // Paused stays put until it's moved, however little.
        assert!(!stale(Some(&paused), false, s(10), t + s(60), true));
        assert!(stale(Some(&paused), false, s(30), t + s(60), true));
        assert!(stale(Some(&paused), false, s(11), t, true));
        assert!(stale(Some(&paused), false, Duration::from_millis(9_500), t, true));
        assert!(stale(Some(&paused), false, s(11), t, false));
        // Play and pause always go.
        assert!(stale(Some(&paused), true, s(10), t, true));
        assert!(stale(Some(&playing), false, s(10), t, true));
    }

    #[test]
    fn only_a_jump_in_the_position_is_seeked() {
        let t = Instant::now();
        let playing = Sent { playing: true, pos: s(10), at: t };
        let paused = Sent { playing: false, pos: s(10), at: t };
        // The song going on, or near enough, and play or pause where it was.
        assert!(!jumped(Some(&playing), false, s(15), t + s(5)));
        assert!(!jumped(Some(&playing), false, Duration::from_millis(15_500), t + s(5)));
        assert!(!jumped(Some(&paused), false, s(10), t + s(60)));
        assert!(!jumped(Some(&playing), false, s(12), t + s(2)));
        // A seek either way, short ones too, a stall, a seek while paused.
        assert!(jumped(Some(&playing), false, s(13), t + s(1)));
        assert!(jumped(Some(&playing), false, s(5), t + s(1)));
        assert!(jumped(Some(&playing), false, s(10), t + s(5)));
        assert!(jumped(Some(&paused), false, s(30), t + s(60)));
        // Not while a song loads, nor before anything was sent.
        assert!(!jumped(Some(&playing), true, s(0), t + s(1)));
        assert!(!jumped(None, false, s(30), t));
    }

    #[test]
    fn position_is_sent_as_it_goes_where_the_os_keeps_it_still() {
        let t = Instant::now();
        let playing = Sent { playing: true, pos: s(10), at: t };
        assert!(!stale(Some(&playing), true, s(15), t + s(5), false));
        assert!(stale(Some(&playing), true, Duration::from_millis(15_100), t + s(5), false));
        // A seek further than that still goes.
        assert!(stale(Some(&playing), true, s(60), t + s(1), false));
        assert_eq!(playing.shown(t + s(5), false), s(10));
        assert_eq!(playing.shown(t + s(5), true), s(15));
    }

    #[test]
    fn decodes_ios_media_events() {
        assert_eq!(decode_ios_event(0, 0.0), Some(MediaControlEvent::Play));
        assert_eq!(decode_ios_event(1, 0.0), Some(MediaControlEvent::Pause));
        assert_eq!(decode_ios_event(2, 0.0), Some(MediaControlEvent::Toggle));
        assert_eq!(decode_ios_event(3, 0.0), Some(MediaControlEvent::Next));
        assert_eq!(decode_ios_event(4, 0.0), Some(MediaControlEvent::Previous));
        assert_eq!(decode_ios_event(5, 0.0), Some(MediaControlEvent::Stop));
        assert_eq!(decode_ios_event(6, 0.0), Some(MediaControlEvent::SetPosition(MediaPosition(Duration::ZERO))));
        assert_eq!(decode_ios_event(6, 42.5), Some(MediaControlEvent::SetPosition(MediaPosition(Duration::from_millis(42_500)))));
        assert_eq!(decode_ios_event(7, 15.0), Some(MediaControlEvent::SeekBy(SeekDirection::Forward, s(15))));
        assert_eq!(decode_ios_event(8, 15.0), Some(MediaControlEvent::SeekBy(SeekDirection::Backward, s(15))));
        assert_eq!(decode_ios_event(7, 0.0), Some(MediaControlEvent::Seek(SeekDirection::Forward)));
        assert_eq!(decode_ios_event(8, 0.0), Some(MediaControlEvent::Seek(SeekDirection::Backward)));
        #[cfg(target_os = "ios")]
        assert_eq!(decode_ios_event(9, 0.0), Some(MediaControlEvent::SessionInterrupted));

        // Reject invalid codes and non-finite / negative / overflowing positions.
        assert_eq!(decode_ios_event(10, 0.0), None);
        assert_eq!(decode_ios_event(u32::MAX, 0.0), None);
        assert_eq!(decode_ios_event(6, -1.0), None);
        assert_eq!(decode_ios_event(6, f64::NAN), None);
        assert_eq!(decode_ios_event(6, f64::INFINITY), None);
        assert_eq!(decode_ios_event(6, f64::NEG_INFINITY), None);
        assert_eq!(decode_ios_event(6, f64::MAX), None);
        assert_eq!(decode_ios_event(7, -5.0), None);
        assert_eq!(decode_ios_event(8, f64::NAN), None);
    }

    #[derive(Debug, PartialEq)]
    struct RecordedMeta {
        title: Option<String>,
        artist: Option<String>,
        album: Option<String>,
        cover: Option<String>,
        duration_secs: f64,
    }

    static META_LOG: Mutex<Vec<RecordedMeta>> = Mutex::new(Vec::new());
    static PLAY_LOG: Mutex<Vec<(u8, f64)>> = Mutex::new(Vec::new());
    static ACTIVE_COUNT: Mutex<u32> = Mutex::new(0);

    fn read_opt_cstr(p: *const c_char) -> Option<String> {
        (!p.is_null()).then(|| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
    }

    extern "C" fn fake_set_metadata(title: *const c_char, artist: *const c_char, album: *const c_char, cover: *const c_char, duration_secs: f64) {
        META_LOG.lock().unwrap().push(RecordedMeta {
            title: read_opt_cstr(title),
            artist: read_opt_cstr(artist),
            album: read_opt_cstr(album),
            cover: read_opt_cstr(cover),
            duration_secs,
        });
    }

    extern "C" fn fake_set_playback(playing: u8, elapsed_secs: f64) {
        PLAY_LOG.lock().unwrap().push((playing, elapsed_secs));
    }

    extern "C" fn fake_ensure_active() {
        *ACTIVE_COUNT.lock().unwrap() += 1;
    }

    #[test]
    fn ios_bridge_round_trips() {
        META_LOG.lock().unwrap().clear();
        PLAY_LOG.lock().unwrap().clear();
        *ACTIVE_COUNT.lock().unwrap() = 0;

        // Unregistered callbacks are safe no-ops.
        ios::ytm_rs_register_ios_media(None, None, None);
        let sample = Track {
            title: "One More Time".into(),
            artist: "Daft Punk".into(),
            album: Some("Discovery".into()),
            cover: Some("file:///tmp/cover.jpg".into()),
            listed: true,
            len: Some(s(320)),
        };
        ios::set_metadata(&sample);
        ios::set_playback(true, s(12));
        ios::ensure_active();
        assert!(META_LOG.lock().unwrap().is_empty());

        // Registered callbacks receive exact values and NULL for absent optional fields.
        ios::ytm_rs_register_ios_media(Some(fake_set_metadata), Some(fake_set_playback), Some(fake_ensure_active));
        ios::set_metadata(&sample);
        let bare = Track {
            title: "Untitled\0Song".into(),
            artist: "Unknown".into(),
            album: None,
            cover: None,
            listed: false,
            len: None,
        };
        ios::set_metadata(&bare);
        ios::ensure_active();
        ios::set_playback(true, Duration::from_millis(12_500));
        ios::set_playback(false, s(30));

        assert_eq!(
            *META_LOG.lock().unwrap(),
            vec![
                RecordedMeta {
                    title: Some("One More Time".into()),
                    artist: Some("Daft Punk".into()),
                    album: Some("Discovery".into()),
                    cover: Some("file:///tmp/cover.jpg".into()),
                    duration_secs: 320.0,
                },
                RecordedMeta {
                    title: Some("UntitledSong".into()),
                    artist: Some("Unknown".into()),
                    album: None,
                    cover: None,
                    duration_secs: -1.0,
                },
            ]
        );
        assert_eq!(*PLAY_LOG.lock().unwrap(), vec![(1, 12.5), (0, 30.0)]);
        assert_eq!(*ACTIVE_COUNT.lock().unwrap(), 1);

        // Events flow through the attached handler; invalid ones are dropped.
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        ios::attach(move |ev| g.lock().unwrap().push(ev));
        ios::ytm_rs_ios_media_event(0, 0.0);
        ios::ytm_rs_ios_media_event(6, 88.0);
        ios::ytm_rs_ios_media_event(99, 0.0);
        ios::ytm_rs_ios_media_event(6, -3.0);
        assert_eq!(
            *got.lock().unwrap(),
            vec![
                MediaControlEvent::Play,
                MediaControlEvent::SetPosition(MediaPosition(s(88))),
            ]
        );

        ios::ytm_rs_register_ios_media(None, None, None);
    }
}
