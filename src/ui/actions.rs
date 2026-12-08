//! クリックやキーが求めるもの: ページがキューに入れる actions と、キーボードショートカット。

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::backend::{LinkUse, Req, UnlikeVersions};
use crate::link::Link;
use crate::model::{Target, Track};

use super::lists::{self, LIBRARY_SONGS, LIKED_MUSIC};
use super::queue::QueueFill;
use super::undo::Undo;
use super::{Action, App, Dialog, LibTab, NpTab, Page, Unlike, jam, palette, transfer};

impl App {
    pub(super) fn heard_like_action(&self, like: bool) -> Option<Action> {
        Some(Action::LikeHeard { like, video_id: self.playing_id()?.to_owned(), generation: self.generation })
    }

    fn request_unlike(&mut self, unlike: Unlike) {
        if !self.logged_in {
            self.toast(crate::tr!("status-sign-in-like"));
            return;
        }
        match unlike {
            Unlike::Track(track) => {
                if let Some(id) = track.stands_for.clone() {
                    let video = Track { id, video: true, stands_for: None, ..track.clone() };
                    self.unlike_versions(track, video);
                    return;
                }
                let send = Req::Like { video_id: track.id.clone(), like: false };
                self.unlike_soon(vec![track], send);
            }
            Unlike::Versions(song, video) => self.unlike_versions(song, video),
            Unlike::Selection(tracks) => self.set_many_likes(tracks, false),
            Unlike::Rating(track) => {
                let send = Req::RemoveRating { video_id: track.id.clone(), was_disliked: false };
                self.unlike_soon(vec![track], send);
            }
        }
    }

    fn unlike_versions(&mut self, song: Track, video: Track) {
        let send = Req::UnlikeBoth { song: song.id.clone(), video: video.id.clone() };
        self.unlike_soon(vec![song, video], send);
    }

    fn set_many_likes(&mut self, tracks: Vec<Track>, like: bool) {
        if !self.logged_in {
            self.toast(crate::tr!("status-sign-in-like"));
            return;
        }
        // unlike の送信待ちである曲を like する場合: それらの曲は like されたままになるため、送信されない。
        if like && tracks.iter().any(|t| self.unliking_soon(&t.id)) {
            self.undo();
        }
        let tracks: Vec<Track> = tracks.into_iter().filter(|t| self.liked.contains(&t.id) != like).collect();
        if tracks.is_empty() { return; }
        let stand_ins = tracks.iter().filter(|_| !like).filter_map(|t| Some((t.id.clone(), t.stands_for.clone()?))).collect();
        let versions = UnlikeVersions { stand_ins, ..Default::default() };
        let send = Req::LikeMany { video_ids: tracks.iter().map(|t| t.id.clone()).collect(), like, versions };
        if !like {
            return self.unlike_soon(tracks, send);
        }
        self.set_liked(&tracks, true);
        if tracks.len() > 10 {
            self.toast(crate::tr!("status-liking", count = tracks.len()));
        }
        self.backend.request(send);
    }

    pub(super) fn apply(&mut self, a: Action) {
        // 他人の jam 内では、再生の変更はホストへのリクエストになる。
        let a = if self.jam.guest() {
            match jam::guest_action(self, a) {
                Some(a) => a,
                None => return,
            }
        } else {
            a
        };
        match a {
            // すでに再生中の曲をクリックした場合は、再開ではなく一時停止/再開する。
            Action::Play(tracks, i) | Action::PlayFound(tracks, i) if tracks.get(i).is_some_and(|t| self.playing_song().is(&t.id)) && self.resume_at.is_none() => {
                self.toggle()
            }
            Action::PlayFound(tracks, i) => {
                self.queue_source = self.page_source();
                self.play_list(tracks, i);
            }
            Action::Play(tracks, i) => {
                self.queue_source = self.page_source();
                let fill = self.page_fill(&tracks);
                self.play_list_filling(tracks, i, fill);
            }
            Action::Shuffle(tracks) => {
                self.queue_source = self.page_source();
                let fill = self.page_fill(&tracks);
                self.play_shuffled(tracks, fill);
            }
            Action::TogglePlay => self.toggle(),
            Action::TransferPick(t) => transfer::use_pick(self, t),
            // すでに保持している場合: 即座に開始する。そうでない playlist は最初のページから開始する。
            Action::PlayCollection(Target::Album(id) | Target::Playlist(id), shuffle) if self.opened(&id).is_some() => self.play_opened(id, shuffle),
            Action::PlayCollection(target, shuffle) => {
                self.toast(crate::tr!("status-starting-playback"));
                self.drop_pending_play();
                self.play_pending = Some((target.clone(), shuffle));
                match target {
                    Target::Playlist(id) => self.load_list(&id, false, false),
                    target => self.backend.request(Req::PlayCollection { target }),
                }
            }
            Action::Open(Target::Song(t)) | Action::Radio(t) if self.explicit_hidden(&t) => {}
            // 再生中の曲からの radio: 再生は継続し、radio が後続の予定を置き換える。これは
            // YouTube Music の Start radio と同じである。そのカードをクリックした場合 (曲の
            // radio を開始する) も、最初から開始するのではなく同じ動作になる。
            Action::Open(Target::Song(t)) | Action::Radio(t) if self.playing_song().is(&t.id) => {
                let Some(cur) = self.queue.keep_current() else { return };
                super::jam::queue_replaced(self, true);
                self.queue_source = None;
                if !self.radio_pending {
                    self.radio_pending = true;
                    self.backend.request(Req::Radio { song_of: self.song_of(&cur), seed: cur.id, smart: false });
                }
            }
            Action::Open(Target::Song(t)) | Action::Radio(t) => {
                self.queue_source = None;
                self.play_for_radio(t.clone());
                if !self.radio_pending {
                    self.radio_pending = true;
                    self.backend.request(Req::Radio { song_of: self.song_of(&t), seed: t.id, smart: false });
                }
            }
            Action::Open(Target::Album(id)) => self.go(Page::Album(id)),
            // Library › Songs は playlist ページではなく、タブである。
            Action::Open(Target::Playlist(id)) if id == LIBRARY_SONGS => self.go(Page::Library(LibTab::Saved)),
            Action::Open(Target::Playlist(id)) => self.go(Page::Playlist(id)),
            Action::Open(Target::Artist(id)) => self.go(Page::Artist(id)),
            Action::OpenLink(link, queue) => self.open_link(link, queue),
            Action::PlayNext(t) | Action::Enqueue(t) | Action::QueueInsert { track: t, .. } if self.explicit_hidden(&t) => {}
            Action::PlayNext(t) => {
                let id = t.id.clone();
                let start = self.queue.play_next(t);
                super::jam::host_added(self, &id, true);
                self.toast(crate::tr!("status-playing-next"));
                if start {
                    self.play_current();
                } else {
                    self.prefetch_next();
                }
            }
            Action::Enqueue(t) => {
                let id = t.id.clone();
                let start = self.queue.enqueue(t);
                super::jam::host_added(self, &id, false);
                self.toast(crate::tr!("status-added-queue"));
                if start {
                    self.play_current();
                }
            }
            Action::Go(p) => self.go(p),
            Action::QueueJump(i) => {
                // その行はすでに存在しない場合がある: クリック後にキューが変更されているためである。
                if i >= self.queue.tracks.len() {
                    return;
                }
                self.drop_pending_play();
                self.queue.index = Some(i);
                self.queue.drop_explicit();
                self.picked = true;
                self.play_current();
            }
            Action::QueueRemove(i) => {
                if let Some(saved) = self.queue.remove(i) {
                    self.toast_undo(crate::tr!("status-removed-queue"), Undo::Queue(saved));
                    self.prefetch_next();
                }
            }
            Action::QueueClear => {
                if let Some(saved) = self.queue.clear() {
                    self.toast_undo(crate::tr!("status-cleared-queue"), Undo::Queue(saved));
                }
            }
            Action::Undo => self.undo(),
            Action::QueueInsert { gap, track } => {
                // ホストが望む位置へドロップする: As added のため、By listener では移動しない。
                self.jam.order = super::jam::Order::Added;
                let id = track.id.clone();
                self.queue.insert_at(gap, track);
                super::jam::host_added(self, &id, false);
                self.toast(crate::tr!("status-added-queue"));
                self.prefetch_next();
            }
            Action::QueueMove { from, gap, id } => {
                if self.queue.tracks.get(from).is_some_and(|t| t.id == id) && self.queue.move_track(from, gap) {
                    // ホスト自身の順序であり、By listener では元に戻ってしまう。
                    self.jam.order = super::jam::Order::Added;
                    self.prefetch_next();
                }
            }
            Action::ToggleVideo => {
                self.show_video = !self.show_video;
                // その曲が再生中である場合: video は自身の audio と同期している場合にのみ維持される。
                // 曲の music video は Video off で切り替わり、Video on では曲はそのままになる。
                if self.show_video == self.current().is_some_and(Track::has_video) {
                    self.play_listed_upload();
                } else if !self.show_video && self.current().is_some_and(|t| t.music_video) && self.play_songs && !self.jam.active() {
                    self.play_song_version();
                }
            }
            // 曲の switch で選択した場合、Video または Song の選択は video にも適用される。それは
            // video 自身の switch と同じである。
            Action::SongVideo(video) => {
                self.show_video = video;
                if video {
                    self.play_music_video();
                } else {
                    self.play_listed_upload();
                }
            }
            Action::Seek(secs) => {
                self.seek_to(Duration::from_secs_f32(secs.max(0.0)));
                self.lyric_view.resume();
            }
            Action::LoopStart(_) | Action::LoopEnd(_) | Action::LoopClear => {
                match a {
                    Action::LoopStart(secs) => self.loop_start_at(secs),
                    Action::LoopEnd(secs) => self.loop_end_at(secs),
                    _ => self.ab_loop = None,
                }
                // ループ中は、次に続くよう staged された曲は再生されず、終端付近で保留された曲は
                // ループが終わった時点で再生される: ここから再度 staged される (またはされない)。
                self.clear_staged();
                self.audio.send(crate::audio::AudioCmd::ClearNext);
            }
            Action::Like(t, false) => self.request_unlike(Unlike::Track(t)),
            Action::Like(t, true) => {
                if !self.logged_in {
                    self.toast(crate::tr!("status-sign-in-like"));
                    return;
                }
                // unlike の送信待ちの間に再度 like された場合: その unlike は送信されない。
                if self.unliking_soon(&t.id) {
                    return self.undo();
                }
                // Optimistic: like の状態とキャッシュされた Liked songs リストを今すぐ更新する。
                self.set_liked(std::slice::from_ref(&t), true);
                self.backend.request(Req::Like { video_id: t.id, like: true });
            }
            // 再生中のものに対する heart は、music video と、それを代替する song version の
            // 両方を表す: それを取り消すと、存在する方の両方の like が取り消される。
            Action::LikeHeard { like, video_id, generation } => {
                if generation != self.generation || self.playing_id() != Some(video_id.as_str()) {
                    return;
                }
                let Some(heard) = self.playing_track().cloned() else { return };
                let video = self.playing_as().and(self.current()).cloned();
                // unlike の送信待ちの間に再度 like された場合: 両方とも元の状態に戻る。
                if like && [Some(&heard), video.as_ref()].into_iter().flatten().any(|t| self.unliking_soon(&t.id)) {
                    return self.undo();
                }
                match video.filter(|_| !like) {
                    Some(video) => self.request_unlike(Unlike::Versions(heard, video)),
                    _ => self.apply(Action::Like(heard, like)),
                }
            }
            Action::LikeMany(tracks, false) => self.request_unlike(Unlike::Selection(tracks)),
            Action::LikeMany(tracks, true) => self.set_many_likes(tracks, true),
            Action::Dislike(t) => {
                if !self.logged_in { self.toast(crate::tr!("status-sign-in-rate")); return; }
                let id = Some(t.id.as_str());
                let skip_generation = (!self.jam.guest() && (self.current_id() == id || self.playing_id() == id)).then_some(self.generation);
                self.rating(|id| id == t.id);
                self.set_liked(std::slice::from_ref(&t), false);
                self.backend.request(Req::Dislike { video_id: t.id, skip_generation });
            }
            Action::RemoveDislike(video_id) => {
                if !self.logged_in { self.toast(crate::tr!("status-sign-in-rate")); return; }
                self.rating(|id| id == video_id);
                self.backend.request(Req::RemoveRating { video_id, was_disliked: true });
            }
            Action::RemoveLike(track) => self.request_unlike(Unlike::Rating(track)),
            Action::Share(target) => {
                self.share_pending = Some(share_url(&target));
                self.toast(crate::tr!("status-link-copied"));
            }
            Action::Pin(id, on) => {
                self.pinned.retain(|p| *p != id);
                if on {
                    self.pinned.insert(0, id);
                }
            }
            Action::Download(track) => {
                self.toast(crate::tr!("status-downloading", title = track.title.as_str()));
                // music video の代わりに再生される song version: その video もファイルで再生される。
                let for_video = if self.playing_as().is_some_and(|s| s.id == track.id && !s.has_video()) { self.current_id().map(str::to_owned) } else { None };
                self.backend.request(Req::Download { track, for_video });
            }
            Action::DownloadMany(target, title, tracks) => {
                self.backend.request(Req::DownloadMany { target, title, tracks, confirmed: false });
            }
            Action::CancelDownload(key) => self.backend.cancel_downloads(&key),
            Action::KeepDownloaded(id, on) => self.keep_downloaded(&id, on),
            Action::AddToPlaylist(tracks) => {
                if self.logged_in { self.dialog = Some(Dialog::PickPlaylist { tracks, query: String::new() }); }
                else { self.toast(crate::tr!("status-sign-in-edit")); }
            }
            Action::RemoveFromPlaylist(mut rows) => {
                let Some(c) = self.current_collection().filter(|c| c.owned && !c.is_album) else { return };
                rows.sort_unstable();
                rows.dedup();
                rows.retain(|&i| c.set_ids.get(i).is_some_and(Option::is_some));
                if rows.is_empty() {
                    self.toast(crate::tr!("status-playlist-reload"));
                    return;
                }
                let items: Vec<(String, String)> = rows.iter().map(|&i| (c.tracks[i].id.clone(), c.set_ids[i].clone().unwrap_or_default())).collect();
                let playlist = c.id.clone();
                let taken = lists::taken(c, &rows);
                // Optimistic: 行を今すぐ削除する。YouTube Music へは Undo が消えた時点で通知され、
                // 確認が返ると playlist が再読み込みされる。
                c.remove_rows(&rows);
                log::debug!("list {playlist}: removing {} entries", items.len());
                self.lists.edits.remove(&playlist, &items);
                self.sync_card_count(&playlist);
                self.selection.clear();
                self.toast_undo(crate::tr!("status-removed-playlist"), Undo::Removal { id: playlist, rows: taken });
            }
            Action::PlaylistMove { from, gap, id } => {
                // drag 中に開始した読み込みは、古い順序で応答してしまう。
                if self.page_list().is_some_and(|p| self.lists.loading(p)) {
                    return self.toast(crate::tr!("status-playlist-loading"));
                }
                if let Some(list) = self.page_list().map(str::to_owned) {
                    self.settle_removal(&list);
                }
                let Some(c) = self.current_collection().filter(|c| c.owned && !c.is_album && c.tracks.get(from).is_some_and(|t| t.id == id)) else { return };
                let playlist_id = c.id.clone();
                match c.move_row(from, gap) {
                    Some((set_id, before)) => {
                        // 選択した行は番号で指定する。
                        self.selection.clear();
                        let move_id = self.lists.move_sent(&playlist_id);
                        self.backend.request(Req::MoveInPlaylist { playlist_id, move_id, set_id, before });
                    }
                    None => self.toast(crate::tr!("status-playlist-reload")),
                }
            }
            Action::NewPlaylist(tracks) => {
                if self.logged_in { self.dialog = Some(Dialog::NewPlaylist { title: String::new(), tracks }); }
                else { self.toast(crate::tr!("status-sign-in-create")); }
            }
            Action::SortPlaylist(id, actions) => {
                self.sorting.insert(id.clone(), super::lists::SortWait::new(actions.clone()));
                self.backend.request(Req::SortPlaylist { id, actions });
            }
            Action::EditPlaylist => {
                // すでに閉じられた Edit playlist のために選択された画像ではない: その時点から
                // 開いたままの picker は、古いスロットへ書き込む。
                self.picked_cover = Default::default();
                if let Some(c) = self.current_collection().filter(|c| !c.is_album) {
                    self.dialog = Some(Dialog::EditPlaylist {
                        id: c.id.clone(), title: c.title.clone(), description: c.description.clone().unwrap_or_default(), privacy: None,
                        thumbs: c.thumbs.clone(), cover: None,
                    });
                }
            }
            Action::Collaborate => {
                if let Some(id) = self.current_collection().filter(|c| !c.is_album && c.owned).map(|c| c.id.clone()) {
                    self.backend.request(Req::Collaboration(id.clone()));
                    self.dialog = Some(Dialog::Collaborate { id, info: None, busy: true, confirm_off: false });
                }
            }
            Action::DeleteUpload(t) => {
                if let Some(entity) = crate::ytm::upload_entity(&t.id) {
                    self.dialog = Some(Dialog::ConfirmDeleteUpload { entity, title: t.title });
                }
            }
            Action::DeletePlaylist => {
                if let Some(c) = self.current_collection().filter(|c| !c.is_album) {
                    self.dialog = Some(Dialog::ConfirmDelete { id: c.id.clone(), title: c.title.clone() });
                }
            }
            Action::SaveCollection(id, save) => {
                if self.logged_in { self.backend.request(Req::SaveCollection { id, save }); }
                else { self.toast(crate::tr!("status-sign-in-save")); }
            }
            Action::Subscribe(on) => {
                if !self.logged_in {
                    self.toast(crate::tr!("status-sign-in-subscribe"));
                } else if let Some(a) = self.artist.as_mut().filter(|a| a.subscribed != on)
                    && let Some(channel_id) = a.channel_id.clone()
                    // 一度に1件のみで、キューには入れない: 実行中は pill がグレーアウトされる。
                    && self.subscriptions.start(&channel_id, on)
                {
                    // 即座に表示する。YouTube Music が拒否した場合は元に戻す。
                    a.subscribed = on;
                    self.backend.request(Req::Subscribe { channel_id, on });
                }
            }
            Action::HomeChip(params) => {
                self.home_loading = true;
                if let Some(h) = &mut self.home {
                    h.shelves.clear();
                    for c in &mut h.chips {
                        c.selected = false;
                    }
                }
                self.home_mood = params.is_some();
                self.backend.request(Req::Home(params));
            }
            Action::OpenNowPlaying(open) => {
                if self.current().is_some() {
                    self.np_open = open;
                }
            }
            Action::Mini(on) => self.mini.request(on),
        }
    }

    /// このページからの再生が何から再生するか: 再生ボタンと行は、それらが存在するページから再生する。
    fn page_source(&self) -> Option<Target> {
        match &self.page {
            Page::Album(id) => Some(Target::Album(id.clone())),
            Page::Playlist(id) => Some(Target::Playlist(id.clone())),
            Page::Library(LibTab::Songs) => Some(Target::Playlist(LIKED_MUSIC.into())),
            Page::Library(LibTab::Saved) => Some(Target::Playlist(LIBRARY_SONGS.into())),
            Page::Artist(id) => Some(Target::Artist(id.clone())),
            _ => None,
        }
    }

    /// `tracks` は画面上の playlist のうち、まだ受信中のものすべてである: 残りは後から続く。
    fn page_fill(&self, tracks: &[Track]) -> Option<QueueFill> {
        let id = self.page_list().filter(|id| self.receiving(id))?;
        let o = self.opened(id).filter(|o| o.c.tracks.len() == tracks.len())?;
        Some(QueueFill { id: id.to_owned(), load: o.load, ran_out: false })
    }

    fn open_link(&mut self, link: Link, queue: bool) {
        let known = self.link_preview.take().filter(|(l, _)| *l == link).and_then(|(_, song)| song.ok());
        if crate::link::parse(&self.search_text).is_some() {
            self.reset_search();
        }
        // キュー向けの曲はそれぞれキューへ入る。それ以外の場合、求められるのは最新のリンクである。
        let queue = queue && matches!(link, Link::Song { .. });
        if !queue {
            self.link_pending = None;
        }
        match (&link, known) {
            (Link::Page(target), _) => return self.apply(Action::Open(target.clone())),
            (Link::Jam(code), _) => return jam::open_link(self, code.clone()),
            (Link::Song { .. }, Some(t)) if queue => return self.apply(Action::Enqueue(t)),
            (Link::Song { list: None, .. }, Some(t)) => return self.play_linked(t),
            (Link::Song { .. }, _) if queue => return self.backend.request(Req::Link { link, to: LinkUse::Queue }),
            (Link::Song { list, .. }, _) => {
                // playlist 全体には少し時間がかかる。
                if list.is_some() {
                    self.toast(crate::tr!("status-starting-playback"));
                }
                self.drop_pending_play();
            }
            (Link::Resolve(_), _) => {}
        }
        self.link_pending = Some(link.clone());
        self.backend.request(Req::Link { link, to: LinkUse::Open });
    }

    /// リンクの曲: そのカードからの場合と同じだが、再生中で一時停止しているものも再生を続ける。
    pub(super) fn play_linked(&mut self, t: Track) {
        let hidden = self.hide_explicit && t.explicit;
        let paused = !hidden && !self.playing() && !self.jam.guest() && self.playing_song().is(&t.id);
        self.drop_pending_play();
        self.apply(Action::Open(Target::Song(t)));
        if paused {
            self.toggle();
        }
    }

    pub(super) fn shortcuts(&mut self, ctx: &egui::Context) {
        // Space または矢印キーは、押されているのではなく、ショートカットとして選択されている。
        if self.hotkeys.capturing() {
            return;
        }
        palette::shortcut(self, ctx);
        let typing = ctx.egui_wants_keyboard_input();
        // テキストボックス内では、Ctrl+矢印キーは単語 (および行) 単位でカーソルを移動する。一方、
        // フォーカスされたボタンや slider 上では、スキップや音量変更として機能する。
        let editing = ctx.text_edit_focused();
        let backup_prompt_open = self.backup_prompt == super::BackupPrompt::Open && self.dialog.is_none();
        let i = ctx.input(|i| {
            // 押すたびに1回のみで、Ctrl+F など他の意味を持つ組み合わせでは発動しない。
            let k = |key: egui::Key| {
                !typing
                    && i.events.iter().any(|e| matches!(e, egui::Event::Key { key: which, pressed: true, repeat: false, modifiers, .. } if *which == key &&!modifiers.ctrl && !modifiers.alt && !modifiers.command))
            };
            let ctrl = |key| !editing && i.modifiers.ctrl && i.key_pressed(key);
            (
                k(egui::Key::Space),
                (!backup_prompt_open && i.pointer.button_pressed(egui::PointerButton::Extra1))
                    || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft)),
                (!backup_prompt_open && i.pointer.button_pressed(egui::PointerButton::Extra2))
                    || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight)),
                ctrl(egui::Key::ArrowRight),
                ctrl(egui::Key::ArrowLeft),
                k(egui::Key::L),
                k(egui::Key::F) || k(egui::Key::F11),
                i.key_pressed(egui::Key::Escape),
                ctrl(egui::Key::ArrowUp),
                ctrl(egui::Key::ArrowDown),
                // 押すたびに1回のみ: 長押ししても往復しない。
                i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::M, pressed: true, repeat: false, modifiers, .. } if modifiers.ctrl)),
                // こちらも押すたびに1回のみ: 長押ししても繰り返しごとにリクエストは発動しない。
                i.events.iter().any(|e| {
                    matches!(e, egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                        if !editing && (*key == egui::Key::F5 || (*key == egui::Key::R && modifiers.ctrl)))
                }),
                // Close to tray が有効でも実際に終了する: GNOME には終了先の tray がないためである (#143)。
                i.modifiers.command && i.key_pressed(egui::Key::Q),
                // toast の Undo である。Shift を併用すると redo になるが、redo は存在しない。
                !editing && i.modifiers.command && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
            )
        });
        let (space, back, fwd, next, prev, lyr, full, esc, vol_up, vol_down, mini, refresh, quit, undo) = i;
        // ← と → は seek に使う。ただし画面上の要素がそれらを使う場合を除く: フォーカスされた widget は
        // それらでフォーカスを移動し (テキストボックス内ではカーソルを移動し)、menu、dialog、または
        // palette が player の前面にある場合も同様である。
        let covered = self.palette.is_open() || self.dialog.is_some() || egui::Popup::is_any_open(ctx) || ctx.memory(|m| m.top_modal_layer()).is_some();
        if !typing && !covered {
            let seeks: Vec<(bool, bool)> = ctx.input(|i| {
                i.events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Key { key: key @ (egui::Key::ArrowLeft | egui::Key::ArrowRight), pressed: true, repeat, modifiers, .. } if modifiers.is_none() => {
                            Some((*key == egui::Key::ArrowLeft, *repeat))
                        }
                        _ => None,
                    })
                    .collect()
            });
            for (back, repeat) in seeks {
                self.seek_by_key(ctx, back, repeat);
            }
        }
        if undo && self.undo.is_some() {
            self.actions.push(Action::Undo);
        }
        if quit {
            self.quit(ctx);
        }
        if mini {
            self.actions.push(Action::Mini(!self.mini.target()));
        }
        // mini player には移動先のページや now playing がなく、復帰中のウィンドウも
        // 復帰が完了するまでは同様である。
        let (back, fwd, lyr, full, esc, refresh) =
            if self.mini.busy() { (false, false, false, false, false, false) } else { (back, fwd, lyr, full, esc, refresh) };
        if refresh {
            self.refresh();
        }
        if space {
            self.toggle();
        }
        if back {
            self.nav_back(ctx);
        }
        if fwd {
            self.nav_forward();
        }
        if next {
            self.next();
        }
        if prev {
            self.prev();
        }
        if lyr {
            self.toggle_lyrics();
        }
        if full && self.np_open {
            self.toggle_fullscreen(ctx);
        }
        // 開いている menu や dialog は、この Esc を自身のために使う。
        if esc && !egui::Popup::is_any_open(ctx) && ctx.memory(|m| m.top_modal_layer()).is_none() {
            if self.row_drag.take().is_some() {
                // drag のみを対象とする。
            } else if self.fullscreen {
                self.set_fullscreen(ctx, false);
            } else if (self.page == Page::Settings || self.settings_open) && !self.np_open {
                // まず検索、次に Settings 自体を対象とする。
                if self.settings_query.is_empty() {
                    self.leave_settings();
                } else {
                    self.settings_query.clear();
                }
            } else {
                self.np_open = false;
            }
        }
        if vol_up || vol_down {
            self.nudge_volume(vol_up);
        }
    }

    /// 歌詞付きの now playing を表示する、またはそこから戻る (L)。
    pub(super) fn toggle_lyrics(&mut self) {
        if self.current().is_some() {
            self.np_open = !self.np_open;
            self.np_tab = NpTab::Lyrics;
        }
    }

    /// now playing での全画面表示、またはそこから戻る (F)。
    pub(super) fn toggle_fullscreen(&mut self, ctx: &egui::Context) {
        // video が表示されている場合、全画面はその video のものになる。これは YouTube での F と同じである。
        if self.fullscreen {
            self.set_fullscreen(ctx, false);
        } else if self.shown_video().is_some() {
            self.set_video_fullscreen(ctx, true);
        } else {
            self.set_fullscreen(ctx, true);
        }
    }

    /// now playing ではキューはその Up next パネルであり、それ以外では side panel である。
    pub(super) fn queue_shown(&self) -> bool {
        if self.np_open { self.np_tab == NpTab::UpNext } else { self.queue_open }
    }

    pub(super) fn toggle_queue(&mut self) {
        if self.np_open {
            self.np_tab = if self.queue_shown() { NpTab::Art } else { NpTab::UpNext };
        } else {
            self.queue_open = !self.queue_open;
        }
    }

    pub(super) fn nudge_volume(&self, up: bool) {
        let v = (self.audio.volume() + if up { 0.05 } else { -0.05 }).clamp(0.0, 1.0);
        self.audio.set_volume(v);
    }

    /// mini player へ入る、またはそこから戻る。全画面は1フレーム先に終了する。
    pub(super) fn set_mini(&mut self, ctx: &egui::Context, on: bool, now: f64) {
        if on == self.mini.active() {
            return;
        }
        if on && self.fullscreen {
            self.set_fullscreen(ctx, false);
            self.mini.request(true);
            return;
        }
        if on && !self.pending_unlikes().is_empty() {
            self.toast = None;
            self.settle();
        }
        // video が表示されている場合、mini player はその video になる (picture in picture)。
        let video = on && self.np_open && self.shown_video().is_some();
        self.mini.toggle(ctx, now, video);
    }

    /// YouTube と同様に、video のみを全画面表示する。終了することは全画面を終了することである。
    pub(super) fn set_video_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.set_fullscreen(ctx, on);
        self.video_full = on;
        super::layout::wake_video_controls(ctx);
    }

    pub(super) fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        self.video_full = false;
        // 表示がその下で変更されたときに drag された seek は終了し、cover player は表示された状態で開始する。
        self.seek_drag = None;
        super::layout::wake_cover_player(ctx);
        // Windows: winit のテーマなしフレームのちらつきなしに、1ステップで実行する。
        if !crate::fullscreen::set(on) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        }
        ctx.request_repaint();
    }
}

/// それへのリンクが他者向けに開くかどうか: アップロードされた album や artist のページは、
/// それをアップロードしたアカウントに対してのみ開く。
pub(super) fn shareable(target: &Target) -> bool {
    !matches!(target, Target::Album(id) | Target::Artist(id) if crate::ytm::uploaded(id))
}

fn share_url(target: &Target) -> String {
    match target {
        Target::Song(t) => format!("https://music.youtube.com/watch?v={}", t.id),
        Target::Playlist(id) => format!("https://music.youtube.com/playlist?list={}", crate::ytm::list_id(id)),
        Target::Album(id) => format!("https://music.youtube.com/browse/{id}"),
        Target::Artist(id) => format!("https://music.youtube.com/channel/{id}"),
    }
}

/// artist ページからの登録と登録解除: 一度に1件のみで、それぞれが確定した内容を保持する。
/// そのため、変更前に要求された artist ページがそれを元に戻すことはない。
#[derive(Default)]
pub(super) struct Subscriptions {
    /// 実行中の1件: その channel と、登録するかどうか。
    running: Option<(String, bool)>,
    /// 各 channel の最後の変更: 現在の状態と、YouTube Music が応答した時刻。
    settled: HashMap<String, (bool, Instant)>,
}

impl Subscriptions {
    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// 別のものが実行中でなければ、1件を開始する。
    pub(super) fn start(&mut self, channel: &str, on: bool) -> bool {
        if self.busy() {
            return false;
        }
        self.running = Some((channel.to_owned(), on));
        true
    }

    /// その応答により次が開始できる: channel の現在の状態。
    pub(super) fn finish(&mut self, channel: &str, on: bool, ok: bool) -> bool {
        self.running = None;
        let now = on == ok;
        self.settled.insert(channel.to_owned(), (now, Instant::now()));
        now
    }

    /// `asked` 時点で要求された artist ページが、その channel を登録済みとして表示するかどうか:
    /// 実行中の変更、またはその後に応答した変更が別の状態を示さない限り、ページの表示に従う。
    pub(super) fn shown(&self, channel: &str, says: bool, asked: Instant) -> bool {
        match (&self.running, self.settled.get(channel)) {
            (Some((c, on)), _) if c == channel => *on,
            (_, Some(&(on, at))) if asked < at => on,
            _ => says,
        }
    }
}

#[cfg(test)]
mod subscription_tests {
    use super::*;

    #[test]
    fn one_at_a_time() {
        let mut s = Subscriptions::default();
        assert!(s.start("UCa", true));
        assert!(s.busy());
        assert!(!s.start("UCa", false), "a click while one runs does nothing");
        assert!(!s.start("UCb", true));
        assert!(s.finish("UCa", true, true));
        assert!(!s.busy());
        assert!(s.start("UCb", true));
        // 失敗した場合も次が開始でき、古い状態に戻る。
        assert!(!s.finish("UCb", true, false));
        assert!(!s.busy());
    }

    #[test]
    fn earlier_pages_dont_undo_a_change() {
        let mut s = Subscriptions::default();
        let before = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
        assert!(s.shown("UCa", true, before), "nothing changed here: the page says");
        s.start("UCa", true);
        // 実行中: ページがいつ取得されたかに関わらず、要求された内容が表示される。
        assert!(s.shown("UCa", false, before));
        assert!(s.shown("UCa", false, Instant::now()));
        assert!(!s.shown("UCb", false, before), "another channel: the page says");
        s.finish("UCa", true, true);
        assert!(s.shown("UCa", false, before), "asked before the answer: the answer stands");
        let after = Instant::now() + Duration::from_secs(1);
        assert!(!s.shown("UCa", false, after), "asked after it: the page says");
        // 拒否された登録解除では登録済みのままになり、それ以前のページより優先される。
        s.start("UCa", false);
        s.finish("UCa", false, false);
        assert!(s.shown("UCa", false, before));
    }
}

#[cfg(test)]
mod share_tests {
    use super::*;

    #[test]
    fn shares_youtube_music_urls() {
        let song = Track { id: "abc123".into(), title: String::new(), artists: vec![], ..Default::default() };
        assert_eq!(share_url(&Target::Song(song)), "https://music.youtube.com/watch?v=abc123");
        assert_eq!(share_url(&Target::Playlist("PL123".into())), "https://music.youtube.com/playlist?list=PL123");
        // podcast show はその playlist として共有される。
        assert_eq!(share_url(&Target::Playlist("MPSPPL123".into())), "https://music.youtube.com/playlist?list=PL123");
        assert_eq!(share_url(&Target::Album("MPRE123".into())), "https://music.youtube.com/browse/MPRE123");
        assert_eq!(share_url(&Target::Artist("UC123".into())), "https://music.youtube.com/channel/UC123");
    }

    #[test]
    fn uploaded_albums_and_artists_have_no_link_to_share() {
        assert!(!shareable(&Target::Artist("FEmusic_library_privately_owned_artist_detaila_po_CICr2crg7OWpchIIY29sZHBsYXk".into())));
        assert!(!shareable(&Target::Album("FEmusic_library_privately_owned_release_detailb_po_CICr2crg7OWpchIOZ2hvc3Qgc3Rvcmllcw".into())));
        assert!(shareable(&Target::Artist("UC123".into())));
        assert!(shareable(&Target::Album("MPRE123".into())));
    }
}
