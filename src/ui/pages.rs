//! ページ本体。広い window では、各ページは遷移時に fade しながらせり上がり、
//! 狭い window では、来た方向の端から全体が slide して入ります。これは
//! `edge_swipe::back` 自体の方向と一致します (`page()` を参照)。

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::atomic::Ordering;

use egui::{Align2, Color32, Rect, RichText, Sense, Ui, Vec2, pos2, vec2};

use super::arrive;
use super::widgets::{self, RowOpts, card, chip, h_scroll, named, paint_cover, pill, shelf_arrows, shelf_header, track_row};
use super::find::{ListFind, Sort};
use super::row_drag::{self, RowDrag};
use super::{Action, App, LibTab, Page, Selection};
use crate::backend::{PlaylistSort, SearchResults, SearchSection, compact};
use crate::model::{Card, ShelfKind, Target, Track};
use crate::theme::{self, icon};
use crate::ytm::Scope;

const CARD: f32 = 180.0;

pub fn page(app: &mut App, ui: &mut Ui, now: f64) {
    arrive::page(ui.ctx(), app.page_changed);
    let t = if theme::anim_off() { 1.0 } else { theme::ease_out(((now - app.page_changed) / theme::secs(0.32)) as f32) };
    if t < 1.0 {
        // fade-in は、他に frame を描画するものがなくても完了します。
        ui.ctx().request_repaint();
    }
    if app.narrow {
        // スマートフォンらしい感触です。新しいページは、来た方向の端から全体が
        // slide して入ります (深く進む場合は右から、戻る場合は左からで、これは
        // `edge_swipe::back` が読み取る端と同じです)。以下で説明する広い window の穏やかな
        // fade-and-rise とは異なります。ここでは fade は使いません。push/pop は dissolve ではなく clean な切り替えです。
        // 各 item 自体の小さな rise (`arrive::item`) も無効化されます。ページ全体が横に
        // 移動している上にこれがあると、plain な fade ではなく斜めに飛ぶように
        // 見えるためです。
        arrive::set_rise(ui.ctx(), false);
        let clip = ui.max_rect();
        let dx = clip.width() * (1.0 - t) * if app.page_back { -1.0 } else { 1.0 };
        if app.page == Page::Settings && super::shell::ios_ui() {
            // 設定ページの土台は左右の端まで届かせる。page 領域は
            // CentralPanel の frame 余白 (狭い幅では左 16 等) の内側から
            // 始まるため、`settings_page` が自領域だけを塗ると左右に
            // 通常の背景が帯状に残る。ここで page の縦範囲内に限って、
            // viewport の左右いっぱいを page の slide 量だけずらして
            // 同じ色で先に塗る (clip は viewport)。上方向は従来どおり
            // 塗らない: page の上端より上 (検索ヘッダー部分) には侵食しない。
            let full = ui.ctx().viewport_rect();
            let bg = egui::Rect::from_min_max(pos2(full.left() + dx, clip.top()), pos2(full.right() + dx, clip.bottom()));
            let frame = super::notes::surface();
            let [r, g, b, _] = frame.fill.to_srgba_unmultiplied();
            egui::Painter::new(ui.ctx().clone(), ui.layer_id(), full).rect_filled(bg, 0.0, Color32::from_rgb(r, g, b));
        }
        let mut slide = ui.new_child(egui::UiBuilder::new().max_rect(clip.translate(vec2(dx, 0.0))));
        slide.set_clip_rect(clip);
        page_body(app, &mut slide, now, t);
        return;
    }
    arrive::set_rise(ui.ctx(), true);
    let rise = app.look().app.page_rise_px * (1.0 - t);
    if rise > 0.0 {
        ui.add_space(rise);
    }
    ui.set_opacity(0.15 + 0.85 * t);
    page_body(app, ui, now, t);
}

fn page_body(app: &mut App, ui: &mut Ui, now: f64, t: f32) {
    let page = app.page.clone();
    let insets = app.page_insets;
    if page == Page::Settings {
        // 設定はページ全体を使う専用レイアウトで、本体側に自前の scroll area
        // があるため、page 用の scroll area には入れない。
        settings_page(app, ui);
        app.page_scrolled = 0.0;
        return;
    }
    if page == Page::Home && app.look().app.scrollbar_home_hidden {
        let bar = &mut ui.spacing_mut().scroll;
        (bar.dormant_handle_opacity, bar.active_handle_opacity, bar.interact_handle_opacity) = (0.0, 0.0, 0.0);
    }
    // 各ページ (各 album、各 search) は独自の scroll 位置を保持します。
    // search の Show all も同様で、閉じると結果があった場所に戻ります。
    let mut area = egui::ScrollArea::vertical().id_salt(("page", &page, app.search_all_shown())).auto_shrink(false);
    // window の右端です。window の resize が行われる場所から離します。
    ui.spacing_mut().scroll.bar_outer_margin += super::titlebar::edge_inset();
    // 開発用 hook です。YTM_SCROLL=<px> でページの scroll を固定し、下部 section の screenshot 用に使います。
    if let Some(y) = super::dev_var("YTM_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        area = area.vertical_scroll_offset(y);
    }
    // 狭い window 自体の遷移は横方向の slide (`page`) です。この小さな
    // 追加の settle は、広い window の fade-and-rise に重ねると、そうしない場合に
    // 下で上方向の動きとして見えてしまうためです。
    let settle = if app.narrow { 0.0 } else { 18.0 * (1.0 - t) };
    let out = area.show(ui, |ui| {
        ui.set_max_width((ui.available_width() - 20.0).max(0.0));
        ui.add_space(settle + insets[0]);
        match &page {
            Page::Home => home(app, ui, now),
            Page::Explore => explore(app, ui, now),
            Page::Mood(p) => mood(app, ui, p, now),
            Page::Search(q) => search(app, ui, q, now),
            Page::Album(id) | Page::Playlist(id) => collection(app, ui, id, now),
            Page::Artist(id) => artist(app, ui, id, now),
            Page::Library(tab) => library(app, ui, *tab, now),
            Page::Settings => {}
            Page::Transfer => super::transfer::page(app, ui, now),
            Page::Jam => super::jam::page(app, ui),
        }
        ui.add_space(40.0 + insets[1]);
    });
    app.page_scrolled = out.state.clamped_offset().y;
    selection_bar(app, ui.ctx(), &page, out.inner_rect);
    // home の infinite scroll です。下部に近づいたら次の shelf 群を取得します。
    if page == Page::Home {
        let remaining = out.content_size.y - (out.state.clamped_offset().y + out.inner_rect.height());
        if let Some(h) = &mut app.home {
            // 取得に失敗しても何も報告されません (quiet な request です)。後で retry できるようにします。
            if h.loading_more.is_some_and(|t| now - t > 20.0) {
                h.loading_more = None;
            }
            if remaining < 700.0 && h.loading_more.is_none()
                && let Some(token) = h.continuation.clone()
            {
                h.loading_more = Some(now);
                app.backend.request(crate::backend::Req::HomeMore(token));
            }
        }
    }
}

/// すべての song row が app から必要とするもの。frame ごとに1回集めます。
pub(super) struct Rows {
    current: widgets::PlayingSong,
    playing: bool,
    accent: Color32,
    now: f64,
    hide_explicit: bool,
}

impl Rows {
    pub(super) fn new(app: &App, now: f64) -> Self {
        Self {
            current: app.playing_song(),
            playing: app.audio.status.playing.load(Ordering::Relaxed),
            accent: app.accent_color(),
            now,
            hide_explicit: app.hide_explicit,
        }
    }

    /// `t` が一覧に表示されるかどうかです。非表示対象の間は explicit な song ではありません。
    pub(super) fn shows(&self, t: &Track) -> bool {
        !(self.hide_explicit && t.explicit)
    }

    pub(super) fn opts(&self, liked: &HashSet<String>, t: &Track, number: Option<usize>, show_album: bool) -> RowOpts {
        RowOpts {
            number,
            show_album,
            plays_col: t.plays.is_some(),
            current: self.current.is(&t.id),
            playing: self.playing,
            accent: self.accent,
            time: self.now,
            liked: liked.contains(&t.id),
            added: None,
            pick: false,
            selected: None,
            remove: None,
            queue_remove: None,
        }
    }
}

/// ページの data がまだ届いていない場合です。読み込み中は shimmer する placeholder を表示し、
/// request が失敗した場合は retry を表示します。
fn placeholder(app: &mut App, ui: &mut Ui, now: f64, rows: usize, card: f32) {
    if app.load_failed {
        // offline の場合です。静かに再度問い合わせ、長引くほど間隔を広げます。到達できれば読み込みます (#366)。
        if app.offline {
            let mut next = *app.online_check.get_or_insert(now + app.online_wait);
            if now >= next {
                app.online_wait = (app.online_wait * 2.0).min(super::ONLINE_WAIT_MOST);
                next = now + app.online_wait;
                app.online_check = Some(next);
                app.backend.request(crate::backend::Req::Reachable);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64((next - now).max(0.1)));
        }
        ui.add_space(40.0);
        let why = if app.offline { super::offline_text(false) } else { crate::tr!("nav-load-failed") };
        ui.add(egui::Label::new(RichText::new(why).color(theme::text_dim())).wrap());
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if pill(ui, crate::tr!("ui-try-again"), None, false).clicked() {
                app.refresh();
            }
            if app.offline {
                ui.add_space(8.0);
                if pill(ui, LibTab::Downloads.label(), Some(icon::DOWNLOAD), false).clicked() {
                    app.go(Page::Library(LibTab::Downloads));
                }
            }
        });
    } else {
        widgets::skeleton(ui, now, rows, card);
    }
}

/// ページの main の Play button です。このページの album / playlist / artist が
/// 再生中の場合は Pause を表示し、既に読み込み済みの場合は再開ではなく toggle します。
fn play_pill(ui: &mut Ui, acts: &mut Vec<Action>, target: &Target, tracks: &[Track], find: &ListFind, page: &Page) {
    let active = widgets::active_state(ui, target);
    let (label, glyph) = if active == Some(true) { (crate::tr!("ui-pause"), icon::PAUSE) } else { (crate::tr!("ui-play"), icon::PLAY) };
    // button の下に配置します。button が自身の位置を示した後に置きます。
    let shadow_at = ui.painter().add(egui::Shape::Noop);
    let resp = pill(ui, label, Some(glyph), true);
    if let Some([y, blur, a]) = crate::preset::active().app.header_play_shadow {
        let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
        let s = egui::epaint::Shadow { offset: [0, y as i8], blur: blur as u8, spread: 0, color: theme::with_alpha(accent, a) };
        ui.painter().set(shadow_at, s.as_shape(resp.rect, egui::CornerRadius::same((resp.rect.height() / 2.0) as u8)));
    }
    if resp.clicked() {
        if active.is_some() {
            acts.push(Action::TogglePlay);
        } else if !tracks.is_empty() {
            acts.push(play_all(find, page, tracks));
        }
    }
}

/// list の Play button です。`page` 上で sort された順序で、先頭からすべて再生します。
fn play_all(find: &ListFind, page: &Page, tracks: &[Track]) -> Action {
    match find.sorted(page, tracks) {
        Some(order) => Action::PlayFound(order.iter().map(|&i| tracks[i].clone()).collect(), 0),
        None => Action::Play(tracks.to_vec(), 0),
    }
}

fn card_row(ui: &mut Ui, id: &str, title: &str, cards: &[Card], acts: &mut Vec<Action>) {
    if cards.is_empty() {
        return;
    }
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, None, None, Some(shelf_arrows(ui, id, false))));
    let nudge = r as i32 - l as i32;
    h_scroll(ui, id, nudge, cards.len(), CARD, 18.0, false, |ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (i, c) in cards.iter().enumerate() {
            arrive::item(ui, g, 1 + i, 16.0, |ui| card(ui, c, CARD, false, None, acts));
        }
    });
}

/// column に `rows` 行ずつ配置された song 群で、横に scroll します (Quick picks)。
/// song を click するとその radio が開始します。矢印が末尾に到達したかどうかを返します。そこでは
/// `more` を取り込む場合があります。
#[allow(clippy::too_many_arguments)]
fn song_grid(ui: &mut Ui, rows_ctx: &Rows, liked: &HashSet<String>, acts: &mut Vec<Action>, id: &str, title: &str, strap: Option<&str>, tracks: &[Track], rows: usize, more: bool) -> bool {
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, strap, None, Some(shelf_arrows(ui, id, more))));
    let nudge = r as i32 - l as i32;
    let col_w = (ui.available_width() / 2.6).clamp(300.0, 420.0);
    let tracks: Vec<&Track> = tracks.iter().filter(|t| rows_ctx.shows(t)).collect();
    let mut picked = None;
    let (_, reached_end) = h_scroll(ui, id, nudge, tracks.len().div_ceil(rows.max(1)), col_w, 16.0, true, |ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        for (c, col) in tracks.chunks(rows.max(1)).enumerate() {
            ui.allocate_ui(vec2(col_w, rows as f32 * 60.0), |ui| {
                ui.set_width(col_w);
                ui.vertical(|ui| {
                    for (i, t) in col.iter().enumerate() {
                        let o = rows_ctx.opts(liked, t, None, false);
                        if arrive::item(ui, g, 1 + c + i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                            picked = Some(c * rows + i);
                        }
                    }
                });
            });
        }
    });
    if let Some(i) = picked {
        acts.push(Action::Radio(Track::clone(tracks[i])));
    }
    reached_end
}

/// song list の置き場所です。その選択が属するページと、自身の
/// playlist かどうか (song を取り除けるかどうか) です。
struct ListCtx<'a> {
    sel: &'a mut Selection,
    find: &'a ListFind,
    drag: &'a mut Option<RowDrag>,
    /// row を drag して別の順序にできます。
    movable: bool,
    page: &'a Page,
    own: bool,
}

/// 長い song list です。画面上の row のみを構築します。1つを click するとそこから `tracks` を再生するか、
/// 選択中はそれを選択します。Ctrl-click で1曲、Shift-click で連続した範囲を選択します。
#[allow(clippy::too_many_arguments)]
fn list(ui: &mut Ui, rows: &Rows, liked: &HashSet<String>, tracks: &[Track], show_album: bool, number: impl Fn(usize, &Track) -> Option<usize>, cx: ListCtx, acts: &mut Vec<Action>) {
    let ListCtx { sel, find, drag, movable, page, own } = cx;
    let shown = find.rows(page, tracks);
    let selecting = sel.on(page);
    let mods = ui.input(|i| i.modifiers);
    let plays_col = tracks.iter().any(|t| t.plays.is_some());
    // 順序を変更できるのは、独自の順序を持つ list 全体のみです。非表示の explicit な song は
    // 別として、row は表示中のものの間で drag され、その後 list 全体の中で数え直されます。
    let reordered = find.reordered(page);
    let movable = movable && !selecting && !find.searching(page) && !reordered;
    let n = shown.as_ref().map_or(tracks.len(), Vec::len);
    // drag 中に表示中の row が変わると (find に入力されるなど) 別の list になります。drag は終了します。
    let (drag_list, top) = (egui::Id::unique(("list", page)).with(&shown), ui.cursor().top());
    let g = arrive::group(ui, ("list", page));
    widgets::visible_rows(ui, n, |ui, k| {
        let i = shown.as_ref().map_or(k, |s| s[k]);
        let t = &tracks[i];
        // song と場所の両方を key とします。順序がその下で変わると、song の開いた menu は
        // 別の song のものになるのではなく閉じます。
        ui.push_id(&t.id, |ui| {
            // どの song も sidebar の playlist へ drag できます。
            row_drag::grip(ui, drag, drag_list, k, t);
            let o = RowOpts {
                selected: selecting.then(|| sel.rows.contains(&i)),
                remove: own.then_some(i),
                plays_col,
                ..rows.opts(liked, t, number(i, t), show_album)
            };
            if arrive::item(ui, g, k, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                if selecting || mods.command || mods.shift {
                    // 連続した選択は、表示中の row を画面上の順序で選んだものです。
                    sel.pick(page, i, mods.shift, shown.as_deref());
                } else if let Some(s) = shown.as_ref().filter(|_| reordered || find.searching(page)) {
                    // 表示中のものが、その順序で再生されます。(非表示の explicit な song のみの場合、queue は
                    // それらを除外します。)
                    acts.push(Action::PlayFound(s.iter().map(|&r| tracks[r].clone()).collect(), k));
                } else {
                    acts.push(Action::Play(tracks.to_vec(), i));
                }
            }
        });
    });
    if !movable {
        row_drag::carry(ui, drag, drag_list);
    } else if let Some(d) = row_drag::feedback(ui, drag, drag_list, row_drag::Rows { top, first: 0, lowest: 0, end: n, accent: rows.accent, spaced: None }) {
        // 表示中の最後の row を過ぎた位置が、list 全体 の末尾です。
        let whole = |r: usize| shown.as_ref().map_or(r, |s| s.get(r).copied().unwrap_or(tracks.len()));
        acts.push(Action::PlaylistMove { from: whole(d.from), gap: whole(d.gap), id: d.id });
    }
}

/// Sort button と、ページの song list を絞り込む box です。button の row の
/// 右端に配置します。
fn find_box_right(ui: &mut Ui, find: &mut ListFind, sel: &mut Selection, page: &Page, tracks: &[Track]) {
    find_tools(ui, find, sel, page, tracks, &[], false, false, &mut Vec::new(), true);
}

/// Sort button の次に find box です。`right` は row の右端に配置します。自身の
/// playlist (`saved` にその順序があります) は YouTube Music の Sort を使い、それ以外は app 独自のものを使います。
/// `busy` は当面 sort できない場合、`sorting` はその sort が進行中の場合です。
#[allow(clippy::too_many_arguments)]
fn find_tools(ui: &mut Ui, find: &mut ListFind, sel: &mut Selection, page: &Page, tracks: &[Track], saved: &[PlaylistSort], busy: bool, sorting: bool, acts: &mut Vec<Action>, right: bool) {
    let avail = ui.available_width();
    if right && avail >= super::find::BOX_W + SORT_W + 16.0 {
        // 独自の高さを持つ row です。広い button row の右端に配置します。
        ui.allocate_ui_with_layout(vec2(avail, 38.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            find_field(ui, find, sel, page, tracks);
            match page {
                Page::Playlist(id) if !saved.is_empty() => saved_sort_pill(ui, find, page, id, saved, busy, sorting, acts),
                _ => sort_pill(ui, find, page),
            }
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            match page {
                Page::Playlist(id) if !saved.is_empty() => saved_sort_pill(ui, find, page, id, saved, busy, sorting, acts),
                _ => sort_pill(ui, find, page),
            }
            if ui.available_width() < 140.0 {
                ui.end_row();
            }
            find_field(ui, find, sel, page, tracks);
        });
    }
}

/// 検索対象が変わると、見えなくなった選択は残りません。
fn find_field(ui: &mut Ui, find: &mut ListFind, sel: &mut Selection, page: &Page, tracks: &[Track]) {
    if find.show(ui, page, tracks) && sel.page.as_ref() == Some(page) {
        sel.rows.clear();
        sel.anchor = None;
    }
}

/// [`sort_pill`] が占める幅です。最も広い場合の値です。
const SORT_W: f32 = 175.0;

/// `page` の list を表示できる順序です。独自の順序が先頭です。album の場合は None で、
/// track の順序を保持します。
fn sort_options(page: &Page) -> Vec<(Sort, &'static str)> {
    // 新しいものが先に来る list は反転できます。見るためだけに YouTube Music 独自の sort を読み込むことは
    // できません。最初の100曲を過ぎると、その page は sort されていない状態で返るためです。(自身の
    // playlist は代わりにその menu を使い、順序を保存します。`saved_sort_pill` を参照してください。)
    let (own, newest_first) = match page {
        Page::Playlist(id) if id == super::LIKED_MUSIC => (crate::tr!("ui-recently-liked"), true),
        Page::Playlist(_) => (crate::tr!("ui-custom-order"), false),
        Page::Library(LibTab::Songs) => (crate::tr!("ui-recently-liked"), true),
        Page::Library(LibTab::Saved) => (crate::tr!("ui-recently-added"), true),
        Page::Library(LibTab::History) => (crate::tr!("ui-recently-played"), true),
        Page::Library(LibTab::Uploads) => (crate::tr!("ui-recently-added"), true),
        Page::Library(LibTab::Downloads) => (crate::tr!("ui-newest-first"), true),
        Page::Library(LibTab::Playlists | LibTab::Albums | LibTab::Artists | LibTab::Podcasts) => return vec![(Sort::Default, crate::tr!("ui-recent")), (Sort::Title, "A–Z"), (Sort::TitleDesc, "Z–A")],
        _ => return Vec::new(),
    };
    let mut options = vec![(Sort::Default, own)];
    if newest_first {
        options.push((Sort::Reversed, crate::tr!("ui-oldest-first")));
    }
    options.extend([(Sort::Title, crate::tr!("ui-title")), (Sort::Artist, crate::tr!("ui-artist")), (Sort::Album, crate::tr!("ui-album")), (Sort::Duration, crate::tr!("ui-duration"))]);
    options
}

/// list の Sort button です。その順序は menu 内にあります。list がまだ届いている間は表示されません。
fn sort_pill(ui: &mut Ui, find: &mut ListFind, page: &Page) {
    let options = sort_options(page);
    if options.is_empty() || find.holding(page) {
        return;
    }
    let now = find.sort(page);
    let label = match options.iter().find(|(s, _)| *s == now && now != Sort::Default) {
        Some((_, name)) => tr!("ui-sort-by", name = *name),
        None => crate::tr!("ui-sort").to_owned(),
    };
    let resp = pill(ui, &label, None, false);
    widgets::menu_popup(&resp).show(|ui| {
        widgets::menu_body(ui, 190.0);
        for (s, name) in options {
            if widgets::menu_choice(ui, name, s == now) {
                find.set_sort(page, s);
            }
        }
    });
}

/// 自身の playlist の Sort button です。YouTube Music の順序で、そこでのように playlist に保存され、
/// その後新しい順序で再読み込みされます。list がまだ届いている間は表示されません。
#[allow(clippy::too_many_arguments)]
fn saved_sort_pill(ui: &mut Ui, find: &mut ListFind, page: &Page, id: &str, saved: &[PlaylistSort], busy: bool, sorting: bool, acts: &mut Vec<Action>) {
    if find.holding(page) {
        return;
    }
    // ここで選んだ順序で届きます。その上に app 独自の sort は重ねません。
    if find.sort(page) != Sort::Default {
        find.set_sort(page, Sort::Default);
    }
    // 一度に1つの sort です。check されたものは、playlist が再読み込みされるまで古い状態です。
    let label = match saved.iter().find(|s| s.on && !s.manual) {
        _ if sorting => crate::tr!("ui-sorting").to_owned(),
        Some(s) => tr!("ui-sort-by", name = s.name.as_str()),
        None => crate::tr!("ui-sort").to_owned(),
    };
    let resp = ui.add_enabled_ui(!busy, |ui| pill(ui, &label, None, false)).inner;
    widgets::menu_popup(&resp).show(|ui| {
        widgets::menu_body(ui, 190.0);
        for s in saved {
            if widgets::menu_choice(ui, &s.name, s.on) && !s.on {
                acts.push(Action::SortPlaylist(id.to_owned(), s.actions.clone()));
            }
        }
    });
}

/// list ページの "Select" button です。選択 mode の on/off を切り替えます。
fn select_pill(ui: &mut Ui, sel: &mut Selection, page: &Page) {
    let on = sel.on(page);
    if pill(ui, if on { crate::tr!("ui-done") } else { crate::tr!("ui-select") }, Some(icon::LIST_CHECKS), false).clicked() {
        if on { sel.clear() } else { sel.start(page) }
    }
}

/// ページが一覧表示する song 群と、それが自身の playlist のものかどうかです。
fn selectable<'a>(app: &'a App, page: &Page) -> Option<(&'a [Track], bool)> {
    match page {
        Page::Album(id) | Page::Playlist(id) => {
            app.opened(id).map(|o| &o.c).map(|c| (c.tracks.as_slice(), app.logged_in && c.owned && !c.is_album))
        }
        Page::Library(LibTab::Songs) => app.opened(super::LIKED_MUSIC).map(|o| (o.c.tracks.as_slice(), false)),
        Page::Library(LibTab::Saved) => app.opened(super::LIBRARY_SONGS).map(|o| (o.c.tracks.as_slice(), false)),
        Page::Library(LibTab::History) => app.history.as_deref().map(|h| (h, false)),
        Page::Library(LibTab::Uploads) => app.uploads.as_deref().map(|u| (u, false)),
        Page::Library(LibTab::Downloads) => app.downloads.as_deref().map(|d| (d, false)),
        _ => None,
    }
}

/// 選択中は、ページ下部に浮かぶ bar で、選択したものに対する操作を示します。
fn selection_bar(app: &mut App, ctx: &egui::Context, page: &Page, area: Rect) {
    if !app.selection.on(page) {
        return;
    }
    let Some((tracks, own)) = selectable(app, page) else { return };
    // find で list が絞り込まれている場合、"all" は表示中のものです。
    let shown = app.find.rows(page, tracks);
    let n = shown.as_ref().map_or(tracks.len(), Vec::len);
    // 画面上の順序です。
    let picked: Vec<Track> = match &shown {
        Some(s) => s.iter().filter(|i| app.selection.rows.contains(i)).map(|&i| tracks[i].clone()).collect(),
        None => app.selection.rows.iter().filter_map(|&i| tracks.get(i).cloned()).collect(),
    };
    let all = !picked.is_empty() && picked.len() == n;
    let all_liked = !picked.is_empty() && picked.iter().all(|t| app.liked.contains(&t.id));
    let unlike_target = all_liked.then(|| egui::Id::unique((page, picked.iter().map(|track| (&track.id, &track.stands_for)).collect::<Vec<_>>())));
    // 余裕がある場合は label 付き button、window が狭い場合は tooltip 付き icon です。
    let wide = area.width() > 820.0;
    let button = |ui: &mut Ui, label: &str, glyph: char, primary: bool| {
        if wide { pill(ui, label, Some(glyph), primary) } else { widgets::icon_button(ui, glyph, 18.0, label, false) }
    };
    let mut acts = Vec::new();
    let mut toggle_all = false;
    let mut done = ctx.input(|i| i.key_pressed(egui::Key::Escape));
    egui::Area::new(egui::Id::unique("selection-bar"))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_BOTTOM)
        // 浮かぶ player bar の上にページが潜る、その上方に配置します。
        .fixed_pos(pos2(area.center().x, area.bottom() - 18.0 - app.page_insets[1]))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(theme::menu_fill_solid())
                .corner_radius(ui.visuals().menu_corner_radius)
                .inner_margin(egui::Margin { left: 20, right: 10, top: 8, bottom: 8 })
                .shadow(egui::epaint::Shadow { offset: [0, 8], blur: 24, spread: 0, color: theme::shade(0.45) })
                .show(ui, |ui| {
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let count = if picked.is_empty() { crate::tr!("ui-select-songs").to_owned() } else { tr!("ui-selected-count", count = picked.len()) };
                        ui.label(RichText::new(count).font(theme::semibold(14.0)).color(theme::text()));
                        ui.add_space(10.0);
                        if !picked.is_empty() {
                            if button(ui, crate::tr!("ui-add-playlist"), icon::LIST_PLUS, true).clicked() {
                                acts.push(Action::AddToPlaylist(picked.clone()));
                            }
                            if own && button(ui, crate::tr!("ui-remove-playlist"), icon::LIST_MINUS, false).clicked() {
                                acts.push(Action::RemoveFromPlaylist(app.selection.rows.iter().copied().collect()));
                            }
                            let rate = match unlike_target {
                                Some(target) => widgets::unlike_pill(ui, crate::tr!("ui-unlike"), wide, target),
                                None => button(ui, crate::tr!("ui-like"), icon::HEART, false).clicked(),
                            };
                            if rate {
                                acts.push(Action::LikeMany(picked.clone(), !all_liked));
                            }
                            if button(ui, crate::tr!("ui-add-queue"), icon::LIST_MUSIC, false).clicked() {
                                acts.extend(picked.iter().cloned().map(Action::Enqueue));
                            }
                            if !matches!(page, Page::Library(LibTab::Downloads)) && button(ui, crate::tr!("settings-download"), icon::DOWNLOAD, false).clicked() {
                                acts.push(Action::DownloadMany(None, String::new(), Some(picked.clone())));
                            }
                        }
                        toggle_all = button(ui, if all { crate::tr!("ui-select-none") } else { crate::tr!("ui-select-all") }, icon::LIST_CHECKS, false).clicked();
                        done |= widgets::icon_button(ui, icon::X, 18.0, crate::tr!("ui-done-selecting"), false).clicked();
                    });
                });
        });
    if toggle_all {
        let page = page.clone();
        app.selection.start(&page);
        if !all {
            app.selection.rows = shown.map_or_else(|| (0..n).collect(), |s| s.into_iter().collect());
        }
    }
    if done || !acts.is_empty() {
        app.selection.clear();
    }
    app.actions.extend(acts);
}

// ------------------------------------------------------------------ ホーム

fn home(app: &mut App, ui: &mut Ui, now: f64) {
    if let Some(h) = &app.home
        && !h.chips.is_empty()
    {
        ui.add_space(6.0);
        let g = arrive::group(ui, "home-chips");
        let row = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
            for (i, c) in h.chips.iter().enumerate() {
                if arrive::item(ui, g, i, 6.0, |ui| chip(ui, browse_label(&c.title), c.selected)).clicked() {
                    let params = if c.selected { None } else { c.params.clone() };
                    app.actions.push(Action::HomeChip(params));
                }
            }
        };
        if app.narrow {
            // スマートフォンでこれらを2行目に折り返すと、それだけで画面の大部分を占めていました。
            // filter pill の row であり、section 全体ではないためです。すぐ下の shelf と同様に、単一の
            // scroll する row にすることで、代わりに幅を使います。
            widgets::h_free_scroll(ui, "home-chips", |ui| ui.horizontal(row));
        } else {
            ui.horizontal_wrapped(row);
        }
    }
    // refresh では現在の feed を表示し続けます。skeleton は空の場合のみです。
    if app.home.as_ref().is_none_or(|h| app.home_loading && h.shelves.is_empty()) {
        placeholder(app, ui, now, 3, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let Some(h) = &app.home else { return };
    if h.shelves.is_empty() {
        ui.add_space(40.0);
        ui.label(RichText::new(crate::tr!("nav-empty")).color(theme::text_dim()));
    }
    let mut more_picks = None;
    let picks = crate::model::quick_picks(&h.shelves, app.locale.hl);
    // 各 chip の feed は独自に scroll します。
    let chip = h.chips.iter().find(|c| c.selected).map(|c| c.title.as_str());
    for (i, s) in h.shelves.iter().enumerate() {
        let id = format!("{:?}", ("home", i, &s.title, chip));
        let title = match s.title.as_str() {
            "Listen again" => tr!("nav-listen-again"),
            "Quick picks" => tr!("nav-quick-picks"),
            "Your mixes" => tr!("nav-your-mixes"),
            _ => browse_label(&s.title),
        };
        match &s.kind {
            ShelfKind::Cards(cards) => {
                let cards: Vec<&Card> = cards.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
                if cards.is_empty() {
                    continue;
                }
                let (strap, thumb) = if s.own { (None, None) } else { (s.strapline.as_deref(), s.strap_thumb.as_deref()) };
                cards_shelf(ui, &app.liked, &mut app.actions, &id, title, strap, thumb, &cards);
            }
            ShelfKind::Songs { tracks, rows: n } => {
                let more = picks == Some(i) && !h.picks_loading && !h.picks_expanded;
                if song_grid(ui, &rows, &app.liked, &mut app.actions, &id, title, s.strapline.as_deref(), tracks, *n, more) && more {
                    more_picks = tracks.last().map(|t| t.id.clone());
                }
            }
        }
    }
    let loading_more = h.loading_more.is_some();
    if let Some(seed) = more_picks
        && let Some(h) = &mut app.home
    {
        h.picks_loading = true;
        app.backend.request(crate::backend::Req::MoreQuickPicks(seed));
    }
    if loading_more {
        widgets::skeleton(ui, now, 1, CARD);
    }
}

/// shelf の title の下で横に scroll する card 群です。
#[allow(clippy::too_many_arguments)]
fn cards_shelf(ui: &mut Ui, liked: &HashSet<String>, acts: &mut Vec<Action>, id: &str, title: &str, strap: Option<&str>, thumb: Option<&str>, cards: &[&Card]) {
    let g = arrive::group(ui, id);
    let (l, r) = arrive::item(ui, g, 0, 10.0, |ui| shelf_header(ui, title, strap, thumb, Some(shelf_arrows(ui, id, false))));
    let nudge = r as i32 - l as i32;
    h_scroll(ui, id, nudge, cards.len(), CARD, 18.0, false, |ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        for (i, c) in cards.iter().enumerate() {
            let is_liked = matches!(&c.target, Target::Song(t) if liked.contains(&t.id));
            arrive::item(ui, g, 1 + i, 16.0, |ui| card(ui, c, CARD, is_liked, None, acts));
        }
    });
}

// ------------------------------------------------------------------ 探索

fn explore(app: &mut App, ui: &mut Ui, now: f64) {
    page_title(ui, crate::tr!("nav-explore"));
    if app.explore.is_none() {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let Some(e) = &app.explore else { return };
    card_row(ui, "ex-new", if app.logged_in { crate::tr!("nav-new-releases-for-you") } else { crate::tr!("nav-new-releases") }, &e.new_albums, &mut app.actions);
    if !e.top.is_empty() {
        song_grid(ui, &rows, &app.liked, &mut app.actions, "ex-top", crate::tr!("nav-top-songs"), None, &e.top, 4, false);
    }
    card_row(ui, "ex-charts", crate::tr!("nav-charts"), &e.charts, &mut app.actions);
    for g in &e.moods {
        mood_grid(ui, g, &mut app.actions);
    }
}

/// 標準の browse label を翻訳し、YouTube の title と filter params はそのまま保持します。
fn browse_label(title: &str) -> &str {
    match title {
        "Moods & genres" => tr!("nav-mood-genres"),
        "Podcasts" => tr!("nav-podcasts"),
        "Moods & moments" => tr!("mood-group-moments"),
        "Genres" => tr!("mood-group-genres"),
        "Autumn" => tr!("mood-autumn"),
        "Chill" => tr!("mood-chill"),
        "Commute" => tr!("mood-commute"),
        "Energize" => tr!("mood-energize"),
        "Feel good" => tr!("mood-feel-good"),
        "Focus" => tr!("mood-focus"),
        "Gaming" => tr!("mood-gaming"),
        "Party" => tr!("mood-party"),
        "Relax" => tr!("mood-relax"),
        "Romance" => tr!("mood-romance"),
        "Sad" => tr!("mood-sad"),
        "Sleep" => tr!("mood-sleep"),
        "Summer" => tr!("mood-summer"),
        "Winter" => tr!("mood-winter"),
        "Workout" => tr!("mood-workout"),
        "African" => tr!("genre-african"),
        "Arabic" => tr!("genre-arabic"),
        "Blues" => tr!("genre-blues"),
        "Bollywood & Indian" => tr!("genre-bollywood"),
        "Classical" => tr!("genre-classical"),
        "Country & Americana" => tr!("genre-country"),
        "Dance & electronic" => tr!("genre-dance"),
        "Decades" => tr!("genre-decades"),
        "Family" => tr!("genre-family"),
        "Folk & acoustic" => tr!("genre-folk"),
        "German hip-hop" => tr!("genre-german-hip-hop"),
        "German pop" => tr!("genre-german-pop"),
        "Hip-hop" => tr!("genre-hip-hop"),
        "Indie & alternative" => tr!("genre-indie"),
        "J-Pop" => tr!("genre-j-pop"),
        "Jazz" => tr!("genre-jazz"),
        "K-Pop" => tr!("genre-k-pop"),
        "Latin" => tr!("genre-latin"),
        "Mandopop & cantopop" => tr!("genre-mandopop"),
        "Metal" => tr!("genre-metal"),
        "Pop" => tr!("genre-pop"),
        "R&B & soul" => tr!("genre-rnb"),
        "Reggae & caribbean" => tr!("genre-reggae"),
        "Rock" => tr!("genre-rock"),
        "Schlager" => tr!("genre-schlager"),
        "Soundtracks & musicals" => tr!("genre-soundtracks"),
        "Throwback" => tr!("home-throwback"),
        "Song mixes" => tr!("home-song-mixes"),
        _ => title,
    }
}

/// Moods & genres の group です。その category を収まるだけの column 数で配置し、各 category はそのページを開きます。
fn mood_grid(ui: &mut Ui, g: &crate::ytm::MoodGroup, acts: &mut Vec<Action>) {
    let arr = arrive::group(ui, ("moods", &g.title));
    arrive::item(ui, arr, 0, 10.0, |ui| shelf_header(ui, browse_label(&g.title), None, None, None));
    let gap = 14.0;
    let w = ui.available_width();
    let cols = ((w + gap) / (190.0 + gap)).floor().max(1.0);
    // 正確な配分より少し小さくし、丸めで最後のものが新しい行に押し出されないようにします。
    let bw = ((w - gap * (cols - 1.0)) / cols - 0.5).max(60.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        for (i, m) in g.moods.iter().enumerate() {
            if arrive::item(ui, arr, 1 + i / 2, 10.0, |ui| mood_button(ui, m, bw)).clicked() {
                acts.push(Action::Go(Page::Mood(m.params.clone())));
            }
        }
    });
}

/// category の button です。その名前と、左端に沿った自身の色の stripe です。
fn mood_button(ui: &mut Ui, m: &crate::ytm::Mood, w: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 48.0), Sense::click());
    let title = browse_label(&m.title);
    let resp = named(resp, title).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let radius = (crate::preset::active().chrome.radius * 0.4).clamp(4.0, 12.0) as u8;
    let p = ui.painter();
    p.rect_filled(rect, radius, theme::glass(0.08 + 0.06 * h));
    let [_, r, g, b] = m.color.to_be_bytes();
    let stripe = Rect::from_min_size(rect.min, vec2(6.0, rect.height()));
    p.rect_filled(stripe, egui::CornerRadius { nw: radius, sw: radius, ne: 0, se: 0 }, Color32::from_rgb(r, g, b));
    let font = theme::semibold(14.5);
    let y = rect.center().y - ui.fonts_mut(|f| f.row_height(&font)) / 2.0;
    widgets::text_at(ui, pos2(rect.left() + 20.0, y), title, font, theme::text(), w - 28.0);
    resp
}

/// Moods & genres の category です。playlist の shelf 群です。
fn mood(app: &mut App, ui: &mut Ui, params: &str, now: f64) {
    let Some(m) = app.mood.as_ref().filter(|m| m.params == params) else {
        placeholder(app, ui, now, 3, CARD);
        return;
    };
    page_title(ui, browse_label(&m.title));
    let rows = Rows::new(app, now);
    for (i, s) in m.shelves.iter().enumerate() {
        let id = format!("{:?}", ("mood", i, &s.title, params));
        match &s.kind {
            ShelfKind::Cards(cards) => {
                let cards: Vec<&Card> = cards.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
                if !cards.is_empty() {
                    cards_shelf(ui, &app.liked, &mut app.actions, &id, &s.title, s.strapline.as_deref(), s.strap_thumb.as_deref(), &cards);
                }
            }
            ShelfKind::Songs { tracks, rows: n } => {
                song_grid(ui, &rows, &app.liked, &mut app.actions, &id, &s.title, s.strapline.as_deref(), tracks, *n, false);
            }
        }
    }
}

pub(super) fn page_title(ui: &mut Ui, title: &str) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).font(theme::bold(34.0)).color(theme::text()));
}

// ------------------------------------------------------------------ 検索

fn search(app: &mut App, ui: &mut Ui, q: &str, now: f64) {
    let pick = super::transfer::pick_banner(app, ui);
    if let Some(section) = app.search_all_shown() {
        search_all(app, ui, q, section, pick, now);
        return;
    }
    if app.logged_in {
        scope_tabs(app, ui, q);
    }
    let scope = app.scope_for(q);
    if shown_results(&app.search, &app.scoped, q, scope).is_none() {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    // ここから再生された song は、YouTube Music と同様に radio を開始します。他の
    // 結果がその後に queue されるのではありません。再生中のものは pause または resume します。
    let current = app.playing_song();
    let play = |t: &Track| search_play(t, pick, &current);
    let Some(r) = shown_results(&app.search, &app.scoped, q, scope) else { return };
    // Songs と Videos は、その Show all から全体を開きます。
    let mut show_all: Option<SearchSection> = None;
    let acts = &mut app.actions;
    let liked = &app.liked;
    // ここの song は sidebar の playlist へ drag できますが、別の順序にはできません。
    let drag = &mut app.row_drag;
    let ids = |section: &str| egui::Id::unique(("search", section));
    // 各 search の shelf は独自に scroll します。以前の query で scroll されたものが
    // ここで scroll された状態で開くことはありません。
    let shelf = |name: &str| format!("s-{name}-{scope:?}-{q}");
    let tracks: Vec<&Track> = r.tracks.iter().filter(|t| rows.shows(t)).collect();
    let videos: Vec<&Track> = r.videos.iter().filter(|t| rows.shows(t)).collect();
    let episodes: Vec<&Track> = r.episodes.iter().filter(|t| rows.shows(t)).collect();
    // すべての row が非表示の list (explicit なものなど) でも、表示するものがさらにある場合があります。
    let more = r.tracks_more.is_some() || r.videos_more.is_some();
    if !more && tracks.is_empty() && videos.is_empty() && r.artists.is_empty() && r.albums.is_empty() && r.playlists.is_empty() && r.community.is_empty() && r.podcasts.is_empty() && episodes.is_empty() {
        page_title(
            ui,
            match scope {
                Scope::Everywhere => crate::tr!("nav-no-results"),
                Scope::Library => crate::tr!("nav-no-library-results"),
                Scope::Uploads => crate::tr!("nav-no-upload-results"),
            },
        );
        return;
    }
    ui.add_space(8.0);
    // Top result です。query が artist を指す場合は最初の artist、そうでない場合は最初の song です。
    let top_card = |ui: &mut Ui, acts: &mut Vec<Action>| {
        if let Some(top) = r.artists.first().filter(|a| a.title.eq_ignore_ascii_case(q.trim())) {
            top_result(ui, top, false, false, acts);
        } else if let Some(t) = tracks.first().copied() {
            let c = Card {
                title: t.title.clone(),
                subtitle: format!("{} • {}", tr!("ui-song"), t.artist_line()),
                thumbs: t.thumbs.clone(),
                target: Target::Song(t.clone()),
                round: false,
                links: t.artists.clone(),
            };
            top_result(ui, &c, liked.contains(&t.id), pick, acts);
        }
    };
    let mut songs = |ui: &mut Ui, acts: &mut Vec<Action>| {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                // pill の高さを最初から確保し、見出しがその横で中央に揃うようにします。
                if !pick && !tracks.is_empty() {
                    ui.set_min_height(38.0);
                }
                ui.label(RichText::new(crate::tr!("nav-songs")).font(theme::bold(24.0)));
                // 単独で再生された song は radio を開始します。これは見つかった song を順序通りに再生します
                // (これらと More songs) 。list が行うのと同様です。
                if !pick && !tracks.is_empty() && pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                    acts.push(Action::PlayFound(tracks.iter().map(|&t| t.clone()).collect(), 0));
                }
                // ここに置くのは、配置する More songs がない場合です。
                if tracks.len() <= 4 && r.tracks_more.is_some() && show_all_pill(ui) {
                    show_all = Some(SearchSection::Songs);
                }
            });
            ui.add_space(8.0);
            let plays_col = tracks.iter().take(4).any(|t| t.plays.is_some());
            let g = arrive::group(ui, "search-songs");
            for (i, t) in tracks.iter().copied().take(4).enumerate() {
                // 独自の scope を持ち、拾われた row が単独で暗くなります。
                ui.push_id(i, |ui| {
                    row_drag::grip(ui, drag, ids("songs"), i, t);
                    let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, false) };
                    if arrive::item(ui, g, i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                        acts.push(play(t));
                    }
                });
            }
            row_drag::carry(ui, drag, ids("songs"));
        });
    };
    // row のための余地がある場合はその横に、そうでない場合はその下に song を配置します。
    if ui.available_width() >= TOP_RESULT_W + TOP_RESULT_GAP + SONGS_MIN_W {
        ui.horizontal_top(|ui| {
            top_card(ui, acts);
            ui.add_space(TOP_RESULT_GAP);
            songs(ui, acts);
        });
    } else {
        top_card(ui, acts);
        if !tracks.is_empty() || r.tracks_more.is_some() {
            ui.add_space(26.0);
            songs(ui, acts);
        }
    }
    card_row(ui, &shelf("artists"), crate::tr!("nav-artists"), &r.artists, acts);
    card_row(ui, &shelf("albums"), crate::tr!("nav-albums"), &r.albums, acts);
    if (!videos.is_empty() || r.videos_more.is_some()) && !app.hide_search_videos {
        ui.add_space(26.0);
        if search_heading(ui, crate::tr!("nav-videos"), videos.len() > VIDEOS_SHOWN || r.videos_more.is_some()) {
            show_all = Some(SearchSection::Videos);
        }
        ui.add_space(10.0);
        let plays_col = videos.iter().take(VIDEOS_SHOWN).any(|t| t.plays.is_some());
        for (i, t) in videos.iter().copied().take(VIDEOS_SHOWN).enumerate() {
            ui.push_id(("videos", i), |ui| {
                row_drag::grip(ui, drag, ids("videos"), i, t);
                let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, false) };
                if track_row(ui, t, &o, acts).clicked() {
                    acts.push(play(t));
                }
            });
        }
        row_drag::carry(ui, drag, ids("videos"));
    }
    if tracks.len() > 4 {
        ui.add_space(26.0);
        if search_heading(ui, crate::tr!("nav-more-songs"), r.tracks_more.is_some()) {
            show_all = Some(SearchSection::Songs);
        }
        ui.add_space(10.0);
        let plays_col = tracks.iter().skip(4).any(|t| t.plays.is_some());
        let g = arrive::group(ui, "search-more");
        for (i, t) in tracks.iter().copied().skip(4).enumerate() {
            ui.push_id(("more", i), |ui| {
                row_drag::grip(ui, drag, ids("more"), i, t);
                let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, true) };
                if arrive::item(ui, g, i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                    acts.push(play(t));
                }
            });
        }
        row_drag::carry(ui, drag, ids("more"));
    }
    card_row(ui, &shelf("pl"), crate::tr!("nav-playlists"), &r.playlists, acts);
    card_row(ui, &shelf("community"), crate::tr!("nav-community-playlists"), &r.community, acts);
    card_row(ui, &shelf("podcasts"), crate::tr!("nav-podcasts"), &r.podcasts, acts);
    if !episodes.is_empty() {
        ui.add_space(26.0);
        ui.label(RichText::new(crate::tr!("nav-episodes")).font(theme::bold(24.0)));
        ui.add_space(10.0);
        for (i, t) in episodes.iter().copied().take(6).enumerate() {
            ui.push_id(("episodes", i), |ui| {
                row_drag::grip(ui, drag, ids("episodes"), i, t);
                let o = RowOpts { pick, ..rows.opts(liked, t, None, false) };
                if track_row(ui, t, &o, acts).clicked() {
                    // episode は単独で再生します。そこから radio を再生すると song がその後に queue されてしまうためです。
                    acts.push(match play(t) {
                        Action::Radio(t) => Action::Play(vec![t], 0),
                        other => other,
                    });
                }
            });
        }
        row_drag::carry(ui, drag, ids("episodes"));
    }
    if show_all.is_some() {
        app.show_search_all(show_all);
    }
}

/// search ページが表示する video 群です。Show all に残りがあります。
const VIDEOS_SHOWN: usize = 10;

/// 見つかった song を click したときの動作です。transfer の一致候補を選んでいる場合はそれを選択し、再生中のものは
/// pause または resume し、それ以外は radio を開始します。
fn search_play(t: &Track, pick: bool, current: &widgets::PlayingSong) -> Action {
    if pick {
        Action::TransferPick(t.clone())
    } else if current.is(&t.id) {
        Action::TogglePlay
    } else {
        Action::Radio(t.clone())
    }
}

fn show_all_pill(ui: &mut Ui) -> bool {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| pill(ui, crate::tr!("nav-show-all"), None, false).clicked()).inner
}

/// search section の見出しです。表示するものより多い場合は、その末尾に Show all があります。
fn search_heading(ui: &mut Ui, title: &str, show_all: bool) -> bool {
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(theme::bold(24.0)));
        show_all && show_all_pill(ui)
    })
    .inner
}

/// search の Show all です。見つかったすべての song または video で、list の末尾が近づくと次の page が読み込まれ、
/// YouTube Music にそれ以上なくなるまで続きます。
fn search_all(app: &mut App, ui: &mut Ui, q: &str, section: SearchSection, pick: bool, now: f64) {
    let scope = app.scope_for(q);
    if shown_results(&app.search, &app.scoped, q, scope).is_none() {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let current = app.playing_song();
    let Some(r) = shown_results(&app.search, &app.scoped, q, scope) else { return };
    let (title, found, more, loading) = match section {
        SearchSection::Songs => (crate::tr!("nav-songs"), &r.tracks, r.tracks_more.is_some(), r.tracks_more_loading),
        SearchSection::Videos => (crate::tr!("nav-videos"), &r.videos, r.videos_more.is_some(), r.videos_more_loading),
    };
    let found: Vec<&Track> = found.iter().filter(|t| rows.shows(t)).collect();
    let acts = &mut app.actions;
    let liked = &app.liked;
    let drag = &mut app.row_drag;
    let mut close = false;
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.set_min_height(38.0);
        if widgets::icon_button(ui, icon::CHEVRON_LEFT, 20.0, crate::tr!("nav-back"), false).clicked() {
            close = true;
        }
        ui.label(RichText::new(title).font(theme::bold(24.0)));
        if !pick && section == SearchSection::Songs && !found.is_empty() && pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
            acts.push(Action::PlayFound(found.iter().map(|&t| t.clone()).collect(), 0));
        }
    });
    ui.add_space(10.0);
    let list = egui::Id::unique(("search-all", section));
    let plays_col = found.iter().any(|t| t.plays.is_some());
    let g = arrive::group(ui, ("search-all", section));
    for (i, t) in found.iter().copied().enumerate() {
        ui.push_id(i, |ui| {
            row_drag::grip(ui, drag, list, i, t);
            let o = RowOpts { pick, plays_col, ..rows.opts(liked, t, None, section == SearchSection::Songs) };
            if arrive::item(ui, g, i, 10.0, |ui| track_row(ui, t, &o, acts)).clicked() {
                acts.push(search_play(t, pick, &current));
            }
        });
    }
    row_drag::carry(ui, drag, list);
    // 別の page がある間は、まだ来ていない row が list の末尾になります。次の page は
    // それらが1画面分未満になった時点で、1 page ずつ要求されます。
    let mut load = false;
    if more {
        let top = ui.cursor().top();
        widgets::skeleton_rows(ui, now, 2);
        let near = Rect::from_x_y_ranges(ui.max_rect().x_range(), top - 600.0..=ui.cursor().top());
        load = !loading && ui.is_rect_visible(near);
    }
    if close {
        app.show_search_all(None);
    } else if load {
        search_more(app, q, scope, section);
    }
}

/// search の song または video の次の page を要求します。存在し、かつ
/// 要求中のものがない場合に限ります。
fn search_more(app: &mut App, q: &str, scope: Scope, section: SearchSection) {
    // page 単位で届くのは YouTube Music 独自の結果のみです。
    if scope != Scope::Everywhere {
        return;
    }
    let Some(r) = app.search.as_mut().filter(|r| r.query == q) else { return };
    let (more, loading) = match section {
        SearchSection::Songs => (&r.tracks_more, &mut r.tracks_more_loading),
        SearchSection::Videos => (&r.videos_more, &mut r.videos_more_loading),
    };
    if let Some(token) = more.clone().filter(|_| !*loading) {
        *loading = true;
        app.backend.request(crate::backend::Req::SearchMore { query: q.to_owned(), scope, section, token });
    }
}

/// search の結果の上にある YT Music、Library、Uploads です。music.youtube.com と同様に、すべての
/// YouTube Music か、library 内のもの、または upload したもののみかです。library の
/// tab と同様にその場で切り替わり、表示中のものは refresh されます。
fn scope_tabs(app: &mut App, ui: &mut Ui, q: &str) {
    let shown = app.scope_for(q);
    let mut picked = None;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        for (scope, label) in [(Scope::Everywhere, "YT Music"), (Scope::Library, crate::tr!("nav-library")), (Scope::Uploads, crate::tr!("nav-uploads"))] {
            if chip(ui, label, scope == shown).clicked() {
                picked = Some(scope);
            }
        }
    });
    ui.add_space(6.0);
    match picked {
        Some(scope) if scope == shown => app.refresh(),
        Some(scope) => {
            app.search_scope = (q.to_owned(), scope);
            app.page_loaded();
        }
        None => {}
    }
}

/// 表示中の search tab の結果です。届いた後のものです。
fn shown_results<'a>(search: &'a Option<SearchResults>, scoped: &'a [SearchResults], q: &str, scope: Scope) -> Option<&'a SearchResults> {
    match scope {
        Scope::Everywhere => search.as_ref().filter(|r| r.query == q),
        _ => scoped.iter().find(|r| r.query == q && r.scope == scope),
    }
}

/// Top result card の幅と、Songs がその横にある場合のその後の gap です。
const TOP_RESULT_W: f32 = 420.0;
const TOP_RESULT_GAP: f32 = 24.0;
/// Top result の横に表示される最も狭い Songs column です。これ未満では Songs はその下に行きます。
const SONGS_MIN_W: f32 = 320.0;

/// `pick` は transfer の一致候補を選ぶことです。song を click するとそれを選択します。
fn top_result(ui: &mut Ui, c: &Card, liked: bool, pick: bool, acts: &mut Vec<Action>) {
    ui.vertical(|ui| {
        ui.label(RichText::new(crate::tr!("nav-top-result")).font(theme::bold(24.0)));
        ui.add_space(8.0);
        // それには狭すぎる window ではより狭くなります。
        let w = ui.available_width().clamp(260.0, TOP_RESULT_W);
        let (rect, resp) = ui.allocate_exact_size(vec2(w, 236.0), Sense::click());
        let resp = named(resp, &c.title).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.contains_pointer(), 0.2);
        ui.painter().rect_filled(rect, 14.0, theme::glass(0.07 + 0.05 * h));
        let img = Rect::from_min_size(rect.min + vec2(20.0, 20.0), Vec2::splat(110.0));
        paint_cover(ui, img, &c.thumbs, if c.round { 55.0 } else { theme::card_radius() }, 1.0);
        let x = rect.left() + 20.0;
        widgets::text_at(ui, pos2(x, img.bottom() + 16.0), &c.title, theme::bold(26.0), theme::text(), rect.width() - 40.0);
        widgets::linked_text(ui, pos2(x, img.bottom() + 52.0), &c.subtitle, &c.links, theme::regular(14.0), theme::text_dim(), rect.width() - 40.0, acts);
        // 浮かぶ play button です。
        let pc = rect.right_bottom() + vec2(-44.0, -44.0 + 6.0 * (1.0 - h));
        let pr = Rect::from_center_size(pc, Vec2::splat(52.0));
        let active = widgets::active_state(ui, &c.target);
        let playing = active == Some(true);
        let label = if playing { tr!("player-pause-item", title = c.title.as_str()) } else { tr!("player-play-item", title = c.title.as_str()) };
        let p = named(ui.interact(pr, resp.id.with("play"), Sense::click()), &label).on_hover_cursor(egui::CursorIcon::PointingHand);
        ui.painter().circle_filled(pc, 26.0, theme::with_alpha(Color32::WHITE, 0.4 + 0.6 * h));
        widgets::play_pause_glyph(ui, pc, 10.0, Color32::from_gray(15), playing);
        let behavior = if matches!(c.target, Target::Song(_)) { egui::PopupCloseBehavior::CloseOnClickOutside } else { egui::PopupCloseBehavior::CloseOnClick };
        // card 上のどこを右 click しても、その menu が開きます。play button や link された名前の上でも同様です。
        widgets::right_click_menu(&resp)
            .close_behavior(behavior)
            .show(|ui| widgets::card_menu_contents(ui, c, liked, None, acts));
        if p.clicked() {
            acts.push(match &c.target {
                _ if active.is_some() => Action::TogglePlay,
                Target::Song(t) => Action::Radio(t.clone()),
                t => Action::PlayCollection(t.clone(), false),
            });
        } else if resp.clicked() {
            acts.push(match &c.target {
                Target::Song(t) if pick => Action::TransferPick(t.clone()),
                t => Action::Open(t.clone()),
            });
        }
    });
}

// ------------------------------------------------------------------ アルバム / プレイリスト

fn collection(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    if app.opened(id).is_none() {
        placeholder(app, ui, now, 1, 232.0);
        return;
    }
    let rows = Rows::new(app, now);
    let downloaded = all_downloaded(app, id);
    let run = app.download_runs.iter().find(|r| r.key == id).map(|r| (r.done, r.total, r.cancelled));
    // playlist は sign in した状態で download したまま保持できます。album は変わらないため、その Download で十分です。
    let kept = app.lists.get(id).filter(|o| app.logged_in && !o.c.is_album).map(|_| app.keeps_downloaded(id));
    let Some(o) = app.lists.get(id) else { return };
    // すべてが揃ってから sort します。それまでは届いた順に再生されます。
    app.find.hold(&app.page, !o.complete);
    let (c, more) = (&o.c, app.receiving(id));
    // その sort が進行中です。読み込み中は開始されません (check されたものが古い場合があります)。また
    // drag がまだ保存中の場合も開始されません (sort 後の読み込みがそれを待つためです)。
    let sorting = app.sorting.contains_key(id);
    let busy = sorting || app.lists.loading(id) || app.lists.moving(id);
    let acts = &mut app.actions;
    let tracks = &c.tracks;
    let is_album = c.is_album;
    let look = &crate::preset::active();
    // art の下で、header の下方へ fade out します。cover 用に既に読み込まれた、もう1枚の picture です。
    if let Some(a) = look.app.immersive_header {
        let top = ui.cursor().min;
        let band = Rect::from_min_max(pos2(ui.max_rect().left(), top.y), pos2(ui.max_rect().right(), top.y + 340.0));
        // 淡いページでは picture は薄いままです。その上に dark な text が乗ります。
        let shown = look.app.header_image_alpha.unwrap_or(a) * if theme::light() { 0.35 } else { 1.0 };
        widgets::paint_cover_fill(ui, band, &c.thumbs, theme::with_alpha(Color32::WHITE, shown));
        match look.app.header_gradient {
            Some([from, to]) => super::shell::vgradient(ui.painter(), band, theme::shade(from), theme::shade(to)),
            None => super::shell::vgradient(ui.painter(), band, Color32::TRANSPARENT, look.solid()),
        }
    }
    ui.add_space(18.0);
    // 自身の playlist の cover は Edit playlist を開き、そこでもその picture が変わります。
    let editable = app.logged_in && !is_album && c.owned && !matches!(id, "LM" | "SE");
    let draw_cover = |ui: &mut Ui, acts: &mut Vec<Action>, side: f32| {
        let (img, img_resp) = ui.allocate_exact_size(Vec2::splat(side), if editable { Sense::click() } else { Sense::hover() });
        let img = if look.app.header_art_hover != 1.0 { Rect::from_center_size(img.center(), img.size() * (1.0 + (look.app.header_art_hover - 1.0) * theme::anim_bool(ui.ctx(), "header-art-h", img_resp.hovered(), 0.2))) } else { img };
        let [sy, sb, sa] = look.app.header_art_shadow.unwrap_or([0.0, 40.0, 0.5]);
        widgets::soft_shadow(ui, img.translate(vec2(0.0, sy)), 10.0, sb, sa);
        paint_cover(ui, img, &c.thumbs, theme::card_radius() + 2.0, 1.0);
        widgets::download_veil(ui, img, theme::card_radius() + 2.0, id);
        // download の veil の上に配置し、pencil がそれで分割されないようにします。
        if editable {
            let resp = widgets::named(img_resp, tr!("dialog-edit-playlist")).on_hover_cursor(egui::CursorIcon::PointingHand);
            let h = theme::anim_bool(ui.ctx(), resp.id.with("edit"), resp.hovered() || resp.has_focus(), 0.15);
            if h > 0.0 {
                ui.painter().rect_filled(img, theme::card_radius() + 2.0, theme::shade(0.45 * h));
                super::vector::pencil(ui, img.center(), 36.0, theme::with_alpha(Color32::WHITE, h));
            }
            if resp.clicked() {
                acts.push(Action::EditPlaylist);
            }
        }
    };
    let page = &app.page;
    let (selection, find) = (&mut app.selection, &mut app.find);
    let logged_in = app.logged_in;
    let library = app.library.as_ref();
    let complete = o.complete;
    let mut draw_details = |ui: &mut Ui, acts: &mut Vec<Action>, stacked: bool| {
        let full = ui.available_width();
        if !stacked {
            ui.add_space(24.0);
        }
        ui.vertical(|ui| {
            ui.set_max_width(full.min(760.0));
            let kind = if is_album { tr!("ui-album") } else if c.is_show() { tr!("ui-podcast") } else { tr!("transfer-playlist") };
            ui.label(RichText::new(kind.to_uppercase()).font(theme::semibold(12.0)).color(theme::text_dim()));
            let title_px = if stacked { look.app.header_title_px.min(28.0) } else { look.app.header_title_px };
            ui.add(egui::Label::new(RichText::new(&c.title).font(theme::weighted(look.app.header_title_weight, title_px)).color(theme::text())).wrap());
            ui.add_space(2.0);
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
            widgets::linked_text(ui, r.min, &c.byline(), &c.artists, theme::regular(15.0), theme::text_dim(), r.width(), acts);
            let total: u32 = tracks.iter().filter_map(|t| t.duration).sum();
            if total > 0 {
                ui.label(
                    RichText::new(format!("{} • {}", c.item_count(tracks.len() as u64), tr!("transfer-minutes", count = total / 60))).font(theme::regular(13.5)).color(theme::text_faint()),
                );
            }
            if let Some(d) = c.description.as_deref().filter(|d| !d.trim().is_empty()) {
                ui.add_space(6.0);
                let trimmed = d.trim();
                let g = widgets::galley_wrapped(ui, trimmed, theme::regular(13.5), theme::text_dim(), ui.available_width(), 2);
                let resp = ui.label(g.clone());
                if widgets::is_elided(&g, trimmed) {
                    resp.on_hover_text(trimmed);
                }
            }
        });
        ui.add_space(16.0);
        // これらの button が占める最大幅です (Save to library が最も広いです)。それ未満では、
        // find box は独自の行を占めます。
        const BUTTONS_W: f32 = 820.0;
        let tools_w = super::find::BOX_W + if is_album { 0.0 } else { SORT_W };
        let beside = !stacked && full >= BUTTONS_W + tools_w;
        let draw_buttons = |ui: &mut Ui, selection: &mut Selection, find: &ListFind, acts: &mut Vec<Action>| {
            // スマートフォン向け (幅 560 未満の縦積み) は Figma 指定の間隔 5、それ以外は 10。
            ui.spacing_mut().item_spacing = if stacked { vec2(5.0, 5.0) } else { vec2(10.0, 10.0) };
            let target = if is_album { Target::Album(id.to_owned()) } else { Target::Playlist(id.to_owned()) };
            play_pill(ui, acts, &target, tracks, find, page);
            if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() && !tracks.is_empty() {
                acts.push(Action::Shuffle(tracks.clone()));
            }
            if let Some(first) = tracks.first()
                && pill(ui, crate::tr!("ui-radio"), Some(icon::RADIO), false).clicked()
            {
                acts.push(Action::Radio(first.clone()));
            }
            if !tracks.is_empty() {
                select_pill(ui, selection, page);
            }
            // Liked Music と Episodes for later は account 独自の list です。それらは
            // 保存、削除、編集、消去はできません。
            let auto = matches!(id, "LM" | "SE");
            if logged_in && !auto {
                let saved = library.is_some_and(|l| {
                    let cards = if is_album { &l.albums } else { &l.playlists };
                    cards.iter().any(|card| card.target == target)
                });
                // 保存は、他者の playlist または album にのみ適用されます。
                let save_id = if is_album { c.save_id.clone() } else { (!c.owned).then(|| id.to_owned()) };
                if let Some(save_id) = save_id
                    && pill(ui, if saved { crate::tr!("ui-remove-library") } else { crate::tr!("ui-save-library") }, None, false).clicked()
                {
                    acts.push(Action::SaveCollection(save_id, !saved));
                }
            }
            if let Some((.., true)) = run {
                // cancel された場合です。途中の song が先に完了します。
                pill(ui, crate::tr!("ui-stopping"), None, false);
            } else if let Some((done, total, _)) = run {
                if pill(ui, &tr!("ui-download-progress", done = done, total = total), Some(icon::X), false).on_hover_text(crate::tr!("ui-cancel-download")).clicked() {
                    acts.push(Action::CancelDownload(id.to_owned()));
                }
            } else if downloaded {
                let tip = if c.is_show() { tr!("ui-all-episodes-downloaded") } else { tr!("ui-all-downloaded") };
                pill(ui, crate::tr!("ui-downloaded"), Some(icon::CHECK), false).on_hover_text(tip);
            } else if !tracks.is_empty() && pill(ui, crate::tr!("settings-download"), Some(icon::DOWNLOAD), false).clicked() {
                // list 全体はそのまま送られます。一部の場合は backend により全体が取得されます。
                acts.push(Action::DownloadMany(Some(target.clone()), c.title.clone(), complete.then(|| tracks.clone())));
            }
            // 編集または削除できるのは自身の playlist のみです (mix や他者の playlist はできません)。
            let own = logged_in && !auto && !is_album && c.owned;
            let more = widgets::more_pill(ui, crate::tr!("ui-more-options"));
            widgets::menu_popup(&more).show(|ui| {
                widgets::menu_body(ui, 190.0);
                if super::actions::shareable(&target) && widgets::menu_action(ui, Some(icon::LINK), crate::tr!("ui-share")) {
                    acts.push(Action::Share(target.clone()));
                }
                if (crate::downloads::has_list_folder(id) || crate::downloads::any_listed(tracks))
                    && widgets::menu_action(ui, Some(icon::FOLDER_OPEN), tr!("widget-show-in-folder"))
                {
                    crate::downloads::show_list(id, tracks);
                }
                if let Some(kept) = kept
                    && widgets::menu_action(ui, Some(if kept { icon::CHECK } else { icon::DOWNLOAD }), crate::tr!("ui-keep-downloaded"))
                {
                    acts.push(Action::KeepDownloaded(id.to_owned(), !kept));
                }
                if own {
                    if widgets::menu_action(ui, Some(icon::SETTINGS), crate::tr!("ui-edit")) { acts.push(Action::EditPlaylist); }
                    if widgets::menu_action(ui, Some(icon::USERS), crate::tr!("ui-collaborate")) { acts.push(Action::Collaborate); }
                    if widgets::menu_action(ui, Some(icon::TRASH_2), crate::tr!("ui-delete")) { acts.push(Action::DeletePlaylist); }
                }
            });
        };
        if beside {
            ui.horizontal(|ui| {
                let width = full - tools_w - 16.0;
                ui.allocate_ui_with_layout(vec2(width, 38.0), egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true), |ui| {
                    draw_buttons(ui, selection, find, acts);
                });
                find_tools(ui, find, selection, page, tracks, &c.sorts, busy, sorting, acts, true);
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                draw_buttons(ui, selection, find, acts);
            });
            ui.add_space(10.0);
            find_tools(ui, find, selection, page, tracks, &c.sorts, busy, sorting, acts, false);
        }
    };
    if ui.available_width() < 560.0 {
        let art_side = (ui.available_width() * 0.48).clamp(160.0, 180.0);
        ui.vertical(|ui| {
            draw_cover(ui, acts, art_side);
            ui.add_space(16.0);
            draw_details(ui, acts, true);
        });
    } else {
        ui.horizontal_top(|ui| {
            draw_cover(ui, acts, 232.0);
            ui.add_space(26.0);
            ui.vertical(|ui| {
                draw_details(ui, acts, false);
            });
        });
    }
    ui.add_space(26.0);
    let number = |i: usize, t: &Track| is_album.then(|| t.track_nr.map_or(i + 1, |n| n as usize));
    let own = app.logged_in && c.owned && !is_album;
    // すべてが揃い、古い順序を戻すような読み込みがない場合のみです。
    // そして custom order の場合で、YouTube Music の sort のいずれでもない場合です。
    let movable = own && o.complete && !app.lists.loading(id) && !matches!(id, "LM" | "SE") && c.sorts.iter().all(|s| !s.on || s.manual);
    list(ui, &rows, &app.liked, tracks, !is_album, number, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable, page: &app.page, own }, acts);
    if more {
        widgets::skeleton_rows(ui, now, 3);
    }
}

/// 完全に読み込まれた album または playlist のすべての song が download されているかどうかです。一度だけ算出されます
/// list ごと (その song 群と downloads folder) に算出され、download が変わるまで保持されます。
fn all_downloaded(app: &mut App, id: &str) -> bool {
    use std::hash::{Hash, Hasher};
    let Some(o) = app.lists.get(id).filter(|o| o.complete) else { return false };
    // download 中ではありません。その file は1つずつ届き、run がどこまで進んだかを示します。
    if app.download_runs.iter().any(|r| r.key == id) {
        return false;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    crate::downloads::folder().hash(&mut h);
    crate::downloads::looks().hash(&mut h);
    o.c.tracks.iter().for_each(|t| t.id.hash(&mut h));
    let seen = h.finish();
    if let Some(&(s, all)) = app.all_downloaded.get(id)
        && s == seen
    {
        return all;
    }
    let all = !o.c.tracks.is_empty() && crate::downloads::all_listed(&o.c.tracks);
    app.all_downloaded.insert(id.to_owned(), (seen, all));
    all
}

/// download 中の album または playlist の cover です。その保持された copy またはその card から取得します。
fn run_thumbs<'a>(app: &'a App, key: &str) -> &'a [crate::model::Thumb] {
    if let Some(o) = app.opened(key) {
        return &o.c.thumbs;
    }
    let lib = app.library.iter().flat_map(|l| l.playlists.iter().chain(&l.albums));
    lib.chain(app.sidebar_cache.iter().flatten())
        .find(|c| matches!(&c.target, Target::Album(id) | Target::Playlist(id) if id == key))
        .map_or(&[], |c| &c.thumbs)
}

/// Library › Downloads における多数の song の download です。その cover (進行に応じて veil がかかります)、その
/// 名前、どこまで進んだか、cancel する button です。cancel された場合は true です。
fn download_run(ui: &mut Ui, r: &crate::backend::DownloadRun, thumbs: &[crate::model::Thumb], width: f32) -> bool {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 64.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 10.0, theme::glass(0.04));
    let img = Rect::from_min_size(rect.min + vec2(10.0, 10.0), Vec2::splat(44.0));
    if r.title.is_empty() {
        p.rect_filled(img, theme::thumb_radius(), theme::glass_panel(0.07));
        widgets::icon_at(ui, img.center(), icon::DOWNLOAD, 20.0, theme::text_dim());
    } else {
        paint_cover(ui, img, thumbs, theme::thumb_radius(), 1.0);
        widgets::download_veil(ui, img, theme::thumb_radius(), &r.key);
    }
    let close = Rect::from_center_size(pos2(rect.right() - 26.0, rect.center().y), Vec2::splat(32.0));
    let x = img.right() + 14.0;
    let w = close.left() - 14.0 - x;
    let title = if r.title.is_empty() { crate::tr!("ui-selected-songs") } else { &r.title };
    widgets::text_at(ui, pos2(x, rect.top() + 11.0), title, theme::semibold(14.0), theme::text(), w);
    widgets::text_at(ui, pos2(x, rect.top() + 30.0), &if r.cancelled { crate::tr!("ui-stopping").to_owned() } else { tr!("ui-download-count-progress", done = r.done, total = r.total) }, theme::regular(12.5), theme::text_dim(), w);
    let bar = Rect::from_min_size(pos2(x, rect.bottom() - 12.0), vec2(w, 3.0));
    let f = theme::anim(ui.ctx(), ("download-run-bar", &r.key), r.done as f32 / r.total.max(1) as f32, 0.4);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    p.rect_filled(bar, 1.5, theme::glass(0.1));
    p.rect_filled(Rect::from_min_size(bar.min, vec2(w * f, bar.height())), 1.5, accent);
    if r.cancelled {
        return false;
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(close));
    widgets::icon_button(&mut child, icon::X, 16.0, crate::tr!("ui-cancel-download"), false).clicked()
}

// ------------------------------------------------------------------ アーティスト

fn artist(app: &mut App, ui: &mut Ui, id: &str, now: f64) {
    if app.artist.as_ref().is_none_or(|a| a.id != id) {
        placeholder(app, ui, now, 2, CARD);
        return;
    }
    let rows = Rows::new(app, now);
    let accent = app.accent_color();
    let Some(a) = &app.artist else { return };
    let subscribing = app.subscriptions.busy();
    let acts = &mut app.actions;
    let drag = &mut app.row_drag;
    let top: Vec<Track> = a.top.iter().filter(|t| rows.shows(t)).cloned().collect();
    let top = &top;
    // 表示される Top songs がない channel では、video がその代わりになります (user channel や cover
    // artist など)。それがなければページは空になります。artist のページにはその song があります。
    let videos: Vec<&Card> = if top.is_empty() {
        a.videos.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect()
    } else {
        Vec::new()
    };
    let header_tracks: Vec<Track> = if !top.is_empty() {
        top.clone()
    } else {
        videos.iter().filter_map(|c| match &c.target {
            Target::Song(t) => Some(t.clone()),
            _ => None,
        }).collect()
    };
    // upload した artist です。website と同様に、その artist による自身のすべての song です。
    let uploaded = crate::ytm::uploaded(id);
    // ページへ fade する hero banner です。
    let w = ui.available_width();
    let hero_h = (w * 0.34).clamp(240.0, 380.0);
    let (hero, _) = ui.allocate_exact_size(vec2(w, hero_h), Sense::hover());
    if let Some(t) = a.banner.iter().max_by_key(|t| t.width) {
        let img_ratio = if t.height > 0 { t.width as f32 / t.height as f32 } else { 16.0 / 9.0 };
        // Cover-fit です。画像の上部 band を hero の aspect に合わせて crop します。
        let vis_h = (img_ratio / (w / hero_h)).min(1.0);
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, vis_h));
        ui.painter().rect_filled(hero, 14.0, theme::glass_panel(0.07));
        widgets::paint_remote(ui, &t.url, hero, 14.0, uv, Color32::WHITE);
    } else {
        ui.painter().rect_filled(hero, 14.0, theme::with_alpha(accent, 0.25));
    }
    // theme の暗転です。中央より40 px 上から fade in します。その上部の alpha は banner の上端まで届き、
    // そこで hard な線から始まるのではありません。
    let [from, to] = crate::preset::active().app.header_gradient.unwrap_or([0.0, 0.85]).map(|a| a.clamp(0.0, 1.0));
    let wash = egui::Rangef::new(hero.center().y - 40.0, hero.bottom());
    super::shell::picture_wash(ui.painter(), hero, egui::CornerRadius::same(14), 14.0, wash, from, to);
    let narrow_hero = w < 560.0;
    let pad_x = if narrow_hero { 18.0 } else { 28.0 };
    let base = hero.left_bottom() + vec2(pad_x, if narrow_hero { -22.0 } else { -30.0 });
    // 名前と subscriber 数の背後です。少なくとも default の暗転と同程度に暗くし、
    // theme の暗転がそこに残すものにかかわらず、淡い picture でも読めるようにします。それに加えて必要なものは、
    // 必要な場合に限り、さらに下方ほど大きくなります。そのため、数のすぐ下の row (descender を含む) が
    // その量を示します。名前の上部から下方に保持され、その上方で fade in します。
    // 上から下へ、その上方で fade in します。
    let t = egui::remap_clamp(base.y - 10.0, wash.min..=wash.max, 0.0..=1.0);
    let scrim = 1.0 - (1.0 - 0.85 * t) / (1.0 - egui::lerp(from..=to, t)).max(1e-3);
    if scrim > 0.002 {
        super::shell::picture_wash(ui.painter(), hero, egui::CornerRadius::same(14), 14.0, egui::Rangef::new(base.y - 210.0, base.y - 110.0), 0.0, scrim);
    }
    let name_px = if narrow_hero { 34.0 } else { 58.0 };
    let max_text_w = (hero.width() - pad_x * 2.0).max(80.0);
    let name_g = widgets::galley_wrapped(ui, &a.name, theme::bold(name_px), Color32::WHITE, max_text_w, if narrow_hero { 2 } else { 1 });
    let name_bottom = base.y - if narrow_hero { 26.0 } else { 44.0 };
    ui.painter().with_clip_rect(hero.intersect(ui.clip_rect())).galley(pos2(base.x, (name_bottom - name_g.size().y).max(hero.top() + 12.0)), name_g, Color32::WHITE);
    if let Some(s) = a.subscribers {
        let sub_text = crate::tr!("status-subscribers", count = s, shown = crate::i18n::decimal(&compact(s)));
        let sub_g = widgets::galley(ui, &sub_text, theme::regular(14.0), theme::text_dim(), max_text_w);
        let sub_bottom = base.y - if narrow_hero { 4.0 } else { 18.0 };
        ui.painter().with_clip_rect(hero.intersect(ui.clip_rect())).galley(pos2(base.x, sub_bottom - sub_g.size().y), sub_g, theme::text_dim());
    }
    ui.add_space(18.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        play_pill(ui, acts, &Target::Artist(id.to_owned()), &header_tracks, &app.find, &app.page);
        if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() && !header_tracks.is_empty() {
            acts.push(Action::Shuffle(header_tracks.clone()));
        }
        if let Some(first) = header_tracks.first()
            && pill(ui, crate::tr!("ui-radio"), Some(icon::RADIO), false).clicked() {
                acts.push(Action::Radio(first.clone()));
            }
        // subscribe または unsubscribe が実行中は grey out されます。その間の click は数えられません。
        if a.channel_id.is_some()
            && ui.add_enabled_ui(!subscribing, |ui| pill(ui, if a.subscribed { crate::tr!("ui-subscribed") } else { crate::tr!("ui-subscribe") }, None, false)).inner.clicked()
        {
            acts.push(Action::Subscribe(!a.subscribed));
        }
    });
    if !top.is_empty() {
        ui.add_space(26.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(if uploaded { crate::tr!("nav-songs") } else { crate::tr!("nav-top-songs") }).font(theme::bold(24.0)).color(theme::text()));
            if let Some(pl) = &a.top_playlist {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if pill(ui, crate::tr!("nav-show-all"), None, false).clicked() {
                        acts.push(Action::Open(Target::Playlist(pl.clone())));
                    }
                });
            }
        });
        ui.add_space(12.0);
        let plays_col = top.iter().take(5).any(|t| t.plays.is_some());
        // sidebar の playlist へ drag できます。
        let list = egui::Id::unique(("artist-top", id));
        // 広いページでは2 column です。それを持つ theme においてです。
        let cols = crate::preset::active().app.top_songs_cols.clamp(1, 2) as usize;
        if cols == 2 && !uploaded && ui.available_width() >= 900.0 {
            let shown = top.len().min(8);
            ui.columns(2, |c| {
                for (i, t) in top.iter().enumerate().take(shown) {
                    c[i % 2].push_id(i, |ui| {
                        row_drag::grip(ui, drag, list, i, t);
                        let o = RowOpts { plays_col: false, ..rows.opts(&app.liked, t, None, true) };
                        if track_row(ui, t, &o, acts).clicked() {
                            acts.push(Action::Play(top.clone(), i));
                        }
                    });
                }
            });
        } else {
        for (i, t) in top.iter().enumerate().take(if uploaded { top.len() } else { 5 }) {
            // 独自の scope を持ち、拾われた row が単独で暗くなります。
            ui.push_id(i, |ui| {
                row_drag::grip(ui, drag, list, i, t);
                let o = RowOpts { plays_col, ..rows.opts(&app.liked, t, None, true) };
                if track_row(ui, t, &o, acts).clicked() {
                    acts.push(Action::Play(top.clone(), i));
                }
            });
        }
        }
        row_drag::carry(ui, drag, list);
    }
    card_row(ui, &format!("a-albums-{id}"), crate::tr!("nav-albums-singles"), &a.albums, acts);
    if !videos.is_empty() {
        cards_shelf(ui, &app.liked, acts, &format!("a-videos-{id}"), crate::tr!("nav-videos"), None, None, &videos);
    }
    // 保存したその artist の song です。explicit として非表示のものを除きます。
    let library: Vec<&Card> = a.library.iter().filter(|c| !matches!(&c.target, Target::Song(t) if !rows.shows(t))).collect();
    if !library.is_empty() {
        cards_shelf(ui, &app.liked, acts, &format!("a-lib-{id}"), crate::tr!("nav-from-library"), None, None, &library);
    }
    card_row(ui, &format!("a-pl-{id}"), crate::tr!("nav-featured-on"), &a.playlists, acts);
    card_row(ui, &format!("a-sim-{id}"), crate::tr!("nav-similar-artists"), &a.similar, acts);
    if let Some(d) = a.description.as_deref().filter(|d| !d.trim().is_empty()) {
        shelf_header(ui, crate::tr!("settings-about"), None, None, None);
        let trimmed = d.trim();
        let g = widgets::galley_wrapped(ui, trimmed, theme::regular(14.5), theme::text_dim(), ui.available_width().min(820.0), 8);
        let resp = ui.label(g.clone());
        if widgets::is_elided(&g, trimmed) {
            resp.on_hover_text(trimmed);
        }
    }
}

// ------------------------------------------------------------------ ライブラリ

fn library(app: &mut App, ui: &mut Ui, tab: LibTab, now: f64) {
    page_title(ui, tr!("nav-library"));
    ui.add_space(12.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 8.0);
        let podcasts = app.show_podcasts;
        for t in LibTab::ALL.into_iter().filter(|t| podcasts || *t != LibTab::Podcasts) {
            if chip(ui, t.label(), tab == t).clicked() {
                // tab はその場で切り替わります (history entry はありません)。現在のものは refresh されます。
                if tab == t {
                    app.refresh();
                } else {
                    app.page = Page::Library(t);
                    app.page_loaded();
                }
            }
        }
    });
    ui.add_space(12.0);
    // Downloads はこの computer 上にあります。それ以外は account のものです。
    if !app.logged_in && tab != LibTab::Downloads {
        ui.add_space(10.0);
        widgets::note(ui, crate::tr!("nav-library-sign-in"), egui::TextStyle::Body.resolve(ui.style()), theme::text_dim());
        ui.add_space(12.0);
        if pill(ui, crate::tr!("settings-sign-in-with-google"), Some(icon::CIRCLE_USER), true).clicked() {
            app.start_sign_in(ui.ctx());
        }
        return;
    }
    // `pinned` は Library › Playlists 上のもので、playlist が pin される場所です。
    let narrow = app.narrow;
    let grid = |ui: &mut Ui, cards: &[Card], order: &[usize], pinned: Option<&[String]>, acts: &mut Vec<Action>| {
        let g = arrive::group(ui, "library-grid");
        if narrow {
            // 画面幅の半分強の card の column が1つまたは2つで、app の他の場所の shelf が既に使っている量より
            // 少ない量しか使っていませんでした。代わりに、それらと同じ形状の単一の
            // scroll する row にします。
            h_scroll(ui, "library-grid", 0, order.len(), CARD, 20.0, false, |ui| {
                ui.spacing_mut().item_spacing.x = 20.0;
                for (k, &i) in order.iter().enumerate() {
                    let pin = pinned.map(|p| matches!(&cards[i].target, Target::Playlist(id) if p.contains(id)));
                    arrive::item(ui, g, k, 16.0, |ui| card(ui, &cards[i], CARD, false, pin, acts));
                }
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(20.0, 22.0);
                for (k, &i) in order.iter().enumerate() {
                    let pin = pinned.map(|p| matches!(&cards[i].target, Target::Playlist(id) if p.contains(id)));
                    arrive::item(ui, g, k, 16.0, |ui| card(ui, &cards[i], CARD, false, pin, acts));
                }
            });
        }
    };
    let rows = Rows::new(app, now);
    let plain = |_: usize, _: &Track| None;
    match tab {
        LibTab::History => {
            if app.history.is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let Some(h) = &app.history else { return };
            find_box_right(ui, &mut app.find, &mut app.selection, &app.page, h);
            ui.add_space(8.0);
            list(ui, &rows, &app.liked, h, true, plain, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
        }
        LibTab::Uploads => {
            let beside = ui.available_width() >= 720.0;
            if beside {
                ui.horizontal(|ui| {
                    if pill(ui, crate::tr!("nav-upload-music"), Some(icon::UPLOAD), true).clicked() {
                        app.pick_uploads(ui.ctx());
                    }
                    if app.uploads.as_ref().is_some_and(|u| !u.is_empty()) && pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                        app.actions.push(Action::Shuffle(app.uploads.clone().unwrap_or_default()));
                    }
                    if let Some(up) = &app.uploads {
                        find_box_right(ui, &mut app.find, &mut app.selection, &app.page, up);
                    }
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    if pill(ui, crate::tr!("nav-upload-music"), Some(icon::UPLOAD), true).clicked() {
                        app.pick_uploads(ui.ctx());
                    }
                    if app.uploads.as_ref().is_some_and(|u| !u.is_empty()) && pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                        app.actions.push(Action::Shuffle(app.uploads.clone().unwrap_or_default()));
                    }
                });
                if let Some(up) = &app.uploads && !up.is_empty() {
                    ui.add_space(8.0);
                    find_tools(ui, &mut app.find, &mut app.selection, &app.page, up, &[], false, false, &mut Vec::new(), false);
                }
            }
            ui.add_space(6.0);
            ui.label(RichText::new(crate::tr!("nav-upload-drop")).font(theme::regular(13.0)).color(theme::text_dim()));
            ui.add_space(12.0);
            if app.uploads.is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let Some(up) = &app.uploads else { return };
            if up.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new(crate::tr!("nav-no-uploads")).color(theme::text_dim()));
            }
            list(ui, &rows, &app.liked, up, true, plain, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
        }
        LibTab::Downloads => {
            let Some(songs) = &app.downloads else { return };
            let beside = ui.available_width() >= 860.0;
            if beside {
                ui.horizontal(|ui| {
                    if !songs.is_empty() {
                        if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                            app.actions.push(play_all(&app.find, &app.page, songs));
                        }
                        if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                            app.actions.push(Action::Shuffle(songs.clone()));
                        }
                    }
                    if pill(ui, crate::tr!("nav-open-folder"), Some(icon::FOLDER_OPEN), false).clicked() {
                        crate::downloads::open_folder();
                    }
                    if !songs.is_empty() {
                        select_pill(ui, &mut app.selection, &app.page);
                        find_box_right(ui, &mut app.find, &mut app.selection, &app.page, songs);
                    }
                });
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    if !songs.is_empty() {
                        if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                            app.actions.push(play_all(&app.find, &app.page, songs));
                        }
                        if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                            app.actions.push(Action::Shuffle(songs.clone()));
                        }
                    }
                    if pill(ui, crate::tr!("nav-open-folder"), Some(icon::FOLDER_OPEN), false).clicked() {
                        crate::downloads::open_folder();
                    }
                    if !songs.is_empty() {
                        select_pill(ui, &mut app.selection, &app.page);
                    }
                });
                if !songs.is_empty() {
                    ui.add_space(8.0);
                    find_tools(ui, &mut app.find, &mut app.selection, &app.page, songs, &[], false, false, &mut Vec::new(), false);
                }
            }
            // 横に並べ、280以上の幅に収まるだけ1行に配置します。
            let mut cancel = None;
            let (gap, full) = (8.0, ui.available_width());
            let cols = (((full + gap) / (280.0 + gap)).floor() as usize).max(1);
            let w = (full - gap * (cols - 1) as f32) / cols as f32;
            for line in app.download_runs.chunks(cols) {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for r in line {
                        if download_run(ui, r, run_thumbs(app, &r.key), w) {
                            cancel = Some(r.key.clone());
                        }
                    }
                });
            }
            if let Some(key) = cancel {
                app.actions.push(Action::CancelDownload(key));
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new(crate::tr!("nav-offline-downloads"))
                    .font(theme::regular(13.0))
                    .color(theme::text_dim()),
            );
            ui.add_space(12.0);
            if songs.is_empty() {
                ui.add_space(20.0);
                ui.label(RichText::new(crate::tr!("nav-no-downloads")).color(theme::text_dim()));
                return;
            }
            list(ui, &rows, &app.liked, songs, true, plain, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
        }
        // Liked Music と、library に保存された song です。任意の playlist と同様に保持されます。
        LibTab::Songs | LibTab::Saved => {
            let id = if tab == LibTab::Songs { super::LIKED_MUSIC } else { super::LIBRARY_SONGS };
            if app.opened(id).is_none() {
                placeholder(app, ui, now, 1, 48.0);
                return;
            }
            let more = app.receiving(id);
            let Some(o) = app.lists.get(id) else { return };
            app.find.hold(&app.page, !o.complete);
            let liked = &o.c.tracks;
            if liked.is_empty() && o.complete {
                ui.add_space(20.0);
                ui.label(RichText::new(crate::tr!("nav-empty")).color(theme::text_dim()));
            }
            if !liked.is_empty() {
                if ui.available_width() >= 760.0 {
                    ui.horizontal(|ui| {
                        if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                            app.actions.push(play_all(&app.find, &app.page, liked));
                        }
                        if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                            app.actions.push(Action::Shuffle(liked.clone()));
                        }
                        select_pill(ui, &mut app.selection, &app.page);
                        find_box_right(ui, &mut app.find, &mut app.selection, &app.page, liked);
                    });
                } else {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                        if pill(ui, crate::tr!("ui-play"), Some(icon::PLAY), true).clicked() {
                            app.actions.push(play_all(&app.find, &app.page, liked));
                        }
                        if pill(ui, crate::tr!("ui-shuffle"), Some(icon::SHUFFLE), false).clicked() {
                            app.actions.push(Action::Shuffle(liked.clone()));
                        }
                        select_pill(ui, &mut app.selection, &app.page);
                    });
                    ui.add_space(8.0);
                    find_tools(ui, &mut app.find, &mut app.selection, &app.page, liked, &[], false, false, &mut Vec::new(), false);
                }
                ui.add_space(10.0);
            }
            list(ui, &rows, &app.liked, liked, true, plain, ListCtx { sel: &mut app.selection, find: &app.find, drag: &mut app.row_drag, movable: false, page: &app.page, own: false }, &mut app.actions);
            if more {
                widgets::skeleton_rows(ui, now, 3);
            }
        }
        _ => {
            if app.library.is_none() {
                placeholder(app, ui, now, 2, CARD);
                return;
            }
            let Some(lib) = &app.library else { return };
            let cards = match tab {
                LibTab::Playlists => &lib.playlists,
                LibTab::Albums => &lib.albums,
                LibTab::Artists => &lib.artists,
                LibTab::Podcasts => &lib.podcasts,
                LibTab::Songs | LibTab::Saved | LibTab::History | LibTab::Uploads | LibTab::Downloads => unreachable!(),
            };
            let page = &app.page;
            ui.horizontal(|ui| {
                if tab == LibTab::Playlists && pill(ui, crate::tr!("ui-new-playlist"), None, false).clicked() {
                    app.actions.push(Action::NewPlaylist(Vec::new()));
                }
                if !cards.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| sort_pill(ui, &mut app.find, page));
                }
            });
            ui.add_space(14.0);
            let pinned = (tab == LibTab::Playlists).then_some(app.pinned.as_slice());
            let order = super::collections::pinned_first(pinned.unwrap_or_default(), cards, app.find.cards(page, cards));
            grid(ui, cards, &order, pinned, &mut app.actions);
        }
    }
}

// ------------------------------------------------------------------ 設定

/// Settings の category 群です。その sheet の側面に group ごとに一覧表示されます。
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SettingsTab {
    Playback,
    Sound,
    Equalizer,
    Lyrics,
    Videos,
    Content,
    Themes,
    Appearance,
    Mini,
    AppIcon,
    #[default]
    Account,
    Connections,
    Discord,
    General,
    Downloads,
    Shortcuts,
    Advanced,
    About,
}

/// category の row がその名前の横に表示するものです。icon font の glyph のいずれか、または Lucide の
/// outline で、font が持っていないものです。
enum TabIcon {
    Glyph(char),
    Path(&'static str),
}

/// Lucide 0.460 の outline (icon font と同様に ISC) です。その24単位の box 内の path data としてです。
mod tab_icons {
    pub const SLIDERS: &str = "M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M2 14h4M10 8h4M18 16h4";
    pub const CLAPPERBOARD: &str = "M20.2 6 3 11l-.9-2.4c-.3-1.1.3-2.2 1.3-2.5l13.5-4c1.1-.3 2.2.3 2.5 1.3ZM6.2 5.3l3.1 3.9M12.4 3.4l3.1 4M3 11h18v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z";
    pub const SHIELD: &str = "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z";
    pub const PALETTE: &str = "M12 2C6.5 2 2 6.5 2 12s4.5 10 10 10c.926 0 1.648-.746 1.648-1.688 0-.437-.18-.835-.437-1.125-.29-.289-.438-.652-.438-1.125a1.64 1.64 0 0 1 1.668-1.668h1.996c3.051 0 5.555-2.503 5.555-5.554C21.965 6.012 17.461 2 12 2zM13 6.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0M17 10.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0M8 7.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0M6 12.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0";
    pub const PAINTBRUSH: &str = "M14.622 17.897l-10.68-2.913M18.376 2.622a1 1 0 1 1 3.002 3.002L17.36 9.643a.5.5 0 0 0 0 .707l.944.944a2.41 2.41 0 0 1 0 3.408l-.944.944a.5.5 0 0 1-.707 0L8.354 7.348a.5.5 0 0 1 0-.707l.944-.944a2.41 2.41 0 0 1 3.408 0l.944.944a.5.5 0 0 0 .707 0zM9 8c-1.804 2.71-3.97 3.46-6.583 3.948a.507.507 0 0 0-.302.819l7.32 8.883a1 1 0 0 0 1.185.204C12.735 20.405 16 16.792 16 15";
    pub const IMAGE: &str = "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2zM7 9a2 2 0 1 0 4 0a2 2 0 1 0-4 0M21 15l-3.086-3.086a2 2 0 0 0-2.828 0L6 21";
    pub const GAMEPAD: &str = "M6 11h4M8 9v4M15 12h.01M18 10h.01M17.32 5H6.68a4 4 0 0 0-3.978 3.59c-.006.052-.01.101-.017.152C2.604 9.416 2 14.456 2 16a3 3 0 0 0 3 3c1 0 1.5-.5 2-1l1.414-1.414A2 2 0 0 1 9.828 16h4.344a2 2 0 0 1 1.414.586L17 18c.5.5 1 1 2 1a3 3 0 0 0 3-3c0-1.545-.604-6.584-.685-7.258-.007-.05-.011-.1-.017-.151A4 4 0 0 0 17.32 5z";
    pub const KEYBOARD: &str = "M10 8h.01M12 12h.01M14 8h.01M16 12h.01M18 8h.01M6 8h.01M7 16h10M8 12h.01M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z";
    pub const WRENCH: &str = "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z";
    pub const INFO: &str = "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0M12 16v-4M12 8h.01";
}

impl SettingsTab {
    /// 一覧表示される順序です。
    pub(super) const ALL: [Self; 18] = [
        Self::Playback,
        Self::Sound,
        Self::Equalizer,
        Self::Lyrics,
        Self::Videos,
        Self::Content,
        Self::Themes,
        Self::Appearance,
        Self::Mini,
        Self::AppIcon,
        Self::Account,
        Self::Connections,
        Self::Discord,
        Self::General,
        Self::Downloads,
        Self::Shortcuts,
        Self::Advanced,
        Self::About,
    ];

    /// その group の見出しの下にある category 群です。
    fn groups() -> [(&'static str, &'static [Self]); 4] {
        use SettingsTab::*;
        [
            (tr!("settings-group-listening"), &[Playback, Sound, Equalizer, Lyrics, Videos, Content]),
            (tr!("settings-group-look"), &[Themes, Appearance, Mini, AppIcon]),
            (tr!("settings-group-accounts"), &[Account, Connections, Discord]),
            (tr!("settings-group-app"), &[General, Downloads, Shortcuts, Advanced, About]),
        ]
    }

    /// iOS では表示するものがない desktop 専用 category です。浮かぶ mini player、
    /// Discord presence の連携、keyboard のない device 用の keyboard shortcuts、
    /// taskbar/menu entry の icon picker です (`settings_app_icon` 自体の note に既にある通り、
    /// これは Windows/Linux の desktop icon であり、iOS 独自の別 icon mechanism ではありません)。
    fn hidden_on_mobile(self) -> bool {
        (cfg!(target_os = "ios") || super::dev::simulate_ios()) && matches!(self, Self::Mini | Self::Discord | Self::Shortcuts | Self::AppIcon)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Playback => tr!("settings-playback"),
            Self::Sound => tr!("settings-sound"),
            Self::Equalizer => tr!("settings-equalizer"),
            Self::Lyrics => tr!("settings-lyrics"),
            Self::Videos => tr!("settings-music-videos"),
            Self::Content => tr!("settings-content-and-ratings"),
            Self::Themes => tr!("settings-themes"),
            Self::Appearance => tr!("settings-appearance"),
            Self::Mini => tr!("settings-mini-player"),
            Self::AppIcon => tr!("settings-app-icon"),
            Self::Account => tr!("settings-account"),
            Self::Connections => tr!("settings-connections"),
            // 名前です。その section 自体が持つものと同様です。
            Self::Discord => "Discord",
            Self::General => tr!("settings-general"),
            Self::Downloads => tr!("settings-downloads"),
            Self::Shortcuts => tr!("settings-keyboard-shortcuts"),
            Self::Advanced => tr!("settings-advanced"),
            Self::About => tr!("settings-about"),
        }
    }

    fn icon(self) -> TabIcon {
        use TabIcon::{Glyph, Path};
        match self {
            Self::Playback => Glyph(icon::PLAY),
            Self::Sound => Glyph(icon::VOLUME_2),
            Self::Equalizer => Path(tab_icons::SLIDERS),
            Self::Lyrics => Glyph(icon::MIC_VOCAL),
            Self::Videos => Path(tab_icons::CLAPPERBOARD),
            Self::Content => Path(tab_icons::SHIELD),
            Self::Themes => Path(tab_icons::PALETTE),
            Self::Appearance => Path(tab_icons::PAINTBRUSH),
            Self::Mini => Glyph(icon::PICTURE_IN_PICTURE),
            Self::AppIcon => Path(tab_icons::IMAGE),
            Self::Account => Glyph(icon::CIRCLE_USER),
            Self::Connections => Glyph(icon::LINK),
            Self::Discord => Path(tab_icons::GAMEPAD),
            Self::General => Glyph(icon::SETTINGS),
            Self::Downloads => Glyph(icon::DOWNLOAD),
            Self::Shortcuts => Path(tab_icons::KEYBOARD),
            Self::Advanced => Path(tab_icons::WRENCH),
            Self::About => Path(tab_icons::INFO),
        }
    }

    fn paint_icon(self, ui: &Ui, center: egui::Pos2, size: f32, color: Color32) {
        match self.icon() {
            TabIcon::Glyph(g) => widgets::icon_at(ui, center, g, size, color),
            TabIcon::Path(d) => super::vector::lucide(ui, d, center, size, color),
        }
    }
}

/// Settings の search box が探しているものです。描画中の frame に対するものです。Settings のみが
/// それを設定するため、他のページが借りる row や card はそのままです。
#[derive(Default)]
struct SettingsFilter {
    words: Vec<String>,
    /// 描画中の section と category です。各 row の text の一部として数えられます。
    section: String,
    tab: &'static str,
    /// これまでに表示されたものです。この section 内とページ全体です。
    in_section: usize,
    total: usize,
}

thread_local! {
    static FILTER: RefCell<SettingsFilter> = RefCell::default();
}

/// すべての単語が `text` またはその section 名に含まれます。`words` は lowercase です。
fn words_match(words: &[String], section: &str, text: &str) -> bool {
    let (section, text) = (section.to_lowercase(), text.to_lowercase());
    words.iter().all(|w| section.contains(w.as_str()) || text.contains(w.as_str()))
}

pub(super) fn filtering() -> bool {
    FILTER.with_borrow(|f| !f.words.is_empty())
}

/// 探しているものが `text` に含まれるかどうかで、表示済みとして数えられていません。
fn filter_hit(text: &str) -> bool {
    FILTER.with_borrow(|f| f.words.is_empty() || words_match(&f.words, &f.section, text))
}

/// `text` で説明されるものが表示されるかどうかです。search では数えられ、上にあるものから区切られます。
/// 間に入るはずだった row がそこにないためです。
pub(super) fn filter_show(ui: &mut Ui, text: &str) -> bool {
    if !filtering() {
        return true;
    }
    if !filter_hit(text) {
        return false;
    }
    let first = FILTER.with_borrow_mut(|f| {
        f.in_section += 1;
        f.total += 1;
        f.in_section == 1
    });
    if !first {
        divider_line(ui);
    }
    true
}

/// これより狭い window では Settings がそれを満たし、その category は独自のページになります。
const SETTINGS_NARROW: f32 = 860.0;
/// sheet の最大 size です。大きな monitor 用です。
const SETTINGS_NAV: f32 = 236.0;
const SETTINGS_HEAD: f32 = 56.0;
const SETTINGS_COLUMN: f32 = 760.0;
const SETTINGS_SEARCH_H: f32 = 34.0;

const SETTINGS_MAX: Vec2 = vec2(1180.0, 860.0);
/// Settings です。app の上に sheet として表示され、その category が側面に、選んだものが
/// その横にあります。`region` は player bar の上の window で、その下でも使用可能なままです。
pub(super) fn settings_sheet(app: &mut App, ctx: &egui::Context, region: Rect) {
    // 線形に fade します。ease すると、消える途中の大部分で画面に残ってしまいます。
    let e = theme::anim_bool_linear(ctx, "settings-sheet", app.settings_open, 0.16);
    if e <= 0.001 {
        // 再度開いた場合、狭い window は category の list から始まります。
        app.settings_page = false;
        return;
    }
    let words: Vec<String> = app.settings_query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    FILTER.set(SettingsFilter { words, ..Default::default() });
    let narrow = region.width() < SETTINGS_NARROW;
    // narrow mode です。sheet ではなく、window chrome の下でページ全体を満たします。
    let safe = super::safe_area::insets(ctx);
    let top = (if super::titlebar::custom() || cfg!(target_os = "macos") { 44.0_f32 } else { 16.0_f32 }).max(safe.top + 8.0);
    
    // narrow (任意の platform) または iOS では、settings は chrome の下の window 領域全体を占め、
    // popup sheet ではなくページ全体となります。
    let fullscreen = narrow;
    let sheet = if fullscreen {
        // chrome の下で全幅・全高です。fade animation はありません。
        region.with_min_y(region.top() + top)
    } else {
        let room = Rect::from_min_max(pos2(region.left() + 32.0, region.top() + top), pos2(region.right() - 32.0, region.bottom() - 20.0));
        Rect::from_center_size(room.center(), room.size().min(SETTINGS_MAX))
    };
    let sheet = sheet.translate(vec2(0.0, (1.0 - theme::ease_out(e)) * 14.0));
    // 下の content の上です (fullscreen の場合はまったくありません)。
    ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, egui::Id::unique("settings-sheet")));
    let mut scrim_clicked = false;
    egui::Area::new(egui::Id::unique("settings-sheet")).order(egui::Order::Middle)
        .fixed_pos(region.min).constrain(fullscreen).show(ctx, |ui| {
        ui.set_clip_rect(region);

        // app が透けて見え、暗くなります (fullscreen の場合はまったくありません)。
        if !fullscreen {
            scrim_clicked = ui.allocate_rect(region, Sense::click()).clicked();
            ui.painter().rect_filled(region, 0.0, theme::shade(0.45 * e));
            super::titlebar::drag_area(ui, Rect::from_min_size(region.min, vec2(region.width(), top)), "settings-scrim");
        } else {
            // iOS/narrow の fullscreen では、sheet は header title bar で drag できます。
            let drag_top = if cfg!(target_os = "ios") { 34.0 } else { top.max(44.0) };
            super::titlebar::drag_area(ui, Rect::from_min_size(region.min, vec2(region.width(), drag_top)), "settings-full-scrim");
        }
        // fullscreen と sheet の両 mode に opacity を適用します (macOS 用)。
        if !fullscreen || cfg!(target_os = "macos") {
            ui.multiply_opacity(e);
        }
        let frame = super::notes::surface();
        let [r, g, b, _] = frame.fill.to_srgba_unmultiplied();
        // fullscreen は端から端までで、その角を過ぎてページが見えることはありません。そのため、
        // popup sheet の丸い角ではなく、そこでは四角くなります。
        let radius = if fullscreen { egui::CornerRadius::ZERO } else { frame.corner_radius };
        let frame = frame.fill(Color32::from_rgb(r, g, b)).corner_radius(radius);
        // fullscreen は `sheet` だけでなく region 全体を描画し (click も受け付けます)
        // (header 自体の safe-area clearance のために上部から inset されています)。そうしないと、
        // `sheet` の上の strip からページが透けて見え、narrow な top bar 自体の
        // その下にある ☰ が tap を受け続けてしまいます。
        let backing = if fullscreen { region } else { sheet };
        ui.painter().add(if narrow { frame.shadow(egui::epaint::Shadow::NONE) } else { frame }.paint(backing));
        // sheet 上の click は sheet 自体のものです。
        ui.interact(backing, ui.scope_id().with("sheet"), Sense::click());
        let line = egui::Stroke::new(1.0, theme::glass(0.07));
        if narrow {
            settings_header(app, ui, Rect::from_min_size(sheet.min, vec2(sheet.width(), SETTINGS_HEAD)), true);
            ui.painter().hline(sheet.x_range(), sheet.top() + SETTINGS_HEAD, line);
            let below = sheet.with_min_y(sheet.top() + SETTINGS_HEAD + 1.0);
            if filtering() {
                let mut search = ui.new_child(egui::UiBuilder::new().max_rect(below.shrink2(vec2(16.0, 12.0))).layout(egui::Layout::top_down(egui::Align::Min)));
                settings_search(app, &mut search);
                let rest = below.with_min_y(search.min_rect().bottom() + 6.0);
                settings_body(app, ui, rest);
            } else {
                // 選んだ category は、list の上を右からそのページを押し込み、
                // list は左へ slide out します。back chevron または edge swipe
                // (`edge_swipe::back`、drawer がこの端で使ったのと同じ gesture) で
                // 逆方向に戻ります。`0` は list、`1` はページです。
                let slide = theme::anim_bool(ctx, "settings-page-slide", app.settings_page, 0.3);
                let w = below.width();
                ui.set_clip_rect(below.intersect(ui.clip_rect()));
                if slide < 0.999 {
                    let nav_rect = below.translate(vec2(-w * slide, 0.0));
                    let mut search = ui.new_child(egui::UiBuilder::new().max_rect(nav_rect.shrink2(vec2(16.0, 12.0))).layout(egui::Layout::top_down(egui::Align::Min)));
                    settings_search(app, &mut search);
                    let rest = nav_rect.with_min_y(search.min_rect().bottom() + 6.0);
                    settings_nav(app, &mut ui.new_child(egui::UiBuilder::new().max_rect(rest.shrink2(vec2(10.0, 0.0)))), true);
                }
                if slide > 0.001 {
                    let body_rect = below.translate(vec2(w * (1.0 - slide), 0.0));
                    settings_body(app, ui, body_rect);
                }
            }
        } else {
            let nav = sheet.with_max_x(sheet.left() + SETTINGS_NAV);
            let rr = egui::CornerRadius { nw: radius.nw, sw: radius.sw, ne: 0, se: 0 };
            ui.painter().rect_filled(nav, rr, theme::glass(0.03));
            ui.painter().vline(nav.right(), nav.y_range(), line);
            let mut side = ui.new_child(egui::UiBuilder::new().max_rect(nav.shrink2(vec2(12.0, 14.0))).layout(egui::Layout::top_down(egui::Align::Min)));
            settings_search(app, &mut side);
            side.add_space(6.0);
            settings_nav(app, &mut side, false);
            let main = sheet.with_min_x(nav.right() + 1.0);
            settings_header(app, ui, Rect::from_min_size(main.min, vec2(main.width(), SETTINGS_HEAD)), false);
            ui.painter().hline(main.x_range(), main.top() + SETTINGS_HEAD, line);
            settings_body(app, ui, main.with_min_y(main.top() + SETTINGS_HEAD + 1.0));
        }
        if scrim_clicked {
            app.settings_open = false;
        }
    });
    FILTER.take();
}

/// Settings のページ本体です。通常のページ遷移 (`Page::Settings`) で開き、
/// ページの領域全体を使います。以前はページの上の sheet として表示されて
/// いましたが、その構造では player bar のノブより上に来たり、Now playing
/// から戻る際に fade が掛かったりしたため、ページとして実装し直しました。
/// 開いている category や検索語句などの状態は App 側に保持され、ページを
/// 離れて戻っても維持されます (検索語句は他のページと同様、遷移時に
/// `page_loaded` で消去されます)。レイアウトは sheet 時代と同じ2形態で、
/// 狭い場合は category の list と detail が横に slide し、広い場合は
/// 左に nav、右に本体を置きます。本体の scroll は `settings_body` 側の
/// scroll area が担うため、page 用の scroll area には入れません。
fn settings_page(app: &mut App, ui: &mut Ui) {
    let region = ui.max_rect();
    let words: Vec<String> = app.settings_query.to_lowercase().split_whitespace().map(str::to_owned).collect();
    FILTER.set(SettingsFilter { words, ..Default::default() });
    let narrow = region.width() < SETTINGS_NARROW;
    // ページの土台は sheet 時代の surface と同じ色で、領域全体を覆う。
    let frame = super::notes::surface();
    let [r, g, b, _] = frame.fill.to_srgba_unmultiplied();
    ui.painter().rect_filled(region, 0.0, Color32::from_rgb(r, g, b));
    let line = egui::Stroke::new(1.0, theme::glass(0.07));
    if narrow {
        settings_header(app, ui, Rect::from_min_size(region.min, vec2(region.width(), SETTINGS_HEAD)), true);
        ui.painter().hline(region.x_range(), region.top() + SETTINGS_HEAD, line);
        let below = region.with_min_y(region.top() + SETTINGS_HEAD + 1.0);
        if filtering() {
            let mut search = ui.new_child(egui::UiBuilder::new().max_rect(below.shrink2(vec2(16.0, 12.0))).layout(egui::Layout::top_down(egui::Align::Min)));
            settings_search(app, &mut search);
            let rest = below.with_min_y(search.min_rect().bottom() + 6.0);
            settings_body(app, ui, rest);
        } else {
            // 選んだ category は、list の上を右からそのページを押し込み、
            // list は左へ slide out します。back chevron または edge swipe で
            // 逆方向に戻ります。`0` は list、`1` はページです。
            let slide = theme::anim_bool(ui.ctx(), "settings-page-slide", app.settings_page, 0.3);
            let w = below.width();
            ui.set_clip_rect(below.intersect(ui.clip_rect()));
            if slide < 0.999 {
                // 一覧側 (検索と category の nav) の左右の余白も、本文
                // (`settings_body`) と同じく画面基準で揃えます。page 領域は
                // frame 余白の分だけ左が内側から始まり、右端は画面端まで
                // 届くため、そのまま対称に縮めると右だけが詰まります。
                // 左の寄りと同量だけ右端を内側へ寄せた矩形を基準にして、
                // 従来の縮小を掛けます。背景塗りの範囲は変えません。
                let viewport = ui.ctx().viewport_rect();
                let left_gap = below.left() - viewport.left();
                let list = if super::shell::ios_ui() && below.right() >= viewport.right() - 0.5 && left_gap > 0.0 && left_gap <= 40.0 { below.with_max_x(below.right() - left_gap) } else { below };
                let nav_rect = list.translate(vec2(-w * slide, 0.0));
                let mut search = ui.new_child(egui::UiBuilder::new().max_rect(nav_rect.shrink2(vec2(16.0, 12.0))).layout(egui::Layout::top_down(egui::Align::Min)));
                settings_search(app, &mut search);
                let rest = nav_rect.with_min_y(search.min_rect().bottom() + 6.0);
                settings_nav(app, &mut ui.new_child(egui::UiBuilder::new().max_rect(rest.shrink2(vec2(10.0, 0.0)))), true);
            }
            if slide > 0.001 {
                let body_rect = below.translate(vec2(w * (1.0 - slide), 0.0));
                settings_body(app, ui, body_rect);
            }
        }
    } else {
        let nav = region.with_max_x(region.left() + SETTINGS_NAV);
        ui.painter().rect_filled(nav, 0.0, theme::glass(0.03));
        ui.painter().vline(nav.right(), nav.y_range(), line);
        let mut side = ui.new_child(egui::UiBuilder::new().max_rect(nav.shrink2(vec2(12.0, 14.0))).layout(egui::Layout::top_down(egui::Align::Min)));
        settings_search(app, &mut side);
        side.add_space(6.0);
        settings_nav(app, &mut side, false);
        let main = region.with_min_x(nav.right() + 1.0);
        settings_header(app, ui, Rect::from_min_size(main.min, vec2(main.width(), SETTINGS_HEAD)), false);
        ui.painter().hline(main.x_range(), main.top() + SETTINGS_HEAD, line);
        settings_body(app, ui, main.with_min_y(main.top() + SETTINGS_HEAD + 1.0));
    }
    FILTER.take();
}

/// 表示中のものの上です。どこにあり、何がそれを閉じるかです。ここで変更された settings が待つ restart は
/// その中の button であり、そのためにページ上の何も動きません。
fn settings_header(app: &mut App, ui: &mut Ui, rect: Rect, narrow: bool) {
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(vec2(if narrow { 10.0 } else { 24.0 }, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let page = if filtering() { tr!("settings-search-results") } else { app.settings_tab.label() };
    if !narrow {
        row.label(RichText::new(tr!("settings-title")).font(theme::regular(14.5)).color(theme::text_dim()));
        widgets::icon_at(&row, pos2(row.cursor().left() + 11.0, rect.center().y), icon::CHEVRON_RIGHT, 14.0, theme::text_faint());
        row.add_space(22.0);
        row.label(RichText::new(page).font(theme::semibold(14.5)).color(theme::text()));
    } else if app.settings_page && !filtering() {
        if widgets::icon_button(&mut row, icon::CHEVRON_LEFT, 18.0, crate::tr!("nav-back"), false).clicked() {
            app.settings_page = false;
        }
        row.label(RichText::new(page).font(theme::bold(17.0)).color(theme::text()));
    } else {
        row.add_space(6.0);
        row.label(RichText::new(tr!("settings-title")).font(theme::bold(19.0)).color(theme::text()));
    }
    row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if widgets::icon_button(ui, icon::X, 16.0, crate::tr!("ui-close"), false).clicked() {
            app.leave_settings();
        }
        let why = restart_reasons(app);
        if !why.is_empty() {
            ui.add_space(6.0);
            if pill(ui, tr!("settings-restart-to-apply"), None, true).on_hover_text(why.join("\n\n")).clicked() {
                app.restart(ui.ctx());
            }
        }
    });
}

/// 次回起動時から有効になる変更です。各項目が述べる通りです。
fn restart_reasons(app: &App) -> Vec<&'static str> {
    use super::mini;
    use crate::renderer::{self, Renderer};
    let dir = app.backend.data_dir();
    let opengl = renderer::active() == Renderer::OpenGl;
    let mut why = Vec::new();
    if crate::i18n::resolve(app.language.as_deref()) != crate::i18n::current() {
        why.push(tr!("settings-language-restart-desc"));
    }
    // Wayland window は minimize のみ可能で、自ら戻ることはできません。次回
    // 起動時からは、代わりに app は X11 window を開きます。これが on の間です。
    if app.close_to_tray && crate::wayland_window() {
        why.push(tr!("settings-close-to-tray-restart-desc"));
    }
    if cfg!(target_os = "linux") && super::titlebar::Choice::load(dir).own_here() != super::titlebar::custom() && std::env::var_os("YTM_NATIVE_TITLEBAR").is_none() {
        why.push(tr!("settings-title-bar-restart-desc"));
    }
    if app.wgpu_renderer != (renderer::active() == Renderer::Wgpu) {
        why.push(tr!("settings-renderer-restart-desc"));
    }
    #[cfg(windows)]
    if app.disable_rtss != crate::rtss::active() {
        why.push(tr!("settings-rtss-restart-desc"));
    }
    // window の type は次回起動時から従います (Close to tray のものが on の場合をカバーします)。
    if crate::wayland_session() && app.mini_x11 == crate::wayland_window() && !app.close_to_tray {
        why.push(tr!("settings-keep-on-top-wayland-restart-desc"));
    }
    if opengl && mini::pill_saved(dir) != mini::pill_active() {
        why.push(tr!("settings-pill-mini-player-restart-desc"));
    }
    if opengl && crate::backdrop::supported() && crate::backdrop::load(dir) != crate::backdrop::active() {
        why.push(tr!("settings-window-material-restart-desc"));
    }
    if app.proxy_saved != *crate::proxy::active() {
        why.push(tr!("settings-proxy-restart-desc"));
    }
    why
}

/// 表示中の settings です。`rect` の中央を下る column 内にあります。search では、一致する
/// すべてのものです。
fn settings_body(app: &mut App, ui: &mut Ui, rect: Rect) {
    // 本文の左右の余白を揃えます。page 領域は CentralPanel の frame 余白の
    // 分だけ左が内側から始まりますが (狭い幅では 16)、右端は window の端
    // まで届くため、そのまま幅全体を使うと右の余白だけがなくなります。
    // 右端が viewport の右端に達している場合は、左の余白と同量を右にも
    // 確保します。横 slide の途中では、右へはみ出した分を差し引いて
    // 到着後の余白を求めるため、slide 中も余白は一定です。左に nav が
    // 並ぶ広い幅では左の差分は余白ではないため、対象外です。
    let viewport = ui.ctx().viewport_rect();
    let over = rect.right() - viewport.right();
    let left_gap = (rect.left() - viewport.left()) - over.max(0.0);
    let rect = if super::shell::ios_ui() && over >= -0.5 && left_gap > 0.0 && left_gap <= 40.0 { rect.with_max_x(rect.right() - left_gap) } else { rect };
    let mut area = egui::ScrollArea::vertical().id_salt(("settings", if filtering() { None } else { Some(app.settings_tab.label()) })).auto_shrink(false);
    // 開発用 hook です。YTM_SCROLL=<px> でページの scroll を固定し、下部 section の screenshot 用に使います。
    if let Some(y) = super::dev_var("YTM_SCROLL").and_then(|v| v.parse::<f32>().ok()) {
        area = area.vertical_scroll_offset(y);
    }
    let mut column = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
    column.set_clip_rect(rect.intersect(ui.clip_rect()));
    area.show_viewport(&mut column, |ui, viewport| {
        // iOS は与えられた領域の幅全体を使います (左右の余白は `settings_body` の
        // 冒頭で揃えてあります)。デスクトップは従来どおり最大幅を持つ中央寄せの column です。
        let w = ui.available_width();
        let mut content = |ui: &mut Ui| {
        if filtering() {
            for tab in SettingsTab::ALL.into_iter().filter(|t| !t.hidden_on_mobile()) {
                FILTER.with_borrow_mut(|f| f.tab = tab.label());
                settings_tab(app, ui, tab);
            }
            if FILTER.with_borrow(|f| f.total == 0) {
                ui.add_space(40.0);
                ui.label(RichText::new(tr!("settings-no-match", query = app.settings_query.trim())).font(theme::regular(14.0)).color(theme::text_dim()));
            }
        } else {
            FILTER.with_borrow_mut(|f| f.tab = app.settings_tab.label());
            settings_tab(app, ui, app.settings_tab);
        }
        ui.add_space(32.0);
        };
        if super::shell::ios_ui() {
            ui.set_width(w);
            content(ui);
        } else {
            let margin = if w < 480.0 { 28.0 } else { 48.0 };
            let col = (w - margin).clamp(0.0, SETTINGS_COLUMN);
            let side = ((w - col) / 2.0).min(127.0) as i8;
            egui::Frame::new().inner_margin(egui::Margin { left: side, right: side, top: 0, bottom: 0 }).show(ui, |ui| {
                ui.set_width(col);
                content(ui);
            });
        }
        // search の結果は入力されたものに従います。
        if !filtering() {
            // room 自体の spacing が占める分も数えられます。短いページは scroll しません。
            let h = ui.min_rect().height() + ui.spacing().item_spacing.y;
            let room = settle_room(ui.ctx(), viewport.bottom() - h, (viewport.height() - h).max(0.0), h);
            if room > 0.0 {
                ui.add_space(room);
            }
        }
    });
}

/// settings の下の空き room です。現在の高さは `h` です。section が折りたたまれる場合 (Discord のものなど、
/// off にされた場合) に scroll down している間です。ページが縮む間、scroll された位置に留まるために必要なすべての room (`needed`) を確保し、
/// section は pointer の下で折りたたまれ、ページが下に引かれるのではありません。その後徐々に減り、ページはその末尾へ滑ります。
/// `fill` は window より短いページを埋めるだけのもので、何も移動させないため、
/// glide の一部ではありません。
/// glide の一部ではありません。
fn settle_room(ctx: &egui::Context, needed: f32, fill: f32, h: f32) -> f32 {
    #[derive(Clone, Copy, Default)]
    struct Settle {
        h: f32,
        /// ページを元の位置に保持する room です。`fill` を過ぎた分です。
        scroll: f32,
        since: f64,
    }
    const SECS: f64 = 0.45;
    let id = egui::Id::unique("settings-settle");
    let now = ctx.input(|i| i.time);
    let mut s = ctx.data(|d| d.get_temp::<Settle>(id)).unwrap_or_default();
    let needed = needed.max(0.0);
    if h < s.h - 0.5 {
        s.scroll = (needed - fill).max(0.0);
        s.since = now;
    }
    s.h = h;
    ctx.data_mut(|d| d.insert_temp(id, s));
    let t = ((now - s.since) / theme::secs(SECS)) as f32;
    // その間に scroll して戻ると、より早く戻ります。
    let room = (fill + s.scroll * (1.0 - theme::ease_in_out(t.clamp(0.0, 1.0)))).min(needed);
    if t < 1.0 && s.scroll > 0.0 {
        ctx.request_repaint();
    }
    room
}

/// category を選ぶと search は終了します。それは探していた行き先です。
fn settings_open(app: &mut App, tab: SettingsTab) {
    app.settings_tab = tab;
    app.settings_query.clear();
    app.settings_page = true;
}

fn settings_tab(app: &mut App, ui: &mut Ui, tab: SettingsTab) {
    match tab {
        SettingsTab::Playback => {
            settings_playback(app, ui);
            settings_tempo(app, ui);
        }
        SettingsTab::Sound => settings_sound(app, ui),
        SettingsTab::Equalizer => settings_equalizer(app, ui),
        SettingsTab::Lyrics => settings_lyrics(app, ui),
        SettingsTab::Videos => settings_videos(app, ui),
        SettingsTab::Content => settings_content(app, ui),
        SettingsTab::Themes => settings_themes(app, ui),
        SettingsTab::Appearance => settings_appearance(app, ui),
        SettingsTab::Mini => settings_mini(app, ui),
        SettingsTab::AppIcon => settings_app_icon(app, ui),
        SettingsTab::Account => settings_account(app, ui),
        SettingsTab::Connections => {
            settings_connections(app, ui);
            super::transfer::settings_section(app, ui);
        }
        SettingsTab::Discord => super::presence::settings(app, ui),
        SettingsTab::General => {
            settings_language(app, ui);
            settings_song_info(app, ui);
            // ウィンドウに関する section はスマートフォン表示では丸ごと出さない。
            if !super::shell::sidebar_narrow(ui.ctx()) && !(cfg!(target_os = "ios") || super::dev::simulate_ios()) {
                settings_window(app, ui);
            }
        }
        SettingsTab::Downloads => settings_downloads(app, ui),
        SettingsTab::Shortcuts => {
            super::hotkeys::settings_section(app, ui);
            settings_shortcuts(ui);
        }
        SettingsTab::Advanced => {
            settings_advanced(app, ui);
            settings_section(ui, tr!("settings-network"), None, None, |ui| network(app, ui));
            // 最後です。ほとんどの app がそうしているようにです。
            settings_storage(app, ui);
        }
        SettingsTab::About => {
            settings_updates(app, ui);
            settings_about(app, ui);
            if !filtering() {
                settings_sign_off(app, ui);
            }
        }
    }
}

/// その group の見出しの下にある category 群です。`chevrons` は狭い window の list で、
/// 各 category が独自のページとして開きます。
fn settings_nav(app: &mut App, ui: &mut Ui, chevrons: bool) {
    let accent = app.accent_color();
    let mut pick = None;
    egui::ScrollArea::vertical().id_salt("settings-nav").auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        for (i, (group, tabs)) in SettingsTab::groups().into_iter().enumerate() {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), if i == 0 { 24.0 } else { 34.0 }), Sense::hover());
            ui.painter().text(pos2(rect.left() + 10.0, rect.bottom() - 7.0), Align2::LEFT_BOTTOM, group, theme::semibold(12.0), theme::text_faint());
            for &tab in tabs {
                if tab.hidden_on_mobile() {
                    continue;
                }
                let selected = !chevrons && !filtering() && tab == app.settings_tab;
                if settings_nav_row(ui, tab, selected, chevrons, accent).clicked() {
                    pick = Some(tab);
                }
            }
        }
        ui.add_space(10.0);
    });
    if let Some(t) = pick {
        settings_open(app, t);
    }
}

fn settings_nav_row(ui: &mut Ui, tab: SettingsTab, selected: bool, chevron: bool, accent: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), if chevron { 44.0 } else { 32.0 }), Sense::click());
    let resp = named(resp, tab.label()).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.15);
    if h + s > 0.0 {
        ui.painter().rect_filled(rect, 8.0, theme::glass(0.05 * h + 0.09 * s));
    }
    let color = theme::lerp_color(theme::text_dim(), theme::text(), h.max(s));
    tab.paint_icon(ui, pos2(rect.left() + 20.0, rect.center().y), 16.0, theme::lerp_color(color, accent, s));
    let label = ui.painter().with_clip_rect(rect.shrink(2.0).intersect(ui.clip_rect()));
    label.text(pos2(rect.left() + 40.0, rect.center().y), Align2::LEFT_CENTER, tab.label(), theme::semibold(13.5), color);
    if chevron {
        widgets::icon_at(ui, pos2(rect.right() - 16.0, rect.center().y), icon::CHEVRON_RIGHT, 15.0, theme::text_faint());
    }
    resp
}

fn settings_search(app: &mut App, ui: &mut Ui) {
    let (rect, field) = ui.allocate_exact_size(vec2(ui.available_width(), SETTINGS_SEARCH_H), Sense::click());
    let field = field.on_hover_cursor(egui::CursorIcon::Text);
    ui.painter().rect_filled(rect, 9.0, theme::glass(0.07));
    widgets::icon_at(ui, pos2(rect.left() + 16.0, rect.center().y), icon::SEARCH, 14.0, theme::text_dim());
    let clearable = !app.settings_query.is_empty();
    let end = rect.right() - if clearable { 32.0 } else { 34.0 };
    let inner = Rect::from_min_max(pos2(rect.left() + 31.0, rect.top() + 3.0), pos2(end, rect.bottom() - 3.0));
    let edit = ui.put(
        inner,
        egui::TextEdit::singleline(&mut app.settings_query)
            .id(egui::Id::unique("settings-search"))
            .hint_text(widgets::ui_text(tr!("settings-search-box"), egui::TextStyle::Body.resolve(ui.style()), theme::text_faint()))
            .font(theme::regular(13.5))
            .frame(egui::Frame::NONE)
            .align(Align2::LEFT_CENTER)
            .desired_width(inner.width()),
    );
    if clearable {
        let x = Rect::from_center_size(pos2(rect.right() - 17.0, rect.center().y), Vec2::splat(24.0));
        let resp = named(ui.interact(x, ui.scope_id().with("settings-clear"), Sense::click()), tr!("settings-clear")).on_hover_cursor(egui::CursorIcon::PointingHand);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
        if h > 0.0 {
            ui.painter().circle_filled(x.center(), 12.0, theme::glass(0.10 * h));
        }
        widgets::icon_at(ui, x.center(), icon::X, 13.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
        if resp.clicked() {
            app.settings_query.clear();
            edit.request_focus();
        }
    } else if !edit.has_focus() && !super::shell::sidebar_narrow(ui.ctx()) && !(cfg!(target_os = "ios") || super::dev::simulate_ios()) {
        // `/` は search box へ移動します。web と同様です。
        // スマートフォン表示では keyboard がないため、この hint は出さない。
        let key = Rect::from_center_size(pos2(rect.right() - 17.0, rect.center().y), vec2(18.0, 18.0));
        ui.painter().rect_stroke(key, 4.0, egui::Stroke::new(1.0, theme::glass(0.16)), egui::StrokeKind::Inside);
        ui.painter().text(key.center(), Align2::CENTER_CENTER, "/", theme::semibold(11.0), theme::text_faint());
    }
    if field.clicked() || (!ui.ctx().egui_wants_keyboard_input() && ui.input(|i| i.key_pressed(egui::Key::Slash))) {
        edit.request_focus();
    }
    // Esc は text box から focus を外します。この box も clear します。
    if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        app.settings_query.clear();
    }
}


/// Settings › Account です。sign in と sign out、どの channel を使うかです。
fn settings_account(app: &mut App, ui: &mut Ui) {
    let busy = app.signing_in.load(Ordering::Relaxed);
    let (mut sign_in, mut sign_out) = (false, false);
    // Settings が表示されている間、時々再度問い合わせます。問い合わせが失敗した場合、またはその後に channel が作られた場合です。
    let now = ui.input(|i| i.time);
    if app.logged_in && app.channels_asked.is_none_or(|at| now - at > 60.0) {
        app.channels_asked = Some(now);
        app.backend.request(crate::backend::Req::Channels);
    }
    settings_section(ui, tr!("settings-account"), None, None, |ui| {
        if app.logged_in {
            let name = app.account_name.clone().unwrap_or_else(|| "YouTube Music".to_owned());
            let desc = if cfg!(windows) { tr!("settings-signed-in-desc") } else { tr!("settings-signed-in-desc-system") };
            setting_row(ui, &name, Some(desc), |ui| {
                sign_out = pill(ui, tr!("settings-sign-out"), Some(icon::LOG_OUT), false).clicked();
            });
            // 1つある場合も同様で、使用中のものがそれでない場合です (その後に削除された brand channel)。
            if app.channels.as_ref().is_some_and(|c| c.list.len() > 1 || !c.list.iter().any(|l| l.page_id == c.current)) {
                divider(ui);
                setting_row(ui, tr!("settings-channel"), Some(tr!("settings-channel-desc")), |ui| {
                    channel_picker(app, ui);
                });
            }
        } else {
            setting_row(ui, tr!("settings-not-signed-in"), Some(tr!("settings-not-signed-in-desc")), |ui| {
                if busy {
                    widgets::loader(ui);
                } else {
                    sign_in = pill(ui, tr!("settings-sign-in-with-google"), Some(icon::CIRCLE_USER), true).clicked();
                }
            });
        }
    });
    if busy && !filtering() {
        ui.add_space(6.0);
        widgets::note(ui, tr!("settings-sign-in-finish"), theme::regular(12.5), theme::text_dim());
    }
    if sign_in {
        app.start_sign_in(ui.ctx());
    }
    if sign_out {
        app.settle_now();
        app.backend.request(crate::backend::Req::Logout);
    }
}

fn channel_picker(app: &mut App, ui: &mut Ui) {
    let Some(crate::backend::Channels { list, current, epoch }) = &app.channels else { return };
    // brand channel はしばしば account の名前を持ちます。handle、または "No channel" (
    // YouTube の switcher が述べるように) でそれらを区別します。
    let label = |c: &crate::ytm::Channel| match (&c.handle, c.has_channel) {
        (Some(h), _) => format!("{} ({h})", c.name),
        (None, false) => tr!("settings-no-channel", name = c.name.as_str()),
        (None, true) => c.name.clone(),
    };
    // button はより狭いです。そこでは handle だけで十分です。
    let shown = match list.iter().find(|c| c.page_id == *current) {
        Some(c) => c.handle.clone().unwrap_or_else(|| label(c)),
        None => tr!("settings-another-channel").to_owned(),
    };
    // transfer は新しい channel として続行されます。
    if app.transfer.running() {
        widgets::note(ui, tr!("settings-channel-not-during-transfer"), theme::regular(13.0), theme::text_dim());
        return;
    }
    let switching = app.switching_to.is_some();
    let btn = dropdown_button(ui, if switching { tr!("settings-switching") } else { &shown }, 220.0, tr!("settings-channel"));
    let mut pick = None;
    widgets::menu_popup(&btn).show(|ui| {
        widgets::menu_body(ui, 300.0);
        dropdown_list(ui, 320.0, |ui| {
            for c in list {
                if option_row(ui, &label(c), c.page_id == *current).clicked() {
                    pick = Some(c.clone());
                    ui.close();
                }
            }
        });
    });
    if let Some(c) = pick.filter(|c| c.page_id != *current && !switching) {
        app.switching_to = Some(label(&c));
        let epoch = *epoch;
        app.settle_now();
        app.backend.request(crate::backend::Req::SwitchChannel { page_id: c.page_id, epoch });
    }
}

/// Settings › Playback です。
fn settings_playback(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-playback"), None, None, |ui| {
        setting_row(ui, tr!("settings-autoplay"), Some(tr!("settings-autoplay-desc")), |ui| {
            toggle(ui, &mut app.autoplay, tr!("settings-autoplay"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-smart-shuffle"), Some(tr!("settings-smart-shuffle-desc")), |ui| {
            if toggle(ui, &mut app.smart_shuffle, tr!("settings-smart-shuffle")).changed() {
                if app.smart_shuffle {
                    app.smart_mix();
                } else {
                    app.queue.drop_mixed();
                }
            }
        });
        divider(ui);
        // crossfade が on の間は off です (off として表示されます)。song は end to end で繋がるのではなく overlap します。
        ui.add_enabled_ui(!app.crossfade, |ui| {
            setting_row(ui, tr!("settings-gapless-playback"), Some(tr!("settings-gapless-playback-desc")), |ui| {
                let mut on = !app.crossfade && app.gapless;
                if toggle(ui, &mut on, tr!("settings-gapless-playback")).changed() {
                    app.gapless = on;
                    app.set_gapless();
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-crossfade-songs"), Some(tr!("settings-crossfade-songs-desc")), |ui| {
            if toggle(ui, &mut app.crossfade, tr!("settings-crossfade-songs")).changed() {
                app.set_crossfade();
            }
        });
        if app.crossfade {
            divider(ui);
            setting_row_wide(ui, tr!("settings-crossfade-length"), None, SLIDER_W, |ui| {
                if seconds_slider(ui, &mut app.crossfade_secs, 1..=super::CROSSFADE_MAX, tr!("settings-crossfade-length")).changed() {
                    app.set_crossfade();
                }
            });
            divider(ui);
            setting_row(ui, tr!("settings-crossfade-when-skipping"), Some(tr!("settings-crossfade-when-skipping-desc")), |ui| {
                toggle(ui, &mut app.crossfade_skips, tr!("settings-crossfade-when-skipping"));
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-skip-silence"), Some(tr!("settings-skip-silence-desc")), |ui| {
            if toggle(ui, &mut app.skip_silence, tr!("settings-skip-silence")).changed() {
                app.audio.set_skip_silence(app.skip_silence);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-keep-screen-on"), Some(tr!("settings-keep-screen-on-desc")), |ui| {
            toggle(ui, &mut app.keep_screen_on, tr!("settings-keep-screen-on"));
        });
    });
}

/// Settings › Content & ratings です。何が表示され、like や dislike が何をするかです。
fn settings_content(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-content"), None, None, |ui| {
        setting_row(ui, tr!("settings-hide-explicit-songs"), Some(tr!("settings-hide-explicit-songs-desc")), |ui| {
            if toggle(ui, &mut app.hide_explicit, tr!("settings-hide-explicit-songs")).changed() {
                app.set_hide_explicit();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-show-podcasts"), Some(tr!("settings-show-podcasts-desc")), |ui| {
            if toggle(ui, &mut app.show_podcasts, tr!("settings-show-podcasts")).changed() {
                app.set_show_podcasts();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-show-comments"), Some(tr!("settings-show-comments-desc")), |ui| {
            if toggle(ui, &mut app.show_comments, tr!("settings-show-comments")).changed() && !app.show_comments && app.np_tab == super::NpTab::Comments {
                app.np_tab = super::NpTab::Art;
            }
        });
        divider(ui);
        // 非表示が on の場合のみです。それまでは off です (off として表示されます)。
        ui.add_enabled_ui(app.hide_explicit, |ui| {
            setting_row(ui, tr!("settings-use-youtubes-restricted-mode"), Some(tr!("settings-use-youtubes-restricted-mode-desc")), |ui| {
                let mut on = app.hide_explicit && app.restricted_mode;
                if toggle(ui, &mut on, tr!("settings-use-youtubes-restricted-mode")).changed() {
                    app.restricted_mode = on;
                    app.set_hide_explicit();
                }
            });
        });
    });
    settings_section(ui, tr!("settings-song-ratings"), None, None, |ui| {
        let ratings = &mut app.rating_settings;
        for (i, (title, description, value)) in [
            (tr!("settings-ratings-player-button"), tr!("settings-ratings-player-button-desc"), &mut ratings.player_button),
            (tr!("settings-ratings-list-icons"), tr!("settings-ratings-list-icons-desc"), &mut ratings.list_icons),
            (tr!("settings-ratings-dim-disliked"), tr!("settings-ratings-dim-disliked-desc"), &mut ratings.dim_disliked),
            (tr!("settings-ratings-skip-disliked"), tr!("settings-ratings-skip-disliked-desc"), &mut ratings.skip_disliked),
            (tr!("settings-ratings-dislike-notices"), tr!("settings-ratings-dislike-notices-desc"), &mut ratings.dislike_notices),
            (tr!("settings-ratings-unlike-notices"), tr!("settings-ratings-unlike-notices-desc"), &mut ratings.unlike_notices),
            (tr!("settings-ratings-safe-likes"), tr!("settings-ratings-safe-likes-desc"), &mut ratings.confirm_unlike),
        ].into_iter().enumerate() {
            if i != 0 {
                divider(ui);
            }
            setting_row(ui, title, Some(description), |ui| {
                toggle(ui, value, title);
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-ratings-hold-to-remove"), None, |ui| {
            ui.add_enabled_ui(ratings.confirm_unlike, |ui| {
                use super::ratings::{DEFAULT_UNLIKE_MS, MAX_UNLIKE_MS, MIN_UNLIKE_MS};
                let font = egui::TextStyle::Body.resolve(ui.style());
                let width = ui.painter().layout_no_wrap("8888 ms".to_owned(), font, theme::text()).size().x;
                ui.add_sized(vec2(width, 26.0), egui::Label::new(format!("{:.0} ms", ratings.unlike_hold_ms)).halign(egui::Align::RIGHT));
                slider_track(ui, &mut ratings.unlike_hold_ms, (MIN_UNLIKE_MS, MAX_UNLIKE_MS, 50.0), Some(DEFAULT_UNLIKE_MS), 112.0, tr!("settings-ratings-hold-to-remove"));
            });
        });
    });
}

/// Settings › Sound です。
fn settings_sound(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-sound"), None, None, |ui| {
        // マスター音量です。player bar の slider と同じ値 (`audio` の volume) を
        // 読み書きするため、どちらで変えても相互に反映されます。
        if super::shell::ios_ui() {
        setting_row(ui, tr!("settings-master-volume"), None, |ui| {
            let mut v = (app.audio.volume() * 100.0).round();
            if step_slider_home(ui, &mut v, (0.0, 100.0, 1.0), Some(0.0), None, |v| format!("{v}%"), tr!("settings-master-volume")).changed() {
                app.audio.set_volume((v / 100.0).clamp(0.0, 1.0));
            }
        });
        divider(ui);
        }
        let desc = normalization_desc(app);
        setting_row(ui, tr!("settings-volume-normalization"), Some(&desc), |ui| {
            use crate::audio::Normalize;
            let btn = dropdown_button(ui, app.normalize.label(), 120.0, tr!("settings-volume-normalization"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 120.0);
                for level in Normalize::ALL {
                    if option_row(ui, level.label(), level == app.normalize).clicked() {
                        app.normalize = level;
                        app.audio.set_normalize(level);
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-logarithmic-volume"), Some(tr!("settings-logarithmic-volume-desc")), |ui| {
            if toggle(ui, &mut app.log_volume, tr!("settings-logarithmic-volume")).changed() {
                app.audio.set_log_volume(app.log_volume);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-fade-when-pausing"), Some(tr!("settings-fade-when-pausing-desc")), |ui| {
            if toggle(ui, &mut app.pause_fade, tr!("settings-fade-when-pausing")).changed() {
                app.audio.set_pause_fade(app.pause_fade);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-high-quality-audio"), Some(tr!("settings-high-quality-audio-desc")), |ui| {
            if toggle(ui, &mut app.high_quality, tr!("settings-high-quality-audio")).changed() {
                app.backend.set_high_quality(app.high_quality);
            }
        });
        divider(ui);
        stereo_settings(app, ui);
        divider(ui);
        let desc = if cfg!(windows) { tr!("settings-output-device-desc") } else { tr!("settings-output-device-desc-system") };
        setting_row(ui, tr!("settings-output-device"), Some(desc), |ui| {
            play_on_picker(app, ui);
        });
        divider(ui);
        let label = tr!("settings-local-network");
        setting_row(ui, label, Some(tr!("settings-local-network-desc")), |ui| {
            if toggle(ui, &mut app.local_network, label).changed() {
                app.set_local_network();
            }
        });
    });
}

/// Settings › Music videos です。
fn settings_videos(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-music-videos"), None, None, |ui| {
        setting_row(ui, tr!("settings-songs-not-videos"), Some(tr!("settings-songs-not-videos-desc")), |ui| {
            toggle(ui, &mut app.play_songs, tr!("settings-songs-not-videos"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-show-music-videos"), Some(tr!("settings-show-music-videos-desc")), |ui| {
            let mut on = app.show_video;
            if toggle(ui, &mut on, tr!("settings-show-music-videos")).changed() {
                app.actions.push(Action::ToggleVideo);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-video-quality"), Some(tr!("settings-video-quality-desc")), |ui| {
            let label = |h: u32| format!("{h}p");
            let btn = dropdown_button(ui, &label(app.video_quality), 120.0, tr!("settings-video-quality"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 120.0);
                for h in super::VIDEO_QUALITIES {
                    if option_row(ui, &label(h), h == app.video_quality).clicked() {
                        super::layout::set_video_quality(app, h);
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-ambient-light"), Some(tr!("settings-ambient-light-desc")), |ui| {
            toggle(ui, &mut app.ambient_light, tr!("settings-ambient-light"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-animated-covers"), Some(tr!("settings-animated-covers-desc")), |ui| {
            toggle(ui, &mut app.animated_covers, tr!("settings-animated-covers"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-hide-videos-in-search"), Some(tr!("settings-hide-videos-in-search-desc")), |ui| {
            toggle(ui, &mut app.hide_search_videos, tr!("settings-hide-videos-in-search"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-skip-non-music-parts"), Some(tr!("settings-skip-non-music-parts-desc")), |ui| {
            if toggle(ui, &mut app.sponsorblock, tr!("settings-skip-non-music-parts")).changed() {
                app.request_segments();
            }
        });
    });
}

/// Settings › Downloads です。
fn settings_downloads(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-downloads"), None, Some(tr!("settings-downloads-note")), |ui| {
        let folder = crate::downloads::folder().display().to_string();
        setting_row(ui, tr!("settings-download-folder"), Some(&folder), |ui| {
            if pill(ui, tr!("settings-change"), None, false).clicked() {
                crate::downloads::pick_folder(ui.ctx());
            }
            ui.add_space(6.0);
            if pill(ui, tr!("settings-open"), Some(icon::FOLDER_OPEN), false).clicked() {
                crate::downloads::open_folder();
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-download-liked"), Some(tr!("settings-download-liked-desc")), |ui| {
            if toggle(ui, &mut app.download_liked, tr!("settings-download-liked")).changed() && app.download_liked {
                app.download_all_kept(super::lists::LIKED_MUSIC);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-folder-per-list"), Some(tr!("settings-folder-per-list-desc")), |ui| {
            let mut on = crate::downloads::per_list();
            if toggle(ui, &mut on, tr!("settings-folder-per-list")).changed() {
                crate::downloads::set_per_list(on);
            }
        });
        divider(ui);
        use crate::downloads::FileLyrics;
        let label = |m: FileLyrics| match m {
            FileLyrics::Synced => tr!("settings-file-lyrics-synced"),
            FileLyrics::Plain => tr!("settings-file-lyrics-plain"),
            FileLyrics::Off => tr!("settings-file-lyrics-off"),
        };
        let mut pick = None;
        setting_row(ui, tr!("settings-file-lyrics"), Some(tr!("settings-file-lyrics-desc")), |ui| {
            let now = crate::downloads::file_lyrics();
            let btn = dropdown_button(ui, label(now), 160.0, tr!("settings-file-lyrics"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for m in FileLyrics::ALL {
                    if option_row(ui, label(m), m == now).clicked() {
                        pick = Some(m);
                        ui.close();
                    }
                }
            });
        });
        if let Some(m) = pick {
            crate::downloads::set_file_lyrics(m);
        }
        divider(ui);
        use crate::downloads::FileFormat;
        let label = |f: FileFormat| match f {
            FileFormat::Aac => tr!("settings-file-format-aac"),
            FileFormat::Opus => tr!("settings-file-format-opus"),
        };
        let now = crate::downloads::format();
        setting_row(ui, tr!("settings-file-format"), Some(tr!("settings-file-format-desc")), |ui| {
            let btn = dropdown_button(ui, label(now), 160.0, tr!("settings-file-format"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for f in FileFormat::ALL {
                    if option_row(ui, label(f), f == now).clicked() {
                        crate::downloads::set_format(f);
                        ui.close();
                    }
                }
            });
        });
        if now == FileFormat::Opus {
            divider(ui);
            let label = |only: bool| if only { tr!("settings-no-opus-skip") } else { tr!("settings-no-opus-aac") };
            let only = crate::downloads::opus_only();
            setting_row(ui, tr!("settings-no-opus"), Some(tr!("settings-no-opus-desc")), |ui| {
                let btn = dropdown_button(ui, label(only), 160.0, tr!("settings-no-opus"));
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 160.0);
                    for o in [false, true] {
                        if option_row(ui, label(o), o == only).clicked() {
                            crate::downloads::set_opus_only(o);
                            ui.close();
                        }
                    }
                });
            });
        }
    });
}

/// Settings › Storage です。cache が占める容量と、その clear です。
fn settings_storage(app: &mut App, ui: &mut Ui) {
    if let Some(freed) = app.storage.take_freed() {
        app.toast(tr!("settings-cache-cleared", size = crate::cache::size_text(freed)));
    }
    let now = ui.input(|i| i.time);
    let size = app.storage.size(ui.ctx(), app.backend.data_dir(), now);
    let clearing = app.storage.clearing();
    settings_section(ui, tr!("settings-storage"), None, None, |ui| {
        let desc = match size {
            _ if clearing => tr!("settings-clearing").to_owned(),
            Some(n) => crate::cache::size_text(n),
            None => tr!("settings-measuring").to_owned(),
        };
        setting_row(ui, tr!("settings-cache"), Some(&desc), |ui| {
            if pill(ui, tr!("settings-clear-cache"), None, false).clicked() && !clearing {
                app.dialog = Some(super::Dialog::ConfirmClearCache);
            }
        });
    });
}

/// Settings › Lyrics です。better-lyrics extension の option 群です。
fn settings_lyrics(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-lyrics"), None, None, |ui| {
        setting_row(ui, tr!("settings-romanization"), Some(tr!("settings-romanization-desc")), |ui| {
            toggle(ui, &mut app.show_roman, tr!("settings-romanization"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-translation"), Some(tr!("settings-translation-desc")), |ui| {
            toggle(ui, &mut app.show_trans, tr!("settings-translation"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-translate-into"), None, |ui| {
            let current = crate::i18n::lyrics_name(&app.lyric_prefs.target);
            if let Some(Some(code)) = language_picker(ui, &current, tr!("settings-translate-into"), Some(&app.lyric_prefs.target), None, |lang| lang.lyrics) {
                app.lyric_prefs.target = code.to_owned();
            }
        });
        divider(ui);
        // この theme のページの下にある、別の theme の lyrics (Spicy's、Apple Music's など) です。
        setting_row(ui, tr!("settings-lyrics-look"), Some(tr!("settings-lyrics-look-desc")), |ui| {
            let theme_default = tr!("settings-theme-default");
            let now = app.lyric_prefs.look.as_deref().map_or(theme_default, |id| crate::preset::get(id).name.as_str());
            let btn = dropdown_button(ui, now, 210.0, tr!("settings-lyrics-look"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 260.0);
                dropdown_list(ui, 320.0, |ui| {
                    let looks = std::iter::once(None).chain(crate::preset::all().iter().map(Some));
                    for p in looks {
                        let id = p.map(|p| p.id.clone());
                        let checked = id == app.lyric_prefs.look;
                        let row = option_row(ui, p.map_or(theme_default, |p| p.name.as_str()), checked);
                        if checked && btn.clicked() {
                            row.scroll_to_me(Some(egui::Align::Center));
                        }
                        if row.clicked() {
                            app.lyric_prefs.look = id;
                            ui.close();
                        }
                    }
                });
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-lyrics-font"), Some(tr!("settings-lyrics-font-desc")), |ui| {
            let current = app.lyric_prefs.font.as_deref().unwrap_or("");
            if let Some(name) = font_picker_for(ui, current, tr!("settings-theme-default"), tr!("settings-lyrics-font")) {
                app.lyric_prefs.font = (!name.is_empty()).then_some(name);
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-text-size"), Some(tr!("settings-text-size-desc")), |ui| {
            percent_stepper(ui, &mut app.lyric_prefs.text_scale, super::lyric_prefs::TEXT_SCALE, tr!("settings-larger"), tr!("settings-smaller"));
        });
        divider(ui);
        use crate::preset::Weight;
        let weight_name = |w: Option<Weight>| match w {
            None => tr!("settings-theme-default"),
            Some(Weight::Light) => tr!("settings-weight-light"),
            Some(Weight::Regular) => tr!("settings-weight-regular"),
            Some(Weight::Medium) => tr!("settings-weight-medium"),
            Some(Weight::Semibold) => tr!("settings-weight-semibold"),
            Some(Weight::Bold) => tr!("settings-weight-bold"),
            Some(Weight::ExtraBold) => tr!("settings-weight-extra-bold"),
        };
        setting_row(ui, tr!("settings-line-weight"), Some(tr!("settings-line-weight-desc")), |ui| {
            let now = app.lyric_prefs.weight;
            let btn = dropdown_button(ui, weight_name(now), 160.0, tr!("settings-line-weight"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for w in std::iter::once(None).chain(Weight::ALL.map(Some)) {
                    if option_row(ui, weight_name(w), w == now).clicked() {
                        app.lyric_prefs.weight = w;
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-translation-size"), Some(tr!("settings-translation-size-desc")), |ui| {
            percent_stepper(ui, &mut app.lyric_prefs.deco_scale, super::lyric_prefs::DECO_SCALE, tr!("settings-larger"), tr!("settings-smaller"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-quick-line-changes"), Some(tr!("settings-quick-line-changes-desc")), |ui| {
            toggle(ui, &mut app.quick_lyric_scroll, tr!("settings-quick-line-changes"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-lyrics-full-frame-rate"), Some(tr!("settings-lyrics-full-frame-rate-desc")), |ui| {
            toggle(ui, &mut app.lyrics_full_rate, tr!("settings-lyrics-full-frame-rate"));
        });
        if super::shell::ios_ui() {
        divider(ui);
        // スマホの歌詞ドロワー専用の表示設定 (左右余白と文字サイズ)。
        setting_row(ui, tr!("settings-drawer-lyrics-padding"), Some(tr!("settings-drawer-lyrics-padding-desc")), |ui| {
            use super::lyric_prefs::DrawerPad;
            let pad_name = |p: DrawerPad| match p {
                DrawerPad::Narrow => tr!("settings-drawer-pad-narrow"),
                DrawerPad::Normal => tr!("settings-drawer-pad-normal"),
                DrawerPad::Wide => tr!("settings-drawer-pad-wide"),
            };
            let now = app.lyric_prefs.drawer_pad;
            let btn = dropdown_button(ui, pad_name(now), 160.0, tr!("settings-drawer-lyrics-padding"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for p in DrawerPad::ALL {
                    if option_row(ui, pad_name(p), p == now).clicked() {
                        app.lyric_prefs.drawer_pad = p;
                        ui.close();
                    }
                }
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-drawer-lyrics-size"), Some(tr!("settings-drawer-lyrics-size-desc")), |ui| {
            px_stepper(ui, &mut app.lyric_prefs.drawer_size, super::lyric_prefs::DRAWER_SIZE, tr!("settings-larger"), tr!("settings-smaller"));
        });
        }
    });
    settings_section(ui, tr!("settings-lyrics-timing"), None, None, |ui| {
        // offset です。extension の dock が設定するように、lyrics clock から差し引かれる秒数です。
        for (i, (title, desc, which)) in [
            (tr!("settings-timing-offset"), tr!("settings-timing-offset-desc"), 0),
            (tr!("settings-word-synced-trim"), tr!("settings-word-synced-trim-desc"), 1),
            (tr!("settings-line-synced-trim"), tr!("settings-line-synced-trim-desc"), 2),
        ]
        .into_iter()
        .enumerate()
        {
            if i > 0 {
                divider(ui);
            }
            setting_row(ui, title, Some(desc), |ui| {
                let v = match which {
                    0 => &mut app.lyric_prefs.global_offset,
                    1 => &mut app.lyric_prefs.word_trim,
                    _ => &mut app.lyric_prefs.line_trim,
                };
                if ui.add(egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-later")).clicked() {
                    *v = ((*v + 0.1) * 10.0).round() / 10.0;
                }
                ui.label(egui::RichText::new(format!("{:+.1} s", *v).replace("+0.0", "0.0")).font(theme::semibold(13.0)));
                if ui.add(egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-earlier")).clicked() {
                    *v = ((*v - 0.1) * 10.0).round() / 10.0;
                }
            });
        }
    });
    settings_section(ui, tr!("settings-lyrics-sources"), None, None, |ui| {
        // source の順序です。song の lyrics を持つ、最初に有効化された source が表示されます。
        // lyrics toolbar はその song 用に別のものを選べます。
        let names = app.lyric_prefs.order.iter().map(|(p, _)| p.name()).collect::<Vec<_>>().join(" ");
        if !filter_show(ui, &format!("{} {names}", tr!("settings-lyrics-sources-note"))) {
            return;
        }
        ui.add_space(12.0);
        widgets::note(ui, tr!("settings-lyrics-sources-note"), theme::regular(12.5), theme::text_dim());
        ui.add_space(8.0);
        let n = app.lyric_prefs.order.len();
        let mut swap: Option<(usize, usize)> = None;
        let mut changed = false;
        for (i, entry) in app.lyric_prefs.order.iter_mut().enumerate() {
            let (p, on) = *entry;
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)));
            let mut enabled = on;
            if toggle(&mut row, &mut enabled, p.name()).changed() {
                entry.1 = enabled;
                changed = true;
            }
            row.add_space(10.0);
            let kind = match p.sync() {
                crate::lyrics::SyncKind::Syllable => "syllable",
                crate::lyrics::SyncKind::Word => "word",
                crate::lyrics::SyncKind::Line => "line",
                crate::lyrics::SyncKind::Unsynced => "plain",
            };
            row.label(egui::RichText::new(p.name()).font(theme::semibold(13.5)).color(if on { theme::text() } else { theme::text_dim() }));
            row.label(egui::RichText::new(kind).font(theme::regular(12.0)).color(theme::text_dim()));
            row.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(i + 1 < n, egui::Button::new("↓").min_size(vec2(28.0, 24.0))).on_hover_text(tr!("settings-lower")).clicked() {
                    swap = Some((i, i + 1));
                }
                if ui.add_enabled(i > 0, egui::Button::new("↑").min_size(vec2(28.0, 24.0))).on_hover_text(tr!("settings-higher")).clicked() {
                    swap = Some((i, i - 1));
                }
            });
        }
        if let Some((a, b)) = swap {
            app.lyric_prefs.order.swap(a, b);
            changed = true;
        }
        // download された file の lyrics は、各 song が次に再生される際に新しい順序に従います。
        if changed {
            app.lyric_prefs.share();
        }
        ui.add_space(6.0);
    });
    if super::shell::ios_ui() {
        settings_lyricslide(app, ui);
    }
}

/// picker で行われた LyricSlide file の選択です。import する file、または
/// `target` を上書きするものです。
pub(super) enum LyricSlidePick {
    Import(Vec<std::path::PathBuf>),
    Update { target: std::path::PathBuf, src: std::path::PathBuf },
    /// picker が失敗しました (表示できなかった、または file を渡せなかった)。
    Failed(String),
}

impl App {
    /// Import (`target: None`) または `target` の Update 用に picker を開きます。UI
    /// thread の外でです。選択は `picked_lyricslide` に届きます (`apply_lyricslide_pick` を参照)。
    /// picker が既に開いている間の click は何もしません。
    fn start_lyricslide_pick(&self, ctx: &egui::Context, target: Option<std::path::PathBuf>) {
        use std::sync::atomic::Ordering;
        if self.lyricslide_picking.swap(true, Ordering::AcqRel) {
            return;
        }
        let (slot, busy, ctx) = (self.picked_lyricslide.clone(), self.lyricslide_picking.clone(), ctx.clone());
        let title = if target.is_some() { tr!("settings-lyricslide-update") } else { tr!("settings-lyricslide-import") }.to_string();
        let multiple = target.is_none();
        crate::file_picker::pick(
            title,
            "JSON",
            &["json"],
            multiple,
            Box::new(move |outcome| {
                use crate::file_picker::PickOutcome;
                let pick = match outcome {
                    PickOutcome::Cancelled => None,
                    PickOutcome::Failed(err) => Some(LyricSlidePick::Failed(err)),
                    PickOutcome::Picked(paths) => match target {
                        None => Some(LyricSlidePick::Import(paths)),
                        Some(target) => paths.into_iter().next().map(|src| LyricSlidePick::Update { target, src }),
                    },
                };
                if let Some(pick) = pick {
                    *slot.lock().unwrap() = Some(pick);
                }
                // cancel と error の場合も解放されます。
                busy.store(false, Ordering::Release);
                ctx.request_repaint();
            }),
        );
    }

    /// LyricSlide picker からの選択を処理します。届いた場合です。毎 frame
    /// `App::logic` から呼ばれるため、settings ページが表示されていない場合でも見逃しません。
    pub(super) fn apply_lyricslide_pick(&mut self) {
        let Some(pick) = self.picked_lyricslide.lock().unwrap().take() else { return };
        let dir = self.backend.data_dir().join(crate::lyrics::LYRICSLIDE_DIR);
        // iOS は一時的な copy を渡します (`asCopy`)。処理後に削除されます。
        let temp = match pick {
            LyricSlidePick::Failed(err) => {
                self.lyricslide_status = Some((false, err));
                Vec::new()
            }
            LyricSlidePick::Import(paths) => {
                let report = crate::lyrics::import_lyricslide_files(&dir, &paths);
                let mut parts = Vec::new();
                if report.imported > 0 || report.updated > 0 {
                    parts.push(tr!("settings-lyricslide-imported", imported = report.imported, updated = report.updated));
                }
                if !report.rejected.is_empty() {
                    let names = report.rejected.iter().map(|(n, reason)| format!("{n} ({reason})")).collect::<Vec<_>>().join(", ");
                    parts.push(tr!("settings-lyricslide-rejected", count = report.rejected.len(), names = names));
                }
                if !parts.is_empty() {
                    self.lyricslide_status = Some((report.rejected.is_empty(), parts.join(" ")));
                }
                if report.imported > 0 || report.updated > 0 {
                    self.reload_current_lyrics();
                }
                paths
            }
            LyricSlidePick::Update { target, src } => {
                let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match crate::lyrics::overwrite_lyricslide_file(&target, &src) {
                    Ok(()) => {
                        self.lyricslide_status = Some((true, tr!("settings-lyricslide-updated-one", name = name.as_str())));
                        self.reload_current_lyrics();
                    }
                    Err(reason) => {
                        let picked = src.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        self.lyricslide_status = Some((false, tr!("settings-lyricslide-overwrite-failed", name = picked, reason = reason)));
                    }
                }
                vec![src]
            }
        };
        #[cfg(target_os = "ios")]
        for path in &temp {
            let _ = std::fs::remove_file(path);
            // `<tmp>/ytm-rs-picker-<id>/<index>/<name>` として DocumentPicker.swift により配置されます。
            // 空になった directory も削除しますが、その layout に一致するもののみです。
            if let Some(index_dir) = path.parent()
                && let Some(staging) = index_dir.parent()
                && staging.file_name().is_some_and(|n| n.to_string_lossy().starts_with("ytm-rs-picker-"))
            {
                let _ = std::fs::remove_dir(index_dir);
                let _ = std::fs::remove_dir(staging);
            }
        }
        #[cfg(not(target_os = "ios"))]
        let _ = temp;
        self.lyricslide_files = Some(crate::lyrics::list_lyricslide_files(&dir));
    }
}

/// Settings › Lyrics › LyricSlide です。local JSON file の import、一覧、上書き/update、削除です。
fn settings_lyricslide(app: &mut App, ui: &mut Ui) {
    let dir = app.backend.data_dir().join(crate::lyrics::LYRICSLIDE_DIR);
    if app.lyricslide_files.is_none() {
        app.lyricslide_files = Some(crate::lyrics::list_lyricslide_files(&dir));
    }
    settings_section(ui, tr!("settings-lyricslide"), None, None, |ui| {
        if !filter_show(ui, &format!("{} {} {}", tr!("settings-lyricslide"), tr!("settings-lyricslide-desc"), tr!("settings-lyricslide-import"))) {
            return;
        }
        setting_row(ui, tr!("settings-lyricslide-import"), Some(tr!("settings-lyricslide-desc")), |ui| {
            if pill(ui, tr!("settings-lyricslide-import"), Some(icon::UPLOAD), true).clicked() {
                app.start_lyricslide_pick(ui.ctx(), None);
            }
        });
        if let Some((ok, msg)) = &app.lyricslide_status {
            ui.add_space(6.0);
            let color = if *ok { theme::text_dim() } else { theme::RED };
            widgets::note(ui, msg, theme::regular(12.5), color);
        }
        divider(ui);
        let files = app.lyricslide_files.clone().unwrap_or_default();
        if files.is_empty() {
            ui.add_space(8.0);
            widgets::note(ui, tr!("settings-lyricslide-empty"), theme::regular(13.0), theme::text_dim());
            ui.add_space(8.0);
            return;
        }
        let mut refresh = false;
        for (i, file) in files.iter().enumerate() {
            if i > 0 {
                divider(ui);
            }
            let summary = match file.songs.as_slice() {
                [] => String::new(),
                [s] => match (&s.title, &s.artist) {
                    (Some(t), Some(a)) => format!("{t} - {a} ({})", s.video_id),
                    (Some(t), None) => format!("{t} ({})", s.video_id),
                    _ => s.video_id.clone(),
                },
                many => {
                    let first = many[0].title.as_deref().unwrap_or(&many[0].video_id);
                    format!("{} · {first}, …", tr!("settings-lyricslide-songs", count = many.len()))
                }
            };
            let desc = (!summary.is_empty()).then_some(summary.as_str());
            setting_row(ui, &file.file_name, desc, |ui| {
                if pill(ui, tr!("settings-lyricslide-delete"), None, false).clicked()
                    && crate::lyrics::delete_lyricslide_file(&file.path).is_ok()
                {
                    app.lyricslide_status = Some((true, tr!("settings-lyricslide-deleted-one", name = file.file_name.as_str())));
                    refresh = true;
                }
                if pill(ui, tr!("settings-lyricslide-update"), None, false).clicked() {
                    app.start_lyricslide_pick(ui.ctx(), Some(file.path.clone()));
                }
            });
        }
        if refresh {
            app.lyricslide_files = Some(crate::lyrics::list_lyricslide_files(&dir));
            app.reload_current_lyrics();
        }
    });
}

/// theme 自体の値の倍数である setting です。`min..=max` の範囲で `step` ずつ + と − で調整し、
/// percentage として表示します (100% は theme のものです)。
fn percent_stepper(ui: &mut Ui, v: &mut f32, (min, max, step): (f32, f32, f32), more: &str, less: &str) {
    // 百分率です。step が正確な値に着地し、100% が正確に theme のものになります。
    let snap = |x: f32| (x * 100.0).round() / 100.0;
    if ui.add_enabled(*v < max - 0.001, egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(more).clicked() {
        *v = snap(*v + step).min(max);
    }
    ui.label(egui::RichText::new(format!("{:.0}%", *v * 100.0)).font(theme::semibold(13.0)));
    if ui.add_enabled(*v > min + 0.001, egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(less).clicked() {
        *v = snap(*v - step).max(min);
    }
}

/// px 単位の絶対値である setting です。[`percent_stepper`] と同じ操作で、
/// `min..=max` の範囲で `step` ずつ調整し、px として表示します。
fn px_stepper(ui: &mut Ui, v: &mut f32, (min, max, step): (f32, f32, f32), more: &str, less: &str) {
    if ui.add_enabled(*v < max - 0.001, egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(more).clicked() {
        *v = (*v + step).min(max);
    }
    ui.label(egui::RichText::new(format!("{:.0} px", *v)).font(theme::semibold(13.0)));
    if ui.add_enabled(*v > min + 0.001, egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(less).clicked() {
        *v = (*v - step).max(min);
    }
}

/// ビジュアライザーの棒の本数: `BAR_COUNTS` を1つずつ。変わったら true。
fn bar_count_stepper(ui: &mut Ui, v: &mut usize) -> bool {
    use crate::audio::spectrum::BAR_COUNTS;
    let at = BAR_COUNTS.iter().position(|c| c == v).unwrap_or(1);
    let mut next = at;
    if ui.add_enabled(at + 1 < BAR_COUNTS.len(), egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-more-bars")).clicked() {
        next = at + 1;
    }
    ui.label(egui::RichText::new(BAR_COUNTS[at].to_string()).font(theme::semibold(13.0)));
    if ui.add_enabled(at > 0, egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-fewer-bars")).clicked() {
        next = at - 1;
    }
    *v = BAR_COUNTS[next];
    next != at
}

/// Animation speed です。[`percent_stepper`] の step と、最速を1つ過ぎた Off です (#446)。
fn anim_speed_stepper(ui: &mut Ui, v: &mut f32) {
    let (min, max, step) = theme::ANIM_SPEED_RANGE;
    let snap = |x: f32| (x * 100.0).round() / 100.0;
    if ui.add_enabled(*v < theme::ANIM_OFF, egui::Button::new("+").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-faster")).clicked() {
        *v = if *v >= max - 0.001 { theme::ANIM_OFF } else { snap(*v + step).min(max) };
    }
    // click の後です。400% で + を押すと即座に Off が表示されます。
    let off = *v >= theme::ANIM_OFF;
    let shown = if off { tr!("ui-off").to_owned() } else { format!("{:.0}%", *v * 100.0) };
    ui.label(egui::RichText::new(shown).font(theme::semibold(13.0)));
    if ui.add_enabled(*v > min + 0.001, egui::Button::new("−").min_size(vec2(28.0, 26.0))).on_hover_text(tr!("settings-slower")).clicked() {
        *v = if off { max } else { snap(*v - step).max(min) };
    }
}

/// Settings › Themes です。light または dark、accent colour、選ぶ theme 群です。
fn settings_themes(app: &mut App, ui: &mut Ui) {
    let was_theme = app.theme_id.clone();
    settings_section(ui, tr!("settings-colours"), None, None, |ui| {
        let desc = if cfg!(windows) {
            tr!("settings-mode-desc-windows")
        } else {
            tr!("settings-mode-desc")
        };
        let mut pick = None;
        setting_row(ui, tr!("settings-mode"), Some(desc), |ui| {
            let btn = dropdown_button(ui, app.appearance.label(), 160.0, tr!("settings-mode"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for a in theme::Appearance::ALL {
                    if option_row(ui, a.label(), a == app.appearance).clicked() {
                        pick = Some(a);
                        ui.close();
                    }
                }
            });
        });
        if let Some(a) = pick {
            app.appearance = a;
        }
        divider(ui);
        {
            use super::AccentSource;
            // System は、従うべき system accent がある場所で提供されます (Windows)。
            let has_system = theme::system_accent().is_some();
            let desc = if app.accent_source == AccentSource::File {
                tr!("settings-accent-desc-file").to_owned()
            } else if has_system {
                tr!("settings-accent-desc-windows").to_owned()
            } else {
                tr!("settings-accent-desc").to_owned()
            };
            setting_row(ui, tr!("settings-accent-colour"), Some(&desc), |ui| {
                let btn = dropdown_button(ui, app.accent_source.label(), 120.0, tr!("settings-accent-colour"));
                let mut pick = None;
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 120.0);
                    let current = app.accent_source;
                    // Custom は現在表示されている色から始まります (light なページでそれが深くなる前です。そうしないと
                    // 二重に深くなってしまいます)。
                    let options = [AccentSource::Theme, AccentSource::System, AccentSource::File, AccentSource::Custom(app.base_accent())];
                    for o in options.into_iter().filter(|o| has_system || *o != AccentSource::System) {
                        let selected = std::mem::discriminant(&o) == std::mem::discriminant(&current);
                        if option_row(ui, o.label(), selected).clicked() {
                            pick = (!selected).then_some(o);
                            ui.close();
                        }
                    }
                });
                // file を選ぶとそれが開き、まだない場合は starter のものが書き込まれます。
                let mut edit = pick == Some(AccentSource::File);
                if let Some(p) = pick {
                    if p == AccentSource::File
                        && let Err(e) = theme::ensure_theme_file(&app.theme_file(), app.base_accent())
                    {
                        log::warn!("theme file: couldn't write {}: {e}", app.theme_file().display());
                    }
                    app.accent_source = p;
                }
                if app.accent_source == AccentSource::File {
                    ui.add_space(8.0);
                    edit |= pill(ui, tr!("settings-edit-file"), None, false).clicked();
                }
                if edit {
                    let file = app.theme_file();
                    if let Err(e) = theme::ensure_theme_file(&file, app.base_accent()) {
                        log::warn!("theme file: couldn't write {}: {e}", file.display());
                    }
                    theme::open_in_editor(&file);
                }
                if let AccentSource::Custom(c) = &mut app.accent_source {
                    ui.add_space(8.0);
                    super::colorpick::button(ui, c, tr!("settings-custom-accent-colour"));
                }
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-accent-coloured-controls"), Some(tr!("settings-accent-coloured-controls-desc")), |ui| {
            toggle(ui, &mut app.accent_controls, tr!("settings-accent-coloured-controls"));
        });
    });

    let current = crate::preset::get(&app.theme_id).name.clone();
    // row の card ではないため、ここで絞り込みます。一致する theme へです。
    let shown: Vec<&crate::preset::Preset> = FILTER.with_borrow_mut(|f| {
        f.section = tr!("settings-themes").to_owned();
        crate::preset::all().iter().filter(|p| f.words.is_empty() || words_match(&f.words, &f.section, &format!("{} {} {}", p.name, p.creators.join(" "), p.blurb))).collect()
    });
    if !shown.is_empty() {
        FILTER.with_borrow_mut(|f| f.total += shown.len());
        section_label(ui, tr!("settings-themes"), settings_value(Some(&current)).as_deref());
        if !filtering() {
            widgets::note(ui, tr!("settings-themes-note"), theme::regular(13.0), theme::text_dim());
            ui.add_space(12.0);
        }
        themes(app, ui, &shown);
    }
    if was_theme != app.theme_id {
        // blur は art が届いた時点で焼き込まれます。同じ song には再度必要です。
        app.art_key = None;
        app.request_art();
    }
}

/// Settings › Appearance です。background、window、type です。
fn settings_appearance(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-appearance"), None, None, |ui| {
        setting_row(ui, tr!("settings-always-show-seek-knob"), Some(tr!("settings-always-show-seek-knob-desc")), |ui| {
            toggle(ui, &mut app.seek_knob_always, tr!("settings-always-show-seek-knob"));
        });
        if crate::backdrop::supported() {
            divider(ui);
            settings_backdrop(app, ui);
        }
        divider(ui);
        setting_row(ui, tr!("settings-animated-background"), Some(tr!("settings-animated-background-desc")), |ui| {
            toggle(ui, &mut app.anim_bg, tr!("settings-animated-background"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-background-speed"), Some(tr!("settings-background-speed-desc")), |ui| {
            percent_stepper(ui, &mut app.bg_speed, super::shell::BG_SPEED, tr!("settings-faster"), tr!("settings-slower"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-background-brightness"), Some(tr!("settings-background-brightness-desc")), |ui| {
            percent_stepper(ui, &mut app.bg_brightness, super::shell::BG_BRIGHTNESS, tr!("settings-brighter"), tr!("settings-darker"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-flat-background"), Some(tr!("settings-flat-background-desc")), |ui| {
            toggle(ui, &mut app.flat_bg, tr!("settings-flat-background"));
            // toggle の横です。pick のみが保持されるため、theme の色は light と dark に従います。
            if app.flat_bg {
                ui.add_space(8.0);
                let was = super::shell::base_color(app);
                let mut c = was;
                super::colorpick::button(ui, &mut c, tr!("settings-flat-background-colour"));
                if c != was {
                    app.flat_color = Some(c);
                }
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-frosted-glass"), Some(tr!("settings-frosted-glass-desc")), |ui| {
            toggle(ui, &mut app.glass_on, tr!("settings-frosted-glass"));
        });
        // app が自ら title bar を描く場所です。Windows と、そう要求された Linux です。
        if super::titlebar::custom() {
            divider(ui);
            setting_row(ui, tr!("settings-classic-title-bar"), Some(tr!("settings-classic-title-bar-desc")), |ui| {
                toggle(ui, &mut app.classic_titlebar, tr!("settings-classic-title-bar"));
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-pulse-with-the-music"), Some(tr!("settings-pulse-with-the-music-desc")), |ui| {
            toggle(ui, &mut app.reactive_bg, tr!("settings-pulse-with-the-music"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-visualizer"), Some(tr!("settings-visualizer-desc")), |ui| {
            if toggle(ui, &mut app.visualizer, tr!("settings-visualizer")).changed() {
                app.audio.set_spectrum(app.visualizer);
            }
        });
        if app.visualizer {
            divider(ui);
            setting_row(ui, tr!("settings-visualizer-bars"), Some(tr!("settings-visualizer-bars-desc")), |ui| {
                if bar_count_stepper(ui, &mut app.visualizer_bars) {
                    app.audio.set_spectrum_bars(app.visualizer_bars);
                }
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-dim-bright-covers"), Some(tr!("settings-dim-bright-covers-desc")), |ui| {
            toggle(ui, &mut app.dim_bright, tr!("settings-dim-bright-covers"));
        });
        divider(ui);
        setting_row(ui, tr!("settings-font"), Some(tr!("settings-font-desc")), |ui| {
            if let Some(name) = font_picker(ui) {
                theme::set_font_choice(&name);
                // 次の frame で再度適用されます。None ではありません。それは最初の frame で、texture loader を追加します。
                app.chrome_applied = Some(String::new());
            }
        });
        divider(ui);
        settings_zoom(ui);
        divider(ui);
        setting_row(ui, tr!("settings-animation-speed"), Some(tr!("settings-animation-speed-desc")), |ui| {
            anim_speed_stepper(ui, &mut app.anim_speed);
        });
        divider(ui);
        setting_row(ui, tr!("settings-smooth-scrolling"), Some(tr!("settings-smooth-scrolling-desc")), |ui| {
            toggle(ui, &mut app.smooth_scroll, tr!("settings-smooth-scrolling"));
        });
    });
}

/// Settings › Appearance › Zoom です。すべてのものの size で、Ctrl + plus / minus が設定するものです。
fn settings_zoom(ui: &mut Ui) {
    const STEPS: [f32; 9] = [0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
    let pct = |z: f32| format!("{}%", (z * 100.0).round() as i32);
    let zoom = ui.ctx().zoom_factor();
    let mut pick = None;
    setting_row(ui, tr!("settings-zoom"), Some(tr!("settings-zoom-desc")), |ui| {
        let btn = dropdown_button(ui, &pct(zoom), 120.0, tr!("settings-zoom"));
        widgets::menu_popup(&btn).show(|ui| {
            widgets::menu_body(ui, 120.0);
            for z in STEPS {
                if option_row(ui, &pct(z), (z - zoom).abs() < 0.005).clicked() {
                    pick = Some(z);
                    ui.close();
                }
            }
        });
    });
    if let Some(z) = pick {
        ui.ctx().set_zoom_factor(z);
    }
}

/// Settings › General › Language です。app 自体の text です。次回起動時から変わります。
fn settings_language(app: &mut App, ui: &mut Ui) {
    use crate::i18n;
    let system = tr!("settings-language-system", language = i18n::name(i18n::resolve(None)));
    settings_section(ui, tr!("settings-language"), None, None, |ui| {
        setting_row(ui, tr!("settings-language"), Some(tr!("settings-language-desc")), |ui| {
            let current = app.language.as_deref().map_or_else(|| system.clone(), i18n::name);
            if let Some(pick) = language_picker(ui, &current, tr!("settings-language"), app.language.as_deref(), Some(&system), |lang| lang.locale) {
                app.language = pick.map(str::to_owned);
            }
        });
    });
}

/// 両方の settings は同一の language row を使います。Interface language は system default も提供します。
fn language_picker(
    ui: &mut Ui,
    current: &str,
    label: &str,
    selected: Option<&str>,
    system: Option<&str>,
    code: impl Fn(&crate::i18n::Language) -> &'static str,
) -> Option<Option<&'static str>> {
    let button = dropdown_button(ui, current, 210.0, label);
    let mut pick = None;
    widgets::menu_popup(&button).show(|ui| {
        widgets::menu_body(ui, 260.0);
        dropdown_list(ui, 320.0, |ui| {
            if let Some(system) = system
                && option_row(ui, system, selected.is_none()).clicked()
            {
                pick = Some(None);
                ui.close();
            }
            for language in crate::i18n::LANGUAGES {
                let code = code(language);
                let checked = selected == Some(code);
                let row = option_row(ui, &crate::i18n::name(language.locale), checked);
                if checked && button.clicked() {
                    row.scroll_to_me(Some(egui::Align::Center));
                }
                if row.clicked() {
                    pick = Some(Some(code));
                    ui.close();
                }
            }
        });
    });
    pick
}

/// Settings › General › Song info です。YouTube Music が応答する language と country で、
/// title、名前、shelf に対するものです。即座に適用されます。
fn settings_song_info(app: &mut App, ui: &mut Ui) {
    use crate::locale::{self, COUNTRIES, LANGUAGES};
    let mut pick = app.locale;
    settings_section(ui, tr!("settings-song-info"), None, None, |ui| {
        setting_row(ui, tr!("settings-song-info-language"), Some(tr!("settings-song-info-language-desc")), |ui| {
            let current = locale::language(pick.hl).map_or_else(|| pick.hl.to_owned(), locale::language_label);
            let btn = dropdown_button(ui, &current, 210.0, tr!("settings-song-info-language"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 260.0);
                dropdown_list(ui, 320.0, |ui| {
                    for l in LANGUAGES {
                        if option_row(ui, &locale::language_label(l), l.0 == pick.hl).clicked() {
                            pick.hl = l.0;
                            ui.close();
                        }
                    }
                });
            });
        });
        divider(ui);
        setting_row(ui, tr!("settings-song-info-country"), Some(tr!("settings-song-info-country-desc")), |ui| {
            let current = crate::i18n::country_name(pick.gl);
            let btn = dropdown_button(ui, &current, 210.0, tr!("settings-song-info-country"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 260.0);
                dropdown_list(ui, 320.0, |ui| {
                    for c in COUNTRIES {
                        if option_row(ui, &crate::i18n::country_name(c.0), c.0 == pick.gl).clicked() {
                            pick.gl = c.0;
                            ui.close();
                        }
                    }
                });
            });
        });
    });
    if pick != app.locale {
        app.locale = pick;
        app.set_locale();
    }
}

/// Settings › Window です。
fn settings_window(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-window"), None, None, |ui| {
        // start page も tray も iOS では意味を持ちません。再度開くための persistent な desktop
        // window はなく、minimize する tray もありません。
        if !(cfg!(target_os = "ios") || super::dev::simulate_ios()) {
            setting_row(ui, tr!("settings-open-on"), Some(tr!("settings-open-on-desc")), |ui| {
                let current = super::start_page_label(&app.start_page);
                let btn = dropdown_button(ui, &current, 200.0, tr!("settings-open-on"));
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 200.0);
                    for (_, page) in super::START_PAGES {
                        // Podcasts は、Settings › Playback › Show podcasts が on の場合のみ Library tab です。
                        if page == Page::Library(LibTab::Podcasts) && !app.show_podcasts && app.start_page != page {
                            continue;
                        }
                        if option_row(ui, &super::start_page_label(&page), page == app.start_page).clicked() {
                            app.start_page = page;
                            ui.close();
                        }
                    }
                });
            });
            divider(ui);
            // Linux の tray icon は click でのみその menu を開きます。
            let how = if cfg!(target_os = "linux") {
                tr!("settings-close-to-tray-desc-linux")
            } else {
                tr!("settings-close-to-tray-desc")
            };
            setting_row(ui, tr!("settings-close-to-tray"), Some(how), |ui| {
                toggle(ui, &mut app.close_to_tray, tr!("settings-close-to-tray"));
            });
            if let Some(e) = &app.tray_error {
                ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
                ui.add_space(8.0);
            }
            // Linux の tray icon は click と menu request を区別できません。
            if app.close_to_tray && !cfg!(target_os = "linux") {
                divider(ui);
                setting_row(ui, tr!("settings-tray-click-plays"), Some(tr!("settings-tray-click-plays-desc")), |ui| {
                    toggle(ui, &mut app.tray_click_plays, tr!("settings-tray-click-plays"));
                });
            }
        }
        if crate::autostart::supported() {
            use crate::autostart::Start;
            divider(ui);
            let label = |s: Start| match s {
                Start::Off => tr!("settings-autostart-off"),
                Start::Window => tr!("settings-autostart-window"),
                Start::Minimized => tr!("settings-autostart-minimized"),
                Start::Tray => tr!("settings-autostart-tray"),
            };
            setting_row(ui, tr!("settings-autostart"), Some(tr!("settings-autostart-desc")), |ui| {
                let btn = dropdown_button(ui, label(app.autostart), 200.0, tr!("settings-autostart"));
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 200.0);
                    for s in Start::ALL {
                        if option_row(ui, label(s), s == app.autostart).clicked() {
                            app.set_autostart(s);
                            ui.close();
                        }
                    }
                });
            });
            if let Some(e) = &app.autostart_error {
                ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
                ui.add_space(8.0);
            }
        }
        if crate::notify::SUPPORTED {
            divider(ui);
            let ok = crate::notify::available();
            let desc = if ok {
                tr!("settings-song-notifications-desc")
            } else {
                tr!("settings-song-notifications-unavailable")
            };
            ui.add_enabled_ui(ok, |ui| {
                setting_row(ui, tr!("settings-song-notifications"), Some(desc), |ui| {
                    toggle(ui, &mut app.song_notifications, tr!("settings-song-notifications"));
                });
            });
        }
        divider(ui);
        setting_row(ui, tr!("settings-collapse-sidebar"), Some(tr!("settings-collapse-sidebar-desc")), |ui| {
            // 表示されるものです。rail として始まる theme は setting を反転させます。
            let mut collapsed = super::shell::is_rail(app);
            if toggle(ui, &mut collapsed, tr!("settings-collapse-sidebar")).changed() {
                app.sidebar_collapsed = !app.sidebar_collapsed;
            }
        });
    });
}

/// Settings › Advanced です。window の描き方で、restart が必要です。
fn settings_advanced(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-advanced"), None, None, |ui| {
        if cfg!(target_os = "linux") {
            use super::titlebar::Choice;
            let dir = app.backend.data_dir().to_owned();
            let saved = Choice::load(&dir);
            setting_row(ui, tr!("settings-title-bar"), Some(tr!("settings-title-bar-desc")), |ui| {
                let btn = dropdown_button(ui, saved.label(), 120.0, tr!("settings-title-bar"));
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 120.0);
                    for c in Choice::ALL {
                        if option_row(ui, c.label(), c == saved).clicked() {
                            if let Err(e) = c.save(&dir) {
                                log::warn!("title bar: couldn't save the setting: {e}");
                            }
                            ui.close();
                        }
                    }
                });
            });
            divider(ui);
        }
        let api = crate::renderer::api_name();
        let title = tr!("settings-draw-with", api = api);
        let desc = tr!("extra-renderer-desc", api = api);
        setting_row(ui, &title, Some(&desc), |ui| {
            if toggle(ui, &mut app.wgpu_renderer, &title).changed() {
                use crate::renderer::Renderer;
                let r = if app.wgpu_renderer { Renderer::Wgpu } else { Renderer::OpenGl };
                if let Err(e) = crate::renderer::save(app.backend.data_dir(), r) {
                    log::warn!("renderer: couldn't save the setting: {e}");
                }
            }
        });
        if cfg!(windows) {
            divider(ui);
            let title = tr!("settings-disable-rtss");
            let desc = tr!("settings-disable-rtss-desc");
            setting_row(ui, title, Some(desc), |ui| {
                if toggle(ui, &mut app.disable_rtss, title).changed()
                    && let Err(e) = crate::rtss::save(app.backend.data_dir(), app.disable_rtss)
                {
                    log::warn!("rtss: couldn't save the setting: {e}");
                }
            });
        }
    });
}

/// Settings › Mini player です。
fn settings_mini(app: &mut App, ui: &mut Ui) {
    use super::mini;
    let dir = app.backend.data_dir().to_owned();
    let opengl = crate::renderer::active() == crate::renderer::Renderer::OpenGl;
    let desc = if opengl {
        tr!("settings-pill-mini-player-desc")
    } else {
        tr!("settings-pill-mini-player-desc-needs-opengl")
    };
    settings_section(ui, tr!("settings-mini-player"), None, None, |ui| {
        ui.add_enabled_ui(opengl, |ui| {
            setting_row(ui, tr!("settings-pill-mini-player"), Some(desc), |ui| {
                let mut on = opengl && mini::pill_saved(&dir);
                if toggle(ui, &mut on, tr!("settings-pill-mini-player")).changed()
                    && let Err(e) = mini::save_pill(&dir, on)
                {
                    log::warn!("mini player: couldn't save the style: {e}");
                }
            });
            divider(ui);
            setting_row(ui, tr!("settings-mini-autohide"), Some(tr!("settings-mini-autohide-desc")), |ui| {
                toggle(ui, &mut app.mini.lyrics_autohide, tr!("settings-mini-autohide"));
            });
            divider(ui);
            setting_row(ui, tr!("settings-mini-pill-extended"), Some(tr!("settings-mini-pill-extended-desc")), |ui| {
                toggle(ui, &mut app.mini.pill_extended, tr!("settings-mini-pill-extended"));
            });
            divider(ui);
            setting_row(ui, tr!("settings-mini-cover-bg"), Some(tr!("settings-mini-cover-bg-desc")), |ui| {
                toggle(ui, &mut app.mini.cover_bg, tr!("settings-mini-cover-bg"));
            });
            if app.mini.cover_bg {
                divider(ui);
                setting_row_wide(ui, tr!("settings-mini-cover-blur"), None, SLIDER_W, |ui| {
                    step_slider(ui, &mut app.mini.cover_blur, (0.0, 10.0, 1.0), Some(0.0), |v| format!("{}", v.round() as u32), tr!("settings-mini-cover-blur"));
                });
                divider(ui);
                setting_row_wide(ui, tr!("settings-mini-cover-opacity"), None, SLIDER_W, |ui| {
                    // level のように左から満たします。double-click では依然として100% になります。
                    step_slider_home(ui, &mut app.mini.cover_opacity, (0.0, 100.0, 1.0), Some(0.0), Some(100.0), |v| format!("{}%", v.round() as u32), tr!("settings-mini-cover-opacity"));
                });
            }
        });
        divider(ui);
        setting_row(ui, tr!("settings-keep-on-top"), Some(tr!("settings-keep-on-top-desc")), |ui| {
            let mut on = app.mini.pinned;
            if toggle(ui, &mut on, tr!("settings-keep-on-top")).changed() {
                app.mini.set_pinned(ui.ctx(), on);
            }
        });
        // winit は Wayland window を他のものの上に保持できません。X11 のもの (XWayland) はできます。
        if crate::wayland_session() {
            divider(ui);
            setting_row(ui, tr!("settings-keep-on-top-wayland"), Some(tr!("settings-keep-on-top-wayland-desc")), |ui| {
                toggle(ui, &mut app.mini_x11, tr!("settings-keep-on-top-wayland"));
            });
        }
    });
}

/// Settings › Appearance › Window material です。Windows 11 の Mica、Mica Alt、Acrylic です。
fn settings_backdrop(app: &mut App, ui: &mut Ui) {
    use crate::backdrop::{self, Backdrop};
    let saved = backdrop::load(app.backend.data_dir());
    let opengl = crate::renderer::active() == crate::renderer::Renderer::OpenGl;
    let desc = if opengl { tr!("settings-window-material-desc") } else { tr!("settings-window-material-desc-needs-opengl") };
    let mut pick = None;
    ui.add_enabled_ui(opengl, |ui| {
        setting_row(ui, tr!("settings-window-material"), Some(desc), |ui| {
            let btn = dropdown_button(ui, saved.label(), 160.0, tr!("settings-window-material"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 160.0);
                for b in Backdrop::ALL {
                    if option_row(ui, b.label(), b == saved).clicked() {
                        pick = Some(b);
                        ui.close();
                    }
                }
            });
        });
    });
    if let Some(b) = pick
        && let Err(e) = backdrop::save(app.backend.data_dir(), b)
    {
        log::warn!("backdrop: couldn't save the setting: {e}");
    }
}

/// Settings › App icon です。
fn settings_app_icon(app: &mut App, ui: &mut Ui) {
    // Linux desktop は app の menu entry から icon を取得します。
    let (what, more) = if cfg!(target_os = "linux") {
        (tr!("settings-app-icon-note-linux"), "")
    } else {
        (tr!("settings-app-icon-note"), " A pinned taskbar icon can take a moment to catch up.")
    };
    settings_section(ui, tr!("settings-app-icon"), Some(crate::appicon::get(app.app_icon).name()), Some(&format!("{what}.{more}")), |ui| {
        if filter_show(ui, what) {
            ui.add_space(14.0);
            app_icons(app, ui);
            ui.add_space(14.0);
        }
        divider(ui);
        setting_row(ui, tr!("settings-preview"), Some(tr!("settings-preview-desc")), |ui| {
            icon_preview(ui, crate::appicon::get(app.app_icon));
        });
    });
}

/// Settings › Connections です。Discord の section の上です (`presence::settings`)。
fn settings_connections(app: &mut App, ui: &mut Ui) {
    let mut remote_enabled = app.remote_enabled;
    // Stream Deck (remote control) はスマートフォン表示では出さない。
    let phone = super::shell::sidebar_narrow(ui.ctx()) || cfg!(target_os = "ios") || super::dev::simulate_ios();
    settings_section(ui, tr!("settings-connections"), None, None, |ui| {
        if !phone {
            setting_row(ui, tr!("settings-stream-deck"), Some(tr!("settings-stream-deck-desc")), |ui| {
                toggle(ui, &mut remote_enabled, tr!("settings-stream-deck"));
            });
            divider(ui);
        }
        let busy = app.lastfm_busy.load(Ordering::Relaxed);
        let desc = match &app.lastfm_user {
            Some(name) => tr!("settings-lastfm-connected", name = name.as_str()),
            None if busy => tr!("settings-lastfm-allow").to_owned(),
            None => tr!("settings-lastfm-desc").to_owned(),
        };
        let (mut connect, mut disconnect) = (false, false);
        setting_row(ui, "Last.fm", Some(&desc), |ui| {
            if app.lastfm_user.is_some() {
                disconnect = pill(ui, tr!("settings-disconnect"), None, false).clicked();
            } else if busy {
                widgets::loader(ui);
            } else {
                connect = pill(ui, tr!("settings-connect"), None, false).clicked();
            }
        });
        if connect {
            app.lastfm_sign_in();
        }
        if disconnect {
            app.lastfm_sign_out();
        }
        divider(ui);
        let busy = app.listenbrainz_busy.load(Ordering::Relaxed);
        let desc = match &app.listenbrainz_user {
            Some(name) => tr!("settings-listenbrainz-connected", name = name.as_str()),
            None => tr!("settings-listenbrainz-desc").to_owned(),
        };
        let (mut connect, mut disconnect) = (false, false);
        let typed = !app.listenbrainz_token.trim().is_empty();
        setting_row(ui, "ListenBrainz", Some(&desc), |ui| {
            if app.listenbrainz_user.is_some() {
                disconnect = pill(ui, tr!("settings-disconnect"), None, false).clicked();
            } else if busy {
                widgets::loader(ui);
            } else {
                connect = pill(ui, tr!("settings-connect"), None, typed).clicked() && typed;
            }
        });
        // search ではその row とともに表示されます。
        if app.listenbrainz_user.is_none() && filter_hit(&format!("ListenBrainz {desc}")) {
            let resp = super::text_field(ui, tr!("settings-user-token"), &mut app.listenbrainz_token, false, tr!("settings-listenbrainz-token-hint"));
            connect |= typed && !busy && resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.horizontal(|ui| {
                ui.hyperlink_to(widgets::ui_text(tr!("settings-listenbrainz-token-link"), theme::regular(12.5), if theme::light() { Color32::from_rgb(0, 102, 204) } else { Color32::from_rgb(62, 166, 255) }), "https://listenbrainz.org/settings/");
            });
            ui.add_space(12.0);
        }
        if connect {
            app.listenbrainz_connect();
        }
        if disconnect {
            app.listenbrainz_sign_out();
        }
    });
    app.remote_enabled = remote_enabled;
    // 一緒に聴くで一緒になった端末ごとの共有設定。room の参加者一覧でも同じ
    // 設定を変えられる。相手がいない間も、次回のためにここで見直せる。
    if super::shell::ios_ui() && !app.jam_share.is_empty() {
        let mut names: Vec<String> = app.jam_share.keys().cloned().collect();
        names.sort();
        settings_section(ui, tr!("settings-jam-sharing"), None, Some(tr!("settings-jam-sharing-desc")), |ui| {
            let last = names.len() - 1;
            for (i, name) in names.iter().enumerate() {
                let mut setting = app.jam_share.get(name).copied().unwrap_or_default();
                let before = setting;
                setting_row_wide(ui, name, None, 218.0, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(widgets::ui_text(tr!("jam-share-send"), theme::regular(12.5), theme::text_dim()));
                        toggle(ui, &mut setting.send, tr!("jam-share-send")).on_hover_text(tr!("jam-share-send-desc"));
                        ui.add_space(12.0);
                        ui.label(widgets::ui_text(tr!("jam-share-receive"), theme::regular(12.5), theme::text_dim()));
                        toggle(ui, &mut setting.receive, tr!("jam-share-receive")).on_hover_text(tr!("jam-share-receive-desc"));
                    });
                });
                if setting != before {
                    app.jam_share.insert(name.clone(), setting);
                }
                if i < last {
                    divider(ui);
                }
            }
        });
    }
}

/// Settings › Updates です。
fn settings_updates(app: &mut App, ui: &mut Ui) {
    let state = app.updater.as_ref().map(|u| u.state());
    let installed = super::updatable();
    let (mut check, mut restart, mut channel) = (false, false, None);
    settings_section(ui, tr!("settings-updates"), None, None, |ui| {
        use crate::update::State;
        let status = if !installed {
            tr!("settings-updates-dev-build").to_owned()
        } else {
            match &state {
                Some(State::Checking) => tr!("settings-checking-for-updates").to_owned(),
                Some(State::UpToDate) => tr!("settings-up-to-date", version = crate::update::current_version()),
                Some(State::Downloading { version, percent }) => tr!("settings-update-downloading", version = version.as_str(), percent = *percent),
                Some(State::Ready { version, .. }) => tr!("settings-update-ready", version = version.as_str()),
                Some(State::Available { version, .. }) => tr!("settings-update-available", version = version.as_str(), step = crate::update::package_step()),
                Some(State::RateLimited { until }) => {
                    let secs = until.saturating_duration_since(std::time::Instant::now()).as_secs();
                    tr!("settings-update-rate-limited", minutes = secs.div_ceil(60).max(1))
                }
                Some(State::Failed(e)) => tr!("settings-update-failed", error = e.to_string()),
                _ => tr!("settings-version", version = crate::update::current_version()),
            }
        };
        let auto_desc = if crate::update::packaged() {
            tr!("settings-automatic-updates-desc-packaged")
        } else {
            tr!("settings-automatic-updates-desc")
        };
        setting_row(ui, tr!("settings-automatic-updates"), Some(auto_desc), |ui| {
            ui.add_enabled_ui(installed, |ui| toggle(ui, &mut app.auto_update, tr!("settings-automatic-updates")));
        });
        divider(ui);
        // Flatpak は Flatpak が提供する version を取得します。選ぶ channel はありません。
        if !crate::update::flatpak() {
            let desc = tr!("extra-channel-release-desc");
            setting_row(ui, tr!("settings-update-channel"), Some(desc), |ui| {
                ui.add_enabled_ui(installed, |ui| {
                    let btn = dropdown_button(ui, if app.update_nightly { tr!("settings-nightly") } else { tr!("settings-stable") }, 140.0, tr!("settings-update-channel"));
                    widgets::menu_popup(&btn).show(|ui| {
                        widgets::menu_body(ui, 140.0);
                        for (label, nightly) in [(tr!("settings-stable"), false), (tr!("settings-nightly"), true)] {
                            if option_row(ui, label, nightly == app.update_nightly).clicked() {
                                channel = Some(nightly);
                                ui.close();
                            }
                        }
                    });
                });
            });
            divider(ui);
        }
        setting_row(ui, tr!("settings-status"), Some(&status), |ui| {
            if !installed {
                return;
            }
            match &state {
                Some(State::Ready { .. }) => restart = pill(ui, tr!("settings-restart-to-update"), Some(icon::SPARKLES), true).clicked(),
                // Flatpak には download するものはありません。Flatpak がそれを update します。
                Some(State::Available { url, .. }) if !crate::update::flatpak() => {
                    if pill(ui, tr!("settings-download"), Some(icon::SPARKLES), true).clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                    }
                }
                Some(State::Checking | State::Downloading { .. }) => {
                    widgets::loader(ui);
                }
                _ => check = pill(ui, tr!("settings-check-now"), None, false).clicked(),
            }
        });
        // 他の種類の Linux install です。この install の横に依然としてあります。
        if let Some((kind, cmd)) = crate::update::other_copy() {
            divider(ui);
            setting_row(ui, tr!("settings-another-copy"), Some(&tr!("settings-another-copy-desc", kind = kind.to_string(), cmd = cmd.to_string())), |_| {});
        }
        // 準備ができた version の release notes です。そうでない場合は実行中のものです。
        let (notes_v, ready) = match &state {
            Some(State::Ready { version, .. } | State::Available { version, .. }) => (version.clone(), true),
            _ => (crate::update::current_version(), false),
        };
        if let Some(md) = app.updater.as_ref().and_then(|u| u.notes(&notes_v)).filter(|_| !filtering()) {
            divider(ui);
            let id = egui::Id::unique(("whats-new-open", &notes_v));
            let mut open = ui.data(|d| d.get_temp(id)).unwrap_or(ready);
            ui.add_space(12.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
            let resp = widgets::named(resp, tr!("settings-whats-new")).on_hover_cursor(egui::CursorIcon::PointingHand);
            widgets::icon_at(ui, pos2(rect.left() + 8.0, rect.center().y), if open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }, 16.0, theme::text());
            ui.painter().text(pos2(rect.left() + 24.0, rect.center().y), Align2::LEFT_CENTER, tr!("settings-whats-new-in", version = notes_v.to_string()), theme::semibold(14.0), theme::text());
            if resp.clicked() {
                open = !open;
                ui.data_mut(|d| d.insert_temp(id, open));
            }
            if open {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(24.0);
                    ui.vertical(|ui| {
                        crate::ui::notes::show(ui, &crate::ui::notes::parse(&md), 13.5);
                        ui.add_space(6.0);
                        crate::ui::notes::github_link(ui);
                    });
                });
            }
            ui.add_space(12.0);
        }
    });
    if let Some(nightly) = channel {
        app.set_update_nightly(nightly);
    }
    if check && let Some(u) = &app.updater {
        u.check();
    }
    if restart {
        app.restart_to_update(ui.ctx());
    }
}

/// Settings › Keyboard shortcuts です。
fn settings_shortcuts(ui: &mut Ui) {
    settings_section(ui, tr!("settings-keyboard-shortcuts"), None, None, |ui| {
        let keys: &[(&str, &[&str])] = &[
            (tr!("settings-play-pause"), &[tr!("settings-space")]),
            (tr!("settings-next-previous-song"), &[tr!("settings-ctrl"), "→ / ←"]),
            (tr!("settings-volume-up-down"), &[tr!("settings-ctrl"), "↑ / ↓"]),
            (tr!("settings-shortcut-seek"), &["← / →"]),
            (tr!("settings-shortcut-command-palette"), &[tr!("settings-ctrl"), "K"]),
            (tr!("settings-search"), &[tr!("settings-ctrl"), "F"]),
            (tr!("settings-shortcut-find-in-list"), &[tr!("settings-ctrl"), tr!("settings-shift"), "F"]),
            (tr!("settings-lyrics-and-now-playing"), &["L"]),
            (tr!("settings-shortcut-full-screen"), &["F / F11"]),
            (tr!("settings-shortcut-video-fill"), &["Z"]),
            (tr!("settings-mini-player-on-off"), &[tr!("settings-ctrl"), "M"]),
            (tr!("settings-back-forward"), &[tr!("settings-alt"), "← / →"]),
            (tr!("settings-shortcut-back-forward-mouse"), &[tr!("settings-side-buttons")]),
            (tr!("settings-refresh-the-page"), &[tr!("settings-f5-ctrl-r")]),
            (tr!("settings-zoom-in-out"), &[tr!("settings-ctrl"), "+ / −"]),
            (tr!("settings-shortcut-zoom-reset"), &[tr!("settings-ctrl"), "0"]),
            (tr!("settings-shortcut-leave"), &[tr!("settings-esc")]),
        ];
        for (i, (what, combo)) in keys.iter().enumerate() {
            if !filter_show(ui, &format!("{what} {}", combo.join(" "))) {
                continue;
            }
            if i > 0 {
                divider(ui);
            }
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
            ui.painter().text(pos2(rect.left(), rect.center().y), Align2::LEFT_CENTER, *what, theme::regular(14.0), theme::text());
            let mut x = rect.right();
            for (j, k) in combo.iter().enumerate().rev() {
                x = keycap(ui, pos2(x, rect.center().y), k) - 6.0;
                if j > 0 {
                    let plus = ui.painter().text(pos2(x, rect.center().y), Align2::RIGHT_CENTER, "+", theme::regular(13.0), theme::text_dim());
                    x = plus.left() - 6.0;
                }
            }
        }
    });
}

/// Settings › About です。
fn settings_about(app: &mut App, ui: &mut Ui) {
    settings_section(ui, tr!("settings-about"), None, None, |ui| {
        // app 内では text は選択できません。bug report 用の version は
        // button で copy されるか、row を double-click して copy されます。
        // 素の version です。bug report の "ytm-rs version" field が求めるものです。
        let version = crate::update::build_version();
        // row は hover のみを感知するため、余分な Tab stop にはなりません。pill が keyboard と screen reader 用のものです。
        // keyboard と screen reader 用のものです。
        let (mut copy, mut on_pill) = (false, false);
        let row = setting_row_response(ui, &format!("ytm-rs {version}"), Some(tr!("settings-about-tagline")), 210.0, |ui| {
            let p = pill(ui, tr!("settings-copy"), Some(icon::COPY), false);
            (copy, on_pill) = (p.clicked(), p.contains_pointer());
        });
        let twice = row.filter(|r| r.contains_pointer() && !on_pill).is_some_and(|r| {
            r.on_hover_text(tr!("settings-copy-version-tip"));
            let (click, double, now) = ui.input(|i| {
                let p = &i.pointer;
                (p.primary_clicked(), p.button_double_clicked(egui::PointerButton::Primary), i.time)
            });
            let delay = ui.ctx().options(|o| o.input_options.max_double_click_delay);
            // 両方の click が row 上に着地しなければなりません。その上の popup を閉じた最初の click は数えられません。
            let id = egui::Id::unique("about-version-click");
            let last = ui.data_mut(|d| {
                let last = d.get_temp::<f64>(id);
                if click {
                    d.insert_temp(id, now);
                }
                last
            });
            click && double && last.is_some_and(|t| now - t <= delay)
        });
        if copy || twice {
            ui.ctx().copy_text(version);
            app.toast(tr!("settings-version-copied"));
        }
        divider(ui);
        setting_row(ui, tr!("settings-log-files"), Some(tr!("settings-log-files-desc")), |ui| {
            if pill(ui, tr!("settings-open"), Some(icon::FOLDER_OPEN), false).clicked() {
                crate::downloads::open_dir(&crate::data_dir());
            }
        });
        for (title, desc) in [
            (tr!("settings-lyrics"), tr!("settings-about-lyrics-sources")),
            (tr!("settings-themes"), tr!("settings-about-themes-credit")),
            (tr!("settings-background"), tr!("settings-about-background-credit")),
            (tr!("settings-fonts-and-icons"), tr!("settings-about-fonts-credit")),
        ] {
            divider(ui);
            setting_row(ui, title, Some(desc), |_| {});
        }
    });
}

/// ページの最後のものです。app icon、その名前、その download 数です。
fn settings_sign_off(app: &mut App, ui: &mut Ui) {
    let downloads = app.updater.as_ref().and_then(|u| u.downloads());
    let text = match downloads {
        // language がその複数形を選ぶための数です。separator 付きで表示されます。
        Some(n) => tr!("settings-downloads-and-counting", count = n, shown = thousands(n)),
        None => tr!("settings-counting-downloads").to_owned(),
    };
    ui.add_space(40.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 96.0), Sense::hover());
    icon_at(ui, crate::appicon::get(app.app_icon), Rect::from_center_size(pos2(rect.center().x, rect.top() + 22.0), vec2(44.0, 44.0)));
    ui.painter().text(pos2(rect.center().x, rect.top() + 58.0), Align2::CENTER_CENTER, "ytm-rs", theme::bold(17.0), theme::text());
    ui.painter().text(pos2(rect.center().x, rect.top() + 82.0), Align2::CENTER_CENTER, text, theme::regular(13.0), theme::text_dim());
}

/// Settings › Network です。stream fallback、proxy、connection test です。
fn network(app: &mut App, ui: &mut Ui) {
    use crate::proxy::{self, Setting};
    const HIGHLIGHT_SECS: f64 = 3.0;
    let label = tr!("settings-backup-stream");
    setting_row(ui, label, Some(tr!("settings-backup-stream-desc")), |ui| {
        let response = toggle(ui, &mut app.backup_stream, label);
        let now = ui.input(|input| input.time);
        if std::mem::take(&mut app.reveal_backup_setting) {
            response.scroll_to_me(Some(egui::Align::Center));
            response.request_focus();
            app.backup_setting_highlight_until = now + HIGHLIGHT_SECS;
        }
        let remaining = app.backup_setting_highlight_until - now;
        if remaining > 0.0 {
            let elapsed = (HIGHLIGHT_SECS - remaining) as f32;
            let pulse = 0.5 + 0.5 * (elapsed * std::f32::consts::TAU).cos();
            let fade = (remaining / theme::secs(0.25)).min(1.0) as f32;
            let color = theme::with_alpha(app.accent_color(), (0.2 + 0.8 * pulse) * fade);
            let stroke = egui::Stroke::new(2.0, color);
            ui.painter().rect_stroke(response.rect.expand(4.0), response.rect.height() / 2.0 + 4.0, stroke, egui::StrokeKind::Outside);
            ui.ctx().request_repaint();
        }
        if response.changed() {
            app.backend.set_backup_stream(app.backup_stream);
        }
    });
    divider(ui);
    let same = |a: &Setting, b: &Setting| std::mem::discriminant(a) == std::mem::discriminant(b);
    let mut pick = None;
    setting_row(ui, tr!("settings-proxy"), Some(tr!("settings-proxy-desc")), |ui| {
        let btn = dropdown_button(ui, app.proxy_mode.label(), 220.0, tr!("settings-proxy"));
        widgets::menu_popup(&btn).show(|ui| {
            widgets::menu_body(ui, 220.0);
            for s in [Setting::System, Setting::Off, Setting::Custom(String::new())] {
                if option_row(ui, s.label(), same(&s, &app.proxy_mode)).clicked() {
                    pick = Some(s);
                    ui.close();
                }
            }
        });
    });
    if let Some(s) = pick {
        app.proxy_error = None;
        *app.proxy_test.lock().unwrap() = None;
        app.proxy_mode = s.clone();
        // System と Off は選んだ時点で有効になります。custom address は保存された時点で有効になります。
        if !matches!(s, Setting::Custom(_)) {
            match proxy::save(app.backend.data_dir(), &s) {
                Ok(()) => app.proxy_saved = s,
                Err(e) => app.proxy_error = Some(format!("{e:#}")),
            }
        }
    }
    match &app.proxy_mode {
        Setting::System => {
            divider(ui);
            // registry から読み取ります。frame ごとではなく、数秒ごとです。
            let now = ui.input(|i| i.time);
            let id = egui::Id::unique("windows-proxy-desc");
            let cached = ui.data(|d| d.get_temp::<(f64, String)>(id)).filter(|(at, _)| now - at < 2.0);
            let desc = match cached {
                Some((_, desc)) => desc,
                None => {
                    let desc = match (proxy::system(), cfg!(windows)) {
                        (Some(p), true) => tr!("settings-proxy-windows-uses", proxy = proxy::redact(&p)),
                        (None, true) => tr!("settings-proxy-windows-none").to_owned(),
                        (Some(p), false) => tr!("settings-proxy-environment-sets", proxy = proxy::redact(&p)),
                        (None, false) => tr!("settings-proxy-environment-none").to_owned(),
                    };
                    ui.data_mut(|d| d.insert_temp(id, (now, desc.clone())));
                    desc
                }
            };
            setting_row(ui, if cfg!(windows) { tr!("settings-windows-proxy") } else { tr!("settings-system-proxy") }, Some(&desc), |_| {});
        }
        Setting::Custom(_) if !filter_hit(tr!("settings-proxy-address")) => {}
        Setting::Custom(_) => {
            divider(ui);
            ui.add_space(12.0);
            super::text_field(ui, tr!("settings-address"), &mut app.proxy_url, false, "http://127.0.0.1:8080 or socks5://user:pass@host:1080");
            ui.add_space(10.0);
            let custom = Setting::Custom(app.proxy_url.trim().to_owned());
            let saved = app.proxy_saved == custom;
            let mut save = false;
            ui.horizontal(|ui| {
                save = pill(ui, if saved { tr!("settings-saved") } else { tr!("settings-save") }, None, !saved).clicked() && !saved;
                ui.add_space(8.0);
                let note = if cfg!(windows) { tr!("settings-proxy-password-note") } else { tr!("settings-proxy-password-note-system") };
                widgets::note(ui, note, theme::regular(12.5), theme::text_dim());
            });
            if save {
                match proxy::save(app.backend.data_dir(), &custom) {
                    Ok(()) => {
                        app.proxy_saved = custom;
                        app.proxy_error = None;
                    }
                    Err(e) => app.proxy_error = Some(format!("{e:#}")),
                }
            }
            ui.add_space(12.0);
        }
        Setting::Off => {}
    }
    if let Some(e) = &app.proxy_error {
        ui.label(RichText::new(e).font(theme::regular(12.5)).color(theme::RED));
        ui.add_space(8.0);
    }
    divider(ui);
    let result = app.proxy_test.lock().unwrap().clone();
    let desc = match &result {
        Some(Some((_, msg))) => msg.clone(),
        Some(None) => tr!("settings-checking").to_owned(),
        None => tr!("settings-proxy-test-desc").to_owned(),
    };
    setting_row(ui, tr!("settings-test-connection"), Some(&desc), |ui| {
        if matches!(result, Some(None)) {
            widgets::loader(ui);
        } else if pill(ui, tr!("settings-test"), None, false).clicked() {
            let s = match &app.proxy_mode {
                Setting::Custom(_) => Setting::Custom(app.proxy_url.trim().to_owned()),
                other => other.clone(),
            };
            let (slot, b) = (app.proxy_test.clone(), app.backend.clone());
            *slot.lock().unwrap() = Some(None);
            app.backend.spawn(async move {
                let out = match proxy::test(&s).await {
                    Ok(t) => (true, tr!("settings-test-working", ms = t.as_millis() as u64)),
                    Err(e) => (false, tr!("settings-test-failed", error = format!("{e:#}"))),
                };
                *slot.lock().unwrap() = Some(Some(out));
                b.wake();
            });
        }
    });
}

/// icon picker です。均等な row に icon ごとに tile を配置し、横に5つです (狭すぎる場合は2つ)。
fn app_icons(app: &mut App, ui: &mut Ui) {
    let gap = 12.0;
    let avail = ui.available_width();
    let cols = if avail + gap >= 5.0 * (92.0 + gap) { 5.0 } else { 2.0 };
    let w = ((avail + gap) / cols - gap).floor();
    let mut picked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        ui.horizontal_wrapped(|ui| {
            for v in crate::appicon::ALL {
                if app_icon_tile(ui, v, w, app.app_icon == v.id, app.accent_color()).clicked() {
                    picked = Some(v.id);
                }
            }
        });
    });
    if let Some(id) = picked {
        app.set_app_icon(ui.ctx(), id);
    }
}

fn app_icon_tile(ui: &mut Ui, v: &crate::appicon::Variant, w: f32, selected: bool, accent: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 112.0), Sense::click());
    let resp = named(resp, &tr!("settings-app-icon-named", name = v.name())).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
    let painter = ui.painter();
    painter.rect_filled(rect, 12.0, theme::glass(0.03 + 0.04 * h).lerp_to_gamma(theme::with_alpha(accent, 0.14), s));
    let ring = theme::glass(0.06).lerp_to_gamma(accent, s);
    painter.rect_stroke(rect, 12.0, egui::Stroke::new(2.0, ring), egui::StrokeKind::Inside);
    icon_at(ui, v, Rect::from_center_size(pos2(rect.center().x, rect.top() + 46.0), Vec2::splat(56.0)));
    // 狭い tile はより小さい label を使い、"YouTube Music" が依然として収まるようにします。
    let font = theme::semibold(if w >= 108.0 { 13.0 } else { 12.0 });
    let label = widgets::galley(ui, v.name(), font.clone(), theme::text(), w - 8.0);
    widgets::text_at(ui, pos2(rect.center().x - label.size().x / 2.0, rect.top() + 84.0), v.name(), font, theme::text(), w - 8.0);
    resp
}

/// dark な taskbar 上の選ばれた icon です。実行中の app として (24 px) と tray 内 (16 px) です。
fn icon_preview(ui: &mut Ui, v: &crate::appicon::Variant) {
    let (rect, _) = ui.allocate_exact_size(vec2(236.0, 48.0), Sense::hover());
    let rect = Rect::from_min_size(pos2(ui.max_rect().right() - 236.0, rect.top()), rect.size());
    let painter = ui.painter();
    painter.rect(rect, 10.0, Color32::from_rgb(28, 28, 28), egui::Stroke::new(1.0, Color32::from_white_alpha(18)), egui::StrokeKind::Inside);
    let mut x = rect.left() + 12.0;
    for c in [Color32::from_rgb(58, 123, 213), Color32::from_rgb(242, 179, 61)] {
        painter.rect_filled(Rect::from_center_size(pos2(x + 18.0, rect.center().y), Vec2::splat(20.0)), 4.0, c);
        x += 42.0;
    }
    let app = Rect::from_center_size(pos2(x + 20.0, rect.center().y), Vec2::splat(40.0));
    painter.rect_filled(app, 6.0, Color32::from_white_alpha(18));
    icon_at(ui, v, Rect::from_center_size(app.center() - vec2(0.0, 3.0), Vec2::splat(24.0)));
    painter.rect_filled(Rect::from_center_size(pos2(app.center().x, app.bottom() - 5.0), vec2(14.0, 3.0)), 2.0, Color32::from_rgb(108, 180, 255));
    x = app.right() + 10.0;
    painter.vline(x, Rect::from_center_size(rect.center(), vec2(1.0, 24.0)).y_range(), egui::Stroke::new(1.0, Color32::from_white_alpha(30)));
    icon_at(ui, v, Rect::from_center_size(pos2(x + 20.0, rect.center().y), Vec2::splat(16.0)));
    painter.text(pos2(x + 38.0, rect.center().y), Align2::LEFT_CENTER, "9:41 PM", theme::regular(12.0), Color32::from_gray(230));
}

/// `v` を `rect` に描きます。その size に物理 pixel で合う ICO entry からです。
fn icon_at(ui: &Ui, v: &crate::appicon::Variant, rect: Rect) {
    let px = (rect.width() * ui.ctx().pixels_per_point()).ceil() as u32;
    let png = v.png(px);
    egui::Image::from_bytes(format!("bytes://app-icon/{}-{}.png", v.id, png.len()), png).paint_at(ui, rect);
}

/// font setting です。theme 自体のもの、bundled face、またはこの PC に install されたものです。
/// 新しい選択を返します (theme のものは "")。
fn font_picker(ui: &mut Ui) -> Option<String> {
    let current = theme::font_choice();
    font_picker_for(ui, &current, tr!("settings-themes-font"), tr!("settings-font"))
}

fn font_picker_for(ui: &mut Ui, current: &str, default_label: &str, a11y: &str) -> Option<String> {
    let btn = dropdown_button(ui, if current.is_empty() { default_label } else { current }, 220.0, a11y);
    let just_opened = btn.clicked();
    let mut picked = None;
    widgets::menu_popup(&btn).show(|ui| {
        widgets::menu_body(ui, 220.0);
        dropdown_list(ui, 360.0, |ui| {
            let mut row = |ui: &mut Ui, label: &str, value: &str| {
                let on = current.eq_ignore_ascii_case(value);
                let r = option_row(ui, label, on);
                if on && just_opened {
                    r.scroll_to_me(Some(egui::Align::Center));
                }
                if r.clicked() {
                    picked = Some(value.to_owned());
                    ui.close();
                }
            };
            row(ui, default_label, "");
            for name in theme::BUNDLED_FONTS {
                row(ui, name, name);
            }
            // スマホでは端末フォントの列挙・選択ができないため、「この PC に
            // インストール済み」の注記とインストール済みフォントの一覧自体を
            // 出さない (選べるのは同梱フォントのみ)。
            let phone = super::shell::sidebar_narrow(ui.ctx()) || cfg!(target_os = "ios") || super::dev::simulate_ios();
            if !phone {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    widgets::note(ui, tr!("settings-installed-on-this-pc"), theme::semibold(12.0), theme::text_faint());
                });
                ui.add_space(4.0);
                let ctx = ui.ctx().clone();
                match theme::installed_fonts(move || ctx.request_repaint()) {
                    Some(fonts) => {
                        for f in fonts {
                            row(ui, &f.name, &f.name);
                        }
                    }
                    None => {
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            widgets::note(ui, tr!("settings-looking-for-fonts"), theme::regular(13.0), theme::text_dim());
                        });
                    }
                }
            }
        });
    });
    picked.filter(|p| *p != current)
}

/// system の選択に従う output device です。Linux では ALSA の default で、
/// PipeWire または PulseAudio が動作している場所ではそれらを通じて再生されます。
fn system_default() -> &'static str {
    if cfg!(windows) { tr!("settings-windows-default") } else { tr!("settings-system-default") }
}

/// 音楽が再生される場所です。名前で示します。sound card のものか speaker のもので、存在しない場合はその旨を示します。
/// speaker は background で見つかるため、これは新たに読み取られます。
pub(super) fn destination_label(app: &App) -> String {
    use crate::destination::{self, Destination};
    let missing = || if app.destination_name.is_empty() { tr!("settings-not-connected", name = "?") } else { tr!("settings-not-connected", name = app.destination_name.as_str()) };
    match &app.destination {
        Destination::Local(None) => system_default().to_owned(),
        Destination::Local(Some(id)) => match app.output_devices.iter().find(|d| &d.id == id) {
            Some(d) => d.name.clone(),
            None if app.output_devices.is_empty() => app.destination_name.clone(),
            None => missing(),
        },
        Destination::Remote { members, .. } => match destination::find_all(members) {
            Some(found) => found.iter().map(|r| r.name.as_str()).collect::<Vec<_>>().join(", "),
            None => missing(),
        },
    }
}

fn play_on_picker(app: &mut App, ui: &mut Ui) {
    let btn = dropdown_button(ui, &destination_label(app), 210.0, tr!("settings-output-device"));
    let popup = widgets::menu_popup(&btn);
    play_on_menu(app, btn.clicked(), popup, 340.0);
}

/// "Play on" です。`popup` 内 (`opened` はこの frame) です。この computer の sound card、次に network 上の speaker です。
/// network 上の speaker です。Settings › Playback と player bar の button 用です。
pub(super) fn play_on_menu(app: &mut App, opened: bool, popup: egui::Popup, width: f32) {
    use crate::destination::{self, Destination};
    // 開いたときに一覧表示されるため、接続したばかりの device が表示されます。その場合のみです。player
    // bar はこれを毎 frame 描画し、一覧表示はその都度 system に問い合わせます。
    // speaker を探し始めた時刻です。しばらくの間その旨を示すためです。それらは数秒で応答します。
    let since = egui::Id::unique("play-on-looking");
    if opened {
        let card = match &app.destination {
            Destination::Local(id) => id.as_deref(),
            Destination::Remote { .. } => None,
        };
        app.output_devices = crate::audio::output_devices(card);
        destination::discover();
        // 最初に時刻です。`data_mut` 内で読み取ると、それが保持する lock を待つことになります。
        let now = popup.ctx().input(|i| i.time);
        popup.ctx().data_mut(|d| d.insert_temp(since, now));
    }
    let mut pick: Option<(Destination, String)> = None;
    // pick しても開いたままです。speaker が接続するのを見るため、または再度選ぶためです。
    popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        // speaker は応答するにつれて現れ、選ばれてからしばらくして接続します。
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        widgets::menu_body(ui, width);
        // その中身の高さです。window に余地がある分を超えた場合のみ scroll します。
        let room = ui.ctx().viewport_rect().height() - 140.0;
        dropdown_list(ui, room.max(200.0), |ui| {
            super::layout::menu_caption(ui, tr!("settings-this-computer"));
            let speaker = Some(theme::icon::MONITOR_SPEAKER);
            // sound card は即座に再生します。見るものはないため、menu は以前と同様に閉じます。
            if option_row_marked(ui, system_default(), speaker, app.destination == Destination::Local(None)).clicked() {
                pick = Some((Destination::Local(None), String::new()));
                ui.close();
            }
            for d in &app.output_devices {
                if option_row_marked(ui, &d.name, speaker, app.destination == Destination::Local(Some(d.id.clone()))).clicked() {
                    pick = Some((Destination::Local(Some(d.id.clone())), d.name.clone()));
                    ui.close();
                }
            }
            widgets::menu_divider(ui);
            super::layout::menu_caption(ui, tr!("settings-on-your-network"));
            // speaker には network を調べる必要があり、Windows の firewall がそれについて問い合わせます。
            // 要求された場合のみです。menu はそれらが現れるまで開いたままです。これは
            // Settings › Playback の setting であるため、on のままです。その switch はここでもそれを off にします。
            let hint = (!app.local_network).then(|| tr!("settings-local-network-hint"));
            if switch_row(ui, theme::icon::AIRPLAY, &mut app.local_network, tr!("settings-local-network"), hint).changed() {
                app.set_local_network();
                if app.local_network {
                    let now = ui.input(|i| i.time);
                    ui.data_mut(|d| d.insert_temp(since, now));
                }
            }
            if !app.local_network {
                return;
            }
            let found = destination::receivers();
            let state = app.audio.remote_state();
            for r in &found {
                if speaker_row(ui, r, app.destination.has(&r.id), &state).clicked() {
                    pick = Some((Destination::speaker(r), r.name.clone()));
                }
            }
            // 探している状態です。開いてから `LOOKING` の間です。その後はなし、または存在しない旨です。
            const LOOKING: f64 = 8.0;
            let now = ui.input(|i| i.time);
            let looking = ui.data(|d| d.get_temp::<f64>(since)).is_some_and(|t| now - t < LOOKING);
            let note = match (looking, found.is_empty()) {
                (true, true) => Some(tr!("settings-airplay-searching")),
                (true, false) => Some(tr!("settings-speakers-searching-more")),
                (false, true) => Some(tr!("settings-speakers-none")),
                (false, false) => None,
            };
            if let Some(note) = note {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
                if looking {
                    spinner(ui, pos2(r.left() + 20.0, r.center().y), 5.0, theme::text_faint());
                }
                widgets::text_at(ui, pos2(r.left() + 38.0, r.center().y - 8.0), note, theme::regular(13.0), theme::text_faint(), r.width() - 50.0);
            }
        });
    });
    if let Some((to, name)) = pick {
        app.audio.send(crate::audio::AudioCmd::SetDestination(to.clone()));
        app.destination = to;
        app.destination_name = name;
    }
}

/// 回る小さな円です。途中のものに対するものです。
fn spinner(ui: &Ui, center: egui::Pos2, radius: f32, color: egui::Color32) {
    let a = ui.input(|i| i.time) as f32 * 6.0;
    let points = (0..16).map(|i| {
        let t = a + i as f32 * 0.28;
        center + vec2(t.cos(), t.sin()) * radius
    });
    ui.painter().add(egui::Shape::line(points.collect(), egui::Stroke::new(1.5, color)));
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
}

/// "Play on" における network 上の speaker です。その種類の icon、その名前と種類、選ばれたものには check、
/// 接続中は spinner、またはその下で再生されていない理由です。
fn speaker_row(ui: &mut Ui, r: &crate::destination::Receiver, selected: bool, state: &crate::audio::RemoteState) -> egui::Response {
    use crate::audio::RemoteState;
    let why = match state {
        RemoteState::Failed(why) if selected => Some(why.as_str()),
        _ => None,
    };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), if why.is_some() { 52.0 } else { 34.0 }), Sense::click());
    let resp = widgets::named(resp, &r.name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    if h > 0.0 || selected {
        ui.painter().rect_filled(rect, theme::menu_item_radius(), theme::glass(0.05 * selected as u8 as f32 + 0.08 * h));
    }
    let kind = r.best();
    let y = rect.top() + 17.0;
    let x = rect.left() + 38.0;
    widgets::icon_at(ui, pos2(rect.left() + 20.0, y), kind.icon(), 15.0, theme::text_dim());
    let label = ui.painter().layout_no_wrap(kind.label().to_owned(), theme::regular(12.0), theme::text_faint());
    // 端に配置し、check がある row のみにそのための余地を残します。
    let label_x = rect.right() - if selected { 36.0 } else { 12.0 } - label.size().x;
    ui.painter().galley(pos2(label_x, y - label.size().y / 2.0), label, theme::text_faint());
    let font = if selected { theme::semibold(14.0) } else { theme::regular(14.0) };
    widgets::text_at_elided(ui, pos2(x, y - 9.0), &r.name, font, theme::text(), label_x - 10.0 - x);
    if selected {
        let mark = pos2(rect.right() - 16.0, y);
        if *state == RemoteState::Connecting {
            spinner(ui, mark, 6.0, theme::text());
        } else {
            widgets::icon_at(ui, mark, theme::icon::CHECK, 15.0, theme::text());
        }
    }
    if let Some(why) = why {
        widgets::text_at_elided(ui, pos2(x, y + 10.0), why, theme::regular(12.0), theme::text_dim(), rect.right() - 16.0 - x);
    }
    resp
}

/// 末尾に switch を持つ menu row で、その label の下に `hint` があります。そのどこを click しても
/// `on` が切り替わります。1つの control です。switch は描かれるのみで、lyrics menu のものと同様です。
fn switch_row(ui: &mut Ui, mark: char, on: &mut bool, label: &str, hint: Option<&str>) -> egui::Response {
    // label と hint は折り返します。一部の language では switch の横に1行で収まりません。
    let w = ui.available_width();
    let label_g = ui.painter().layout(label.to_owned(), theme::regular(14.0), theme::text(), w - 89.0);
    let hint_g = hint.map(|h| ui.painter().layout(h.to_owned(), theme::regular(12.0), theme::text_faint(), w - 50.0));
    let height = 16.0 + label_g.size().y + hint_g.as_ref().map_or(0.0, |g| 1.0 + g.size().y);
    let (rect, resp) = ui.allocate_exact_size(vec2(w, height.max(34.0)), Sense::click());
    let mut resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let value = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), value, label));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    if h > 0.0 {
        ui.painter().rect_filled(rect, theme::menu_item_radius(), theme::glass(0.08 * h));
    }
    let t = theme::anim_bool(ui.ctx(), resp.id.with("t"), value, 0.16);
    let track = Rect::from_center_size(pos2(rect.right() - 27.0, rect.top() + 17.0), vec2(32.0, 18.0));
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    ui.painter().rect_filled(track, 9.0, theme::lerp_color(theme::glass(0.16 + 0.06 * h), accent, t));
    ui.painter().circle_filled(pos2(egui::lerp(track.left() + 9.0..=track.right() - 9.0, t), track.center().y), 7.0, Color32::WHITE);
    let x = rect.left() + 38.0;
    widgets::icon_at(ui, pos2(rect.left() + 20.0, rect.top() + 17.0), mark, 15.0, theme::text_dim());
    let label_h = label_g.size().y;
    ui.painter().galley(pos2(x, rect.top() + 8.0), label_g, theme::text());
    if let Some(g) = hint_g {
        ui.painter().galley(pos2(x, rect.top() + 9.0 + label_h), g, theme::text_faint());
    }
    resp
}

/// equalizer preset の名前 (`eq::PRESETS` のもの) です。app の language です。
fn eq_preset_label(name: &'static str) -> &'static str {
    eq_preset_message(name).unwrap_or(name)
}

fn eq_preset_message(name: &str) -> Option<&'static str> {
    Some(match name {
        "Flat" => tr!("settings-eq-flat"),
        "Bass boost" => tr!("settings-eq-bass-boost"),
        "Treble boost" => tr!("settings-eq-treble-boost"),
        "Vocal" => tr!("settings-eq-vocal"),
        "Rock" => tr!("settings-eq-rock"),
        "Pop" => tr!("settings-eq-pop"),
        "Electronic" => tr!("settings-eq-electronic"),
        "Acoustic" => tr!("settings-eq-acoustic"),
        "Classical" => tr!("settings-eq-classical"),
        "Late night" => tr!("settings-eq-late-night"),
        _ => return None,
    })
}

/// Settings › Playback › Equalizer です。
fn settings_equalizer(app: &mut App, ui: &mut Ui) {
    use crate::audio::eq;
    settings_section(ui, tr!("settings-equalizer"), None, None, |ui| {
        setting_row(ui, tr!("settings-equalizer"), Some(tr!("settings-equalizer-desc")), |ui| {
            if toggle(ui, &mut app.eq_on, tr!("settings-equalizer")).changed() {
                app.set_eq();
            }
        });
        ui.add_enabled_ui(app.eq_on, |ui| {
            divider(ui);
            setting_row(ui, tr!("settings-preset"), None, |ui| {
                let btn = dropdown_button(ui, eq::preset_name(&app.eq_gains).map_or(tr!("settings-custom"), eq_preset_label), 180.0, tr!("settings-equalizer-preset"));
                let mut pick = None;
                widgets::menu_popup(&btn).show(|ui| {
                    widgets::menu_body(ui, 200.0);
                    dropdown_list(ui, 380.0, |ui| {
                        for (name, gains) in &eq::PRESETS {
                            if option_row(ui, eq_preset_label(name), app.eq_gains == *gains).clicked() {
                                pick = Some(*gains);
                                ui.close();
                            }
                        }
                    });
                });
                if let Some(g) = pick {
                    app.eq_gains = g;
                    app.set_eq();
                }
            });
            if filter_show(ui, tr!("settings-equalizer-search-words")) {
                divider(ui);
                if eq_bands(ui, &mut app.eq_gains) {
                    app.set_eq();
                }
            }
            divider(ui);
            setting_row(ui, tr!("settings-prevent-clipping"), Some(tr!("settings-prevent-clipping-desc")), |ui| {
                if toggle(ui, &mut app.eq_no_clip, tr!("settings-prevent-clipping")).changed() {
                    app.set_eq();
                }
            });
        });
    });
}

fn settings_tempo(app: &mut App, ui: &mut Ui) {
    let jam = app.jam.active();
    settings_section(ui, tr!("settings-playback-speed"), None, jam.then(tempo_in_jam), |ui| {
        setting_row(ui, tr!("settings-playback-speed"), Some(tr!("settings-playback-speed-desc")), |ui| {
            toggle(ui, &mut app.tempo_on, tr!("settings-playback-speed"));
        });
        ui.add_enabled_ui(app.tempo_on && !jam, |ui| {
            use crate::audio::tempo::{MAX_SPEED, MIN_SPEED};
            divider(ui);
            setting_row_wide(ui, tr!("settings-speed"), None, SLIDER_W, |ui| {
                step_slider(ui, &mut app.speed, (MIN_SPEED, MAX_SPEED, 0.05), Some(1.0), times, tr!("settings-speed"));
            });
            divider(ui);
            setting_row(ui, tr!("settings-keep-pitch"), Some(tr!("settings-keep-pitch-desc")), |ui| {
                toggle(ui, &mut app.keep_pitch, tr!("settings-keep-pitch"));
            });
            divider(ui);
            setting_row_wide(ui, tr!("settings-transpose"), Some(tr!("settings-transpose-desc")), SLIDER_W, |ui| {
                let mut v = app.transpose as f32;
                let max = crate::audio::tempo::MAX_SEMITONES as f32;
                step_slider(ui, &mut v, (-max, max, 1.0), Some(0.0), |v| semitones(v.round() as i32), tr!("settings-transpose"));
                app.transpose = v.round() as i32;
            });
        });
    });
}

pub(super) fn tempo_in_jam() -> &'static str {
    tr!("settings-playback-speed-jam-note")
}

/// 表示される speed です。1×、1.5×、1.25× です。
pub(super) fn times(v: f32) -> String {
    format!("{}×", (v * 100.0).round() / 100.0)
}

/// 表示される transpose です。0、+2、−3 です。
pub(super) fn semitones(n: i32) -> String {
    match n {
        0 => "0".to_owned(),
        n if n > 0 => format!("+{n}"),
        n => format!("\u{2212}{}", -n),
    }
}

/// equalizer の band 群です。vertical slider として、それらが共に作る curve の上にあります。
/// drag または click で1つを設定するか、double-click で 0 dB にします。
/// 1つが変わった場合は true です。
fn eq_bands(ui: &mut Ui, gains: &mut crate::audio::eq::Gains) -> bool {
    use crate::audio::eq::{BANDS, MAX_DB, response};
    const LABELS: [&str; 10] = ["31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k"];
    const NAMES: [&str; 10] = ["31 Hz", "62 Hz", "125 Hz", "250 Hz", "500 Hz", "1 kHz", "2 kHz", "4 kHz", "8 kHz", "16 kHz"];
    const GUTTER: f32 = 34.0;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 210.0), Sense::hover());
    let fade = if ui.is_enabled() { 1.0 } else { 0.45 };
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let p = ui.painter();
    let top = rect.top() + 26.0;
    let bottom = rect.bottom() - 30.0;
    let mid = (top + bottom) / 2.0;
    let y_of = |db: f32| mid - db / MAX_DB * (bottom - top) / 2.0;
    let col_w = (rect.width() - GUTTER) / BANDS.len() as f32;
    let x_of = |i: f32| rect.left() + GUTTER + col_w * (i + 0.5);
    for (db, text) in [(MAX_DB, "+12"), (0.0, "0"), (-MAX_DB, "−12")] {
        p.text(pos2(rect.left(), y_of(db)), Align2::LEFT_CENTER, text, theme::regular(11.5), theme::with_alpha(theme::text_dim(), fade));
    }
    p.line_segment([pos2(x_of(-0.5), mid), pos2(x_of(9.5), mid)], egui::Stroke::new(1.0, theme::glass(0.10 * fade)));
    // band は octave 間隔であるため、等間隔の column は log frequency axis 上にあります。
    // curve は band 間で ±12 を少し超える場合があります。そこで平らになって隠れるのではなく、上からはみ出します。
    // そこで平らになって隠れるのではなく、上からはみ出します。最初の band から最後の band まで描かれます。
    // それらを過ぎると filter の tail のみが表示され、slider はそれを設定しません。
    let db_at = response(gains);
    let curve: Vec<egui::Pos2> = (0..=180)
        .map(|k| {
            let i = 9.0 * k as f32 / 180.0;
            pos2(x_of(i), y_of(db_at(BANDS[0] * 2f32.powf(i))))
        })
        .collect();
    ui.painter_at(rect).add(egui::Shape::line(curve, egui::Stroke::new(2.0, theme::with_alpha(accent, 0.55 * fade))));
    let mut changed = false;
    for (i, g) in gains.iter_mut().enumerate() {
        let x = x_of(i as f32);
        // track と、その端を過ぎた knob の到達範囲のみです。label を click しても
        // band が最下部に送られることはありません。
        let col = Rect::from_min_max(pos2(x - col_w / 2.0, top - 8.0), pos2(x + col_w / 2.0, bottom + 8.0));
        let mut resp = ui.interact(col, ui.scope_id().with(("eq-band", i)), Sense::click_and_drag());
        let name = NAMES[i];
        let old = *g;
        if resp.double_clicked() {
            *g = 0.0;
        } else if let Some(pos) = resp.interact_pointer_pos()
            && (resp.dragged() || resp.clicked())
        {
            *g = (((mid - pos.y) / ((bottom - top) / 2.0) * MAX_DB * 2.0).round() / 2.0).clamp(-MAX_DB, MAX_DB);
        }
        if *g != old {
            changed = true;
            resp.mark_changed();
        }
        let value = *g;
        resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value as f64, name));
        let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeVertical);
        let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged() || resp.has_focus(), 0.12);
        let track = Rect::from_center_size(pos2(x, mid), vec2(4.0, bottom - top));
        p.rect_filled(track, 2.0, theme::glass(0.15 * fade));
        let knob = pos2(x, y_of(value));
        p.rect_filled(Rect::from_two_pos(pos2(x - 2.0, mid), pos2(x + 2.0, knob.y)), 2.0, theme::with_alpha(accent, fade));
        p.circle_filled(knob + vec2(0.0, 1.0), 7.0 + h, theme::shade(0.25 * fade));
        p.circle_filled(knob, 7.0 + h, theme::with_alpha(Color32::WHITE, fade));
        if h > 0.0 {
            let text = match value {
                0.0 => tr!("settings-0-db").to_owned(),
                v if v > 0.0 => format!("+{v} dB"),
                v => format!("−{} dB", -v),
            };
            p.text(pos2(x, rect.top() + 9.0), Align2::CENTER_CENTER, text, theme::semibold(12.0), theme::with_alpha(theme::text(), h * fade));
        }
        p.text(pos2(x, rect.bottom() - 12.0), Align2::CENTER_CENTER, LABELS[i], theme::regular(12.0), theme::with_alpha(theme::text_dim(), fade));
    }
    changed
}

/// Volume normalization の説明です。level が何をするか、再生中の song に何をするかです。
fn normalization_desc(app: &App) -> String {
    use crate::audio::Normalize;
    let what = match app.normalize {
        Normalize::Off => return tr!("settings-normalization-off-desc").to_owned(),
        Normalize::Normal => tr!("settings-normalization-normal-desc"),
        Normalize::Quiet => tr!("settings-normalization-quiet-desc"),
    };
    match (app.current().is_some(), super::shell::normalization_note(app)) {
        (true, Some(note)) => format!("{what} {note}"),
        _ => what.to_owned(),
    }
}

/// Settings › Sound です。crossfeed、mono、balance です。
fn stereo_settings(app: &mut App, ui: &mut Ui) {
    use crate::audio::stereo::Crossfeed;
    let before = app.stereo;
    // mono では何もすることはありません。それまでは off です (off として表示されます)。
    ui.add_enabled_ui(!app.stereo.mono, |ui| {
        setting_row(ui, tr!("settings-headphone-crossfeed"), Some(tr!("settings-headphone-crossfeed-desc")), |ui| {
            let shown = if app.stereo.mono { Crossfeed::Off } else { app.stereo.crossfeed };
            let btn = dropdown_button(ui, shown.label(), 120.0, tr!("settings-headphone-crossfeed"));
            widgets::menu_popup(&btn).show(|ui| {
                widgets::menu_body(ui, 120.0);
                for c in Crossfeed::ALL {
                    if option_row(ui, c.label(), c == app.stereo.crossfeed).clicked() {
                        app.stereo.crossfeed = c;
                        ui.close();
                    }
                }
            });
        });
    });
    divider(ui);
    setting_row(ui, tr!("settings-mono-audio"), Some(tr!("settings-mono-audio-desc")), |ui| {
        toggle(ui, &mut app.stereo.mono, tr!("settings-mono-audio"));
    });
    divider(ui);
    setting_row_wide(ui, tr!("settings-balance"), Some(tr!("settings-balance-desc")), SLIDER_W, |ui| {
        let mut b = app.stereo.balance as f32;
        let side = |v: f32| match v {
            0.0 => tr!("settings-centre").to_owned(),
            v if v < 0.0 => format!("L {}", -v),
            v => format!("R {v}"),
        };
        if step_slider(ui, &mut b, (-100.0, 100.0, 5.0), Some(0.0), side, tr!("settings-balance")).changed() {
            app.stereo.balance = b as i8;
        }
    });
    if app.stereo != before {
        app.audio.set_stereo(app.stereo);
    }
}

/// dropdown の閉じた状態です。選ばれた値と、glass pill 上の chevron です。
pub(super) fn dropdown_button(ui: &mut Ui, value: &str, width: f32, name: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 36.0), Sense::click());
    let resp = widgets::named(resp, name).on_hover_cursor(egui::CursorIcon::PointingHand);
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || open, 0.12);
    ui.painter().rect_filled(rect, 10.0, theme::glass(0.08 + 0.05 * h));
    widgets::text_at(ui, pos2(rect.left() + 14.0, rect.center().y - 9.0), value, theme::regular(14.0), theme::text(), rect.width() - 44.0);
    let glyph = if open { theme::icon::CHEVRON_UP } else { theme::icon::CHEVRON_DOWN };
    widgets::icon_at(ui, pos2(rect.right() - 18.0, rect.center().y), glyph, 15.0, theme::lerp_color(theme::text_dim(), theme::text(), h));
    resp
}

/// `max_height` を過ぎて scroll する dropdown list です。その間、row は thin な scrollbar の手前で止まり、
/// その下に潜ることはありません。
fn dropdown_list(ui: &mut Ui, max_height: f32, add: impl FnOnce(&mut Ui)) {
    let key = ui.scope_id().with("overflows");
    let overflows = ui.data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
    let scroll = &mut ui.spacing_mut().scroll;
    scroll.bar_width = 6.0;
    let gutter = scroll.bar_width + scroll.bar_outer_margin + 2.0;
    let out = egui::ScrollArea::vertical().max_height(max_height).auto_shrink([false, true]).show(ui, |ui| {
        if overflows {
            ui.set_max_width(ui.available_width() - gutter);
        }
        add(ui);
    });
    ui.data_mut(|d| d.insert_temp(key, out.content_size.y > out.inner_rect.height() + 0.5));
}

/// dropdown option です。hover glass と、選ばれたものへの check です。
pub(super) fn option_row(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    option_row_marked(ui, label, None, selected)
}

/// その前に icon がある option です。
fn option_row_marked(ui: &mut Ui, label: &str, mark: Option<char>, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    let resp = widgets::named(resp, label).on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    if h > 0.0 || selected {
        ui.painter().rect_filled(rect, theme::menu_item_radius(), theme::glass(0.05 * selected as u8 as f32 + 0.08 * h));
    }
    let font = if selected { theme::semibold(14.0) } else { theme::regular(14.0) };
    let mut x = rect.left() + 12.0;
    if let Some(m) = mark {
        widgets::icon_at(ui, pos2(x + 8.0, rect.center().y), m, 15.0, theme::text_dim());
        x += 26.0;
    }
    widgets::text_at(ui, pos2(x, rect.center().y - 9.0), label, font, theme::text(), rect.right() - 32.0 - x);
    if selected {
        widgets::icon_at(ui, pos2(rect.right() - 16.0, rect.center().y), theme::icon::CHECK, 15.0, theme::text());
    }
    resp
}

/// 12345 -> "12,345" です。
pub(super) fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// settings card の上の小さな見出しです。右側に任意の値があります。
pub(super) fn section_label(ui: &mut Ui, title: &str, value: Option<&str>) {
    ui.add_space(30.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    section_heading(ui, rect, title, value);
    ui.add_space(10.0);
}

fn section_heading(ui: &Ui, rect: Rect, title: &str, value: Option<&str>) {
    ui.painter().text(pos2(rect.left() + 2.0, rect.center().y), Align2::LEFT_CENTER, title, theme::bold(17.0), theme::text());
    if let Some(v) = value {
        ui.painter().text(pos2(rect.right() - 2.0, rect.center().y), Align2::RIGHT_CENTER, v, theme::semibold(13.0), theme::text_dim());
    }
}

/// section の見出しの横にある値です。search では、それが属する category です。
fn settings_value(value: Option<&str>) -> Option<String> {
    FILTER.with_borrow(|f| if f.words.is_empty() { value.map(str::to_owned) } else { Some(f.tab.to_owned()) })
}

fn settings_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::glass_panel(0.06))
        .stroke(egui::Stroke::new(1.0, theme::glass_panel(0.05)))
        .corner_radius(theme::panel_radius())
        .inner_margin(egui::Margin::symmetric(20, 6))
}

pub(super) fn settings_card(ui: &mut Ui, body: impl FnOnce(&mut Ui)) {
    settings_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        body(ui);
    });
}

/// Settings の section です。その見出し、それについての1行、row の card です。search では
/// 一致する row のみを表示し、一致しない場合は何も表示しません。
pub(super) fn settings_section(ui: &mut Ui, title: &str, value: Option<&str>, note: Option<&str>, body: impl FnOnce(&mut Ui)) {
    if !filtering() {
        // ページ自体の名前は、その最初の card の上にあり、既に header にあります。
        if FILTER.with_borrow(|f| f.tab == title) {
            ui.add_space(24.0);
        } else {
            section_label(ui, title, value);
        }
        if let Some(n) = note {
            widgets::note(ui, n, theme::regular(13.0), theme::text_dim());
            ui.add_space(12.0);
        }
        settings_card(ui, body);
        return;
    }
    FILTER.with_borrow_mut(|f| {
        f.section = title.to_owned();
        f.in_section = 0;
    });
    // child 内です。room を占めるかどうかを決めるために表示するものがあったかどうかに対するものです。
    const HEADING: f32 = 60.0;
    let area = ui.available_rect_before_wrap();
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("settings-section", title)).max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
    child.add_space(HEADING);
    let mut card = settings_frame().begin(&mut child);
    let w = card.content_ui.available_width();
    card.content_ui.set_width(w);
    body(&mut card.content_ui);
    if FILTER.with_borrow(|f| f.in_section > 0) {
        card.end(&mut child);
        let heading = Rect::from_min_size(pos2(area.left(), area.top() + 30.0), vec2(area.width(), 20.0));
        section_heading(ui, heading, title, settings_value(value).as_deref().filter(|v| *v != title));
        ui.advance_cursor_after_rect(child.min_rect());
    }
}

/// settings row です。左に title と description、右に control です。search で
/// 見つからない場合は除外されます。
pub(super) fn setting_row(ui: &mut Ui, title: &str, desc: Option<&str>, control: impl FnOnce(&mut Ui)) {
    setting_row_wide(ui, title, desc, 210.0, control);
}

/// control が `control_w` を占める settings row です。1つの control の 210 ではありません。
pub(super) fn setting_row_wide(ui: &mut Ui, title: &str, desc: Option<&str>, control_w: f32, control: impl FnOnce(&mut Ui)) {
    setting_row_response(ui, title, desc, control_w, control);
}

/// settings row と、その hover response です。search で除外される場合は `None` です。
fn setting_row_response(ui: &mut Ui, title: &str, desc: Option<&str>, control_w: f32, control: impl FnOnce(&mut Ui)) -> Option<egui::Response> {
    if !filter_show(ui, &format!("{title} {}", desc.unwrap_or_default())) {
        return None;
    }
    let w = ui.available_width();
    let base = widgets::ui_base();
    if w < 440.0 {
        let text_w = w;
        let title_g = widgets::galley_based(ui, title, theme::semibold(14.5), theme::text(), text_w, base);
        let desc_g = desc.map(|d| widgets::galley_wrapped_based(ui, d, theme::regular(12.5), theme::text_dim(), text_w, 4 * (1 + d.matches('\n').count()), base));
        let text_h = title_g.size().y + desc_g.as_ref().map_or(0.0, |g| g.size().y + 3.0);
        let ctl_h_id = ui.scope_id().with(("setting-ctl-h", title));
        let ctl_h = ui.data(|d| d.get_temp::<f32>(ctl_h_id)).unwrap_or(32.0);
        let pad_y = 12.0;
        let gap_y = 10.0;
        let h = pad_y + text_h + gap_y + ctl_h + pad_y;
        let (rect, row) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        let fade = if ui.is_enabled() { 1.0 } else { 0.45 };
        let top = rect.top() + pad_y;
        let x = |g: &egui::Galley| if base.is_some() { rect.left() + text_w - g.size().x } else { rect.left() };
        widgets::galley_tipped(ui, pos2(x(&title_g), top), title_g.clone(), theme::with_alpha(theme::text(), fade), title);
        if let (Some(d), Some(g)) = (desc, desc_g) {
            widgets::galley_tipped(ui, pos2(x(&g), top + title_g.size().y + 3.0), g, theme::with_alpha(theme::text_dim(), fade), d);
        }
        let ctl_top = top + text_h + gap_y;
        let mut cui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(pos2(rect.left(), ctl_top), vec2(w, 200.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Min).with_main_wrap(true)),
        );
        cui.spacing_mut().item_spacing.y = 8.0;
        control(&mut cui);
        let used_h = cui.min_rect().height().max(26.0);
        if (used_h - ctl_h).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(ctl_h_id, used_h));
            ui.ctx().request_repaint();
        }
        return Some(row);
    }
    // その room より広い control (一部の language では長い button label) は、
    // 前 frame での幅だけ、より多くを占めます。そのため text がその下に潜ることはありません。
    let drawn = ui.scope_id().with(("setting-control", title));
    let control_w = control_w.max(ui.data(|d| d.get_temp::<f32>(drawn)).unwrap_or(0.0));
    let text_w = (w - control_w - 20.0).max(200.0);
    let title_g = widgets::galley_based(ui, title, theme::semibold(14.5), theme::text(), text_w, base);
    // 最大で3行です。description 自体が始める行ごとにさらに同じだけ増えます。
    let desc_g = desc.map(|d| widgets::galley_wrapped_based(ui, d, theme::regular(12.5), theme::text_dim(), text_w, 3 * (1 + d.matches('\n').count()), base));
    let text_h = title_g.size().y + desc_g.as_ref().map_or(0.0, |g| g.size().y + 3.0);
    let h = (text_h + 26.0).max(58.0);
    let (rect, row) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let fade = if ui.is_enabled() { 1.0 } else { 0.45 };
    let top = rect.center().y - text_h / 2.0;
    // right-to-left の language では、text はその column の右側から始まります。
    let x = |g: &egui::Galley| if base.is_some() { rect.left() + text_w - g.size().x } else { rect.left() };
    let title_pos = pos2(x(&title_g), top);
    widgets::galley_tipped(ui, title_pos, title_g.clone(), theme::with_alpha(theme::text(), fade), title);
    if let (Some(d), Some(g)) = (desc, desc_g) {
        let desc_pos = pos2(x(&g), top + title_g.size().y + 3.0);
        widgets::galley_tipped(ui, desc_pos, g, theme::with_alpha(theme::text_dim(), fade), d);
    }
    let ctl = Rect::from_min_max(pos2(rect.left() + text_w + 20.0, rect.top()), rect.max);
    let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(ctl).layout(egui::Layout::right_to_left(egui::Align::Center)));
    control(&mut cui);
    let used = cui.min_rect().width();
    if used > control_w + 0.5 {
        ui.data_mut(|d| d.insert_temp(drawn, used));
        ui.ctx().request_repaint();
    }
    Some(row)
}

pub(super) fn divider(ui: &mut Ui) {
    // search では row が除外されます。表示される各 row が独自のものを描きます。
    if !filtering() {
        divider_line(ui);
    }
}

fn divider_line(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, theme::glass_panel(0.07));
}

/// accent で色付けされた on/off switch です。
pub(super) fn toggle(ui: &mut Ui, on: &mut bool, name: &str) -> egui::Response {
    let tl = crate::preset::active().app.toggle_look;
    let [tw, th] = tl.size.unwrap_or([44.0, 26.0]);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(tw, th), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let value = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), value, name));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let t = theme::anim_bool(ui.ctx(), resp.id.with("t"), value, 0.16);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.12);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let fade = if ui.is_enabled() { 1.0 } else { 0.4 };
    let off = theme::glass(0.16 + 0.06 * h);
    let off = if tl.outline { Color32::TRANSPARENT } else { off };
    ui.painter().rect_filled(rect, th / 2.0, theme::with_alpha(theme::lerp_color(off, accent, t), fade));
    if tl.outline && t < 1.0 {
        let line = match tl.off_outline {
            Some([px, a]) => egui::Stroke::new(px, theme::with_alpha(if theme::light() { Color32::BLACK } else { Color32::WHITE }, a * (1.0 - t) * fade)),
            None => egui::Stroke::new(1.5, theme::with_alpha(theme::text_dim(), (1.0 - t) * fade)),
        };
        ui.painter().rect_stroke(rect, th / 2.0, line, egui::StrokeKind::Inside);
    }
    if tl.on_outline && t > 0.0 {
        ui.painter().rect_filled(rect, th / 2.0, theme::with_alpha(theme::shade(1.0), t * fade));
        ui.painter().rect_stroke(rect, th / 2.0, egui::Stroke::new(2.0, theme::with_alpha(Color32::WHITE, t * fade)), egui::StrokeKind::Inside);
    }
    let knob_r = tl.knob.unwrap_or(20.0) / 2.0;
    let knob = pos2(egui::lerp(rect.left() + th / 2.0..=rect.right() - th / 2.0, t), rect.center().y);
    ui.painter().circle_filled(knob + vec2(0.0, 1.0), knob_r, theme::shade(0.25 * fade));
    // 淡い accent では、white の knob がその track に消えてしまいます。
    let pale = accent.r() as u32 + accent.g() as u32 + accent.b() as u32 > 620 && !tl.on_outline;
    let on_knob = if pale { Color32::from_gray(24) } else { Color32::WHITE };
    ui.painter().circle_filled(knob, knob_r, theme::with_alpha(if tl.outline && t < 0.5 { theme::text_dim() } else if t < 0.5 { Color32::WHITE } else { on_knob }, fade));
    resp
}

/// volume slider のような track 上の整数秒です。両端に label があり、
/// その横に値があります。click または drag で設定します (その上で scroll するとページが scroll します)。
fn seconds_slider(ui: &mut Ui, v: &mut u32, range: std::ops::RangeInclusive<u32>, name: &str) -> egui::Response {
    let mut f = *v as f32;
    let resp = step_slider(ui, &mut f, (*range.start() as f32, *range.end() as f32, 1.0), None, |v| format!("{v} s"), name);
    *v = f as u32;
    resp
}

/// `lo..=hi` の範囲を `step` 刻みで調整する slider です。settings row 用です。値、次に
/// その両端の間の track です。`from` (`lo` がない場合) から knob まで満たします。
fn step_slider(ui: &mut Ui, v: &mut f32, range: (f32, f32, f32), from: Option<f32>, text: impl Fn(f32) -> String, name: &str) -> egui::Response {
    step_slider_home(ui, v, range, from, from, text, name)
}

/// [`step_slider`] です。fill の開始と double-click の home が離れています。
fn step_slider_home(ui: &mut Ui, v: &mut f32, (lo, hi, step): (f32, f32, f32), fill_from: Option<f32>, home: Option<f32>, text: impl Fn(f32) -> String, name: &str) -> egui::Response {
    let label = |ui: &mut Ui, g: std::sync::Arc<egui::Galley>, w: Option<f32>, color: Color32| {
        let (rect, _) = ui.allocate_exact_size(vec2(w.unwrap_or(g.size().x), 26.0), Sense::hover());
        ui.painter().galley(pos2(rect.right() - g.size().x, rect.center().y - g.size().y / 2.0), g, color);
    };
    let end = |ui: &Ui, v: f32| widgets::galley(ui, &text(v), theme::regular(12.0), theme::text_dim(), 60.0);
    let (hi_g, lo_g) = (end(ui, hi), end(ui, lo));
    label(ui, widgets::galley(ui, &text(*v), theme::semibold(13.0), theme::text(), 60.0), Some(40.0), theme::text());
    ui.add_space(6.0);
    label(ui, hi_g, None, theme::text_dim());
    // row に余地がない場所では短くなります (狭い window)。その description の上には重なりません。
    let width = (ui.available_width() - lo_g.size().x - 2.0 * ui.spacing().item_spacing.x).clamp(60.0, 170.0);
    let resp = slider_track_home(ui, v, (lo, hi, step), fill_from, home, width, name);
    label(ui, lo_g, None, theme::text_dim());
    resp
}

/// settings row における step slider の room です。その値、その両端、track です。
const SLIDER_W: f32 = 310.0;

/// step slider の track と knob のみです。幅は `width` です。
pub(super) fn slider_track(ui: &mut Ui, v: &mut f32, range: (f32, f32, f32), from: Option<f32>, width: f32, name: &str) -> egui::Response {
    slider_track_home(ui, v, range, from, from, width, name)
}

/// [`slider_track`] です。fill の開始と double-click の home が離れています。
pub(super) fn slider_track_home(ui: &mut Ui, v: &mut f32, (lo, hi, step): (f32, f32, f32), fill_from: Option<f32>, home: Option<f32>, width: f32, name: &str) -> egui::Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click_and_drag());
    let track = Rect::from_center_size(rect.center(), vec2(rect.width() - 16.0, 4.0));
    let old = *v;
    // double-click で home に戻ります。equalizer の band が 0 に戻るのと同様です。
    if let Some(home) = home.filter(|_| resp.double_clicked()) {
        *v = home;
    } else if let Some(p) = resp.interact_pointer_pos()
        && (resp.dragged() || resp.clicked())
    {
        let t = ((p.x - track.left()) / track.width()).clamp(0.0, 1.0);
        *v = (((lo + t * (hi - lo)) / step).round() * step).clamp(lo, hi);
    }
    if *v != old {
        resp.mark_changed();
    }
    let value = *v;
    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value as f64, name));
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered() || resp.dragged(), 0.12);
    let accent = ui.ctx().data(|d| d.get_temp::<Color32>(egui::Id::unique("accent"))).unwrap_or(theme::RED);
    let x = |v: f32| egui::lerp(track.left()..=track.right(), (v - lo) / (hi - lo));
    let knob = pos2(x(value), track.center().y);
    let from = x(fill_from.unwrap_or(lo));
    ui.painter().rect_filled(track, 2.0, theme::glass(0.15));
    ui.painter().rect_filled(Rect::from_min_max(pos2(from.min(knob.x), track.min.y), pos2(from.max(knob.x), track.max.y)), 2.0, accent);
    ui.painter().circle_filled(knob + vec2(0.0, 1.0), 7.0 + h, theme::shade(0.25));
    ui.painter().circle_filled(knob, 7.0 + h, Color32::WHITE);
    resp
}

/// key cap を描きます。その右端は `right` です。その左端を返します。
pub(super) fn keycap(ui: &Ui, right: egui::Pos2, key: &str) -> f32 {
    let g = widgets::galley(ui, key, theme::semibold(12.5), theme::text(), 200.0);
    let size = vec2((g.size().x + 18.0).max(30.0), 26.0);
    let rect = Rect::from_min_size(pos2(right.x - size.x, right.y - size.y / 2.0), size);
    ui.painter().rect_filled(rect, 7.0, theme::glass(0.08));
    ui.painter().rect_stroke(rect, 7.0, egui::Stroke::new(1.0, theme::glass(0.12)), egui::StrokeKind::Inside);
    ui.painter().rect_filled(Rect::from_min_max(pos2(rect.left() + 2.0, rect.bottom() - 2.0), pos2(rect.right() - 2.0, rect.bottom())), 2.0, theme::shade(0.25));
    ui.painter().galley(rect.center() - g.size() / 2.0, g, theme::text());
    rect.left()
}

/// Theme preset gallery です。preset ごとに card が1つあり、その cover、名前、creator があります。
fn themes(app: &mut App, ui: &mut Ui, shown: &[&crate::preset::Preset]) {
    let avail = ui.available_width();
    let gap = 16.0;
    let cols = ((avail + gap) / (200.0 + gap)).floor().max(1.0);
    let w = ((avail + gap) / cols - gap).floor();
    let mut picked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(gap, gap + 4.0);
        ui.horizontal_wrapped(|ui| {
            for p in shown {
                let selected = app.theme_id == p.id;
                if theme_card(ui, p, w, selected, app.accent_color()).clicked() {
                    picked = Some(p.id.clone());
                }
            }
        });
    });
    if let Some(id) = picked {
        app.theme_id = id;
    }
}

fn theme_card(ui: &mut Ui, p: &crate::preset::Preset, w: f32, selected: bool, accent: Color32) -> egui::Response {
    let img_h = (w * 0.625).round();
    let (rect, resp) = ui.allocate_exact_size(vec2(w, img_h + 52.0), Sense::click());
    let resp = named(resp, &tr!("extra-theme-accessible-name", name = p.name.as_str())).on_hover_cursor(egui::CursorIcon::PointingHand);
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let h = theme::anim_bool(ui.ctx(), resp.id.with("h"), resp.hovered(), 0.15);
    let s = theme::anim_bool(ui.ctx(), resp.id.with("s"), selected, 0.2);
    let img = Rect::from_min_size(rect.min, vec2(w, img_h));
    let painter = ui.painter();
    painter.rect_filled(rect.expand(6.0), 16.0, theme::glass(0.04 * h + 0.06 * s));
    match crate::preset::cover(&p.id) {
        Some(bytes) => {
            egui::Image::from_bytes(format!("bytes://theme-cover/{}.jpg", p.id), bytes)
                .corner_radius(egui::CornerRadius::same(10))
                .paint_at(ui, img);
        }
        None => {
            // built-in の look には screenshot がありません。代わりにその小さな abstract です。
            painter.rect_filled(img, 10.0, Color32::from_rgb(22, 18, 28));
            let c = img.center();
            painter.circle_filled(c - vec2(w * 0.18, 0.0), img_h * 0.42, theme::with_alpha(accent, 0.35));
            painter.circle_filled(c + vec2(w * 0.2, img_h * 0.1), img_h * 0.36, theme::with_alpha(Color32::from_rgb(110, 80, 200), 0.3));
            painter.rect_filled(Rect::from_center_size(c - vec2(w * 0.22, 0.0), Vec2::splat(img_h * 0.42)), 6.0, theme::glass_panel(0.25));
            for (i, len) in [0.34f32, 0.42, 0.28].iter().enumerate() {
                let y = c.y - img_h * 0.12 + i as f32 * img_h * 0.13;
                let a = if i == 1 { 0.9 } else { 0.35 };
                painter.rect_filled(Rect::from_min_size(pos2(c.x - w * 0.02, y), vec2(w * len, img_h * 0.07)), 4.0, theme::with_alpha(Color32::WHITE, a));
            }
        }
    }
    if h > 0.0 {
        painter.rect_filled(img, 10.0, theme::glass(0.06 * h));
    }
    if s > 0.0 {
        painter.rect_stroke(img.expand(2.0), 12.0, egui::Stroke::new(2.5, theme::with_alpha(Color32::WHITE, s)), egui::StrokeKind::Outside);
        let badge = pos2(img.right() - 18.0, img.top() + 18.0);
        painter.circle_filled(badge, 12.0 * s, Color32::WHITE);
        widgets::icon_at(ui, badge, icon::CHECK, 14.0 * s, Color32::from_gray(15));
    }
    let name_y = img.bottom() + 10.0;
    widgets::text_at(ui, pos2(rect.left() + 2.0, name_y), &p.name, theme::semibold(14.5), theme::text(), w - 4.0);
    let by = if p.creators.is_empty() { tr!("extra-built-in").to_owned() } else { tr!("extra-theme-author", name = p.creators.join(", ")) };
    widgets::text_at(ui, pos2(rect.left() + 2.0, name_y + 20.0), &by, theme::regular(12.0), theme::text_faint(), w - 4.0);
    // それがどこから来たかだけを、1つの小さな行に示します。card には既にその名前と maker があります。
    resp.on_hover_ui(|ui| {
        ui.add(egui::Label::new(egui::RichText::new(tr!("extra-theme-source", source = p.source.as_str())).font(theme::regular(12.0)).color(theme::text_dim())).extend());
    })
}

#[cfg(test)]
mod settings_search_tests {
    use super::*;

    fn words(q: &str) -> Vec<String> {
        q.to_lowercase().split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn every_word_has_to_be_there_in_any_case() {
        assert!(words_match(&words("Close TRAY"), "Window", "Close to tray"));
        assert!(!words_match(&words("close discord"), "Window", "Close to tray"));
    }

    #[test]
    fn a_section_s_name_counts_for_its_rows() {
        assert!(words_match(&words("network"), "Network", "Test connection"));
        assert!(words_match(&words("network test"), "Network", "Test connection"));
    }

    /// `control` が row に対して実行されたかどうかと、section が占めた room の量です。
    /// `q` を検索している間です。
    fn section_with_a_row(q: &str) -> (bool, f32) {
        let ctx = egui::Context::default();
        let (mut ran, mut height) = (false, 0.0);
        let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(800.0, 600.0))), ..Default::default() };
        let mut output = ctx.run_ui(raw, |ui| {
            FILTER.set(SettingsFilter { words: words(q), ..Default::default() });
            let top = ui.cursor().top();
            settings_section(ui, "Window", None, None, |ui| {
                setting_row(ui, "Close to tray", Some("Keeps the music playing."), |_| ran = true);
            });
            height = ui.cursor().top() - top;
            FILTER.take();
        });
        output.textures_delta.clear();
        (ran, height)
    }

    #[test]
    fn a_section_with_nothing_found_takes_no_room() {
        let (ran, height) = section_with_a_row("discord");
        assert!(!ran);
        assert_eq!(height, 0.0);
    }

    #[test]
    fn a_section_with_a_match_shows_it() {
        let (ran, height) = section_with_a_row("music");
        assert!(ran);
        assert!(height > 60.0, "the heading and the row need room, got {height}");
    }

    #[test]
    fn rows_elsewhere_are_never_filtered() {
        // Jam と transfer は同じ row を使い、そのページには search はありません。
        assert!(!filtering());
        assert!(filter_hit("anything at all"));
    }
}

#[cfg(test)]
mod eq_preset_tests {
    #[test]
    fn every_equalizer_preset_has_a_message() {
        for (name, _) in &crate::audio::eq::PRESETS {
            assert!(super::eq_preset_message(name).is_some(), "{name}");
        }
    }
}
