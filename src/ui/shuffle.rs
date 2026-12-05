//! 人にとってランダムに聞こえる shuffle: 1 人の artist の曲が queue 全体に広がって配置され、
//! 連続して並ばず、その album もその中に広がって配置される。
//! Spotify の "dithered" shuffle (2014): 各 artist の曲はランダムな開始位置から均等な間隔の位置を得て、
//! それぞれ位置が少しずつずれ、すべてが位置順に merge される。

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

use super::queue::Queue;
use crate::model::Track;

/// `before` の後に再生される `v` を shuffle する。可能な順序がある場合は、同じ artist の曲を 2 曲連続させず、
/// `before` の最後の artist の曲を最初にもしない。可能な順序がない場合は、
/// (ほとんどが 1 人の artist の場合) 連続する曲数を可能な限り少なくする。
pub fn shuffle(v: &mut [Track], before: &[Track]) {
    let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
    spread(v, before, &mut Rng::new(seed));
}

/// `q` の代わりに shuffle して再生しようとする list: 再生中の曲の後に続き、その曲は
/// 最初にはならない (その Play は一時停止するだけである)。また、`q` が除外する explicit な曲は
/// 最後に配置し、除外しても同じ artist の曲が 2 曲連続しないようにする。
pub fn shuffle_to_play(t: &mut [Track], q: &Queue) {
    let mut shown = t.len();
    if q.hide_explicit {
        t.sort_by_key(|t| t.explicit);
        shown = t.iter().filter(|t| !t.explicit).count();
    }
    let current = q.current();
    shuffle(&mut t[..shown], current.map_or(&[][..], std::slice::from_ref));
    if shown > 1 && current.is_some_and(|c| c.id == t[0].id) {
        t.swap(0, 1);
    }
}

fn spread(v: &mut [Track], before: &[Track], rng: &mut Rng) {
    let artists = groups(v.iter().enumerate().map(|(i, t)| (i, artist(t))));
    // 各 artist の曲を順序付きで: album が順番に交代し、各 album の曲は shuffle される。
    let songs: Vec<Vec<usize>> = artists
        .iter()
        .map(|songs| {
            let mut albums = groups(songs.iter().map(|&i| (i, key(v[i].album.as_ref().map(|a| a.name.as_str())))));
            for a in &mut albums {
                for j in (1..a.len()).rev() {
                    a.swap(j, rng.below(j + 1));
                }
            }
            merge(&albums, None, rng)
        })
        .collect();
    // `before` の最後の artist と、その artist の曲が連続して終わる数。
    let last = before.last().and_then(artist).and_then(|k| {
        let g = artists.iter().position(|s| artist(&v[s[0]]).as_ref() == Some(&k))?;
        Some((g, before.iter().rev().take_while(|t| artist(t).as_ref() == Some(&k)).count()))
    });
    let order = merge(&songs, last, rng);
    let mut old: Vec<Track> = v.iter_mut().map(std::mem::take).collect();
    for (slot, i) in order.into_iter().enumerate() {
        v[slot] = std::mem::take(&mut old[i]);
    }
}

/// `groups` のすべての item: 各 group に均等な間隔の位置が (その順序で) 与えられ、
/// すべてが位置順に merge され、`last` を数えて、同じ group の連続を可能な限り少なくする:
/// `last` は直前の group と、その item が連続して終わった数である。
///
/// Heap により大規模な library でも高速に処理できる: 各 item は group の数によらず数 step で処理でき、
/// 各 item についてすべての group を調べる方法では数秒かかっていた。
fn merge(groups: &[Vec<usize>], last: Option<(usize, usize)>, rng: &mut Rng) -> Vec<usize> {
    let placed: Vec<Vec<(f64, usize)>> = groups.iter().map(|g| dither(g, rng)).collect();
    let n = placed.iter().map(Vec::len).sum::<usize>();
    // どの順序でも達成できる連続数の最小値: group の run (`last` の場合は、前に続く最初の run) では、
    // 2 つの run の間に他の group の item が 1 つ必要である。
    let ahead = |g| last.filter(|l| l.0 == g).map_or(0, |l| l.1);
    let most = placed.iter().enumerate().map(|(g, q)| (q.len() + ahead(g)).div_ceil(n - q.len() + 1)).max().unwrap_or(1).max(1);
    // 各 group の進行位置と、残りの数。
    let mut taken = vec![0; placed.len()];
    let left_in = |g: usize, taken: &[usize]| placed[g].len() - taken[g];
    // 各 group の次の place (最も早い順) と、各 group の残り数 (多い順)。
    // 既に取得された item の entry や、変更された count の entry は skip される。
    let mut fronts: BinaryHeap<Reverse<Front>> = placed.iter().enumerate().filter(|(_, q)| !q.is_empty()).map(|(g, q)| Reverse(Front { place: q[0].0, group: g, at: 0 })).collect();
    let mut sizes: BinaryHeap<(usize, Reverse<usize>)> = placed.iter().enumerate().map(|(g, q)| (q.len(), Reverse(g))).collect();
    let (mut order, mut last) = (Vec::with_capacity(n), last.map(|l| l.0));
    for left in (1..=n).rev() {
        // 他の group では run をその短さに保てないほど残りが多い group は今すぐ処理する
        // (該当するのは最大の group のみである: 2 つ同時では残り数を超えるため)。それ以外は、
        // 最後の group 以外で最も早い place を持つ group を選ぶ。
        while sizes.peek().is_some_and(|&(len, Reverse(g))| len != left_in(g, &taken)) {
            sizes.pop();
        }
        let tight = sizes.peek().filter(|&&(len, _)| len > most * (left - len)).map(|&(_, Reverse(g))| g);
        let Some(g) = tight.or_else(|| earliest(&mut fronts, &taken, last)).or_else(|| earliest(&mut fronts, &taken, None)) else {
            break;
        };
        order.push(placed[g][taken[g]].1);
        taken[g] += 1;
        last = Some(g);
        if let Some(&(place, _)) = placed[g].get(taken[g]) {
            fronts.push(Reverse(Front { place, group: g, at: taken[g] }));
        }
        sizes.push((left_in(g, &taken), Reverse(g)));
    }
    order
}

/// group の次の item。place 順 (同点の場合は group 順)。
struct Front {
    place: f64,
    group: usize,
    /// group の何番目の item か: 取得されると、その group の次ではなくなる。
    at: usize,
}

impl Ord for Front {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.place.total_cmp(&other.place).then(self.group.cmp(&other.group))
    }
}

impl PartialOrd for Front {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Front {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Front {}

/// 次の item の place が最も早く、`skip` 以外の group。
fn earliest(fronts: &mut BinaryHeap<Reverse<Front>>, taken: &[usize], skip: Option<usize>) -> Option<usize> {
    let mut held = None;
    let found = loop {
        let Some(Reverse(f)) = fronts.peek() else { break None };
        if f.at != taken[f.group] {
            fronts.pop();
        } else if Some(f.group) == skip && held.is_none() {
            held = fronts.pop();
        } else {
            break Some(f.group);
        }
    };
    fronts.extend(held);
    found
}

/// `items` に対する 0..1 の均等な間隔の place (その順序で): ランダムな start から、各 place は
/// 間隔の 10 分の 1 までその位置からずれる (そのため隣接する item を超えることはない)。
fn dither(items: &[usize], rng: &mut Rng) -> Vec<(f64, usize)> {
    let (n, start) = (items.len() as f64, rng.unit());
    items.iter().enumerate().map(|(j, &i)| ((j as f64 + start + (rng.unit() - 0.5) * 0.2) / n, i)).collect()
}

/// key で group 化された `items` (最初に現れた順)。key がない item はそれ自体が 1 つの group
/// になる。
fn groups(items: impl Iterator<Item = (usize, Option<String>)>) -> Vec<Vec<usize>> {
    let mut at = HashMap::new();
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (i, k) in items {
        match k.map(|k| *at.entry(k).or_insert(out.len())) {
            Some(g) if g < out.len() => out[g].push(i),
            _ => out.push(vec![i]),
        }
    }
    out
}

/// 曲の (最初の) artist (名前による): 一部の row は channel id なしで名前だけを指定する。
fn artist(t: &Track) -> Option<String> {
    key(t.artists.first().map(|a| a.name.as_str()))
}

fn key(name: Option<&str>) -> Option<String> {
    name.map(|n| n.trim().to_lowercase()).filter(|n| !n.is_empty())
}

/// xorshift64: shuffle には本格的な RNG crate は不要である。
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// 0..1 の範囲。
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[cfg(test)]
mod tests {
    use super::{Rng, dither, merge, shuffle_to_play, spread};
    use crate::model::{Link, Track};
    use crate::ui::queue::{Queue, Repeat};

    /// `songs` は "artist/album/title" 形式である。
    fn tracks(songs: &[&str]) -> Vec<Track> {
        songs
            .iter()
            .map(|s| {
                let p: Vec<&str> = s.split('/').collect();
                let link = |name: &str| Link { name: name.into(), id: None };
                Track { id: s.to_string(), artists: vec![link(p[0])].into_iter().filter(|a| !a.name.is_empty()).collect(), album: Some(link(p[1])), ..Default::default() }
            })
            .collect()
    }

    fn shuffled(songs: &[&str], before: &[&str], seed: u64) -> Vec<Track> {
        let mut v = tracks(songs);
        spread(&mut v, &tracks(before), &mut Rng::new(seed));
        let (mut a, mut b): (Vec<String>, Vec<String>) = (v.iter().map(|t| t.id.clone()).collect(), songs.iter().map(|s| s.to_string()).collect());
        a.sort();
        b.sort();
        assert_eq!(a, b, "every song once");
        v
    }

    fn artists(v: &[Track]) -> Vec<String> {
        v.iter().map(|t| t.artists.first().map_or(String::new(), |a| a.name.clone())).collect()
    }

    fn repeats(v: &[Track]) -> usize {
        artists(v).windows(2).filter(|w| w[0] == w[1] && !w[0].is_empty()).count()
    }

    /// 1 人の artist による連続の最大数。
    fn longest(v: &[Track]) -> usize {
        let a = artists(v);
        (0..a.len()).map(|i| a[i..].iter().take_while(|x| **x == a[i]).count()).max().unwrap_or(0)
    }

    #[test]
    fn no_artist_plays_twice_in_a_row_when_that_can_be_helped() {
        let songs = ["a/x/1", "a/x/2", "a/y/3", "a/y/4", "b/z/1", "b/z/2", "b/z/3", "c/w/1", "c/w/2", "d/v/1"];
        for seed in 0..500 {
            assert_eq!(repeats(&shuffled(&songs, &[], seed)), 0, "seed {seed}");
        }
        // ちょうど半分が 1 人の artist の曲: 1 曲おきになる。
        let half = ["a/x/1", "a/x/2", "a/x/3", "b/y/1", "c/z/1", "d/w/1"];
        for seed in 0..500 {
            assert_eq!(repeats(&shuffled(&half, &[], seed)), 0, "seed {seed}");
        }
    }

    #[test]
    fn the_first_song_isnt_by_the_artist_playing() {
        for seed in 0..200 {
            let v = shuffled(&["a/x/1", "a/x/2", "b/y/1", "c/z/1"], &["a/x/0"], seed);
            assert_ne!(artists(&v)[0], "a", "seed {seed}");
            assert_eq!(repeats(&v), 0, "seed {seed}");
        }
        // 一部の repeat が避けられない場合でも、再生中の曲の直後にはならない。
        for seed in 0..200 {
            assert_eq!(artists(&shuffled(&["a/x/1", "a/x/2", "b/y/1"], &["a/x/0"], seed)), ["b", "a", "a"], "seed {seed}");
        }
    }

    #[test]
    fn a_run_before_counts_whole() {
        // 再生中の曲と次の曲が 1 人の artist の曲: その後に同じ artist の 3 曲目は続かない。
        for seed in 0..200 {
            let mut v = tracks(&["a/x/0", "a/x/9"]);
            v.extend(shuffled(&["a/x/1", "a/x/2", "b/y/1"], &["a/x/0", "a/x/9"], seed));
            assert_eq!(longest(&v), 2, "seed {seed}: {:?}", artists(&v));
        }
    }

    #[test]
    fn mostly_one_artist_still_spreads_out() {
        // 9 曲中 6 曲が 1 人の artist の曲: 連続は最大で 2 曲まで。
        let songs = ["a/x/1", "a/x/2", "a/x/3", "a/x/4", "a/x/5", "a/x/6", "b/y/1", "c/z/1", "d/w/1"];
        for seed in 0..500 {
            let v = shuffled(&songs, &[], seed);
            assert_eq!(longest(&v), 2, "seed {seed}: {:?}", artists(&v));
        }
    }

    #[test]
    fn an_artists_albums_take_turns() {
        // 2 曲ずつの album が 2 つ: 交互になる (どちらが先でもよい)。
        for seed in 0..200 {
            let v = shuffled(&["a/x/1", "a/x/2", "a/y/1", "a/y/2"], &[], seed);
            let albums: Vec<String> = v.iter().map(|t| t.album.as_ref().unwrap().name.clone()).collect();
            assert!(albums.windows(2).all(|w| w[0] != w[1]), "seed {seed}: {albums:?}");
        }
    }

    #[test]
    fn the_same_seed_gives_the_same_order_and_others_differ() {
        let songs = ["a/x/1", "a/x/2", "b/y/1", "b/y/2", "c/z/1", "c/z/2", "d/w/1", "e/v/1"];
        let ids = |seed| shuffled(&songs, &[], seed).into_iter().map(|t| t.id).collect::<Vec<_>>();
        assert_eq!(ids(7), ids(7));
        let orders: std::collections::HashSet<_> = (0..50).map(ids).collect();
        assert!(orders.len() > 20, "only {} orders", orders.len());
    }

    #[test]
    fn any_mix_of_artists_has_the_fewest_in_a_row() {
        let mut rng = Rng::new(42);
        for seed in 0..300 {
            let (count, by) = (2 + rng.below(30), 1 + rng.below(8));
            let songs: Vec<String> = (0..count).map(|i| format!("{}/{}/{i}", rng.below(by), rng.below(3))).collect();
            let songs: Vec<&str> = songs.iter().map(String::as_str).collect();
            let v = shuffled(&songs, &[], seed);
            // 最も多く再生される artist の曲は、その run の間に他の曲が必要である。
            let a = artists(&v);
            let most = a.iter().map(|x| a.iter().filter(|y| *y == x).count()).max().unwrap();
            assert_eq!(longest(&v), most.div_ceil(a.len() - most + 1), "seed {seed}: {a:?}");
        }
    }

    #[test]
    fn playing_shuffled_leaves_hidden_explicit_songs_out_of_the_way() {
        let mut q = Queue::new(Repeat::Off);
        q.replace(tracks(&["d/w/0"]), 0, None);
        q.hide_explicit = true;
        for _ in 0..50 {
            let mut t = tracks(&["a/x/1", "a/x/2", "b/y/1", "c/z/1"]);
            t[3].explicit = true;
            shuffle_to_play(&mut t, &q);
            let mut played = Queue::new(Repeat::Off);
            played.hide_explicit = true;
            played.replace(t, 0, None);
            assert_eq!(artists(&played.tracks), ["a", "b", "a"]);
        }
        // 再生中の曲も最初にはならない。
        let mut q = Queue::new(Repeat::Off);
        q.replace(tracks(&["a/x/1"]), 0, None);
        for _ in 0..50 {
            let mut t = tracks(&["a/x/1", "a/x/2", "a/y/3"]);
            shuffle_to_play(&mut t, &q);
            assert_ne!(t[0].id, "a/x/1");
        }
    }

    #[test]
    fn a_big_library_shuffles_quickly() {
        // 最も遅い種類: すべての曲がそれぞれ固有の artist の曲 (または artist なし)。
        for artist in ["", "a"] {
            let songs: Vec<String> = (0..5000).map(|i| format!("{artist}{}/x/{i}", if artist.is_empty() { String::new() } else { i.to_string() })).collect();
            let songs: Vec<&str> = songs.iter().map(String::as_str).collect();
            let start = std::time::Instant::now();
            assert_eq!(repeats(&shuffled(&songs, &[], 1)), 0);
            // debug build で約 1 s。遅い CI runner 向けにそれよりはるかに余裕を持たせている。
            assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
        }
    }

    #[test]
    fn edge_cases() {
        assert!(shuffled(&[], &["a/x/0"], 1).is_empty());
        assert_eq!(shuffled(&["a/x/1"], &["a/x/0"], 1)[0].id, "a/x/1");
        // artist が 1 人: それでもすべての曲が含まれ、何らかの順序で並ぶ。
        let one: std::collections::HashSet<_> = (0..50).map(|s| shuffled(&["a/x/1", "a/x/2", "a/x/3"], &[], s)[0].id.clone()).collect();
        assert_eq!(one.len(), 3);
        // artist がない曲は repeat として数えられない。
        assert_eq!(repeats(&shuffled(&["/x/1", "/x/2", "/x/3", "a/y/1"], &[], 3)), 0);
    }

    /// 最初に書かれた merge: 各 item についてすべての group を調べる。大規模な library では遅いが、
    /// 明らかに正しい。
    fn merge_simple(groups: &[Vec<usize>], last: Option<(usize, usize)>, rng: &mut Rng) -> Vec<usize> {
        use std::collections::VecDeque;
        let mut queues: Vec<VecDeque<(f64, usize)>> = groups.iter().map(|g| dither(g, rng).into()).collect();
        let n = queues.iter().map(VecDeque::len).sum::<usize>();
        let ahead = |g| last.filter(|l| l.0 == g).map_or(0, |l| l.1);
        let most = queues.iter().enumerate().map(|(g, q)| (q.len() + ahead(g)).div_ceil(n - q.len() + 1)).max().unwrap_or(1).max(1);
        let earliest = |queues: &[VecDeque<(f64, usize)>], skip: Option<usize>| {
            let fronts = queues.iter().enumerate().filter(|&(g, _)| Some(g) != skip);
            fronts.filter_map(|(g, q)| Some((g, q.front()?.0))).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(g, _)| g)
        };
        let (mut order, mut last) = (Vec::with_capacity(n), last.map(|l| l.0));
        for left in (1..=n).rev() {
            let tight = queues.iter().position(|q| q.len() > most * (left - q.len()));
            let next = tight.or_else(|| earliest(&queues, last)).or_else(|| earliest(&queues, None));
            let Some((g, (_, i))) = next.and_then(|g| Some((g, queues[g].pop_front()?))) else {
                break;
            };
            order.push(i);
            last = Some(g);
        }
        order
    }

    #[test]
    fn the_quick_merge_gives_the_same_order_as_the_simple_one() {
        let mut make = Rng::new(5);
        for seed in 0..3000 {
            // 数個から数百個の group、サイズは任意、一部は空。前に run がある場合もある。
            let count = 1 + make.below(if seed % 10 == 0 { 300 } else { 12 });
            let mut next = 0;
            let groups: Vec<Vec<usize>> = (0..count)
                .map(|_| {
                    let big = make.below(4) == 0;
                    let len = make.below(if big { 40 } else { 5 });
                    next += len;
                    (next - len..next).collect()
                })
                .collect();
            let last = (make.below(2) == 0).then(|| (make.below(count), 1 + make.below(3)));
            let (quick, simple) = (merge(&groups, last, &mut Rng::new(seed)), merge_simple(&groups, last, &mut Rng::new(seed)));
            assert_eq!(quick, simple, "seed {seed}: {:?}", groups.iter().map(Vec::len).collect::<Vec<_>>());
        }
    }
}
