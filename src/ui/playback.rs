//! キューの再生: 曲の開始、Next と Back、一時停止と seek、切れた
//! download の再開、SponsorBlock、曲に付随する art と lyrics、そして
//! 起動間やデバイス間で保持される session。

use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::audio::AudioCmd;
use crate::backend::{self, Req};
use crate::link::Link;
use crate::lyrics::Lyrics;
use crate::model::Track;

use super::queue::QueueFill;
use super::{App, PlayingAs, Repeat, Session, Sleep, StagedNext, jam, lyric_prefs, widgets};

impl App {
    pub fn current(&self) -> Option<&Track> {
        self.queue.current()
    }

    /// 現在の曲に表示する lyrics: まず曲側の選択、次に listener の順序。
    fn lyric_choice(&self) -> Option<&Lyrics> {
        let (id, set) = self.lyrics.as_ref()?;
        set.get(self.lyric_prefs.choose(id, set)?)
    }

    /// Lyrics は読み込まれたが、有効な source のいずれにも存在しない。
    pub(super) fn no_lyrics(&self) -> bool {
        self.lyrics.is_some() && self.lyric_choice().is_none()
    }

    /// 表示中の source の romanization/translation を一度だけ要求する。それらが on で、
    /// lyrics に含まれないものが必要な行がある場合。
    pub(super) fn request_lyric_extras(&mut self) {
        if !(self.show_roman || self.show_trans) {
            return;
        }
        let Some(l) = self.lyric_choice() else { return };
        let Some((id, _)) = &self.lyrics else { return };
        let target = self.lyric_prefs.target.clone();
        let want = (id.clone(), l.provider.key().to_owned(), target.clone());
        if self.extras_asked.as_ref() == Some(&want) {
            return;
        }
        let needs = l.lines.iter().any(|x| {
            !x.instrumental
                && !x.text.trim().is_empty()
                && ((self.show_roman && x.romanization.is_none() && crate::translate::non_latin(&x.text))
                    || (self.show_trans && lyric_prefs::shipped_translation(x, &target).is_none()))
        });
        let req = needs.then(|| Req::LyricsExtras {
            video_id: id.clone(),
            source: l.provider.key().to_owned(),
            lines: l.lines.iter().map(|x| if x.instrumental { String::new() } else { x.text.clone() }).collect(),
            lang: l.language.clone(),
            target,
        });
        self.extras_asked = Some(want);
        if let Some(r) = req {
            self.backend.request(r);
        }
    }

    pub(super) fn current_id(&self) -> Option<&str> {
        self.current().map(|t| t.id.as_str())
    }

    /// 現在の music video の代わりに立つ song version、または music video が
    /// 現在の曲の代わりに立つもの。それが付随した play 専用であり、新しい play や、
    /// その下で変更された queue は、それを置き去りにする。
    pub(super) fn playing_as(&self) -> Option<&Track> {
        self.playing_as.as_ref().filter(|p| p.generation == self.generation && self.current_id() == Some(p.listed.as_str())).map(|p| &p.song)
    }

    /// 実際に再生されるもの: 現在の track、またはその代わりに立つ song version。
    /// Lyrics、SponsorBlock、Last.fm、Discord、media controls、Now playing の actions は
    /// これに従う (timing、長さ、title は upload 自体のもの)。lists と queue は
    /// 掲載どおりの track を保持する。
    pub(super) fn playing_track(&self) -> Option<&Track> {
        self.playing_as().or(self.current())
    }

    /// 再生中のものに対する heart。YouTube Music は music video の like とその
    /// song の like を別々に保持するため、like された music video は song version 再生中も heart を保持する。
    pub(super) fn heard_liked(&self) -> bool {
        [self.playing_as(), self.current()].into_iter().flatten().any(|t| self.liked.contains(&t.id))
    }

    pub(super) fn playing_id(&self) -> Option<&str> {
        self.playing_track().map(|t| t.id.as_str())
    }

    /// 曲の row や card が点灯する ids と、それを click すると再開ではなく
    /// 一時停止する対象: 掲載どおりの track と、その代わりに立つもの。
    pub(super) fn playing_song(&self) -> widgets::PlayingSong {
        let id = |t: Option<&Track>| t.map(|t| t.id.clone());
        widgets::PlayingSong([id(self.current()), id(self.playing_as())])
    }

    /// scrobbles 用の再生中の曲: music video の代わりに立つ song version、または
    /// music video が代わりに立つ曲。
    pub(super) fn heard_song(&self) -> Option<&Track> {
        self.playing_as().filter(|t| !t.has_video()).or(self.current())
    }

    /// 現在の track をそれ自体として再び再生し、stand-in の現在位置から始める: 曲ではなく music
    /// video (jam では全員が host の正確な upload を再生する)、または music video ではなく
    /// 曲。
    pub(super) fn play_listed_upload(&mut self) {
        if self.playing_as().is_none() {
            return;
        }
        let at = shifted(self.current_at(), -self.video_offset());
        self.playing_as = None;
        if self.playing() || self.buffering {
            self.play_current_at(at, false);
        } else {
            self.resume_at = Some(at);
        }
    }

    fn wants_song_version(&self, t: &Track) -> bool {
        self.play_songs && !self.show_video && t.music_video && !self.jam.active()
    }

    /// `t` が、その song version として再生すべき music video である場合。jam では対象外: そこでは全員が
    /// host の正確な upload を host の position で再生する。
    pub(super) fn song_of(&self, t: &Track) -> Option<Track> {
        self.wants_song_version(t).then(|| t.clone())
    }

    pub(super) fn playing(&self) -> bool {
        self.audio.status.playing.load(Ordering::Relaxed)
    }

    /// 背景と accent 用に現在の曲の art を取得する。
    pub(super) fn request_art(&mut self) {
        let Some(track) = self.current() else { return };
        if self.art_key.as_deref() == Some(track.id.as_str()) && !self.art_uncovered {
            return;
        }
        // cover がない場合も要求する: 回答により前の曲の colours が取り除かれる。
        let (key, url) = (track.id.clone(), backend::art_url(track));
        self.backend.request(Req::Art { key, url });
    }

    pub(super) fn play_list(&mut self, tracks: Vec<Track>, start: usize) {
        self.play_list_filling(tracks, start, None);
    }

    /// `fill`: queue はまだ読み込み中の playlist であり、他の曲が続く。
    pub(super) fn play_list_filling(&mut self, tracks: Vec<Track>, start: usize, fill: Option<QueueFill>) {
        // link から開かれた曲など: explicit でない次の曲があれば、それを再生する。
        let hidden = tracks.get(start).is_some_and(|t| self.hide_explicit && t.explicit);
        // Shuffle は次の list でも on のままにする (#376)。ただし他人の jam ではそうせず、その
        // shuffle は host のものである。
        let played = if self.jam.guest() { self.queue.replace(tracks, start, fill) } else { self.queue.replace_keeping_shuffle(tracks, start, fill) };
        if hidden {
            self.toast(if played { crate::tr!("status-explicit-skipped") } else { crate::tr!("status-no-clean-tracks") });
        }
        self.start_queue(played);
        if played {
            self.smart_mix();
        }
    }

    /// radio が続くための `t` のみ: radio の順序は独自であるため、shuffle は off になる。
    pub(super) fn play_for_radio(&mut self, t: Track) {
        let played = self.queue.replace(vec![t], 0, None);
        self.start_queue(played);
    }

    /// `tracks` を shuffle して再生し、shuffle を on にする。`fill` は `play_list_filling` と同様。
    pub(super) fn play_shuffled(&mut self, tracks: Vec<Track>, fill: Option<QueueFill>) {
        let hidden = self.hide_explicit && !tracks.is_empty() && tracks.iter().all(|t| t.explicit);
        let played = self.queue.replace_shuffled(tracks, fill);
        if played {
            super::jam::queue_came_back(self);
        }
        if hidden {
            self.toast(crate::tr!("status-no-clean-tracks"));
        }
        self.start_queue(played);
        self.smart_mix();
    }

    /// Smart shuffle: shuffle が on のとき、再生中の曲から radio を取得し、それが来たら
    /// queue に混ぜる (`Queue::mix_in` を参照)。
    pub(super) fn smart_mix(&mut self) {
        if !self.smart_shuffle || !self.queue.shuffled() || self.jam.guest() {
            return;
        }
        let Some(t) = self.current().cloned() else { return };
        self.smart_seed = Some(t.id.clone());
        self.backend.request(Req::Radio { song_of: self.song_of(&t), seed: t.id, smart: true });
    }

    /// queue が置換された (`played`): その曲が開始する。
    fn start_queue(&mut self, played: bool) {
        if !played {
            return;
        }
        super::jam::queue_replaced(self, false);
        self.drop_pending_play();
        self.picked = true;
        self.play_current();
        // phone では、曲を正しく開始すると画面を引き継ぎ (Now Playing が
        // 下からせり上がるように)、tap 元の page の背後で静かに再生するのではない。
        // resume/pause toggle (`toggle`、`TogglePlay`) は対象外であり、それらは
        // ここを通らない。また desktop でも対象外であり、そこでは mini player がその場に留まる方が
        // 依然として望ましい default である。
        if self.narrow {
            self.np_open = true;
        }
    }

    /// 再生されようとしていたものは再生されない: 代わりに別のものが再生される。
    pub(super) fn drop_pending_play(&mut self) {
        self.play_pending = None;
        self.link_pending.take_if(|l| matches!(l, Link::Song { .. }));
    }

    /// 前回 session の queue を、保存された position で一時停止した状態に戻し、audio は読み込まない。
    pub(super) fn restore_session(&mut self, json: &str) {
        let Ok(s) = serde_json::from_str::<Session>(json) else { return };
        let Some(track) = s.queue.get(s.index).cloned() else { return };
        // 現在は非表示になっている曲で停止した: 引き継ぐものはない。
        if self.hide_explicit && track.explicit {
            return;
        }
        self.queue.adopt(s.queue, s.index, s.unshuffled);
        self.queue.restore_mixed(s.mixed);
        let shown = s.playing_as.clone().unwrap_or_else(|| track.clone());
        self.playing_as = s.playing_as.map(|song| PlayingAs { generation: self.generation, listed: track.id.clone(), song });
        let dur = shown.duration.map_or(s.duration_ms, |d| d as u64 * 1000);
        self.audio.status.duration_ms.store(dur, Ordering::Relaxed);
        self.audio.status.position_ms.store(s.position_ms, Ordering::Relaxed);
        self.resume_at = Some(Duration::from_millis(s.position_ms));
        self.listened_at = s.listened_at;
        self.request_art();
        self.show_in_media(&shown);
        self.backend.request(Req::Lyrics(shown));
    }

    /// app 開始時、および再生中のものがない状態で window が focus に戻るたびに、
    /// デバイス間で YouTube Music が保持する queue を要求する。これにより phone で開始した曲を
    /// ここで引き継げるようにする。
    pub(super) fn sync_server_queue(&mut self, refocused: bool, now: f64) {
        if self.playing() {
            self.listened_at = crate::unix_secs();
        }
        let idle = !self.playing() && !self.buffering && !self.jam.active() && self.smoke.is_none();
        let due = self.queue_checked.is_none_or(|t| refocused && now - t > 60.0);
        if self.logged_in && idle && due && std::env::var_os("YTM_SMOKE").is_none() {
            self.queue_checked = Some(now);
            self.backend.request(Req::ServerQueue);
        }
    }

    /// 別の device で再生されていたものを、復元された session のようにその開始位置で一時停止して引き継ぐ。
    /// ただし、それがここで何かが再生された後に再生された場合に限る。
    pub(super) fn adopt_server_queue(&mut self, q: crate::ytm::ServerQueue) {
        let Some(track) = q.tracks.get(q.index).cloned() else { return };
        let idle = !self.playing() && !self.buffering && !self.jam.active();
        // 1 分の余裕: この app 自体の再生もその queue に届く。
        let hidden = self.hide_explicit && track.explicit;
        if !idle || hidden || q.watched_at <= self.listened_at + 60 || self.current_id() == Some(track.id.as_str()) {
            return;
        }
        log::info!("picking up {} from another device ({} in its queue)", track.id, q.tracks.len());
        self.note_where_left();
        self.left_from = None;
        self.queue.adopt(q.tracks, q.index, None);
        self.ended = false;
        // 新しい play ではない: 古い song version が video と共に戻ってはならない。
        self.playing_as = None;
        self.queue_source = None;
        self.listened_at = q.watched_at;
        self.audio.send(AudioCmd::Stop);
        self.hold_at_start(&track);
        self.toast(crate::tr!("status-track-from-device", title = track.title.as_str()));
    }

    /// `track` (現在のもの) は audio を読み込まず、その開始位置で一時停止して待機する: Play
    /// により新しい play として開始する。
    fn hold_at_start(&mut self, track: &Track) {
        self.audio.status.duration_ms.store(track.duration.map_or(0, |d| d as u64 * 1000), Ordering::Relaxed);
        self.audio.status.position_ms.store(0, Ordering::Relaxed);
        self.resume_at = Some(Duration::ZERO);
        self.resume_counts = true;
        self.request_art();
        self.show_in_media(track);
        self.backend.request(Req::Lyrics(track.clone()));
    }

    /// sleep timer を設定する。または `None` で解除する。
    pub(super) fn set_sleep(&mut self, sleep: Option<Sleep>) {
        self.sleep = sleep;
        self.audio.status.stop_at_end.store(sleep == Some(Sleep::SongEnd), Ordering::Relaxed);
        self.audio.send(AudioCmd::SleepAt(match sleep {
            Some(Sleep::At(at)) => Some(at),
            _ => None,
        }));
    }

    /// 毎 frame: 発動した timer は終了する (audio thread が一時停止した)。また jam は
    /// それを解除する。一時停止すると jam の全員が一時停止するためである。
    pub(super) fn sync_sleep(&mut self) {
        match self.sleep {
            Some(_) if self.jam.active() => self.set_sleep(None),
            Some(Sleep::At(at)) if at <= std::time::Instant::now() => {
                self.sleep = None;
                // audio thread の一時停止は、まだ読み込み中の曲を抑えない: それは到着したら
                // 開始してしまう。解除し、Play のためにいた場所で待機させる。
                if self.buffering {
                    let at = self.audio.status.position();
                    self.generation += 1;
                    self.audio.status.wanted_gen.store(self.generation, Ordering::Relaxed);
                    self.audio.send(AudioCmd::Stop);
                    self.seek_drag = None;
                    self.resume_counts = at.is_zero();
                    self.hold_interrupted_track(at);
                }
            }
            _ => {}
        }
    }

    /// 曲が sleep timer をその終了に設定した状態で終わった: 次の曲はその
    /// 開始位置で一時停止して待機する (Repeat one の場合、または queue の最後では、この曲がそうなる)。
    pub(super) fn sleep_at_song_end(&mut self) {
        self.set_sleep(None);
        // まだ読み込み中の playlist で到着済みのものの最後では、`advance` は残りが到着したときに queue が
        // 再生を続けるよう印を付ける: sleep 中はそうしないため、代わりにこの曲が待機する。
        if !self.repeats_one() && !self.queue.advance() {
            self.queue.started();
        }
        self.playing_as = None;
        let Some(track) = self.current().cloned() else { return };
        self.hold_at_start(&track);
    }

    pub(super) fn session_json(&self) -> Option<String> {
        let (queue, index) = self.queue.saved()?;
        serde_json::to_string(&Session {
            queue: queue.to_vec(),
            index,
            unshuffled: self.queue.saved_order(),
            mixed: self.queue.saved_mixed(),
            position_ms: self.audio.status.position().as_millis() as u64,
            duration_ms: self.audio.status.duration_ms.load(Ordering::Relaxed),
            listened_at: if self.playing() { crate::unix_secs() } else { self.listened_at },
            playing_as: self.playing_as().cloned(),
        })
        .ok()
    }

    /// 曲の download が途中で失敗した: 早期に終了させて次の曲へ skip させるのではなく、新しい
    /// stream から停止した場所で再開する。それが繰り返し
    /// 失敗する場合は、その曲に留まり、そこから再開できる状態にする。
    pub(super) fn recover(&mut self, at: Duration, failure: crate::stream::DownloadFailure) {
        const MAX_RECOVERIES: u32 = 3;
        let reason = failure.reason;
        if failure.offer_backup && self.offer_backup_stream(at) {
            log::warn!("playback interrupted at {at:?} ({reason}); offering the backup stream");
            return;
        }
        if self.recoveries < MAX_RECOVERIES {
            self.recoveries += 1;
            log::warn!("playback interrupted at {at:?} ({reason}); reopening (try {})", self.recoveries);
            self.play_current_at(at, false);
            return;
        }
        log::warn!("playback interrupted at {at:?} ({reason}); giving up");
        self.hold_interrupted_track(at);
        let title = self.current().map(|t| t.title.clone()).unwrap_or_default();
        self.toast(crate::tr!("status-track-disconnected", title = title.as_str()));
    }

    pub(super) fn offer_backup_stream(&mut self, at: Duration) -> bool {
        use super::BackupPrompt;
        if self.backup_stream || self.backup_prompt == BackupPrompt::Dismissed || self.jam.guest() || self.current().is_none() {
            return false;
        }
        self.backup_prompt = BackupPrompt::Open;
        self.skip_streak = 0;
        self.recoveries = 0;
        self.audio.send(AudioCmd::Pause);
        self.hold_interrupted_track(at);
        true
    }

    fn hold_interrupted_track(&mut self, at: Duration) {
        // Stop は position も 0:00 に reset する。
        self.audio.status.position_ms.store(at.as_millis() as u64, Ordering::Relaxed);
        self.resume_at = Some(at);
        self.buffering = false;
    }

    pub(super) fn play_current(&mut self) {
        self.recoveries = 0;
        self.play_current_at(Duration::ZERO, true);
    }

    /// 現在の track を開始し、`at` から直接開くことで、まず 0:00 から何も再生されないようにする。
    /// `report`: account の履歴に対する新しい play (前回 session の曲の引き継ぎではない)。
    pub(super) fn play_current_at(&mut self, at: Duration, report: bool) {
        self.start_current(at, report, false);
    }

    /// 表示中の video (存在する場合): 再生中の music video、または曲の switch で選択されたもの。
    /// Lyrics は曲に timing が合わせられているため、それには付随しない。
    pub(super) fn shown_video(&self) -> Option<&Track> {
        let t = self.playing_track().filter(|t| t.has_video() && !self.jam.active())?;
        (self.show_video || self.playing_as().is_some()).then_some(t)
    }

    /// Song/Video switch が選択済みとして示すもの: 曲では、その music video が代わりに
    /// 再生されるかどうか。video では、Video preference。
    pub(super) fn video_picked(&self) -> bool {
        match self.current() {
            Some(t) if !t.has_video() => self.playing_as().is_some(),
            _ => self.show_video,
        }
    }

    /// 現在の曲の music video で、その Song/Video switch 用である。初めて
    /// 必要になったときに要求し、曲ごとに一度だけ行う。
    pub(super) fn song_video(&mut self) -> Option<&crate::ytm::MusicVideo> {
        let t = self.current().filter(|t| !t.has_video() && !self.jam.active())?;
        if !self.music_videos.contains_key(&t.id) {
            let t = t.clone();
            if self.music_videos.len() >= 1000 {
                self.music_videos.clear();
            }
            if let Some(id) = &t.stands_for {
                // YouTube で like され、一致した曲として掲載された video: その video はそれ自体のものである。
                let video = Track { id: id.clone(), video: true, stands_for: None, ..t.clone() };
                self.music_videos.insert(t.id, Some(crate::ytm::MusicVideo { video, offset_ms: 0 }));
            } else {
                self.music_videos.insert(t.id.clone(), None);
                self.backend.request(Req::MusicVideo(t));
                return None;
            }
        }
        let found = self.current().and_then(|t| self.music_videos.get(&t.id))?.as_ref()?;
        (!(self.hide_explicit && found.video.explicit)).then_some(found)
    }

    /// 現在の track の位置: 待機中の開始位置 (一時停止中に
    /// switch が行われた場合)、または player の position。
    fn current_at(&self) -> Duration {
        self.resume_at.unwrap_or_else(|| self.audio.status.position())
    }

    /// 現在の曲のために再生される music video が、曲よりどれだけ先行しているか。
    fn video_offset(&self) -> i64 {
        let (Some(song), Some(video)) = (self.current(), self.playing_as()) else { return 0 };
        self.music_videos.get(&song.id).and_then(Option::as_ref).filter(|m| m.video.id == video.id).map_or(0, |m| m.offset_ms)
    }

    /// その video からその song version へ、ほぼ同じ場所で移る。
    pub(super) fn play_song_version(&mut self) {
        let at = self.audio.status.position();
        if self.playing() || self.buffering {
            self.start_current(at, false, true);
        } else {
            self.resume_at = Some(at);
            self.resume_as_song = true;
        }
    }

    /// 曲からその music video へ、曲内の同じ場所で移る: video は
    /// video に対する song version と同様にその代わりに立つため、同じ play である。
    pub(super) fn play_music_video(&mut self) {
        if self.playing_as().is_some() {
            return;
        }
        let Some(found) = self.song_video().cloned() else { return };
        let Some(listed) = self.current_id().map(str::to_owned) else { return };
        let at = shifted(self.current_at(), found.offset_ms);
        self.playing_as = Some(PlayingAs { generation: self.generation, listed, song: found.video });
        if self.playing() || self.buffering {
            self.start_current(at, false, true);
        } else {
            self.resume_at = Some(at);
        }
    }

    /// `swap`: `at` から、その song version または music video として続く同じ play。
    fn start_current(&mut self, at: Duration, report: bool, swap: bool) {
        let swap = std::mem::take(&mut self.resume_as_song) || swap;
        let picked = std::mem::take(&mut self.picked) && std::env::var_os("YTM_SMOKE").is_none();
        self.note_where_left();
        // 再生が始まったら再度記録する: 開始に失敗したものはどこにも到達していない。
        self.left_from = None;
        let Some(track) = self.current().cloned() else { return };
        // 長い track を再度選択すると、残した場所から再開する (jam では対象外であり、そこでは
        // host の position で再生する)。Next、queue、radio から来た場合は最初から始める。
        let resumed = (picked && at.is_zero() && report && !swap && !self.jam.active()).then(|| self.resume.at(&track.id)).flatten();
        let at = resumed.unwrap_or(at);
        // 曲の途中からの引き継ぎ (resume、切れた download): position は
        // 再生されていた song version のものであるため、それが続く。music video はそのままである。
        // 曲の music video も同様である。
        let carried = if (at.is_zero() && !swap) || self.jam.active() { None } else { self.playing_as().cloned() };
        self.queue.started();
        self.clear_staged();
        self.resume_at = None;
        self.resume_counts = false;
        self.ended = false;
        let before = self.generation;
        self.generation = self.alloc_generation();
        // 続いている同じ play (切れた download、曲と交換された video):
        // Last.fm と ListenBrainz はそれを認識しており、scrobble 済みの場合もある。
        if !report
            && let Some((g, _)) = &mut self.scrobble
            && *g == before
        {
            *g = self.generation;
        }
        self.audio.status.wanted_gen.store(self.generation, Ordering::Relaxed);
        let shown = carried.clone().unwrap_or_else(|| track.clone());
        self.audio.status.duration_ms.store(shown.duration.map_or(0, |d| d as u64 * 1000), Ordering::Relaxed);
        // 次の曲へ移る曲は crossfade する (Next も、それが on の場合はそうする)。
        // 戻る場合や曲を選択する場合は切り替わる。
        self.audio.send(if self.handoff && at.is_zero() { AudioCmd::Handoff } else { AudioCmd::Stop });
        self.audio.send(AudioCmd::Warm);
        self.buffering = true;
        self.seek_drag = None;
        // 引き継がれた song version にはその music video が付随し、曲が再生できない場合はそれが再生される。
        let song_of = if carried.is_none() && (at.is_zero() || swap) { self.song_of(&track) } else { None };
        self.playing_as = carried.clone().map(|song| PlayingAs { generation: self.generation, listed: track.id.clone(), song });
        self.backend.request(Req::Play { video_id: track.id.clone(), generation: self.generation, at, report, song_of, song: carried });
        self.show_in_media(&shown);
        if let Some(m) = &mut self.media {
            m.start(at);
        }
        // Background art は track に従い、lyrics と segments は再生されるものに従う。
        self.request_art();
        self.refresh_lyrics(shown);
        self.top_up();
        if let Some(at) = resumed {
            self.toast(crate::tr!("status-resumed-at", time = super::fmt_time(at.as_secs() as u32)));
        }
    }

    /// 再生中の track が残された場所であり、長いものが次回そこから再開するためのもの。
    /// まだ読み込み中の間は対象外であり、それはまだどこにも到達していない。また jam の guest でも対象外であり、
    /// それは host の position で再生する。
    pub(super) fn note_where_left(&mut self) {
        let Some(id) = self.left_from.clone() else { return };
        let at = self.current_at().as_secs() as u32;
        let duration = (self.audio.status.duration_ms.load(Ordering::Relaxed) / 1000) as u32;
        if self.buffering || duration == 0 || self.jam.guest() {
            return;
        }
        self.resume.note(&id, at, duration);
    }

    /// 再生中の track が最後まで再生された: 次回は最初から開始する。
    pub(super) fn left_at_end(&mut self) {
        if let Some(id) = self.left_from.take() {
            self.resume.forget(&id);
        }
    }

    /// system の media controls 用の再生中の track の title、artist、長さであり、
    /// 掲載された track の art を伴う (app が表示するものでもある)。
    pub(super) fn show_in_media(&mut self, shown: &Track) {
        let Some(track) = self.current().cloned() else { return };
        let Some(m) = &mut self.media else { return };
        // Windows は独自に cover URL を取得し、独自の proxy 設定のみを経由する。
        // iOS は常に download された local file を読む (MediaSession.swift)。
        let by_url = !cfg!(target_os = "ios") && matches!(crate::proxy::active(), crate::proxy::Setting::System);
        let art = backend::art_url(&track);
        m.set_track(&shown.title, &shown.artist_line(), shown.album.as_ref().map(|a| a.name.as_str()), art.as_deref().filter(|_| by_url), shown.duration);
        if !by_url && let Some(url) = art {
            self.fetch_media_cover(track.id.clone(), url);
        }
    }

    /// timing が独自である `playing` 用の Lyrics と SponsorBlock segments。
    pub(super) fn refresh_lyrics(&mut self, playing: Track) {
        self.lyrics = None;
        self.lyrics_extras = None;
        self.extras_asked = None;
        self.lyric_view.reset();
        self.backend.request(Req::Lyrics(playing));
        self.segments = None;
        self.request_segments();
    }

    /// 現在再生中の track の lyrics を再取得する (例: LyricSlide files が変更された後)。
    pub(super) fn reload_current_lyrics(&mut self) {
        if let Some(playing) = self.current().cloned() {
            self.lyrics = None;
            self.lyrics_extras = None;
            self.extras_asked = None;
            self.lyric_view.reset();
            self.backend.request(Req::Lyrics(playing));
        }
    }

    /// autoplay が最後で止まらないよう queue を補充し続ける。まだ読み込み中の playlist が
    /// 優先される。
    pub(super) fn top_up(&mut self) {
        if self.autoplay && !self.radio_pending && !self.jam.guest() && self.queue.fill.is_none() && self.queue.at_end() && self.queue.repeat != Repeat::All
            && let Some(t) = self.current().cloned()
        {
            self.radio_pending = true;
            self.backend.request(Req::Radio { song_of: self.song_of(&t), seed: t.id, smart: false });
        }
    }

    pub(crate) fn set_eq(&self) {
        self.audio.set_eq(self.eq_on, &self.eq_gains, self.eq_no_clip);
    }

    /// 毎 frame: jam の開始や終了でも変化する。jam では通常であり、そこでは
    /// 全員が同じ瞬間に同じ曲を聴く。pitch を保持して高速化する場合、
    /// transpose には下限があり、そこで保持されるため、表示されるものが聴こえるものになる。
    pub(super) fn sync_tempo(&mut self) {
        let normal = self.jam.active() || !self.tempo_on;
        if !normal {
            self.transpose = self.transpose.max(crate::audio::tempo::lowest_semitones(self.speed, self.keep_pitch));
        }
        self.audio.set_speed(if normal { 1.0 } else { self.speed });
        self.audio.set_keep_pitch(self.keep_pitch);
        self.audio.set_pitch(if normal { 0 } else { self.transpose });
    }

    /// Speed または transpose が通常から外れたかどうか。
    pub(super) fn tempo_changed(&self) -> bool {
        (self.speed - 1.0).abs() > 0.001 || self.transpose != 0
    }

    pub(crate) fn set_crossfade(&mut self) {
        if self.crossfade {
            self.clear_staged();
        }
        self.audio.set_crossfade(if self.crossfade { self.crossfade_secs } else { 0 });
    }

    pub(crate) fn set_gapless(&mut self) {
        if !self.gapless {
            self.clear_staged();
        }
        self.audio.set_gapless(self.gapless);
    }

    fn alloc_generation(&mut self) -> u64 {
        self.gen_counter += 1;
        self.gen_counter
    }

    /// 現在の曲の後に gapless handoff が stage すべき track。まだ読み込み中の playlist の最後では `None` を返す
    /// (`queue.fill.is_some()` の場合)。そこでは `Queue::advance` は
    /// Repeat All で wrap するのではなく、より多くの tracks を待つ。
    fn gapless_next(&self, repeat_one: bool) -> Option<&Track> {
        let track = if repeat_one {
            self.current()
        } else if self.queue.fill.is_some() && self.queue.at_end() {
            None
        } else {
            self.queue.upcoming()
        }?;
        (!(self.hide_explicit && track.explicit)).then_some(track)
    }

    /// gapless handoff のために、現在の曲の終了前に次の track の decoder を stage する。
    pub(super) fn stage_next(&mut self, after: u64) {
        if after != self.generation || !self.gapless || self.crossfade || self.jam.guest() || !self.audio.status.started(after) {
            return;
        }
        // A-B repeat は終了前に戻る: pass のたびに次の曲を取得する必要はない。
        if self.ab_stretch().is_some() {
            return;
        }
        let repeat_one = self.repeats_one();
        let Some(track) = self.gapless_next(repeat_one).cloned() else { return };
        let song_of = self.song_of(&track);
        let generation = self.alloc_generation();
        let fallback_duration_ms = track.duration.map_or(0, |d| d as u64 * 1000);
        self.audio.status.staged_gen.store(generation, Ordering::Release);
        self.staged = Some(StagedNext { after, generation, repeat_one, want_song: song_of.is_some(), track: track.clone(), song: None });
        self.backend.request(Req::StageNext { video_id: track.id, after, generation, song_of, fallback_duration_ms });
    }

    /// stage された gapless の次の track を破棄する (queue、repeat/shuffle、または settings が変更されたとき)。
    pub(super) fn clear_staged(&mut self) {
        if self.staged.take().is_some() {
            self.audio.status.staged_gen.store(0, Ordering::Release);
            self.audio.send(AudioCmd::ClearNext);
        }
    }

    /// 毎 frame: 次に再生されるものが stage された gapless track と一致しなくなったら、それを破棄し、
    /// audio engine が誤ったものを再生しないようにする。
    pub(super) fn sync_staged(&mut self) {
        let Some(staged) = &self.staged else { return };
        let repeat_one = self.repeats_one();
        let expected = self.gapless_next(repeat_one);
        let matches = self.gapless
            && !self.crossfade
            && !self.jam.guest()
            && staged.after == self.generation
            && staged.repeat_one == repeat_one
            && expected.is_some_and(|t| t.id == staged.track.id && self.wants_song_version(t) == staged.want_song);
        if !matches {
            self.clear_staged();
        }
    }

    /// advance 先の queue slot がない、開始済みの gapless track を停止する。
    fn stop_untracked_gapless(&mut self) {
        self.generation = self.alloc_generation();
        self.audio.status.wanted_gen.store(self.generation, Ordering::Relaxed);
        self.audio.send(AudioCmd::Stop);
        if !self.jam.guest() {
            self.ended = self.queue.at_end();
            if self.ended {
                self.top_up();
            }
        }
    }

    /// stage された gapless track `generation` が前の曲の後にシームレスに再生を開始した:
    /// audio player には触れず、queue を advance し、UI/media/lyrics を更新する。
    pub(super) fn on_gapless_advanced(&mut self, generation: u64) {
        self.sync_staged();
        let Some(staged) = self.staged.take().filter(|s| s.generation == generation) else {
            // `clear_staged` が audio thread の gate と競合した: engine は既に
            // 自ら `generation` へ切り替えた (`wanted_gen == generation`)。前の曲が
            // 終了したかのように追いつき、UI と engine が同じ generation に留まるようにする。
            if self.audio.status.wanted_gen.load(Ordering::Relaxed) == generation {
                self.left_at_end();
                let before = self.generation;
                if !self.jam.guest() {
                    if self.repeats_one() {
                        self.play_current();
                    } else {
                        self.next();
                    }
                }
                if self.generation == before {
                    self.stop_untracked_gapless();
                }
            }
            return;
        };
        if !staged.repeat_one && !self.queue.advance() {
            self.stop_untracked_gapless();
            return;
        }
        self.queue.started();
        self.left_at_end();
        self.left_from = self.current().map(|t| t.id.clone());
        self.generation = generation;
        self.recoveries = 0;
        self.skip_streak = 0;
        self.resume_at = None;
        self.resume_counts = false;
        self.ended = false;
        self.buffering = false;
        self.seek_drag = None;
        let track = self.current().cloned().unwrap_or(staged.track);
        let shown = match staged.song {
            Some(song) => {
                let song = Track { album: song.album.or(track.album.clone()), thumbs: if song.thumbs.is_empty() { track.thumbs.clone() } else { song.thumbs }, ..song };
                self.playing_as = Some(PlayingAs { generation, listed: track.id.clone(), song: song.clone() });
                song
            }
            None => {
                self.playing_as = None;
                track
            }
        };
        self.backend.request(Req::GaplessStarted { video_id: shown.id.clone(), generation });
        self.show_in_media(&shown);
        if let Some(m) = &mut self.media {
            m.start(Duration::ZERO);
        }
        self.request_art();
        self.refresh_lyrics(shown);
        self.top_up();
        self.prefetch_next();
    }

    /// それらが非表示の間、`t` は explicit である: 再生されず、toast が理由を示す。
    pub(super) fn explicit_hidden(&mut self, t: &Track) -> bool {
        let hidden = self.hide_explicit && t.explicit;
        if hidden {
            self.toast(crate::tr!("status-explicit-skipped"));
        }
        hidden
    }

    /// Repeat One は曲を replay する。ただし、それらが非表示だったときに
    /// 終了まで残された explicit なものは除く。
    pub(super) fn repeats_one(&self) -> bool {
        self.queue.repeat == Repeat::One && !self.current().is_some_and(|t| self.hide_explicit && t.explicit)
    }

    /// Settings › Playback › Find speakers on your network を適用する: on の場合、speakers が検索
    /// され、off の場合、それらは忘れられ、再生中のものは music を Windows の default
    /// device に戻す。
    pub(super) fn set_local_network(&mut self) {
        use crate::destination::{self, Destination};
        destination::set_allowed(self.local_network);
        if self.local_network {
            destination::discover();
        } else if self.destination.is_remote() {
            self.destination = Destination::default();
            self.destination_name.clear();
            self.audio.send(crate::audio::AudioCmd::SetDestination(Destination::default()));
        }
    }

    /// Explicit な曲が再度非表示または表示された場合: queue にあるものは削除される (再生中のものを除く全て。jam
    /// guest の queue は host のものである)。また YouTube の Restricted Mode は今後
    /// 読み込まれるものに適用される。
    /// Settings › Playback › Show podcasts: Home と library が再度要求される。それらを
    /// 含むかどうかは問わない。
    pub(super) fn set_show_podcasts(&mut self) {
        crate::ytm::set_podcasts(self.show_podcasts);
        if !self.show_podcasts && self.page == super::Page::Library(super::LibTab::Podcasts) {
            self.page = super::Page::Library(super::LibTab::Playlists);
        }
        self.search = None;
        self.home_mood = false;
        self.backend.request(Req::Home(None));
        if self.logged_in {
            self.backend.request(Req::Library);
        }
    }

    /// Settings › Song info: 画面上のものが新しい言語で再度要求される。
    pub(super) fn set_locale(&mut self) {
        self.backend.set_locale(self.locale);
        self.search = None;
        self.scoped.clear();
        self.mood = None;
        self.lists.outdate();
        self.home_mood = false;
        self.backend.request(Req::Home(None));
        if self.logged_in {
            self.backend.request(Req::Library);
        }
    }

    pub(super) fn set_hide_explicit(&mut self) {
        self.queue.hide_explicit = self.hide_explicit;
        self.find.hide_explicit = self.hide_explicit;
        if !self.jam.guest() {
            self.queue.drop_explicit();
            // 先読みされたものが削除された可能性がある。
            self.prefetch_next();
        }
        self.backend.set_hide_explicit(self.hide_explicit, self.restricted_mode);
    }

    /// それが on の場合、再生中の曲について SponsorBlock に問い合わせる。
    pub(super) fn request_segments(&mut self) {
        if !self.sponsorblock || self.segments.is_some() {
            return;
        }
        // 再生されるもの: song version の segments はそれ自体のものである。
        let Some(video_id) = self.playing_id().map(str::to_owned) else { return };
        self.backend.request(Req::Segments { video_id });
    }

    /// playback がその内部に入ったら SponsorBlock segment を飛ばす。最後まで続くものは
    /// 曲を終了させる。jam の guest は、skip を行う host に従う。
    pub(super) fn skip_segments(&mut self, ctx: &egui::Context, now: f64) {
        if !self.sponsorblock || self.jam.guest() || self.resume_at.is_some() || self.buffering || !self.playing() {
            return;
        }
        let Some((id, segs)) = &self.segments else { return };
        // seek は position に反映されるまで少し時間がかかる: 二度送信しない。
        if self.playing_id() != Some(id.as_str()) || now - self.segment_skipped < 1.5 {
            return;
        }
        // stream 自体の長さ: 曲の row のものは別の cut の場合がある (video が再生される場所では曲のもの)。
        // また別の cut に印を付けられた segment は誤って skip する。
        let Some(duration) = self.audio.status.duration().map(|d| d.as_secs_f64()) else { return };
        let pos = self.audio.status.position().as_secs_f64();
        // A-B loop がその中で開始するものではない: 聴くために選択されたものであり、skip するとそこに戻るだけである。
        let from = self.ab_stretch().map(|(start, _)| start);
        let mut segs = segs.iter().filter(|s| s.fits(duration) && !from.is_some_and(|a| a >= s.start && a < s.end));
        let Some(seg) = segs.clone().find(|s| pos >= s.start && pos < s.end - 0.3).copied() else {
            // 他に何も repaint しない場合でも、次のもののために起きる。
            if let Some(next) = segs.find(|s| s.start > pos) {
                ctx.request_repaint_after(Duration::from_secs_f64(next.start - pos + 0.05));
            }
            return;
        };
        self.segment_skipped = now;
        log::info!("sponsorblock: skipping {:.1}–{:.1} s", seg.start, seg.end);
        match self.ab_stretch() {
            // A-B repeat では、その終了位置またはそれを超える位置への skip は、終了に到達した場合と同様にその開始位置へ戻る。
            // それ以外は曲内に留まり、loop 中は曲は終了しない。
            Some((start, end)) if pos >= end || seg.end >= end => self.loop_back(start),
            None if seg.end >= duration - 1.0 => {
                if self.repeats_one() {
                    self.play_current();
                } else {
                    self.next();
                }
            }
            _ => self.audio.send(AudioCmd::Seek(Duration::from_secs_f64(seg.end))),
        }
    }

    /// skipping を即時にするため、現在の track の後に再生されるものを取得する。
    pub(super) fn prefetch_next(&self) {
        if let Some(t) = self.queue.upcoming()
            && self.staged.as_ref().is_none_or(|s| s.track.id != t.id)
        {
            self.backend.request(Req::Prefetch { video_id: t.id.clone(), song_of: self.song_of(t) });
        }
    }

    pub(super) fn next(&mut self) {
        if self.jam.guest() {
            return jam::request(self, crate::jam::Cmd::Skip);
        }
        if !self.queue.advance() {
            return;
        }
        let ending = self.handoff;
        self.handoff = ending || self.crossfade_skips;
        self.play_current();
        self.handoff = ending;
        // Now Playing が開いている間の切り替えは、ジャケットの slide の
        // ヒントとして記録する (`bar_swipe::track_swipe` が消費する)。
        if self.np_open
            && let Some(t) = self.current()
        {
            self.track_slide = Some((t.id.clone(), -1.0));
        }
    }

    pub(super) fn skip_disliked(&mut self) {
        if self.jam.guest() {
            return;
        }
        let generation = self.generation;
        // この track のみが queue にある場合、Repeat all はそれを再び再生する。
        if self.queue.repeat != Repeat::All || self.queue.tracks.len() > 1 || self.queue.fill.is_some() {
            self.next();
        }
        if self.generation == generation {
            // まだ advance 先がない。buffer された play も cancel し、
            // playlist の続きや autoplay queue が到着したら続行する。
            self.note_where_left();
            self.left_from = None;
            self.clear_staged();
            self.generation = self.alloc_generation();
            self.audio.status.wanted_gen.store(self.generation, Ordering::Relaxed);
            self.audio.send(AudioCmd::Stop);
            self.buffering = false;
            self.seek_drag = None;
            self.resume_at = Some(Duration::ZERO);
            self.resume_counts = true;
            self.ended = true;
            self.top_up();
        }
    }

    pub(super) fn prev(&mut self) {
        if self.jam.guest() {
            return jam::request(self, crate::jam::Cmd::Prev);
        }
        if self.audio.status.position() > Duration::from_secs(3) {
            self.seek_to(Duration::ZERO);
            return;
        }
        if self.queue.back() {
            self.play_current();
            // `next` と同様、slide のヒントを記録する。
            if self.np_open
                && let Some(t) = self.current()
            {
                self.track_slide = Some((t.id.clone(), 1.0));
            }
        }
    }

    pub(super) fn seek_to(&mut self, at: Duration) {
        self.seek_wheel_seeked(at.as_secs_f32());
        if self.resume_at.is_some() {
            // 復元されたがまだ読み込まれていない (player が seek するものはない): 代わりに開始 point を移動する。
            self.resume_at = Some(at);
            self.audio.status.position_ms.store(at.as_millis() as u64, Ordering::Relaxed);
        } else {
            self.audio.send(AudioCmd::Seek(at));
        }
    }

    pub(super) fn toggle(&mut self) {
        if self.queue.index.is_none() {
            return;
        }
        if self.jam.guest() {
            return jam::request(self, crate::jam::Cmd::Toggle);
        }
        if let Some(at) = self.resume_at {
            // 前回 session の曲であり、当時開始したときに既に数えられている (ただし別の
            // device のものであった場合は除く)。
            let report = std::mem::take(&mut self.resume_counts);
            self.play_current_at(at, report);
            return;
        }
        let playing = self.playing();
        // media controls は、player が切り替わったら `logic` で追いつく。
        self.audio.send(if playing { AudioCmd::Pause } else { AudioCmd::Resume });
    }

    /// Shuffle button: on にする。または queue を順序に戻して off にする (`Queue::toggle_shuffle` を参照)。
    pub(super) fn toggle_shuffle(&mut self) {
        if self.jam.guest() {
            return self.toast(crate::tr!("jam-host-only-shuffle"));
        }
        // host 独自の順序であり、By listener では元に戻ってしまう。
        self.jam.order = super::jam::Order::Added;
        self.queue.toggle_shuffle();
        self.smart_mix();
        // playlist の次の page を最後で待機しており、この曲の後に曲がある状態。
        if !self.queue.at_end() && self.queue.fill.as_mut().is_some_and(|f| std::mem::take(&mut f.ran_out)) {
            return self.next();
        }
        // Off にすると再生中の曲が最後になる場合があるため、autoplay の曲が今必要になる。
        self.top_up();
        self.prefetch_next();
    }
}

/// `ms` だけ移動した `at`。ただし開始位置より前にはならない。
fn shifted(at: Duration, ms: i64) -> Duration {
    Duration::from_millis((at.as_millis() as i64).saturating_add(ms).max(0) as u64)
}
