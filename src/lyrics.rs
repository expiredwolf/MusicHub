//! Rich lyric parsing: line-synced LRC and word-synced YRC / QRC.
use std::collections::HashMap;

use regex::Regex;
use serde_json::{json, Value};

/// Placeholder lines that should never be shown as lyrics (e.g. `//`, `...`,
/// `——`, standalone punctuation/symbols or empty text).
fn is_placeholder_lyric(text: &str) -> bool {
    let t = text.trim().trim_matches(|c: char| c.is_whitespace() || matches!(c, '\u{feff}' | '\u{200b}' | '\u{200c}' | '\u{200d}'));
    if t.is_empty() {
        return true;
    }
    // Any letter/number (including CJK ideographs) means this is real content.
    let has_content = t.chars().any(|c| c.is_alphanumeric() || (c as u32) >= 0x2E80);
    !has_content
}

fn parse_lrc_entries(text: &str) -> Vec<(i64, String)> {
    let tag_re = Regex::new(r"^\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]").unwrap();
    let mut out: Vec<(i64, String)> = Vec::new();
    for raw in text.lines() {
        let mut line = raw.trim_end_matches('\r').trim_start();
        let mut tags: Vec<i64> = Vec::new();
        loop {
            let Some(c) = tag_re.captures(line) else { break };
            let m = c.get(0).unwrap();
            let mm: i64 = c[1].parse().unwrap_or(0);
            let ss: i64 = c[2].parse().unwrap_or(0);
            let frac = c.get(3).map(|x| x.as_str()).unwrap_or("");
            let frac_ms = match frac.len() {
                0 => 0,
                1 => frac.parse::<i64>().unwrap_or(0) * 100,
                2 => frac.parse::<i64>().unwrap_or(0) * 10,
                _ => frac[..3].parse::<i64>().unwrap_or(0),
            };
            tags.push((mm * 60 + ss) * 1000 + frac_ms);
            line = &line[m.end()..];
        }
        if tags.is_empty() { continue; }
        let txt = line.trim().to_string();
        if is_placeholder_lyric(&txt) { continue; }
        for t in tags {
            out.push((t, txt.clone()));
        }
    }
    out.sort_by_key(|x| x.0);
    out
}

fn translation_map(trans: &str) -> HashMap<i64, String> {
    let mut map = HashMap::new();
    for (t, txt) in parse_lrc_entries(trans) {
        map.insert(t, txt);
    }
    map
}

fn lookup_trans(map: &HashMap<i64, String>, ms: i64) -> Option<String> {
    if let Some(v) = map.get(&ms) {
        return Some(v.clone());
    }
    map.iter()
        .filter(|(k, _)| (*k - ms).abs() <= 120)
        .min_by_key(|(k, _)| (*k - ms).abs())
        .map(|(_, v)| v.clone())
}

/// Parse a timed lyric (`[start_ms,dur_ms](start_ms,dur_ms[,flag])text…`) or a
/// regular `[mm:ss.xx]` LRC into `{ lines, word_timed }`.
fn parse_words(body: &str, line_start: i64) -> Vec<(i64, i64, String)> {
    let token_re = Regex::new(r"\((\d+),(\d+)(?:,\d+)?\)").unwrap();
    let Some(first) = token_re.find(body) else {
        return Vec::new();
    };
    let mut words: Vec<(i64, i64, String)> = Vec::new();
    if body[..first.start()].trim().is_empty() {
        // Timing-before-text style (NetEase YRC): `(start,dur,flag)字…`
        let caps: Vec<_> = token_re.captures_iter(body).collect();
        for (idx, c) in caps.iter().enumerate() {
            let m = c.get(0).unwrap();
            let text_end = caps.get(idx + 1).map(|n| n.get(0).unwrap().start()).unwrap_or(body.len());
            let text = body[m.end()..text_end].to_string();
            if text.is_empty() { continue; }
            let ws: i64 = c[1].parse().unwrap_or(line_start);
            let wd: i64 = c[2].parse().unwrap_or(0);
            words.push((ws, wd, text));
        }
    } else {
        // Text-before-timing style (QQ QRC): `字(start,dur)字(start,dur)…`
        let mut pos = 0usize;
        for c in token_re.captures_iter(body) {
            let m = c.get(0).unwrap();
            let text = body[pos..m.start()].to_string();
            let ws: i64 = c[1].parse().unwrap_or(line_start);
            let wd: i64 = c[2].parse().unwrap_or(0);
            if !text.is_empty() { words.push((ws, wd, text)); }
            pos = m.end();
        }
        if pos < body.len() {
            let tail = body[pos..].to_string();
            if !tail.is_empty() {
                let (ws, wd) = words.last().map(|w| (w.0, w.1)).unwrap_or((line_start, 0));
                words.push((ws, wd, tail));
            }
        }
    }
    words
}

pub fn parse_rich(orig: &str, trans: &str) -> Value {
    let timed_line_re = Regex::new(r"^\[(\d+),(\d+)\](.*)$").unwrap();

    let mut lines: Vec<Value> = Vec::new();
    let mut has_timed_lines = false;
    for raw in orig.lines() {
        let line = raw.trim_end_matches('\r');
        let Some(c) = timed_line_re.captures(line) else { continue };
        has_timed_lines = true;
        let start: i64 = c[1].parse().unwrap_or(0);
        let dur: i64 = c[2].parse().unwrap_or(0);
        // Skip metadata/credit lines placed at 0,0.
        if start == 0 && dur == 0 { continue; }
        let body = &c[3];
        let raw_words = parse_words(body, start);
        let words: Vec<Value> = raw_words.iter().map(|(ws, wd, text)| json!({
            "time": *ws as f64 / 1000.0,
            "duration": *wd as f64 / 1000.0,
            "text": text,
        })).collect();
        let text = if raw_words.is_empty() {
            body.trim().to_string()
        } else {
            raw_words.iter().map(|w| w.2.as_str()).collect::<String>().trim().to_string()
        };
        if is_placeholder_lyric(&text) { continue; }
        lines.push(json!({
            "time": start as f64 / 1000.0,
            "duration": dur as f64 / 1000.0,
            "text": text,
            "trans": "",
            "words": words,
        }));
    }

    if !has_timed_lines || lines.is_empty() {
        lines.clear();
        let entries = parse_lrc_entries(orig);
        for (i, (t, txt)) in entries.iter().enumerate() {
            let next_t = entries.get(i + 1).map(|x| x.0).unwrap_or(*t + 4000);
            let dur = (next_t - *t).max(300);
            lines.push(json!({
                "time": *t as f64 / 1000.0,
                "duration": dur as f64 / 1000.0,
                "text": txt,
                "trans": "",
                "words": [],
            }));
        }
    }

    // Timed word lines are usually already sorted; keep a stable sort anyway.
    lines.sort_by(|a, b| {
        let ta = a["time"].as_f64().unwrap_or(0.0);
        let tb = b["time"].as_f64().unwrap_or(0.0);
        ta.partial_cmp(&tb).unwrap_or(std::cmp::Ordering::Equal)
    });

    let tmap = translation_map(trans);
    for line in lines.iter_mut() {
        let ms = (line["time"].as_f64().unwrap_or(0.0) * 1000.0).round() as i64;
        if let Some(t) = lookup_trans(&tmap, ms) {
            line["trans"] = json!(t);
        }
    }

    let word_timed = lines.iter().any(|l| {
        l["words"].as_array().map(|a| !a.is_empty()).unwrap_or(false)
    });
    json!({"lines": lines, "word_timed": word_timed})
}

// ==================== Download LRC formatting (bilingual) ====================

fn strip_leading_times<'a>(line: &'a str, tag_re: &Regex) -> (String, &'a str, Vec<i64>) {
    let mut prefix = String::new();
    let mut rest = line;
    let mut times = Vec::new();
    loop {
        let Some(c) = tag_re.captures(rest) else { break };
        let m = c.get(0).unwrap();
        prefix.push_str(m.as_str());
        rest = &rest[m.end()..];
        let mm: i64 = c[1].parse().unwrap_or(0);
        let ss: i64 = c[2].parse().unwrap_or(0);
        let frac = c.get(3).map(|x| x.as_str()).unwrap_or("");
        let frac_ms = match frac.len() {
            0 => 0,
            1 => frac.parse::<i64>().unwrap_or(0) * 100,
            2 => frac.parse::<i64>().unwrap_or(0) * 10,
            _ => frac[..3].parse::<i64>().unwrap_or(0),
        };
        times.push((mm * 60 + ss) * 1000 + frac_ms);
    }
    (prefix, rest, times)
}

/// Split an inline translation such as `Hello (翻译：你好)` into the original
/// text and its translation. Supports ASCII/full-width brackets and colons.
fn split_inline_translation(text: &str, inline_re: &Regex) -> (String, Option<String>) {
    if let Some(c) = inline_re.captures(text) {
        let orig = c[1].trim_end().to_string();
        let trans = c[2].trim().to_string();
        if !orig.is_empty() && !trans.is_empty() {
            return (orig, Some(trans));
        }
    }
    (text.to_string(), None)
}

/// Format downloaded lyrics so every translated line is emitted as a separate
/// LRC line directly after the original line, using the exact same timestamp:
///   `[00:01.91]Hello (翻译：你好)` -> `[00:01.91]Hello` + `[00:01.91]你好`
/// Separate translation tracks (`tlyric` / QQ `trans`) are matched by parsed
/// millisecond timestamps, so differing timestamp precision still pairs up,
/// and the translation line always reuses the original line's timestamp tag.
pub fn format_bilingual_lrc(orig: &str, trans: &str) -> String {
    let tag_re = Regex::new(r"^\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]").unwrap();
    let inline_re = Regex::new(
        r"(?s)^(.*?)\s*[\(（\[【]\s*(?:翻译|翻譯|译文|譯文|translation)\s*[：:]\s*(.*)[\)）\]】]\s*$",
    ).unwrap();

    // Translation lookup keyed by timestamp in milliseconds.
    let mut trans_map: HashMap<i64, String> = HashMap::new();
    for line in trans.lines() {
        let raw = line.trim_end_matches('\r');
        let (_prefix, rest, times) = strip_leading_times(raw, &tag_re);
        if times.is_empty() { continue; }
        let text = rest.trim();
        if text.is_empty() { continue; }
        for ms in times {
            trans_map.entry(ms).or_insert_with(|| text.to_string());
        }
    }

    let mut out: Vec<String> = Vec::new();
    for line in orig.lines() {
        let raw = line.trim_end_matches('\r');
        let (prefix, rest, times) = strip_leading_times(raw, &tag_re);
        if times.is_empty() {
            out.push(raw.to_string());
            continue;
        }
        let (clean_text, inline_trans) = split_inline_translation(rest, &inline_re);
        let external_trans = times.iter().find_map(|ms| trans_map.get(ms)).cloned();
        if inline_trans.is_some() {
            out.push(format!("{prefix}{clean_text}"));
        } else {
            out.push(raw.to_string());
        }
        if let Some(t) = external_trans.or(inline_trans) {
            let t = t.trim();
            if !t.is_empty() && t != clean_text.trim() {
                out.push(format!("{prefix}{t}"));
            }
        }
    }
    out.join("\n")
}

/// Remove inline translations such as `Hello (翻译：你好)` and return only the
/// original lyric text (used by the "不保存翻译" download option).
pub fn format_original_only_lrc(orig: &str) -> String {
    let tag_re = Regex::new(r"^\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]").unwrap();
    let inline_re = Regex::new(
        r"(?s)^(.*?)\s*[\(（\[【]\s*(?:翻译|翻譯|译文|譯文|translation)\s*[：:]\s*(.*)[\)）\]】]\s*$",
    ).unwrap();
    let mut out: Vec<String> = Vec::new();
    for line in orig.lines() {
        let raw = line.trim_end_matches('\r');
        let (prefix, rest, times) = strip_leading_times(raw, &tag_re);
        if times.is_empty() {
            out.push(raw.to_string());
            continue;
        }
        let (clean_text, _inline_trans) = split_inline_translation(rest, &inline_re);
        out.push(format!("{prefix}{clean_text}"));
    }
    out.join("\n")
}

/// Strip illegal control / zero-width characters from lyric text while keeping
/// line breaks.  `\r\n` / `\r` are normalised to `\n`, tabs become spaces.
pub fn sanitize_lrc_text(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    for c in normalized.chars() {
        if c == '\n' {
            out.push('\n');
            continue;
        }
        if c == '\t' {
            out.push(' ');
            continue;
        }
        if crate::tagger::is_illegal_char(c) {
            continue;
        }
        out.push(c);
    }
    let cleaned: Vec<&str> = out.split('\n').map(|l| l.trim_end()).collect();
    let mut s = cleaned.join("\n");
    while s.ends_with('\n') {
        s.pop();
    }
    s.trim_start_matches('\n').to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranslationMode {
    /// 经典：以服务器格式为准（保留内联翻译写法；独立翻译沿用服务器原始时间戳格式）。
    Classic,
    /// 标准：统一整理为“原文行 + 同时间戳译文行”的通用双语格式。
    Standard,
    /// 无：仅保留原文，剥离内联与独立翻译。
    None,
}

impl TranslationMode {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "classic" => TranslationMode::Classic,
            "standard" | "keep" => TranslationMode::Standard,
            _ => TranslationMode::None,
        }
    }
}

fn has_inline_translation(text: &str) -> bool {
    Regex::new(r"(?s)[\(（\[【]\s*(?:翻译|翻譯|译文|譯文|translation)\s*[：:]")
        .map(|re| re.is_match(text))
        .unwrap_or(false)
}

/// 经典翻译：保留服务器原始格式。内联 `(翻译：…)` 原样保留；独立的服务器
/// 翻译轨在匹配到原文时间戳时，以服务器原始行（含其原始时间戳写法）附在
/// 原文行之后，不重排为统一标准格式。
pub fn format_classic_lrc(orig: &str, trans: &str) -> String {
    let tag_re = Regex::new(r"^\[(\d{1,3}):(\d{1,2})(?:[.:](\d{1,3}))?\]").unwrap();
    // timestamp ms -> raw server translation line (preserving its own timestamp format)
    let mut trans_map: HashMap<i64, String> = HashMap::new();
    for line in trans.lines() {
        let raw = line.trim_end_matches('\r');
        let (_prefix, rest, times) = strip_leading_times(raw, &tag_re);
        if times.is_empty() || rest.trim().is_empty() { continue; }
        for ms in times {
            trans_map.entry(ms).or_insert_with(|| raw.to_string());
        }
    }
    let mut out: Vec<String> = Vec::new();
    for line in orig.lines() {
        let raw = line.trim_end_matches('\r');
        out.push(raw.to_string());
        let (_prefix, rest, times) = strip_leading_times(raw, &tag_re);
        if times.is_empty() || has_inline_translation(rest) { continue; }
        let ext = times.iter().find_map(|ms| trans_map.get(ms)).cloned();
        if let Some(tline) = ext {
            let (_tp, trest, _tt) = strip_leading_times(tline.trim_end_matches('\r'), &tag_re);
            if !trest.trim().is_empty() && trest.trim() != rest.trim() && !out.last().map(|l| l == &tline).unwrap_or(false) {
                out.push(tline);
            }
        }
    }
    out.join("\n")
}

/// Format downloaded lyrics for `.lrc` files and embedded lyric tags according
/// to the selected translation mode.  Illegal characters are always removed.
pub fn format_download_lyrics_mode(orig: &str, trans: &str, mode: TranslationMode) -> String {
    let merged = match mode {
        TranslationMode::Classic => format_classic_lrc(orig, trans),
        TranslationMode::Standard => format_bilingual_lrc(orig, trans),
        TranslationMode::None => format_original_only_lrc(orig),
    };
    sanitize_lrc_text(&merged)
}

/// Backwards-compatible helper used by existing unit tests.
pub fn format_download_lyrics(orig: &str, trans: &str, keep_translation: bool) -> String {
    format_download_lyrics_mode(orig, trans, if keep_translation { TranslationMode::Standard } else { TranslationMode::None })
}

#[cfg(test)]
mod tests {
    use super::{format_bilingual_lrc, format_classic_lrc, format_download_lyrics, format_download_lyrics_mode, format_original_only_lrc, sanitize_lrc_text, TranslationMode};

    #[test]
    fn original_only_strips_inline_and_external_translations() {
        let orig = "[ti:Song]\n[00:01.91]Hello (翻译：你好)\n[00:04.20]World（翻译: 世界）\n[00:06.00]Plain";
        let trans = "[00:01.91]你好\n[00:04.20]世界\n[00:06.00]普通";
        assert_eq!(
            format_original_only_lrc(orig),
            "[ti:Song]\n[00:01.91]Hello\n[00:04.20]World\n[00:06.00]Plain"
        );
        assert_eq!(
            format_download_lyrics(orig, trans, false),
            "[ti:Song]\n[00:01.91]Hello\n[00:04.20]World\n[00:06.00]Plain"
        );
        // "保留经典翻译" keeps the server translation as bilingual lines.
        let kept = format_download_lyrics("[00:01.91]Hello (翻译：你好)\n[00:04.20]World", "[00:04.20]世界", true);
        assert_eq!(kept, "[00:01.91]Hello\n[00:01.91]你好\n[00:04.20]World\n[00:04.20]世界");
    }

    #[test]
    fn lyrics_are_sanitized() {
        let dirty = "\u{FEFF}[00:01.00]Hello\u{0000}\u{0007} World\u{200B}\r\n[00:02.00]第二行\t结尾\u{FFFF}\r\n\r\n";
        assert_eq!(sanitize_lrc_text(dirty), "[00:01.00]Hello World\n[00:02.00]第二行 结尾");
        let formatted = format_download_lyrics("[00:01.00]A\u{0001}B\n[00:02.00]C", "[00:01.00]甲\u{0002}乙", true);
        assert_eq!(formatted, "[00:01.00]AB\n[00:01.00]甲乙\n[00:02.00]C");
    }

    #[test]
    fn splits_inline_netease_translation() {
        let orig = "[00:01.91]Hello (翻译：你好)\n[00:04.20]World（翻译: 世界）";
        assert_eq!(
            format_bilingual_lrc(orig, ""),
            "[00:01.91]Hello\n[00:01.91]你好\n[00:04.20]World\n[00:04.20]世界"
        );
    }

    #[test]
    fn pairs_separate_translation_with_same_original_timestamp() {
        let orig = "[ti:Song]\n[00:01.9]Hello\n[00:04.00]Bye";
        let trans = "[00:01.90]你好\n[00:04.0]再见";
        assert_eq!(
            format_bilingual_lrc(orig, trans),
            "[ti:Song]\n[00:01.9]Hello\n[00:01.9]你好\n[00:04.00]Bye\n[00:04.00]再见"
        );
    }

    #[test]
    fn avoids_duplicate_translation_when_external_matches_inline() {
        let orig = "[00:01.91]Hello (翻译：你好)\n[00:03.00]Music";
        let trans = "[00:01.91]你好";
        assert_eq!(
            format_bilingual_lrc(orig, trans),
            "[00:01.91]Hello\n[00:01.91]你好\n[00:03.00]Music"
        );
    }

    #[test]
    fn classic_keeps_server_format_and_standard_normalises() {
        // Classic keeps inline translation syntax as supplied by the server and
        // leaves separate translation timestamps in their original form.
        let orig = "[ti:Song]\n[00:01.91]Hello (翻译：你好)\n[00:04.2]World";
        let trans = "[00:04.20]世界";
        assert_eq!(
            format_classic_lrc(orig, trans),
            "[ti:Song]\n[00:01.91]Hello (翻译：你好)\n[00:04.2]World\n[00:04.20]世界"
        );
        // Standard splits inline translations and reuses the original timestamp.
        assert_eq!(
            format_download_lyrics_mode(orig, trans, TranslationMode::Standard),
            "[ti:Song]\n[00:01.91]Hello\n[00:01.91]你好\n[00:04.2]World\n[00:04.2]世界"
        );
        // None strips both inline and external translations.
        assert_eq!(
            format_download_lyrics_mode(orig, trans, TranslationMode::None),
            "[ti:Song]\n[00:01.91]Hello\n[00:04.2]World"
        );
        // Classic still sanitises illegal characters.
        let dirty = format_download_lyrics_mode("[00:01.00]A\u{200B} (翻译：甲\u{0001}乙)", "", TranslationMode::Classic);
        assert_eq!(dirty, "[00:01.00]A (翻译：甲乙)");
    }

    #[test]
    fn repeats_timestamp_tags_and_skips_identical_translation() {
        let orig = "[00:01.00][00:10.00]Hello\n[00:05.00]Same";
        let trans = "[00:01.00]你好\n[00:10.00]你好\n[00:05.00]Same";
        assert_eq!(
            format_bilingual_lrc(orig, trans),
            "[00:01.00][00:10.00]Hello\n[00:01.00][00:10.00]你好\n[00:05.00]Same"
        );
    }
}
