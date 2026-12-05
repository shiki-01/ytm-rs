//! 長い track (podcast の episode や長い mix) は、離れた位置から再開します。再度再生すると、
//! 先頭からではなく、その位置から始まります。episode はそれと示さない多くの list 経由で入ってくるため、
//! track が長いかどうかは長さで判断します。

use std::time::Duration;

/// この長さ以上の track は、通して再生するよりも戻ってくる対象とします。
pub const LONG: u32 = 20 * 60;

/// これより手前の位置は戻る価値がなく、終了までこれより近い位置では、
/// track は次回先頭から始まります。
const MARGIN: u32 = 60;

/// 記憶する track の数です。最も前に離れたものから削除します。
const KEPT: usize = 200;

/// 各長い track を離れた位置 (秒) で、最も前に離れたものから順に保持します。
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct Points(Vec<(String, u32)>);

impl Points {
    /// `duration` 秒の長さの track `id` を、`at` 秒の位置で離れたことを記録します。最初の
    /// 1分以内で離れた場合 (skip された、または再生が始まらなかった場合) は、以前に離れた位置が保持されます。
    pub fn note(&mut self, id: &str, at: u32, duration: u32) {
        if at < MARGIN {
            return;
        }
        self.forget(id);
        if duration >= LONG && at + MARGIN < duration {
            self.0.push((id.to_owned(), at));
            if self.0.len() > KEPT {
                self.0.remove(0);
            }
        }
    }

    /// track `id` が最後まで再生されました。次回は先頭から始まります。
    pub fn forget(&mut self, id: &str) {
        self.0.retain(|(i, _)| i != id);
    }

    /// track `id` を途中で離れた場合に、再開する位置を返します。
    pub fn at(&self, id: &str) -> Option<Duration> {
        self.0.iter().find(|(i, _)| i == id).map(|&(_, at)| Duration::from_secs(at.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::{KEPT, LONG, Points};
    use std::time::Duration;

    #[test]
    fn a_long_track_left_partway_picks_up_there() {
        let mut p = Points::default();
        p.note("ep", 1500, 3600);
        assert_eq!(p.at("ep"), Some(Duration::from_secs(1500)));
        // 後で再度離れた場合は、その位置から再開します。
        p.note("ep", 2000, 3600);
        assert_eq!(p.at("ep"), Some(Duration::from_secs(2000)));
        // ほとんど始まっていない場合 (skip された場合) も、その位置から再開します。
        p.note("ep", 20, 3600);
        assert_eq!(p.at("ep"), Some(Duration::from_secs(2000)));
        // (ほぼ) 最後まで再生された場合は、次回は先頭から始まります。
        p.note("ep", 3590, 3600);
        assert_eq!(p.at("ep"), None);
        p.note("ep", 1500, 3600);
        p.forget("ep");
        assert_eq!(p.at("ep"), None);
        // 楽曲は戻ってくるほど長くありません。
        p.note("song", 120, 240);
        assert_eq!(p.at("song"), None);
    }

    #[test]
    fn only_the_latest_are_kept() {
        let mut p = Points::default();
        for i in 0..=KEPT {
            p.note(&i.to_string(), 600, LONG);
        }
        assert_eq!(p.at("0"), None);
        assert!(p.at("1").is_some() && p.at(&KEPT.to_string()).is_some());
    }
}
