//! アルバム、プレイリスト、Liked Music をページと再生のために扱う: それらの読み込み
//! (`lists` を参照) と、到着する内容。

use std::collections::HashSet;

use crate::backend::{Collection, Req};
use crate::model::{Card, ShelfKind, Target, Track};
use crate::ytm::Duplicates;

use super::lists::{Arrival, Done, LIBRARY_SONGS, LIKED_MUSIC, Opened, Start};
use super::pages::thousands;
use super::queue::QueueFill;
use super::{App, Dialog};

impl App {
    /// queue が開始された元のもので、再生中の曲がその一部である場合: その種類
    /// のものか、その名前、および開く場所。
    pub(super) fn playing_from(&self) -> Option<(&'static str, String, Target)> {
        let source = self.queue_source.as_ref().filter(|_| !self.queue.plays_elsewhere())?;
        let current = self.current();
        // その card から直接再生された: 名前はその曲と一緒に届いた。
        let played = || self.played_title.as_ref().filter(|(t, _)| t == source).map(|(_, n)| n.clone());
        let (label, name) = match source {
            Target::Playlist(id) if id == LIKED_MUSIC => (
                crate::tr!("player-playing-playlist"),
                crate::tr!("nav-liked-songs").to_owned(),
            ),
            Target::Playlist(id) if id == LIBRARY_SONGS => (crate::tr!("player-playing-playlist"), crate::tr!("nav-songs").to_owned()),
            Target::Playlist(id) => {
                // 再生中は保持される; なくなった場合でも sidebar の list に名前がある。
                let sidebar = || {
                    let list = self.library.as_ref().map(|l| l.playlists.as_slice()).or(self.sidebar_cache.as_deref()).unwrap_or_default();
                    list.iter().find(|c| matches!(&c.target, Target::Playlist(p) if p == id)).map(|c| c.title.clone())
                };
                let opened = self.opened(id);
                let label = if opened.is_some_and(|o| o.c.is_show()) {
                    crate::tr!("player-playing-podcast")
                } else {
                    crate::tr!("player-playing-playlist")
                };
                (label, opened.map(|o| o.c.title.clone()).or_else(played).or_else(sidebar)?)
            }
            Target::Album(id) => {
                let from_song = || current?.album.as_ref().filter(|a| a.id.as_deref() == Some(id.as_str())).map(|a| a.name.clone());
                (crate::tr!("player-playing-album"), self.opened(id).map(|o| o.c.title.clone()).or_else(played).or_else(from_song)?)
            }
            Target::Artist(id) => {
                let from_song = || current?.artists.iter().find(|a| a.id.as_deref() == Some(id.as_str())).map(|a| a.name.clone());
                (crate::tr!("player-playing-artist"), self.artist.as_ref().filter(|a| &a.id == id).map(|a| a.name.clone()).or_else(played).or_else(from_song)?)
            }
            Target::Song(_) => return None,
        };
        (!name.trim().is_empty()).then(|| (label, name, source.clone()))
    }

    /// アルバムまたはプレイリストを読み込む。ただし、その読み込みが進行中の場合は行わない。`changed`: 進行中のものがある場合、
    /// その後に再度読み込む。
    pub(super) fn load_list(&mut self, id: &str, album: bool, changed: bool) {
        if let Some(s) = self.lists.load(id, album, changed) {
            self.start_load(s);
        }
    }

    /// アルバムまたはプレイリストのページを開く: 直近数分以内の copy が保持されていない限り読み込む。
    pub(super) fn visit_list(&mut self, id: &str, album: bool) {
        if let Some(s) = self.lists.visit(id, album, std::time::Instant::now()) {
            self.start_load(s);
        }
    }

    /// アカウントのプレイリストのいずれかに曲を追加する。YouTube Music がそれらなしで一覧表示し続けている間も、
    /// それらはすぐにその中に表示される。[`Duplicates::Ask`] の場合、YouTube
    /// Music に既に一部があると何も追加されず、listener に尋ねる (issue #339)。
    pub(super) fn add_to_playlist(&mut self, playlist_id: String, tracks: &[Track], duplicates: Duplicates) {
        self.lists.added(&playlist_id, tracks);
        self.sync_card_count(&playlist_id);
        // ダウンロード保持される: liked songs と同様に、すぐにダウンロードされる。
        self.download_kept(&playlist_id, tracks);
        self.backend.request(Req::AddToPlaylist { playlist_id, tracks: tracks.to_vec(), duplicates });
    }

    /// `tracks` のいずれも YouTube Music が追加しなかった。一部が既にプレイリストにあるため: ここでも
    /// それから除外し、listener が選択する。
    pub(super) fn already_in_playlist(&mut self, playlist_id: String, tracks: Vec<Track>) {
        let video_ids: Vec<String> = tracks.iter().map(|t| t.id.clone()).collect();
        self.lists.add_failed(&playlist_id, &video_ids);
        self.sync_card_count(&playlist_id);
        // どれか: 1曲の場合はその曲; 複数の場合は、ここで全体が保持されたプレイリストが
        // 一覧表示するもの (古くなっている可能性があるため、見つからなければ何も指定しない)。
        let duplicates: Vec<String> = match (&tracks[..], self.lists.get(&playlist_id).filter(|o| o.complete)) {
            ([t], _) => vec![t.title.clone()],
            (_, Some(o)) => tracks.iter().filter(|t| o.c.tracks.iter().any(|s| s.id == t.id)).map(|t| t.title.clone()).collect(),
            (_, None) => Vec::new(),
        };
        let cards = self.library.as_ref().map(|l| l.playlists.as_slice()).or(self.sidebar_cache.as_deref()).unwrap_or_default();
        let playlist_title = cards
            .iter()
            .find(|c| matches!(&c.target, Target::Playlist(p) if *p == playlist_id))
            .map(|c| c.title.clone())
            .or_else(|| self.lists.get(&playlist_id).map(|o| o.c.title.clone()))
            .unwrap_or_default();
        // その間に別の dialog が開かれた場合はそのままにする; 代わりに toast で答える。
        match self.dialog {
            None => self.dialog = Some(Dialog::ConfirmAddDuplicates { playlist_id, playlist_title, tracks, duplicates }),
            Some(_) => self.toast(crate::tr!("status-not-added-duplicates", title = playlist_title.as_str(), count = tracks.len())),
        }
    }

    /// sidebar と Library のプレイリスト card ("Suko • 4 tracks") は YouTube
    /// Music が最後に一覧表示したものを数え、編集より遅れる。プレイリスト全体がここに入った後、または
    /// ここで編集された後は、その card はそのページと同様に、保持しているものを数える。
    pub(super) fn sync_card_count(&mut self, id: &str) {
        let Some(n) = self.lists.get(id).filter(|o| o.complete).and_then(|o| o.c.count) else { return };
        let cards = self.library.as_mut().map(|l| &mut l.playlists).into_iter().chain(self.sidebar_cache.as_mut());
        for c in cards.flatten().filter(|c| matches!(&c.target, Target::Playlist(p) if p == id)) {
            if let Some(s) = with_count(&c.subtitle, n) {
                c.subtitle = s;
            }
        }
    }

    pub(super) fn start_load(&self, s: Start) {
        self.backend.request(match s.album {
            true => Req::Album { id: s.id, load: s.load },
            false => Req::Playlist { id: s.id, load: s.load, stream: s.stream },
        });
    }

    pub(super) fn opened(&self, id: &str) -> Option<&Opened> {
        self.lists.get(id)
    }

    /// 保持された copy の続きが、ページごとにまだ届いている。
    pub(super) fn receiving(&self, id: &str) -> bool {
        self.lists.receiving(id)
    }

    /// Liked Music: 他のプレイリストと同様に保持され、Library の liked songs と
    /// あらゆる場所の hearts でもある。`changed`: 読み込みが進行中でも再度読み込む。
    pub(super) fn request_liked(&mut self, changed: bool) {
        if self.logged_in {
            self.load_list(LIKED_MUSIC, false, changed);
        }
    }

    /// ここで行われた likes は、hearts と保持された Liked Music にすぐに表示される。(直前に全体の
    /// reload を要求された場合でも、それらなしで戻ってくることがある。)
    pub(super) fn set_liked(&mut self, tracks: &[Track], like: bool) {
        log::debug!("like={like}: {} songs, e.g. {:?}", tracks.len(), tracks.iter().take(3).map(|t| &t.id).collect::<Vec<_>>());
        if like {
            self.download_kept(LIKED_MUSIC, tracks);
        }
        for t in tracks {
            if like {
                self.liked.insert(t.id.clone());
            } else {
                self.liked.remove(&t.id);
            }
        }
        self.lists.set_liked(tracks, like);
        // 行が移動した: picks は行番号による。
        if self.page_list() == Some(LIKED_MUSIC) {
            self.selection.clear();
        }
    }

    /// 保持されたアルバムまたはプレイリストを最初から再生する; まだ届いている途中のものは、残りが到着するにつれて queue を
    /// 満たす。
    pub(super) fn play_opened(&mut self, id: String, shuffled: bool) {
        let Some(o) = self.opened(&id).filter(|o| !o.c.tracks.is_empty()) else { return };
        let tracks = o.c.tracks.clone();
        let fill = self.receiving(&id).then(|| QueueFill { id: id.clone(), load: o.load, ran_out: false });
        self.queue_source = Some(if o.c.is_album { Target::Album(id) } else { Target::Playlist(id) });
        if shuffled {
            self.play_shuffled(tracks, fill);
        } else {
            self.play_list_filling(tracks, 0, fill);
        }
    }

    /// 画面上のアルバムまたはプレイリスト。
    pub(super) fn current_collection(&mut self) -> Option<&mut Collection> {
        let id = self.page_list()?.to_owned();
        self.lists.collection_mut(&id)
    }

    /// アルバムまたはプレイリスト (またはプレイリストの最初のページ) が届いた。進行中の読み込みのみが
    /// 対象となる: sign-in の変更や削除より前のものは破棄される。
    pub(super) fn collection_in(&mut self, load: u64, c: Collection, more: bool) {
        let id = c.id.clone();
        let keep = self.keep_lists();
        let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
        let Some(arrival) = self.lists.arrived(load, c, more, &keep) else { return };
        if self.page_list() == Some(id.as_str()) {
            self.loading = false;
        }
        if id == LIKED_MUSIC
            && let Some(o) = self.lists.get(LIKED_MUSIC)
        {
            self.liked = o.c.tracks.iter().map(|t| t.id.clone()).collect();
            log::debug!("hearts: {} liked (from Liked Music's first page or whole copy)", self.liked.len());
        }
        if let Arrival::Done(done) = arrival {
            self.load_done(&id, done);
        }
        self.sync_card_count(&id);
        // その card の再生ボタンが、ここに届く前に押された (他人の jam では host が再生する)。
        if let Some((Target::Playlist(p), shuffled)) = &self.play_pending
            && *p == id
        {
            let shuffled = *shuffled;
            self.play_pending = None;
            if !self.jam.guest() {
                self.play_opened(id, shuffled);
            }
        }
    }

    /// プレイリストの次のページ: 保持された copy へ追加し、それが再生された場合は queue へも追加する
    /// 全てが届く前に。空の最後のものも、失敗した読み込みを終了させる。
    pub(super) fn collection_more(&mut self, id: String, load: u64, tracks: Vec<Track>, set_ids: Vec<Option<String>>, more: bool) {
        let keep = self.keep_lists();
        let keep: Vec<&str> = keep.iter().map(String::as_str).collect();
        let Some(page) = self.lists.page(&id, load, tracks, set_ids, more, &keep) else { return };
        if id == LIKED_MUSIC {
            if page.kept {
                self.liked.extend(page.tracks.iter().map(|t| t.id.clone()));
            }
            log::debug!("hearts: {} liked", self.liked.len());
        }
        self.fill_queue(&id, load, page.tracks, more);
        if let Some(done) = page.done {
            self.load_done(&id, done);
        }
        self.sync_card_count(&id);
    }

    /// アルバムまたはプレイリストの読み込みが終了した。その間に変更されたものは再度読み込む; 何も届く前に
    /// 失敗したものは、そのページに retry を残す。
    fn load_done(&mut self, id: &str, done: Done) {
        match done {
            Done::Kept if self.keeps_downloaded(id) => self.download_all_kept(id),
            Done::Kept => {}
            Done::Reload(s) => self.start_load(s),
            Done::NotKept => {
                if matches!(&self.play_pending, Some((Target::Playlist(p), _)) if p == id) {
                    self.play_pending = None;
                }
                if self.page_list() == Some(id) {
                    self.loading = false;
                    self.load_failed = true;
                }
            }
        }
    }

    /// プレイリスト `id` がダウンロード保持されているかどうか: Liked Music は Settings › Downloads ›
    /// Download liked songs により、それ以外はそのページの More › Keep downloaded による。
    pub(super) fn keeps_downloaded(&self, id: &str) -> bool {
        self.logged_in && if id == LIKED_MUSIC { self.download_liked } else { self.kept_downloaded.iter().any(|k| k == id) }
    }

    /// プレイリスト `id` をダウンロード保持する、または停止する: まだダウンロードされていない曲は今すぐ取得し、
    /// 読み込むたびに (起動時、および開かれたり変更されたりしたとき)、その後に追加された曲を
    /// 取得する。停止してもダウンロード済みのものは保持される。
    pub(super) fn keep_downloaded(&mut self, id: &str, on: bool) {
        if id == LIKED_MUSIC {
            self.download_liked = on;
        } else {
            self.kept_downloaded.retain(|k| k != id);
            if on {
                self.kept_downloaded.push(id.to_owned());
            }
        }
        if on {
            self.download_all_kept(id);
        }
        self.toast(if on { crate::tr!("status-kept-downloaded") } else { crate::tr!("status-not-kept-downloaded") });
    }

    /// Liked Music 以外でダウンロード保持されたプレイリスト (これはいずれにせよ読み込まれる) は、他の場所で追加された曲のために
    /// 起動時に読み込まれる。sign out 時はなし。
    pub(super) fn load_kept_downloaded(&mut self) {
        if !self.logged_in {
            return;
        }
        for id in self.kept_downloaded.clone() {
            self.load_list(&id, false, false);
        }
    }

    /// ダウンロード保持された list: 全てが届いた時点で、まだダウンロードされていない曲 (届いていない場合は
    /// それを要求する)。
    pub(super) fn download_all_kept(&mut self, id: &str) {
        match self.lists.get(id).filter(|_| !self.receiving(id)) {
            Some(o) => {
                let tracks = o.c.tracks.clone();
                self.download_kept(id, &tracks);
            }
            None if id == LIKED_MUSIC => self.request_liked(false),
            None => self.load_list(id, false, false),
        }
    }

    /// ダウンロード保持された list `id` の `tracks` を (liked したばかりのもの、または全体) その実行としてダウンロードする:
    /// まだダウンロードされておらず、起動以来そのために queue に入っていないもの。
    fn download_kept(&mut self, id: &str, tracks: &[Track]) {
        if !self.keeps_downloaded(id) {
            return;
        }
        let todo: Vec<Track> = crate::downloads::not_listed(tracks).into_iter().filter(|t| self.kept_queued.insert((id.to_owned(), t.id.clone()))).collect();
        if todo.is_empty() {
            return;
        }
        // そのページからダウンロードする場合と同様に、それ自体の title: その設定が有効な場合、同じ folder に入る。
        let title = match self.lists.get(id) {
            Some(o) => o.c.title.clone(),
            None if id == LIKED_MUSIC => crate::tr!("nav-liked-songs").to_owned(),
            None => String::new(),
        };
        log::info!("download {id}, kept downloaded: {} to download", todo.len());
        // 別のプレイリストは、そのページからの場合と同様に、大規模なダウンロードの場合は最初に尋ねる; 後から追加される少数の
        // 曲は尋ねない。Liked Music の設定がその確認である。
        let confirmed = id == LIKED_MUSIC;
        self.backend.request(Req::DownloadMany { target: Some(Target::Playlist(id.to_owned())), title, tracks: Some(todo), confirmed });
    }

    /// 容量のために破棄しない保持されたアルバムとプレイリスト: 画面上のページと再生中のもの。
    fn keep_lists(&self) -> Vec<String> {
        let playing = match &self.queue_source {
            Some(Target::Album(id) | Target::Playlist(id)) => Some(id.clone()),
            _ => None,
        };
        self.page_list().map(str::to_owned).into_iter().chain(playing).collect()
    }

    /// 全てが届く前に再生されたプレイリストの次の曲が queue に加わる。
    fn fill_queue(&mut self, id: &str, load: u64, tracks: Vec<Track>, more: bool) {
        let playing_it = self.queue_source == Some(Target::Playlist(id.to_owned()));
        let saved = match &mut self.undo {
            Some(super::undo::Undo::Queue(saved)) => Some(saved),
            _ => None,
        };
        let Some(filled) = self.queue.fill_saved(saved, id, load, tracks, more, playing_it) else { return };
        if filled.ran_out {
            self.next();
        } else if filled.was_at_end && !self.buffering {
            self.prefetch_next();
        }
        self.top_up();
    }

    pub(super) fn request_library(&mut self) {
        self.library_requested = std::time::Instant::now();
        self.backend.request(Req::Library);
    }

    pub(super) fn preferred_artist_ids(&self) -> Vec<String> {
        let mut ids = HashSet::new();
        if let Some(home) = &self.home {
            let picks = crate::model::quick_picks(&home.shelves, self.locale.hl);
            for (i, shelf) in home.shelves.iter().enumerate() {
                if !shelf.own && picks != Some(i) { continue; }
                match &shelf.kind {
                    ShelfKind::Cards(cards) => {
                        for card in cards {
                            ids.extend(card.links.iter().filter_map(|link| link.id.clone()));
                            if let Target::Song(track) = &card.target {
                                ids.extend(track.artists.iter().filter_map(|artist| artist.id.clone()));
                            }
                        }
                    }
                    ShelfKind::Songs { tracks, .. } => {
                        for track in tracks {
                            ids.extend(track.artists.iter().filter_map(|artist| artist.id.clone()));
                        }
                    }
                }
            }
        }
        ids.into_iter().collect()
    }
}

/// count を持ち、それが別の数である場合に、代わりに `n` を数える card の subtitle ("Suko • 4 tracks")
/// について。
fn with_count(subtitle: &str, n: u64) -> Option<String> {
    let mut parts: Vec<&str> = subtitle.split(" • ").collect();
    // 最後のもの: owner が "2 songs" と呼ばれる場合がある。
    let (i, (old, noun)) = parts.iter().enumerate().rev().find_map(|(i, p)| Some((i, count_of(p)?)))?;
    if old == n {
        return None;
    }
    let count = format!("{} {noun}{}", thousands(n), if n == 1 { "" } else { "s" });
    parts[i] = &count;
    Some(parts.join(" • "))
}

/// プレイリスト card を `order` の順に並べたもの (`cards` への indices)、`pinned` のものをピン留めされた順で
/// 最初に配置する。
pub(super) fn pinned_first(pinned: &[String], cards: &[Card], order: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let rank = |i: usize| match &cards[i].target {
        Target::Playlist(id) => pinned.iter().position(|p| p == id),
        _ => None,
    };
    let mut order: Vec<usize> = order.into_iter().collect();
    // 安定ソート: 残りは順序を保持する。
    order.sort_by_key(|&i| rank(i).unwrap_or(usize::MAX));
    order
}

/// 例: "1,234 tracks" -> (1234, "track") のように変換する。
fn count_of(part: &str) -> Option<(u64, &str)> {
    let (n, noun) = part.split_once(' ')?;
    let noun = noun.strip_suffix('s').unwrap_or(noun);
    matches!(noun, "track" | "song").then_some(())?;
    Some((n.replace(',', "").parse().ok()?, noun))
}

#[cfg(test)]
mod tests {
    use super::{pinned_first, with_count};
    use crate::model::{Card, Target};

    #[test]
    fn pinned_playlists_come_first() {
        let card = |id: &str| Card { title: String::new(), subtitle: String::new(), thumbs: Vec::new(), target: Target::Playlist(id.into()), round: false, links: Vec::new() };
        let cards = [card("a"), card("b"), card("c"), card("d")];
        let pinned = ["d".to_owned(), "b".to_owned(), "gone".to_owned()];
        assert_eq!(pinned_first(&pinned, &cards, 0..4), [3, 1, 0, 2]);
        // 別の方法で sort された場合、残りはその順序を保持する。
        assert_eq!(pinned_first(&pinned, &cards, [2, 1, 0, 3]), [3, 1, 2, 0]);
        assert_eq!(pinned_first(&[], &cards, 0..4), [0, 1, 2, 3]);
    }

    #[test]
    fn a_card_counts_what_its_playlist_has() {
        assert_eq!(with_count("Suko • 4 tracks", 5).as_deref(), Some("Suko • 5 tracks"));
        assert_eq!(with_count("Playlist • Suko • 2 songs", 1).as_deref(), Some("Playlist • Suko • 1 song"));
        assert_eq!(with_count("Suko • 1 track", 2).as_deref(), Some("Suko • 2 tracks"));
        assert_eq!(with_count("Suko • 999 tracks", 1000).as_deref(), Some("Suko • 1,000 tracks"));
        assert_eq!(with_count("2 songs • 4 tracks", 5).as_deref(), Some("2 songs • 5 tracks"));
        // 既に正しい場合、またはその中に数えるものがない場合。
        assert_eq!(with_count("Suko • 4 tracks", 4), None);
        assert_eq!(with_count("Auto playlist", 4), None);
        assert_eq!(with_count("Suko • 4 views", 5), None);
    }
}
