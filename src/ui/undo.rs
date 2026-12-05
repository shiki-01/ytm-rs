//! 戻す button がない操作のための Undo。queue からの曲の削除、queue
//! のクリア、playlist からの曲の削除、like の取り消し、playlist の削除が対象である。これらを知らせる toast
//! には Undo があり (表示中は Ctrl+Z も有効)、YouTube Music へは toast が消えるか、次の toast が出るか、app が閉じる
//! ときに初めて伝えられる。それまではすべてここに保持され、
//! Undo は元の状態に戻すだけである。

use crate::backend::{Req, UnlikeVersions};
use crate::model::{Card, Target, Track};

use super::lists::{LIKED_MUSIC, Taken, Unliked};
use super::{App, LibTab, Page, queue};

pub enum Undo {
    Queue(queue::Saved),
    /// 評価を取り消す対象の正確な uploads、それ以前の liked 状態と rows、request。
    Unlike { targets: Vec<String>, liked: Vec<String>, was: Unliked, send: Box<Req> },
    /// playlist から取り除かれた rows。
    Removal { id: String, rows: Vec<Taken> },
    /// 削除された playlist と、library 内の位置を含むその card。
    Delete { id: String, card: Option<(usize, Card)> },
}

impl Undo {
    /// 確定した時点で YouTube Music へ伝える内容。
    fn into_req(self) -> Option<Req> {
        match self {
            Undo::Queue(_) => None,
            Undo::Unlike { send, .. } => Some(*send),
            Undo::Removal { id, rows } => Some(Req::RemoveFromPlaylist { items: items(&rows), playlist_id: id }),
            Undo::Delete { id, .. } => Some(Req::DeletePlaylist(id)),
        }
    }
}

/// 取り除かれた rows を、YouTube Music へ伝える形式にしたもの。
fn items(rows: &[Taken]) -> Vec<(String, String)> {
    rows.iter().map(|t| (t.track.id.clone(), t.set_id.clone().unwrap_or_default())).collect()
}

impl App {
    pub(super) fn toast_undo(&mut self, msg: impl Into<String>, undo: Undo) {
        self.toast = None;
        self.settle();
        self.toast = Some((msg.into(), -1.0));
        self.undo = Some(undo);
    }

    fn take_undo_request(&mut self) -> Option<Req> {
        let undo = self.undo.take()?;
        if let Undo::Unlike { targets, .. } = &undo {
            self.confirm_unliked(targets);
        }
        undo.into_req()
    }

    /// toast の Undo が消えた (または消えようとしている)。取り消せた内容は確定し、
    /// YouTube Music へ伝えられる。
    pub(super) fn settle(&mut self) {
        let Some(req) = self.take_undo_request() else { return };
        // YouTube Music が削除済みとして一覧表示するまでは load の間も隠す。今初めて伝えるためである。
        if let Req::RemoveFromPlaylist { playlist_id, items } = &req {
            self.lists.edits.remove(playlist_id, items);
        }
        self.backend.request(req);
    }

    /// 同様の処理を待機して行う。app の終了、sign out、channel の切り替えでは、
    /// 後回しにはできないためである。
    pub(super) fn settle_now(&mut self) {
        if self.undo.is_some() {
            self.toast = None;
        }
        if let Some(req) = self.take_undo_request() {
            self.backend.request_now(req);
        }
    }

    /// `tracks` の likes をここでは直ちに取り消し、Undo が消えた時点で (`send` により) YouTube Music からも
    /// 取り消す。
    pub(super) fn unlike_soon(&mut self, tracks: Vec<Track>, send: Req) {
        let mut targets: Vec<_> = tracks.iter().map(|t| t.id.clone()).collect();
        if let Req::LikeMany { versions, .. } = &send {
            targets.extend(versions.stand_ins.values().cloned());
        }
        if targets.iter().all(|id| self.unliking_soon(id)) {
            return;
        }
        self.rating(|id| targets.iter().any(|target| target == id));
        if !self.rating_settings.unlike_notices || self.mini.busy() {
            self.set_liked(&tracks, false);
            self.confirm_unliked(&targets);
            self.backend.request(send);
            return;
        }
        let liked = tracks.iter().filter(|t| self.liked.contains(&t.id)).map(|t| t.id.clone()).collect();
        let was = self.lists.unliking(&tracks);
        self.set_liked(&tracks, false);
        let msg = match send {
            Req::LikeMany { .. } => tr!("likes-removed", count = tracks.len()),
            _ => crate::tr!("status-removed-liked").to_owned(),
        };
        self.toast_undo(msg, Undo::Unlike { targets, liked, was, send: Box::new(send) });
    }

    fn confirm_unliked(&mut self, targets: &[String]) {
        for id in targets {
            self.ratings.confirm(id, crate::ytm::SongRating::Indifferent);
        }
    }

    pub(super) fn pending_unlikes(&self) -> &[String] {
        match &self.undo {
            Some(Undo::Unlike { targets, .. }) => targets,
            _ => &[],
        }
    }

    /// 送信前に同じ heart を再び click すると、Undo 可能な編集を取り消す。
    pub(super) fn unliking_soon(&self, id: &str) -> bool {
        self.pending_unlikes().iter().any(|target| target == id)
    }

    /// unlike が Undo 待ちの間に再び評価されようとしている曲。その unlike は
    /// それらの曲には適用しない (後で送信すると新しい評価を取り消してしまう) が、残りの取り消し対象については
    /// 今すぐ送信する。それらは unliked のままになる。
    pub(super) fn rating(&mut self, rated: impl Fn(&str) -> bool) {
        if !self.pending_unlikes().iter().any(|id| rated(id)) {
            return;
        }
        let Some(Undo::Unlike { targets, .. }) = self.undo.take() else { return };
        // その toast の Undo で取り消せるものは何も残っていない。
        self.toast = None;
        let (keep, rest): (Vec<_>, Vec<_>) = targets.into_iter().partition(|id| rated(id));
        if rest.is_empty() {
            return;
        }
        self.confirm_unliked(&rest);
        let versions = UnlikeVersions { keep: keep.into_iter().collect(), ..Default::default() };
        self.backend.request(Req::LikeMany { video_ids: rest, like: false, versions });
    }

    /// ここでは直ちに削除し、Undo が消えた時点で YouTube Music からも削除する。削除された playlist は
    /// 元に戻せない。
    pub(super) fn delete_soon(&mut self, id: String) {
        let card = self.playlist_cards().and_then(|cards| {
            let i = cards.iter().position(|c| matches!(&c.target, Target::Playlist(p) if *p == id))?;
            Some((i, cards.remove(i)))
        });
        self.leave_playlist(&id);
        self.toast_undo(crate::tr!("status-playlist-deleted"), Undo::Delete { id, card });
    }

    /// 削除された playlist の page から離れ、Back と Forward では skip する。
    pub(super) fn leave_playlist(&mut self, id: &str) {
        let gone = Page::Playlist(id.to_owned());
        if self.page == gone {
            self.go(Page::Library(LibTab::Playlists));
        }
        self.back.retain(|p| *p != gone);
        self.back.dedup();
        self.forward.retain(|p| *p != gone);
        self.forward.dedup();
    }

    /// playlist `id` からの曲の削除に失敗した。reload で戻るが、
    /// Undo 待ちのものは戻らない。
    pub(super) fn removal_failed(&mut self, id: &str) {
        self.lists.edits.removal_failed(id);
        if let Some(Undo::Removal { id: p, rows }) = &self.undo && p == id {
            self.lists.edits.remove(id, &items(rows));
        }
    }

    /// playlist `id` の順序が変わる前に確定させる。戻された rows は近くの rows を基準に配置される。
    pub(super) fn settle_removal(&mut self, id: &str) {
        if matches!(&self.undo, Some(Undo::Removal { id: p, .. }) if p == id) {
            self.settle();
        }
    }

    /// playlist `id` は削除待ちである。まだそれを含む library load では除外する。
    pub(super) fn deleting_soon(&self, id: &str) -> bool {
        matches!(&self.undo, Some(Undo::Delete { id: d, .. }) if d == id)
    }

    pub(super) fn undo(&mut self) {
        let Some(undo) = self.undo.take() else { return };
        match undo {
            Undo::Queue(_) if self.jam.guest() => self.toast(crate::tr!("jam-host-only-queue")),
            Undo::Queue(saved) => {
                let source = &self.queue_source;
                let Some(go_on) = self.queue.restore(saved, |id| matches!(source, Some(Target::Playlist(p)) if p == id)) else {
                    return self.toast(crate::tr!("status-queue-changed"));
                };
                // その load が終了したか、別の load に替わった。そのため、これ以上は何も来ない。
                let live = self.queue.fill.as_ref().is_some_and(|f| self.receiving(&f.id) && self.opened(&f.id).is_some_and(|o| o.load == f.load));
                if !live {
                    self.queue.fill = None;
                }
                super::jam::queue_came_back(self);
                self.toast = None;
                if go_on {
                    self.next();
                } else {
                    self.prefetch_next();
                }
            }
            Undo::Unlike { liked, was, .. } => {
                self.toast = None;
                self.liked.extend(liked);
                self.lists.unlike_undone(was);
                self.after_put_back(LIKED_MUSIC);
            }
            Undo::Removal { id, rows } => {
                self.toast = None;
                self.lists.put_back(&id, rows);
                self.after_put_back(&id);
            }
            Undo::Delete { card, .. } => {
                self.toast = None;
                match (self.playlist_cards(), card) {
                    (Some(cards), Some((i, card))) => cards.insert(i.min(cards.len()), card),
                    // 表示されている cards の中にない。library とともに戻る。
                    _ => self.request_library(),
                }
            }
        }
    }

    /// sidebar と Library が表示する playlists。library のもの、または前回起動時のもの。
    fn playlist_cards(&mut self) -> Option<&mut Vec<Card>> {
        self.library.as_mut().map(|l| &mut l.playlists).or(self.sidebar_cache.as_mut())
    }

    /// rows が `list` に戻った。その count と、その page 上の picks (row 番号による) を更新する。
    fn after_put_back(&mut self, list: &str) {
        self.sync_card_count(list);
        if self.page_list() == Some(list) {
            self.selection.clear();
        }
    }
}

