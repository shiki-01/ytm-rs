//! 一緒に聴く機能。page (開始、参加、room)、host が playback を room へ送る処理、
//! guest がそれに追従する処理を扱う。接続自体は `crate::jam` である。

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use egui::{Align2, RichText, Sense, Ui, pos2, vec2};

use super::pages::{divider, page_title, section_label, setting_row, settings_card, toggle};
use super::widgets::{icon_at, pill};
use super::{Action, App, Page};
use crate::audio::AudioCmd;
use crate::jam::{Cmd, Event, Jam, Member, RoomState, Tick};
use crate::model::Target;
use crate::theme::{self, icon};

/// host からこれ以上離れた guest は、host の位置へ jump する。
const MAX_DRIFT: Duration = Duration::from_millis(350);
/// host は再生中にこの間隔で位置を再送する。drift が補正されるためである。
const TICK_EVERY: Duration = Duration::from_secs(15);
/// guest へ送る、確定した曲のうち現在の曲の前後の数 (liked-songs の queue は
/// 非常に大きいため、確定した曲すべてではなく範囲で送る)。
const BEFORE: usize = 20;
const AFTER: usize = 100;
/// 1人の guest が queue に同時に待機させられる曲数。
const GUEST_WAITING: usize = 5;

/// 端末 (相手) ごとの共有設定。相手の表示名を key に App へ保存される
/// (member ID は接続ごとに変わるため、端末の識別には表示名を使う)。
/// どちらも既定は on (共有する)。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShareSetting {
    /// 自分の再生状況をその端末へ送る (自分が host のとき)。
    #[serde(default = "yes")]
    pub send: bool,
    /// その端末の再生状況をこちらへ反映する (相手が host のとき)。
    #[serde(default = "yes")]
    pub receive: bool,
}

impl Default for ShareSetting {
    fn default() -> Self {
        Self { send: true, receive: true }
    }
}

fn yes() -> bool {
    true
}

/// 相手 `name` への共有設定。未設定なら既定 (どちらも on)。
pub fn share_for(app: &App, name: &str) -> ShareSetting {
    app.jam_share.get(name).copied().unwrap_or_default()
}

/// host が jam の queue の順序を保つ方法 (#510)。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Order {
    /// 曲が入ってきた順。参加者の曲は現在の曲の後、autoplay の曲より前に置く。
    #[default]
    Added,
    /// 参加者の曲は順番に回り、新しい曲は入ってきた時点でその順番に加わる。
    ByListener,
}

#[derive(Default)]
pub struct Session {
    conn: Option<Jam>,
    /// room を開始した側である (server が host を知らせるまではこの扱い)。
    created: bool,
    welcomed: bool,
    reconnecting: bool,
    you: String,
    host: String,
    control: bool,
    /// guest が曲を追加できる。
    queue: bool,
    members: Vec<Member>,
    /// どの曲を誰が追加したか (video ID → 名前)。guest が追加した曲について。
    pub by: HashMap<String, String>,
    /// どの曲を誰が追加したか (video ID → member ID)。host 自身の曲も含む。
    owner: HashMap<String, String>,
    /// Host: queue の順序を保つ方法。
    pub order: Order,
    /// Host: 最新の Play next。By listener ではこれを次に残す。
    next: Option<String>,
    /// page で入力された code。
    code_input: String,
    /// 他の人に表示される名前 (保存される)。空の場合は account の名前。
    pub name: String,
    error: Option<String>,

    // host 側
    /// 最後に送信した state の fingerprint と、その時点の playback の位置。
    sent_sig: u64,
    sent: Option<(Tick, Instant)>,
    /// 送信した各曲の、自側 queue 内の index (guest の index はこれを基準とする)。
    /// 送るのは確定した曲だけなので、連続した範囲にはならない。
    sent_map: Vec<usize>,

    // guest 側
    /// host がこちらと再生を共有していない (state の `exclude` に自側が含まれた)。
    /// その間、tick も state も適用しない。
    held: bool,
    /// host の最新の位置。
    last: Option<(Tick, Instant)>,
    /// room のために開始した曲と、それを要求した時刻。
    loaded: Option<String>,
    /// YouTube に再生済みとして最後に報告した曲。一時停止で二重に数えないためである。
    reported: Option<String>,
    load_started: Option<Instant>,
    /// ここで曲の開始にかかる時間。これだけ先行して曲を開くためである。
    load_ms: u64,
    /// 既に実行された YTM_JAM_SCRIPT dev hook の steps。
    script_done: usize,
}

impl Session {
    pub fn active(&self) -> bool {
        self.conn.is_some()
    }

    pub fn is_host(&self) -> bool {
        self.active() && if self.welcomed { self.you == self.host } else { self.created }
    }

    /// 他の人が host を務める room にいる。playback は host に追従する。
    pub fn guest(&self) -> bool {
        self.active() && !self.is_host()
    }

    /// host から playback の操作を許可されていない guest。
    pub fn guest_without_control(&self) -> bool {
        self.guest() && !self.control
    }

    /// 入室を許可された後の、room の code。
    pub fn code(&self) -> Option<&str> {
        self.conn.as_ref().filter(|_| self.welcomed).map(|c| c.code.as_str())
    }

    pub fn member_count(&self) -> usize {
        self.members.len()
    }

    fn leave(&mut self) {
        // is_host() は conn がまだ存在することに依存する。
        let host = self.is_host();
        self.held = false;
        if let Some(c) = self.conn.take() {
            if host {
                c.end();
            }
            c.leave();
        }
    }
}

fn my_name(app: &App) -> String {
    [Some(app.jam.name.clone()), app.account_name.clone()]
        .into_iter()
        .flatten()
        .map(|n| n.trim().to_owned())
        .find(|n| !n.is_empty())
        .unwrap_or_else(|| crate::tr!("jam-guest").to_owned())
}

/// 新しい session。page が保持する内容 (入力された code、名前) は引き継ぐ。
fn fresh(app: &mut App, created: bool) {
    let code_input = std::mem::take(&mut app.jam.code_input);
    let name = std::mem::take(&mut app.jam.name);
    app.jam = Session { created, code_input, name, queue: true, load_ms: 800, ..Default::default() };
}

pub fn start(app: &mut App) {
    start_with(app, crate::jam::new_code());
}

fn start_with(app: &mut App, code: String) {
    leave(app);
    fresh(app, true);
    app.jam.conn = Some(Jam::start(&app.backend, code, true, my_name(app)));
    // guest は host の正確な upload を受け取る。music video の代わりになっている曲の version は、
    // 同じ位置から video に戻る。
    app.play_listed_upload();
}

pub fn join(app: &mut App, code: &str) {
    let Some(code) = crate::jam::normalize_code(code) else {
        app.jam.error = Some(crate::tr!("jam-code-length").into());
        return;
    };
    if app.jam.conn.as_ref().is_some_and(|c| c.code == code) {
        return;
    }
    leave(app);
    // guest は host の位置で再生する。ここで再生中だった track がどこまで進んでいたかを今記録する。
    app.note_where_left();
    app.left_from = None;
    fresh(app, false);
    app.jam.conn = Some(Jam::start(&app.backend, code, false, my_name(app)));
    app.play_listed_upload();
}

/// room から退出する (host の場合は全員について room を終了する)。playback は local で続く。
pub fn leave(app: &mut App) {
    app.jam.leave();
    fresh(app, false);
    // guest の queue は host のものだった。hidden explicit な曲はそこから離れる。
    app.queue.drop_explicit();
}

/// Dev hooks: YTM_JAM_HOST=<code> はその code で room を開始し、YTM_JAM_JOIN=<code> は room に参加する。
pub fn dev_hooks(app: &mut App) {
    if let Some(code) = super::dev_var("YTM_JAM_HOST").and_then(crate::jam::normalize_code) {
        app.go(Page::Jam);
        start_with(app, code);
    } else if let Some(code) = super::dev_var("YTM_JAM_JOIN") {
        app.go(Page::Jam);
        join(app, code);
    }
}

/// Dev hook: YTM_JAM_SCRIPT="<secs>:<action>,…" は、指定された app 時刻に button を押す。この instance が
/// 誰であるかとして動作する (guest の操作は host への request として送られる)。Actions: skip、prev、
/// toggle、seek=<secs>、add=<videoId> (それを title とする)、control=on|off、queue=on|off、
/// host の order=added|listener、shuffle。
pub fn dev_script(app: &mut App, ctx: &egui::Context, now: f64) {
    let Some(script) = super::dev_var("YTM_JAM_SCRIPT") else { return };
    for (i, step) in script.split(',').enumerate() {
        let Some((t, act)) = step.split_once(':') else { continue };
        let Ok(t) = t.parse::<f64>() else { continue };
        if i < app.jam.script_done {
            continue;
        }
        if now < t {
            // 一時停止中の app は自発的に再描画しない。
            ctx.request_repaint_after(Duration::from_secs_f64(t - now));
            break;
        }
        app.jam.script_done = i + 1;
        log::info!("jam: script {act}");
        match act {
            "skip" => app.next(),
            "prev" => app.prev(),
            "toggle" => app.toggle(),
            "control=on" => set_control(app, true, app.jam.queue),
            "control=off" => set_control(app, false, app.jam.queue),
            "queue=on" => set_control(app, app.jam.control, true),
            "queue=off" => set_control(app, app.jam.control, false),
            "order=added" => set_order(app, Order::Added),
            "order=listener" => set_order(app, Order::ByListener),
            "shuffle" => shuffle_once(app),
            a if a.starts_with("add=") => {
                let track = crate::model::Track { id: a[4..].to_owned(), title: a[4..].to_owned(), artists: vec![], ..Default::default() };
                app.apply(Action::Enqueue(track));
            }
            a if a.starts_with("seek=") => {
                if let Ok(s) = a[5..].parse() {
                    app.apply(Action::Seek(s));
                }
            }
            _ => {}
        }
    }
}

/// link (または別の起動で得た code) が room への参加を求めた。その code が page に入力されるが、
/// 参加は Join を待つ。web page が誰かを room に入れることはできないようにするためである。
pub fn open_link(app: &mut App, code: String) {
    app.go(Page::Jam);
    let normalized = crate::jam::normalize_code(&code);
    if normalized.is_some() && app.jam.conn.as_ref().map(|c| Some(&c.code)) == Some(normalized.as_ref()) {
        return;
    }
    app.jam.code_input = normalized.unwrap_or(code);
    app.jam.error = None;
    if app.jam.conn.is_some() {
        app.toast(crate::tr!("jam-leave-before-joining"));
    }
}

/// 毎 frame。到着した内容を処理し、その後 (host は) 変更を送るか、(guest は) 追いつく。
pub fn tick(app: &mut App) {
    let Some(conn) = &app.jam.conn else { return };
    let mut events = Vec::new();
    while let Some(e) = conn.try_recv() {
        events.push(e);
    }
    for e in events {
        on_event(app, e);
    }
    if !app.jam.welcomed || app.jam.reconnecting {
        return;
    }
    if app.jam.is_host() {
        host_send(app);
    } else {
        guest_follow(app);
    }
}

/// 現在の host の表示名。
fn host_name(app: &App) -> Option<String> {
    app.jam.members.iter().find(|m| m.id == app.jam.host).map(|m| m.name.clone())
}

/// host の再生へ追従するか (端末ごとの設定で、その host からの受信が on)。
fn follow_host(app: &App) -> bool {
    host_name(app).map_or(true, |name| share_for(app, &name).receive)
}

fn on_event(app: &mut App, e: Event) {
    // 受信が off の相手が host の間は、その state も tick も適用しない。
    let follow = follow_host(app);
    let s = &mut app.jam;
    match e {
        Event::Welcome { you, host, control, queue, members } => {
            let rejoin = s.welcomed;
            s.welcomed = true;
            s.reconnecting = false;
            s.error = None;
            s.you = you;
            s.host = host;
            s.control = control;
            s.queue = queue;
            s.members = members;
            // host の場合は直ちに自側の state を送る。
            s.sent_sig = 0;
            if !rejoin && s.created {
                app.toast(crate::tr!("jam-started"));
            } else if !rejoin {
                app.toast(crate::tr!("jam-joined"));
            }
        }
        Event::Members { host, members } => {
            let promoted = s.you != s.host && host == s.you;
            s.host = host;
            s.members = members;
            if promoted {
                s.sent_sig = 0;
                // queue は自側のものになった。hidden explicit な曲はそこから離れる。
                app.queue.drop_explicit();
                app.toast(crate::tr!("jam-became-host"));
            }
        }
        Event::Control { on, queue } => {
            s.control = on;
            s.queue = queue;
        }
        Event::State(state, at) => {
            if s.is_host() || !follow {
                return;
            }
            apply_state(app, state, at);
        }
        Event::Tick(t, at) => {
            if s.is_host() || !follow || s.held {
                return;
            }
            app.jam.last = Some((t, at));
            sync(app);
        }
        Event::Req { from, name, cmd } => {
            log::info!("jam: {name} asks {cmd:?}");
            host_request(app, from, name, cmd);
        }
        Event::Notice(m) => {
            log::info!("jam: {m}");
            app.toast(m);
        }
        Event::Reconnecting => s.reconnecting = true,
        Event::Closed(msg) => {
            let first = !s.welcomed;
            leave(app);
            if first {
                app.jam.error = Some(msg);
            } else {
                app.toast(msg);
            }
        }
    }
}

// ------------------------------------------------------------------------ host 側

/// room へ送る queue の部分 (host の queue 内の index の並び)、確定した queue
/// 全体における再生中の曲の位置、再生中の曲の位置、送信される内容の signature。
/// 送られるのは確定した曲だけである: 開始元の曲とユーザーが加えた曲で、
/// アプリが自動で生成した曲 (autoplay の radio、Smart shuffle) は含まない。
/// ただし再生中の曲自身は、生成されたものであっても guest が追従できるよう
/// 常に含む。毎 frame 実行されるため、state 自体は signature が変わった場合
/// にのみ構築される (`host_state`)。
fn host_tick(app: &App) -> (Vec<usize>, usize, Tick, u64) {
    let index = app.queue.index.unwrap_or(0);
    let all: Vec<usize> = app
        .queue
        .tracks
        .iter()
        .enumerate()
        .filter(|(i, t)| *i == index || !app.queue.is_generated(&t.id))
        .map(|(i, _)| i)
        .collect();
    let at = all.iter().position(|&i| i == index).unwrap_or(0);
    let from = at.saturating_sub(BEFORE);
    let to = (at + AFTER).min(all.len()).max(from);
    let sent: Vec<usize> = all.get(from..to).unwrap_or_default().to_vec();
    let vid = app.current().map(|t| t.id.clone()).unwrap_or_default();
    let (pos, playing) = match app.resume_at {
        Some(at) => (at, false),
        None => (app.audio.status.position(), app.playing()),
    };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for &i in &sent {
        app.queue.tracks[i].id.hash(&mut h);
    }
    (at - from).hash(&mut h);
    vid.hash(&mut h);
    playing.hash(&mut h);
    app.generation.hash(&mut h);
    // 開始元 (playlist) や、その読み込みが続いているかどうかが変わっても送り直す。
    match &app.queue_source {
        Some(Target::Album(id) | Target::Playlist(id)) => id.hash(&mut h),
        _ => {}
    }
    app.queue.fill.is_some().hash(&mut h);
    // 端末ごとの共有設定 (送る相手) が変わっても送り直す。
    for m in &app.jam.members {
        share_for(app, &m.name).send.hash(&mut h);
    }
    (sent, at, Tick { vid, pos: pos.as_millis() as u64, playing }, h.finish() | 1)
}

fn host_state(app: &App, sent: &[usize], at: usize, tick: &Tick) -> RoomState {
    let index = app.queue.index.unwrap_or(0);
    let queue: Vec<crate::model::Track> = sent.iter().map(|&i| app.queue.tracks[i].clone()).collect();
    let ids: std::collections::HashSet<&str> = queue.iter().map(|t| t.id.as_str()).collect();
    let pick = |m: &HashMap<String, String>| m.iter().filter(|(id, _)| ids.contains(id.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
    let (by, owner) = (pick(&app.jam.by), pick(&app.jam.owner));
    // 開始元の album / playlist 自体も共有する: guest はそれを自側の開始元とし、
    // その中の位置 (`at`) と合わせて再生 queue を再現できる。
    let source = match &app.queue_source {
        Some(t @ (Target::Album(_) | Target::Playlist(_))) => Some(t.clone()),
        _ => None,
    };
    let filling = match (&source, &app.queue.fill) {
        (Some(Target::Album(id) | Target::Playlist(id)), Some(fill)) => &fill.id == id,
        _ => false,
    };
    let index = sent.iter().position(|&i| i == index).unwrap_or(0);
    // 再生を共有しない相手 (端末ごとの設定で送信が off)。relay は全員へ送るため、
    // 実際に効くのは相手の client が state を適用しないことによる。
    let exclude: Vec<String> = app
        .jam
        .members
        .iter()
        .filter(|m| m.id != app.jam.you && !share_for(app, &m.name).send)
        .map(|m| m.name.clone())
        .collect();
    RoomState { queue, index, by, owner, vid: tick.vid.clone(), pos: tick.pos, playing: tick.playing, source, filling, at, exclude }
}

fn host_send(app: &mut App) {
    // まだ loading 中の曲には実際の位置がまだない。再生されてから送る。
    if app.buffering {
        return;
    }
    let (sent, at, tick, sig) = host_tick(app);
    let now = Instant::now();
    if app.jam.conn.is_none() {
        return;
    }
    let state = (sig != app.jam.sent_sig).then(|| host_state(app, &sent, at, &tick));
    let s = &mut app.jam;
    let Some(conn) = &s.conn else { return };
    if let Some(state) = state {
        log::info!(
            "jam: sending state ({} songs, {} KB, {} at {} ms, playing {})",
            state.queue.len(),
            serde_json::to_vec(&state).map_or(0, |v| v.len() / 1024),
            state.vid,
            state.pos,
            state.playing
        );
        conn.send_state(&state);
        s.sent_sig = sig;
        s.sent_map = sent;
        s.sent = Some((tick, now));
        return;
    }
    let Some((sent, at)) = &s.sent else { return };
    // seek。位置が本来あるべき位置から離れた。
    let expected = sent.position_at(*at).as_millis() as i64;
    let jumped = (expected - tick.pos as i64).abs() > 1500;
    if jumped || (tick.playing && at.elapsed() >= TICK_EVERY) {
        log::debug!("jam: sending tick at {} ms", tick.pos);
        conn.send_tick(&tick);
        s.sent = Some((tick, now));
    }
}

/// `member` が追加し、まだ再生されていない曲。
fn waiting(app: &App, member: &str) -> usize {
    let start = app.queue.index.map_or(0, |i| i + 1);
    app.queue.tracks.get(start..).unwrap_or_default().iter().filter(|t| app.jam.owner.get(&t.id).is_some_and(|m| m == member)).count()
}

fn host_request(app: &mut App, from: String, name: String, cmd: Cmd) {
    if !app.jam.is_host() {
        return;
    }
    if let Cmd::Add { track } | Cmd::Next { track } = &cmd {
        // host の設定が、jam が何を再生するかを決める。
        if app.hide_explicit && track.explicit {
            app.toast(crate::tr!("jam-explicit-skipped", name = name.as_str()));
            return;
        }
        // 相手の app もこれを確認する。ただし、2つの add が最新の state と交差する可能性がある。
        if waiting(app, &from) >= GUEST_WAITING && from != app.jam.you {
            log::info!("jam: {name} already has {GUEST_WAITING} songs waiting");
            return;
        }
        app.jam.owner.insert(track.id.clone(), from);
    }
    match cmd {
        Cmd::Add { track } | Cmd::Next { track } if track.id.is_empty() => {}
        Cmd::Add { track } => {
            app.toast(crate::tr!("jam-guest-added", name = name.as_str(), title = track.title.as_str()));
            app.jam.by.insert(track.id.clone(), name);
            // guest の曲は playlist のものではない。それが再生中は、playlist は再生中ではない。
            app.queue.note_added(&track.id);
            let Some(i) = app.queue.index else {
                app.queue.tracks.push(track);
                app.queue.index = Some(app.queue.tracks.len() - 1);
                app.play_current();
                return;
            };
            // 現在の曲と他の人が追加した曲の後、autoplay より前。By listener の場合は
            // 末尾で、その人の他の曲の後に置き、turns が配置できるようにする。
            let mut at = if app.jam.order == Order::ByListener { app.queue.tracks.len() } else { i + 1 };
            while app.queue.tracks.get(at).is_some_and(|t| app.jam.by.contains_key(&t.id)) {
                at += 1;
            }
            app.queue.tracks.insert(at.min(app.queue.tracks.len()), track);
            app.prefetch_next();
            reorder(app);
        }
        Cmd::Next { track } => {
            app.toast(crate::tr!("jam-guest-queued-next", name = name.as_str(), title = track.title.as_str()));
            app.jam.by.insert(track.id.clone(), name);
            app.jam.next = Some(track.id.clone());
            app.queue.note_added(&track.id);
            let at = app.queue.index.map_or(0, |i| i + 1).min(app.queue.tracks.len());
            app.queue.tracks.insert(at, track);
            if app.queue.index.is_none() {
                app.queue.index = Some(0);
                app.play_current();
            } else {
                app.prefetch_next();
            }
            reorder(app);
        }
        // server は、guest が playback を操作できる間にのみこれらを渡す。
        Cmd::Toggle => app.toggle(),
        Cmd::Skip => app.next(),
        Cmd::Prev => app.prev(),
        Cmd::Seek { pos } => app.apply(Action::Seek(pos as f32 / 1000.0)),
        Cmd::Jump { index } => {
            if let Some(i) = jump_target(&app.jam.sent_map, index, app.queue.tracks.len()) {
                app.queue.index = Some(i);
                app.queue.drop_explicit();
                app.play_current();
            }
        }
    }
}

/// Host: 自分で追加した曲 (Add to queue、Play next) は By listener の turns では自側のものになる。
/// ただし guest が追加した場合は除く (待機中のその copy は、その guest の上限に数えられる)。
pub fn host_added(app: &mut App, id: &str, next: bool) {
    if !app.jam.is_host() || app.jam.you.is_empty() {
        return;
    }
    app.jam.owner.entry(id.to_owned()).or_insert_with(|| app.jam.you.clone());
    if next {
        app.jam.next = Some(id.to_owned());
    }
    reorder(app);
}

/// Host: 今後は queue を `order` の順序に保つ。As added は現在の順序を保つ。By
/// listener は player の Shuffle を off にする (順序は保つ)。これをしなければ playlist の次の pages が再 shuffle され、
/// off にしたときに以前の順序に戻ってしまう。
pub fn set_order(app: &mut App, order: Order) {
    app.jam.order = order;
    if order == Order::ByListener {
        app.queue.clear_shuffle();
    }
    reorder(app);
}

/// Host: 現在の曲より後の曲を一度だけ shuffle し、By listener の場合と同様に player の Shuffle を off にする。
/// その後、新しい曲は added として入る (By listener では turns しか戻らないため)。
pub fn shuffle_once(app: &mut App) {
    let from = app.queue.index.map_or(0, |i| i + 1).min(app.queue.tracks.len());
    let (done, rest) = app.queue.tracks.split_at_mut(from);
    super::shuffle(rest, done);
    app.queue.clear_shuffle();
    app.jam.order = Order::Added;
    app.jam.next = None;
    app.prefetch_next();
}

/// By listener: 現在の曲より後、最新の Play next より後の曲を、再生中の曲を追加した人の次の人から
/// turns (`by_listener`) に配置する。
fn reorder(app: &mut App) {
    let (s, q) = (&mut app.jam, &mut app.queue);
    if s.order != Order::ByListener || !s.is_host() {
        return;
    }
    let mut from = q.index.map_or(0, |i| i + 1);
    let after = q.index.and_then(|i| q.tracks.get(i)).and_then(|t| s.owner.get(&t.id)).cloned();
    match q.tracks.get(from) {
        Some(t) if s.next.as_deref() == Some(t.id.as_str()) => from += 1,
        _ => s.next = None,
    }
    let Some(rest) = q.tracks.get(from..) else { return };
    let owners: Vec<Option<&str>> = rest.iter().map(|t| s.owner.get(&t.id).map(String::as_str)).collect();
    let listeners: Vec<&str> = s.members.iter().map(|m| m.id.as_str()).collect();
    let order = by_listener(&owners, &listeners, after.as_deref());
    if order.iter().enumerate().all(|(i, &j)| i == j) {
        return;
    }
    let mut rest: Vec<Option<_>> = q.tracks.drain(from..).map(Some).collect();
    q.tracks.extend(order.into_iter().filter_map(|j| rest[j].take()));
    app.prefetch_next();
}

/// Host: 新しい queue (playlist、album、radio。`kept`: 再生中の曲からで、その曲は
/// そのまま残る)。他の曲は誰も追加していない。以前に誰かが追加した曲も同様である。
pub fn queue_replaced(app: &mut App, kept: bool) {
    if !app.jam.is_host() {
        return;
    }
    let cur = app.queue.index.filter(|_| kept).and_then(|i| app.queue.tracks.get(i)).map(|t| t.id.clone());
    app.jam.owner.retain(|id, _| cur.as_ref() == Some(id));
    app.jam.by.retain(|id, _| cur.as_ref() == Some(id));
    app.jam.next = None;
    // 以前の queue に対する undo は、今は誰も追加していない曲を戻してしまう。
    if matches!(app.undo, Some(super::undo::Undo::Queue(_))) {
        app.undo = None;
    }
}

/// Host: queue が shuffle された状態またはされていない状態で戻った (playlist の Shuffle、undo)。player の
/// Shuffle は host 自身の順序であり、By listener はそれを元に戻してしまうため、その場合は順序は
/// As added に戻る。それ以外の場合は By listener が再び turns に配置する。
pub fn queue_came_back(app: &mut App) {
    if app.queue.shuffled() {
        app.jam.order = Order::Added;
    }
    reorder(app);
}

/// `owners` が追加した曲に対する By listener の順序 (member IDs。playlist の曲と
/// autoplay の曲は None)。各 listener から順番に1曲ずつ、それぞれの曲は追加された順序のまま、
/// 残りがない人を skip し、その後、誰も追加していない曲を元の順序で並べる。
/// turns は `listeners` の順序で、`after` の次の人から始まる (`after` の曲が現在再生中)。
/// 退出した人も turn を保持し、ここにいる人の後 (ID 順で、毎回同じ順序になる)、
/// 退出した場合は `after` も同様である。
/// `owners` への indexes。
fn by_listener(owners: &[Option<&str>], listeners: &[&str], after: Option<&str>) -> Vec<usize> {
    let mut left: Vec<&str> = owners.iter().flatten().copied().chain(after).filter(|o| !listeners.contains(o)).collect();
    left.sort_unstable();
    left.dedup();
    let mut turns: Vec<&str> = listeners.to_vec();
    turns.extend(left);
    if let Some(p) = after.and_then(|a| turns.iter().position(|t| *t == a)) {
        turns.rotate_left(p + 1);
    }
    let mut songs = vec![std::collections::VecDeque::new(); turns.len()];
    let mut unowned = Vec::new();
    for (i, o) in owners.iter().enumerate() {
        match o.and_then(|o| turns.iter().position(|t| *t == o)) {
            Some(t) => songs[t].push_back(i),
            None => unowned.push(i),
        }
    }
    let mut out = Vec::with_capacity(owners.len());
    while out.len() + unowned.len() < owners.len() {
        out.extend(songs.iter_mut().filter_map(|s| s.pop_front()));
    }
    out.extend(unowned);
    out
}

/// Host: queue の上部。順序の保ち方と、一度だけの Shuffle。
pub fn order_row(app: &mut App, ui: &mut Ui, pad: f32) {
    ui.horizontal(|ui| {
        ui.add_space(pad);
        let modes = [
            (Order::Added, crate::tr!("jam-order-added"), crate::tr!("jam-order-added-desc")),
            (Order::ByListener, crate::tr!("jam-order-by-listener"), crate::tr!("jam-order-by-listener-desc")),
        ];
        for (order, label, desc) in modes {
            if super::widgets::chip(ui, label, app.jam.order == order).on_hover_text(desc).clicked() {
                set_order(app, order);
            }
        }
        if super::widgets::icon_button(ui, icon::SHUFFLE, 14.0, crate::tr!("jam-shuffle-once"), false).clicked() {
            shuffle_once(app);
        }
    });
}

/// guest の jump が host の queue のどこへ行くか。`index` は guest へ送信した
/// queue の中の位置で、`sent_map` が自側 queue の index への対応である。対応が
/// ない場合や queue の末尾を超える場合は None。guest の app が任意に送る可能性
/// があるためである。
fn jump_target(sent_map: &[usize], index: usize, len: usize) -> Option<usize> {
    sent_map.get(index).copied().filter(|&i| i < len)
}

/// Host: guest ができること (playback の操作、曲の追加)。
fn set_control(app: &mut App, on: bool, queue: bool) {
    app.jam.control = on;
    app.jam.queue = queue;
    if let Some(c) = &app.jam.conn {
        c.set_control(on, queue);
    }
}

// ----------------------------------------------------------------------- guest 側

fn apply_state(app: &mut App, state: RoomState, at: Instant) {
    // host がこちらと再生を共有していない (端末ごとの設定で、こちらへの送信が
    // off): state は届いても適用せず、tick も無視する (`held`)。共有される
    // state が届いた時点で解除される。
    if state.exclude.contains(&my_name(app)) {
        app.jam.held = true;
        return;
    }
    app.jam.held = false;
    let tick = Tick { vid: state.vid.clone(), pos: state.pos, playing: state.playing };
    app.jam.by = state.by;
    app.jam.owner = state.owner;
    // host の開始元 (album / playlist) を自側の開始元にする: 共有されるのは
    // 現在の曲の前後だけではなく、その playlist 自体である。続きの曲は
    // host からの次の state で届くため、自側では補充しない (`fill` は持たない)。
    app.queue_source = state.source.clone();
    app.queue.fill = None;
    // host の queue。host の順序のまま。
    app.queue.clear_shuffle();
    app.play_pending = None;
    if state.queue.is_empty() {
        app.queue.tracks.clear();
        app.queue.index = None;
        app.jam.loaded = None;
        app.audio.send(AudioCmd::Stop);
        app.jam.last = None;
        return;
    }
    app.queue.index = Some(state.index.min(state.queue.len() - 1));
    app.queue.tracks = state.queue;
    app.jam.last = Some((tick, at));
    sync(app);
}

/// playback を host の位置に合わせる。
fn sync(app: &mut App) {
    if app.jam.held || !follow_host(app) {
        return;
    }
    let Some((tick, at)) = app.jam.last.clone() else { return };
    if tick.vid.is_empty() {
        return;
    }
    // tick は、その state が到着する前に曲を指すことがある。その場合は state を待つ。
    if app.current_id() != Some(tick.vid.as_str()) {
        match app.queue.tracks.iter().position(|t| t.id == tick.vid) {
            Some(i) => app.queue.index = Some(i),
            None => return,
        }
    }
    let target = tick.position_at(at);
    if app.jam.loaded.as_deref() != Some(tick.vid.as_str()) || app.resume_at.is_some() {
        if tick.playing {
            // 少し先行して開く。開始する頃には host がそこにいるためである。
            let ahead = Duration::from_millis(app.jam.load_ms);
            // 曲への参加は再生として数える。同じ曲への追いつきは数えない。
            let report = app.jam.reported.as_deref() != Some(tick.vid.as_str());
            app.jam.reported = Some(tick.vid.clone());
            app.jam.loaded = Some(tick.vid.clone());
            app.jam.load_started = Some(Instant::now());
            app.play_current_at(target + ahead, report);
        } else if app.jam.loaded.as_deref() != Some(tick.vid.as_str()) || app.resume_at != Some(target) {
            // Paused: load せずに、曲を host の位置で表示する。
            app.audio.send(AudioCmd::Stop);
            app.jam.loaded = None;
            app.resume_at = Some(target);
            app.audio.status.position_ms.store(target.as_millis() as u64, Ordering::Relaxed);
            app.audio.status.duration_ms.store(app.current().and_then(|t| t.duration).map_or(0, |d| d as u64 * 1000), Ordering::Relaxed);
            app.request_art();
            if let Some(t) = app.current().cloned() {
                app.show_in_media(&t);
            }
        }
        return;
    }
    if app.buffering {
        return;
    }
    if tick.playing != app.playing() {
        app.audio.send(if tick.playing { AudioCmd::Resume } else { AudioCmd::Pause });
    }
    let pos = app.audio.status.position_smooth();
    let off = pos.as_millis() as i64 - target.as_millis() as i64;
    log::debug!("jam: {off:+} ms from the host (at {} ms, host {} ms)", pos.as_millis(), target.as_millis());
    if off.unsigned_abs() > MAX_DRIFT.as_millis() as u64 {
        log::info!("jam: {off:+} ms from the host, seeking");
        app.audio.send(if tick.playing { AudioCmd::SeekLive { pos: target, at: Instant::now() } } else { AudioCmd::Seek(target) });
    }
}

fn guest_follow(app: &mut App) {
    // room のために開始した曲がちょうど始まった。その所要時間を学習し、
    // host に合わせる。
    if let Some(t) = app.jam.load_started
        && !app.buffering
        && app.playing()
    {
        app.jam.load_started = None;
        let took = t.elapsed().as_millis() as u64;
        app.jam.load_ms = ((app.jam.load_ms + took.min(8000)) / 2).max(200);
        if let Some((tick, at)) = &app.jam.last {
            let off = app.audio.status.position().as_millis() as i64 - tick.position_at(*at).as_millis() as i64;
            log::info!("jam: song started after {took} ms, {off:+} ms from the host");
        }
        sync(app);
    }
}

/// host に何かを行うよう求める (guest として)。
pub fn request(app: &mut App, cmd: Cmd) {
    if cmd.is_control() && !app.jam.control {
        app.toast(crate::tr!("jam-host-only-playback"));
        return;
    }
    if !cmd.is_control() && !app.jam.queue {
        app.toast(crate::tr!("jam-adding-off"));
        return;
    }
    if let Cmd::Add { track } | Cmd::Next { track } = &cmd
        && app.explicit_hidden(track)
    {
        return;
    }
    if !cmd.is_control() && waiting(app, &app.jam.you) >= GUEST_WAITING {
        log::info!("jam: {GUEST_WAITING} songs already waiting");
        app.toast(crate::tr!("jam-queue-limit", count = GUEST_WAITING));
        return;
    }
    match &cmd {
        Cmd::Add { .. } => app.toast(crate::tr!("jam-added")),
        Cmd::Next { .. } => app.toast(crate::tr!("jam-next")),
        _ => {}
    }
    if let Some(c) = &app.jam.conn {
        c.request(cmd);
    }
}

/// guest の action。room の playback を変えるものは、代わりに host へ送る。
/// local で実行すべき場合は、その action を返す。
pub fn guest_action(app: &mut App, a: Action) -> Option<Action> {
    match a {
        Action::Play(tracks, i) | Action::PlayFound(tracks, i) => {
            if let Some(t) = tracks.into_iter().nth(i) {
                if app.current_id() == Some(t.id.as_str()) {
                    request(app, Cmd::Toggle);
                } else {
                    request(app, Cmd::Add { track: t });
                }
            }
        }
        Action::Open(Target::Song(t)) | Action::Radio(t) | Action::Enqueue(t) => request(app, Cmd::Add { track: t }),
        Action::PlayNext(t) => request(app, Cmd::Next { track: t }),
        Action::PlayCollection(..) | Action::Shuffle(_) => app.toast(crate::tr!("jam-add-one")),
        Action::QueueJump(i) => request(app, Cmd::Jump { index: i }),
        Action::QueueRemove(_) => app.toast(crate::tr!("jam-host-only-queue")),
        Action::QueueClear => app.toast(crate::tr!("jam-host-only-queue")),
        Action::QueueMove { .. } => app.toast(crate::tr!("jam-host-only-queue")),
        Action::Seek(secs) => request(app, Cmd::Seek { pos: (secs.max(0.0) * 1000.0) as u64 }),
        Action::TogglePlay => request(app, Cmd::Toggle),
        a => return Some(a),
    }
    None
}

// ------------------------------------------------------------------------ page 側

pub fn page(app: &mut App, ui: &mut Ui) {
    let avail = ui.available_width();
    let w = avail.min(720.0);
    ui.horizontal(|ui| {
        ui.add_space(((avail - w) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(w);
            page_title(ui, crate::tr!("nav-listen-together"));
            if app.jam.active() {
                room(app, ui);
            } else {
                lobby(app, ui);
            }
        });
    });
}

fn dim(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).font(theme::regular(13.5)).color(theme::text_dim()));
}

fn lobby(app: &mut App, ui: &mut Ui) {
    dim(ui, crate::tr!("jam-intro"));
    section_label(ui, crate::tr!("jam-start"), None);
    settings_card(ui, |ui| {
        let hint = app.account_name.clone().unwrap_or_else(|| crate::tr!("jam-guest").to_owned());
        setting_row(ui, crate::tr!("jam-name"), Some(crate::tr!("jam-name-desc")), |ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(200.0, 36.0), Sense::hover());
            ui.painter().rect_filled(rect, 10.0, theme::glass(0.08));
            let inner = rect.shrink2(vec2(12.0, 4.0));
            ui.put(
                inner,
                egui::TextEdit::singleline(&mut app.jam.name)
                    .hint_text(RichText::new(hint).color(theme::text_faint()))
                    .font(theme::regular(14.0))
                    .char_limit(32)
                    .frame(egui::Frame::NONE)
                    .align(egui::Align2::LEFT_CENTER)
                    .desired_width(inner.width()),
            );
        });
        divider(ui);
        setting_row(ui, crate::tr!("jam-host-session"), Some(crate::tr!("jam-host-desc")), |ui| {
            if pill(ui, crate::tr!("jam-start-button"), Some(icon::USERS), true).clicked() {
                start(app);
            }
        });
    });
    section_label(ui, crate::tr!("jam-join-session"), None);
    settings_card(ui, |ui| {
        ui.add_space(12.0);
        dim(ui, crate::tr!("jam-join-desc"));
        ui.add_space(10.0);
        let mut join_now = false;
        // 右端に button、残りを field が埋め、両方とも同じ高さ。
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 42.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            join_now |= pill(ui, crate::tr!("jam-join-button"), None, true).clicked();
            ui.add_space(10.0);
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::hover());
            ui.painter().rect_filled(rect, 10.0, theme::glass(0.08));
            let inner = rect.shrink2(vec2(14.0, 4.0));
            let edit = ui.put(
                inner,
                egui::TextEdit::singleline(&mut app.jam.code_input)
                    .hint_text(RichText::new("ABC234").color(theme::text_faint()))
                    .font(theme::semibold(16.0))
                    .char_limit(8)
                    .frame(egui::Frame::NONE)
                    .align(egui::Align2::LEFT_CENTER)
                    .desired_width(inner.width()),
            );
            if edit.changed() {
                app.jam.error = None;
            }
            join_now |= edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        });
        if join_now {
            let code = app.jam.code_input.clone();
            join(app, &code);
        }
        if let Some(e) = &app.jam.error {
            ui.add_space(8.0);
            ui.label(RichText::new(e).font(theme::regular(13.0)).color(theme::RED));
        }
        ui.add_space(14.0);
    });
}

fn room(app: &mut App, ui: &mut Ui) {
    let code = app.jam.conn.as_ref().map(|c| c.code.clone()).unwrap_or_default();
    let host = app.jam.is_host();
    let status = if !app.jam.welcomed {
        Some(crate::tr!("jam-connecting"))
    } else if app.jam.reconnecting {
        Some(crate::tr!("jam-reconnecting"))
    } else {
        None
    };
    settings_card(ui, |ui| {
        ui.add_space(16.0);
        dim(ui, if host { crate::tr!("jam-share-code") } else { crate::tr!("jam-you-joined") });
        ui.add_space(6.0);
        let spaced: String = code.chars().map(|c| c.to_string()).collect::<Vec<_>>().join(" ");
        ui.label(RichText::new(spaced).font(theme::bold(40.0)).color(theme::text()));
        if let Some(s) = status {
            ui.horizontal(|ui| {
                super::widgets::loader(ui);
                dim(ui, s);
            });
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            if pill(ui, crate::tr!("ui-copy-link"), Some(icon::LINK), true).clicked() {
                app.share_pending = Some(crate::jam::share_link(&code));
                app.toast(crate::tr!("status-link-copied"));
            }
            ui.add_space(8.0);
            if pill(ui, crate::tr!("jam-copy-code"), Some(icon::COPY), false).clicked() {
                app.share_pending = Some(code.clone());
                app.toast(crate::tr!("jam-code-copied"));
            }
        });
        ui.add_space(16.0);
    });

    section_label(ui, crate::tr!("settings-playback"), None);
    settings_card(ui, |ui| {
        if host {
            let (mut queue, mut on) = (app.jam.queue, app.jam.control);
            setting_row(ui, crate::tr!("jam-allow-add"), Some(crate::tr!("jam-allow-add-desc")), |ui| {
                if toggle(ui, &mut queue, crate::tr!("jam-allow-add")).changed() {
                    set_control(app, on, queue);
                }
            });
            divider(ui);
            setting_row(ui, crate::tr!("jam-allow-control"), Some(crate::tr!("jam-allow-control-desc")), |ui| {
                if toggle(ui, &mut on, crate::tr!("jam-allow-control")).changed() {
                    set_control(app, on, queue);
                }
            });
        } else {
            let desc = match (app.jam.queue, app.jam.control) {
                (true, true) => crate::tr!("jam-guest-can-do-both"),
                (true, false) => crate::tr!("jam-guest-can-add"),
                (false, true) => crate::tr!("jam-guest-can-control"),
                (false, false) => crate::tr!("jam-host-controls"),
            };
            setting_row(ui, crate::tr!("jam-follow-host"), Some(desc), |_| {});
        }
        divider(ui);
        let (title, desc, label) = if host {
            (crate::tr!("jam-end"), crate::tr!("jam-end-desc"), crate::tr!("jam-end-button"))
        } else {
            (crate::tr!("jam-leave"), crate::tr!("jam-leave-desc"), crate::tr!("jam-leave-button"))
        };
        setting_row(ui, title, Some(desc), |ui| {
            if pill(ui, label, Some(icon::LOG_OUT), false).clicked() {
                leave(app);
            }
        });
    });

    if !host && app.jam.held {
        dim(ui, crate::tr!("jam-not-shared"));
        ui.add_space(10.0);
    }

    let n = app.jam.members.len();
    section_label(ui, crate::tr!("jam-people"), Some(&crate::tr!("jam-listening-count", count = n)));
    settings_card(ui, |ui| {
        ui.add_space(6.0);
        // 共有設定は App 側 (jam_share) へ書くため、member は複製して回す。
        for m in app.jam.members.clone() {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
            let is_host = m.id == app.jam.host;
            icon_at(ui, pos2(rect.left() + 12.0, rect.center().y), if is_host { icon::CROWN } else { icon::HEADPHONES }, 17.0, if is_host { app.accent } else { theme::text_dim() });
            let you = if m.id == app.jam.you { " (you)" } else { "" };
            ui.painter().text(pos2(rect.left() + 34.0, rect.center().y), Align2::LEFT_CENTER, format!("{}{you}", m.name), theme::semibold(14.5), theme::text());
            if is_host {
                ui.painter().text(pos2(rect.right() - 4.0, rect.center().y), Align2::RIGHT_CENTER, crate::tr!("jam-host"), theme::regular(12.5), theme::text_dim());
            }
            // 自分以外の端末には、端末ごとの共有設定 (送信 / 受信) を出す。設定は
            // 表示名で保存され、次回一緒になったときにも効く。
            if m.id != app.jam.you {
                let mut setting = share_for(app, &m.name);
                let before = setting;
                ui.horizontal(|ui| {
                    ui.add_space(34.0);
                    ui.label(RichText::new(crate::tr!("jam-share-send")).font(theme::regular(12.5)).color(theme::text_dim()));
                    toggle(ui, &mut setting.send, crate::tr!("jam-share-send")).on_hover_text(crate::tr!("jam-share-send-desc"));
                    ui.add_space(12.0);
                    ui.label(RichText::new(crate::tr!("jam-share-receive")).font(theme::regular(12.5)).color(theme::text_dim()));
                    toggle(ui, &mut setting.receive, crate::tr!("jam-share-receive")).on_hover_text(crate::tr!("jam-share-receive-desc"));
                });
                ui.add_space(4.0);
                if setting != before {
                    app.jam_share.insert(m.name.clone(), setting);
                }
            }
        }
        ui.add_space(6.0);
    });
}

#[cfg(test)]
mod order_tests {
    use super::by_listener;

    /// By listener の順序における owners。
    fn turns<'a>(owners: &[Option<&'a str>], listeners: &[&str], after: Option<&str>) -> Vec<Option<&'a str>> {
        by_listener(owners, listeners, after).into_iter().map(|i| owners[i]).collect()
    }

    #[test]
    fn listeners_take_turns_and_those_out_of_songs_are_skipped() {
        let (a, b, c) = (Some("a"), Some("b"), Some("c"));
        assert_eq!(turns(&[a, a, a, b, c, c], &["a", "b", "c"], None), [a, b, c, a, c, a]);
        // 各人の曲は、その順序のまま保持される。
        assert_eq!(by_listener(&[a, a, b, a], &["a", "b"], None), [0, 2, 1, 3]);
    }

    #[test]
    fn turns_start_after_whoever_added_the_song_playing() {
        let (a, b, c) = (Some("a"), Some("b"), Some("c"));
        assert_eq!(turns(&[a, b, c], &["a", "b", "c"], Some("a")), [b, c, a]);
        // 待機中の曲がない場合も同様である。
        assert_eq!(turns(&[a, c], &["a", "b", "c"], Some("b")), [c, a]);
        // 退出した人で、待機中の曲がない場合。その次の人から。
        assert_eq!(turns(&[b, a], &["a", "b"], Some("x")), [a, b]);
        let y = Some("y");
        assert_eq!(turns(&[y, a, b], &["a", "b"], Some("x")), [y, a, b]);
    }

    #[test]
    fn songs_no_one_added_go_after_in_their_order() {
        let (a, b) = (Some("a"), Some("b"));
        assert_eq!(by_listener(&[None, a, None, a, b, None], &["a", "b"], None), [1, 4, 3, 0, 2, 5]);
        assert_eq!(by_listener(&[None, None], &["a"], None), [0, 1]);
        assert!(by_listener(&[], &["a"], None).is_empty());
    }

    #[test]
    fn someone_who_left_keeps_a_turn_after_those_here() {
        let (a, b, gone) = (Some("a"), Some("b"), Some("gone"));
        assert_eq!(turns(&[gone, gone, a, b], &["a", "b"], None), [a, b, gone, gone]);
        // 退出した人は、現在の曲の配置にかかわらず ID 順に並ぶ。
        let (x, y) = (Some("x"), Some("y"));
        assert_eq!(turns(&[y, x, a], &["a", "b"], None), [a, x, y]);
        assert_eq!(turns(&[x, y, a], &["a", "b"], None), [a, x, y]);
        assert_eq!(turns(&[y, a, x], &["a", "b"], Some("x")), [y, a, x]);
    }
}

#[cfg(test)]
mod jump_tests {
    #[test]
    fn a_jump_lands_in_the_queue_or_nowhere() {
        // 送ったのは確定した曲だけ: guest の位置は対応表で自側の位置になる。
        let map = [3, 4, 7];
        assert_eq!(super::jump_target(&map, 0, 10), Some(3));
        assert_eq!(super::jump_target(&map, 2, 10), Some(7));
        assert_eq!(super::jump_target(&map, 3, 10), None);
        assert_eq!(super::jump_target(&map, 2, 7), None);
        assert_eq!(super::jump_target(&map, usize::MAX, 10), None);
    }
}

#[cfg(test)]
mod leave_tests {
    use super::*;
    use serde_json::{Value, json};

    fn connected(created: bool, welcomed: bool, host: &str) -> (Session, impl FnMut() -> Vec<Value>) {
        let (conn, commands) = Jam::test_connection();
        (Session { conn: Some(conn), created, welcomed, you: "me".into(), host: host.into(), ..Default::default() }, commands)
    }

    #[test]
    fn a_host_ends_the_room_before_leaving_including_after_promotion() {
        for created in [false, true] {
            let (mut session, mut commands) = connected(created, true, "me");
            session.leave();
            let commands = commands();
            assert!(!session.active());
            assert_eq!(commands.first(), Some(&json!({ "t": "end" })));
            assert!(commands.len() > 1);
            assert!(commands[1..].iter().all(|m| m == &json!({ "t": "bye" })));
        }
    }

    #[test]
    fn a_guest_only_leaves_even_if_they_originally_created_the_room() {
        for created in [false, true] {
            let (mut session, mut commands) = connected(created, true, "other");
            session.leave();
            let commands = commands();
            assert!(!session.active());
            assert!(!commands.is_empty());
            assert!(commands.iter().all(|m| m == &json!({ "t": "bye" })));
        }
    }

    #[test]
    fn leaving_before_welcome_uses_the_created_role() {
        for created in [false, true] {
            let (mut session, mut commands) = connected(created, false, "");
            session.leave();
            let commands = commands();
            assert_eq!(commands.iter().any(|m| m["t"] == "end"), created);
            assert_eq!(commands.last(), Some(&json!({ "t": "bye" })));
        }
    }

    #[test]
    fn leaving_an_inactive_session_does_not_send_more_commands() {
        let (mut session, mut commands) = connected(true, true, "me");
        session.leave();
        assert!(!commands().is_empty());
        session.leave();
        assert!(commands().is_empty());
        Session::default().leave();
    }

    #[test]
    fn dropping_a_connection_does_not_end_the_room() {
        let (session, mut commands) = connected(true, true, "me");
        drop(session);
        assert_eq!(commands(), vec![json!({ "t": "bye" })]);
    }
}
