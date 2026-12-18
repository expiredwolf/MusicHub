//! Rich lyric parsing: line-synced LRC and word-synced YRC / QRC.
use std::collections::HashMap;

use regex::Regex;
use serde_json::{json, Value};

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
        if txt.is_empty() { continue; }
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
        if text.is_empty() { continue; }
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
