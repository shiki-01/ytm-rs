//! リーヤーの歌詞設定：better-lyrics アドオンに共通するものを使用します:
//! ソース順序 (いくつかはオフ)、曲ごとの選択、翻訳言語と
//! タイミングオフセット。また歌詞に従うスムーズなクロック。

use std::collections::HashMap;

use crate::lyrics::{Line, LyricsSet, Provider};
use crate::preset::{LyricStyle, Preset, Weight};

/// オフセットは歌詞クロックからの秒数：正数は歌詞が遅く表示されます.
pub struct Prefs {
    pub order: Vec<(Provider, bool)>,
    pub target: String,
    pub global_offset: f32,
    pub word_trim: f32,
    pub line_trim: f32,
    /// "videoId|source" → オフセット。
    pub song_offsets: HashMap<String, f32>,
    /// videoId → その曲用に選ばれた source。
    pub pins: HashMap<String, Provider>,
    /// 歌詞 text の size。theme 自体の size に対する倍率。
    pub text_scale: f32,
    /// theme の代わりに使う lines の weight。`None`: theme 自体のもの。
    pub weight: Option<Weight>,
    /// 翻訳と romanization の size。line に対するそれぞれ自体の倍率。
    pub deco_scale: f32,
    /// 歌詞が採用する lyrics look を持つ theme (その fonts、sweep、glow、blur、
    /// breaks)。app の残りは自体のものを保持する。`None`: 使用中の theme。
    pub look: Option<String>,
    /// theme / app の font の代わりに歌詞に使う font。`None`: theme/app の default。
    pub font: Option<String>,
    /// スマホの歌詞ドロワーの左右余白 (3段階)。既定は `DrawerPad::Narrow`。
    pub drawer_pad: DrawerPad,
    /// スマホの歌詞ドロワーの文字サイズ (px)。既定は 25。
    pub drawer_size: f32,
}

/// リーヤーテキストサイズの設定の範囲とステップ.
pub const TEXT_SCALE: (f32, f32, f32) = (0.6, 1.8, 0.1);
/// … の翻訳サイズ設定.
pub const DECO_SCALE: (f32, f32, f32) = (0.6, 2.0, 0.1);
/// スマホの歌詞ドロワーの文字サイズ (px) の範囲とステップ。既定は 25。
pub const DRAWER_SIZE: (f32, f32, f32) = (16.0, 34.0, 1.0);

/// スマホの歌詞ドロワーの左右余白 (3段階)。歌詞ドロワーでのみ使う。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DrawerPad {
    /// 新しい既定値。
    Narrow,
    Normal,
    Wide,
}

impl DrawerPad {
    pub const ALL: [Self; 3] = [Self::Narrow, Self::Normal, Self::Wide];

    pub fn key(self) -> &'static str {
        match self {
            Self::Narrow => "narrow",
            Self::Normal => "normal",
            Self::Wide => "wide",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    /// 左右それぞれの余白 (px)。
    pub fn px(self) -> f32 {
        match self {
            Self::Narrow => 24.0,
            Self::Normal => 36.0,
            Self::Wide => 52.0,
        }
    }
}

impl Prefs {
    pub fn load(get: &dyn Fn(&str) -> Option<String>) -> Self {
        // extension の `preferredProviderList` と同様に保存: keys は順序付き、"d_" = off。
        // 列挙されていない sources は、default の隣接要素の隣に merge される。
        let mut order: Vec<(Provider, bool)> = get("lyric_providers")
            .unwrap_or_default()
            .split(',')
            .filter_map(|k| {
                let (k, on) = match k.strip_prefix("d_") {
                    Some(k) => (k, false),
                    None => (k, true),
                };
                Provider::from_key(k).map(|p| (p, on))
            })
            .collect();
        for (di, p) in Provider::ALL.iter().enumerate() {
            if order.iter().any(|(q, _)| q == p) {
                continue;
            }
            // LyricSlide（自作の歌詞）は、優先順を保存済みの利用者でも先頭に入れる。
            if *p == Provider::LyricSlide {
                order.insert(0, (*p, true));
                continue;
            }
            let at = Provider::ALL[..di]
                .iter()
                .rev()
                .find_map(|prev| order.iter().position(|(q, _)| q == prev).map(|i| i + 1))
                .or_else(|| Provider::ALL[di + 1..].iter().find_map(|next| order.iter().position(|(q, _)| q == next)))
                .unwrap_or(order.len());
            order.insert(at, (*p, true));
        }
        let num = |k: &str| get(k).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        Self {
            order,
            target: get("lyric_lang").filter(|l| !l.is_empty()).unwrap_or_else(|| "en".into()),
            global_offset: num("lyric_offset"),
            word_trim: num("lyric_trim_word"),
            line_trim: num("lyric_trim_line"),
            text_scale: get("lyric_scale").and_then(|v| v.parse::<f32>().ok()).unwrap_or(1.0).clamp(TEXT_SCALE.0, TEXT_SCALE.1),
            weight: get("lyric_weight").and_then(|v| Weight::from_key(&v)),
            deco_scale: super::shell::load_factor(get("lyric_deco_scale"), DECO_SCALE),
            // その後削除された theme: 使用中のもの。
            look: get("lyric_look").filter(|id| crate::preset::all().iter().any(|p| p.id == *id)),
            font: get("lyric_font").map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            drawer_pad: get("lyric_drawer_pad").and_then(|v| DrawerPad::from_key(&v)).unwrap_or(DrawerPad::Narrow),
            drawer_size: get("lyric_drawer_size").and_then(|v| v.parse::<f32>().ok()).unwrap_or(25.0).clamp(DRAWER_SIZE.0, DRAWER_SIZE.1),
            song_offsets: get("lyric_song_offsets").and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default(),
            pins: get("lyric_pins")
                .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
                .map(|m| m.into_iter().filter_map(|(k, v)| Provider::from_key(&v).map(|p| (k, p))).collect())
                .unwrap_or_default(),
        }
    }

    pub fn save(&self, storage: &mut dyn eframe::Storage) {
        let order: Vec<String> = self.order.iter().map(|(p, on)| if *on { p.key().to_owned() } else { format!("d_{}", p.key()) }).collect();
        storage.set_string("lyric_providers", order.join(","));
        storage.set_string("lyric_lang", self.target.clone());
        storage.set_string("lyric_offset", format!("{:.1}", self.global_offset));
        storage.set_string("lyric_trim_word", format!("{:.1}", self.word_trim));
        storage.set_string("lyric_trim_line", format!("{:.1}", self.line_trim));
        storage.set_string("lyric_scale", format!("{:.2}", self.text_scale));
        storage.set_string("lyric_weight", self.weight.map_or("", Weight::key).to_owned());
        storage.set_string("lyric_deco_scale", format!("{:.2}", self.deco_scale));
        storage.set_string("lyric_look", self.look.clone().unwrap_or_default());
        storage.set_string("lyric_font", self.font.clone().unwrap_or_default());
        storage.set_string("lyric_drawer_pad", self.drawer_pad.key().to_owned());
        storage.set_string("lyric_drawer_size", format!("{:.0}", self.drawer_size));
        storage.set_string("lyric_song_offsets", serde_json::to_string(&self.song_offsets).unwrap_or_default());
        let pins: HashMap<&String, &str> = self.pins.iter().map(|(k, p)| (k, p.key())).collect();
        storage.set_string("lyric_pins", serde_json::to_string(&pins).unwrap_or_default());
    }

    /// lyrics look: 選ばれた theme のもの、なければ `theme` 自体のもの。
    pub fn style(&self, theme: &'static Preset) -> &'static LyricStyle {
        self.look.as_deref().map_or(&theme.lyrics, |id| &crate::preset::get(id).lyrics)
    }

    /// この曲の歌詞を持つ sources。listener の順序による (off にされたものは
    /// 除外される)。これは source counter が数える対象である。
    pub fn available(&self, set: &LyricsSet) -> Vec<Provider> {
        crate::lyrics::available(&self.order, set)
    }

    /// 表示する source: 曲の pick に歌詞がある場合はそれ、なければ
    /// listener の順序で歌詞を持つ最初のもの (`orderByPin`、失敗時は fall through)。
    pub fn choose(&self, video_id: &str, set: &LyricsSet) -> Option<Provider> {
        crate::lyrics::choose(&self.order, &self.pins, video_id, set)
    }

    /// 1曲について source を選ぶ (`pinForPick`: listener 自体の第一候補には pin は不要)。
    pub fn pick(&mut self, video_id: &str, set: &LyricsSet, p: Provider) {
        if self.available(set).first() == Some(&p) {
            self.pins.remove(video_id);
        } else {
            self.pins.insert(video_id.to_owned(), p);
        }
        self.share();
    }

    /// source の順序、picks、曲ごとの timing を downloads に渡し、その files の
    /// 歌詞はそれらに従う。曲自体の timing のみ: global offset と trims は
    /// この setup の playback (Bluetooth delay など) に適合し、歌詞自体には適合しない。
    pub fn share(&self) {
        crate::downloads::set_lyric_choice(self.order.clone(), self.pins.clone(), self.song_offsets.clone());
    }

    pub fn song_offset(&self, video_id: &str, source: Provider) -> f32 {
        self.song_offsets.get(&format!("{video_id}|{}", source.key())).copied().unwrap_or(0.0)
    }

    pub fn set_song_offset(&mut self, video_id: &str, source: Provider, v: f32) {
        let k = format!("{video_id}|{}", source.key());
        let v = (v * 10.0).round() / 10.0;
        if v == 0.0 {
            self.song_offsets.remove(&k);
        } else {
            self.song_offsets.insert(k, v);
        }
        self.share();
        crate::downloads::lyrics_retimed(video_id);
    }

    /// この曲と source について clock から差し引く秒数。extension と同様に
    /// (`globalLyricOffset + lyricOffset` と sync type ごとの trim)。
    pub fn offset(&self, video_id: &str, source: Provider, richsync: bool) -> f64 {
        (self.global_offset + self.song_offset(video_id, source) + if richsync { self.word_trim } else { self.line_trim }) as f64
    }
}

/// `findBestLanguageMatch`: listener の言語で歌詞に同梱された翻訳。
pub fn shipped_translation<'a>(l: &'a Line, target: &str) -> Option<&'a str> {
    let base = |s: &str| s.split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase();
    l.translations
        .iter()
        .find(|(lang, _)| lang.eq_ignore_ascii_case(target))
        .or_else(|| l.translations.iter().find(|(lang, _)| base(lang) == base(target)))
        .map(|(_, t)| t.as_str())
}

/// lyrics clock: 再生中に決して後退しないよう平滑化された audio position
/// (output device は audio を約40 ms の blocks で受け取るため、生の position は跳ぶ)。
#[derive(Default)]
pub struct Clock {
    shown: f64,
    wall: f64,
    playing: bool,
}

impl Clock {
    /// `speed`: 1秒ごとに曲がどれだけ進むか。
    pub fn tick(&mut self, pos: f64, playing: bool, now: f64, speed: f64) -> f64 {
        if !playing || !self.playing || self.wall == 0.0 {
            self.shown = pos;
        } else {
            let dt = (now - self.wall).max(0.0);
            let predicted = self.shown + dt * speed;
            let err = pos - predicted;
            if err.abs() > 0.25 {
                self.shown = pos;
            } else {
                // audio に向けて ease する。決して後退しない。
                self.shown = (predicted + err * (dt * 6.0).min(1.0)).max(self.shown);
            }
        }
        self.wall = now;
        self.playing = playing;
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// lyrics look は、別の theme のものが選ばれるまで theme に従い、既に存在しないものは
    /// 再び theme のものになる。
    #[test]
    fn the_lyrics_look_is_the_themes_unless_another_is_picked() {
        let theme = crate::preset::get("classic");
        let spicy = crate::preset::get("spicy-for-ytm");
        assert_eq!(spicy.id, "spicy-for-ytm");
        let p = Prefs::load(&|_| None);
        assert!(p.look.is_none() && std::ptr::eq(p.style(theme), &theme.lyrics));
        let p = Prefs::load(&|k| (k == "lyric_look").then(|| "spicy-for-ytm".to_owned()));
        assert!(std::ptr::eq(p.style(theme), &spicy.lyrics));
        let p = Prefs::load(&|k| (k == "lyric_look").then(|| "gone".to_owned()));
        assert!(p.look.is_none());
    }

    /// 未保存、または読み取り不能なものとして保存された場合、weight と翻訳 size は theme 自体のものになる。
    #[test]
    fn theme_overrides_default_to_the_theme() {
        let p = Prefs::load(&|_| None);
        assert!(p.weight.is_none() && p.deco_scale == 1.0);
        let get = |k: &str| match k {
            "lyric_weight" => Some("extra_bold".to_owned()),
            "lyric_deco_scale" => Some("1.40".to_owned()),
            _ => None,
        };
        let p = Prefs::load(&get);
        assert!(p.weight == Some(Weight::ExtraBold) && p.deco_scale == 1.4);
        let bad = |k: &str| (k != "lyric_providers").then(|| "NaN".to_owned());
        let p = Prefs::load(&bad);
        assert!(p.weight.is_none() && p.deco_scale == 1.0);
    }

    #[test]
    fn stored_order_merges_new_sources_and_keeps_disabled() {
        let get = |k: &str| (k == "lyric_providers").then(|| "lrclib-synced,d_bLyrics-richsynced".to_owned());
        let p = Prefs::load(&get);
        assert_eq!(p.order.len(), Provider::ALL.len());
        let i = |q: Provider| p.order.iter().position(|(x, _)| *x == q).unwrap();
        assert!(i(Provider::LrclibSynced) < i(Provider::BLyricsRich));
        assert!(!p.order[i(Provider::BLyricsRich)].1);
    }

    /// 保存済みの優先順を持つ利用者でも、LyricSlide は先頭に入る。
    #[test]
    fn lyricslide_goes_first_for_a_stored_order_too() {
        for stored in ["", "lrclib-synced,d_bLyrics-richsynced", "d_bLyrics-richsynced,unison-richsynced"] {
            let p = Prefs::load(&|k| (k == "lyric_providers").then(|| stored.to_owned()));
            assert_eq!(p.order[0], (Provider::LyricSlide, true), "{stored}");
            assert_eq!(p.order.len(), Provider::ALL.len());
        }
        // 一度保存された位置と、オフにしたことは守る。
        let p = Prefs::load(&|k| (k == "lyric_providers").then(|| "lrclib-synced,d_lyricslide".to_owned()));
        let at = p.order.iter().position(|(x, _)| *x == Provider::LyricSlide).unwrap();
        assert!(at > 0 && !p.order[at].1);
        assert_eq!(p.order.iter().filter(|(x, _)| *x == Provider::LyricSlide).count(), 1);
    }

    fn set(of: &[Provider]) -> LyricsSet {
        use crate::lyrics::{Lyrics, Sync};
        let line = Line { start: 1000, dur: 1000, text: "la".into(), ..Default::default() };
        LyricsSet { sources: of.iter().map(|p| Lyrics { lines: vec![line.clone()], sync: Sync::Line, provider: *p, language: None, songwriters: vec![], unison: None }).collect() }
    }

    #[test]
    fn falls_back_through_the_order() {
        let p = Prefs::load(&|_| None);
        // 最良の source が失敗した: 順序で次のものが表示される。
        let s = set(&[Provider::MusixmatchRich, Provider::LrclibSynced]);
        assert_eq!(p.choose("v", &s), Some(Provider::MusixmatchRich));
        // off にされた source は skip される。
        let mut p2 = Prefs::load(&|_| None);
        p2.order.iter_mut().find(|(x, _)| *x == Provider::MusixmatchRich).unwrap().1 = false;
        assert_eq!(p2.choose("v", &s), Some(Provider::LrclibSynced));
        // 何も歌われていない歌詞は数えない。
        let mut s2 = set(&[Provider::BLyricsRich, Provider::LrclibSynced]);
        s2.sources[0].lines[0].instrumental = true;
        assert_eq!(p.choose("v", &s2), Some(Provider::LrclibSynced));
        assert_eq!(p.choose("v", &LyricsSet::default()), None);
    }

    #[test]
    fn a_pick_wins_while_it_has_lyrics() {
        let mut p = Prefs::load(&|_| None);
        let s = set(&[Provider::BLyricsRich, Provider::LrclibSynced, Provider::MusixmatchSynced]);
        p.pick("v", &s, Provider::MusixmatchSynced);
        assert_eq!(p.choose("v", &s), Some(Provider::MusixmatchSynced));
        // 第一候補を再び選ぶ場合、pin は不要である。
        p.pick("v", &s, Provider::BLyricsRich);
        assert!(p.pins.is_empty());
        // 今回歌詞が失敗した pick は fall back する。
        p.pick("v", &s, Provider::MusixmatchSynced);
        let without = set(&[Provider::BLyricsRich, Provider::LrclibSynced]);
        assert_eq!(p.choose("v", &without), Some(Provider::BLyricsRich));
    }

    #[test]
    fn counter_counts_the_shown_source() {
        let mut p = Prefs::load(&|_| None);
        let s = set(&[Provider::BLyricsRich, Provider::PortatoRich, Provider::LrclibSynced]);
        let at = |p: &Prefs| {
            let a = p.available(&s);
            (a.iter().position(|x| Some(*x) == p.choose("v", &s)).unwrap() + 1, a.len())
        };
        assert_eq!(at(&p), (1, 3));
        p.pick("v", &s, Provider::PortatoRich);
        assert_eq!(at(&p), (2, 3));
        p.pick("v", &s, Provider::LrclibSynced);
        assert_eq!(at(&p), (3, 3));
    }

    #[test]
    fn clock_never_steps_back_while_playing() {
        let mut c = Clock::default();
        let a = c.tick(10.0, true, 100.0, 1.0);
        let b = c.tick(10.0, true, 100.016, 1.0);
        let d = c.tick(9.99, true, 100.032, 1.0);
        assert!(b >= a && d >= b);
        // seek では snap する。
        assert_eq!(c.tick(50.0, true, 100.05, 1.0), 50.0);
    }

    #[test]
    fn clock_keeps_up_when_sped_up() {
        let mut c = Clock::default();
        let dt = 1.0 / 60.0;
        let mut shown = 0.0;
        for i in 0..600 {
            let t = i as f64 * dt;
            shown = c.tick(10.0 + t * 2.0, true, 100.0 + t, 2.0);
        }
        let pos = 10.0 + 599.0 * dt * 2.0;
        assert!((pos - shown).abs() < 0.005, "{}", pos - shown);
    }
}
