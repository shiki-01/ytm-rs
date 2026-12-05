//! Discord、Last.fm、ListenBrainz、remote control、system media controls、app icon、updates、tray。

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::backend;

use super::{App, dev_var, notes, updatable};

impl App {
    pub(super) fn set_discord_enabled(&mut self, enabled: bool) {
        self.discord_enabled = enabled;
        if enabled {
            if self.discord.is_none() {
                self.discord = crate::discord::Discord::spawn();
            }
        } else {
            if let Some(discord) = self.discord.take() {
                discord.set(None);
            }
            self.discord_sent = None;
        }
    }

    /// 再生中の内容を、Discord に渡す形式にしたもの。一時停止中かどうかは問わない。
    pub(super) fn discord_presence(&self) -> Option<crate::discord::Presence> {
        let t = self.playing_track()?;
        let now = crate::unix_ms() as i64;
        // 実時間で計算する。2倍速の曲は長さの半分で終わるためである。
        let speed = self.audio.status.speed() as f64;
        let start_ms = now - (self.audio.status.position().as_millis() as f64 / speed) as i64;
        let dur = (self.audio.status.duration_ms.load(Ordering::Relaxed) as f64 / speed) as i64;
        Some(crate::discord::Presence {
            video_id: t.id.clone(),
            title: t.title.clone(),
            artist: t.artist_line(),
            // upload された曲の artist や album ではない。それらを開けるのは uploader のみである。
            artist_id: t.first_artist_id().filter(|id| !crate::ytm::uploaded(id)).map(str::to_owned),
            album: t.album.as_ref().map(|a| a.name.clone()),
            album_id: t.album.as_ref().and_then(|a| a.id.clone()).filter(|id| !crate::ytm::uploaded(id)),
            art: backend::art_url(t),
            artist_pic: t.first_artist_id().and_then(|id| self.artist_pics.get(id).cloned().flatten()),
            app_icon: self.app_icon,
            start_ms,
            end_ms: (dur > 0).then_some(start_ms + dur),
            paused: !self.playing() || self.buffering,
            jam: self.jam.code().map(crate::jam::share_link),
        })
    }

    /// playback を Discord に反映する。毎 frame 実行しても負荷は低い。card の見た目が変わる場合にのみ送信するためである。
    /// 新しい曲、play/pause、seek、新しい設定などが該当する。
    pub(super) fn sync_discord(&mut self, ctx: &egui::Context) {
        if self.discord.is_none() {
            return;
        }
        self.want_artist_pic();
        let Some(d) = &self.discord else { return };
        // 名前は入力された時点で送信し、1文字ごとには送信しない。Discord には card の変更頻度に
        // 制限があるためである。
        let typing = ctx.memory(|m| m.has_focus(super::presence::name_id()));
        let prefs = &self.discord_prefs;
        let typed;
        let prefs = if typing {
            let name = self.discord_sent.as_ref().and_then(|c| c.name.clone()).unwrap_or_default();
            typed = crate::discord::Prefs { app_name: name, ..prefs.clone() };
            &typed
        } else {
            prefs
        };
        let want = self.discord_presence().filter(|p| !p.paused || prefs.when_paused).map(|p| crate::discord::Card::new(&p, prefs));
        let same = match (&want, &self.discord_sent) {
            (Some(a), Some(b)) => a.same(b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if !same {
            d.set(want.clone());
            self.discord_sent = want;
        }
    }

    /// card の badge に表示される場合に、再生中の artist の画像を一度だけ検索する。
    fn want_artist_pic(&mut self) {
        let p = &self.discord_prefs;
        if p.badge != crate::discord::BadgeShows::Artist || !p.art || p.hide_details {
            return;
        }
        let Some(a) = self.playing_track().and_then(|t| t.artists.iter().find(|a| a.id.is_some())) else { return };
        let id = a.id.clone().unwrap_or_default();
        if !self.artist_pics.contains_key(&id) {
            let name = a.name.clone();
            self.artist_pics.insert(id.clone(), None);
            self.backend.request(backend::Req::ArtistPicture { id, name });
        }
    }

    /// window の title。taskbar と Alt+Tab に表示される。現在の曲、または
    /// 曲がない場合は app 名。mini player が video の間は browser の picture in picture のような名前にする。Wayland では app が自身を他の
    /// window より前面に置けないが、その title (と app 名 ytm-rs) に対する KDE window
    /// rule では可能である。
    pub(super) fn sync_title(&mut self, ctx: &egui::Context) {
        let want = if self.mini.active() && super::mini::video_active() {
            crate::tr!("player-pip").to_owned()
        } else {
            window_title(self.current().map(|t| (t.title.as_str(), t.artist_line())))
        };
        if want != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(want.clone()));
            self.window_title = want;
        }
    }

    /// window が隠れている、最小化されている、または他の window の後ろにあるときに新しい曲が始まった場合の通知 (表示中の mini
    /// 他の window の後ろにあるときに新しい曲が始まった場合の通知 (表示中の mini player は閲覧済みとみなす)。app 内で選んだ曲については対象外で、
    /// 同じ曲の繰り返し (Repeat one) も対象外である。
    pub(super) fn sync_song_notification(&mut self, ctx: &egui::Context) {
        if !self.song_notifications || !self.playing() || self.buffering || !crate::notify::available() {
            return;
        }
        if self.notified.as_ref().is_some_and(|(g, _)| *g == self.generation) {
            return;
        }
        let Some(t) = self.current().cloned() else { return };
        let again = self.notified.as_ref().is_some_and(|(_, id)| *id == t.id);
        self.notified = Some((self.generation, t.id.clone()));
        let focused = ctx.input(|i| i.viewport().focused) != Some(false);
        let seen = !self.window_hidden && (focused || self.mini.showing());
        if again || seen {
            return;
        }
        if self.notifier.is_none() {
            self.notifier = crate::notify::Notifier::spawn();
        }
        let Some(n) = self.notifier.clone() else { return };
        let song = crate::notify::Song {
            title: t.title.clone(),
            artist: t.artist_line(),
            cover: None,
        };
        let (art, id, generation) = (backend::art_url(&t), t.id, self.generation);
        n.expect(generation);
        let dir = self.backend.data_dir().join("notification-cover");
        let http = self.backend.http();
        self.backend.spawn(async move {
            let cover = match art {
                Some(url) => async {
                    let bytes = http.get(&url).timeout(Duration::from_secs(5)).send().await?.error_for_status()?.bytes().await?;
                    // 曲ごとに新しい名前を使う。Windows は path によって古い画像を表示し続けるためである。
                    let _ = std::fs::remove_dir_all(&dir);
                    std::fs::create_dir_all(&dir)?;
                    let path = dir.join(format!("{}.jpg", file_safe(&id)));
                    std::fs::write(&path, &bytes)?;
                    anyhow::Ok(path)
                }
                .await
                .inspect_err(|e| log::debug!("notification cover: {e:#}"))
                .ok(),
                None => None,
            };
            n.show(generation, crate::notify::Song { cover, ..song });
        });
    }

    /// playback を Stream Deck plugin に反映し、設定が有効な間だけ socket を開いたままにする。
    /// 毎 frame でも負荷は低い。snapshot が変わった場合にのみ client へ伝えるためである。
    pub(super) fn sync_remote(&mut self, ctx: &egui::Context) {
        if !self.remote_enabled {
            if self.remote.is_running() {
                self.remote.stop();
            }
            return;
        }
        if !self.remote.is_running() {
            let wake = ctx.clone();
            self.remote.start(move || wake.request_repaint());
        }
        let track = self.playing_track();
        self.remote.publish(crate::remote::Snapshot {
            title: track.map(|t| t.title.clone()).unwrap_or_default(),
            artist: track.map(|t| t.artist_line()).unwrap_or_default(),
            album: track.and_then(|t| t.album.as_ref().map(|a| a.name.clone())),
            cover_url: track.and_then(backend::art_url),
            playing: self.playing(),
            liked: self.heard_liked(),
            repeat: match self.queue.repeat {
                super::Repeat::Off => crate::remote::RepeatMode::Off,
                super::Repeat::All => crate::remote::RepeatMode::All,
                super::Repeat::One => crate::remote::RepeatMode::One,
            },
            shuffle: self.queue.shuffled(),
            volume: (self.audio.volume() * 100.0).round() / 100.0,
            position: self.audio.status.position().as_secs(),
            duration: self.audio.status.duration().map(|d| d.as_secs()).unwrap_or(0),
        });
        // window が隠れている場合があり、他に position を進めるものがない。
        if self.playing() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    /// 再生中の内容を Last.fm と ListenBrainz へ伝え、長さの半分または4分再生された時点で scrobble する
    /// (30秒未満の曲は対象外)。Discord と同様に毎 frame 実行する。
    /// Discord の場合と同様である。
    pub(super) fn sync_scrobbles(&mut self) {
        let result = self.lastfm_result.lock().unwrap().take();
        if let Some(r) = result {
            match r {
                Ok(name) => {
                    self.toast(crate::tr!("settings-lastfm-connected", name = name.as_str()));
                    // 既に何も listen していなかった場合のみ。これにより、この再生が二重に送信されない。
                    if self.listenbrainz_user.is_none() {
                        self.scrobble = None;
                    }
                    self.lastfm_user = Some(name);
                }
                Err(e) => self.toast(crate::tr!("backend-error", operation = "Last.fm", error = e.to_string())),
            }
        }
        let result = self.listenbrainz_result.lock().unwrap().take();
        if let Some(r) = result {
            match r {
                Ok(name) => {
                    self.toast(crate::tr!("settings-listenbrainz-connected", name = name.as_str()));
                    if self.lastfm_user.is_none() {
                        self.scrobble = None;
                    }
                    self.listenbrainz_user = Some(name);
                    self.listenbrainz_token.clear();
                }
                Err(e) => self.toast(crate::tr!("backend-error", operation = "ListenBrainz", error = e.to_string())),
            }
        }
        let (lastfm, listenbrainz) = (self.lastfm_user.is_some(), self.listenbrainz_user.is_some());
        if !lastfm && !listenbrainz {
            return;
        }
        // 曲の switch で選ばれた music video も、その曲自体である。
        let Some(t) = self.heard_song().filter(|_| self.playing() && !self.buffering) else { return };
        let pos = self.audio.status.position();
        let dur = Duration::from_millis(self.audio.status.duration_ms.load(Ordering::Relaxed));
        let now = crate::unix_secs() as i64;
        let play = crate::lastfm::Scrobble {
            artist: t.artists.first().map(|a| a.name.clone()).unwrap_or_default(),
            track: t.title.clone(),
            album: t.album.as_ref().map(|a| a.name.clone()),
            duration: (!dur.is_zero()).then_some(dur.as_secs() as u32),
            // 開始時刻。実時間で表す。
            timestamp: now - (pos.as_secs_f64() / self.audio.status.speed() as f64) as i64,
        };
        if play.artist.is_empty() {
            return;
        }
        let listen = crate::listenbrainz::Listen {
            artist: t.artist_line(),
            track: play.track.clone(),
            album: play.album.clone(),
            duration: play.duration,
            timestamp: play.timestamp,
            video_id: t.id.clone(),
        };
        let http = self.backend.http();
        if self.scrobble.is_none_or(|(g, _)| g != self.generation) {
            self.scrobble = Some((self.generation, false));
            if lastfm {
                self.backend.spawn(crate::lastfm::now_playing(&http, &play));
            }
            if listenbrainz {
                self.backend.spawn(crate::listenbrainz::now_playing(&http, &listen));
            }
            return;
        }
        if dur >= Duration::from_secs(30) && pos >= (dur / 2).min(Duration::from_secs(240)) && self.scrobble.is_some_and(|(_, done)| !done) {
            self.scrobble = Some((self.generation, true));
            if lastfm {
                self.backend.spawn(crate::lastfm::scrobble(&http, play));
            }
            if listenbrainz {
                self.backend.spawn(crate::listenbrainz::listen(&http, listen));
            }
        }
    }

    pub(super) fn lastfm_sign_in(&mut self) {
        if self.lastfm_busy.swap(true, Ordering::Relaxed) {
            return;
        }
        let (busy, result, http, backend) = (self.lastfm_busy.clone(), self.lastfm_result.clone(), self.backend.http(), self.backend.clone());
        self.backend.spawn(async move {
            let r = crate::lastfm::sign_in(&http).await.map_err(|e| format!("{e:#}"));
            *result.lock().unwrap() = Some(r);
            busy.store(false, Ordering::Relaxed);
            backend.wake();
        });
    }

    pub(super) fn lastfm_sign_out(&mut self) {
        crate::lastfm::sign_out();
        self.lastfm_user = None;
        if self.listenbrainz_user.is_none() {
            self.scrobble = None;
        }
    }

    /// 貼り付けられた token を ListenBrainz で確認し、その後保持する。
    pub(super) fn listenbrainz_connect(&mut self) {
        if self.listenbrainz_busy.swap(true, Ordering::Relaxed) {
            return;
        }
        let token = self.listenbrainz_token.trim().to_owned();
        let (busy, result, http, backend) = (self.listenbrainz_busy.clone(), self.listenbrainz_result.clone(), self.backend.http(), self.backend.clone());
        self.backend.spawn(async move {
            let r = crate::listenbrainz::connect(&http, &token).await.map_err(|e| format!("{e:#}"));
            *result.lock().unwrap() = Some(r);
            busy.store(false, Ordering::Relaxed);
            backend.wake();
        });
    }

    pub(super) fn listenbrainz_sign_out(&mut self) {
        crate::listenbrainz::sign_out();
        self.listenbrainz_user = None;
        if self.lastfm_user.is_none() {
            self.scrobble = None;
        }
    }

    /// window、tray、shortcuts を別の icon に切り替える。
    pub(crate) fn set_app_icon(&mut self, ctx: &egui::Context, id: &'static str) {
        if id == self.app_icon {
            return;
        }
        self.app_icon = id;
        let v = crate::appicon::get(id);
        crate::appicon::save(self.backend.data_dir(), id);
        if cfg!(windows) {
            crate::appicon::set_window_icon(v);
        } else if let Some(icon) = v.icon_data() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Icon(Some(Arc::new(icon))));
        }
        crate::appicon::sync_shortcuts(id, self.backend.data_dir());
        // `tray_window` が新しい icon で作り直す。
        self.tray = None;
        log::info!("app icon: {id}");
    }

    /// 自動 update check。起動直後、その後は6時間ごと。
    pub(super) fn tick_updates(&mut self, ctx: &egui::Context, now: f64) {
        use crate::update::{State, Updater};
        if self.updater.is_none() {
            let c = ctx.clone();
            self.updater = Some(Updater::new(self.backend.data_dir(), self.update_nightly, move || c.request_repaint()));
        }
        let Some(u) = self.updater.clone() else { return };
        // rate limit により GitHub に拒否された check (手動のものも含む) の後は、制限が終わる時点で再び行う。
        let next = match u.state() {
            State::RateLimited { until } => now + until.saturating_duration_since(std::time::Instant::now()).as_secs_f64(),
            _ => self.update_checked.map_or(8.0, |t| t + 6.0 * 3600.0),
        };
        let due = now >= next && !matches!(u.state(), State::Ready { .. });
        let enabled = self.auto_update && updatable() && dev_var("YTM_BACKGROUND").is_none_or(|_| dev_var("YTM_UPDATE_FORCE").is_some() || dev_var("YTM_UPDATE_FEED").is_some());
        if enabled && due {
            self.update_checked = Some(now);
            u.check();
        } else if enabled && !matches!(u.state(), State::Ready { .. }) {
            // idle 状態の app は自発的に repaint しない。次の check の期限が来たときに起きる。
            ctx.request_repaint_after(Duration::from_secs_f64((next - now).max(0.5) + 0.1));
        }
        match u.state() {
            State::Ready { version, .. } if !self.update_announced => {
                self.update_announced = true;
                self.notes_dialog = Some(notes::NotesDialog { version, ready: true });
            }
            // package 化された copy (.deb、Arch、Flatpak)。version ごとに一度だけであり、起動ごとではない (sidebar には表示され続ける)。
            State::Available { version, .. } if !self.update_announced && self.update_seen.as_ref() != Some(&version) => {
                self.update_announced = true;
                self.update_seen = Some(version.clone());
                self.notes_dialog = Some(notes::NotesDialog { version, ready: true });
            }
            _ => {}
        }
    }

    /// stable channel と nightly update channel を切り替え、自動 update が有効な場合は新しい channel で
    /// update を検索する。
    pub(super) fn set_update_nightly(&mut self, nightly: bool) {
        if nightly == self.update_nightly {
            return;
        }
        self.update_nightly = nightly;
        log::info!("update channel: {}", if nightly { "nightly" } else { "stable" });
        if let Some(u) = &self.updater {
            u.set_nightly(nightly);
            if self.auto_update && updatable() {
                u.check();
            }
        }
    }

    /// download 済みの update を install するため app を閉じ、その後再起動する。
    pub(super) fn restart_to_update(&mut self, ctx: &egui::Context) {
        self.restart_for_update = true;
        self.quit(ctx);
    }

    /// 閉じて再起動する。例えば、新しい proxy 設定を反映するためである。
    pub(super) fn restart(&mut self, ctx: &egui::Context) {
        self.restart_app = true;
        self.quit(ctx);
    }

    /// Settings › General › Open when you sign in。system の entry は、
    /// Off 以外のすべての選択で system の entry が書き直されるため、この copy が起動する。開き方は起動時に読み取られる。
    pub(super) fn set_autostart(&mut self, start: crate::autostart::Start) {
        use crate::autostart::Start;
        match crate::autostart::set(start != Start::Off) {
            Ok(()) => {
                self.autostart = start;
                self.autostart_error = None;
                // tray は開く場所である。× でもそこに保持すべきである。
                if start == Start::Tray {
                    self.close_to_tray = true;
                }
            }
            Err(e) => {
                log::warn!("open when signing in: {e:#}");
                self.autostart_error = Some(crate::tr!("settings-autostart-failed", error = format!("{e:#}")));
            }
        }
    }

    /// "Close to tray" が有効でも、app を実際に閉じる。
    pub(super) fn quit(&mut self, ctx: &egui::Context) {
        self.exiting = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// "Close to tray"。有効な間は tray icon があり、× で window がその後ろに隠れる
    /// icon から window を戻すか終了できる。window が隠れている間も eframe は
    /// `logic` を実行し続ける。
    ///
    /// Wayland では window は自身を隠せないため、× では代わりに最小化する。自身を戻すことも
    /// できない。compositor に注意を引くよう求めるだけで、
    /// window は再び focus を得るまで隠れているとみなされる。
    pub(super) fn tray_window(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        // 設定を off にして再び on にすると、失敗後に再試行する。
        self.tray_failed &= self.close_to_tray;
        let want = self.close_to_tray && !self.exiting && !self.tray_failed;
        if want && self.tray.is_none() {
            let c = ctx.clone();
            self.tray_error = None;
            match crate::tray::Tray::new(crate::appicon::get(self.app_icon), move || c.request_repaint()) {
                Ok(t) => self.tray = Some(t),
                // icon がなければ戻る方法がない。× では単に閉じる。
                Err(e) => {
                    log::warn!("tray icon unavailable: {e:#}");
                    if let Some(u) = e.downcast_ref::<crate::tray::Unsupported>() {
                        // ここでは動作できない。理由を設定の下に表示して off にする。
                        self.close_to_tray = false;
                        self.tray_error = Some(u.0.clone());
                    } else {
                        self.tray_failed = true;
                    }
                }
            }
        } else if !want && self.tray.is_some() {
            self.tray = None;
            if self.in_tray && !self.exiting {
                self.show_window(ctx);
            }
        }
        // sign-in 時の起動。tray があればそこへ入り、なければ最小化する。
        if let Some(start) = self.start_hidden.take() {
            if start == crate::autostart::Start::Tray && self.tray.is_some() {
                ctx.send_viewport_cmd(hide_command(is_wayland(frame)));
                self.in_tray = true;
                self.tray_left_focus = false;
            } else {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
        }
        if self.tray.is_none() {
            return;
        }
        let wayland = is_wayland(frame);
        if wayland && self.in_tray && back_from_tray(ctx.input(|i| i.viewport().focused) != Some(false), &mut self.tray_left_focus) {
            self.in_tray = false;
        }
        let hide = |app: &mut Self| {
            ctx.send_viewport_cmd(hide_command(wayland));
            app.in_tray = true;
            app.tray_left_focus = false;
        };
        let show = |app: &mut Self| app.bring_back(ctx, wayland);
        if ctx.input(|i| i.viewport().close_requested()) && !self.exiting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            hide(self);
        }
        // 最小化も隠れているものとして扱う。"Show" で戻る。
        let shown = |app: &Self| !app.in_tray && ctx.input(|i| i.viewport().minimized) != Some(true);
        for cmd in crate::tray::take() {
            match cmd {
                crate::tray::Cmd::Click if !self.tray_click_plays => show(self),
                // 再生または一時停止は、window を表示する double-click ではないことを確認するまで待つ。
                crate::tray::Cmd::Click if self.tray_click.take().is_some() => show(self),
                crate::tray::Cmd::Click => {
                    self.tray_click = Some(std::time::Instant::now());
                    ctx.request_repaint_after(crate::tray::double_click_time());
                }
                crate::tray::Cmd::Toggle if shown(self) => hide(self),
                crate::tray::Cmd::Toggle => show(self),
                // media keys と同様である。
                crate::tray::Cmd::PlayPause => self.toggle(),
                crate::tray::Cmd::Next => self.next(),
                crate::tray::Cmd::Prev => self.prev(),
                crate::tray::Cmd::Recognize => super::recognize::toggle(self),
                crate::tray::Cmd::Quit => self.quit(ctx),
            }
        }
        if self.tray_click.is_some_and(|at| at.elapsed() >= crate::tray::double_click_time()) {
            self.tray_click = None;
            if self.queue.index.is_some() {
                self.toggle();
            } else {
                show(self);
            }
        }
        let shown = shown(self);
        // media controls と同様に、曲が始まっている間も "Pause" とする。
        let playing = self.playing() || self.buffering;
        let song = self.current().map(|t| (t.title.clone(), t.artist_line()));
        if let Some(t) = &mut self.tray {
            t.set_shown(shown);
            t.set_now(song.as_ref().map(|(title, artist)| (title.as_str(), artist.as_str())), playing);
        }
    }

    /// tray の Show または後の起動で window を戻す。Wayland は Visible、
    /// 最小化解除、Focus を無視するため、そこでは注意を引くよう求めることしかできない (`tray_window` を参照)。
    pub(super) fn bring_back(&mut self, ctx: &egui::Context, wayland: bool) {
        if wayland {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        } else {
            self.show_window(ctx);
        }
    }

    /// window を (tray または最小化から) 戻し、前面に出す。
    pub(super) fn show_window(&mut self, ctx: &egui::Context) {
        self.in_tray = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    /// media controls の cover を独自の client 経由で download し、file に保存する。
    pub(super) fn fetch_media_cover(&self, video_id: String, url: String) {
        let (slot, b) = (self.media_cover.clone(), self.backend.clone());
        let dir = self.backend.data_dir().join("media-cover");
        self.backend.spawn(async move {
            let res = async {
                let bytes = b.http().get(&url).send().await?.error_for_status()?.bytes().await?;
                // 曲ごとに新しい名前を使う。Windows が cache された古い cover を表示しないためである。
                let _ = std::fs::remove_dir_all(&dir);
                std::fs::create_dir_all(&dir)?;
                let path = dir.join(format!("{}.jpg", file_safe(&video_id)));
                std::fs::write(&path, &bytes)?;
                anyhow::Ok(path)
            }
            .await;
            match res {
                Ok(path) => {
                    *slot.lock().unwrap() = Some((video_id, format!("file://{}", path.display())));
                    b.wake();
                }
                Err(e) => log::debug!("media cover: {e:#}"),
            }
        });
    }
}

/// 曲については "Title – Artist"、曲がない場合は app 名。
fn window_title(song: Option<(&str, String)>) -> String {
    match song {
        Some((title, artist)) if !artist.is_empty() => format!("{title} – {artist}"),
        Some((title, _)) if !title.is_empty() => title.to_owned(),
        _ => "YT Music".to_owned(),
    }
}

pub(super) fn is_wayland(frame: &eframe::Frame) -> bool {
    use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    frame.display_handle().is_ok_and(|h| matches!(h.as_raw(), RawDisplayHandle::Wayland(_)))
}

/// `Visible(false)` は Wayland では何もしない。残される手段は最小化である。
fn hide_command(wayland: bool) -> egui::ViewportCommand {
    if wayland { egui::ViewportCommand::Minimized(true) } else { egui::ViewportCommand::Visible(false) }
}

/// Wayland は、最小化された window がいつ戻るか (例えば taskbar から) を知らせないが、
/// 再び focus は得る。`left_focus` では先に focus が失われる必要がある。window は最小化された直後しばらく
/// まだ focus を保持しているためである。
fn back_from_tray(focused: bool, left_focus: &mut bool) -> bool {
    if !focused {
        *left_focus = true;
        return false;
    }
    std::mem::take(left_focus)
}

/// 曲の ID を file 名にしたもの。letters、digits、`-`、`_` のみとし、YouTube
/// ID ではないものが folder の外を指さないようにする。
fn file_safe(id: &str) -> String {
    id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_title_is_the_song() {
        assert_eq!(window_title(Some(("Get Lucky", "Daft Punk".to_owned()))), "Get Lucky – Daft Punk");
        assert_eq!(window_title(Some(("Get Lucky", String::new()))), "Get Lucky");
        assert_eq!(window_title(Some(("", String::new()))), "YT Music");
        assert_eq!(window_title(None), "YT Music");
    }

    #[test]
    fn wayland_minimizes_because_it_cannot_hide() {
        assert_eq!(hide_command(true), egui::ViewportCommand::Minimized(true));
        assert_eq!(hide_command(false), egui::ViewportCommand::Visible(false));
    }

    #[test]
    fn stays_in_tray_until_focus_is_lost_and_regained() {
        let mut left = false;
        // 最小化直後はまだ focus がある。まだ戻っていない。
        assert!(!back_from_tray(true, &mut left));
        assert!(!back_from_tray(false, &mut left));
        assert!(!back_from_tray(false, &mut left));
        assert!(back_from_tray(true, &mut left));
        // 一度だけである。
        assert!(!back_from_tray(true, &mut left));
    }
}
