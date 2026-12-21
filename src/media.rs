//! FFmpeg integration: probe downloaded audio, standardise (strong-compatibility)
//! output and verify the finished file before it is published.
//!
//! Strong-compatibility targets (for old MP3 players, car stereos, TVs …):
//!   * MP3 : MPEG-1 Layer III, 44.1 / 48 kHz, mono or stereo, ≤ 320 kbps
//!           (ID3v2.3 tags are written later by `tagger`)
//!   * FLAC: 44.1 / 48 kHz, 16 or 24 bit, mono or stereo
//!   * M4A : AAC-LC in MP4, 44.1 / 48 kHz, mono or stereo, ≤ 320 kbps
//! Anything else is transcoded:
//!   * lossless sources (FLAC/ALAC/PCM/…) → FLAC ≤ 48 kHz / ≤ 24 bit / stereo
//!   * all other sources                   → MP3 CBR 320 kbps / 44.1 kHz / stereo

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use regex::Regex;

#[derive(Debug, Clone, PartialEq)]
pub struct AudioInfo {
    pub container: String,
    pub codec: String,
    pub profile: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub bit_rate: u64,
    pub bits_per_sample: u32,
    pub duration_secs: f64,
}

impl AudioInfo {
    pub fn is_strong_compatible(&self) -> bool {
        let sr_ok = matches!(self.sample_rate, 44_100 | 48_000);
        let ch_ok = self.channels == 1 || self.channels == 2;
        let br_ok = |br: u64| br == 0 || br <= 321_000;
        match self.codec.as_str() {
            "mp3" => self.container == "mp3" && sr_ok && ch_ok && br_ok(self.bit_rate),
            "flac" => self.container == "flac" && sr_ok && ch_ok && matches!(self.bits_per_sample, 16 | 24),
            "aac" => {
                self.container.contains("mp4")
                    && self.profile.eq_ignore_ascii_case("LC")
                    && sr_ok
                    && ch_ok
                    && br_ok(self.bit_rate)
            }
            _ => false,
        }
    }

    pub fn compliant_ext(&self) -> Option<&'static str> {
        if !self.is_strong_compatible() {
            return None;
        }
        match self.codec.as_str() {
            "mp3" => Some("mp3"),
            "flac" => Some("flac"),
            "aac" => Some("m4a"),
            _ => None,
        }
    }

    pub fn target_format(&self) -> TargetFormat {
        let lossless = matches!(
            self.codec.as_str(),
            "flac" | "alac" | "wavpack" | "ape" | "tta" | "tak" | "mlp" | "truehd"
        ) || self.codec.starts_with("pcm_");
        if lossless { TargetFormat::Flac } else { TargetFormat::Mp3 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetFormat {
    Mp3,
    Flac,
}

impl TargetFormat {
    pub fn ext(self) -> &'static str {
        match self {
            TargetFormat::Mp3 => "mp3",
            TargetFormat::Flac => "flac",
        }
    }

    pub fn ffmpeg_args(self, info: &AudioInfo) -> Vec<OsString> {
        match self {
            TargetFormat::Mp3 => [
                "-c:a", "libmp3lame", "-b:a", "320k", "-ar", "44100", "-ac", "2",
                "-id3v2_version", "3", "-write_xing", "1", "-write_id3v1", "0", "-f", "mp3",
            ]
            .iter()
            .map(OsString::from)
            .collect(),
            TargetFormat::Flac => {
                let sr = if matches!(info.sample_rate, 44_100 | 48_000) {
                    info.sample_rate
                } else if info.sample_rate > 48_000 {
                    48_000
                } else {
                    44_100
                };
                let bits = if info.bits_per_sample == 16 { 16 } else { 24 };
                let mut args: Vec<OsString> = [
                    "-c:a", "flac", "-compression_level", "5", "-ar", &sr.to_string(), "-ac", "2",
                ]
                .iter()
                .map(OsString::from)
                .collect();
                if bits == 16 {
                    args.push(OsString::from("-sample_fmt"));
                    args.push(OsString::from("s16"));
                } else {
                    args.push(OsString::from("-sample_fmt"));
                    args.push(OsString::from("s32"));
                    args.push(OsString::from("-bits_per_raw_sample"));
                    args.push(OsString::from("24"));
                }
                args.push(OsString::from("-f"));
                args.push(OsString::from("flac"));
                args
            }
        }
    }
}

/// Locate `ffmpeg.exe`: env override → next to the app executable → PATH.
pub fn ffmpeg_path() -> Result<PathBuf, String> {
    static CACHE: OnceLock<PathBuf> = OnceLock::new();
    if let Some(p) = CACHE.get() {
        return Ok(p.clone());
    }
    let p = locate_ffmpeg()?;
    let _ = CACHE.set(p.clone());
    Ok(p)
}

fn locate_ffmpeg() -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(v) = std::env::var("MUSIC_HUB_FFMPEG") {
        let v = v.trim().trim_matches('"');
        if !v.is_empty() {
            candidates.push(PathBuf::from(v));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for rel in [
                "ffmpeg.exe",
                "ffmpeg/ffmpeg.exe",
                "bin/ffmpeg.exe",
                "ffmpeg/bin/ffmpeg.exe",
            ] {
                candidates.push(dir.join(rel));
            }
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            candidates.push(dir.join("ffmpeg.exe"));
        }
    }
    for c in candidates {
        if c.is_file() {
            return Ok(c);
        }
    }
    Err("未找到 ffmpeg 工具（请确认程序目录中存在 ffmpeg.exe）".into())
}

fn run_ffmpeg(ffmpeg: &Path, args: &[OsString]) -> Result<std::process::Output, String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: never flash a console window from the GUI app.
        cmd.creation_flags(0x0800_0000);
    }
    cmd.output().map_err(|e| format!("无法启动 ffmpeg: {e}"))
}

fn last_error_line(stderr: &[u8]) -> String {
    String::from_utf8_lossy(stderr)
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("未知错误")
        .trim()
        .to_string()
}

/// Read stream/container information using `ffmpeg -i` (kept on stderr).
pub fn probe(ffmpeg: &Path, path: &Path) -> Result<AudioInfo, String> {
    let args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-nostdin".into(),
        "-i".into(),
        path.as_os_str().to_os_string(),
    ];
    let out = run_ffmpeg(ffmpeg, &args)?;
    let text = String::from_utf8_lossy(&out.stderr);
    parse_probe_text(&text).ok_or_else(|| {
        let hint = text
            .lines()
            .find(|l| l.contains("Invalid data") || l.contains("No such file") || l.contains("Error"))
            .map(|l| l.trim().to_string())
            .unwrap_or_else(|| "未找到可识别的音频流".to_string());
        format!("无法识别音频格式：{hint}")
    })
}

fn parse_channels(token: &str) -> u32 {
    let mut t = token.trim().to_ascii_lowercase();
    for suffix in ["(side)", "(back)", "(wide)", "(default)"] {
        if let Some(stripped) = t.strip_suffix(suffix) {
            t = stripped.trim().to_string();
        }
    }
    match t.as_str() {
        "mono" => 1,
        "stereo" | "downmix" => 2,
        "quad" => 4,
        _ => {
            let main = t.split_whitespace().next().unwrap_or("");
            if let Some((a, b)) = main.split_once('.') {
                if let (Ok(x), Ok(y)) = (a.parse::<u32>(), b.parse::<u32>()) {
                    return x.saturating_add(y);
                }
            }
            if let Ok(n) = main.parse::<u32>() {
                return n;
            }
            Regex::new(r"^(\d+)\s*channels?")
                .ok()
                .and_then(|re| re.captures(&t))
                .and_then(|c| c[1].parse::<u32>().ok())
                .unwrap_or(0)
        }
    }
}

/// Parse the stderr text of `ffmpeg -i file`.  Split out for unit testing.
pub fn parse_probe_text(text: &str) -> Option<AudioInfo> {
    let container = text.lines().find_map(|l| {
        let t = l.trim();
        let rest = t.strip_prefix("Input #0, ")?;
        let c = rest.split(", from ").next()?.trim();
        if c.is_empty() { None } else { Some(c.to_string()) }
    })?;
    let stream_line = text
        .lines()
        .find(|l| l.contains("Stream #") && l.contains("Audio:"))?
        .trim();
    let after = stream_line.split("Audio:").nth(1)?.trim();
    let parts: Vec<&str> = after.split(", ").map(|s| s.trim()).collect();
    let codec_part = parts.first().copied().unwrap_or("");
    let codec = codec_part
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let profile = Regex::new(r"\(([^()/]+)\)")
        .ok()
        .and_then(|re| re.captures(codec_part))
        .map(|c| c[1].trim().to_string())
        .unwrap_or_default();

    let hz_re = Regex::new(r"^(\d+)\s*Hz$").ok()?;
    let mut sample_rate = 0u32;
    let mut channels = 0u32;
    let mut hz_idx = None;
    for (i, p) in parts.iter().enumerate() {
        if let Some(c) = hz_re.captures(p) {
            sample_rate = c[1].parse().unwrap_or(0);
            hz_idx = Some(i);
            break;
        }
    }
    if let Some(i) = hz_idx {
        if let Some(ch) = parts.get(i + 1) {
            channels = parse_channels(ch);
        }
    }

    let kb_re = Regex::new(r"(\d+)\s*kb/s").unwrap();
    let bit_re = Regex::new(r"\((\d+)\s*bit\)").unwrap();
    let sfmt_re = Regex::new(r"^s(\d+)p?$").unwrap();
    let mut bit_rate = 0u64;
    let mut bits = 0u32;
    for p in parts.iter().skip(1) {
        if bit_rate == 0 {
            if let Some(c) = kb_re.captures(p) {
                bit_rate = c[1].parse::<u64>().unwrap_or(0) * 1000;
            }
        }
        if bits == 0 {
            if let Some(c) = bit_re.captures(p) {
                bits = c[1].parse().unwrap_or(0);
            }
        }
        if bits == 0 {
            if let Some(c) = sfmt_re.captures(p) {
                bits = c[1].parse().unwrap_or(0);
            }
        }
    }

    let mut duration_secs = 0.0f64;
    let mut overall_br = 0u64;
    if let Some(dl) = text
        .lines()
        .find(|l| l.trim_start().starts_with("Duration:"))
    {
        if let Some(c) = Regex::new(r"Duration:\s*(\d+):(\d+):(\d+(?:\.\d+)?)")
            .unwrap()
            .captures(dl)
        {
            let h: f64 = c[1].parse().unwrap_or(0.0);
            let m: f64 = c[2].parse().unwrap_or(0.0);
            let s: f64 = c[3].parse().unwrap_or(0.0);
            duration_secs = h * 3600.0 + m * 60.0 + s;
        }
        if let Some(c) = Regex::new(r"bitrate:\s*(\d+)\s*kb/s").unwrap().captures(dl) {
            overall_br = c[1].parse::<u64>().unwrap_or(0) * 1000;
        }
    }
    if bit_rate == 0 {
        bit_rate = overall_br;
    }

    Some(AudioInfo {
        container,
        codec,
        profile,
        sample_rate,
        channels,
        bit_rate,
        bits_per_sample: bits,
        duration_secs,
    })
}

/// Transcode a non-compliant source into the strong-compatibility target format
/// and verify the transcoded output before returning.
pub fn transcode_standard(ffmpeg: &Path, src: &Path, dst: &Path, info: &AudioInfo) -> Result<(), String> {
    let target = info.target_format();
    let mut args: Vec<OsString> = Vec::new();
    for a in ["-y", "-hide_banner", "-nostdin", "-loglevel", "error", "-i"] {
        args.push(a.into());
    }
    args.push(src.as_os_str().to_os_string());
    for a in ["-vn", "-sn", "-dn", "-map", "0:a:0", "-map_metadata", "-1", "-map_chapters", "-1"] {
        args.push(a.into());
    }
    args.extend(target.ffmpeg_args(info));
    args.push(dst.as_os_str().to_os_string());
    let out = run_ffmpeg(ffmpeg, &args)?;
    if !out.status.success() {
        return Err(format!("音频转码失败: {}", last_error_line(&out.stderr)));
    }
    let len = std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
    if len == 0 {
        return Err("音频转码失败: 未生成有效的输出文件".into());
    }
    let out_info = probe(ffmpeg, dst)?;
    if out_info.compliant_ext() != Some(target.ext()) {
        return Err(format!(
            "音频转码校验失败: 输出格式不符合标准（{} / {} Hz / {} 声道）",
            out_info.codec, out_info.sample_rate, out_info.channels
        ));
    }
    Ok(())
}

/// Fully decode the audio stream with ffmpeg and fail on any decoder error.
pub fn decode_check(ffmpeg: &Path, path: &Path) -> Result<(), String> {
    let mut args: Vec<OsString> = Vec::new();
    for a in ["-hide_banner", "-nostdin", "-v", "error", "-xerror", "-i"] {
        args.push(a.into());
    }
    args.push(path.as_os_str().to_os_string());
    for a in ["-map", "0:a:0", "-f", "null", "-"] {
        args.push(a.into());
    }
    let out = run_ffmpeg(ffmpeg, &args)?;
    let err = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(format!("音频解码校验失败: {}", last_error_line(&out.stderr)));
    }
    if !err.trim().is_empty() {
        let first: Vec<&str> = err.trim().lines().take(2).collect();
        return Err(format!("音频解码校验发现错误: {}", first.join("; ")));
    }
    Ok(())
}

/// Verify that a finished file is strongly compatible and decodes cleanly.
pub fn verify_standard_output(ffmpeg: &Path, path: &Path, expected_ext: &str) -> Result<AudioInfo, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("输出文件不可读: {e}"))?;
    if meta.len() == 0 {
        return Err("输出文件为空".into());
    }
    let info = probe(ffmpeg, path)?;
    if info.duration_secs <= 0.0 {
        return Err("输出音频时长无效".into());
    }
    let ext = info.compliant_ext().ok_or_else(|| {
        format!(
            "输出音频不符合强兼容标准（{} / {} / {} Hz / {} 声道 / {} bit）",
            info.container, info.codec, info.sample_rate, info.channels, info.bits_per_sample
        )
    })?;
    if ext != expected_ext {
        return Err(format!("输出音频格式与扩展名不一致（期望 .{expected_ext}，实际 .{ext}）"));
    }
    decode_check(ffmpeg, path)?;
    Ok(info)
}

/// Human readable label for a transcoded standard output.
pub fn standard_label(info: &AudioInfo) -> String {
    match info.codec.as_str() {
        "mp3" => "MP3 320 16bit 44.1kHz Mp3".to_string(),
        "flac" => format!(
            "Flac {}bit {}",
            if info.bits_per_sample == 16 { 16 } else { 24 },
            format_khz(info.sample_rate)
        ),
        "aac" => format!("AAC 256 16bit {} M4a", format_khz(info.sample_rate)),
        other => format!("{other} {}Hz", info.sample_rate),
    }
}

fn format_khz(sr_hz: u32) -> String {
    let mut s = format!("{:.1}", sr_hz as f64 / 1000.0);
    if s.ends_with(".0") {
        s.truncate(s.len() - 2);
    }
    format!("{s}kHz")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MP3_320: &str = "Input #0, mp3, from 't.mp3':\n  Duration: 00:04:29.00, start: 0.025057, bitrate: 326 kb/s\n  Stream #0:0: Audio: mp3 (mp3float), 44100 Hz, stereo, fltp, 320 kb/s, start 0.025057\n";
    const FLAC_16: &str = "Input #0, flac, from 't.flac':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 900 kb/s\n    Stream #0:0: Audio: flac, 44100 Hz, stereo, s16, 900 kb/s\n";
    const FLAC_192_24: &str = "Input #0, flac, from 't.flac':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 5000 kb/s\n    Stream #0:0: Audio: flac, 192000 Hz, stereo, s32 (24 bit)\n";
    const M4A_AAC: &str = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 't.m4a':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 260 kb/s\n  Stream #0:0[0x1](und): Audio: aac (LC) (mp4a / 0x6134706D), 44100 Hz, stereo, fltp, 256 kb/s (default)\n";
    const DOLBY_MP4: &str = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 't.mp4':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 462 kb/s\n  Stream #0:0[0x1](und): Audio: eac3 (ec-3 / 0x332D6365), 44100 Hz, 5.1(side), fltp, 447 kb/s (default)\n";
    const OGG_VORBIS: &str = "Input #0, ogg, from 't.ogg':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 160 kb/s\n  Stream #0:0: Audio: vorbis, 44100 Hz, stereo, fltp, 160 kb/s\n";
    const ALAC: &str = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 't.m4a':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 900 kb/s\n  Stream #0:0[0x1](und): Audio: alac (alac / 0x63616C61), 44100 Hz, stereo, s16p, 900 kb/s (default)\n";

    #[test]
    fn parses_ffmpeg_probe_output() {
        let mp3 = parse_probe_text(MP3_320).unwrap();
        assert_eq!(mp3.container, "mp3");
        assert_eq!(mp3.codec, "mp3");
        assert_eq!(mp3.sample_rate, 44100);
        assert_eq!(mp3.channels, 2);
        assert_eq!(mp3.bit_rate, 320_000);
        assert!(mp3.is_strong_compatible());
        assert_eq!(mp3.compliant_ext(), Some("mp3"));

        let flac = parse_probe_text(FLAC_16).unwrap();
        assert_eq!(flac.codec, "flac");
        assert_eq!(flac.bits_per_sample, 16);
        assert_eq!(flac.compliant_ext(), Some("flac"));

        let hi = parse_probe_text(FLAC_192_24).unwrap();
        assert_eq!((hi.sample_rate, hi.bits_per_sample), (192000, 24));
        assert!(!hi.is_strong_compatible());
        assert_eq!(hi.target_format(), TargetFormat::Flac);

        let m4a = parse_probe_text(M4A_AAC).unwrap();
        assert_eq!(m4a.codec, "aac");
        assert_eq!(m4a.profile, "LC");
        assert_eq!(m4a.compliant_ext(), Some("m4a"));

        let dolby = parse_probe_text(DOLBY_MP4).unwrap();
        assert_eq!(dolby.codec, "eac3");
        assert_eq!(dolby.channels, 6);
        assert!(!dolby.is_strong_compatible());
        assert_eq!(dolby.target_format(), TargetFormat::Mp3);

        let ogg = parse_probe_text(OGG_VORBIS).unwrap();
        assert_eq!(ogg.codec, "vorbis");
        assert_eq!(ogg.compliant_ext(), None);
        assert_eq!(ogg.target_format(), TargetFormat::Mp3);

        let alac = parse_probe_text(ALAC).unwrap();
        assert_eq!(alac.codec, "alac");
        assert_eq!(alac.compliant_ext(), None);
        assert_eq!(alac.target_format(), TargetFormat::Flac);
    }

    #[test]
    fn rejects_non_standard_mp3_and_flac() {
        let mut low_rate = parse_probe_text(MP3_320).unwrap();
        low_rate.sample_rate = 22050;
        assert!(!low_rate.is_strong_compatible());

        let mut aac_he = parse_probe_text(M4A_AAC).unwrap();
        aac_he.profile = "HE-AAC".into();
        assert!(!aac_he.is_strong_compatible());

        let mut flac32 = parse_probe_text(FLAC_16).unwrap();
        flac32.bits_per_sample = 32;
        assert!(!flac32.is_strong_compatible());

        let mut flac96 = parse_probe_text(FLAC_16).unwrap();
        flac96.sample_rate = 96000;
        flac96.bits_per_sample = 24;
        assert!(!flac96.is_strong_compatible());
        let args = TargetFormat::Flac.ffmpeg_args(&flac96);
        let joined = args.iter().map(|a| a.to_string_lossy().to_string()).collect::<Vec<_>>().join(" ");
        assert!(joined.contains("-ar 48000"), "{joined}");
        assert!(joined.contains("-bits_per_raw_sample 24"), "{joined}");
    }

    fn make_tone(ffmpeg: &Path, dir: &Path, name: &str, args: &[&str]) -> PathBuf {
        let out = dir.join(name);
        let mut a: Vec<OsString> = vec!["-y".into(), "-hide_banner".into(), "-nostdin".into(), "-loglevel".into(), "error".into(), "-f".into(), "lavfi".into(), "-i".into(), "sine=frequency=440:duration=0.5".into()];
        a.extend(args.iter().map(OsString::from));
        a.push(out.as_os_str().to_os_string());
        let r = run_ffmpeg(ffmpeg, &a).unwrap();
        assert!(r.status.success(), "ffmpeg tone gen failed: {}", String::from_utf8_lossy(&r.stderr));
        out
    }

    #[test]
    fn transcodes_and_verifies_with_ffmpeg() {
        let Ok(ffmpeg) = ffmpeg_path() else {
            eprintln!("ffmpeg not available, skipping integration test");
            return;
        };
        let dir = std::env::temp_dir().join(format!("musichub-media-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Standard MP3 320 / 44.1 kHz / stereo passes as-is.
        let mp3 = make_tone(&ffmpeg, &dir, "ok.mp3", &["-c:a", "libmp3lame", "-b:a", "320k", "-ar", "44100", "-ac", "2"]);
        let info = verify_standard_output(&ffmpeg, &mp3, "mp3").expect("standard mp3 should verify");
        assert_eq!((info.codec.as_str(), info.sample_rate, info.channels), ("mp3", 44100, 2));

        // 192 kHz / 24-bit FLAC is non-compliant → transcode to 48 kHz / 24-bit FLAC.
        let hi = make_tone(&ffmpeg, &dir, "hi.flac", &["-c:a", "flac", "-ar", "192000", "-ac", "2", "-sample_fmt", "s32", "-bits_per_raw_sample", "24"]);
        let hi_info = probe(&ffmpeg, &hi).unwrap();
        assert!(!hi_info.is_strong_compatible());
        let flac_out = dir.join("std.flac");
        transcode_standard(&ffmpeg, &hi, &flac_out, &hi_info).unwrap();
        let fi = verify_standard_output(&ffmpeg, &flac_out, "flac").unwrap();
        assert_eq!((fi.sample_rate, fi.bits_per_sample, fi.channels), (48000, 24, 2));

        // 5.1 Dolby (E-AC-3 in MP4) is non-compliant → MP3 320 kbps CBR 44.1 kHz stereo.
        let dolby = make_tone(&ffmpeg, &dir, "dolby.mp4", &["-c:a", "eac3", "-ac", "6", "-ar", "44100"]);
        let d_info = probe(&ffmpeg, &dolby).unwrap();
        assert!(!d_info.is_strong_compatible());
        let mp3_out = dir.join("std.mp3");
        transcode_standard(&ffmpeg, &dolby, &mp3_out, &d_info).unwrap();
        let mi = verify_standard_output(&ffmpeg, &mp3_out, "mp3").unwrap();
        assert_eq!((mi.codec.as_str(), mi.sample_rate, mi.channels), ("mp3", 44100, 2));
        assert!(mi.bit_rate >= 300_000 && mi.bit_rate <= 321_000, "bitrate {}", mi.bit_rate);

        // 16-bit FLAC stays 16-bit when resampled.
        let f16 = make_tone(&ffmpeg, &dir, "f16.flac", &["-c:a", "flac", "-ar", "96000", "-ac", "1", "-sample_fmt", "s16"]);
        let f16_info = probe(&ffmpeg, &f16).unwrap();
        assert!(!f16_info.is_strong_compatible());
        let f16_out = dir.join("std16.flac");
        transcode_standard(&ffmpeg, &f16, &f16_out, &f16_info).unwrap();
        let fi16 = verify_standard_output(&ffmpeg, &f16_out, "flac").unwrap();
        assert_eq!((fi16.sample_rate, fi16.bits_per_sample, fi16.channels), (48000, 16, 2));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
