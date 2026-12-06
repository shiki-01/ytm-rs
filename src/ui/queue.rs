//! 再生 queue: その曲群、再生中の曲、repeat、shuffle、および
//! まだ到着中の playlist の曲。状態のみを扱う: app はこれらが選ぶ曲を開始し、prefetch し、
//! radio を要求する。

use crate::model::Track;

#[derive(Clone, Copy, PartialEq)]
pub enum Repeat {
    Off,
    All,
    One,
}

impl Repeat {
    /// Repeat button が次に遷移する先: off、all、one、off。
    pub fn next(self) -> Self {
        match self {
            Self::Off => Self::All,
            Self::All => Self::One,
            Self::One => Self::Off,
        }
    }
}

/// playlist の読み込みで、その次の page も queue に入るもの (shuffle が on の間、まだ
/// 来ていないものに混ぜられる)。`ran_out`: 再生が到着済みの末尾に達し、
/// 続きが到着したとき (または読み込みが終わったとき) に再開する。
#[derive(Clone)]
pub struct QueueFill {
    pub id: String,
    pub load: u64,
    pub ran_out: bool,
}

/// playlist の続きが queue に加わった。
pub struct Filled {
    /// 再生がこれを待っていた: 次の曲へ進む。
    pub ran_out: bool,
    /// 再生中だった曲が、それ以前の最後の曲だった。
    pub was_at_end: bool,
}

pub struct Queue {
    pub tracks: Vec<Track>,
    /// 開始後に加わった曲 (autoplay のもの、Play next、Add to queue): そのうちの1曲が
    /// 再生中は、開始元だった album や playlist が再生されているのではない。
    elsewhere: std::collections::HashSet<String>,
    /// 再生中の曲 (または一時停止中、または読み込み中)。
    pub index: Option<usize>,
    pub repeat: Repeat,
    /// Shuffle が on: off にしたときに元に戻れるよう、曲の id を元の順序で保持する。
    /// 新しい queue は off で始まる。
    unshuffled: Option<Vec<String>>,
    /// queue は、曲がまだ到着中だった playlist を再生したもの: 残りは
    /// 到着するにつれて queue に加わる。
    pub fill: Option<QueueFill>,
    /// Explicit な曲は非表示: どれも加わらず、それらを含む状態で開始した queue からは除外される。
    pub hide_explicit: bool,
    /// shuffle が on になってから混ぜられた Smart shuffle の曲 (`mix_in` を参照)。
    mixed: std::collections::HashSet<String>,
    /// アプリが自動で生成した曲 (autoplay の radio、`mix_in` で混ぜられた曲)。
    /// 開始元の曲と、ユーザーが明示的に加えた曲 (Play next、Add to queue) は
    /// 含まれない: queue のうち確定しているのは生成されたもの以外である。
    generated: std::collections::HashSet<String>,
}

/// Smart shuffle が何曲ごとに1曲を混ぜるか。
const MIX_EVERY: usize = 3;

/// 削除や clear の前の queue の状態、Undo 用: その変更が残した queue の上にのみ戻り、
/// 以後変更されていない場合に限る。
pub struct Saved {
    tracks: Vec<Track>,
    elsewhere: std::collections::HashSet<String>,
    index: Option<usize>,
    fill: Option<QueueFill>,
    generated: std::collections::HashSet<String>,
    /// 当時の shuffle: 元に戻すための順序。
    unshuffled: Option<Vec<String>>,
    /// その変更が残したもの: その曲群と再生中の曲。
    left: (Vec<String>, Option<usize>),
    /// それ以来到着した、補充元 playlist の page (および続きがまだあるかどうか):
    /// 復元されるときにそれに加わる。
    pages: Vec<(Vec<Track>, bool)>,
}

/// 保存された session が現在の曲の前後に保持する曲数: liked-songs の
/// queue は 1000 曲以上になることがある。
const SAVED_BEFORE: usize = 50;
const SAVED_AFTER: usize = 150;

impl Queue {
    pub fn new(repeat: Repeat) -> Self {
        Self { tracks: Vec::new(), elsewhere: Default::default(), index: None, repeat, unshuffled: None, fill: None, hide_explicit: false, mixed: Default::default(), generated: Default::default() }
    }

    pub fn shuffled(&self) -> bool {
        self.unshuffled.is_some()
    }

    /// 曲をそのままにして shuffle を off にする。
    pub fn clear_shuffle(&mut self) {
        self.unshuffled = None;
        self.mixed.clear();
    }

    pub fn current(&self) -> Option<&Track> {
        self.index.and_then(|i| self.tracks.get(i))
    }

    /// 再生中の曲は queue 開始後に加わったものであり、開始の元になったものでは
    /// ない。
    pub fn plays_elsewhere(&self) -> bool {
        self.current().is_some_and(|t| self.elsewhere.contains(&t.id))
    }

    pub(super) fn note_added(&mut self, id: &str) {
        if !self.tracks.iter().any(|t| t.id == id) {
            self.elsewhere.insert(id.to_owned());
        }
    }

    /// 再生中の曲が最後の曲である。
    pub fn at_end(&self) -> bool {
        self.index.is_some_and(|i| i + 1 >= self.tracks.len())
    }

    /// `tracks` を `start` から再生する; `fill`: まだ到着中の playlist で、その他の曲が
    /// 続く。曲がなければ false (何も変更しない)。explicit な曲が非表示の場合
    /// それらは除外され、explicit な `start` はそうでない次の曲を再生する。
    pub fn replace(&mut self, mut tracks: Vec<Track>, mut start: usize, fill: Option<QueueFill>) -> bool {
        if self.hide_explicit {
            start = tracks.iter().take(start).filter(|t| !t.explicit).count();
            tracks.retain(|t| !t.explicit);
        }
        if tracks.is_empty() {
            return false;
        }
        self.fill = fill;
        self.index = Some(start.min(tracks.len() - 1));
        self.tracks = tracks;
        self.elsewhere.clear();
        self.unshuffled = None;
        self.mixed.clear();
        self.generated.clear();
        true
    }

    /// `replace` で、repeat と同様に shuffle も引き継ぐ: on の場合、選ばれた曲が最初に再生され、
    /// 残りはその後ろで shuffle される。Shuffle button がそうするのと同様である (#376)。
    pub fn replace_keeping_shuffle(&mut self, tracks: Vec<Track>, start: usize, fill: Option<QueueFill>) -> bool {
        let shuffled = self.shuffled();
        let played = self.replace(tracks, start, fill);
        if played && shuffled {
            self.toggle_shuffle();
        }
        played
    }

    /// 再生中の曲だけを残し、そこから radio が続くようにする。再開はさせない。
    /// `replace` と異なり、終わらせるために残された explicit な曲の場合も残る。
    pub fn keep_current(&mut self) -> Option<Track> {
        let cur = self.current()?.clone();
        self.tracks = vec![cur.clone()];
        self.index = Some(0);
        self.elsewhere.clear();
        self.unshuffled = None;
        self.mixed.clear();
        self.generated.clear();
        self.fill = None;
        Some(cur)
    }

    /// `tracks` を shuffle して再生し、shuffle を on にする (`shuffle_to_play` を参照): false の扱いは `replace` と同様。
    pub fn replace_shuffled(&mut self, mut tracks: Vec<Track>, fill: Option<QueueFill>) -> bool {
        let order = tracks.iter().map(|t| t.id.clone()).collect();
        super::shuffle_to_play(&mut tracks, self);
        let played = self.replace(tracks, 0, fill);
        if played {
            self.unshuffled = Some(order);
            self.mixed.clear();
        }
        played
    }

    /// 他所から (前回の session、別の device) queue を引き継ぐ。位置は `index` で、
    /// caller が `tracks` のいずれかであることを確認済みである。
    /// `unshuffled`: shuffle されている場合、元に戻すための順序 (`saved_order` を参照)。
    pub fn adopt(&mut self, tracks: Vec<Track>, index: usize, unshuffled: Option<Vec<String>>) {
        self.tracks = tracks;
        self.elsewhere.clear();
        self.index = Some(index);
        self.fill = None;
        self.unshuffled = unshuffled;
        self.mixed.clear();
        self.generated.clear();
        self.drop_explicit();
    }

    /// explicit な曲が非表示の場合、再生中の曲以外はすべて取り除く。
    pub fn drop_explicit(&mut self) {
        if !self.hide_explicit {
            return;
        }
        let mut i = 0;
        let (cur, mut index) = (self.index, self.index);
        self.tracks.retain(|t| {
            let keep = !t.explicit || Some(i) == cur;
            if !keep && cur.is_some_and(|c| i < c) {
                index = index.map(|c| c - 1);
            }
            i += 1;
            keep
        });
        self.index = index;
        self.prune_generated();
    }

    /// 生成した曲の印を、queue に残っている曲だけに絞る。取り除かれた曲が
    /// 後でユーザーの手で加わったときに、生成されたものとみなされないためである。
    fn prune_generated(&mut self) {
        if !self.generated.is_empty() {
            self.generated.retain(|id| self.tracks.iter().any(|t| &t.id == id));
        }
    }

    /// 次へ、または曲の終わり: 再生する曲があれば true。まだ到着中の playlist の
    /// 末尾では、再生は次の曲を待つ。(1曲の repeat は caller の担当である: 曲の終わりは
    /// ここに来るのではなく、その曲を replay する。)
    pub fn advance(&mut self) -> bool {
        let Some(i) = self.index else { return false };
        if i + 1 < self.tracks.len() {
            self.index = Some(i + 1);
        } else if let Some(fill) = &mut self.fill {
            fill.ran_out = true;
            return false;
        } else if self.repeat == Repeat::All && !self.tracks.is_empty() {
            self.index = Some(0);
        } else {
            return false;
        }
        // explicit な曲が非表示にされたときに終わらせるために残された場合、終わったら取り除かれる。
        self.drop_explicit();
        !self.current().is_some_and(|t| self.hide_explicit && t.explicit)
    }

    /// 前の曲に戻る: 先頭では false。
    pub fn back(&mut self) -> bool {
        match self.index.filter(|&i| i > 0) {
            Some(i) => {
                self.index = Some(i - 1);
                self.drop_explicit();
                true
            }
            None => false,
        }
    }

    /// 現在の曲の後に再生されるもの。先読み取得のため。
    pub fn upcoming(&self) -> Option<&Track> {
        let i = self.index?;
        match self.repeat {
            Repeat::One => None,
            Repeat::All => self.tracks.get(i + 1).or(self.tracks.first()),
            Repeat::Off => self.tracks.get(i + 1),
        }
    }

    /// 曲が開始した: playlist の次の曲をもう待たない。
    pub fn started(&mut self) {
        if let Some(fill) = &mut self.fill {
            fill.ran_out = false;
        }
    }

    /// Shuffle on: 再生中の曲が最初、次に他のすべての曲が shuffle され、すでに
    /// 再生済みの曲も含む (playlist のまだ到着中の分は、到着するにつれて)。Off: 曲を
    /// 元の順序に戻し、再生中の曲から続ける (`unshuffle` を参照)。
    pub fn toggle_shuffle(&mut self) {
        if let Some(order) = self.unshuffled.take() {
            self.drop_mixed();
            return self.unshuffle(&order);
        }
        // shuffle するものがない: 次の queue ではいずれにせよ off になる。
        if self.tracks.is_empty() {
            return;
        }
        self.unshuffled = Some(self.tracks.iter().map(|t| t.id.clone()).collect());
        self.mixed.clear();
        let cur = self.index.filter(|&i| i < self.tracks.len());
        if let Some(c) = cur {
            self.tracks[..=c].rotate_right(1);
            self.index = Some(0);
        }
        let (done, rest) = self.tracks.split_at_mut(usize::from(cur.is_some()));
        super::shuffle(rest, done);
    }

    /// 曲を `order` (shuffle 開始時の曲とそれ以来到着した曲の id) の順に並べ、
    /// 再生中の曲をその中の位置に置くことで、その後に来るものが次に再生される。
    /// shuffle 中に加わった曲 (Play next、Add to queue、autoplay) はその隣に留まる:
    /// その直後に来るはずだったもの、その直前に再生されたもの。
    fn unshuffle(&mut self, order: &[String]) {
        // 何も再生されていない: 曲をその順序に並べ、加わったものは最後にする。
        let cur = self.index.filter(|&i| i < self.tracks.len());
        // `order` における各曲の位置。2回現れる曲は順番にその位置を取る。
        let mut places: std::collections::HashMap<&str, std::collections::VecDeque<usize>> = Default::default();
        for (i, id) in order.iter().enumerate() {
            places.entry(id).or_default().push_back(i);
        }
        let place: Vec<Option<usize>> = self.tracks.iter().map(|t| places.get_mut(t.id.as_str()).and_then(|p| p.pop_front())).collect();
        // 再生中の曲の行き先: その位置、または (加わった曲の場合は) 前方で位置を持つ
        // 最も近い曲の後。
        let at = match cur {
            None => (order.len(), 2),
            Some(cur) => match place[cur] {
                Some(p) => (p, 1),
                None => place[..cur].iter().rev().flatten().next().map_or((0, 0), |&p| (p, 2)),
            },
        };
        let key = |i: usize| match place[i] {
            Some(p) => (p, 1),
            None if at.1 != 1 => at,
            None => (at.0, if Some(i) < cur { 0 } else { 2 }),
        };
        // 安定ソート: 同じ key の曲は元の順序を保つ。
        let mut new: Vec<usize> = (0..self.tracks.len()).collect();
        new.sort_by_key(|&i| key(i));
        self.index = cur.and_then(|cur| new.iter().position(|&i| i == cur));
        let mut old: Vec<Track> = self.tracks.iter_mut().map(std::mem::take).collect();
        self.tracks = new.into_iter().map(|i| std::mem::take(&mut old[i])).collect();
    }

    /// 現在の曲の後に `t` を再生する: 何も再生されていなければ true で、今すぐ開始する。
    pub fn play_next(&mut self, t: Track) -> bool {
        let at = self.index.map_or(0, |i| i + 1).min(self.tracks.len());
        self.note_added(&t.id);
        self.tracks.insert(at, t);
        if self.index.is_some() {
            return false;
        }
        self.index = Some(0);
        true
    }

    /// 末尾に `t` を追加する: 何も再生されていなければ true で、今すぐ開始する。
    pub fn enqueue(&mut self, t: Track) -> bool {
        self.note_added(&t.id);
        self.tracks.push(t);
        if self.index.is_some() {
            return false;
        }
        self.index = Some(self.tracks.len() - 1);
        true
    }

    /// 曲 `i` を取り除く。ただし再生中の曲は除く: 変更前の queue、Undo 用。
    pub fn remove(&mut self, i: usize) -> Option<Saved> {
        if i >= self.tracks.len() || Some(i) == self.index {
            return None;
        }
        let before = self.save();
        self.tracks.remove(i);
        if let Some(cur) = self.index.filter(|&c| c > i) {
            self.index = Some(cur - 1);
        }
        self.prune_generated();
        Some(self.left(before))
    }

    /// 再生中の曲以外のすべてが取り除かれ、その前に再生された曲も含み、
    /// まだ到着中の playlist は加わるのを止める: 変更前の queue、Undo 用。取り除くものが
    /// なければ `None`。
    pub fn clear(&mut self) -> Option<Saved> {
        let keep = self.current().cloned();
        if self.tracks.len() <= usize::from(keep.is_some()) && self.fill.is_none() {
            return None;
        }
        let before = self.save();
        self.tracks = keep.into_iter().collect();
        self.index = self.index.map(|_| 0);
        self.fill = None;
        self.prune_generated();
        Some(self.left(before))
    }

    /// 変更前の queue。ただしそれ以来何も変更されていない場合に限る: `None`
    /// (何も変更しない) はそれ以外の場合。再生が末尾で続きを待っていて、
    /// 今は次へ進む曲がある場合は true。
    /// `playing_it`: 再生されているのは、補充元だった playlist である。
    pub fn restore(&mut self, s: Saved, playing_it: impl Fn(&str) -> bool) -> Option<bool> {
        if self.fingerprint() != s.left {
            return None;
        }
        let waiting = self.fill.as_ref().is_some_and(|f| f.ran_out);
        (self.tracks, self.elsewhere, self.index, self.fill, self.unshuffled) = (s.tracks, s.elsewhere, s.index, s.fill, s.unshuffled);
        self.generated = s.generated;
        self.mixed.clear();
        for (tracks, more) in s.pages {
            let Some(f) = &self.fill else { break };
            let (id, load) = (f.id.clone(), f.load);
            self.fill_from(&id, load, tracks, more, playing_it(&id));
        }
        if !waiting {
            return Some(false);
        }
        if self.at_end() && let Some(f) = &mut self.fill {
            f.ran_out = true;
        }
        Some(!self.at_end())
    }

    /// [`Self::fill_from`] で、`saved` (変更前の queue、Undo 用) も、その読み込みから補充中だった場合は
    /// その page を受け取る。その場合、この queue への参加は
    /// 復元を妨げる変更にはならない。
    pub fn fill_saved(&mut self, saved: Option<&mut Saved>, id: &str, load: u64, tracks: Vec<Track>, more: bool, playing_it: bool) -> Option<Filled> {
        let Some(s) = saved.filter(|s| s.fill.as_ref().is_some_and(|f| f.id == id && f.load == load)) else {
            return self.fill_from(id, load, tracks, more, playing_it);
        };
        let untouched = self.fingerprint() == s.left;
        s.pages.push((tracks.clone(), more));
        let filled = self.fill_from(id, load, tracks, more, playing_it);
        if untouched {
            s.left = self.fingerprint();
        }
        filled
    }

    fn save(&self) -> Saved {
        Saved { tracks: self.tracks.clone(), elsewhere: self.elsewhere.clone(), index: self.index, fill: self.fill.clone(), generated: self.generated.clone(), unshuffled: self.unshuffled.clone(), left: Default::default(), pages: Vec::new() }
    }

    fn left(&self, mut before: Saved) -> Saved {
        before.left = self.fingerprint();
        before
    }

    fn fingerprint(&self) -> (Vec<String>, Option<usize>) {
        (self.tracks.iter().map(|t| t.id.clone()).collect(), self.index)
    }

    /// 曲 `from` を曲の間の gap `gap` (0 は最初の曲の上) へ移動する。どちらも
    /// 移動前に数え、YouTube Music 自身の queue と同様とする: 再生済みの曲が
    /// 再生中の曲の後に戻ることも、来る予定の曲がその前に行くこともある。再生中の曲は
    /// 最終的にどこにあっても再生され続ける。何も変わらなければ false。
    pub fn move_track(&mut self, from: usize, gap: usize) -> bool {
        if from >= self.tracks.len() || gap > self.tracks.len() || gap == from || gap == from + 1 {
            return false;
        }
        let t = self.tracks.remove(from);
        let to = if gap > from { gap - 1 } else { gap };
        self.tracks.insert(to, t);
        self.index = self.index.map(|i| match i {
            _ if i == from => to,
            _ if from < i && to >= i => i - 1,
            _ if from > i && to <= i => i + 1,
            _ => i,
        });
        true
    }

    /// 別の list から drag された `t` を、曲の間の gap `gap` (0 は
    /// 最初の曲の上) に置く。再生中の曲は再生され続ける。
    pub fn insert_at(&mut self, gap: usize, t: Track) {
        let gap = gap.min(self.tracks.len());
        self.note_added(&t.id);
        self.tracks.insert(gap, t);
        if let Some(i) = &mut self.index
            && gap <= *i
        {
            *i += 1;
        }
    }

    /// Smart shuffle: `tracks` (radio のもの) を shuffle 中にまだ来ていないものへ混ぜる。
    /// 次の曲の後 (すでに読み込み中の場合がある) から `MIX_EVERY` 曲ごとに1曲、
    /// すでに queue にある曲は除く。それらは shuffle とともに再び取り除かれる (`drop_mixed` を参照)。
    pub fn mix_in(&mut self, tracks: Vec<Track>) {
        let Some(i) = self.index.filter(|_| self.unshuffled.is_some()) else { return };
        let mut have: std::collections::HashSet<String> = self.tracks.iter().map(|t| t.id.clone()).collect();
        let mut at = i + 1;
        for t in tracks.into_iter().filter(|t| !(self.hide_explicit && t.explicit) && have.insert(t.id.clone())) {
            at += MIX_EVERY;
            if at > self.tracks.len() {
                break;
            }
            self.mixed.insert(t.id.clone());
            self.generated.insert(t.id.clone());
            self.elsewhere.insert(t.id.clone());
            self.tracks.insert(at, t);
            at += 1;
        }
    }

    /// Smart shuffle がこの曲を混ぜたかどうか。
    pub fn is_mixed(&self, id: &str) -> bool {
        self.mixed.contains(id)
    }

    /// まだ来ていない Smart shuffle の曲を取り除く (shuffle が off になった、または Smart shuffle が off になった場合)。
    pub fn drop_mixed(&mut self) {
        let Some(cur) = self.index else { return };
        let mixed = std::mem::take(&mut self.mixed);
        let mut i = 0;
        self.tracks.retain(|t| {
            i += 1;
            i - 1 <= cur || !mixed.contains(&t.id)
        });
        self.prune_generated();
    }

    /// `seed` 用の radio の曲が末尾に加わる。seed 自体とすでに queue にある曲は除く。
    /// 再生中の曲が最後だったかどうかを返す。
    pub fn add_radio(&mut self, seed: &str, tracks: Vec<Track>) -> bool {
        let have: std::collections::HashSet<String> = self.tracks.iter().map(|t| t.id.clone()).collect();
        let was_at_end = self.at_end();
        let added: Vec<Track> = tracks.into_iter().filter(|t| t.id != seed && !have.contains(&t.id) && !(self.hide_explicit && t.explicit)).collect();
        self.elsewhere.extend(added.iter().map(|t| t.id.clone()));
        self.generated.extend(added.iter().map(|t| t.id.clone()));
        self.tracks.extend(added);
        was_at_end
    }

    /// queue の補充元 playlist (`id`、`load`) の次の page が加わる; `more`:
    /// まだ page が続く。`playing_it`: queue はまだその playlist を再生している。page が
    /// 適用されなければ `None` (ただし最後の page は補充を終了する); 適用される空の最後の
    /// page の場合は、再生がそれを待っていたかどうかを示す。
    pub fn fill_from(&mut self, id: &str, load: u64, tracks: Vec<Track>, more: bool, playing_it: bool) -> Option<Filled> {
        let fill = self.fill.as_mut().filter(|f| f.id == id && f.load == load)?;
        let ran_out = std::mem::take(&mut fill.ran_out);
        if !more {
            self.fill = None;
        }
        if !playing_it {
            return None;
        }
        let hide = self.hide_explicit;
        // Smart shuffle で混ぜられた曲が、結局 playlist 自身の曲だった場合: ここからの copy が
        // 残り、混ぜられた方は、まだ来ていない場合は取り除かれる。
        for t in tracks.iter().filter(|t| !(hide && t.explicit)) {
            // playlist 自身の曲が届いた: 生成されたものではなく、その曲である。
            self.generated.remove(&t.id);
            if self.mixed.remove(&t.id) {
                self.elsewhere.remove(&t.id);
                let cur = self.index.unwrap_or(0);
                if let Some(at) = self.tracks.iter().skip(cur + 1).position(|x| x.id == t.id) {
                    self.tracks.remove(cur + 1 + at);
                }
            }
        }
        let was_at_end = self.at_end();
        if let Some(order) = &mut self.unshuffled {
            order.extend(tracks.iter().map(|t| t.id.clone()));
        }
        self.tracks.extend(tracks.into_iter().filter(|t| !(hide && t.explicit)));
        if self.unshuffled.is_some() {
            // まだ来ていないものへ混ぜる。次の曲より後 (すでに読み込み中の場合がある)。
            let from = self.index.map_or(0, |i| i + if was_at_end { 1 } else { 2 }).min(self.tracks.len());
            let (done, rest) = self.tracks.split_at_mut(from);
            super::shuffle(rest, done);
        }
        Some(Filled { ran_out, was_at_end })
    }

    /// queue 内のすべての曲を、その順序で各1回ずつ: Save queue が playlist に入れるもの。
    /// Play next と Add to queue は曲を再び queue に入れることができ、二重に入ってしまう。
    pub fn songs_once(&self) -> Vec<Track> {
        let mut seen = std::collections::HashSet::new();
        self.tracks.iter().filter(|t| seen.insert(t.id.as_str())).cloned().collect()
    }

    /// 保存された session が保持する queue の部分と、その中での現在の曲の位置。
    pub fn saved(&self) -> Option<(&[Track], usize)> {
        let i = self.index?;
        let from = i.saturating_sub(SAVED_BEFORE);
        let to = (i + SAVED_AFTER).min(self.tracks.len());
        Some((&self.tracks[from..to], i - from))
    }

    /// shuffle されている場合、保存された session が保持する曲について元に戻すための順序 (`saved`)。
    pub fn saved_order(&self) -> Option<Vec<String>> {
        let (kept, _) = self.saved()?;
        let ids: std::collections::HashSet<&str> = kept.iter().map(|t| t.id.as_str()).collect();
        Some(self.unshuffled.as_ref()?.iter().filter(|id| ids.contains(id.as_str())).cloned().collect())
    }

    /// 保存された session が保持する曲のうち、Smart shuffle で混ぜられたもの。これにより再起動後も
    /// それらがその曲として残る: shuffle を off にすると再び取り除かれる。
    pub fn saved_mixed(&self) -> Vec<String> {
        let Some((kept, _)) = self.saved() else { return Vec::new() };
        kept.iter().filter(|t| self.mixed.contains(&t.id)).map(|t| t.id.clone()).collect()
    }

    /// 復元された session の Smart shuffle の曲 (`saved_mixed`)。まだ shuffle されている間。
    pub fn restore_mixed(&mut self, ids: Vec<String>) {
        if self.shuffled() {
            self.mixed = ids.into_iter().filter(|id| self.tracks.iter().any(|t| t.id == *id)).collect();
        }
    }

    /// アプリが自動で生成した曲かどうか (autoplay の radio、Smart shuffle で
    /// 混ぜられた曲)。開始元の曲と、ユーザーが明示的に加えた曲はそうではない:
    /// queue のうち確定しているのは、生成されたもの以外である。
    pub fn is_generated(&self, id: &str) -> bool {
        self.generated.contains(id)
    }

    /// 保存された session が保持する曲のうち、生成されたもの (`saved_mixed` と同様)。
    pub fn saved_generated(&self) -> Vec<String> {
        let Some((kept, _)) = self.saved() else { return Vec::new() };
        kept.iter().filter(|t| self.generated.contains(&t.id)).map(|t| t.id.clone()).collect()
    }

    /// 復元された session の生成された曲 (`saved_generated`)。
    pub fn restore_generated(&mut self, ids: Vec<String>) {
        self.generated = ids.into_iter().filter(|id| self.tracks.iter().any(|t| t.id == *id)).collect();
    }
}

#[cfg(test)]
mod tests {
    use super::{Queue, QueueFill, Repeat, Track};

    #[test]
    fn generated_songs_are_not_the_determined_queue() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b")], 0, None);
        q.play_next(track("next"));
        q.enqueue(track("last"));
        q.add_radio("b", vec![track("radio"), track("a")]);
        // 開始元の曲と、ユーザーが加えた曲は確定している。radio の曲だけが生成されたもの。
        for id in ["a", "b", "next", "last"] {
            assert!(!q.is_generated(id), "{id}");
        }
        assert!(q.is_generated("radio"));
        // Smart shuffle で混ぜられた曲も生成されたもの。
        let mut q = Queue::new(Repeat::Off);
        q.replace((0..7).map(|i| track(&format!("t{i}"))).collect(), 0, None);
        q.toggle_shuffle();
        q.mix_in(vec![track("mix")]);
        assert!(q.is_generated("mix"));
        // 新しい queue は印を忘れる。
        q.replace(vec![track("radio")], 0, None);
        assert!(!q.is_generated("radio"));
    }

    #[test]
    fn autoplay_and_added_songs_arent_what_the_queue_was_started_from() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b")], 0, None);
        assert!(!q.plays_elsewhere());
        q.play_next(track("next"));
        q.enqueue(track("last"));
        q.add_radio("b", vec![track("radio"), track("a")]);
        let ids: Vec<&str> = q.tracks.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["a", "next", "b", "last", "radio"]);
        for (i, elsewhere) in [false, true, false, true, true].into_iter().enumerate() {
            q.index = Some(i);
            assert_eq!(q.plays_elsewhere(), elsewhere, "{}", ids[i]);
        }
        // 自身の曲に戻り、新しい queue はそれらを忘れる。
        assert!(q.back() && q.back());
        assert!(!q.plays_elsewhere());
        q.replace(vec![track("radio")], 0, None);
        assert!(!q.plays_elsewhere());
    }

    #[test]
    fn smart_shuffle_mixes_one_in_every_three_and_takes_them_out_with_shuffle() {
        let mut q = Queue::new(Repeat::Off);
        let songs: Vec<Track> = ["a", "b", "c", "d", "e", "f", "g", "h"].map(track).into();
        // shuffle されていない: 何も加わらない。
        q.replace(songs.clone(), 0, None);
        q.mix_in(vec![track("r1")]);
        assert_eq!(q.tracks.len(), 8);
        q.replace_shuffled(songs, None);
        let before: Vec<String> = q.tracks.iter().map(|t| t.id.clone()).collect();
        // すでに queue にある曲は再び来ず、どれも末尾を超えない。
        q.mix_in(vec![track("r1"), track(&before[3]), track("r1"), track("r2"), track("r3")]);
        let mixed: Vec<usize> = q.tracks.iter().enumerate().filter(|(_, t)| t.id.starts_with('r')).map(|(i, _)| i).collect();
        assert_eq!(mixed, [4, 8], "{:?}", ids(&q));
        assert!(q.is_mixed(&q.tracks[4].id) && !q.is_mixed(&q.tracks[3].id));
        assert!(q.advance() && q.advance());
        let playing = q.current().unwrap().id.clone();
        q.toggle_shuffle();
        // Off: まだ来ていないものは取り除かれ、再生中の曲は再生され続ける。
        assert_eq!(q.current().unwrap().id, playing);
        assert!(!q.tracks.iter().any(|t| t.id.starts_with('r')), "{:?}", ids(&q));
        assert_eq!(q.tracks.len(), 8);
    }

    #[test]
    fn smart_shuffles_songs_dont_carry_over_into_the_next_queue() {
        let songs: Vec<Track> = ["a", "b", "c", "d", "e", "f", "g", "h"].map(track).into();
        let mut q = Queue::new(Repeat::Off);
        q.replace_shuffled(songs, None);
        q.mix_in(vec![track("r1")]);
        assert!(q.tracks.iter().any(|t| t.id == "r1"));
        // その曲を含む album を順序どおり再生する: 今は album 自身の曲である。
        q.replace(vec![track("x"), track("r1"), track("y")], 0, None);
        q.drop_mixed();
        assert_eq!(ids(&q), ["x", "r1", "y"]);
    }

    #[test]
    fn shuffle_carries_over_to_a_song_picked_from_a_list() {
        let list: Vec<Track> = ["a", "b", "c", "d", "e", "f"].map(track).into();
        let mut q = Queue::new(Repeat::Off);
        // Off: list をその順序で、選ばれた曲から。
        assert!(q.replace_keeping_shuffle(list.clone(), 3, None));
        assert!(!q.shuffled());
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "c", "d", "e", "f"], Some(3)));
        // On: on のまま、選ばれた曲が最初で、list 全体がその後ろに来る。
        q.toggle_shuffle();
        assert!(q.replace_keeping_shuffle(list.clone(), 3, None));
        assert!(q.shuffled());
        assert_eq!((q.index, q.current().unwrap().id.as_str()), (Some(0), "d"));
        let mut all = ids(&q);
        all.sort();
        assert_eq!(all, ["a", "b", "c", "d", "e", "f"]);
        // off にすると list が順序に戻り、再生中の曲から続く。
        q.toggle_shuffle();
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "c", "d", "e", "f"], Some(3)));
        // 通常の replace (radio) ではやはり off になる。
        q.toggle_shuffle();
        q.replace(vec![track("r")], 0, None);
        assert!(!q.shuffled());
    }

    #[test]
    fn a_mixed_in_song_the_playlist_has_too_stays_once_with_shuffle_off() {
        let songs: Vec<Track> = ["a", "b", "c", "d", "e", "f", "g", "h"].map(track).into();
        let mut q = Queue::new(Repeat::Off);
        q.replace_shuffled(songs, filling("PL1", 1));
        q.mix_in(vec![track("p9")]);
        // playlist の次の page にそれがある: まだ来ていない混ぜられた copy は取り除かれる。
        q.fill_from("PL1", 1, vec![track("p9"), track("i")], false, true);
        assert_eq!(q.tracks.iter().filter(|t| t.id == "p9").count(), 1, "{:?}", ids(&q));
        q.toggle_shuffle();
        assert_eq!(q.tracks.iter().filter(|t| t.id == "p9").count(), 1, "{:?}", ids(&q));
        assert_eq!(q.tracks.len(), 10);
    }

    #[test]
    fn a_song_already_queued_stays_part_of_it_when_added_again() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b")], 0, None);
        q.enqueue(track("b"));
        q.index = Some(1);
        assert!(!q.plays_elsewhere());
    }

    #[test]
    fn hidden_explicit_songs_stay_out_of_the_queue() {
        let e = |id: &str| Track { explicit: true, ..track(id) };
        let mut q = Queue::new(Repeat::Off);
        q.hide_explicit = true;
        // explicit な曲から開始: 次のそうでない曲が再生される。そうでなければ最後の曲。
        assert!(q.replace(vec![e("a"), track("b"), e("c"), track("d"), e("f")], 2, None));
        assert_eq!((ids(&q), q.current().unwrap().id.as_str()), (vec!["b", "d"], "d"));
        assert!(q.replace(vec![track("b"), e("c")], 1, None));
        assert_eq!(q.current().unwrap().id, "b");
        assert!(!q.replace(vec![e("c")], 0, None));
        // Radio と playlist の次の page でもそれらは除外される。
        q.add_radio("b", vec![e("r1"), track("r2")]);
        q.fill = filling("PL1", 1);
        q.fill_from("PL1", 1, vec![e("p1"), track("p2")], false, true);
        assert_eq!(ids(&q), ["b", "r2", "p2"]);
        // いくつか queue にある状態で on にした: 再生中の曲以外はすべて取り除かれる。
        let mut q = queue(&["a", "b", "c", "d"], 2, Repeat::Off);
        for i in [0, 2, 3] {
            q.tracks[i].explicit = true;
        }
        q.drop_explicit();
        assert_eq!(ids(&q).len(), 4);
        q.hide_explicit = true;
        q.drop_explicit();
        assert_eq!((ids(&q), q.index), (vec!["b", "c"], Some(1)));
        // 再生が進むと取り除かれ、Repeat All でもそれには戻らない。
        q.repeat = Repeat::All;
        assert!(q.advance());
        assert_eq!((ids(&q), q.index), (vec!["b"], Some(0)));
        let mut q = queue(&["a"], 0, Repeat::All);
        q.tracks[0].explicit = true;
        q.hide_explicit = true;
        assert!(!q.advance());
    }

    #[test]
    fn save_queue_takes_every_song_once_in_queue_order() {
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        q.play_next(track("c"));
        q.enqueue(track("a"));
        q.enqueue(track("d"));
        assert_eq!(ids(&q), ["a", "b", "c", "c", "a", "d"]);
        let saved: Vec<String> = q.songs_once().into_iter().map(|t| t.id).collect();
        assert_eq!(saved, ["a", "b", "c", "d"]);
        assert!(Queue::new(Repeat::Off).songs_once().is_empty());
    }

    fn track(id: &str) -> Track {
        Track { id: id.into(), title: id.into(), artists: vec![], ..Default::default() }
    }

    fn queue(songs: &[&str], index: usize, repeat: Repeat) -> Queue {
        let mut q = Queue::new(repeat);
        assert!(q.replace(songs.iter().map(|s| track(s)).collect(), index, None));
        q
    }

    fn ids(q: &Queue) -> Vec<&str> {
        q.tracks.iter().map(|t| t.id.as_str()).collect()
    }

    fn filling(id: &str, load: u64) -> Option<QueueFill> {
        Some(QueueFill { id: id.into(), load, ran_out: false })
    }

    #[test]
    fn songs_to_come_move_between_others() {
        let mut q = queue(&["a", "b", "c", "d", "e"], 1, Repeat::Off);
        // 下へ: 移動前に数えた、「e」の上の gap。
        assert!(q.move_track(2, 4));
        assert_eq!(ids(&q), ["a", "b", "d", "c", "e"]);
        // 上へ: 再生中の曲の直後。
        assert!(q.move_track(4, 2));
        assert_eq!(ids(&q), ["a", "b", "e", "d", "c"]);
        // 最後の末尾へ。
        assert!(q.move_track(2, 5));
        assert_eq!(ids(&q), ["a", "b", "d", "c", "e"]);
        assert_eq!(q.index, Some(1));
    }

    #[test]
    fn songs_played_and_to_come_move_round_the_song_playing() {
        // 再生済みの曲が再生中の曲の直後に戻る。
        let mut q = queue(&["a", "b", "c", "d"], 2, Repeat::Off);
        assert!(q.move_track(0, 3));
        assert_eq!(ids(&q), ["b", "c", "a", "d"]);
        assert_eq!(q.current().unwrap().id, "c");
        // 来る予定の曲がその前に行き、再生済みの曲の間に入る。
        assert!(q.move_track(3, 0));
        assert_eq!(ids(&q), ["d", "b", "c", "a"]);
        assert_eq!(q.current().unwrap().id, "c");
        // 再生中の曲自体を下へ移動して戻す: 再生され続ける。
        assert!(q.move_track(2, 4));
        assert_eq!(ids(&q), ["d", "b", "a", "c"]);
        assert_eq!(q.current().unwrap().id, "c");
        assert!(q.move_track(3, 0));
        assert_eq!(ids(&q), ["c", "d", "b", "a"]);
        assert_eq!(q.index, Some(0));
        // すでにそこにある位置、および範囲外。
        let before = ids(&q).join("");
        assert!(!q.move_track(2, 2));
        assert!(!q.move_track(2, 3));
        assert!(!q.move_track(4, 2));
        assert!(!q.move_track(2, 5));
        assert_eq!(ids(&q).join(""), before);
    }

    #[test]
    fn a_song_dragged_in_goes_where_it_was_let_go() {
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        // 再生中の曲の上。再生中の曲は再生され続ける。
        q.insert_at(0, track("x"));
        assert_eq!(ids(&q), ["x", "a", "b", "c"]);
        assert_eq!(q.current().unwrap().id, "b");
        // その直後: 次に再生される。
        q.insert_at(3, track("y"));
        assert_eq!(ids(&q), ["x", "a", "b", "y", "c"]);
        assert_eq!(q.upcoming().unwrap().id, "y");
        // 末尾を超えた場合は末尾に置かれる。
        q.insert_at(99, track("z"));
        assert_eq!(ids(&q).last(), Some(&"z"));
        assert_eq!(q.current().unwrap().id, "b");
    }

    #[test]
    fn with_nothing_playing_every_song_moves() {
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        q.index = None;
        assert!(q.move_track(2, 0));
        assert_eq!(ids(&q), ["c", "a", "b"]);
    }

    #[test]
    fn next_and_back_follow_repeat() {
        let mut q = queue(&["a", "b"], 0, Repeat::Off);
        assert!(q.advance());
        assert_eq!(q.index, Some(1));
        // 末尾: そこに留まる。ただしすべてを repeat する場合を除く。
        assert!(!q.advance());
        assert_eq!(q.index, Some(1));
        q.repeat = Repeat::All;
        assert!(q.advance());
        assert_eq!(q.index, Some(0));
        // 1曲を repeat している場合でも Next は進む (曲自体の終わりはそれを replay する)。
        q.repeat = Repeat::One;
        assert!(q.advance());
        assert_eq!(q.index, Some(1));
        assert!(q.back());
        assert!(!q.back());
        assert_eq!(q.index, Some(0));
        // queue に何もない: 何もしない。
        assert!(!Queue::new(Repeat::All).advance());
    }

    #[test]
    fn what_plays_next_is_fetched_ahead() {
        let q = queue(&["a", "b"], 1, Repeat::Off);
        assert!(q.upcoming().is_none());
        let q = queue(&["a", "b"], 1, Repeat::All);
        assert_eq!(q.upcoming().unwrap().id, "a");
        let q = queue(&["a", "b"], 0, Repeat::One);
        assert!(q.upcoming().is_none());
        let q = queue(&["a", "b"], 0, Repeat::Off);
        assert_eq!(q.upcoming().unwrap().id, "b");
    }

    #[test]
    fn playing_nothing_leaves_the_queue_as_it_was() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a")], 0, filling("PL1", 1));
        assert!(!q.replace(vec![], 0, None));
        assert_eq!(ids(&q), ["a"]);
        assert_eq!(q.fill.as_ref().unwrap().id, "PL1");
        // 末尾を超えた開始位置では最後の曲が再生される。
        assert!(q.replace(vec![track("x"), track("y")], 9, None));
        assert_eq!(q.current().unwrap().id, "y");
    }

    #[test]
    fn songs_added_by_hand() {
        let mut q = Queue::new(Repeat::Off);
        // 空の queue へ: 開始する。
        assert!(q.enqueue(track("a")));
        assert_eq!(q.index, Some(0));
        assert!(!q.enqueue(track("c")));
        assert!(!q.play_next(track("b")));
        assert_eq!(ids(&q), ["a", "b", "c"]);
        let mut empty = Queue::new(Repeat::Off);
        assert!(empty.play_next(track("x")));
        assert_eq!(empty.current().unwrap().id, "x");

        // 1曲を取り除いても再生中の曲はその位置に留まる; 再生中の曲自体は残る。
        q.index = Some(2);
        assert!(q.remove(0).is_some());
        assert_eq!(ids(&q), ["b", "c"]);
        assert_eq!(q.current().unwrap().id, "c");
        assert!(q.remove(1).is_none());
        assert!(q.remove(5).is_none());
        assert_eq!(ids(&q), ["b", "c"]);
    }

    #[test]
    fn undoing_a_removal_brings_back_the_queue_as_it_was() {
        // 現在の曲より前に再生された曲: 現在の曲が1つ上に移動する。
        let mut q = queue(&["a", "b", "c", "d"], 2, Repeat::Off);
        q.enqueue(track("e"));
        let saved = q.remove(0).unwrap();
        assert_eq!((ids(&q), q.index), (vec!["b", "c", "d", "e"], Some(1)));
        assert!(q.restore(saved, |_| true).is_some());
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "c", "d", "e"], Some(2)));
        // "e" は依然として追加されたものとして数えられ、queue の開始元ではない。
        q.index = Some(4);
        assert!(q.plays_elsewhere());
    }

    #[test]
    fn undoing_a_clear_brings_back_what_played_and_whats_to_come() {
        let mut q = queue(&["a", "b", "c", "d"], 1, Repeat::Off);
        q.fill = filling("PL1", 7);
        let saved = q.clear().unwrap();
        assert_eq!((ids(&q), q.index, q.fill.is_none()), (vec!["b"], Some(0), true));
        assert!(q.clear().is_none(), "only the song playing is left");
        assert!(q.restore(saved, |_| true).is_some());
        assert_eq!((ids(&q), q.index), (vec!["a", "b", "c", "d"], Some(1)));
        let fill = q.fill.as_ref().unwrap();
        assert_eq!((fill.id.as_str(), fill.load), ("PL1", 7));
        // 何も再生されていない場合、そのすべてが取り除かれる。
        q.index = None;
        q.clear().unwrap();
        assert!(q.tracks.is_empty() && q.index.is_none());
        assert!(Queue::new(Repeat::Off).clear().is_none());
    }

    #[test]
    fn pages_that_come_in_while_an_undo_waits_join_the_queue_it_brings_back() {
        // clear された: page は今はどこにも行かず、Undo で戻る queue に加わる。
        let mut q = queue(&["a", "b"], 0, Repeat::Off);
        q.fill = filling("PL1", 7);
        let mut saved = q.clear().unwrap();
        assert!(q.fill_saved(Some(&mut saved), "PL2", 7, vec![track("x")], true, true).is_none());
        assert!(q.fill_saved(Some(&mut saved), "PL1", 7, vec![track("c")], true, true).is_none());
        assert!(q.restore(saved, |_| true).is_some());
        assert_eq!(ids(&q), ["a", "b", "c"]);
        assert!(q.fill.is_some(), "more is to come");
        // 取り除かれた状態から: page は今加わり、Undo を妨げる変更にはならない。
        let mut saved = q.remove(1).unwrap();
        q.fill_saved(Some(&mut saved), "PL1", 7, vec![track("d")], false, true).unwrap();
        assert_eq!(ids(&q), ["a", "c", "d"]);
        assert!(q.restore(saved, |_| true).is_some());
        assert_eq!(ids(&q), ["a", "b", "c", "d"]);
        assert!(q.fill.is_none(), "that was the last page");
    }

    #[test]
    fn playback_waiting_at_the_end_still_waits_or_goes_on_after_an_undo() {
        // その後の曲が取り除かれ、その後再生が末尾に達して待つ: Undo で
        // その曲が戻り、次へ進める。
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        q.fill = filling("PL1", 7);
        let saved = q.remove(2).unwrap();
        assert!(!q.advance());
        assert_eq!(q.restore(saved, |_| true), Some(true));
        assert_eq!(ids(&q), ["a", "b", "c"]);
        // 前の曲が取り除かれた: 依然として末尾にあるため、次の page を待ち続ける。
        let mut q = queue(&["a", "b", "c"], 2, Repeat::Off);
        q.fill = filling("PL1", 7);
        let saved = q.remove(0).unwrap();
        assert!(!q.advance());
        assert_eq!(q.restore(saved, |_| true), Some(false));
        let f = q.fill_from("PL1", 7, vec![track("d")], false, true).unwrap();
        assert!(f.ran_out);
    }

    #[test]
    fn undoing_a_clear_brings_back_shuffle_as_it_was() {
        let songs = numbered(20);
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut q = queue(&refs, 0, Repeat::Off);
        q.toggle_shuffle();
        let shuffled = ids(&q).iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let saved = q.clear().unwrap();
        // 再生中の曲だけが残った状態で off にして再び on にする: 同じ曲群で、依然として Undo 可能。
        q.toggle_shuffle();
        q.toggle_shuffle();
        assert!(q.restore(saved, |_| true).is_some());
        assert!(q.shuffled());
        assert_eq!(ids(&q), shuffled);
        q.toggle_shuffle();
        assert_eq!(ids(&q), refs);
    }

    #[test]
    fn a_queue_changed_since_isnt_undone() {
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        let saved = q.remove(2).unwrap();
        q.enqueue(track("x"));
        assert!(q.restore(saved, |_| true).is_none());
        assert_eq!(ids(&q), ["a", "b", "x"]);
        // 再生が進むことも数えられる: 再生中の曲が別の曲になるため。
        let saved = q.clear().unwrap();
        q.enqueue(track("y"));
        q.advance();
        assert!(q.restore(saved, |_| true).is_none());
        assert_eq!((ids(&q), q.index), (vec!["a", "y"], Some(1)));
    }

    #[test]
    fn radio_adds_only_new_songs() {
        let mut q = queue(&["seed", "a"], 1, Repeat::Off);
        assert!(q.add_radio("seed", vec![track("seed"), track("a"), track("b"), track("c")]));
        assert_eq!(ids(&q), ["seed", "a", "b", "c"]);
        assert!(!q.add_radio("seed", vec![track("d")]));
    }

    #[test]
    fn radio_from_the_song_playing_keeps_it() {
        let mut q = queue(&["a", "b", "c"], 1, Repeat::Off);
        q.fill = filling("PL1", 1);
        q.unshuffled = Some(vec!["c".into(), "b".into(), "a".into()]);
        assert_eq!(q.keep_current().unwrap().id, "b");
        assert_eq!((ids(&q), q.index), (vec!["b"], Some(0)));
        assert!(q.fill.is_none() && !q.shuffled());
        // その radio がそれに続き、後の radio は新しいものだけを追加する。
        assert!(q.add_radio("b", vec![track("b"), track("x"), track("y")]));
        assert_eq!(ids(&q), ["b", "x", "y"]);
        assert_eq!(q.current().unwrap().id, "b");

        // explicit な曲が非表示にされたときに終わらせるために残された場合も残る。
        let mut q = queue(&["a", "e"], 1, Repeat::Off);
        q.tracks[1].explicit = true;
        q.hide_explicit = true;
        assert_eq!(q.keep_current().unwrap().id, "e");
        assert_eq!(ids(&q), ["e"]);
        assert!(Queue::new(Repeat::Off).keep_current().is_none());
    }

    #[test]
    fn a_playlist_still_coming_in_fills_the_queue() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a"), track("b")], 0, filling("PL1", 3));
        // 別の playlist の page、または別の読み込みの page は加わらない。
        assert!(q.fill_from("PL2", 3, vec![track("x")], true, true).is_none());
        assert!(q.fill_from("PL1", 2, vec![track("x")], true, true).is_none());
        let f = q.fill_from("PL1", 3, vec![track("c")], true, true).unwrap();
        assert!(!f.ran_out && !f.was_at_end);
        assert_eq!(ids(&q), ["a", "b", "c"]);

        // 次の page の前に再生が末尾に達した: 待機し、その後再開する。
        q.index = Some(2);
        assert!(!q.advance());
        assert!(q.fill.as_ref().unwrap().ran_out);
        let f = q.fill_from("PL1", 3, vec![track("d")], false, true).unwrap();
        assert!(f.ran_out && f.was_at_end);
        assert!(q.fill.is_none());
        assert!(q.advance());
        assert_eq!(q.current().unwrap().id, "d");
    }

    #[test]
    fn waiting_for_a_playlist_comes_before_repeating_it() {
        let mut q = Queue::new(Repeat::All);
        q.replace(vec![track("a"), track("b")], 1, filling("PL1", 1));
        // 到着したものの末尾: 最初からやり直すのではなく待つ。
        assert!(!q.advance());
        assert_eq!(q.index, Some(1));
        // 続きなしで読み込みが終わる: 再生が続き、今は最初からやり直す。
        let f = q.fill_from("PL1", 1, vec![], false, true).unwrap();
        assert!(f.ran_out && f.was_at_end);
        assert!(q.fill.is_none());
        assert!(q.advance());
        assert_eq!(q.index, Some(0));
    }

    #[test]
    fn filling_stops_when_something_else_plays() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(vec![track("a")], 0, filling("PL1", 1));
        // queue が今は別のものを再生している: page は加わらず、最後のものが補充を終わらせる。
        assert!(q.fill_from("PL1", 1, vec![track("b")], true, false).is_none());
        assert!(q.fill.is_some());
        assert!(q.fill_from("PL1", 1, vec![track("c")], false, false).is_none());
        assert!(q.fill.is_none());
        assert_eq!(ids(&q), ["a"]);
        // 曲が開始することは、もう待たないことを意味する。
        q.replace(vec![track("a")], 0, filling("PL1", 2));
        q.advance();
        q.started();
        assert!(!q.fill.as_ref().unwrap().ran_out);
    }

    fn numbered(n: usize) -> Vec<String> {
        (0..n).map(|i| i.to_string()).collect()
    }

    #[test]
    fn shuffle_on_puts_the_song_playing_first_and_off_puts_the_order_back() {
        let songs = numbered(40);
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut q = queue(&refs, 5, Repeat::Off);
        q.toggle_shuffle();
        assert!(q.shuffled());
        // 再生中の曲が最初、次に他のすべての曲。再生済みのものも含む。
        assert_eq!((ids(&q)[0], q.index), ("5", Some(0)));
        let mut rest: Vec<&str> = ids(&q)[1..].to_vec();
        let others: Vec<&str> = refs.iter().copied().filter(|&s| s != "5").collect();
        // 39曲が偶然に元の順序で戻ることは、起こる可能性が低すぎる。
        assert_ne!(rest, others);
        rest.sort_by_key(|s| s.parse::<u32>().unwrap());
        assert_eq!(rest, others);
        // shuffle された曲を数曲進めた後、off は再生中の曲自身の位置から続く。
        q.advance();
        q.advance();
        let playing = q.current().unwrap().id.clone();
        q.toggle_shuffle();
        assert!(!q.shuffled());
        assert_eq!(ids(&q), refs);
        assert_eq!(q.current().unwrap().id, playing);
        // 何も再生されていない場合、すべてが shuffle され、元に戻る。
        q.index = None;
        q.toggle_shuffle();
        assert_ne!(ids(&q), refs);
        q.toggle_shuffle();
        assert_eq!((ids(&q), q.index), (refs.clone(), None));
        // 空の queue には shuffle するものがない。
        let mut empty = Queue::new(Repeat::Off);
        empty.toggle_shuffle();
        assert!(!empty.shuffled());
        // 新しい queue は off で始まる。
        q.toggle_shuffle();
        q.replace(vec![track("a")], 0, None);
        assert!(!q.shuffled());
    }

    #[test]
    fn songs_added_while_shuffled_stay_beside_the_song_playing() {
        let mut q = queue(&["a", "b", "c", "d", "e"], 0, Repeat::Off);
        q.toggle_shuffle();
        // "x" は shuffle された2曲の間で再生され、"y" が次、"z" が最後。
        let at = q.index.unwrap() + 1;
        q.tracks.insert(at, track("x"));
        q.advance();
        q.advance();
        q.play_next(track("y"));
        q.enqueue(track("z"));
        let playing = q.current().unwrap().id.clone();
        q.toggle_shuffle();
        let order = ids(&q);
        let i = q.index.unwrap();
        assert_eq!(order[i], playing);
        assert_eq!(order[i - 1], "x");
        assert_eq!(order[i + 1..i + 3], ["y", "z"]);
        let theirs: Vec<&str> = order.iter().copied().filter(|s| !["x", "y", "z"].contains(s)).collect();
        assert_eq!(theirs, ["a", "b", "c", "d", "e"]);
        // 加わった曲が再生中: 前方でそうでなかった最も近い曲の後。
        let mut q = queue(&["a", "b", "c"], 0, Repeat::Off);
        q.toggle_shuffle();
        let before = q.tracks[2].id.clone();
        q.enqueue(track("z"));
        q.index = Some(3);
        q.toggle_shuffle();
        let order = ids(&q);
        let i = q.index.unwrap();
        assert_eq!(order[i], "z");
        assert_eq!(order[i - 1], before);
    }

    #[test]
    fn a_shuffled_playlists_next_pages_mix_in_and_come_back_in_order() {
        let songs = numbered(40);
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut q = Queue::new(Repeat::Off);
        assert!(q.replace_shuffled(refs[..10].iter().map(|s| track(s)).collect(), filling("PL1", 1)));
        q.advance();
        q.advance();
        // 現在の曲の次の曲は留まる: すでに読み込み中の場合がある。
        let first: Vec<String> = ids(&q)[..4].iter().map(|s| s.to_string()).collect();
        let more: Vec<Track> = (10..40).map(|i| track(&i.to_string())).collect();
        q.fill_from("PL1", 1, more, true, true).unwrap();
        assert_eq!(ids(&q)[..4], first);
        assert_ne!(ids(&q)[4..], refs[4..]);
        let mut all = ids(&q);
        all.sort_by_key(|s| s.parse::<u32>().unwrap());
        assert_eq!(all, refs);
        q.toggle_shuffle();
        assert_eq!(ids(&q), refs);
        // off になった後の page は順序どおり加わる。
        q.fill_from("PL1", 1, vec![track("40")], false, true).unwrap();
        assert_eq!(ids(&q).last(), Some(&"40"));
    }

    #[test]
    fn a_saved_session_keeps_the_songs_around_the_current_one() {
        let songs: Vec<String> = (0..300).map(|i| i.to_string()).collect();
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let q = queue(&refs, 120, Repeat::Off);
        let (saved, i) = q.saved().unwrap();
        assert_eq!((saved.len(), i), (200, 50));
        assert_eq!(saved[i].id, "120");
        let q = queue(&refs[..10], 3, Repeat::Off);
        let (saved, i) = q.saved().unwrap();
        assert_eq!((saved.len(), i), (10, 3));
        assert!(Queue::new(Repeat::Off).saved().is_none());
    }

    #[test]
    fn a_saved_session_stays_shuffled() {
        let songs: Vec<String> = (0..300).map(|i| i.to_string()).collect();
        let refs: Vec<&str> = songs.iter().map(String::as_str).collect();
        let mut q = queue(&refs, 0, Repeat::Off);
        q.toggle_shuffle();
        let (saved, i) = q.saved().unwrap();
        let order = q.saved_order().unwrap();
        // 保持する曲のみを、元の順序で。
        let mut kept: Vec<&str> = saved.iter().map(|t| t.id.as_str()).collect();
        kept.sort_by_key(|s| s.parse::<u32>().unwrap());
        assert_eq!(order, kept);

        let mut back = Queue::new(Repeat::Off);
        back.adopt(saved.to_vec(), i, Some(order));
        assert!(back.shuffled());
        back.toggle_shuffle();
        assert_eq!(ids(&back), kept);
        assert!(queue(&refs, 0, Repeat::Off).saved_order().is_none());
    }

    #[test]
    fn smart_shuffles_songs_are_still_its_after_a_restart() {
        let songs: Vec<Track> = ["a", "b", "c", "d", "e", "f", "g", "h"].map(track).into();
        let mut q = Queue::new(Repeat::Off);
        q.replace_shuffled(songs, None);
        q.mix_in(vec![track("r1"), track("r2")]);
        let (saved, i) = q.saved().unwrap();
        let (order, mixed) = (q.saved_order(), q.saved_mixed());
        assert_eq!(mixed, ["r1", "r2"]);

        let mut back = Queue::new(Repeat::Off);
        back.adopt(saved.to_vec(), i, order);
        back.restore_mixed(mixed);
        assert!(back.is_mixed("r1"));
        // Shuffle off: 再生中の曲の後にすべてが来るのではなく、それらは取り除かれる。
        back.toggle_shuffle();
        assert!(!back.tracks.iter().any(|t| t.id.starts_with('r')), "{:?}", ids(&back));
        assert_eq!(back.tracks.len(), 8);
    }
}
