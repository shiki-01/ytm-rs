//! albums と playlists。戻るために保持される copies、進行中の loads、
//! YouTube Music がまだ一覧表示していない、ここで行われた edits。state のみを扱う。app が
//! これらが求める requests を送り、pages を表示する。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::backend::{Collection, PlaylistSort};
use crate::model::Track;

/// Liked Music の playlist id。
pub const LIKED_MUSIC: &str = "LM";
/// Library › Songs。library に保存されたすべての曲。Liked Music のような list として保持される。
pub const LIBRARY_SONGS: &str = crate::ytm::LIBRARY_SONGS;

/// 保持された album や playlist に戻ると、これより古い場合は reload される。ここで行われた edits は
/// いずれにせよ直ちに表示され、Spotify transfer が完了すると Liked Music を reload する。
const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60);

/// 保持される albums と playlists の数。画面上の page、再生中のもの、まだ loading 中のもの、
/// Liked Music は削除対象にならない。
const KEEP_OPENED: usize = 8;

/// Undo で戻すために list から取り除かれた row。その位置、曲と entry、
/// 直上の最も近い entry (`None` はなかった場合)。
pub struct Taken {
    at: usize,
    pub track: Track,
    pub set_id: Option<String>,
    below: Option<String>,
}

/// 取り除かれようとしている、`c` の rows `rows` (sorted)。
pub fn taken(c: &Collection, rows: &[usize]) -> Vec<Taken> {
    rows.iter()
        .map(|&r| Taken {
            at: r,
            track: c.tracks[r].clone(),
            set_id: c.set_ids.get(r).cloned().flatten(),
            // 取り除かれたかどうかによらず、それらが先に戻される。
            below: c.set_ids[..r.min(c.set_ids.len())].iter().rev().find_map(Clone::clone),
        })
        .collect()
}

/// Undo で戻すためにここで取り消された likes。Liked Music 内のそれらの rows と、
/// それ以前の edits。
pub struct Unliked {
    rows: Vec<Taken>,
    was: Vec<(String, Option<LikeEdit>)>,
}

/// 戻るために保持された album または playlist の page。
pub struct Opened {
    pub c: Collection,
    /// それが由来する load。その load の次の pages のみが追加される。
    pub load: u64,
    /// その load が到着した時刻。一度古くなると `None` になる (Settings › Song info が変更された場合)。
    at: Option<Instant>,
    /// すべて到着した。途中で失敗した load は到着した分を保持するが、それは playlist 全体ではない。
    /// そのため、その「末尾」は playlist の末尾ではない。
    pub complete: bool,
}

/// 新しい位置へ drag された playlist の曲。まだ応答がない。現在の load がそれ以前の順序で応答する
/// 可能性があるため、すべてに応答があるまで loads は待機する。
struct Moves {
    pending: HashSet<u64>,
    /// その間に load が要求されたか、move が失敗した。
    reload: bool,
    last_sent: Instant,
}

/// これを超えると、応答のない move はその playlist の loads を妨げなくなる (応答が
/// 来た時点で再び load される)。
const MOVE_UNANSWERED: Duration = Duration::from_secs(60);

/// 進行中の album または playlist の load (一度に1つずつ)。まだ保持されていない playlist は
/// page ごとに到着する。保持されたものは、すべて到着した時点で新しい copy と置き換えられる。
struct ListLoad {
    load: u64,
    album: bool,
    /// その間に変更されたため、後で再び load される。
    stale: bool,
}

/// 要求する load。`stream`: 保持された copy がない playlist は page ごとに到着する。
#[derive(Debug, PartialEq)]
pub struct Start {
    pub id: String,
    pub load: u64,
    pub album: bool,
    pub stream: bool,
}

/// load がどのように終了したか。
#[derive(Debug, PartialEq)]
pub enum Done {
    Kept,
    /// loading 中に変更された。再び load する。
    Reload(Start),
    /// 何も保持されない。何も到着する前に失敗した (または終了時に空きを作るため
    /// 削除された)。
    NotKept,
}

/// 到着した album または playlist (または playlist の最初の page)。
#[derive(Debug, PartialEq)]
pub enum Arrival {
    /// さらに pages が続く。
    More,
    Done(Done),
}

/// 取り込まれたままの、playlist の次の page。
pub struct Page {
    /// ここで行われた edits の後に残った曲。queue がこの load から充填されている場合は、queue へも
    /// 送られる。
    pub tracks: Vec<Track>,
    /// 保持された copy に追加された (置き換え中のものは、完了した時点でそれらを受け取る)。
    pub kept: bool,
    pub done: Option<Done>,
}

#[derive(Default)]
pub struct Lists {
    /// 新しいものが先。
    opened: Vec<Opened>,
    /// loads に番号を付ける。決して reset しないため、`clear` 以前の応答が新しいものとして扱われることはない。
    loads: u64,
    /// 進行中の loads。それらの応答のみが受け取られる。
    running: HashMap<String, ListLoad>,
    moves: HashMap<String, Moves>,
    /// moves に番号を付ける。決して reset しないため、古いものへの応答が新しいものとして扱われることはない。
    move_ids: u64,
    /// 最近ここで行われた likes、playlist への追加と削除。YouTube Music は edit を受け取った後もしばらく古い state を
    /// 一覧表示し続けるため、到着した lists はこれらで補正される。
    pub edits: RecentEdits,
}

impl Lists {
    pub fn get(&self, id: &str) -> Option<&Opened> {
        self.opened.iter().find(|o| o.c.id == id)
    }

    pub fn collection_mut(&mut self, id: &str) -> Option<&mut Collection> {
        self.opened.iter_mut().find(|o| o.c.id == id).map(|o| &mut o.c)
    }

    /// その load が進行中である。
    pub fn loading(&self, id: &str) -> bool {
        self.running.contains_key(id)
    }

    /// 保持された copy の続きが、page ごとにまだ到着中である。
    pub fn receiving(&self, id: &str) -> bool {
        self.running.get(id).is_some_and(|l| self.get(id).is_some_and(|o| o.load == l.load))
    }

    /// その page を開く。最も新しいものになる。
    pub fn move_to_front(&mut self, id: &str) {
        if let Some(i) = self.opened.iter().position(|o| o.c.id == id) {
            let o = self.opened.remove(i);
            self.opened.insert(0, o);
        }
    }

    /// album または playlist を load する。ただし、その load が進行中の場合は除く。`changed`: 進行中の場合は、
    /// 後でもう一度 load される。
    pub fn load(&mut self, id: &str, album: bool, changed: bool) -> Option<Start> {
        if let Some(m) = self.moves.get_mut(id) {
            m.reload = true;
            if m.last_sent.elapsed() < MOVE_UNANSWERED {
                log::debug!("list {id}: load waits for {} moves", m.pending.len());
                return None;
            }
        }
        if let Some(l) = self.running.get_mut(id) {
            l.stale |= changed;
            log::debug!("list {id}: load {} under way, stale={}", l.load, l.stale);
            return None;
        }
        self.loads += 1;
        let load = self.loads;
        log::debug!("list {id}: load {load} (kept copy: {}, changed: {changed})", self.get(id).is_some());
        self.running.insert(id.to_owned(), ListLoad { load, album, stale: false });
        Some(Start { id: id.to_owned(), load, album, stream: !album && self.get(id).is_none() })
    }

    /// playlist の曲が新しい位置へ drag され、YouTube Music へ伝えられている。
    /// その応答が従う番号を返す。
    pub fn move_sent(&mut self, id: &str) -> u64 {
        self.move_ids += 1;
        let m = self.moves.entry(id.to_owned()).or_insert(Moves { pending: HashSet::new(), reload: false, last_sent: Instant::now() });
        m.pending.insert(self.move_ids);
        m.last_sent = Instant::now();
        self.move_ids
    }

    /// その moves がまだ YouTube Music へ伝えられている。その load はそれらを待つ。
    pub fn moving(&self, id: &str) -> bool {
        self.moves.get(id).is_some_and(|m| m.last_sent.elapsed() < MOVE_UNANSWERED)
    }

    /// この move の応答がまだ待たれている。
    pub fn awaiting_move(&self, id: &str, move_id: u64) -> bool {
        self.moves.get(id).is_some_and(|m| m.pending.contains(&move_id))
    }

    /// YouTube Music が move に応答した。すべてに応答があると、その間に要求されていた場合や move が失敗した場合に行う load が、
    /// その順序を取り戻すために行われる。
    pub fn move_answered(&mut self, id: &str, move_id: u64, ok: bool) -> Option<Start> {
        let m = self.moves.get_mut(id)?;
        if !m.pending.remove(&move_id) {
            return None;
        }
        m.reload |= !ok;
        if !m.pending.is_empty() {
            return None;
        }
        let reload = m.reload;
        self.moves.remove(id);
        if reload { self.load(id, false, true) } else { None }
    }

    /// album または playlist の page を開く。過去数分以内の copy が保持されていない限り load される。
    pub fn visit(&mut self, id: &str, album: bool, now: Instant) -> Option<Start> {
        // すべて到着しなかったものは、直ちに再試行される。
        match self.get(id).filter(|o| o.complete).and_then(|o| o.at).map(|at| now.saturating_duration_since(at)) {
            Some(age) if age <= REFRESH_EVERY => {
                log::debug!("list {id}: kept copy is {age:?} old, not reloading");
                None
            }
            _ => self.load(id, album, false),
        }
    }

    /// album または playlist (または playlist の最初の page) が到着した。`keep`: 空きを作るために削除しない lists (画面上の page、
    /// 削除しない lists (画面上の page、再生中のもの)。進行中の load のみが対象となる。
    /// sign-in の変更や削除以前のものは削除される (`None`)。
    pub fn arrived(&mut self, load: u64, mut c: Collection, more: bool, keep: &[&str]) -> Option<Arrival> {
        if self.running.get(&c.id).is_none_or(|l| l.load != load) {
            return None;
        }
        let sent = c.tracks.len();
        self.edits.correct_collection(&mut c);
        if !more {
            self.edits.complete_load(&mut c);
        }
        let id = c.id.clone();
        log::debug!("list {id}: load {load} in, {sent} songs sent, {} after local edits, more={more}", c.tracks.len());
        let at = Some(Instant::now());
        let complete = !more;
        match self.opened.iter_mut().find(|o| o.c.id == id) {
            Some(o) => *o = Opened { c, load, at, complete },
            None => self.opened.insert(0, Opened { c, load, at, complete }),
        }
        self.trim(keep);
        if more {
            return Some(Arrival::More);
        }
        self.done(&id, keep).map(Arrival::Done)
    }

    /// playlist の次の page。由来する load のものであれば、保持された copy に追加される。空の最後の
    /// page も、失敗した load を終了させる。その load のものでなければ `None`。
    pub fn page(&mut self, id: &str, load: u64, tracks: Vec<Track>, set_ids: Vec<Option<String>>, more: bool, keep: &[&str]) -> Option<Page> {
        if self.running.get(id).is_none_or(|l| l.load != load) {
            return None;
        }
        self.edits.prune();
        let sent = tracks.len();
        let edits = &self.edits;
        let (mut tracks, mut set_ids): (Vec<Track>, Vec<Option<String>>) = tracks.into_iter().zip(set_ids).filter(|(t, set)| edits.keeps(id, t, set.as_deref())).unzip();
        let kept = match self.opened.iter_mut().find(|o| o.c.id == id && o.load == load) {
            Some(o) => {
                // Liked Music では各曲は一度だけ現れる。その間にここで liked されたものは、既にその先頭にある。
                if id == LIKED_MUSIC {
                    let have: HashSet<&str> = o.c.tracks.iter().map(|x| x.id.as_str()).collect();
                    (tracks, set_ids) = tracks.into_iter().zip(set_ids).filter(|(t, _)| !have.contains(t.id.as_str())).unzip();
                }
                o.c.tracks.extend(tracks.iter().cloned());
                o.c.set_ids.extend(set_ids);
                o.complete = !more;
                if !more {
                    // それらは、この load から充填される queue へも送られる。
                    tracks.extend(edits.complete_load(&mut o.c));
                }
                log::debug!("list {id}: load {load} page, {sent} sent, {} added, {} total, more={more}", tracks.len(), o.c.tracks.len());
                true
            }
            None => {
                log::debug!("list {id}: load {load} page of {sent} for no kept copy (replaced when complete)");
                false
            }
        };
        let done = if more { None } else { self.done(id, keep) };
        Some(Page { tracks, kept, done })
    }

    /// load が途中で失敗した。その copy は、終了しても playlist の全体ではない。
    pub fn load_failed(&mut self, id: &str, load: u64) {
        if let Some(o) = self.opened.iter_mut().find(|o| o.c.id == id && o.load == load) {
            o.complete = false;
        }
    }

    /// load が終了した。その間に変更されていた場合は再び load する。
    fn done(&mut self, id: &str, keep: &[&str]) -> Option<Done> {
        let l = self.running.remove(id)?;
        self.trim(keep);
        Some(match (self.get(id).is_some(), l.stale) {
            (false, _) => Done::NotKept,
            (true, true) => Done::Reload(self.load(id, l.album, false)?),
            (true, false) => Done::Kept,
        })
    }

    /// `KEEP_OPENED` を超える最も古い保持された albums と playlists を削除する。ただし `keep` に含まれるもの、
    /// loading 中のもの、Liked Music は除く。
    fn trim(&mut self, keep: &[&str]) {
        let mut i = self.opened.len();
        while self.opened.len() > KEEP_OPENED && i > 0 {
            i -= 1;
            let id = self.opened[i].c.id.as_str();
            if !keep.contains(&id) && id != LIKED_MUSIC && !self.running.contains_key(id) {
                self.opened.remove(i);
            }
        }
    }

    /// ここで行われた likes は、保持された Liked Music に直ちに表示される。(直前に要求された全体の reload が、
    /// それらなしで戻る可能性はまだある。)
    pub fn set_liked(&mut self, tracks: &[Track], like: bool) {
        for t in tracks {
            self.edits.like(&t.id, like, Some(t.clone()));
        }
        let Some(c) = self.collection_mut(LIKED_MUSIC) else { return };
        for t in tracks.iter().rev() {
            match (like, c.tracks.iter().position(|x| x.id == t.id)) {
                (true, None) => {
                    c.tracks.insert(0, t.clone());
                    c.set_ids.insert(0, None);
                    c.count = c.count.map(|n| n + 1);
                }
                (false, Some(i)) => c.remove_rows(&[i]),
                _ => {}
            }
        }
    }

    /// ここで `list` から取り除かれたが、結局残る rows (Undo、YouTube Music へ伝えられる前)。loads は再びそれらを一覧表示し、
    /// 保持された copy には、各 row がその下にあった entry の下に、それができない場合は元の位置に、
    /// それらが戻る。
    pub fn put_back(&mut self, list: &str, rows: Vec<Taken>) {
        if let Some((gone, _)) = self.edits.removals.get_mut(list) {
            for s in rows.iter().filter_map(|t| t.set_id.as_ref()) {
                gone.remove(s);
            }
            if gone.is_empty() {
                self.edits.removals.remove(list);
            }
        }
        let Some(c) = self.collection_mut(list) else { return };
        for t in rows {
            // その間に到着した load により、既に戻っている。
            let same = |(x, s): (&Track, &Option<String>)| if t.set_id.is_some() { *s == t.set_id } else { x.id == t.track.id };
            if c.tracks.iter().zip(&c.set_ids).any(same) {
                continue;
            }
            let i = t.below.as_ref().and_then(|b| c.set_ids.iter().position(|s| s.as_ref() == Some(b))).map_or(t.at, |i| i + 1).min(c.tracks.len());
            c.tracks.insert(i, t.track);
            c.set_ids.insert(i.min(c.set_ids.len()), t.set_id);
            c.count = c.count.map(|n| n + 1);
        }
    }

    /// ここで取り消されようとしている likes。保持された Liked Music 内のそれらの rows と、
    /// それらの edits。Undo で戻すためである。
    pub fn unliking(&self, tracks: &[Track]) -> Unliked {
        let rows = self.get(LIKED_MUSIC).map_or_else(Vec::new, |o| {
            let mut at: Vec<usize> = tracks.iter().filter_map(|t| o.c.tracks.iter().position(|x| x.id == t.id)).collect();
            at.sort_unstable();
            taken(&o.c, &at)
        });
        Unliked { rows, was: tracks.iter().map(|t| (t.id.clone(), self.edits.likes.get(&t.id).cloned())).collect() }
    }

    /// ここで取り消されたが、結局残る likes (Undo、YouTube Music へ伝えられる前)。
    /// それらの edits は元のとおり (直前にここで liked されたものは liked のまま) で、それらの
    /// rows は保持された Liked Music に戻る。
    pub fn unlike_undone(&mut self, u: Unliked) {
        for (id, was) in u.was {
            match was {
                Some(e) => self.edits.likes.insert(id, e),
                None => self.edits.likes.remove(&id),
            };
        }
        self.put_back(LIKED_MUSIC, u.rows);
    }

    /// ここで追加された曲は、保持された playlist の末尾に直ちに表示され、まだそれらを一覧表示していない loads にも
    /// 表示される。
    pub fn added(&mut self, playlist: &str, tracks: &[Track]) {
        self.edits.add(playlist, tracks);
        if let Some(o) = self.opened.iter_mut().find(|o| o.c.id == playlist && o.complete) {
            self.edits.complete(&mut o.c);
        }
    }

    /// 追加されたものとして表示されたが YouTube Music が受け取らなかった曲。保持された copy からも除かれる。
    pub fn add_failed(&mut self, playlist: &str, video_ids: &[String]) {
        let gone = self.edits.add_failed(playlist, video_ids);
        if let Some(o) = self.opened.iter_mut().find(|o| o.c.id == playlist) {
            // YouTube Music が一覧表示しなかったその rows (setVideoId がない)。
            let rows: Vec<usize> = (0..o.c.tracks.len()).filter(|&i| !o.c.set_ids.get(i).is_some_and(Option::is_some) && gone.contains(&o.c.tracks[i].id)).collect();
            o.c.remove_rows(&rows);
        }
    }

    /// 保持されているか、loading 中である。
    pub fn known(&self, id: &str) -> bool {
        self.get(id).is_some() || self.loading(id)
    }

    /// 削除された playlist。その copy と load が消える。
    pub fn forget(&mut self, id: &str) {
        self.opened.retain(|o| o.c.id != id);
        self.running.remove(id);
        self.moves.remove(id);
    }

    /// Settings › Song info が変更された。各保持された copy は、次に開かれたときに新しい言語で再び load される。
    pub fn outdate(&mut self) {
        self.opened.iter_mut().for_each(|o| o.at = None);
    }

    /// 別の account。edits 以外すべてが消える。
    pub fn clear(&mut self) {
        self.opened.clear();
        self.running.clear();
        self.moves.clear();
    }
}

/// edit を受け取った後、YouTube Music が古い state を一覧表示し続けてもよい時間。
const EDIT_LAG: Duration = Duration::from_secs(180);
/// YouTube Music がまだ応答していない間、削除や追加が有効とみなされる時間 (拒否されたものは
/// error としてのみ表示される)。また likes も対象で、数百件ずつではしばらくかかる。
const REMOVAL_UNANSWERED: Duration = Duration::from_secs(60);
const LIKE_UNANSWERED: Duration = Duration::from_secs(600);

#[derive(Default)]
pub struct RecentEdits {
    /// Song: liked かどうか、分かっている場合はその曲 (list がまだ持っていない like を戻すため)、その時刻。
    likes: HashMap<String, LikeEdit>,
    /// Playlist: そこから取り除かれた entries (`setVideoId`) と、その時刻。
    removals: HashMap<String, (HashSet<String>, EditAge)>,
    /// Playlist: そこへ追加された曲。それぞれの時刻と、まだ応答のない adds の数
    /// (各 add は個別に応答される)。
    adds: HashMap<String, Vec<(Track, EditAge, u32)>>,
}

type LikeEdit = (bool, Option<Track>, EditAge);

#[derive(Clone, Copy)]
struct EditAge {
    made: Instant,
    confirmed: Option<Instant>,
}

impl EditAge {
    fn new() -> Self {
        Self { made: Instant::now(), confirmed: None }
    }

    fn live(&self, unanswered: Duration) -> bool {
        match self.confirmed {
            Some(t) => t.elapsed() < EDIT_LAG,
            None => self.made.elapsed() < unanswered,
        }
    }
}

impl RecentEdits {
    fn like(&mut self, id: &str, like: bool, track: Option<Track>) {
        self.likes.insert(id.to_owned(), (like, track, EditAge::new()));
    }

    pub fn confirm_likes(&mut self, done: &[String], refused: &[String]) {
        for id in done {
            if let Some((_, _, age)) = self.likes.get_mut(id) {
                age.confirmed = Some(Instant::now());
            }
        }
        for id in refused {
            self.forget_like_edit(id);
        }
    }

    pub fn forget_like_edit(&mut self, id: &str) {
        self.likes.remove(id);
    }

    /// playlist から取り除かれた `(videoId, setVideoId)` entries。最近ここで追加され、
    /// 再び取り除かれた曲は戻されない。
    pub fn remove(&mut self, playlist: &str, items: &[(String, String)]) {
        let (set, age) = self.removals.entry(playlist.to_owned()).or_insert_with(|| (HashSet::new(), EditAge::new()));
        set.extend(items.iter().map(|(_, s)| s.clone()));
        *age = EditAge::new();
        if let Some(added) = self.adds.get_mut(playlist) {
            added.retain(|(t, ..)| !items.iter().any(|(v, _)| *v == t.id));
        }
    }

    pub fn confirm_removal(&mut self, playlist: &str) {
        if let Some((_, age)) = self.removals.get_mut(playlist) {
            age.confirmed = Some(Instant::now());
        }
    }

    /// YouTube Music がこの playlist からの削除を拒否した。それが一覧表示する内容が維持される。
    pub fn removal_failed(&mut self, playlist: &str) {
        self.removals.remove(playlist);
    }

    fn add(&mut self, playlist: &str, tracks: &[Track]) {
        // 期限が切れたものは、これらでは戻らない。
        self.prune();
        let added = self.adds.entry(playlist.to_owned()).or_default();
        for (i, t) in tracks.iter().enumerate() {
            // 1回の add で同じ曲が2回現れる場合は、1つの応答である。
            if tracks[..i].iter().any(|x| x.id == t.id) {
                continue;
            }
            // 既に追加されたものは、その経過時間と応答を保持する。
            match added.iter_mut().find(|(x, ..)| x.id == t.id) {
                Some((.., unanswered)) => *unanswered += 1,
                None => added.push((t.clone(), EditAge::new(), 1)),
            }
        }
    }

    /// YouTube Music がこれらの曲を playlist へ受け入れた。
    pub fn confirm_add(&mut self, playlist: &str, video_ids: &[String]) {
        for (t, age, unanswered) in self.adds.get_mut(playlist).into_iter().flatten() {
            if video_ids.contains(&t.id) {
                age.confirmed.get_or_insert_with(Instant::now);
                *unanswered = unanswered.saturating_sub(1);
            }
        }
    }

    /// YouTube Music がこれらの曲を playlist へ受け入れなかった。受け入れられず、
    /// 別の add への応答もまだないものは、表示されなくなる (そして返される)。
    fn add_failed(&mut self, playlist: &str, video_ids: &[String]) -> Vec<String> {
        let mut gone = Vec::new();
        if let Some(added) = self.adds.get_mut(playlist) {
            added.retain_mut(|(t, age, unanswered)| {
                if !video_ids.contains(&t.id) {
                    return true;
                }
                *unanswered = unanswered.saturating_sub(1);
                let keep = age.confirmed.is_some() || *unanswered > 0;
                if !keep {
                    gone.push(t.id.clone());
                }
                keep
            });
        }
        gone
    }

    /// 最近ここで曲が playlist へ追加されたか、そこから取り除かれたため、YouTube
    /// Music がそれについて示す内容は、まだそれを反映していない可能性がある。
    pub fn pending(&self, playlist: &str) -> bool {
        self.adds.get(playlist).is_some_and(|a| a.iter().any(|(_, age, _)| age.live(REMOVAL_UNANSWERED)))
            || self.removals.get(playlist).is_some_and(|(_, age)| age.live(REMOVAL_UNANSWERED))
    }

    fn prune(&mut self) {
        self.likes.retain(|_, (_, _, age)| age.live(LIKE_UNANSWERED));
        self.removals.retain(|_, (_, age)| age.live(REMOVAL_UNANSWERED));
        self.adds.retain(|_, added| {
            added.retain(|(_, age, _)| age.live(REMOVAL_UNANSWERED));
            !added.is_empty()
        });
    }

    /// YouTube Music が今送った playlist の全体。完了したもの ( `complete` を参照)。その
    /// header は edits に対して、その list よりも両方向に遅れる。ここで行われたものの一部が新しい間は、
    /// 保持している曲を数える。それ以外の場合は header の count が維持される (それは
    /// 隠している曲も数える)。ただし、それより多くを一覧表示する場合は除く。count がないもの (album) は
    /// none のままである。
    fn complete_load(&self, c: &mut Collection) -> Vec<Track> {
        let header_lags = self.pending(&c.id);
        let missing = self.complete(c);
        let listed = c.tracks.len() as u64;
        c.count = c.count.map(|n| if header_lags { listed } else { n.max(listed) });
        missing
    }

    /// playlist の全体。まだ一覧表示していない、ここで追加された曲は、その末尾に一度ずつ
    /// 追加され (そして返され)、それに加えて数えられる。
    fn complete(&self, c: &mut Collection) -> Vec<Track> {
        let mut missing: Vec<Track> = Vec::new();
        for (t, ..) in self.adds.get(&c.id).into_iter().flatten() {
            if !c.tracks.iter().chain(&missing).any(|x| x.id == t.id) {
                missing.push(t.clone());
            }
        }
        c.tracks.extend(missing.iter().cloned());
        c.set_ids.extend(missing.iter().map(|_| None));
        c.count = c.count.map(|n| (n + missing.len() as u64).max(c.tracks.len() as u64));
        missing
    }

    /// YouTube Music が送った曲の row がまだ有効かどうか。その playlist から取り除かれておらず、
    /// Liked Music の場合は unliked されてもいない。
    fn keeps(&self, list: &str, t: &Track, set_id: Option<&str>) -> bool {
        let unliked = list == LIKED_MUSIC && self.likes.get(&t.id).is_some_and(|(like, _, _)| !*like);
        let taken = set_id.is_some_and(|s| self.removals.get(list).is_some_and(|(r, _)| r.contains(s)));
        !unliked && !taken
    }

    /// YouTube Music が送ったままの list に、それ以降にここで行われた edits を加えたもの。Liked Music には、
    /// まだ一覧表示していない、ここで liked された曲も先頭に加わる。
    fn correct_collection(&mut self, c: &mut Collection) {
        self.prune();
        log::debug!(
            "edits: {} likes, {} unlikes, {} removals for {} pending",
            self.likes.values().filter(|(l, _, _)| *l).count(),
            self.likes.values().filter(|(l, _, _)| !*l).count(),
            self.removals.get(&c.id).map_or(0, |(r, _)| r.len()),
            c.id
        );
        let keep: Vec<bool> = c.tracks.iter().enumerate().map(|(i, t)| self.keeps(&c.id, t, c.set_ids.get(i).and_then(Option::as_deref))).collect();
        let dropped: Vec<usize> = keep.iter().enumerate().filter(|(_, k)| !**k).map(|(i, _)| i).collect();
        c.remove_rows(&dropped);
        if c.id == LIKED_MUSIC {
            for (id, (like, track, _)) in &self.likes {
                if let (true, Some(t)) = (*like, track)
                    && !c.tracks.iter().any(|x| &x.id == id)
                {
                    c.tracks.insert(0, t.clone());
                    c.set_ids.insert(0, None);
                    c.count = c.count.map(|n| n + 1);
                }
            }
        }
    }
}

/// sort された playlist が、新しい順序のために再び load される回数。YouTube Music がそれを受け入れた直後の load の後で、
/// 各回は前回より [`SORT_WAIT`] だけ長く待つ。
const SORT_TRIES: u32 = 4;
const SORT_WAIT: f64 = 2.0;

/// 自分の playlist に対して求めた YouTube Music の sorts の1つ。playlist がその順序で load されるまで。
/// その応答は、読み取りが追いつく前に来る。直後の load では
/// まだ古い順序が来る可能性がある (古いものに check が付いた状態で)。そのため、少し後に再び load し、
/// 最大で数回までとする。
pub struct SortWait {
    /// 送信された内容。反映されると check が付く順序。
    actions: serde_json::Value,
    /// YouTube Music がそれを受け入れた。それ以降の loads が確認される。
    taken: bool,
    /// それ以降に要求された loads。最初のものの後。
    tries: u32,
    /// 再び load する時刻。load が待たれている間は `None`。
    due: Option<f64>,
}

impl SortWait {
    pub fn new(actions: serde_json::Value) -> Self {
        Self { actions, taken: false, tries: 0, due: None }
    }

    /// YouTube Music が sort を受け入れた。playlist は再び loading 中である。
    pub fn taken(&mut self) {
        self.taken = true;
    }

    /// sorts とともに playlist の最初の page が到着した。求めた順序である場合、または十分に試行した場合に true
    /// (YouTube Music が一覧表示するままに残る)。
    /// それ以外の場合は [`Self::due`] に再び load する。
    pub fn arrived(&mut self, sorts: &[PlaylistSort], now: f64) -> bool {
        if !self.taken {
            return false;
        }
        if sorts.iter().any(|s| s.on && s.actions == self.actions) {
            return true;
        }
        // その間の別の load (それに戻ること) は、待機中のものをそのままにする。
        if self.due.is_some() {
            return false;
        }
        if self.tries >= SORT_TRIES {
            return true;
        }
        self.tries += 1;
        self.due = Some(now + SORT_WAIT * self.tries as f64);
        false
    }

    /// 受け入れられ、その load が待たれており、再び load するのを待っているのではない。
    pub fn awaiting(&self) -> bool {
        self.taken && self.due.is_none()
    }

    /// 再び load する時刻。待機中の場合。
    pub fn due(&self) -> Option<f64> {
        self.due
    }

    /// 再び load する時刻 (`now`) になった。一度だけ true になり、その load を待つ。
    pub fn take_due(&mut self, now: f64) -> bool {
        let ready = self.due.is_some_and(|d| now >= d);
        if ready {
            self.due = None;
        }
        ready
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Arrival, Collection, Done, LIKED_MUSIC, Lists, PlaylistSort, RecentEdits, SORT_TRIES, SortWait, Start, Track, taken};

    fn track(id: &str) -> Track {
        Track { id: id.into(), title: id.into(), artists: vec![], ..Default::default() }
    }

    fn collection(id: &str, songs: &[&str]) -> Collection {
        Collection {
            id: id.into(),
            is_album: false,
            save_id: None,
            title: String::new(),
            subtitle: String::new(),
            artists: vec![],
            description: None,
            thumbs: vec![],
            tracks: songs.iter().map(|s| track(s)).collect(),
            set_ids: songs.iter().map(|s| Some(format!("set-{s}"))).collect(),
            count: Some(songs.len() as u64),
            owned: true,
            sorts: Vec::new(),
        }
    }

    fn start(lists: &mut Lists, id: &str) -> u64 {
        lists.load(id, false, false).unwrap().load
    }

    fn ids(lists: &Lists, id: &str) -> Vec<String> {
        lists.get(id).unwrap().c.tracks.iter().map(|t| t.id.clone()).collect()
    }

    /// 削除と同じ方法で保持された playlist から取り除かれた rows。戻すために保持される。
    fn take(lists: &mut Lists, id: &str, rows: &[usize]) -> Vec<super::Taken> {
        let c = lists.collection_mut(id).unwrap();
        let gone = taken(c, rows);
        c.remove_rows(rows);
        let items: Vec<(String, String)> = gone.iter().map(|t| (t.track.id.clone(), t.set_id.clone().unwrap())).collect();
        lists.edits.remove(id, &items);
        gone
    }

    #[test]
    fn rows_put_back_go_where_they_were_and_loads_list_them_again() {
        let mut lists = Lists::default();
        let load = start(&mut lists, "PL1");
        lists.arrived(load, collection("PL1", &["a", "b", "c", "d", "e"]), false, &[]).unwrap();
        // 互いに隣接し、最後のもの。
        let gone = take(&mut lists, "PL1", &[1, 2, 4]);
        assert_eq!(ids(&lists, "PL1"), ["a", "d"]);
        // その間の reload で、他の場所で追加された曲が先頭にある場合。取り除かれたものは除外されたままになる。
        let load = start(&mut lists, "PL1");
        lists.arrived(load, collection("PL1", &["x", "a", "b", "c", "d", "e"]), false, &[]).unwrap();
        assert_eq!(ids(&lists, "PL1"), ["x", "a", "d"]);
        lists.put_back("PL1", gone);
        assert_eq!(ids(&lists, "PL1"), ["x", "a", "b", "c", "d", "e"]);
        assert_eq!(lists.get("PL1").unwrap().c.count, Some(6));
        // また、loads はそれらを除外しなくなる。
        let load = start(&mut lists, "PL1");
        lists.arrived(load, collection("PL1", &["a", "b", "c", "d", "e"]), false, &[]).unwrap();
        assert_eq!(ids(&lists, "PL1"), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn rows_already_back_arent_put_back_twice() {
        let mut lists = Lists::default();
        let load = start(&mut lists, "PL1");
        lists.arrived(load, collection("PL1", &["a", "b"]), false, &[]).unwrap();
        let gone = take(&mut lists, "PL1", &[0]);
        lists.collection_mut("PL1").unwrap().tracks.insert(0, track("a"));
        lists.collection_mut("PL1").unwrap().set_ids.insert(0, Some("set-a".into()));
        lists.put_back("PL1", gone);
        assert_eq!(ids(&lists, "PL1"), ["a", "b"]);
    }

    #[test]
    fn an_unlike_undone_leaves_liked_music_as_it_was() {
        let mut lists = Lists::default();
        let load = start(&mut lists, LIKED_MUSIC);
        lists.arrived(load, collection(LIKED_MUSIC, &["x", "y", "z"]), false, &[]).unwrap();
        let was = lists.unliking(&[track("y")]);
        lists.set_liked(&[track("y")], false);
        assert_eq!(ids(&lists, LIKED_MUSIC), ["x", "z"]);
        lists.unlike_undone(was);
        assert_eq!(ids(&lists, LIKED_MUSIC), ["x", "y", "z"]);
        // それを含まない最初の page では、先頭には追加されない。ここで liked されたことはなかったためである。
        let load = start(&mut lists, LIKED_MUSIC);
        lists.arrived(load, collection(LIKED_MUSIC, &["x"]), true, &[]).unwrap();
        assert_eq!(ids(&lists, LIKED_MUSIC), ["x"]);
        // 直前にここで liked されたものは、ここでは liked のままである。まだ一覧表示していない load がそれを持つ。
        let mut lists = Lists::default();
        let load = start(&mut lists, LIKED_MUSIC);
        lists.arrived(load, collection(LIKED_MUSIC, &["x", "y", "z"]), false, &[]).unwrap();
        lists.set_liked(&[track("n")], true);
        let was = lists.unliking(&[track("n")]);
        lists.set_liked(&[track("n")], false);
        lists.unlike_undone(was);
        let load = start(&mut lists, LIKED_MUSIC);
        lists.arrived(load, collection(LIKED_MUSIC, &["x", "y", "z"]), false, &[]).unwrap();
        assert_eq!(ids(&lists, LIKED_MUSIC), ["n", "x", "y", "z"]);
    }

    #[test]
    fn loads_wait_for_moves_and_happen_once_they_are_answered() {
        let mut lists = Lists::default();
        let load = start(&mut lists, "PL1");
        lists.arrived(load, collection("PL1", &["a", "b"]), false, &[]).unwrap();
        let (first, second) = (lists.move_sent("PL1"), lists.move_sent("PL1"));
        // その間に要求された。最初の応答を過ぎても保持される。
        assert_eq!(lists.load("PL1", false, true), None);
        assert_eq!(lists.move_answered("PL1", first, true), None);
        assert!(lists.moves.contains_key("PL1"));
        assert!(lists.move_answered("PL1", second, true).is_some());
        assert!(!lists.moves.contains_key("PL1"));
    }

    #[test]
    fn moves_that_all_went_through_need_no_load() {
        let mut lists = Lists::default();
        let m = lists.move_sent("PL1");
        assert_eq!(lists.move_answered("PL1", m, true), None);
        assert!(!lists.moves.contains_key("PL1"));
        assert!(!lists.loading("PL1"));
    }

    #[test]
    fn a_failed_move_reloads_only_after_the_rest_are_answered() {
        let mut lists = Lists::default();
        let (first, second) = (lists.move_sent("PL1"), lists.move_sent("PL1"));
        assert_eq!(lists.move_answered("PL1", first, false), None);
        assert!(!lists.loading("PL1"));
        assert!(lists.move_answered("PL1", second, true).is_some());
        assert!(lists.loading("PL1"));
    }

    #[test]
    fn answers_for_moves_of_another_account_do_nothing() {
        let mut lists = Lists::default();
        let old = lists.move_sent("PL1");
        lists.clear();
        assert!(!lists.awaiting_move("PL1", old));
        assert_eq!(lists.move_answered("PL1", old, false), None);
        assert!(!lists.loading("PL1"));
        // 同じ playlist の新しい move に対しても数えられない。
        let new = lists.move_sent("PL1");
        assert_eq!(lists.move_answered("PL1", old, false), None);
        assert!(lists.awaiting_move("PL1", new));
        assert_eq!(lists.move_answered("PL1", new, true), None);
        assert!(!lists.loading("PL1"));
    }

    #[test]
    fn a_move_answered_very_late_stops_holding_back_loads_but_still_counts() {
        let mut lists = Lists::default();
        let old = lists.move_sent("PL1");
        lists.moves.get_mut("PL1").unwrap().last_sent -= super::MOVE_UNANSWERED;
        let load = lists.load("PL1", false, false).unwrap().load;
        // その応答は、到着した時点でまだ有効である。その load は古い順序を持っている可能性がある。
        lists.arrived(load, collection("PL1", &["a", "b"]), false, &[]).unwrap();
        assert!(lists.move_answered("PL1", old, true).is_some());
        assert!(!lists.moves.contains_key("PL1"));
    }

    #[test]
    fn a_load_that_failed_partway_isnt_the_whole_playlist() {
        let mut lists = Lists::default();
        let load = start(&mut lists, "PL1");
        lists.arrived(load, collection("PL1", &["a", "b"]), true, &[]).unwrap();
        assert!(!lists.get("PL1").unwrap().complete);
        // 失敗した load の終了方法。
        lists.page("PL1", load, vec![], vec![], false, &[]).unwrap();
        lists.load_failed("PL1", load);
        assert!(!lists.get("PL1").unwrap().complete);
        // 再び開くと、どれだけ新しくても再試行し、それによりすべてが到着する。
        let load = lists.visit("PL1", false, Instant::now()).unwrap().load;
        lists.arrived(load, collection("PL1", &["a", "b", "c"]), false, &[]).unwrap();
        assert!(lists.get("PL1").unwrap().complete);
    }

    #[test]
    fn an_empty_last_page_from_a_load_that_worked_is_the_end_of_the_playlist() {
        let mut lists = Lists::default();
        let load = start(&mut lists, "PL1");
        lists.arrived(load, collection("PL1", &["a"]), true, &[]).unwrap();
        lists.page("PL1", load, vec![], vec![], false, &[]).unwrap();
        assert!(lists.get("PL1").unwrap().complete);
    }

    #[test]
    fn a_failed_reload_leaves_the_kept_copy_as_it_was() {
        let mut lists = Lists::default();
        let load = start(&mut lists, "PL1");
        lists.arrived(load, collection("PL1", &["a"]), false, &[]).unwrap();
        let again = start(&mut lists, "PL1");
        lists.page("PL1", again, vec![], vec![], false, &[]).unwrap();
        lists.load_failed("PL1", again);
        assert!(lists.get("PL1").unwrap().complete);
    }

    #[test]
    fn a_load_whose_last_page_came_is_the_whole_playlist() {
        let mut lists = Lists::default();
        let load = start(&mut lists, "PL1");
        lists.arrived(load, collection("PL1", &["a"]), true, &[]).unwrap();
        lists.page("PL1", load, vec![track("b")], vec![Some("set-b".into())], false, &[]).unwrap();
        assert!(lists.get("PL1").unwrap().complete);
    }

    fn order(c: &Collection) -> Vec<&str> {
        c.tracks.iter().map(|t| t.id.as_str()).collect()
    }

    #[test]
    fn a_moved_row_takes_its_entry_along_and_names_the_one_after_it() {
        let mut c = collection("PL1", &["a", "b", "c", "d"]);
        // 下方向。"d" の上の gap へ (move 前に数えたもの)。
        assert_eq!(c.move_row(0, 3), Some(("set-a".to_owned(), Some("set-d".to_owned()))));
        assert_eq!(order(&c), ["b", "c", "a", "d"]);
        assert_eq!(c.set_ids[2].as_deref(), Some("set-a"));
        // 上方向。
        assert_eq!(c.move_row(3, 0), Some(("set-d".to_owned(), Some("set-b".to_owned()))));
        assert_eq!(order(&c), ["d", "b", "c", "a"]);
        assert_eq!(c.set_ids[0].as_deref(), Some("set-d"));
    }

    #[test]
    fn a_row_moved_to_the_end_has_no_entry_after_it() {
        let mut c = collection("PL1", &["a", "b", "c"]);
        assert_eq!(c.move_row(0, 3), Some(("set-a".to_owned(), None)));
        assert_eq!(order(&c), ["b", "c", "a"]);
        assert_eq!(c.count, Some(3));
    }

    #[test]
    fn nothing_moves_without_knowing_the_entries() {
        let mut c = collection("PL1", &["a", "b", "c"]);
        c.set_ids[2] = None;
        // 移動した row、次にそれが前に来るはずの row。
        assert_eq!(c.move_row(2, 0), None);
        assert_eq!(c.move_row(0, 2), None);
        // 範囲外。
        assert_eq!(c.move_row(3, 0), None);
        assert_eq!(c.move_row(0, 4), None);
        assert_eq!(order(&c), ["a", "b", "c"]);
    }

    fn songs(lists: &Lists, id: &str) -> Vec<String> {
        lists.get(id).map(|o| o.c.tracks.iter().map(|t| t.id.clone()).collect()).unwrap_or_default()
    }

    /// 全体が load された playlist。
    fn load_whole(lists: &mut Lists, id: &str, songs: &[&str], keep: &[&str]) {
        let s = lists.load(id, false, false).unwrap();
        assert_eq!(lists.arrived(s.load, collection(id, songs), false, keep), Some(Arrival::Done(Done::Kept)));
    }

    fn page_of(songs: &[&str]) -> (Vec<Track>, Vec<Option<String>>) {
        (songs.iter().map(|s| track(s)).collect(), songs.iter().map(|s| Some(format!("set-{s}"))).collect())
    }

    #[test]
    fn only_the_load_under_way_is_taken() {
        let mut lists = Lists::default();
        let s = lists.load("PL1", false, false).unwrap();
        assert_eq!(s, Start { id: "PL1".into(), load: 1, album: false, stream: true });
        // 一度に1つの load。
        assert_eq!(lists.load("PL1", false, false), None);
        // 別の load からの応答は破棄される。
        assert_eq!(lists.arrived(7, collection("PL1", &["a"]), true, &[]), None);
        assert!(lists.get("PL1").is_none());

        assert_eq!(lists.arrived(1, collection("PL1", &["a"]), true, &[]), Some(Arrival::More));
        assert!(lists.receiving("PL1"));
        let (t, set) = page_of(&["b"]);
        assert!(lists.page("PL1", 7, t.clone(), set.clone(), false, &[]).is_none());
        let page = lists.page("PL1", 1, t, set, false, &[]).unwrap();
        assert!(page.kept);
        assert_eq!(page.done, Some(Done::Kept));
        assert_eq!(songs(&lists, "PL1"), ["a", "b"]);
        assert!(!lists.receiving("PL1") && !lists.loading("PL1"));
        // その最後の page が到着した。遅れたものは破棄される。
        let (t, set) = page_of(&["c"]);
        assert!(lists.page("PL1", 1, t, set, false, &[]).is_none());
    }

    #[test]
    fn a_change_during_a_load_loads_it_again() {
        let mut lists = Lists::default();
        let s = lists.load("PL1", false, false).unwrap();
        assert_eq!(lists.load("PL1", false, true), None);
        let again = lists.arrived(s.load, collection("PL1", &["a"]), false, &[]).unwrap();
        // 今は保持されているため、次は全体が到着する。
        assert_eq!(again, Arrival::Done(Done::Reload(Start { id: "PL1".into(), load: 2, album: false, stream: false })));
        assert!(lists.loading("PL1"));

        // streaming で到着中に変更され、その後 load が失敗した playlist。到着した分は
        // 保持され、再び load される。
        let s = lists.load("PL2", false, false).unwrap();
        lists.arrived(s.load, collection("PL2", &["a"]), true, &[]).unwrap();
        assert_eq!(lists.load("PL2", false, true), None);
        let page = lists.page("PL2", s.load, vec![], vec![], false, &[]).unwrap();
        assert!(matches!(page.done, Some(Done::Reload(Start { stream: false, .. }))));
        assert_eq!(songs(&lists, "PL2"), ["a"]);
    }

    #[test]
    fn a_load_that_fails_before_anything_came() {
        let mut lists = Lists::default();
        let s = lists.load("PL1", false, false).unwrap();
        // backend は、失敗した load を空の最後の page で終了させる。
        let page = lists.page("PL1", s.load, vec![], vec![], false, &[]).unwrap();
        assert!(!page.kept);
        assert_eq!(page.done, Some(Done::NotKept));
        assert!(!lists.known("PL1"));

        // 最初の page の後に失敗したものは、その page を保持する。
        let s = lists.load("PL3", false, false).unwrap();
        lists.arrived(s.load, collection("PL3", &["a"]), true, &[]).unwrap();
        assert_eq!(lists.page("PL3", s.load, vec![], vec![], false, &[]).unwrap().done, Some(Done::Kept));
        assert_eq!(songs(&lists, "PL3"), ["a"]);
        assert!(!lists.receiving("PL3"));

        // 失敗した reload は、以前の copy を保持する。
        load_whole(&mut lists, "PL2", &["a"], &[]);
        let s = lists.load("PL2", false, false).unwrap();
        assert_eq!(lists.page("PL2", s.load, vec![], vec![], false, &[]).unwrap().done, Some(Done::Kept));
        assert_eq!(songs(&lists, "PL2"), ["a"]);
    }

    #[test]
    fn a_kept_copy_is_swapped_when_the_new_one_is_in() {
        let mut lists = Lists::default();
        load_whole(&mut lists, "PL1", &["a", "b"], &[]);
        // 保持された playlist は全体を reload し、page ごとではない。
        let s = lists.load("PL1", false, false).unwrap();
        assert!(!s.stream);
        assert_eq!(lists.arrived(s.load, collection("PL1", &["x", "a"]), false, &[]), Some(Arrival::Done(Done::Kept)));
        assert_eq!(songs(&lists, "PL1"), ["x", "a"]);

        // 新しい load の page がいずれにせよ到着した場合、それは古い copy には追加されない (queue のためには
        // 引き続き渡される)。
        let s = lists.load("PL1", false, false).unwrap();
        let (t, set) = page_of(&["y"]);
        let page = lists.page("PL1", s.load, t, set, true, &[]).unwrap();
        assert!(!page.kept);
        assert_eq!(page.tracks.len(), 1);
        assert_eq!(songs(&lists, "PL1"), ["x", "a"]);
        assert!(!lists.receiving("PL1"));
        lists.arrived(s.load, collection("PL1", &["y", "x", "a"]), false, &[]).unwrap();
        assert_eq!(songs(&lists, "PL1"), ["y", "x", "a"]);
    }

    #[test]
    fn pages_leave_out_edits_made_here() {
        let mut lists = Lists::default();
        let s = lists.load(LIKED_MUSIC, false, false).unwrap();
        lists.arrived(s.load, collection(LIKED_MUSIC, &["a"]), true, &[]).unwrap();
        // loading 中にここで liked された。直ちに先頭に置かれ、その page が到着したときに二重にはならない。
        lists.set_liked(&[track("z")], true);
        lists.set_liked(&[track("u")], false);
        assert_eq!(songs(&lists, LIKED_MUSIC), ["z", "a"]);
        let (t, set) = page_of(&["b", "z", "u"]);
        let page = lists.page(LIKED_MUSIC, s.load, t, set, false, &[]).unwrap();
        assert_eq!(page.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["b"]);
        assert_eq!(songs(&lists, LIKED_MUSIC), ["z", "a", "b"]);

        // ここで playlist から取り除かれた entry は、それをまだ一覧表示している page からも除外されたままになる。
        let s = lists.load("PL1", false, false).unwrap();
        lists.edits.remove("PL1", &[("c".to_owned(), "set-c".to_owned())]);
        lists.arrived(s.load, collection("PL1", &["c", "d"]), true, &[]).unwrap();
        let (t, set) = page_of(&["c", "e"]);
        lists.page("PL1", s.load, t, set, false, &[]).unwrap();
        assert_eq!(songs(&lists, "PL1"), ["d", "e"]);
    }

    #[test]
    fn room_is_made_from_the_oldest_but_not_what_is_in_use() {
        let mut lists = Lists::default();
        load_whole(&mut lists, LIKED_MUSIC, &["a"], &[]);
        load_whole(&mut lists, "PL0", &["a"], &[]);
        let loading = lists.load("PL1", false, false).unwrap();
        lists.arrived(loading.load, collection("PL1", &["a"]), true, &[]).unwrap();
        for i in 2..10 {
            load_whole(&mut lists, &format!("PL{i}"), &["a"], &["PL0"]);
        }
        // 保持されるもの。Liked Music、使用中の page または曲 (PL0)、まだ loading 中のもの (PL1)、
        // その他の新しいもの。合計8つ。
        let kept: Vec<&str> = lists.opened.iter().map(|o| o.c.id.as_str()).collect();
        assert_eq!(kept, ["PL9", "PL8", "PL7", "PL6", "PL5", "PL1", "PL0", LIKED_MUSIC]);

    }

    #[test]
    fn a_load_ending_with_no_room_left_is_dropped() {
        let mut lists = Lists::default();
        load_whole(&mut lists, LIKED_MUSIC, &["a"], &[]);
        // 9つの playlists が同時に streaming で到着している。loading 中はすべて保持され、上限を超える。
        let keep = ["PL9", "PL8"];
        let starts: Vec<_> = (1..=9).map(|i| lists.load(&format!("PL{i}"), false, false).unwrap()).collect();
        for s in &starts {
            lists.arrived(s.load, collection(&s.id, &["a"]), true, &keep).unwrap();
        }
        assert_eq!(lists.opened.len(), 10);
        // 最も古いものが終了する。その間に変更されていても、もう保持されず、空きを作る。
        assert_eq!(lists.load("PL1", false, true), None);
        let page = lists.page("PL1", starts[0].load, vec![], vec![], false, &keep).unwrap();
        assert_eq!(page.done, Some(Done::NotKept));
        assert!(!lists.known("PL1"));
        // 画面上または再生中のものは、その load が終了した時点で、どれだけ満杯でも残る。
        let page = lists.page("PL8", starts[7].load, vec![], vec![], false, &keep).unwrap();
        assert_eq!(page.done, Some(Done::Kept));
        assert_eq!(lists.opened.len(), 9);
    }

    #[test]
    fn going_back_reloads_only_an_old_copy() {
        let mut lists = Lists::default();
        let now = Instant::now();
        assert!(lists.visit("PL1", false, now).is_some());
        assert_eq!(lists.visit("PL1", false, now), None);
        lists.arrived(1, collection("PL1", &["a"]), false, &[]).unwrap();
        assert_eq!(lists.visit("PL1", false, Instant::now()), None);
        assert!(lists.visit("PL1", false, Instant::now() + Duration::from_secs(6 * 60)).is_some());
    }

    #[test]
    fn another_account_starts_over() {
        let mut lists = Lists::default();
        load_whole(&mut lists, "PL1", &["a"], &[]);
        let s = lists.load("PL2", false, false).unwrap();
        lists.clear();
        assert!(!lists.known("PL1") && !lists.known("PL2"));
        // 古い account の応答は破棄される。同じ list が再び load された後も同様である。
        let again = lists.load("PL2", false, false).unwrap();
        assert_ne!(again.load, s.load);
        assert_eq!(lists.arrived(s.load, collection("PL2", &["a"]), false, &[]), None);
        // 削除された playlist。その load の応答も破棄される。
        lists.forget("PL2");
        assert_eq!(lists.arrived(again.load, collection("PL2", &["a"]), false, &[]), None);
    }

    #[test]
    fn stale_lists_drop_recent_removals_and_unlikes() {
        let mut edits = RecentEdits::default();
        edits.remove("PL1", &[("b".to_owned(), "set-b".to_owned()), ("c".to_owned(), "set-c".to_owned())]);
        edits.confirm_removal("PL1");
        let mut c = collection("PL1", &["a", "b", "c", "d"]);
        edits.correct_collection(&mut c);
        assert_eq!(c.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a", "d"]);
        assert_eq!(c.set_ids, [Some("set-a".to_owned()), Some("set-d".to_owned())]);
        assert_eq!(c.count, Some(2));
        // 別の playlist はそのままにされる。
        let mut other = collection("PL2", &["b"]);
        edits.correct_collection(&mut other);
        assert_eq!(other.tracks.len(), 1);

        edits.like("x", false, None);
        edits.like("y", true, Some(track("y")));
        edits.like("z", false, None);
        edits.confirm_likes(&["x".to_owned(), "y".to_owned()], &["z".to_owned()]);
        let mut lm = collection("LM", &["x", "z", "w"]);
        edits.correct_collection(&mut lm);
        // x は unliked。y は liked だがまだ一覧表示されていない。z の unlike は拒否されたため、残る。
        assert_eq!(lm.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["y", "z", "w"]);
        assert_eq!(lm.set_ids.len(), 3);
        assert_eq!(lm.count, Some(3));
        assert_eq!(lm.byline(), "3 songs");
        // 後の page でも unliked な曲は破棄される。
        assert!(!edits.keeps("LM", &track("x"), Some("set-x")));
        assert!(edits.keeps("PL9", &track("x"), Some("set-x")));
    }

    #[test]
    fn songs_added_here_show_until_the_playlist_lists_them() {
        let mut lists = Lists::default();
        load_whole(&mut lists, "PL1", &["a", "b"], &[]);
        // 保持された copy の末尾に直ちに置かれる。
        lists.added("PL1", &[track("c")]);
        assert_eq!(songs(&lists, "PL1"), ["a", "b", "c"]);
        assert_eq!(lists.get("PL1").unwrap().c.count, Some(3));
        lists.edits.confirm_add("PL1", &["c".to_owned()]);

        // まだ一覧表示していない reload でもそれを持つ。
        load_whole(&mut lists, "PL1", &["a", "b"], &[]);
        assert_eq!(songs(&lists, "PL1"), ["a", "b", "c"]);
        // 一覧表示するようになると、一度だけ現れ、遅れている header は一覧表示されたものを数える。
        let s = lists.load("PL1", false, false).unwrap();
        lists.arrived(s.load, Collection { count: Some(2), ..collection("PL1", &["a", "b", "c"]) }, false, &[]).unwrap();
        assert_eq!(songs(&lists, "PL1"), ["a", "b", "c"]);
        assert_eq!(lists.get("PL1").unwrap().c.count, Some(3));

        // page ごとに到着する playlist は、最後の page の後にそれを受け取り、途中では受け取らない。
        lists.added("PL2", &[track("z")]);
        let s = lists.load("PL2", false, false).unwrap();
        lists.arrived(s.load, collection("PL2", &["a"]), true, &[]).unwrap();
        assert_eq!(songs(&lists, "PL2"), ["a"]);
        let (t, set) = page_of(&["b"]);
        let page = lists.page("PL2", s.load, t, set, false, &[]).unwrap();
        assert_eq!(songs(&lists, "PL2"), ["a", "b", "z"]);
        // load から充填される queue もそれを受け取る。
        assert_eq!(page.tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["b", "z"]);

        // YouTube Music が一度も応答しなかったものは、しばらくすると表示されなくなり、後で別のものを
        // 追加しても戻らない。
        lists.edits.adds.get_mut("PL2").unwrap()[0].1.made = Instant::now() - Duration::from_secs(61);
        lists.added("PL2", &[track("y")]);
        load_whole(&mut lists, "PL2", &["a", "b"], &[]);
        assert_eq!(songs(&lists, "PL2"), ["a", "b", "y"]);
    }

    #[test]
    fn a_song_youtube_music_didnt_take_goes_with_the_next_load() {
        let mut lists = Lists::default();
        load_whole(&mut lists, "PL1", &["a"], &[]);
        lists.added("PL1", &[track("b")]);
        lists.add_failed("PL1", &["b".to_owned()]);
        assert!(!lists.edits.pending("PL1"));
        // 保持された copy から直ちに除かれ、次の load でも戻らない。
        assert_eq!(songs(&lists, "PL1"), ["a"]);
        assert_eq!(lists.get("PL1").unwrap().c.count, Some(1));
        load_whole(&mut lists, "PL1", &["a"], &[]);
        assert_eq!(songs(&lists, "PL1"), ["a"]);

        // 入った後に再び追加されたもの。失敗しても、入ったものは残る。
        lists.added("PL1", &[track("c")]);
        lists.edits.confirm_add("PL1", &["c".to_owned()]);
        lists.added("PL1", &[track("c")]);
        lists.add_failed("PL1", &["c".to_owned()]);
        assert_eq!(songs(&lists, "PL1"), ["a", "c"]);

        // どちらも応答される前に2回追加されたもの。最初のものが失敗しても、2番目のものに委ねられる。
        lists.added("PL1", &[track("d")]);
        lists.added("PL1", &[track("d")]);
        lists.add_failed("PL1", &["d".to_owned()]);
        assert_eq!(songs(&lists, "PL1"), ["a", "c", "d"]);
        lists.edits.confirm_add("PL1", &["d".to_owned()]);
        load_whole(&mut lists, "PL1", &["a"], &[]);
        assert_eq!(songs(&lists, "PL1"), ["a", "c", "d"]);
    }

    #[test]
    fn a_later_add_failing_doesnt_take_an_earlier_one_with_it() {
        let mut lists = Lists::default();
        lists.added("PL1", &[track("a")]);
        lists.edits.confirm_add("PL1", &["a".to_owned()]);
        lists.edits.adds.get_mut("PL1").unwrap()[0].1.made = Instant::now() - Duration::from_secs(70);
        // "b" には決して応答がない。1分後に消え、"a" はその間残る。
        lists.added("PL1", &[track("b")]);
        assert!(lists.edits.pending("PL1"));
        lists.edits.adds.get_mut("PL1").unwrap()[1].1.made = Instant::now() - Duration::from_secs(61);
        load_whole(&mut lists, "PL1", &["x"], &[]);
        assert_eq!(songs(&lists, "PL1"), ["x", "a"]);
    }

    #[test]
    fn a_song_twice_in_one_failed_add_goes() {
        let mut lists = Lists::default();
        lists.added("PL1", &[track("a"), track("a")]);
        lists.add_failed("PL1", &["a".to_owned(), "a".to_owned()]);
        assert!(!lists.edits.pending("PL1"));
    }

    #[test]
    fn a_song_added_and_taken_out_again_stays_out() {
        let mut lists = Lists::default();
        lists.added("PL1", &[track("c")]);
        lists.edits.confirm_add("PL1", &["c".to_owned()]);
        load_whole(&mut lists, "PL1", &["a", "c"], &[]);
        lists.edits.remove("PL1", &[("c".to_owned(), "set-c".to_owned())]);
        load_whole(&mut lists, "PL1", &["a", "c"], &[]);
        assert_eq!(songs(&lists, "PL1"), ["a"]);
    }

    #[test]
    fn songs_added_count_on_top_of_ones_that_cant_play() {
        let mut lists = Lists::default();
        // header は一覧表示する数より1つ多く数える (再生できない曲)。
        let s = lists.load("PL1", false, false).unwrap();
        lists.arrived(s.load, Collection { count: Some(3), ..collection("PL1", &["a", "b"]) }, false, &[]).unwrap();
        lists.added("PL1", &[track("c")]);
        assert_eq!(lists.get("PL1").unwrap().c.count, Some(4));
        // 2回追加されても、一度だけ現れる。
        lists.added("PL1", &[track("d")]);
        lists.added("PL1", &[track("d")]);
        load_whole(&mut lists, "PL1", &["a", "b"], &[]);
        assert_eq!(songs(&lists, "PL1"), ["a", "b", "c", "d"]);
    }

    #[test]
    fn a_header_still_counting_a_song_taken_out_here_isnt_believed() {
        let mut lists = Lists::default();
        load_whole(&mut lists, "PL1", &["a", "b", "c", "d", "e"], &[]);
        lists.edits.remove("PL1", &[("e".to_owned(), "set-e".to_owned())]);
        lists.edits.confirm_removal("PL1");
        // list には既に含まれていないが、header にはまだ含まれている。
        let s = lists.load("PL1", false, false).unwrap();
        lists.arrived(s.load, Collection { count: Some(5), ..collection("PL1", &["a", "b", "c", "d"]) }, false, &[]).unwrap();
        assert_eq!(lists.get("PL1").unwrap().c.count, Some(4));
        // ここで追加され、list がまだ持っていない曲を既に数えているものでもない。
        lists.added("PL2", &[track("c")]);
        let s = lists.load("PL2", false, false).unwrap();
        lists.arrived(s.load, Collection { count: Some(3), ..collection("PL2", &["a", "b"]) }, false, &[]).unwrap();
        assert_eq!(songs(&lists, "PL2"), ["a", "b", "c"]);
        assert_eq!(lists.get("PL2").unwrap().c.count, Some(3));
    }

    #[test]
    fn a_list_without_a_count_gets_none_from_an_addition() {
        let mut lists = Lists::default();
        let s = lists.load("PL1", false, false).unwrap();
        lists.arrived(s.load, Collection { count: None, ..collection("PL1", &["a"]) }, false, &[]).unwrap();
        lists.added("PL1", &[track("b")]);
        let o = lists.get("PL1").unwrap();
        assert_eq!((o.c.tracks.len(), o.c.count), (2, None));
    }

    fn sorts(on: u64) -> Vec<PlaylistSort> {
        [(0, "Manual"), (3, "Title")]
            .into_iter()
            .map(|(order, name)| PlaylistSort {
                name: name.into(),
                on: order == on,
                manual: order == 0,
                actions: serde_json::json!([{"action": "ACTION_SET_PLAYLIST_VIDEO_ORDER", "playlistVideoOrder": order}]),
            })
            .collect()
    }

    #[test]
    fn a_sorted_playlist_loads_again_until_it_comes_in_that_order() {
        let mut wait = SortWait::new(sorts(3)[1].actions.clone());
        // YouTube Music がそれを受け入れる前の load は数えられない。
        assert!(!wait.arrived(&sorts(0), 0.0));
        assert_eq!(wait.due(), None);
        wait.taken();
        // 直後。まだ古い順序である。しばらく後に再び load され、一度だけである。
        assert!(!wait.arrived(&sorts(0), 10.0));
        let due = wait.due().unwrap();
        assert!(due > 10.0);
        assert!(!wait.take_due(due - 0.1));
        assert!(wait.take_due(due));
        assert!(!wait.take_due(due + 1.0));
        // その後、反映される。
        assert!(wait.arrived(&sorts(3), due + 1.0));
    }

    #[test]
    fn a_sorted_playlist_stops_loading_again_after_a_few_tries() {
        let mut wait = SortWait::new(sorts(3)[1].actions.clone());
        wait.taken();
        let mut now = 0.0;
        let mut waits = Vec::new();
        for _ in 0..SORT_TRIES {
            assert!(!wait.arrived(&sorts(0), now));
            let due = wait.due().unwrap();
            waits.push(due - now);
            assert!(wait.take_due(due));
            now = due;
        }
        assert!(wait.arrived(&sorts(0), now));
        // 各待機は前回より長い。
        assert!(waits.windows(2).all(|w| w[1] > w[0]));
    }

    #[test]
    fn manual_order_counts_as_in_once_it_is_ticked() {
        let mut wait = SortWait::new(sorts(0)[0].actions.clone());
        wait.taken();
        assert!(!wait.arrived(&sorts(3), 0.0));
        assert!(wait.take_due(wait.due().unwrap()));
        assert!(wait.arrived(&sorts(0), 5.0));
    }
}
