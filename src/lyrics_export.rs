//! Export lyrics in multiple formats (LRC, Enhanced LRC, TTML, SRT, plain text, LyricSlide JSON).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::Serialize;

use crate::lyrics::{Lyrics, Sync, plain_words, to_lrc};
use crate::model::Track;

/// Downloadable lyrics formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Lrc,
    EnhancedLrc,
    Ttml,
    Srt,
    PlainText,
    LyricSlideJson,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 6] = [
        Self::Lrc,
        Self::EnhancedLrc,
        Self::Ttml,
        Self::Srt,
        Self::PlainText,
        Self::LyricSlideJson,
    ];

    /// Whether this format is meaningful for lyrics with the given sync precision.
    pub fn supports(self, sync: Sync) -> bool {
        match self {
            Self::PlainText | Self::LyricSlideJson => true,
            Self::Lrc | Self::Ttml | Self::Srt => sync != Sync::None,
            Self::EnhancedLrc => sync == Sync::Word,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Lrc | Self::EnhancedLrc => "lrc",
            Self::Ttml => "ttml",
            Self::Srt => "srt",
            Self::PlainText => "txt",
            Self::LyricSlideJson => "json",
        }
    }

    pub fn filter_name(self) -> &'static str {
        match self {
            Self::Lrc => "LRC Lyrics",
            Self::EnhancedLrc => "Enhanced LRC Lyrics",
            Self::Ttml => "TTML Lyrics",
            Self::Srt => "SubRip Subtitles",
            Self::PlainText => "Plain Text",
            Self::LyricSlideJson => "LyricSlide JSON",
        }
    }

    /// Short menu label shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            Self::Lrc => crate::tr!("player-lyrics-format-lrc"),
            Self::EnhancedLrc => crate::tr!("player-lyrics-format-elrc"),
            Self::Ttml => crate::tr!("player-lyrics-format-ttml"),
            Self::Srt => crate::tr!("player-lyrics-format-srt"),
            Self::PlainText => crate::tr!("player-lyrics-format-txt"),
            Self::LyricSlideJson => crate::tr!("player-lyrics-format-lyricslide"),
        }
    }
}

/// Song metadata embedded into exported files and used for default file names.
pub struct ExportMeta<'a> {
    pub video_id: &'a str,
    pub title: &'a str,
    pub artist: String,
    pub album: Option<&'a str>,
    pub duration_secs: Option<u32>,
    pub shift_ms: i32,
}

impl<'a> ExportMeta<'a> {
    pub fn from_track(track: &'a Track, shift_ms: i32) -> Self {
        Self {
            video_id: &track.id,
            title: &track.title,
            artist: track.artist_line(),
            album: track.album.as_ref().map(|a| a.name.as_str()),
            duration_secs: track.duration,
            shift_ms,
        }
    }
}

/// Max UTF-8 byte length for a file stem so `"<stem>.<ext>"` stays well below APFS/ext4/NTFS limits.
const MAX_STEM_BYTES: usize = 180;

/// Default file name (`"<Artist> - <Title>.<ext>"`), sanitized for all desktop and mobile filesystems.
pub fn suggested_filename(meta: &ExportMeta<'_>, format: ExportFormat) -> String {
    let artist = sanitize_filename(meta.artist.trim());
    let title = sanitize_filename(meta.title.trim());
    let raw_stem = match (artist.is_empty(), title.is_empty()) {
        (false, false) => format!("{artist} - {title}"),
        (true, false) => title,
        (_, true) => {
            let id = sanitize_filename(meta.video_id.trim());
            if id.is_empty() { "lyrics".to_owned() } else { id }
        }
    };
    let stem = cap_stem(&raw_stem, MAX_STEM_BYTES);
    let stem = if is_windows_reserved(&stem) { format!("{stem}_") } else { stem };
    format!("{stem}.{}", format.extension())
}

fn sanitize_filename(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        let mapped = if matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || ch.is_control() {
            '_'
        } else {
            ch
        };
        if mapped.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(mapped);
            prev_space = false;
        }
    }
    out.trim_matches(|c: char| c.is_whitespace() || c == '.').to_owned()
}

fn cap_stem(stem: &str, max_bytes: usize) -> String {
    if stem.len() <= max_bytes {
        return stem.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !stem.is_char_boundary(end) {
        end -= 1;
    }
    let trimmed = stem[..end].trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() { "lyrics".to_owned() } else { trimmed.to_owned() }
}

fn is_windows_reserved(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem);
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    )
}

fn single_line_text(s: &str) -> String {
    s.replace("\r\n", " ").replace(['\r', '\n'], " ").trim().to_owned()
}

/// Render `lyrics` into the requested `format`.
pub fn format_lyrics(lyrics: &Lyrics, meta: &ExportMeta<'_>, format: ExportFormat) -> String {
    match format {
        ExportFormat::Lrc => to_lrc_with_meta(lyrics, meta),
        ExportFormat::EnhancedLrc => to_enhanced_lrc(lyrics, meta),
        ExportFormat::Ttml => to_ttml(lyrics, meta),
        ExportFormat::Srt => to_srt(lyrics, meta),
        ExportFormat::PlainText => plain_words(lyrics),
        ExportFormat::LyricSlideJson => to_lyricslide_json(lyrics, meta),
    }
}

fn lrc_tag_value(s: &str) -> String {
    s.replace(['\r', '\n'], " ").replace(['[', ']'], "").trim().to_owned()
}

fn lrc_headers(meta: &ExportMeta<'_>) -> Vec<String> {
    let mut headers = Vec::new();
    let ti = lrc_tag_value(meta.title);
    if !ti.is_empty() {
        headers.push(format!("[ti:{ti}]"));
    }
    let ar = lrc_tag_value(&meta.artist);
    if !ar.is_empty() {
        headers.push(format!("[ar:{ar}]"));
    }
    if let Some(album) = meta.album {
        let al = lrc_tag_value(album);
        if !al.is_empty() {
            headers.push(format!("[al:{al}]"));
        }
    }
    if let Some(secs) = meta.duration_secs.filter(|&s| s > 0) {
        headers.push(format!("[length:{:02}:{:02}]", secs / 60, secs % 60));
    }
    headers.push("[by:ytm-rs]".to_owned());
    headers
}

fn to_lrc_with_meta(lyrics: &Lyrics, meta: &ExportMeta<'_>) -> String {
    let body = to_lrc(lyrics, meta.shift_ms);
    if lyrics.sync == Sync::None {
        return body;
    }
    let mut out = lrc_headers(meta);
    if !body.is_empty() {
        out.push(body);
    }
    out.join("\n")
}

fn lrc_bracket_stamp(ms: i32) -> String {
    let cs = ms.max(0) / 10;
    format!("[{:02}:{:02}.{:02}]", cs / 6000, cs / 100 % 60, cs % 100)
}

fn lrc_angle_stamp(ms: i32) -> String {
    let cs = ms.max(0) / 10;
    format!("<{:02}:{:02}.{:02}>", cs / 6000, cs / 100 % 60, cs % 100)
}

fn to_enhanced_lrc(lyrics: &Lyrics, meta: &ExportMeta<'_>) -> String {
    if lyrics.sync == Sync::None {
        return plain_words(lyrics);
    }
    let mut out = lrc_headers(meta);
    for (i, line) in lyrics.lines.iter().enumerate() {
        let start = line.start.saturating_add(meta.shift_ms).max(0);
        if line.instrumental {
            out.push(lrc_bracket_stamp(start));
            continue;
        }
        let trimmed = single_line_text(&line.text);
        if trimmed.is_empty() {
            out.push(lrc_bracket_stamp(start));
            continue;
        }
        if line.parts.is_empty() {
            out.push(format!("{}{trimmed}", lrc_bracket_stamp(start)));
        } else {
            let mut row = lrc_bracket_stamp(start);
            for part in &line.parts {
                let pstart = part.start.saturating_add(meta.shift_ms).max(0);
                let ptext = part.text.replace("\r\n", " ").replace(['\r', '\n'], " ");
                if ptext.trim().is_empty() {
                    row.push_str(&ptext);
                } else {
                    row.push_str(&lrc_angle_stamp(pstart));
                    row.push_str(&ptext);
                }
            }
            out.push(row);
        }
        let next = lyrics.lines.get(i + 1);
        let line_end = line.start.saturating_add(line.dur.max(0));
        let quiet = next.map_or(line.dur > 0, |n| !n.instrumental && line.dur > 0 && n.start.saturating_sub(line_end) > 5000);
        if quiet {
            out.push(lrc_bracket_stamp(line_end.saturating_add(meta.shift_ms).max(0)));
        }
    }
    out.join("\n")
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn format_ttml_time(ms: i32) -> String {
    let ms = ms.max(0);
    let h = ms / 3_600_000;
    let m = (ms / 60_000) % 60;
    let s = (ms / 1_000) % 60;
    let rem = ms % 1_000;
    format!("{h:02}:{m:02}:{s:02}.{rem:03}")
}

fn line_end_ms(lyrics: &Lyrics, index: usize, shift_ms: i32) -> i32 {
    let line = &lyrics.lines[index];
    let start = line.start.saturating_add(shift_ms).max(0);
    if line.dur > 0 {
        return line.start.saturating_add(line.dur).saturating_add(shift_ms).max(start);
    }
    if let Some(parts_end) = line.parts.iter().map(|p| p.start.saturating_add(p.dur.max(0)).saturating_add(shift_ms)).max()
        && parts_end > start
    {
        return parts_end;
    }
    for next in &lyrics.lines[index + 1..] {
        let next_start = next.start.saturating_add(shift_ms).max(0);
        if next_start > start {
            return next_start;
        }
    }
    start.saturating_add(3000)
}

fn to_ttml(lyrics: &Lyrics, meta: &ExportMeta<'_>) -> String {
    let timing = match lyrics.sync {
        Sync::Word => "Word",
        Sync::Line => "Line",
        Sync::None => "None",
    };
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<tt xmlns=\"http://www.w3.org/ns/ttml\" xmlns:ttm=\"http://www.w3.org/ns/ttml#metadata\" xmlns:itunes=\"http://music.apple.com/lyric-ttml-internal\"");
    if let Some(lang) = lyrics.language.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let _ = write!(out, " xml:lang=\"{}\"", xml_escape(lang));
    }
    let _ = writeln!(out, " itunes:timing=\"{timing}\">");

    // Head metadata (title, agents, songwriters).
    let agents: BTreeSet<&str> = lyrics.lines.iter().filter_map(|l| l.agent.as_deref().filter(|a| !a.is_empty())).collect();
    out.push_str("  <head>\n    <metadata>\n");
    if !meta.title.trim().is_empty() {
        let _ = writeln!(out, "      <ttm:title>{}</ttm:title>", xml_escape(meta.title.trim()));
    }
    for agent in &agents {
        let kind = if *agent == "v1000" { "group" } else { "person" };
        let _ = writeln!(out, "      <ttm:agent type=\"{kind}\" xml:id=\"{}\"/>", xml_escape(agent));
    }
    if !lyrics.songwriters.is_empty() {
        out.push_str("      <iTunesMetadata xmlns=\"http://music.apple.com/lyric-ttml-internal\">\n");
        out.push_str("        <songwriters>\n");
        for sw in &lyrics.songwriters {
            if !sw.trim().is_empty() {
                let _ = writeln!(out, "          <songwriter>{}</songwriter>", xml_escape(sw.trim()));
            }
        }
        out.push_str("        </songwriters>\n");
        out.push_str("      </iTunesMetadata>\n");
    }
    out.push_str("    </metadata>\n  </head>\n");

    out.push_str("  <body>\n    <div>\n");
    for (i, line) in lyrics.lines.iter().enumerate() {
        if line.instrumental || line.text.trim().is_empty() {
            continue;
        }
        let start = line.start.saturating_add(meta.shift_ms).max(0);
        let end = line_end_ms(lyrics, i, meta.shift_ms);
        let _ = write!(out, "      <p begin=\"{}\" end=\"{}\"", format_ttml_time(start), format_ttml_time(end));
        if let Some(agent) = line.agent.as_deref().filter(|a| !a.is_empty()) {
            let _ = write!(out, " ttm:agent=\"{}\"", xml_escape(agent));
        }
        out.push('>');
        if line.parts.is_empty() {
            out.push_str(&xml_escape(line.text.trim()));
        } else {
            let mut in_bg = false;
            for part in &line.parts {
                if part.bg != in_bg {
                    if in_bg {
                        out.push_str("</span>");
                    } else {
                        out.push_str("<span ttm:role=\"x-bg\">");
                    }
                    in_bg = part.bg;
                }
                if part.text.trim().is_empty() {
                    out.push_str(&xml_escape(&part.text));
                } else {
                    let pstart = part.start.saturating_add(meta.shift_ms).max(0);
                    let pend = part.start.saturating_add(part.dur.max(0)).saturating_add(meta.shift_ms).max(pstart);
                    let _ = write!(
                        out,
                        "<span begin=\"{}\" end=\"{}\">{}</span>",
                        format_ttml_time(pstart),
                        format_ttml_time(pend),
                        xml_escape(&part.text),
                    );
                }
            }
            if in_bg {
                out.push_str("</span>");
            }
        }
        out.push_str("</p>\n");
    }
    out.push_str("    </div>\n  </body>\n</tt>\n");
    out
}

fn format_srt_time(ms: i32) -> String {
    let ms = ms.max(0);
    let h = ms / 3_600_000;
    let m = (ms / 60_000) % 60;
    let s = (ms / 1_000) % 60;
    let rem = ms % 1_000;
    format!("{h:02}:{m:02}:{s:02},{rem:03}")
}

fn to_srt(lyrics: &Lyrics, meta: &ExportMeta<'_>) -> String {
    let mut cues = Vec::new();
    let mut seq = 1usize;
    for (i, line) in lyrics.lines.iter().enumerate() {
        if line.instrumental {
            continue;
        }
        let text = single_line_text(&line.text);
        if text.is_empty() {
            continue;
        }
        let start = line.start.saturating_add(meta.shift_ms).max(0);
        let end = line_end_ms(lyrics, i, meta.shift_ms).max(start);
        cues.push(format!("{seq}\n{} --> {}\n{text}", format_srt_time(start), format_srt_time(end)));
        seq += 1;
    }
    cues.join("\n\n")
}

#[derive(Serialize)]
struct SlideExportWord<'a> {
    #[serde(rename = "startMs")]
    start_ms: i32,
    #[serde(rename = "endMs")]
    end_ms: i32,
    text: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    bg: bool,
}

#[derive(Serialize)]
struct SlideExportLine<'a> {
    timestamp: i32,
    #[serde(rename = "endTimestamp", skip_serializing_if = "Option::is_none")]
    end_timestamp: Option<i32>,
    text: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    words: Vec<SlideExportWord<'a>>,
}

#[derive(Serialize)]
struct SlideExportEntry<'a> {
    #[serde(rename = "videoId")]
    video_id: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    title: &'a str,
    #[serde(skip_serializing_if = "str::is_empty")]
    artist: &'a str,
    #[serde(rename = "updatedAt")]
    updated_at: u64,
    lines: Vec<SlideExportLine<'a>>,
}

fn to_lyricslide_json(lyrics: &Lyrics, meta: &ExportMeta<'_>) -> String {
    let updated_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let lines = lyrics
        .lines
        .iter()
        .filter(|l| !l.instrumental && !l.text.trim().is_empty())
        .map(|l| {
            let start = if lyrics.sync == Sync::None { 0 } else { l.start.saturating_add(meta.shift_ms).max(0) };
            let end_timestamp = (lyrics.sync != Sync::None && l.dur > 0)
                .then(|| l.start.saturating_add(l.dur).saturating_add(meta.shift_ms).max(start));
            let words = if lyrics.sync == Sync::Word {
                l.parts
                    .iter()
                    .filter(|p| !p.text.trim().is_empty())
                    .map(|p| {
                        let wstart = p.start.saturating_add(meta.shift_ms).max(0);
                        let wend = p.start.saturating_add(p.dur.max(0)).saturating_add(meta.shift_ms).max(wstart);
                        SlideExportWord { start_ms: wstart, end_ms: wend, text: &p.text, bg: p.bg }
                    })
                    .collect()
            } else {
                Vec::new()
            };
            SlideExportLine { timestamp: start, end_timestamp, text: l.text.trim(), words }
        })
        .collect();
    let entry = SlideExportEntry {
        video_id: if meta.video_id.is_empty() { "unknown" } else { meta.video_id },
        title: meta.title.trim(),
        artist: meta.artist.trim(),
        updated_at,
        lines,
    };
    serde_json::to_string_pretty(&entry).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lyrics::{Line, Part, Provider, lyricslide_from, validate_lyricslide_json};

    fn sample_meta() -> ExportMeta<'static> {
        ExportMeta {
            video_id: "dQw4w9WgXcQ",
            title: "Never Gonna Give You Up",
            artist: "Rick Astley".into(),
            album: Some("Whenever You Need Somebody"),
            duration_secs: Some(213),
            shift_ms: 0,
        }
    }

    fn word_lyrics() -> Lyrics {
        Lyrics {
            lines: vec![
                Line {
                    start: 1000,
                    dur: 2500,
                    text: "Hello & <world>".into(),
                    parts: vec![
                        Part { start: 1000, dur: 1000, text: "Hello".into(), bg: false },
                        Part { start: 2000, dur: 0, text: " ".into(), bg: false },
                        Part { start: 2000, dur: 1500, text: "& <world>".into(), bg: false },
                        Part { start: 3000, dur: 500, text: "(yeah)".into(), bg: true },
                    ],
                    agent: Some("v1".into()),
                    ..Default::default()
                },
                Line { start: 10000, dur: 2000, text: String::new(), instrumental: true, ..Default::default() },
                Line {
                    start: 12000,
                    dur: 0,
                    text: "Second line".into(),
                    agent: Some("v1000".into()),
                    ..Default::default()
                },
            ],
            sync: Sync::Word,
            provider: Provider::BLyricsRich,
            language: Some("en".into()),
            songwriters: vec!["Stock & Aitken".into()],
            unison: None,
        }
    }

    #[test]
    fn format_support_matches_sync_level() {
        assert!(!ExportFormat::Lrc.supports(Sync::None));
        assert!(ExportFormat::Lrc.supports(Sync::Line));
        assert!(ExportFormat::Lrc.supports(Sync::Word));

        assert!(!ExportFormat::EnhancedLrc.supports(Sync::None));
        assert!(!ExportFormat::EnhancedLrc.supports(Sync::Line));
        assert!(ExportFormat::EnhancedLrc.supports(Sync::Word));

        assert!(ExportFormat::PlainText.supports(Sync::None));
        assert!(ExportFormat::LyricSlideJson.supports(Sync::None));
    }

    #[test]
    fn suggested_filename_sanitizes_unsafe_chars() {
        let meta = ExportMeta {
            video_id: "abc123",
            title: "A/B:C*D?\"E<F>G|H",
            artist: "Art/ist".into(),
            album: None,
            duration_secs: None,
            shift_ms: 0,
        };
        assert_eq!(suggested_filename(&meta, ExportFormat::Lrc), "Art_ist - A_B_C_D__E_F_G_H.lrc");

        let empty_artist = ExportMeta { artist: "   ".into(), title: "Only Title", ..meta };
        assert_eq!(suggested_filename(&empty_artist, ExportFormat::Ttml), "Only Title.ttml");

        let only_id = ExportMeta { artist: String::new(), title: ". . .", video_id: "vid_1", album: None, duration_secs: None, shift_ms: 0 };
        assert_eq!(suggested_filename(&only_id, ExportFormat::PlainText), "vid_1.txt");

        let reserved = ExportMeta { artist: String::new(), title: "CON", video_id: "vid_2", album: None, duration_secs: None, shift_ms: 0 };
        assert_eq!(suggested_filename(&reserved, ExportFormat::Lrc), "CON_.lrc");

        let long_cjk = "あ".repeat(120);
        let long_meta = ExportMeta { artist: String::new(), title: &long_cjk, video_id: "vid_3", album: None, duration_secs: None, shift_ms: 0 };
        let long_name = suggested_filename(&long_meta, ExportFormat::Lrc);
        assert!(long_name.len() <= MAX_STEM_BYTES + 4);
        assert!(long_name.ends_with(".lrc"));
    }

    #[test]
    fn exports_lrc_with_headers_and_shift() {
        let mut meta = sample_meta();
        meta.shift_ms = 500;
        let out = format_lyrics(&word_lyrics(), &meta, ExportFormat::Lrc);
        assert!(out.contains("[ti:Never Gonna Give You Up]"));
        assert!(out.contains("[ar:Rick Astley]"));
        assert!(out.contains("[al:Whenever You Need Somebody]"));
        assert!(out.contains("[length:03:33]"));
        assert!(out.contains("[by:ytm-rs]"));
        assert!(out.contains("[00:01.50]Hello & <world>"));
        assert!(out.contains("[00:12.50]Second line"));
    }

    #[test]
    fn exports_enhanced_lrc_with_word_stamps() {
        let out = format_lyrics(&word_lyrics(), &sample_meta(), ExportFormat::EnhancedLrc);
        assert!(out.contains("[00:01.00]<00:01.00>Hello <00:02.00>& <world><00:03.00>(yeah)"));
        assert!(out.contains("[00:10.00]\n[00:12.00]Second line"));
    }

    #[test]
    fn exports_valid_ttml_with_escaping_and_bg() {
        let out = format_lyrics(&word_lyrics(), &sample_meta(), ExportFormat::Ttml);
        assert!(out.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
        assert!(out.contains("xml:lang=\"en\" itunes:timing=\"Word\""));
        assert!(out.contains("<ttm:agent type=\"person\" xml:id=\"v1\"/>"));
        assert!(out.contains("<ttm:agent type=\"group\" xml:id=\"v1000\"/>"));
        assert!(out.contains("<songwriter>Stock &amp; Aitken</songwriter>"));
        assert!(out.contains("<span begin=\"00:00:02.000\" end=\"00:00:03.500\">&amp; &lt;world&gt;</span>"));
        assert!(out.contains("<span ttm:role=\"x-bg\"><span begin=\"00:00:03.000\" end=\"00:00:03.500\">(yeah)</span></span>"));
        assert!(out.contains("begin=\"00:00:12.000\" end=\"00:00:15.000\" ttm:agent=\"v1000\">Second line</p>"));
    }

    #[test]
    fn exports_srt_cues() {
        let out = format_lyrics(&word_lyrics(), &sample_meta(), ExportFormat::Srt);
        assert_eq!(
            out,
            "1\n00:00:01,000 --> 00:00:03,500\nHello & <world>\n\n2\n00:00:12,000 --> 00:00:15,000\nSecond line"
        );
    }

    #[test]
    fn exports_plain_text() {
        let out = format_lyrics(&word_lyrics(), &sample_meta(), ExportFormat::PlainText);
        assert_eq!(out, "Hello & <world>\nSecond line");
    }

    #[test]
    fn exports_lyricslide_json_round_trip() {
        let meta = sample_meta();
        let json = format_lyrics(&word_lyrics(), &meta, ExportFormat::LyricSlideJson);
        let validated = validate_lyricslide_json(&json).expect("exported LyricSlide JSON should validate");
        assert_eq!(validated.len(), 1);
        assert_eq!(validated[0].title.as_deref(), Some("Never Gonna Give You Up"));
        assert_eq!(validated[0].artist.as_deref(), Some("Rick Astley"));

        let parsed = lyricslide_from([("export.json", json.as_str())], meta.video_id, 213_000).expect("should parse back");
        assert_eq!(parsed.sync, Sync::Word);
        assert_eq!(parsed.lines.len(), 3); // 2 sung lines + 1 auto-inserted instrumental (>5s gap)
        assert_eq!(parsed.lines[0].text, "Hello & <world>");
        assert!(parsed.lines[0].parts.iter().any(|p| p.bg && p.text == "(yeah)"));
        assert_eq!(parsed.lines[2].text, "Second line");
    }
}
