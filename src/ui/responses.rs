//! backend の応答を app に適用する。

use std::collections::HashSet;
use std::time::Duration;

use crate::audio::{AudioCmd, AudioEvent};
use crate::backend::{LinkTo, LinkUse, PlaylistChange, Req, Resp, SearchResults, SearchSection};
use crate::link::Link;
use crate::media::MediaControlEvent;
use crate::model::{ShelfKind, Target, Track};
use crate::ytm::{HomePage, Scope};

use crate::remote::{Cmd, RepeatMode};

use super::{Action, App, Dialog, HomeState, LibTab, Page, PlayingAs, Repeat, Sleep, dev_var};

/// 検索結果1件分 (曲・動画・episode の track 列と、album・artist・playlist
/// 等の card 列) のカバー取得を、データ側で開始する。
fn preload_search(ctx: &egui::Context, r: &SearchResults) {
    super::widgets::preload_tracks(ctx, &r.tracks);
    super::widgets::preload_tracks(ctx, &r.videos);
    super::widgets::preload_tracks(ctx, &r.episodes);
    super::widgets::preload_cards(ctx, &r.albums);
    super::widgets::preload_cards(ctx, &r.artists);
    super::widgets::preload_cards(ctx, &r.playlists);
    super::widgets::preload_cards(ctx, &r.community);
    super::widgets::preload_cards(ctx, &r.podcasts);
}

impl App {
    pub(super) fn pump(&mut self, ctx: &egui::Context, now: f64) {
        let cover = self.media_cover.lock().unwrap().take();
        // 一覧に表示された track の art。
        if let Some((id, file)) = cover
            && self.current().is_some_and(|t| t.id == id)
            && let Some(m) = &mut self.media
        {
            m.set_cover(&file);
        }
        while let Ok(r) = self.ch.resp_rx.try_recv() {
            self.on_resp(ctx, r, now);
        }
        while let Ok(ev) = self.ch.audio_rx.try_recv() {
            match ev {
                AudioEvent::Finished { generation } if generation == self.generation && self.jam.guest() => {}
                AudioEvent::Finished { generation } if generation == self.generation && self.sleep == Some(Sleep::SongEnd) => {
                    self.left_at_end();
                    self.sleep_at_song_end();
                }
                // A-B repeat は次の曲より優先される: loop 内で曲が終わった (または
                // fade out し始めた) 場合は loop の開始位置に戻る。
                AudioEvent::Finished { generation } if generation == self.generation && self.ab_stretch().is_some() => {
                    if let Some((start, _)) = self.ab_stretch() {
                        self.loop_sought = Some(std::time::Instant::now());
                        self.play_current_at(Duration::from_secs_f64(start), false);
                    }
                }
                AudioEvent::Finished { generation } if generation == self.generation => {
                    self.left_at_end();
                    if self.repeats_one() {
                        self.play_current();
                    } else {
                        self.next();
                        // 最後の曲が終わった: radio の次の曲が来たら続けて再生する。
                        self.ended = self.queue.at_end() && !self.buffering;
                        if self.ended {
                            self.top_up();
                        }
                    }
                }
                AudioEvent::Finished { .. } => {}
                // 次の曲へ crossfade する。Repeat one の場合は同じ曲へ crossfade する。
                // queue の末尾では末尾のまま待つ。
                // sleep timer が曲の終わりに設定されている場合は、代わりに最後まで再生する (`Finished`)。
                // 区間を loop している場合、`keep_looping` はその区間の終わりで戻る: 曲の長さより前に
                // 音楽が終わる曲は、その終わりより前に次の曲を求め (seek で戻った後にも
                // 再度求める)。取りこぼした場合は `Finished` が戻る。
                AudioEvent::Ending { generation } if generation == self.generation && !self.jam.guest() && self.sleep != Some(Sleep::SongEnd) && self.ab_stretch().is_some() => {}
                AudioEvent::Ending { generation } if generation == self.generation && !self.jam.guest() && self.sleep != Some(Sleep::SongEnd) => {
                    self.handoff = true;
                    if self.repeats_one() {
                        self.play_current();
                    } else {
                        self.next();
                    }
                    self.handoff = false;
                }
                AudioEvent::Ending { .. } => {}
                AudioEvent::PrepareNext { generation } => self.stage_next(generation),
                AudioEvent::GaplessAdvanced { generation } => self.on_gapless_advanced(generation),
                AudioEvent::Interrupted { generation, at, failure } if generation == self.generation => self.recover(at, failure),
                AudioEvent::Interrupted { .. } => {}
                AudioEvent::Error(e) => self.toast(e),
            }
        }
        while let Ok(ev) = self.ch.media_rx.try_recv() {
            match ev {
                MediaControlEvent::Play | MediaControlEvent::Pause if self.jam.guest() => self.toggle(),
                MediaControlEvent::Play if self.resume_at.is_some() => self.toggle(),
                MediaControlEvent::Play => self.audio.send(AudioCmd::Resume),
                MediaControlEvent::Pause | MediaControlEvent::Stop => self.audio.send(AudioCmd::Pause),
                MediaControlEvent::Toggle => self.toggle(),
                MediaControlEvent::Next => self.next(),
                MediaControlEvent::Previous => self.prev(),
                // OS の media controls から来た window (例: KDE のもの。GNOME のものは .desktop file を使う)。
                MediaControlEvent::Raise => self.show_window(ctx),
                MediaControlEvent::Quit => self.quit(ctx),
                // Shuffle ボタンと Repeat ボタンと同様に行う (jam の guest は shuffle できない)。いずれに
                // しても widget には現在の app の状態が返される。
                MediaControlEvent::SetShuffle(on) => {
                    if on != self.queue.shuffled() {
                        self.toggle_shuffle();
                    }
                    if let Some(m) = &mut self.media {
                        m.resend_shuffle();
                    }
                }
                MediaControlEvent::SetLoopStatus(status) => {
                    self.queue.repeat = crate::media::repeat_from_os(status);
                    if let Some(m) = &mut self.media {
                        m.resend_repeat();
                    }
                }
                MediaControlEvent::SetVolume(v) => {
                    if let Some(v) = crate::media::volume_from_os(v) {
                        self.audio.set_volume(v);
                    }
                }
                // seek は seek bar と同様に行う: jam では host へ、まだ読み込まれていない曲では開始
                // 位置へ送り、収めるための長さがない場合は行わない。
                ev => {
                    let len = self.audio.status.duration().or(self.current().and_then(|t| t.duration).map(|d| Duration::from_secs(d as u64)));
                    if let Some(len) = len
                        && let Some(at) = crate::media::seek_target(&ev, self.audio.status.position(), len)
                    {
                        self.apply(Action::Seek(at.as_secs_f32()));
                    }
                }
            }
        }
        for cmd in self.remote.drain() {
            self.on_remote(cmd);
        }
        // ここで再生している場合 (jam の host の位置ではない): 離れた位置を記録する。
        if self.left_from.is_none() && !self.jam.guest() && self.audio.status.started(self.generation) {
            self.left_from = self.current().map(|t| t.id.clone());
        }
        if self.buffering && self.audio.status.started(self.generation) {
            self.buffering = false;
            self.skip_streak = 0;
            self.prefetch_next();
            // Dev hook: YTM_SEEK=<secs> は、最初の track の再生が始まったらその位置へ jump する。
            if self.generation == 1 {
                if let Some(s) = std::env::var("YTM_SEEK").ok().and_then(|v| v.parse::<f32>().ok()) {
                    self.audio.send(AudioCmd::Seek(Duration::from_secs_f32(s)));
                }
                // YTM_SEEK_LATER=<secs>@<delay> は、その秒数後にもう一度 seek する。
                if let Some((s, d)) = dev_var("YTM_SEEK_LATER").and_then(|v| v.split_once('@')).and_then(|(s, d)| Some((s.parse::<f32>().ok()?, d.parse::<f32>().ok()?))) {
                    let audio = self.audio.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs_f32(d));
                        audio.send(AudioCmd::Seek(Duration::from_secs_f32(s)));
                    });
                }
            }
        }
        // 並べ替え済みの playlist は、時期が来たら新しい順序で再度読み込む。最初の page なしに読み込みが
        // 終わったもの (失敗したもの) は待機をやめるため、Sort が戻ってくる。
        let mut due = Vec::new();
        let lists = &self.lists;
        self.sorting.retain(|id, w| {
            if w.take_due(now) {
                due.push(id.clone());
                return true;
            }
            !w.awaiting() || lists.loading(id) || lists.moving(id)
        });
        for id in due {
            self.load_list(&id, false, true);
        }
        if self.suggest_due.is_some_and(|d| now >= d) {
            self.suggest_due = None;
            let q = self.search_text.trim().to_owned();
            match crate::link::parse(&q) {
                // link は検索しない: 代わりにその曲を表示する。
                Some(link) => {
                    if matches!(link, Link::Song { .. }) && self.link_preview.as_ref().is_none_or(|(l, song)| *l != link || song.is_err()) {
                        self.backend.request(Req::Link { link, to: LinkUse::Preview });
                    }
                }
                // 空の box で sign in している場合は account の最近の検索を表示する。
                None if !q.is_empty() || self.logged_in => self.backend.request(Req::Suggest { query: q, round: self.suggest_round }),
                None => {}
            }
        }
    }

    fn on_remote(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Toggle => self.toggle(),
            Cmd::Next => self.next(),
            Cmd::Prev => self.prev(),
            Cmd::VolumeUp => self.nudge_volume(true),
            Cmd::VolumeDown => self.nudge_volume(false),
            Cmd::SetVolume(v) => self.audio.set_volume(v.clamp(0.0, 1.0)),
            Cmd::Like(v) => {
                // 明示的に求められた場合: heart を長押しするのは、誤って click する可能性がある場合のためである。
                if let Some(action) = self.heard_like_action(v.unwrap_or(!self.heard_liked())) {
                    self.apply(action);
                }
            }
            Cmd::Shuffle => self.toggle_shuffle(),
            Cmd::Repeat(mode) => {
                self.queue.repeat = match mode {
                    Some(RepeatMode::Off) => Repeat::Off,
                    Some(RepeatMode::All) => Repeat::All,
                    Some(RepeatMode::One) => Repeat::One,
                    None => self.queue.repeat.next(),
                };
            }
        }
    }

    fn on_resp(&mut self, ctx: &egui::Context, r: Resp, now: f64) {
        match r {
            Resp::Home(page) => {
                // 一覧が届いた時点で、その全 shelf のカバー取得をデータ側で
                // 開始する (描画側の可視判定には頼らない)。
                super::widgets::preload_shelves(ctx, &page.shelves);
                self.on_home(page);
            }
            Resp::HomeMore(page) => {
                // 追加読み込みされた shelf も、その都度データ側で開始する。
                super::widgets::preload_shelves(ctx, &page.shelves);
                if let Some(h) = &mut self.home {
                    h.shelves.extend(page.shelves);
                    h.continuation = page.continuation;
                    h.loading_more = None;
                }
            }
            Resp::Explore(e) => {
                super::widgets::preload_cards(ctx, &e.new_albums);
                super::widgets::preload_cards(ctx, &e.charts);
                super::widgets::preload_tracks(ctx, &e.top);
                self.explore = Some(e);
                self.loading = false;
            }
            Resp::Mood(m) => {
                if self.page == Page::Mood(m.params.clone()) {
                    self.loading = false;
                }
                super::widgets::preload_shelves(ctx, &m.shelves);
                self.mood = Some(m);
            }
            Resp::VideoStream { video_id, max_height, stream } => {
                // 画質が変更される前に求められたものではない。
                if let Some((id, player)) = &mut self.video
                    && *id == video_id
                    && max_height == self.video_quality
                {
                    let none = stream.is_none();
                    *player = stream.map(|s| crate::video::Player::start(s, self.backend.http(), self.audio.status.clone()));
                    if none {
                        // 画質変更前の picture を freeze したものではない。
                        self.video_frame = None;
                        self.toast(crate::tr!("status-video-unavailable"));
                    }
                }
            }
            Resp::Canvas { video_id, clip } => {
                if let Some(c) = self.cover_clip.as_mut().filter(|c| c.id == video_id) {
                    c.player = clip.clone().map(|url| crate::video::Loop::start(url, self.backend.http(), c.px));
                    c.url = clip;
                }
            }
            Resp::Search(r) => {
                if self.smoke.as_ref() == Some(&r.query) {
                    self.smoke = None;
                    if !r.tracks.is_empty() {
                        log::info!("smoke: playing {}", r.tracks[0].title);
                        self.play_list(r.tracks.clone(), 0);
                    }
                }
                preload_search(ctx, &r);
                self.search = Some(r);
                self.loading = false;
            }
            // その検索が表示中の page である間は保持する。
            Resp::SearchIn(r) if self.page == Page::Search(r.query.clone()) => {
                if self.scope_for(&r.query) == r.scope {
                    self.loading = false;
                }
                preload_search(ctx, &r);
                self.scoped.retain(|s| s.scope != r.scope);
                self.scoped.push(r);
            }
            Resp::SearchIn(_) => {}
            Resp::SearchMore { query, scope, section, token, tracks, continuation } => {
                self.more_search(ctx, query, scope, section, token, tracks, continuation);
            }
            Resp::SearchForgotten => {
                // その間に破棄された応答により list が入力内容より遅れた: 再度求める。
                self.forgets_pending = self.forgets_pending.saturating_sub(1);
                if self.forgets_pending == 0 {
                    self.suggest_due = Some(now);
                }
            }
            Resp::Suggest { query, round, terms, mut hits } => {
                if round == self.suggest_round && self.search_text.trim() == query {
                    // 明示的な曲は、それらが非表示の間は除外する。(Episode は podcast を表示した場合にのみ
                    // 含まれる: `ytm::suggestions` を参照。)
                    hits.retain(|c| !matches!(&c.target, Target::Song(t) if self.hide_explicit && t.explicit));
                    super::widgets::preload_cards(ctx, &hits);
                    self.suggestions = (query, terms, hits);
                    self.suggest_sel = None;
                }
            }
            Resp::Collection { load, c, more } => {
                // 選択された行は番号で管理する: 行の位置が変わらない間だけ有効である。
                let id = c.id.clone();
                let rows = |app: &Self| app.opened(&id).map(|o| o.c.tracks.iter().map(|t| t.id.clone()).collect::<Vec<_>>());
                let before = rows(&*self);
                // 一覧が届いた時点で、その全 track と header のカバー取得を
                // データ側で開始する。
                super::widgets::preload_tracks(ctx, &c.tracks);
                super::widgets::preload_cover(ctx, &c.thumbs, (200.0 * ctx.pixels_per_point()) as u32);
                self.collection_in(load, c, more);
                // この読み込みから得る順序を待っている sort (古いものは保持しない)。
                let sorted = self.lists.get(&id).filter(|o| o.load == load).zip(self.sorting.get_mut(&id)).is_some_and(|(o, w)| w.arrived(&o.c.sorts, now));
                if sorted {
                    self.sorting.remove(&id);
                }
                if self.page_list() == Some(id.as_str()) && rows(&*self) != before {
                    self.selection.clear();
                }
            }
            Resp::CollectionMore { id, load, tracks, set_ids, more, failed } => {
                let failed = failed.then(|| id.clone());
                // 追加読み込みされた分も、その都度データ側で開始する。
                super::widgets::preload_tracks(ctx, &tracks);
                self.collection_more(id, load, tracks, set_ids, more);
                // その後: その終了により、すべて揃ったものとして数えられた。
                if let Some(id) = failed {
                    self.lists.load_failed(&id, load);
                }
            }
            Resp::Artist(mut a) => {
                // その間に離れた artist への遅い応答は、画面上のものを置き換えない。
                if matches!(&self.page, Page::Artist(id) if *id != a.id) {
                    return;
                }
                if self.page == Page::Artist(a.id.clone()) {
                    self.loading = false;
                }
                // ここでの subscribe が応答される前に求められたものは、それ以前の状態である可能性がある。
                if let Some(channel) = &a.channel_id {
                    a.subscribed = self.subscriptions.shown(channel, a.subscribed, a.asked);
                }
                super::widgets::preload_tracks(ctx, &a.top);
                super::widgets::preload_cards(ctx, &a.albums);
                super::widgets::preload_cards(ctx, &a.videos);
                super::widgets::preload_cards(ctx, &a.library);
                super::widgets::preload_cards(ctx, &a.playlists);
                super::widgets::preload_cards(ctx, &a.similar);
                self.artist = Some(a);
            }
            Resp::Library(mut l) => {
                // 読み込めなかった半分は、表示されていたもの (または前回起動時の sidebar) を保持し、
                // 空にはしない。
                if l.playlists_failed {
                    l.playlists = self.library.as_ref().map(|o| o.playlists.clone()).or_else(|| self.sidebar_cache.clone()).unwrap_or_default();
                }
                if l.albums_failed {
                    l.albums = self.library.as_ref().map(|o| o.albums.clone()).unwrap_or_default();
                }
                if l.artists_failed {
                    l.artists = self.library.as_ref().map(|o| o.artists.clone()).unwrap_or_default();
                }
                // ここで最近編集した playlist について述べている内容は、それ以前の状態である可能性がある。
                let edited: Vec<String> = l.playlists.iter().filter_map(|c| match &c.target {
                    Target::Playlist(id) if self.lists.edits.pending(id) => Some(id.clone()),
                    _ => None,
                }).collect();
                // ここで削除され、Undo を待っているものは除外したままにする。
                l.playlists.retain(|c| !matches!(&c.target, Target::Playlist(p) if self.deleting_soon(p)));
                super::widgets::preload_cards(ctx, &l.playlists);
                super::widgets::preload_cards(ctx, &l.albums);
                super::widgets::preload_cards(ctx, &l.podcasts);
                super::widgets::preload_cards(ctx, &l.artists);
                self.library = Some(l);
                for id in edited {
                    self.sync_card_count(&id);
                }
                self.loading = false;
            }
            Resp::History(h) => {
                super::widgets::preload_tracks(ctx, &h);
                self.history = Some(h);
                self.loading = false;
            }
            Resp::UploadDeleted(t) => {
                super::widgets::preload_tracks(ctx, &t);
                self.uploads = Some(t);
                self.toast(crate::tr!("status-upload-deleted"));
            }
            Resp::Uploads(t) => {
                super::widgets::preload_tracks(ctx, &t);
                self.uploads = Some(t);
                if self.page == Page::Library(LibTab::Uploads) {
                    self.loading = false;
                }
            }
            Resp::Downloaded { title, path } => {
                log::info!("downloaded to {}", path.display());
                self.toast(crate::tr!("status-downloaded", title = title.as_str()));
                self.all_downloaded.clear();
                if self.page == Page::Library(LibTab::Downloads) {
                    self.reload_downloads();
                }
            }
            Resp::Downloads(runs) => self.on_download_runs(runs),
            Resp::ConfirmDownload { target, title, tracks, count } => {
                // playlist 編集で選択した picture はもう表示しない。
                if let Some(Dialog::EditPlaylist { cover: Some(super::NewCover::Picked(uri, _)), .. }) = &self.dialog {
                    ctx.forget_image(uri);
                }
                self.dialog = Some(Dialog::ConfirmDownload { target, title, tracks, count });
            }
            Resp::Uploaded { done, failed } => {
                self.toast(match (done, failed.len()) {
                    (_, 0) => crate::tr!("status-upload-complete", count = done),
                    (0, _) => crate::tr!("status-upload-failed", details = failed.join(", ")),
                    _ => crate::tr!("status-upload-partial", count = done, details = failed.join(", ")),
                });
            }
            Resp::Lyrics { video_id, lyrics } => {
                if self.playing_id() == Some(video_id.as_str()) {
                    let available = self.lyric_prefs.available(&lyrics);
                    let shown = self.lyric_prefs.choose(&video_id, &lyrics);
                    let missing: Vec<&str> = self.lyric_prefs.order.iter().filter(|(p, on)| *on && !available.contains(p)).map(|(p, _)| p.key()).collect();
                    log::info!(
                        "lyrics: showing {} ({}/{}); available: {}; no lyrics from: {}",
                        shown.map_or("nothing", |p| p.key()),
                        shown.and_then(|p| available.iter().position(|x| *x == p)).map_or(0, |i| i + 1),
                        available.len(),
                        available.iter().map(|p| p.key()).collect::<Vec<_>>().join(", "),
                        missing.join(", ")
                    );
                    self.lyrics = Some((video_id, lyrics));
                }
            }
            Resp::UnisonCredit { video_id, credits } => {
                if let Some((id, set)) = &mut self.lyrics
                    && *id == video_id
                {
                    for (provider, credit) in credits {
                        if let Some(l) = set.sources.iter_mut().find(|l| l.provider == provider && l.unison.as_ref().is_some_and(|c| c.submitter.is_none())) {
                            l.unison = Some(credit);
                        }
                    }
                }
            }
            Resp::CommentsPage { token, page } => super::comments::on_page(&token, page),
            Resp::ArtistPicture { id, pic } => {
                self.artist_pics.insert(id, pic);
            }
            Resp::Segments { video_id, segments } => {
                if self.playing_id() == Some(video_id.as_str()) {
                    log::info!("sponsorblock: {} segment(s) for {video_id}", segments.len());
                    self.segments = Some((video_id, segments));
                }
            }
            Resp::LyricsExtras { video_id, source, target, extras } => {
                if self.playing_id() == Some(video_id.as_str()) {
                    self.lyrics_extras = Some((video_id, source, target, extras));
                }
            }
            Resp::Art { key, art } => {
                // 古い request の失敗では、既に表示されている cover は失われない。
                let covered = self.art_key.as_deref() == Some(key.as_str()) && !self.art_uncovered;
                if self.current_id() == Some(key.as_str()) && (art.is_some() || !covered) {
                    self.art_uncovered = art.is_none();
                    // cover がない場合: 前の曲の色ではなく、idle 状態の backdrop の色を使う (#356)。
                    let mut art = art.unwrap_or_else(crate::art::idle);
                    crate::art::soften(&mut art, self.look().background.blur_passes.saturating_sub(6));
                    self.mini.cover_changed();
                    self.track_art = Some(art);
                    self.art_key = Some(key);
                    // 画面上の animated cover は独自の色を保持する。
                    self.show_cover_colours(now);
                }
            }
            // Smart shuffle のもの: queue がその曲を再生しながら shuffle されたままである間、
            // 最後に求められたものだけを使う。末尾に追加する autoplay のものは決して使わない。
            Resp::Radio { seed, tracks, smart: true } => {
                if self.smart_seed.as_ref() == Some(&seed) {
                    self.smart_seed = None;
                    if self.smart_shuffle && self.current_id() == Some(seed.as_str()) {
                        self.queue.mix_in(tracks);
                    }
                }
            }
            Resp::Radio { seed, tracks, smart: false } => {
                self.radio_pending = false;
                // その後に置き換えられた queue の場合: 現在再生中のものが独自のものを取得する。
                if !self.queue.tracks.iter().any(|t| t.id == seed) {
                    self.top_up();
                    return;
                }
                let had = self.queue.tracks.len();
                self.queue.add_radio(&seed, tracks);
                let grew = self.queue.tracks.len() > had;
                if std::mem::take(&mut self.ended) && grew {
                    // radio の読み込み中に track が終わった: 今すぐ続ける。
                    self.next();
                } else if !self.buffering {
                    self.prefetch_next();
                }
            }
            Resp::Link { link, to: LinkUse::Preview, found } => {
                if crate::link::parse(&self.search_text).as_ref() == Some(&link) {
                    self.link_preview = match found {
                        Ok(LinkTo::Song(t)) => Some((link, Ok(t))),
                        Ok(_) => None,
                        // `toast` を経由せず、検索 box の下にそのまま描画する。
                        Err(e) => Some((link, Err(super::without_urls(e)))),
                    };
                }
            }
            Resp::Link { found: Ok(LinkTo::Song(t)), to: LinkUse::Queue, .. } => self.apply(Action::Enqueue(t)),
            Resp::Link { found: Err(e), to: LinkUse::Queue, .. } => self.toast(e),
            Resp::Link { link, found, .. } => {
                // その間に別のものが求められた場合を除く。
                if self.link_pending.take_if(|l| *l == link).is_none() {
                    return;
                }
                match found {
                    Err(e) => self.toast(e),
                    Ok(LinkTo::Page(target)) => self.apply(Action::Open(target)),
                    Ok(LinkTo::Song(t)) => self.play_linked(t),
                    // 他人の jam では曲だけを取り込む。
                    Ok(LinkTo::InList(_, mut tracks, i)) if self.jam.guest() => self.play_linked(tracks.swap_remove(i)),
                    Ok(LinkTo::InList(source, tracks, i)) => {
                        self.queue_source = Some(source);
                        self.play_list(tracks, i);
                    }
                }
            }
            // その間に別の再生が求められた場合を除く。最後に求められたとおりに shuffle する。
            Resp::PlayQueue { target, title, tracks } => {
                if let Some((p, shuffled)) = &self.play_pending
                    && *p == target
                {
                    let shuffled = *shuffled;
                    self.played_title = Some((target.clone(), title));
                    self.queue_source = Some(target);
                    if shuffled {
                        self.play_shuffled(tracks, None);
                    } else {
                        self.play_list(tracks, 0);
                    }
                }
            }
            Resp::Liked { video_id, like, other } => {
                self.ratings.invalidate(&video_id);
                if !self.unliking_soon(&video_id) {
                    self.lists.edits.confirm_likes(std::slice::from_ref(&video_id), &[]);
                    if like {
                        self.liked.insert(video_id);
                    }
                }
                self.other_half_unliked(other);
            }
            Resp::Disliked { video_id, skip_generation, ok } => {
                let id = std::slice::from_ref(&video_id);
                if ok {
                    self.ratings.confirm(&video_id, crate::ytm::SongRating::Dislike);
                    self.lists.edits.confirm_likes(id, &[]);
                    if self.rating_settings.dislike_notices {
                        self.toast(crate::tr!("status-disliked"));
                    }
                    let rated = Some(video_id.as_str());
                    if self.rating_settings.skip_disliked
                        && skip_generation == Some(self.generation)
                        && (self.current_id() == rated || self.playing_id() == rated)
                    {
                        self.skip_disliked();
                    }
                } else {
                    self.lists.edits.confirm_likes(&[], id);
                    self.request_liked(true);
                    self.toast(crate::tr!("status-dislike-failed"));
                }
            }
            Resp::RatingRemoved { video_id, was_disliked, ok } => {
                if ok {
                    self.ratings.confirm(&video_id, crate::ytm::SongRating::Indifferent);
                    if was_disliked {
                        if self.rating_settings.dislike_notices {
                            self.toast(crate::tr!("status-undisliked"));
                        }
                    } else {
                        self.liked.remove(&video_id);
                        self.lists.edits.forget_like_edit(&video_id);
                        // YouTube Music は video の like を、対応する audio track の下に一覧表示する場合がある。
                        self.request_liked(true);
                    }
                } else {
                    if !was_disliked {
                        self.ratings.invalidate(&video_id);
                        self.lists.edits.confirm_likes(&[], std::slice::from_ref(&video_id));
                        self.request_liked(true);
                    }
                    self.toast(if was_disliked { crate::tr!("status-undislike-failed") } else { crate::tr!("status-unlike-failed") });
                }
            }
            Resp::SongRating { video_id, round, rating } => self.ratings.finish(video_id, round, rating, now),
            Resp::QuickPicksMore { seed, tracks } => {
                // 追加された分も、その都度データ側で開始する。
                super::widgets::preload_tracks(ctx, &tracks);
                if let Some(h) = &mut self.home {
                    h.picks_loading = false;
                    if let Some(shelf) = crate::model::quick_picks(&h.shelves, self.locale.hl).map(|i| &mut h.shelves[i])
                        && let ShelfKind::Songs { tracks: picks, .. } = &mut shelf.kind
                        && picks.iter().any(|t| t.id == seed)
                    {
                        h.picks_expanded = true;
                        let mut seen: HashSet<String> = picks.iter().map(|t| t.id.clone()).collect();
                        picks.extend(tracks.into_iter().filter(|t| seen.insert(t.id.clone())).take(24));
                    }
                }
            }
            Resp::LikeProgress { taken, done, total, like } => {
                for id in &taken {
                    self.ratings.invalidate(id);
                }
                if done == 0 {
                    // Spotify transfer が Liked Music へ追加している (一時停止中の可能性がある): これはそれを待つ。
                    self.toast(crate::tr!("status-waiting-transfer"));
                } else if total > 1 && done < total && (like || self.rating_settings.unlike_notices) {
                    let mut note = if like {
                        crate::tr!("status-liking-progress", done = done, total = total)
                    } else {
                        crate::tr!("status-unliking-progress", done = done, total = total)
                    };
                    if self.backend.api().limited() {
                        note.push(' ');
                        note.push_str(crate::tr!("transfer-rate-limited"));
                    }
                    self.toast(note);
                }
            }
            Resp::LikedMany { video_ids, failed, like, others } => {
                for id in &video_ids {
                    self.ratings.invalidate(id);
                }
                self.on_liked_many(video_ids, failed, like);
                self.other_half_unliked(others);
            }
            Resp::PlaylistCreated { id, songs } => {
                self.request_library();
                self.toast(match songs {
                    0 => crate::tr!("status-playlist-created").to_owned(),
                    n => crate::tr!("status-new-playlist-tracks", count = n),
                });
                self.go(Page::Playlist(id));
            }
            Resp::PlaylistChanged { id, change } => self.on_playlist_changed(id, change),
            Resp::Subscribed { channel_id, on, ok } => {
                // 変更前に取得した reload よりも、現在の状態を優先する。
                let now = self.subscriptions.finish(&channel_id, on, ok);
                if let Some(a) = self.artist.as_mut().filter(|a| a.channel_id.as_deref() == Some(&channel_id)) {
                    a.subscribed = now;
                }
                // Library › Artists に今すぐ表示する (または表示しなくなる)。
                if ok {
                    self.request_library();
                }
                self.toast(match (ok, on) {
                    (true, true) => crate::tr!("ui-subscribed"),
                    (true, false) => crate::tr!("status-unsubscribed"),
                    (false, true) => crate::tr!("status-subscribe-failed"),
                    (false, false) => crate::tr!("status-unsubscribe-failed"),
                });
            }
            Resp::DeleteFailed { error } => {
                // まだ存在する: library に再度一覧表示される。
                self.request_library();
                self.toast(error);
            }
            Resp::RemoveFailed { id, error } => {
                // その曲はまだ存在する: reload とともに戻ってくる。
                self.removal_failed(&id);
                if self.lists.known(&id) {
                    self.load_list(&id, false, true);
                }
                self.toast(error);
            }
            Resp::AddedToPlaylist { id, video_ids, error: None } => {
                self.lists.edits.confirm_add(&id, &video_ids);
                self.on_playlist_changed(id, PlaylistChange::Added);
            }
            Resp::AlreadyInPlaylist { id, tracks } => self.already_in_playlist(id, tracks),
            Resp::AddedToPlaylist { id, video_ids, error: Some(e) } => {
                // 追加済みとして表示された: 再度除外し、reload で残りを確認する。
                self.lists.add_failed(&id, &video_ids);
                self.sync_card_count(&id);
                if self.lists.get(&id).is_some() {
                    self.load_list(&id, false, true);
                }
                self.on_error(e);
            }
            Resp::PlaylistMoved { id, move_id, ok } => {
                // その後に離れた account や channel の移動については対象外とする。
                if !ok && self.lists.awaiting_move(&id, move_id) {
                    self.toast(crate::tr!("status-playlist-move-failed"));
                }
                if let Some(s) = self.lists.move_answered(&id, move_id, ok) {
                    self.start_load(s);
                }
            }
            Resp::Collaboration(c) => {
                if let Some(Dialog::Collaborate { id, info, busy, .. }) = &mut self.dialog
                    && *id == c.playlist_id
                {
                    *info = Some(c);
                    *busy = false;
                }
            }
            Resp::PlayingAs { generation, listed, song } => {
                // 検索対象だった track について: jam への参加では、新規再生なしに queue が入れ替わる。
                if generation == self.generation
                    && self.current_id() == Some(listed.as_str())
                    && let Some(track) = self.current().cloned()
                {
                    let shown = match song {
                        // 曲に album と art がない場合は、一覧の track のものを保持する。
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
                    self.show_in_media(&shown);
                    self.refresh_lyrics(shown);
                    // 検索中に jam が始まった: 全員が host の upload を再生する。
                    if self.jam.active() {
                        self.play_listed_upload();
                    }
                }
            }
            Resp::StagedSong { generation, listed, song } => {
                if let Some(staged) = &mut self.staged
                    && staged.generation == generation
                    && staged.track.id == listed
                {
                    staged.song = Some(song);
                }
            }
            Resp::MusicVideo { song, video } => {
                self.music_videos.insert(song, video);
            }
            Resp::PlayError { generation, msg, offer_backup_at } => self.on_play_error(generation, msg, offer_backup_at),
            Resp::ServerQueue(q) => self.adopt_server_queue(q),
            Resp::Account { name, photo } => {
                self.account_name = name.or(self.account_name.take());
                self.account_avatar = photo.or(self.account_avatar.take());
            }
            Resp::Channels(c) => self.channels = Some(c),
            Resp::SwitchedChannel { page_id, epoch, error } => {
                let name = self.switching_to.take().unwrap_or_else(|| crate::tr!("status-another-channel").to_owned());
                match error {
                    Some(e) => self.toast(e),
                    None => {
                        // sign in 後と同様にすべて reload するが、同じ sign in で同じ channels であり、
                        // 変更されたのは使用するものだけである。
                        let channels = self.channels.take().map(|c| crate::backend::Channels { current: page_id, epoch, ..c });
                        let asked = self.channels_asked;
                        self.on_resp(ctx, Resp::LoggedIn(true), now);
                        (self.channels, self.channels_asked) = (channels, asked);
                        self.toast(crate::tr!("status-switched-channel", name = name.as_str()));
                    }
                }
            }
            Resp::LoggedIn(v) => self.on_logged_in(v, now),
            // page が待っていたものだけが失敗理由を示し、別の request は示さない。
            Resp::Error(e) => {
                if self.page_waiting() {
                    self.offline = false;
                }
                self.on_error(e);
            }
            // 戻る: Try again の場合と同様に、読み込めなかった page を読み込む。それでも
            // 失敗する場合は、到達した間隔で確認を続ける。
            Resp::Reachable(true) if self.offline && self.load_failed => {
                let wait = self.online_wait;
                self.refresh();
                self.online_wait = wait;
            }
            Resp::Reachable(_) => {}
            Resp::Offline => {
                if self.page_waiting() {
                    self.offline = true;
                }
                // 既に Downloads にいる場合は、そこを指さない。
                let here = self.page == super::Page::Library(super::LibTab::Downloads);
                self.on_error(super::offline_text(here).to_owned());
            }
        }
    }

    /// 検索の次の page: 求められた結果にのみ追加し、その section が同じ token をまだ待っている場合にのみ
    /// 追加する (その後に refresh や別の query があった場合は古い)。
    #[allow(clippy::too_many_arguments)]
    fn more_search(&mut self, ctx: &egui::Context, query: String, scope: Scope, section: SearchSection, token: String, tracks: Vec<Track>, continuation: Option<String>) {
        // 追加読み込みされた分も、その都度データ側で開始する。
        super::widgets::preload_tracks(ctx, &tracks);
        let found = match scope {
            Scope::Everywhere => self.search.as_mut().filter(|r| r.query == query),
            _ => self.scoped.iter_mut().find(|r| r.query == query && r.scope == scope),
        };
        let Some(r) = found else { return };
        let (listed, loading, more) = match section {
            SearchSection::Songs => (&mut r.tracks, &mut r.tracks_more_loading, &mut r.tracks_more),
            SearchSection::Videos => (&mut r.videos, &mut r.videos_more_loading, &mut r.videos_more),
        };
        if more.as_deref() != Some(token.as_str()) {
            return;
        }
        *loading = false;
        // 自身を指す page は何度も求められることになる。
        *more = continuation.filter(|next| *next != token);
        // YouTube Music は page をまたいで行を繰り返す場合がある。list では各曲を一度だけ表示する。
        let mut seen: HashSet<String> = listed.iter().map(|t| t.id.clone()).collect();
        listed.extend(tracks.into_iter().filter(|t| seen.insert(t.id.clone())));
    }

    /// 表示中のものを置き換える home feed。
    fn on_home(&mut self, page: HomePage) {
        // account menu が応答するまで (Req::Account)。
        if self.account_avatar.is_none() {
            self.account_avatar = page.shelves.iter().find(|s| s.own).and_then(|s| s.strap_thumb.clone());
        }
        let mut chips = page.chips;
        // feed 自体が有効な mood を示す。chips が送られない場合は bar を保持する。
        if chips.is_empty() {
            chips = self.home.as_ref().map(|h| h.chips.clone()).unwrap_or_default();
        }
        self.home = Some(HomeState {
            chips,
            shelves: page.shelves,
            continuation: page.continuation,
            loading_more: None,
            picks_loading: false,
            picks_expanded: false,
        });
        self.home_loading = false;
        if self.page == Page::Home {
            self.loading = false;
        }
        // mood で filter される場合を除き、次回起動用に保持する。
        if let Some(h) = self.home.as_ref().filter(|h| !self.home_mood && !h.shelves.is_empty() && !h.chips.iter().any(|c| c.selected)) {
            let cache = super::HomeCache { logged_in: self.logged_in, hl: self.locale.hl.to_owned(), gl: self.locale.gl.to_owned(), chips: h.chips.clone(), shelves: h.shelves.clone() };
            super::HomeCache::store(self.backend.data_dir(), Some(cache));
        }
    }

    /// 他の version と一緒に like が移った曲: ここでも like されていない。
    fn other_half_unliked(&mut self, ids: impl IntoIterator<Item = String>) {
        for id in ids {
            self.ratings.invalidate(&id);
            self.liked.remove(&id);
            let listed = self.opened(super::LIKED_MUSIC).and_then(|o| o.c.tracks.iter().find(|t| t.id == id).cloned());
            if let Some(t) = listed {
                self.set_liked(&[t], false);
                self.lists.edits.confirm_likes(std::slice::from_ref(&id), &[]);
            }
        }
    }

    /// Library › Downloads をまとめて読み取る: すべての file を確認する (disk 処理のため、表示時に行い、
    /// 各曲が保存されるたびには行わない)。
    pub(super) fn read_downloads(&mut self) {
        // 最初に数える: その間に保存された曲は見逃さず、次回に再度取り込む。
        self.downloads_seen = crate::downloads::saves();
        self.downloads = Some(crate::downloads::all());
    }

    /// Library › Downloads は、読み取り後に保存された曲を index から先頭に取り込む
    /// (他の file は確認しない)。新しい file が先に来るため、選択された行は移動する:
    /// 同じ曲が選択されたままになる。
    fn reload_downloads(&mut self) {
        let Some(old) = self.downloads.take() else { return self.read_downloads() };
        let (seen, mut new) = crate::downloads::saved_since(self.downloads_seen);
        self.downloads_seen = seen;
        if new.is_empty() {
            self.downloads = Some(old);
            return;
        }
        let fresh: HashSet<String> = new.iter().map(|t| t.id.clone()).collect();
        new.extend(old.iter().filter(|t| !fresh.contains(&t.id)).cloned());
        if self.selection.page == Some(Page::Library(LibTab::Downloads)) {
            let id = |i: usize| old.get(i).map(|t| t.id.as_str());
            let at = |id: &str| new.iter().position(|t| t.id == id);
            let picked: HashSet<&str> = self.selection.rows.iter().filter_map(|&i| id(i)).collect();
            self.selection.rows = new.iter().enumerate().filter(|(_, t)| picked.contains(t.id.as_str())).map(|(i, _)| i).collect();
            self.selection.anchor = self.selection.anchor.and_then(id).and_then(at);
        }
        self.downloads = Some(new);
    }

    /// album、playlist、選択範囲の download が進んだ。開始時に toast を1回、終了時に toast を1回表示し、
    /// 曲ごとに1回は表示しない: それらの page と Library › Downloads に
    /// 進み具合が表示される。
    fn on_download_runs(&mut self, runs: Vec<crate::backend::DownloadRun>) {
        let mut notes = Vec::new();
        for r in &runs {
            if r.finished() {
                notes.push(download_summary(r, &r.title));
            } else if !self.download_runs.iter().any(|o| o.key == r.key) {
                let count = r.total - r.done;
                notes.push(if r.title.is_empty() {
                    crate::tr!("status-download-batch", count = count)
                } else {
                    crate::tr!("status-download-collection", title = r.title.as_str(), count = count)
                });
            }
        }
        // 完了した list は "Downloaded" のために再度確認される。
        if runs.iter().any(|r| r.finished()) {
            self.all_downloaded.clear();
        }
        let saved = |rs: &[crate::backend::DownloadRun], key: &str| rs.iter().find(|r| r.key == key).map_or(0, |r| r.saved);
        let more = runs.iter().any(|r| r.saved > saved(&self.download_runs, &r.key));
        self.download_runs = runs.into_iter().filter(|r| !r.finished()).collect();
        if !notes.is_empty() {
            self.toast(notes.join(" \u{b7} "));
        }
        if more && self.page == Page::Library(LibTab::Downloads) {
            self.reload_downloads();
        }
    }

    /// 多数の曲への like または unlike が完了した: `failed` は YouTube
    /// Music に拒否されたものである。
    fn on_liked_many(&mut self, video_ids: Vec<String>, failed: Vec<String>, like: bool) {
        for id in &failed {
            self.ratings.invalidate(id);
        }
        log::debug!("like={like} answered: {} taken, {} refused {:?}", video_ids.len(), failed.len(), failed.iter().take(5).collect::<Vec<_>>());
        self.lists.edits.confirm_likes(&video_ids, &failed);
        // 拒否されたものは reload で元の状態に戻る。
        if !failed.is_empty() {
            self.request_liked(true);
        }
        if !like && (!self.rating_settings.unlike_notices || video_ids.len() <= 1) && failed.is_empty() {
            return;
        }
        let count = video_ids.len();
        if count == 0 {
            let note = crate::tr!("status-like-refused");
            return self.toast(if failed.len() > 1 {
                format!("{}. {note}", crate::tr!("status-refused-count", count = failed.len()))
            } else {
                note.to_owned()
            });
        }
        let mut msg = if like { crate::tr!("status-like-success", count = count) } else { crate::tr!("likes-removed", count = count) };
        if !failed.is_empty() {
            msg += &format!(" · {}", crate::tr!("status-refused-count", count = failed.len()));
        }
        self.toast(msg);
    }

    /// 確認済みの playlist の変更を適用する。
    fn on_playlist_changed(&mut self, id: String, change: PlaylistChange) {
        self.request_library();
        // 取り込まれた sort は、その順序での reload を待つ。それ以外は sort を終了する。
        match self.sorting.get_mut(&id) {
            Some(w) if change == PlaylistChange::Sorted => w.taken(),
            _ => {
                self.sorting.remove(&id);
            }
        }
        if change == PlaylistChange::Deleted {
            // その読み込みも破棄され、queue はそれを待たなくなる。
            self.lists.forget(&id);
            // download したまま保持すると、起動のたびに読み込まれ、そのたびに失敗する。
            self.kept_downloaded.retain(|k| *k != id);
            if self.queue.fill.as_ref().is_some_and(|f| f.id == id) {
                self.queue.fill = None;
            }
            self.leave_playlist(&id);
        } else {
            if change == PlaylistChange::Removed {
                self.lists.edits.confirm_removal(&id);
            }
            // 戻る (または再生する) ために保持する: reload する。削除後も YouTube Music に
            // まだ一覧表示されているものは、到着時に破棄される。
            if self.lists.known(&id) {
                self.load_list(&id, false, true);
            }
        }
        let message = match change {
            // それ以前の toast は Undo を提供する。
            PlaylistChange::Removed | PlaylistChange::Deleted => return,
            PlaylistChange::Added => crate::tr!("status-playlist-added"),
            PlaylistChange::Updated => crate::tr!("status-playlist-updated"),
            PlaylistChange::Sorted => crate::tr!("status-playlist-sorted"),
            PlaylistChange::SortFailed => crate::tr!("status-playlist-sort-failed"),
            PlaylistChange::SavedToLibrary => crate::tr!("status-library-saved"),
            PlaylistChange::RemovedFromLibrary => crate::tr!("status-library-removed"),
        };
        self.toast(message);
    }

    /// 曲を再生できなかった: skip するか、skip しても効果がない場合は停止する。
    fn on_play_error(&mut self, generation: u64, msg: String, offer_backup_at: Option<Duration>) {
        if generation == self.generation {
            if offer_backup_at.is_some_and(|at| self.offer_backup_stream(at)) {
                return;
            }
            self.buffering = false;
            let title = self.current().map(|t| t.title.clone()).unwrap_or_default();
            let has_next = !self.queue.at_end() && self.queue.index.is_some();
            let age_restricted = msg.contains("age-restricted") || msg.contains("confirm your age");
            // account に問題がある場合は skip しても効果がない: このような album の残りも
            // それを必要とする。代わりにその曲で停止する。
            if let Some(block) = account_block(&msg, self.logged_in) {
                self.skip_streak = 0;
                self.toast(match block {
                    AccountBlock::Premium => crate::tr!("status-play-premium", title = title.as_str()),
                    AccountBlock::SignIn => crate::tr!("status-play-sign-in", title = title.as_str()),
                });
                return;
            }
            let reason = if age_restricted { crate::tr!("status-age-restricted") } else { msg.as_str() };
            if has_next && !self.jam.guest() && self.skip_streak < MAX_SKIPS {
                // 再生できない1曲で queue を止めない。
                self.skip_streak += 1;
                self.toast(crate::tr!("status-skipped-track", title = title.as_str(), reason = reason));
                self.next();
            } else {
                self.skip_streak = 0;
                // 最後の曲: radio の次の曲が来たら、それに続けて再生する。
                self.ended = !has_next;
                self.toast(crate::tr!("status-track-failed", title = title.as_str(), reason = reason));
            }
        }
    }

    /// sign in または sign out: 前の account に属していたものは消え、新しい account の home、
    /// library、like が読み込まれる。
    fn on_logged_in(&mut self, v: bool, now: f64) {
        // その間に行われた Undo は前の account のものだった: この account として送信しない。
        self.undo = None;
        // その playlist への追加に関する質問も同様である。
        if matches!(self.dialog, Some(Dialog::ConfirmAddDuplicates { .. })) {
            self.dialog = None;
        }
        self.toast_after_unlike = None;
        self.ratings.reset();
        self.logged_in = v;
        self.channels = None;
        self.channels_asked = None;
        // 最近の検索は account に属する。
        self.suggestions = Default::default();
        self.suggest_sel = None;
        self.forgetting = None;
        self.suggest_round += 1;
        self.forgets_pending = 0;
        self.suggest_due = Some(now);
        self.account_name = None;
        self.account_avatar = None;
        self.sidebar_cache = None;
        self.library = None;
        self.history = None;
        self.uploads = None;
        self.scoped.clear();
        // subscribe しているかどうかは、この account (または channel) が判断する。
        self.artist = None;
        self.subscriptions = Default::default();
        // 自分の playlist は別の account には異なる表示になり (private なものは一切表示されず)、
        // その like はこの account のものではない。
        self.lists.clear();
        self.lists.edits = Default::default();
        self.liked.clear();
        // download したまま保持されている playlist は前の account (または channel) のもので、その private な
        // ものである可能性がある: この account では読み込まない。download 済みのものは残る。
        self.kept_downloaded.clear();
        self.queue.fill = None;
        // queue の開始元は前の account のものだった: その Liked Music は
        // 同じ id を持つこの account のものではない。
        self.queue_source = None;
        self.play_pending = None;
        (self.link_pending, self.link_preview) = (None, None);
        if self.page_list().is_some() || matches!(self.page, Page::Artist(_)) {
            self.refresh();
        }
        self.home = None;
        self.home_loading = true;
        self.home_mood = false;
        // 前の account のもの: 次回起動時はこの account のものを待つ。
        super::HomeCache::store(self.backend.data_dir(), None);
        self.backend.request(Req::Home(None));
        if v {
            self.request_library();
            self.request_liked(false);
            self.backend.request(Req::Account);
        }
        self.toast(if v { crate::tr!("status-signed-in") } else { crate::tr!("status-signed-out") });
    }

    /// request が失敗した: それを待っていた page は待機をやめ、error が表示される。
    /// page がまだ最初の data を待っているかどうか: 現在の error はその page 自体のものである。
    fn page_waiting(&self) -> bool {
        self.loading || (self.page == Page::Home && self.home_loading)
    }

    fn on_error(&mut self, e: String) {
        if let Some(Dialog::Collaborate { info, busy, .. }) = &mut self.dialog {
            *busy = false;
            // 一度も読み込まれなかった場合は表示するものがない。
            if info.is_none() {
                self.dialog = None;
            }
        }
        // まだ最初の data を待っている page は、永遠に読み込み続けるのではなく retry を表示する。
        self.load_failed |= self.page_waiting();
        self.loading = false;
        self.home_loading = false;
        self.radio_pending = false;
        if let Some(h) = &mut self.home {
            h.loading_more = None;
            h.picks_loading = false;
        }
        self.toast(e);
    }
}

/// 再生を停止するまでに連続して skip される再生できない曲の数。
const MAX_SKIPS: u32 = 3;

/// 多数の曲の download が完了した際の結果。選択範囲の title は空である。
fn download_summary(r: &crate::backend::DownloadRun, title: &str) -> String {
    let name = if title.is_empty() {
        String::new()
    } else {
        format!(" {}", crate::tr!("status-download-quoted-title", title = title))
    };
    let songs = crate::tr!("status-songs", count = r.saved);
    let mut msg = if r.cancelled {
        crate::tr!("status-download-stopped", name = name.as_str(), songs = songs.as_str())
    } else if r.saved == 0 && r.failed.is_empty() {
        return if title.is_empty() { crate::tr!("status-download-already").to_owned() } else { crate::tr!("status-download-name-already", title = title) };
    } else {
        crate::tr!("status-download-done", name = name.as_str(), songs = songs.as_str())
    };
    if r.skipped > 0 && !r.cancelled {
        msg += &format!(", {}", crate::tr!("status-download-already-count", count = r.skipped));
    }
    if !r.failed.is_empty() {
        let few: Vec<&str> = r.failed.iter().take(3).map(String::as_str).collect();
        let more = if r.failed.len() > 3 { ", …" } else { "" };
        let details = format!("{}{more}", few.join(", "));
        msg += &format!("; {}", crate::tr!("status-download-fail-count", count = r.failed.len(), details = details));
    }
    msg
}

#[cfg(test)]
mod download_summary_tests {
    use super::download_summary;
    use crate::backend::DownloadRun;

    fn run(saved: usize, skipped: usize, failed: &[&str], cancelled: bool) -> DownloadRun {
        let failed: Vec<String> = failed.iter().map(|s| s.to_string()).collect();
        DownloadRun { key: "PL1".into(), title: "Mix".into(), total: saved + failed.len(), done: saved + failed.len(), saved, skipped, failed, cancelled, ..Default::default() }
    }

    #[test]
    fn says_what_a_run_did() {
        let name = "Mix";
        assert_eq!(download_summary(&run(37, 3, &[], false), name), "Downloaded \u{201c}Mix\u{201d}: 37 songs, 3 already there");
        assert_eq!(download_summary(&run(0, 12, &[], false), name), "\u{201c}Mix\u{201d} is downloaded already");
        assert_eq!(download_summary(&run(0, 2, &[], false), ""), "Downloaded already");
        assert_eq!(download_summary(&run(5, 0, &[], true), name), "Stopped downloading \u{201c}Mix\u{201d}: 5 songs saved");
        assert_eq!(
            download_summary(&run(1, 0, &["A", "B", "C", "D"], false), ""),
            "Downloaded: 1 song; 4 couldn't be downloaded (A, B, C, …)"
        );
    }
}

/// account が原因で曲が失敗した場合 (Premium 限定、または sign in が必要)、
/// skip の代わりに表示する message: そのような album の残りも同じように
/// 失敗する。
enum AccountBlock {
    Premium,
    SignIn,
}

fn account_block(msg: &str, logged_in: bool) -> Option<AccountBlock> {
    let m = msg.to_ascii_lowercase();
    if m.contains("premium") {
        Some(AccountBlock::Premium)
    } else if !logged_in && (m.contains("sign in") || m.contains("age-restricted") || m.contains("confirm your age")) {
        Some(AccountBlock::SignIn)
    } else {
        None
    }
}

#[cfg(test)]
mod account_block_tests {
    use super::account_block;

    #[test]
    fn account_errors_stop_instead_of_skipping() {
        assert!(account_block("sign in to play this song", false).is_some());
        assert!(account_block("sign in to play this song", true).is_none());
        assert!(account_block("This video is only available to Music Premium members", true).is_some());
        assert!(account_block("decode: end of stream", false).is_none());
    }
}
