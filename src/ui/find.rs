//! リスト内の検索: リストの上にあるボックスで、一致する曲だけに絞り込み、
//! 並び替えの順序も扱います。行はリスト全体での番号を保持し、選択や
//! 削除に使われます。非表示に設定された explicit な曲もここで除外されます。

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use egui::{Rect, Sense, Ui, Vec2, pos2, vec2};

use super::widgets::{icon_at, named};
use super::{LibTab, Page};
use crate::model::{Card, Track};
use crate::theme::{self, icon};

/// これより短いリストは見渡すのが容易なため、ボックスは出しません。
const MIN_SONGS: usize = 12;
pub const BOX_W: f32 = 260.0;
const BOX_H: f32 = 38.0;
/// 並び替えを記憶するリストの数です。最も昔に並び替えたものから忘れられます。
const KEEP_SORTS: usize = 100;

/// リストの表示順序です。`Default` はリスト自体の順序で、プレイリストのもの、または
/// History、Liked songs、Downloads、Library のグリッドでは新しい順です。
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug, serde::Serialize, serde::Deserialize)]
pub enum Sort {
    #[default]
    Default,
    /// A から Z の順です。
    Title,
    /// Z から A の順です (Library のグリッド)。
    TitleDesc,
    Artist,
    Album,
    /// 短い順です。
    Duration,
    /// リスト自体の順序を逆にしたもので、新しい順の場所では古い順になります。
    Reversed,
}

/// 探している内容で、一度に1つのリストだけが対象です: 別のリストは空から始まります。並び替えは
/// 各リストごとのもので、記憶されます。
#[derive(Default)]
pub struct ListFind {
    page: Option<Page>,
    query: String,
    pub hide_explicit: bool,
    /// デフォルト以外の各リストの並び替えで、[`list_id`] ごとです。最近並び替えたものが先頭です。
    pub sorts: Vec<(String, Sort)>,
    /// すべてが揃うまで並び替えを保留するリストです。
    held: Option<Page>,
    /// 前回の答えです: 数千曲を毎 frame 探すと表示に影響します。
    memo: RefCell<Option<Memo>>,
    /// Library グリッドの前回の順序も同様です: その並び替え、そのカードとその順序です。
    card_memo: RefCell<Option<(Sort, ListKey, Vec<usize>)>>,
}

struct Memo {
    query: String,
    hide_explicit: bool,
    sort: Sort,
    list: ListKey,
    rows: Vec<usize>,
}

/// どの曲を、どの順序で: 保管場所、その数、その id です (その場で移動した行は
/// 最初の2つを保持し、行は番号で識別されます)。
type ListKey = (usize, usize, u64);

fn list_key(tracks: &[Track]) -> ListKey {
    let mut ids = DefaultHasher::new();
    for t in tracks {
        t.id.hash(&mut ids);
    }
    (tracks.as_ptr() as usize, tracks.len(), ids.finish())
}

impl ListFind {
    /// `page` に表示する `tracks` の行を、表示順で返します。絞り込みも並び替えも
    /// されていない場合は `None` です。
    pub fn rows(&self, page: &Page, tracks: &[Track]) -> Option<Vec<usize>> {
        let asked = if self.page.as_ref() == Some(page) { self.query.as_str() } else { "" };
        let sort = self.sort(page);
        if asked.trim().is_empty() && sort == Sort::Default && !(self.hide_explicit && tracks.iter().any(|t| t.explicit)) {
            return None;
        }
        let list = list_key(tracks);
        let mut memo = self.memo.borrow_mut();
        if let Some(m) = memo.as_ref().filter(|m| m.query == asked && m.hide_explicit == self.hide_explicit && m.sort == sort && m.list == list) {
            return Some(m.rows.clone());
        }
        let query = fold(asked);
        let words: Vec<&str> = query.split_whitespace().collect();
        let mut rows: Vec<usize> = tracks.iter().enumerate().filter(|(_, t)| !(self.hide_explicit && t.explicit) && matches(t, &words)).map(|(i, _)| i).collect();
        sort_rows(&mut rows, tracks, sort);
        *memo = Some(Memo { query: asked.to_owned(), hide_explicit: self.hide_explicit, sort, list, rows: rows.clone() });
        Some(rows)
    }

    /// `page` が並び替える順序での `tracks` すべてで、その Play ボタン用です。並び替え
    /// されていない場合は `None` です。
    pub fn sorted(&self, page: &Page, tracks: &[Track]) -> Option<Vec<usize>> {
        let sort = self.sort(page);
        (sort != Sort::Default).then(|| {
            let mut rows: Vec<usize> = (0..tracks.len()).collect();
            sort_rows(&mut rows, tracks, sort);
            rows
        })
    }

    /// `page` のリストで何かが探されているかどうかです。
    pub fn searching(&self, page: &Page) -> bool {
        self.page.as_ref() == Some(page) && !self.query.trim().is_empty()
    }

    /// `page` のリストが自前の順序とは別の順序で表示されているかどうかです。
    pub fn reordered(&self, page: &Page) -> bool {
        self.sort(page) != Sort::Default
    }

    /// `page` のリストがどのように並び替えられているかです。
    pub fn sort(&self, page: &Page) -> Sort {
        if self.held.as_ref() == Some(page) {
            return Sort::Default;
        }
        list_id(page).and_then(|id| self.sorts.iter().find(|(k, _)| *k == id)).map_or(Sort::Default, |(_, s)| *s)
    }

    /// `page` のリストを並び替え、次回のために記憶します。
    pub fn set_sort(&mut self, page: &Page, sort: Sort) {
        let Some(id) = list_id(page) else { return };
        self.sorts.retain(|(k, _)| *k != id);
        if sort != Sort::Default {
            self.sorts.insert(0, (id, sort));
            self.sorts.truncate(KEEP_SORTS);
        }
    }

    /// `held`: `page` のリストはまだ取得中なため、当面は自前の順序を保持します (そして
    /// 到着した順に再生されます)。
    pub fn hold(&mut self, page: &Page, held: bool) {
        if held {
            self.held = Some(page.clone());
        } else if self.held.as_ref() == Some(page) {
            self.held = None;
        }
    }

    /// `page` のリストが当面自前の順序で保持されているかどうかです。
    pub fn holding(&self, page: &Page) -> bool {
        self.held.as_ref() == Some(page)
    }

    /// `page` の Library グリッドを並び替えた順序で、`cards` へのインデックスとして返します。
    pub fn cards(&self, page: &Page, cards: &[Card]) -> Vec<usize> {
        let mut rows: Vec<usize> = (0..cards.len()).collect();
        let sort = self.sort(page);
        if !matches!(sort, Sort::Title | Sort::TitleDesc) {
            return rows;
        }
        let mut titles = DefaultHasher::new();
        for c in cards {
            c.title.hash(&mut titles);
        }
        let list = (cards.as_ptr() as usize, cards.len(), titles.finish());
        let mut memo = self.card_memo.borrow_mut();
        if let Some((_, _, rows)) = memo.as_ref().filter(|(s, l, _)| *s == sort && *l == list) {
            return rows.clone();
        }
        match sort {
            Sort::Title => rows.sort_by_cached_key(|&i| fold(&cards[i].title)),
            _ => rows.sort_by_cached_key(|&i| std::cmp::Reverse(fold(&cards[i].title))),
        }
        *memo = Some((sort, list, rows.clone()));
        rows
    }

    /// `tracks` のリスト用のボックスで、中に一致件数を含みます: 探している内容が
    /// 変わった場合は true です。
    pub fn show(&mut self, ui: &mut Ui, page: &Page, tracks: &[Track]) -> bool {
        let total = tracks.iter().filter(|t| !(self.hide_explicit && t.explicit)).count();
        if self.page.as_ref() != Some(page) {
            self.page = Some(page.clone());
            self.query.clear();
        }
        if total < MIN_SONGS && self.query.is_empty() {
            return false;
        }
        let w = ui.available_width().clamp(0.0, BOX_W);
        let (rect, field) = ui.allocate_exact_size(vec2(w, BOX_H), Sense::click());
        let field = field.on_hover_cursor(egui::CursorIcon::Text);
        ui.painter().rect_filled(rect, BOX_H / 2.0, theme::glass(0.09));
        icon_at(ui, pos2(rect.left() + 18.0, rect.center().y), icon::SEARCH, 15.0, theme::text_dim());
        let clearable = !self.query.is_empty();
        let end = rect.right() - if clearable { 36.0 } else { 12.0 };
        let count = self.searching(page).then(|| self.rows(page, tracks)).flatten().map(|s| ui.painter().layout_no_wrap(crate::tr!("ui-find-count", found = s.len(), total = total), theme::regular(12.5), theme::text_faint()));
        let show_count = count.as_ref().is_some_and(|g| end - (g.size().x + 8.0) >= rect.left() + 80.0);
        let count_w = if show_count { count.as_ref().map_or(0.0, |g| g.size().x + 8.0) } else { 0.0 };
        let inner = Rect::from_min_max(pos2(rect.left() + 34.0, rect.top() + 3.0), pos2((end - count_w).max(rect.left() + 48.0).min(end), rect.bottom() - 3.0));
        if show_count && let Some(g) = count {
            let at = pos2(end - g.size().x, rect.center().y - g.size().y / 2.0);
            ui.painter().galley(at, g, theme::text_faint());
        }
        // 子要素の中に置くことで、ボックスの後に来るもの (Sort ボタン) がその上に描かれません。
        let edit = ui.new_child(egui::UiBuilder::new().id_salt("find-field").max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center))).add(
            egui::TextEdit::singleline(&mut self.query)
                .hint_text(egui::RichText::new(crate::tr!("ui-find-list")).color(theme::text_faint()))
                .font(theme::regular(14.0))
                .frame(egui::Frame::NONE)
                .align(egui::Align2::LEFT_CENTER)
                .desired_width(inner.width()),
        );
        let mut changed = edit.changed();
        if clearable {
            let x = Rect::from_center_size(pos2(rect.right() - 19.0, rect.center().y), Vec2::splat(26.0));
            let resp = named(ui.interact(x, ui.scope_id().with("find-clear"), Sense::click()), crate::tr!("settings-clear")).on_hover_cursor(egui::CursorIcon::PointingHand);
            let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
            if h > 0.0 {
                ui.painter().circle_filled(x.center(), 13.0, theme::glass(0.10 * h));
            }
            icon_at(ui, x.center(), icon::X, 14.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
            if resp.clicked() {
                self.query.clear();
                changed = true;
                edit.request_focus();
            }
        }
        if field.clicked() || ui.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(egui::Key::F)) {
            edit.request_focus();
        }
        changed
    }
}

/// リストの並び替えを記憶する場所です: プレイリストはその id で (Liked Music は "LM")、
/// Library タブはその名前で識別します。アルバムはトラック順を保持し、並び替えされません。
fn list_id(page: &Page) -> Option<String> {
    let tab = match page {
        Page::Playlist(id) => return Some(id.clone()),
        Page::Library(LibTab::Songs) => super::LIKED_MUSIC,
        Page::Library(LibTab::Saved) => "library-songs",
        Page::Library(LibTab::History) => "history",
        Page::Library(LibTab::Uploads) => "uploads",
        Page::Library(LibTab::Downloads) => "downloads",
        Page::Library(LibTab::Playlists) => "playlists",
        Page::Library(LibTab::Albums) => "albums",
        Page::Library(LibTab::Podcasts) => "podcasts",
        _ => return None,
    };
    Some(tab.to_owned())
}

/// `tracks` の `rows` を `sort` の順序に並べます。各曲のキーは一度だけ作られ、同等の曲は
/// リスト自体の順序を保持します。アーティスト、アルバム、長さがない曲は最後になります。
fn sort_rows(rows: &mut [usize], tracks: &[Track], sort: Sort) {
    match sort {
        Sort::Default => {}
        Sort::Reversed => rows.reverse(),
        Sort::Duration => rows.sort_by_key(|&i| tracks[i].duration.unwrap_or(u32::MAX)),
        Sort::TitleDesc => rows.sort_by_cached_key(|&i| std::cmp::Reverse(fold(&tracks[i].title))),
        Sort::Title | Sort::Artist | Sort::Album => rows.sort_by_cached_key(|&i| {
            let t = &tracks[i];
            let by = match sort {
                Sort::Artist => t.artists.first().map(|a| fold(&a.name)),
                Sort::Album => t.album.as_ref().map(|a| fold(&a.name)),
                _ => None,
            };
            (sort != Sort::Title && by.is_none(), by, fold(&t.title))
        }),
    }
}

/// アクセントを取り除いた小文字で、"Été" が e の仲間に並びます。
fn fold(s: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    use unicode_normalization::char::is_combining_mark;
    s.nfd().filter(|c| !is_combining_mark(*c)).flat_map(char::to_lowercase).collect()
}

/// Shift クリックで選択される行です: 画面上の順序 (`shown`、それが `None` の場合は
/// リスト全体) で `from` から `to` までです。`from` が表示されていない場合は `to` だけです。
pub fn run(shown: Option<&[usize]>, from: usize, to: usize) -> Vec<usize> {
    let Some(s) = shown else { return (from.min(to)..=from.max(to)).collect() };
    match (s.iter().position(|&r| r == from), s.iter().position(|&r| r == to)) {
        (Some(a), Some(b)) => s[a.min(b)..=a.max(b)].to_vec(),
        _ => vec![to],
    }
}

/// `query` のすべての単語が `text` のどこかにあるかどうかで、大文字小文字とアクセントは問いません。空の
/// クエリはすべてに一致します。
pub(super) fn has_words(text: &str, query: &str) -> bool {
    let text = fold(text);
    fold(query).split_whitespace().all(|w| text.contains(w))
}

/// すべての単語 (折りたたみ済み) が曲のタイトル、アーティスト、アルバムのどこかにあるかどうかで、アクセントは問いません。
fn matches(t: &Track, words: &[&str]) -> bool {
    let title = fold(&t.title);
    let artists: Vec<String> = t.artists.iter().map(|a| fold(&a.name)).collect();
    let album = t.album.as_ref().map(|a| fold(&a.name));
    words.iter().all(|w| title.contains(w) || artists.iter().any(|a| a.contains(w)) || album.as_ref().is_some_and(|a| a.contains(w)))
}

#[cfg(test)]
mod tests {
    use super::{KEEP_SORTS, LibTab, ListFind, Page, Sort, Track, has_words, run};
    use crate::model::{Card, Link, Target};

    /// プレイリスト選択画面の検索です: 各単語が名前のどこかにあり、大文字小文字とアクセントは問いません。
    #[test]
    fn a_playlist_is_found_by_any_of_its_words() {
        assert!(has_words("Chill Évening Mix", ""));
        assert!(has_words("Chill Évening Mix", "mix evening"));
        assert!(has_words("Chill Évening Mix", "  CHILL  "));
        assert!(!has_words("Chill Évening Mix", "chill morning"));
    }

    fn link(name: &str) -> Link {
        Link { name: name.into(), id: None }
    }

    fn track(title: &str, artist: &str, album: &str) -> Track {
        Track { id: title.into(), title: title.into(), artists: vec![link(artist)], album: Some(link(album)), ..Default::default() }
    }

    fn songs() -> Vec<Track> {
        vec![track("Around the World", "Daft Punk", "Homework"), track("Levitating", "Dua Lipa", "Future Nostalgia"), track("One More Time", "Daft Punk", "Discovery"), track("ÉTÉ", "Angèle", "Brol")]
    }

    fn find(query: &str) -> Option<Vec<usize>> {
        let f = ListFind { page: Some(Page::Playlist("a".into())), query: query.into(), ..Default::default() };
        f.rows(&Page::Playlist("a".into()), &songs())
    }

    #[test]
    fn finds_by_title_artist_and_album() {
        assert_eq!(find("levitating"), Some(vec![1]));
        assert_eq!(find("daft"), Some(vec![0, 2]));
        assert_eq!(find("Discovery"), Some(vec![2]));
    }

    #[test]
    fn every_word_has_to_match_but_anywhere() {
        assert_eq!(find("punk time"), Some(vec![2]));
        assert_eq!(find("punk levitating"), Some(vec![]));
    }

    #[test]
    fn case_doesnt_matter_in_any_alphabet() {
        assert_eq!(find("été"), Some(vec![3]));
        assert_eq!(find("ANGÈLE"), Some(vec![3]));
    }

    #[test]
    fn nothing_typed_leaves_the_list_whole() {
        assert_eq!(find(""), None);
        assert_eq!(find("   "), None);
    }

    #[test]
    fn it_belongs_to_one_list() {
        let f = ListFind { page: Some(Page::Playlist("a".into())), query: "daft".into(), ..Default::default() };
        assert_eq!(f.rows(&Page::Playlist("b".into()), &songs()), None);
    }

    #[test]
    fn hidden_explicit_songs_are_left_out() {
        let mut tracks = songs();
        tracks[2].explicit = true;
        let page = Page::Playlist("a".into());
        let mut f = ListFind { page: Some(page.clone()), query: String::new(), hide_explicit: true, ..Default::default() };
        assert_eq!(f.rows(&page, &tracks), Some(vec![0, 1, 3]));
        f.query = "daft".into();
        assert_eq!(f.rows(&page, &tracks), Some(vec![0]));
        // 別のリストの検索は適用されませんが、非表示は適用されます。
        assert_eq!(f.rows(&Page::Playlist("b".into()), &tracks), Some(vec![0, 1, 3]));
        assert_eq!(f.rows(&page, &songs()[..2]), Some(vec![0]));
    }

    fn sorted(sort: Sort, query: &str, tracks: &[Track]) -> Option<Vec<usize>> {
        let page = Page::Playlist("a".into());
        let mut f = ListFind { page: Some(page.clone()), query: query.into(), ..Default::default() };
        f.set_sort(&page, sort);
        f.rows(&page, tracks)
    }

    #[test]
    fn sorts_by_title_artist_album_and_length() {
        let mut tracks = songs();
        for (t, secs) in tracks.iter_mut().zip([300, 200, 320, 180]) {
            t.duration = Some(secs);
        }
        // アクセントは数えません: "ÉTÉ" は e の仲間で、"Levitating" より前です。
        assert_eq!(sorted(Sort::Title, "", &tracks), Some(vec![0, 3, 1, 2]));
        assert_eq!(sorted(Sort::TitleDesc, "", &tracks), Some(vec![2, 1, 3, 0]));
        // 1人のアーティストの曲をタイトル順にします。
        assert_eq!(sorted(Sort::Artist, "", &tracks), Some(vec![3, 0, 2, 1]));
        assert_eq!(sorted(Sort::Album, "", &tracks), Some(vec![3, 2, 1, 0]));
        assert_eq!(sorted(Sort::Duration, "", &tracks), Some(vec![3, 1, 0, 2]));
        assert_eq!(sorted(Sort::Default, "", &tracks), None);
        assert_eq!(sorted(Sort::Reversed, "", &tracks), Some(vec![3, 2, 1, 0]));
        // 見つかった曲も逆順になります。
        assert_eq!(sorted(Sort::Reversed, "daft", &tracks), Some(vec![2, 0]));
        // 探している内容の中でも同様です。
        assert_eq!(sorted(Sort::Default, "ete", &tracks), Some(vec![3]));
    }

    #[test]
    fn songs_without_an_album_or_length_go_last() {
        let mut tracks = songs();
        tracks[3].album = None;
        assert_eq!(sorted(Sort::Album, "", &tracks), Some(vec![2, 1, 0, 3]));
        tracks[1].duration = Some(10);
        assert_eq!(sorted(Sort::Duration, "", &tracks), Some(vec![1, 0, 2, 3]));
    }

    #[test]
    fn found_songs_are_sorted_too() {
        assert_eq!(sorted(Sort::Title, "daft", &songs()), Some(vec![0, 2]));
        assert_eq!(sorted(Sort::TitleDesc, "daft", &songs()), Some(vec![2, 0]));
    }

    #[test]
    fn each_list_keeps_its_own_sort() {
        let (a, b) = (Page::Playlist("a".into()), Page::Library(LibTab::History));
        let mut f = ListFind::default();
        f.set_sort(&a, Sort::Title);
        f.set_sort(&b, Sort::Duration);
        assert_eq!((f.sort(&a), f.sort(&b)), (Sort::Title, Sort::Duration));
        // アルバムはトラック順を保持します。
        f.set_sort(&Page::Album("c".into()), Sort::Title);
        assert_eq!(f.sort(&Page::Album("c".into())), Sort::Default);
        // デフォルトに戻すと忘れられ、記憶されるのはこの数までです。
        f.set_sort(&a, Sort::Default);
        assert_eq!(f.sorts.len(), 1);
        for i in 0..KEEP_SORTS {
            f.set_sort(&Page::Playlist(i.to_string()), Sort::Album);
        }
        assert_eq!(f.sorts.len(), KEEP_SORTS);
        assert_eq!(f.sort(&b), Sort::Default);
    }

    #[test]
    fn a_list_coming_in_keeps_its_own_order() {
        let page = Page::Playlist("a".into());
        let mut f = ListFind::default();
        f.set_sort(&page, Sort::Title);
        f.hold(&page, true);
        assert_eq!(f.rows(&page, &songs()), None);
        assert!(!f.reordered(&page));
        f.hold(&page, false);
        assert_eq!(f.rows(&page, &songs()), Some(vec![0, 3, 1, 2]));
    }

    #[test]
    fn play_takes_the_whole_list_sorted() {
        let page = Page::Playlist("a".into());
        let mut f = ListFind { page: Some(page.clone()), query: "daft".into(), ..Default::default() };
        assert_eq!(f.sorted(&page, &songs()), None);
        f.set_sort(&page, Sort::TitleDesc);
        assert_eq!(f.sorted(&page, &songs()), Some(vec![2, 1, 3, 0]));
    }

    #[test]
    fn a_shift_click_picks_the_rows_between_on_screen() {
        // リスト自体の順序では、その間の番号です。
        assert_eq!(run(None, 4, 1), vec![1, 2, 3, 4]);
        // 並び替え時: 間の番号ではなく、表示されているとおりの間の行です。
        let shown = [5, 0, 3, 1, 4];
        assert_eq!(run(Some(&shown), 0, 4), vec![0, 3, 1, 4]);
        assert_eq!(run(Some(&shown), 1, 5), vec![5, 0, 3, 1]);
        // 表示されなくなった行からは、クリックした1つだけです。
        assert_eq!(run(Some(&shown), 2, 3), vec![3]);
    }

    fn card(title: &str) -> Card {
        Card { title: title.into(), subtitle: String::new(), thumbs: vec![], target: Target::Playlist(title.into()), round: false, links: vec![] }
    }

    #[test]
    fn library_grids_sort_and_follow_their_cards() {
        let page = Page::Library(LibTab::Playlists);
        let mut f = ListFind::default();
        let mut cards = vec![card("chill"), card("Été"), card("bangers")];
        assert_eq!(f.cards(&page, &cards), vec![0, 1, 2]);
        f.set_sort(&page, Sort::Title);
        assert_eq!(f.cards(&page, &cards), vec![2, 0, 1]);
        f.set_sort(&page, Sort::TitleDesc);
        assert_eq!(f.cards(&page, &cards), vec![1, 0, 2]);
        // 名前を変更したプレイリストが古い場所に残ることはありません。
        cards[1].title = "Aardvark".into();
        assert_eq!(f.cards(&page, &cards), vec![0, 2, 1]);
    }
}
