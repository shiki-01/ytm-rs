//! このフォーク専用の確定キュー同期 (`sync-server/`)。

use std::time::Duration;

use anyhow::{Context, bail};
use reqwest::StatusCode;

use crate::model::{Target, Track};

/// 送る範囲: 再生中の曲より前の曲数と、再生中の曲を含む後ろの曲数。
pub const MAX_BEFORE: usize = 50;
pub const MAX_AFTER: usize = 150;

/// 送る JSON の上限。サーバーの上限 (256 KiB) に余裕を持たせる。
pub const MAX_BYTES: usize = 240 * 1024;

const TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SyncState {
    pub tracks: Vec<Track>,
    pub index: usize,
    #[serde(default)]
    pub position_ms: u64,
    pub updated_at: u64,
    pub device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Target>,
}

impl SyncState {
    /// 受け取った内容が使えるものなら返す。
    pub fn checked(mut self) -> Option<Self> {
        let ok = !self.tracks.is_empty()
            && self.tracks.len() <= MAX_BEFORE + MAX_AFTER
            && self.index < self.tracks.len()
            && self.updated_at > 0
            && !self.device_id.is_empty()
            && self.tracks.iter().all(|t| !t.id.is_empty());
        self.source = self.source.filter(|s| matches!(s, Target::Album(_) | Target::Playlist(_)));
        ok.then_some(self)
    }

    /// JSON が `MAX_BYTES` に収まるようにする: まずサムネイルを 1 つに減らし、
    /// それでも超えるなら再生中の曲から遠い曲を外す。
    pub fn fit(&mut self) {
        let size = |v: &Track| serde_json::to_vec(v).map_or(0, |b| b.len() + 1);
        let whole = |s: &Self| serde_json::to_vec(s).map_or(0, |b| b.len());
        let mut total = whole(self);
        if total <= MAX_BYTES {
            return;
        }
        for t in &mut self.tracks {
            t.thumbs.truncate(1);
        }
        total = whole(self);
        let (mut from, mut to) = (0, self.tracks.len());
        while total > MAX_BYTES && to - from > 1 {
            let i = if self.index - from > to - 1 - self.index {
                from += 1;
                from - 1
            } else {
                to -= 1;
                to
            };
            total -= size(&self.tracks[i]);
        }
        self.tracks.truncate(to);
        self.tracks.drain(..from);
        self.index -= from;
        // 1 曲だけでも超える場合は、再生に必要な id と長さだけにする。
        if total > MAX_BYTES {
            let t = &mut self.tracks[0];
            *t = Track { id: std::mem::take(&mut t.id), duration: t.duration, explicit: t.explicit, ..Default::default() };
        }
    }
}

pub fn endpoint(base_url: &str) -> anyhow::Result<String> {
    let base = base_url.trim().trim_end_matches('/');
    if !["http://", "https://"].iter().any(|s| base.strip_prefix(s).is_some_and(|rest| !rest.is_empty())) {
        bail!("the sync server URL must start with http:// or https://");
    }
    Ok(format!("{base}/state"))
}

pub async fn pull(http: &reqwest::Client, base_url: &str, token: &str) -> anyhow::Result<Option<SyncState>> {
    let resp = http.get(endpoint(base_url)?).bearer_auth(token.trim()).timeout(TIMEOUT).send().await?;
    match resp.status() {
        StatusCode::NO_CONTENT | StatusCode::NOT_FOUND => Ok(None),
        StatusCode::OK => {
            let state: SyncState = resp.json().await.context("reading the synced queue")?;
            Ok(Some(state.checked().context("the synced queue is invalid")?))
        }
        status => bail!("the sync server answered {status}"),
    }
}

pub async fn push(http: &reqwest::Client, base_url: &str, token: &str, state: &SyncState) -> anyhow::Result<()> {
    let resp = http.put(endpoint(base_url)?).bearer_auth(token.trim()).json(state).timeout(TIMEOUT).send().await?;
    if !resp.status().is_success() {
        bail!("the sync server answered {}", resp.status());
    }
    Ok(())
}

/// この端末を見分けるための、ランダムな 16 文字の英数字。
pub fn new_device_id() -> String {
    const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_err() {
        bytes = crate::unix_ms().to_le_bytes().repeat(2).try_into().unwrap_or_default();
    }
    bytes.iter().map(|b| ALPHABET[*b as usize % ALPHABET.len()] as char).collect()
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn state() -> SyncState {
        let track = |id: &str| Track { id: id.into(), ..Default::default() };
        SyncState { tracks: vec![track("a"), track("b")], index: 1, position_ms: 1500, updated_at: 100, device_id: "dev".into(), source: Some(Target::Playlist("p".into())) }
    }

    #[test]
    fn only_a_usable_state_passes() {
        assert_eq!(state().checked(), Some(state()));
        let bad: [fn(&mut SyncState); 6] = [
            |s| s.tracks.clear(),
            |s| s.tracks = vec![s.tracks[0].clone(); 201],
            |s| s.index = 2,
            |s| s.updated_at = 0,
            |s| s.device_id.clear(),
            |s| s.tracks[0].id.clear(),
        ];
        for spoil in bad {
            let mut s = state();
            spoil(&mut s);
            assert_eq!(s.checked(), None);
        }
        let mut s = state();
        s.source = Some(Target::Artist("x".into()));
        assert_eq!(s.checked().unwrap().source, None);
    }

    #[test]
    fn a_large_queue_is_cut_to_fit() {
        let mut s = state();
        s.tracks = (0..200).map(|i| Track { id: i.to_string(), title: "x".repeat(4096), thumbs: vec![crate::model::Thumb { url: "u".into(), width: 1, height: 1 }; 3], ..Default::default() }).collect();
        s.index = 50;
        s.fit();
        assert!(serde_json::to_vec(&s).unwrap().len() <= MAX_BYTES);
        assert_eq!(s.tracks[s.index].id, "50");
        assert!(s.tracks.len() > 40 && s.tracks.iter().all(|t| t.thumbs.len() == 1));
        let (before, after) = (s.index, s.tracks.len() - 1 - s.index);
        assert!(before.abs_diff(after) <= 1, "{before} {after}");
    }

    #[test]
    fn the_endpoint_is_normalized() {
        assert_eq!(endpoint(" https://x.test// ").unwrap(), "https://x.test/state");
        assert_eq!(endpoint("http://127.0.0.1:8787").unwrap(), "http://127.0.0.1:8787/state");
        for bad in ["", "x.test", "ftp://x.test", "https://"] {
            assert!(endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn device_ids_are_random() {
        let (a, b) = (new_device_id(), new_device_id());
        assert!(a.len() == 16 && a.chars().all(|c| c.is_ascii_alphanumeric()) && a != b);
    }

    /// 1 つの状態を覚えるだけのサーバー (トークンは "secret")。
    async fn server() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut stored: Option<String> = None;
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut got = Vec::new();
                let (head, body) = loop {
                    let mut chunk = [0u8; 4096];
                    let n = socket.read(&mut chunk).await.unwrap();
                    got.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&got).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let head = head.to_ascii_lowercase();
                        let len = head.lines().find_map(|l| l.strip_prefix("content-length: ")).map_or(0, |v| v.parse().unwrap());
                        if body.len() >= len {
                            break (head, body.to_owned());
                        }
                    }
                    assert!(n > 0, "the request was cut short");
                };
                let (status, reply) = if !head.contains("authorization: bearer secret") {
                    ("401 Unauthorized", String::new())
                } else if head.starts_with("put /state ") {
                    stored = Some(body);
                    ("200 OK", "{\"stored\":true}".to_owned())
                } else {
                    stored.clone().map_or(("204 No Content", String::new()), |s| ("200 OK", s))
                };
                let out = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len());
                socket.write_all(out.as_bytes()).await.unwrap();
            }
        });
        url
    }

    #[tokio::test]
    async fn a_pushed_queue_comes_back() {
        let url = server().await;
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        assert_eq!(pull(&http, &url, "secret").await.unwrap(), None);
        push(&http, &url, "secret", &state()).await.unwrap();
        assert_eq!(pull(&http, &url, "secret").await.unwrap(), Some(state()));
        assert!(pull(&http, &url, "wrong").await.is_err());
        assert!(push(&http, &url, "wrong", &state()).await.is_err());
    }
}
