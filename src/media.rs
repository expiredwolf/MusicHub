//! FFmpeg integration: probe downloaded audio, normalise to compatibility-mode
//! output without lowering quality, and verify the finished file before it is
//! published.
//!
//! Compatibility-mode targets (standard tags are written later by `tagger`):
//!   * FLAC: any FLAC stream.  Already-FLAC files are kept untouched; other
//!           lossless sources are converted to FLAC preserving sample rate,
//!           bit depth and channel count.
//!   * MP3 : MPEG-1 Layer III, mono / stereo.  Already-compatible MP3 files
//!           keep their audio stream untouched; other MP3 / compressed sources
//!           are encoded as MPEG-1 Layer III at the source sample rate, channel
//!           count and nearest standard CBR bitrate (never forced to 320 kbps
//!           or 44.1 kHz).
//!   * M4A : AAC in MP4 / M4A — kept untouched.
//!
//! Other lossy sources (Vorbis, Opus, E-AC-3, DTS, …) that MPEG-1 Layer III
//! cannot represent without lowering quality (more than 2 channels, a sample
//! rate outside 32 / 44.1 / 48 kHz, or a bitrate above 320 kbps) are decoded to
//! lossless FLAC at the original sample rate and channel count instead.  Ogg
//! Vorbis streams with more than 8 channels (e.g. 7.1.4 spatial audio) cannot
//! fit in FLAC / MP3 / M4A; those keep their original Ogg Vorbis audio stream
//! untouched and only receive standard Vorbis Comments tags, so no channel is
//! dropped or downmixed.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

use regex::Regex;

const MP3_BITRATES_KBPS: [u64; 14] = [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const MPEG1_SAMPLE_RATES: [u32; 3] = [32_000, 44_100, 48_000];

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
    pub fn is_lossless_codec(&self) -> bool {
        matches!(
            self.codec.as_str(),
            "flac" | "alac" | "wavpack" | "ape" | "tta" | "tak" | "mlp" | "truehd"
        ) || self.codec.starts_with("pcm_")
    }

    /// Channel count after applying the user's channel preference.  "Stereo"
    /// keeps mono sources mono (≤ 2 channels); "Mono" always downmixes to 1.
    pub fn effective_channels(&self, limit: ChannelLimit) -> u32 {
        match limit {
            ChannelLimit::Original => self.channels,
            ChannelLimit::Mono => 1,
            ChannelLimit::Stereo => if self.channels == 1 { 1 } else { 2 },
        }
    }

    /// A container / codec combination that compatibility mode keeps as-is
    /// (the MP3 MPEG-1 Layer III header is verified separately on the file).
    pub fn compatible_ext_with(&self, limit: ChannelLimit) -> Option<&'static str> {
        let ext = match self.codec.as_str() {
            "mp3"
                if self.container == "mp3"
                    && MPEG1_SAMPLE_RATES.contains(&self.sample_rate)
                    && matches!(self.channels, 1 | 2) =>
            {
                "mp3"
            }
            "flac" if self.container == "flac" => "flac",
            "aac" if self.container.contains("mp4") => "m4a",
            // Beyond FLAC's 8-channel limit: keep the Ogg Vorbis stream untouched
            // (Vorbis Comments is one of the standard tag types) instead of downmixing.
            "vorbis" if self.container == "ogg" && self.channels > 8 => "ogg",
            _ => return None,
        };
        // Channel limit differs from the source → needs a downmix transcode.
        if self.effective_channels(limit) != self.channels {
            return None;
        }
        Some(ext)
    }

    pub fn compatible_ext(&self) -> Option<&'static str> {
        self.compatible_ext_with(ChannelLimit::Original)
    }

    pub fn is_compatible(&self) -> bool {
        self.compatible_ext().is_some()
    }

    /// True when a lossy source can be converted to MPEG-1 Layer III without
    /// lowering its bitrate, sample rate or channel count.
    fn can_use_mp3_target(&self, limit: ChannelLimit) -> bool {
        matches!(self.effective_channels(limit), 1 | 2)
            && MPEG1_SAMPLE_RATES.contains(&self.sample_rate)
            && self.bit_rate > 0
            && self.bit_rate <= 321_000
    }

    pub fn target_format_with(&self, limit: ChannelLimit) -> TargetFormat {
        if self.is_lossless_codec() {
            TargetFormat::Flac
        } else if self.codec == "mp3" {
            if matches!(self.effective_channels(limit), 1 | 2) {
                TargetFormat::Mp3
            } else {
                // Multi-channel MP3 cannot be represented by MPEG-1 Layer III;
                // keep every channel losslessly instead of downmixing.
                TargetFormat::Flac
            }
        } else if self.can_use_mp3_target(limit) {
            TargetFormat::Mp3
        } else {
            TargetFormat::Flac
        }
    }

    pub fn target_format(&self) -> TargetFormat {
        self.target_format_with(ChannelLimit::Original)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelLimit {
    Original,
    Stereo,
    Mono,
}

impl ChannelLimit {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "stereo" => ChannelLimit::Stereo,
            "mono" => ChannelLimit::Mono,
            _ => ChannelLimit::Original,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetFormat {
    Mp3,
    Flac,
}

/// Nearest standard MPEG-1 Layer III CBR bitrate (kbps) for a source bitrate.
pub fn mp3_bitrate_kbps_from_rate(bit_rate: u64) -> u32 {
    if bit_rate == 0 {
        return 192;
    }
    let kbps = ((bit_rate + 500) / 1000) as i64;
    MP3_BITRATES_KBPS
        .iter()
        .min_by_key(|b| ((**b as i64) - kbps).abs())
        .copied()
        .unwrap_or(192) as u32
}

/// MPEG-1 Layer III sample rate: keep 32 / 44.1 / 48 kHz untouched, otherwise
/// map to the nearest MPEG-1 rate (48 kHz above, 32 kHz below).
pub fn mp3_target_sample_rate(sample_rate: u32) -> u32 {
    match sample_rate {
        32_000 | 44_100 | 48_000 => sample_rate,
        0 => 44_100,
        sr if sr > 48_000 => 48_000,
        _ => 32_000,
    }
}

/// Target FLAC bit depth: keep 16-bit sources at 16-bit and everything else
/// (24-bit, 32-bit, lossy decoded float) at 24-bit (the FLAC encoder maximum).
pub fn flac_target_bits(info: &AudioInfo) -> u32 {
    if info.is_lossless_codec() && info.bits_per_sample == 16 {
        16
    } else {
        24
    }
}

fn mp3_channels(info: &AudioInfo, limit: ChannelLimit) -> u32 {
    if info.effective_channels(limit) == 1 { 1 } else { 2 }
}

fn flac_channels(info: &AudioInfo, limit: ChannelLimit) -> u32 {
    match info.effective_channels(limit) {
        0 => 2,
        n => n,
    }
}

impl TargetFormat {
    pub fn ext(self) -> &'static str {
        match self {
            TargetFormat::Mp3 => "mp3",
            TargetFormat::Flac => "flac",
        }
    }

    pub fn ffmpeg_args(self, info: &AudioInfo, limit: ChannelLimit) -> Vec<OsString> {
        match self {
            TargetFormat::Mp3 => {
                let sr = mp3_target_sample_rate(info.sample_rate);
                let kbps = mp3_bitrate_kbps_from_rate(info.bit_rate);
                let ch = mp3_channels(info, limit);
                [
                    "-c:a".to_string(),
                    "libmp3lame".to_string(),
                    "-b:a".to_string(),
                    format!("{kbps}k"),
                    "-ar".to_string(),
                    sr.to_string(),
                    "-ac".to_string(),
                    ch.to_string(),
                    "-id3v2_version".to_string(),
                    "3".to_string(),
                    "-write_xing".to_string(),
                    "1".to_string(),
                    "-write_id3v1".to_string(),
                    "0".to_string(),
                    "-f".to_string(),
                    "mp3".to_string(),
                ]
                .iter()
                .map(OsString::from)
                .collect()
            }
            TargetFormat::Flac => {
                let bits = flac_target_bits(info);
                // No -ar: preserve the source sample rate.  Channel layout is
                // preserved unless the user chose a channel limit (stereo/mono).
                let mut args: Vec<OsString> = [
                    "-c:a", "flac", "-compression_level", "5",
                ]
                .iter()
                .map(OsString::from)
                .collect();
                if limit != ChannelLimit::Original {
                    args.push(OsString::from("-ac"));
                    args.push(OsString::from(flac_channels(info, limit).to_string()));
                }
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
            // Channel layouts such as "5.1", "7.1.4", "5.1.2" → sum each component.
            if main.contains('.') && main.chars().all(|c| c.is_ascii_digit() || c == '.') {
                let parts: Option<Vec<u32>> = main.split('.').map(|p| p.parse::<u32>().ok()).collect();
                if let Some(parts) = parts {
                    if parts.len() >= 2 {
                        return parts.into_iter().fold(0u32, |a, b| a.saturating_add(b));
                    }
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

/// True when the file starts with (after an optional ID3v2 tag) a valid
/// MPEG-1 Layer III frame header.  Two consecutive matching frames are
/// required to avoid false sync matches.
pub fn mp3_is_mpeg1_layer3(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 10];
    let head_len = f.read(&mut head).unwrap_or(0);
    let mut offset = 0u64;
    if head_len >= 10 && &head[0..3] == b"ID3" {
        let size = ((head[6] as u64 & 0x7F) << 21)
            | ((head[7] as u64 & 0x7F) << 14)
            | ((head[8] as u64 & 0x7F) << 7)
            | (head[9] as u64 & 0x7F);
        offset = 10 + size + if head[5] & 0x10 != 0 { 10 } else { 0 };
    }
    // A tagged MP3 may carry a large cover image + lyrics, so seek past the
    // whole ID3v2 tag instead of assuming it fits in a fixed-size buffer.
    if f.seek(SeekFrom::Start(offset)).is_err() {
        return false;
    }
    let mut buf = vec![0u8; 32 * 1024];
    let Ok(n) = f.read(&mut buf) else {
        return false;
    };
    buf.truncate(n);
    let scan_limit = 8192.min(buf.len());
    let mut i = 0usize;
    while i + 4 <= scan_limit {
        if let Some(frame_len) = mpeg1_layer3_frame_len(&buf[i..]) {
            let next = i + frame_len;
            if next + 4 <= buf.len() && mpeg1_layer3_frame_len(&buf[next..]).is_some() {
                // Two consecutive MPEG-1 Layer III frames: not a false sync match.
                return true;
            }
        }
        i += 1;
    }
    false
}

fn mpeg1_layer3_frame_len(b: &[u8]) -> Option<usize> {
    if b.len() < 4 || b[0] != 0xFF || (b[1] & 0xE0) != 0xE0 {
        return None;
    }
    let version = (b[1] >> 3) & 0x03;
    let layer = (b[1] >> 1) & 0x03;
    let bitrate_idx = ((b[2] >> 4) & 0x0F) as usize;
    let sr_idx = ((b[2] >> 2) & 0x03) as usize;
    let padding = ((b[2] >> 1) & 0x01) as usize;
    // MPEG-1 (version 11), Layer III (layer 01), valid bitrate / sample rate.
    if version != 0b11 || layer != 0b01 || bitrate_idx == 0 || bitrate_idx >= MP3_BITRATES_KBPS.len() + 1 || sr_idx >= 3 {
        return None;
    }
    let table: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    let bitrate = table[bitrate_idx];
    let sample_rate = [44_100u32, 48_000, 32_000][sr_idx];
    let len = (144 * bitrate as usize * 1000 / sample_rate as usize) + padding;
    if len >= 24 { Some(len) } else { None }
}

/// Transcode a source into the compatibility-mode target format, preserving
/// quality parameters (and applying an optional channel limit), and verify the
/// transcoded output before returning.
pub fn transcode_standard(ffmpeg: &Path, src: &Path, dst: &Path, info: &AudioInfo, limit: ChannelLimit) -> Result<(), String> {
    let target = info.target_format_with(limit);
    let mut args: Vec<OsString> = Vec::new();
    for a in ["-y", "-hide_banner", "-nostdin", "-loglevel", "error", "-i"] {
        args.push(a.into());
    }
    args.push(src.as_os_str().to_os_string());
    for a in ["-vn", "-sn", "-dn", "-map", "0:a:0", "-map_metadata", "-1", "-map_chapters", "-1"] {
        args.push(a.into());
    }
    args.extend(target.ffmpeg_args(info, limit));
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
    if out_info.compatible_ext() != Some(target.ext()) {
        return Err(format!(
            "音频转码校验失败: 输出格式不符合兼容标准（{} / {} Hz / {} 声道）",
            out_info.codec, out_info.sample_rate, out_info.channels
        ));
    }
    match target {
        TargetFormat::Mp3 => {
            if !mp3_is_mpeg1_layer3(dst) {
                return Err("音频转码校验失败: 输出 MP3 不是标准 MPEG-1 Layer III".into());
            }
            let want_sr = mp3_target_sample_rate(info.sample_rate);
            let want_ch = mp3_channels(info, limit);
            let want_kbps = mp3_bitrate_kbps_from_rate(info.bit_rate);
            if out_info.sample_rate != want_sr || out_info.channels != want_ch {
                return Err(format!(
                    "音频转码校验失败: MP3 未保持源参数（期望 {} Hz / {} 声道，实际 {} Hz / {} 声道）",
                    want_sr, want_ch, out_info.sample_rate, out_info.channels
                ));
            }
            let got_kbps = mp3_bitrate_kbps_from_rate(out_info.bit_rate);
            if got_kbps != want_kbps {
                return Err(format!(
                    "音频转码校验失败: MP3 码率与源不一致（期望 {} kbps，实际约 {} kbps）",
                    want_kbps, got_kbps
                ));
            }
        }
        TargetFormat::Flac => {
            let want_bits = flac_target_bits(info);
            let want_ch = if limit == ChannelLimit::Original { info.channels } else { flac_channels(info, limit) };
            if out_info.sample_rate != info.sample_rate
                || out_info.channels != want_ch
                || out_info.bits_per_sample != want_bits
            {
                return Err(format!(
                    "音频转码校验失败: FLAC 未保持源质量参数（源 {} Hz / {} 声道 / {} bit，实际 {} Hz / {} 声道 / {} bit）",
                    info.sample_rate, want_ch, want_bits,
                    out_info.sample_rate, out_info.channels, out_info.bits_per_sample
                ));
            }
        }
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

/// Verify that a finished file is in a compatibility-mode format and decodes cleanly.
pub fn verify_standard_output(ffmpeg: &Path, path: &Path, expected_ext: &str) -> Result<AudioInfo, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("输出文件不可读: {e}"))?;
    if meta.len() == 0 {
        return Err("输出文件为空".into());
    }
    let info = probe(ffmpeg, path)?;
    if info.duration_secs <= 0.0 {
        return Err("输出音频时长无效".into());
    }
    let ext = info.compatible_ext().ok_or_else(|| {
        format!(
            "输出音频不符合兼容格式标准（{} / {} / {} Hz / {} 声道 / {} bit）",
            info.container, info.codec, info.sample_rate, info.channels, info.bits_per_sample
        )
    })?;
    if ext != expected_ext {
        return Err(format!("输出音频格式与扩展名不一致（期望 .{expected_ext}，实际 .{ext}）"));
    }
    if ext == "mp3" && !mp3_is_mpeg1_layer3(path) {
        return Err("输出 MP3 不是标准 MPEG-1 Layer III 格式".into());
    }
    decode_check(ffmpeg, path)?;
    Ok(info)
}

// ==================== Convert & Repair transcoding ====================

#[derive(Debug, Clone)]
pub struct ConvertSpec {
    /// "auto" | "mp3" | "flac" | "m4a" | "ogg" | "wav"
    pub format: String,
    /// None = keep source sample rate.
    pub sample_rate: Option<u32>,
    /// None = keep/derive from source bitrate (lossy targets only).
    pub bitrate_kbps: Option<u32>,
    pub channels: ChannelLimit,
}

/// Resolve the concrete output format. "auto" picks a compatible target that
/// never exceeds the source quality (lossless -> FLAC, otherwise MP3 when the
/// source fits MPEG-1 Layer III, else FLAC).
pub fn resolve_convert_format(format: &str, info: &AudioInfo) -> Result<&'static str, String> {
    match format {
        "mp3" => Ok("mp3"),
        "flac" => Ok("flac"),
        "m4a" => Ok("m4a"),
        "ogg" => Ok("ogg"),
        "wav" => Ok("wav"),
        "auto" | "" => {
            if info.is_lossless_codec() {
                Ok("flac")
            } else if info.codec == "mp3" && matches!(info.channels, 1 | 2) {
                Ok("mp3")
            } else if info.can_use_mp3_target(ChannelLimit::Original) && matches!(info.channels, 1 | 2) {
                Ok("mp3")
            } else {
                Ok("flac")
            }
        }
        other => Err(format!("不支持的输出格式：{other}")),
    }
}

/// Convert `src` into the requested format/parameters and verify the result.
/// Explicit lossless output is rejected for lossy sources; sample rate and
/// bitrate may never exceed the source.
pub fn convert_audio(ffmpeg: &Path, src: &Path, dst: &Path, info: &AudioInfo, spec: &ConvertSpec) -> Result<AudioInfo, String> {
    let explicit_format = !matches!(spec.format.as_str(), "auto" | "");
    let format = resolve_convert_format(&spec.format, info)?;
    if explicit_format && matches!(format, "flac" | "wav") && !info.is_lossless_codec() {
        return Err("不能将低于无损质量的音频转为无损格式".into());
    }
    if let Some(sr) = spec.sample_rate {
        if sr == 0 { return Err("采样率无效".into()); }
        if info.sample_rate > 0 && sr > info.sample_rate {
            return Err(format!("采样率不能高于源音频（源 {} Hz）", info.sample_rate));
        }
        if format == "mp3" && !matches!(sr, 32_000 | 44_100 | 48_000) {
            return Err("MP3 仅支持 32000 / 44100 / 48000 Hz 采样率".into());
        }
    }
    let target_sr = match format {
        "mp3" => spec.sample_rate.unwrap_or_else(|| mp3_target_sample_rate(info.sample_rate)),
        _ => spec.sample_rate.unwrap_or(info.sample_rate),
    };
    if let Some(br) = spec.bitrate_kbps {
        if br < 32 || br > 320 { return Err("码率需在 32–320 kbps 之间".into()); }
        if matches!(format, "mp3" | "m4a" | "ogg") {
            if info.bit_rate > 0 && (br as u64) * 1000 > info.bit_rate {
                return Err(format!("码率不能高于源音频（源约 {} kbps）", (info.bit_rate + 500) / 1000));
            }
            if format == "mp3" && !MP3_BITRATES_KBPS.contains(&(br as u64)) {
                return Err("MP3 码率需为标准 CBR 档位".into());
            }
        }
    }
    let eff_ch = info.effective_channels(spec.channels);
    let target_ch = match format {
        "mp3" | "m4a" => eff_ch.clamp(1, 2),
        "flac" | "ogg" | "wav" => match eff_ch { 0 => info.channels.max(1), n => n },
        _ => 2,
    };
    let bitrate = spec.bitrate_kbps.unwrap_or_else(|| {
        if info.bit_rate > 0 && !info.is_lossless_codec() {
            mp3_bitrate_kbps_from_rate(info.bit_rate).clamp(64, 320)
        } else {
            320
        }
    });

    let mut args: Vec<OsString> = Vec::new();
    for a in ["-y", "-hide_banner", "-nostdin", "-loglevel", "error", "-i"] {
        args.push(a.into());
    }
    args.push(src.as_os_str().to_os_string());
    for a in ["-vn", "-sn", "-dn", "-map", "0:a:0", "-map_metadata", "-1", "-map_chapters", "-1"] {
        args.push(a.into());
    }
    if target_sr > 0 {
        args.push("-ar".into()); args.push(target_sr.to_string().into());
    }
    if target_ch > 0 {
        args.push("-ac".into()); args.push(target_ch.to_string().into());
    }
    match format {
        "mp3" => {
            for a in ["-c:a", "libmp3lame", "-b:a", &format!("{bitrate}k"), "-id3v2_version", "3", "-write_xing", "1", "-write_id3v1", "0", "-f", "mp3"] {
                args.push(a.into());
            }
        }
        "flac" => {
            let bits = flac_target_bits(info);
            if bits <= 16 {
                for a in ["-c:a", "flac", "-compression_level", "5", "-sample_fmt", "s16", "-f", "flac"] { args.push(a.into()); }
            } else {
                for a in ["-c:a", "flac", "-compression_level", "5", "-sample_fmt", "s32", "-bits_per_raw_sample", "24", "-f", "flac"] { args.push(a.into()); }
            }
        }
        "m4a" => {
            for a in ["-c:a", "aac", "-b:a", &format!("{bitrate}k"), "-movflags", "+faststart", "-f", "ipod"] {
                args.push(a.into());
            }
        }
        "ogg" => {
            for a in ["-c:a", "libvorbis", "-b:a", &format!("{bitrate}k"), "-f", "ogg"] {
                args.push(a.into());
            }
        }
        "wav" => {
            let codec = if info.bits_per_sample > 16 { "pcm_s24le" } else { "pcm_s16le" };
            for a in ["-c:a", codec, "-f", "wav"] { args.push(a.into()); }
        }
        _ => return Err("不支持的输出格式".into()),
    }
    args.push(dst.as_os_str().to_os_string());
    let out = run_ffmpeg(ffmpeg, &args)?;
    if !out.status.success() {
        return Err(format!("转码失败: {}", last_error_line(&out.stderr)));
    }
    if std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0) == 0 {
        return Err("转码失败：未生成有效的输出文件".into());
    }
    let out_info = probe(ffmpeg, dst)?;
    if out_info.duration_secs <= 0.0 {
        return Err("输出校验失败：音频时长无效".into());
    }
    if target_sr > 0 && out_info.sample_rate != target_sr {
        return Err(format!("输出校验失败：采样率不符（期望 {} Hz，实际 {} Hz）", target_sr, out_info.sample_rate));
    }
    if target_ch > 0 && out_info.channels != target_ch {
        return Err(format!("输出校验失败：声道数不符（期望 {}，实际 {}）", target_ch, out_info.channels));
    }
    let ok = match format {
        "mp3" => out_info.codec == "mp3" && out_info.container == "mp3" && mp3_is_mpeg1_layer3(dst),
        "flac" => out_info.codec == "flac" && out_info.container == "flac",
        "m4a" => out_info.codec == "aac" && out_info.container.contains("mp4"),
        "ogg" => out_info.codec == "vorbis" && out_info.container == "ogg",
        "wav" => out_info.container.contains("wav") && out_info.codec.starts_with("pcm_"),
        _ => false,
    };
    if !ok {
        return Err(format!("输出校验失败：格式与请求不符（{} / {}）", out_info.container, out_info.codec));
    }
    decode_check(ffmpeg, dst)?;
    Ok(out_info)
}

/// Human readable label for a converted compatibility-mode output.
pub fn standard_label(info: &AudioInfo) -> String {
    match info.codec.as_str() {
        "mp3" => format!(
            "MP3 {} 16bit {} Mp3",
            mp3_bitrate_kbps_from_rate(info.bit_rate),
            format_khz(info.sample_rate)
        ),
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
    const MP3_128_48: &str = "Input #0, mp3, from 't.mp3':\n  Duration: 00:03:00.00, start: 0.025057, bitrate: 132 kb/s\n  Stream #0:0: Audio: mp3 (mp3float), 48000 Hz, stereo, fltp, 128 kb/s, start 0.025057\n";
    const MP3_22050: &str = "Input #0, mp3, from 't.mp3':\n  Duration: 00:03:00.00, start: 0.050113, bitrate: 73 kb/s\n  Stream #0:0: Audio: mp3 (mp3float), 22050 Hz, stereo, fltp, 64 kb/s\n";
    const FLAC_16: &str = "Input #0, flac, from 't.flac':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 900 kb/s\n    Stream #0:0: Audio: flac, 44100 Hz, stereo, s16, 900 kb/s\n";
    const FLAC_192_24: &str = "Input #0, flac, from 't.flac':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 5000 kb/s\n    Stream #0:0: Audio: flac, 192000 Hz, stereo, s32 (24 bit)\n";
    const M4A_AAC: &str = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 't.m4a':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 260 kb/s\n  Stream #0:0[0x1](und): Audio: aac (LC) (mp4a / 0x6134706D), 44100 Hz, stereo, fltp, 256 kb/s (default)\n";
    const DOLBY_MP4: &str = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 't.mp4':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 462 kb/s\n  Stream #0:0[0x1](und): Audio: eac3 (ec-3 / 0x332D6365), 44100 Hz, 5.1(side), fltp, 447 kb/s (default)\n";
    const OGG_VORBIS_160: &str = "Input #0, ogg, from 't.ogg':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 160 kb/s\n  Stream #0:0: Audio: vorbis, 44100 Hz, stereo, fltp, 160 kb/s\n";
    const OGG_VORBIS_51: &str = "Input #0, ogg, from 't.ogg':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 640 kb/s\n  Stream #0:0: Audio: vorbis, 48000 Hz, 5.1(side), fltp, 640 kb/s\n";
    const OGG_VORBIS_71_4: &str = "Input #0, ogg, from 't.ogg':\n  Duration: 00:04:29.75, start: 0.000000, bitrate: 1086 kb/s\n  Stream #0:0: Audio: vorbis, 44100 Hz, 7.1.4, fltp, 1320 kb/s\n";
    const ALAC: &str = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 't.m4a':\n  Duration: 00:03:00.00, start: 0.000000, bitrate: 900 kb/s\n  Stream #0:0[0x1](und): Audio: alac (alac / 0x63616C61), 44100 Hz, stereo, s16p, 900 kb/s (default)\n";

    fn args_string(target: TargetFormat, info: &AudioInfo) -> String {
        target
            .ffmpeg_args(info, ChannelLimit::Original)
            .iter()
            .map(|a| a.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn parses_ffmpeg_probe_output() {
        let mp3 = parse_probe_text(MP3_320).unwrap();
        assert_eq!(mp3.container, "mp3");
        assert_eq!(mp3.codec, "mp3");
        assert_eq!(mp3.sample_rate, 44100);
        assert_eq!(mp3.channels, 2);
        assert_eq!(mp3.bit_rate, 320_000);
        assert_eq!(mp3.compatible_ext(), Some("mp3"));
        assert_eq!(mp3.target_format(), TargetFormat::Mp3);

        let flac = parse_probe_text(FLAC_16).unwrap();
        assert_eq!(flac.codec, "flac");
        assert_eq!(flac.bits_per_sample, 16);
        assert_eq!(flac.compatible_ext(), Some("flac"));

        let hi = parse_probe_text(FLAC_192_24).unwrap();
        assert_eq!((hi.sample_rate, hi.bits_per_sample), (192000, 24));
        assert_eq!(hi.compatible_ext(), Some("flac"));
        assert_eq!(hi.target_format(), TargetFormat::Flac);

        let m4a = parse_probe_text(M4A_AAC).unwrap();
        assert_eq!(m4a.codec, "aac");
        assert_eq!(m4a.profile, "LC");
        assert_eq!(m4a.compatible_ext(), Some("m4a"));

        let dolby = parse_probe_text(DOLBY_MP4).unwrap();
        assert_eq!(dolby.codec, "eac3");
        assert_eq!(dolby.channels, 6);
        assert_eq!(dolby.compatible_ext(), None);
        assert_eq!(dolby.target_format(), TargetFormat::Flac);

        let ogg = parse_probe_text(OGG_VORBIS_160).unwrap();
        assert_eq!(ogg.codec, "vorbis");
        assert_eq!(ogg.channels, 2);
        assert_eq!(ogg.compatible_ext(), None);
        assert_eq!(ogg.target_format(), TargetFormat::Mp3);

        let spatial = parse_probe_text(OGG_VORBIS_71_4).unwrap();
        assert_eq!(spatial.channels, 12);
        assert_eq!(spatial.compatible_ext(), Some("ogg"));
        assert_eq!(spatial.target_format(), TargetFormat::Flac);
        let side = parse_probe_text(OGG_VORBIS_51).unwrap();
        assert_eq!(side.channels, 6);

        let alac = parse_probe_text(ALAC).unwrap();
        assert_eq!(alac.codec, "alac");
        assert_eq!(alac.compatible_ext(), None);
        assert_eq!(alac.target_format(), TargetFormat::Flac);
    }

    #[test]
    fn compatibility_mode_keeps_quality_parameters() {
        // High-resolution / multichannel FLAC is already compatible and never downgraded.
        let hi = parse_probe_text(FLAC_192_24).unwrap();
        assert_eq!(hi.compatible_ext(), Some("flac"));
        let mut f96 = parse_probe_text(FLAC_16).unwrap();
        f96.sample_rate = 96000;
        f96.channels = 1;
        assert_eq!(f96.compatible_ext(), Some("flac"));
        let mut f51 = parse_probe_text(FLAC_16).unwrap();
        f51.channels = 6;
        assert_eq!(f51.compatible_ext(), Some("flac"));

        // MP3 128 kbps / 48 kHz is compatible and must not be rewritten to 320 kbps / 44.1 kHz.
        let mp3_128 = parse_probe_text(MP3_128_48).unwrap();
        assert_eq!(mp3_128.compatible_ext(), Some("mp3"));
        assert_eq!(mp3_128.target_format(), TargetFormat::Mp3);

        // MPEG-2 Layer III (22050 Hz / 64 kbps): re-encode as MPEG-1 Layer III at the
        // nearest MPEG-1 sample rate while keeping the 64 kbps bitrate.
        let low = parse_probe_text(MP3_22050).unwrap();
        assert_eq!(low.compatible_ext(), None);
        assert_eq!(low.target_format(), TargetFormat::Mp3);
        let low_args = args_string(TargetFormat::Mp3, &low);
        assert!(low_args.contains("-b:a 64k"), "{low_args}");
        assert!(low_args.contains("-ar 32000"), "{low_args}");
        assert!(low_args.contains("-ac 2"), "{low_args}");
        assert!(!low_args.contains("320k"), "{low_args}");

        // OGG Vorbis 160 kbps / 44.1 kHz / stereo → MP3 160 kbps / 44.1 kHz / stereo.
        let ogg = parse_probe_text(OGG_VORBIS_160).unwrap();
        assert_eq!(ogg.target_format(), TargetFormat::Mp3);
        let ogg_args = args_string(TargetFormat::Mp3, &ogg);
        assert!(ogg_args.contains("-b:a 160k"), "{ogg_args}");
        assert!(ogg_args.contains("-ar 44100"), "{ogg_args}");
        assert!(ogg_args.contains("-ac 2"), "{ogg_args}");
        assert!(!ogg_args.contains("320k"), "{ogg_args}");

        // Mono 48 kHz / 96 kbps OGG stays mono at 48 kHz / 96 kbps.
        let mut ogg_mono = ogg.clone();
        ogg_mono.channels = 1;
        ogg_mono.sample_rate = 48000;
        ogg_mono.bit_rate = 96_000;
        let mono_args = args_string(TargetFormat::Mp3, &ogg_mono);
        assert!(mono_args.contains("-b:a 96k"), "{mono_args}");
        assert!(mono_args.contains("-ar 48000"), "{mono_args}");
        assert!(mono_args.contains("-ac 1"), "{mono_args}");

        // High-bitrate stereo OGG (640 kbps) cannot fit MP3 without downgrading → FLAC capture.
        let mut high_br = ogg.clone();
        high_br.bit_rate = 640_000;
        assert_eq!(high_br.target_format(), TargetFormat::Flac);

        // 5.1 640 kbps OGG → FLAC preserving 48 kHz, 6 channels, 24-bit.
        let multi = parse_probe_text(OGG_VORBIS_51).unwrap();
        assert_eq!(multi.channels, 6);
        assert_eq!(multi.target_format(), TargetFormat::Flac);
        let multi_args = args_string(TargetFormat::Flac, &multi);
        assert!(multi_args.contains("-c:a flac"), "{multi_args}");
        assert!(multi_args.contains("-sample_fmt s32"), "{multi_args}");
        assert!(multi_args.contains("-bits_per_raw_sample 24"), "{multi_args}");
        assert!(!multi_args.contains("-ar"), "{multi_args}");
        assert!(!multi_args.contains("-ac"), "{multi_args}");

        // 7.1.4 (12 channels) spatial OGG exceeds FLAC's 8-channel limit → keep the
        // original Ogg Vorbis audio stream untouched (no downmix) and only write tags.
        let spatial = parse_probe_text(OGG_VORBIS_71_4).unwrap();
        assert_eq!(spatial.channels, 12);
        assert_eq!(spatial.compatible_ext(), Some("ogg"));
        assert_eq!(spatial.bit_rate, 1_320_000);

        // 5.1 Dolby E-AC-3 → lossless FLAC capture (not MP3 320 stereo).
        let dolby = parse_probe_text(DOLBY_MP4).unwrap();
        assert_eq!(dolby.target_format(), TargetFormat::Flac);
        assert!(!args_string(TargetFormat::Flac, &dolby).contains("-ac"));

        // 16-bit lossless sources keep 16-bit; 24-bit keep 24-bit.
        let mut alac16 = parse_probe_text(ALAC).unwrap();
        assert_eq!(flac_target_bits(&alac16), 16);
        alac16.bits_per_sample = 24;
        assert_eq!(flac_target_bits(&alac16), 24);

        // AAC-LC (and HE-AAC) in MP4/M4A is already compatible.
        let mut aac = parse_probe_text(M4A_AAC).unwrap();
        assert_eq!(aac.compatible_ext(), Some("m4a"));
        aac.profile = "HE-AAC".into();
        assert_eq!(aac.compatible_ext(), Some("m4a"));

        assert_eq!(mp3_target_sample_rate(22050), 32000);
        assert_eq!(mp3_target_sample_rate(96000), 48000);
        assert_eq!(mp3_target_sample_rate(44100), 44100);
        assert_eq!(mp3_target_sample_rate(48000), 48000);
        assert_eq!(mp3_bitrate_kbps_from_rate(192_000), 192);
        assert_eq!(mp3_bitrate_kbps_from_rate(100_000), 96);
        assert_eq!(mp3_bitrate_kbps_from_rate(447_000), 320);
        assert_eq!(mp3_bitrate_kbps_from_rate(0), 192);
    }

    fn make_tone(ffmpeg: &Path, dir: &Path, name: &str, args: &[&str]) -> PathBuf {
        let out = dir.join(name);
        let mut a: Vec<OsString> = vec!["-y".into(), "-hide_banner".into(), "-nostdin".into(), "-loglevel".into(), "error".into(), "-f".into(), "lavfi".into(), "-i".into(), "sine=frequency=440:duration=0.6".into()];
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

        // Standard MP3 320 kbps / 44.1 kHz / stereo passes as-is (MPEG-1 Layer III).
        let mp3 = make_tone(&ffmpeg, &dir, "ok.mp3", &["-c:a", "libmp3lame", "-b:a", "320k", "-ar", "44100", "-ac", "2"]);
        let info = verify_standard_output(&ffmpeg, &mp3, "mp3").expect("standard mp3 should verify");
        assert_eq!((info.codec.as_str(), info.sample_rate, info.channels), ("mp3", 44100, 2));
        assert!(mp3_is_mpeg1_layer3(&mp3));

        // 24-bit / 192 kHz FLAC is already compatible: kept untouched, never resampled.
        let hi = make_tone(&ffmpeg, &dir, "hi.flac", &["-c:a", "flac", "-ar", "192000", "-ac", "2", "-sample_fmt", "s32", "-bits_per_raw_sample", "24"]);
        let hi_info = probe(&ffmpeg, &hi).unwrap();
        assert_eq!(hi_info.compatible_ext(), Some("flac"));
        let hi_out = verify_standard_output(&ffmpeg, &hi, "flac").unwrap();
        assert_eq!((hi_out.sample_rate, hi_out.bits_per_sample, hi_out.channels), (192000, 24, 2));

        // 16-bit / 96 kHz mono FLAC is also already compatible (kept 96 kHz / 16-bit / mono).
        let f16 = make_tone(&ffmpeg, &dir, "f16.flac", &["-c:a", "flac", "-ar", "96000", "-ac", "1", "-sample_fmt", "s16"]);
        let f16_info = probe(&ffmpeg, &f16).unwrap();
        assert_eq!(f16_info.compatible_ext(), Some("flac"));
        let fi16 = verify_standard_output(&ffmpeg, &f16, "flac").unwrap();
        assert_eq!((fi16.sample_rate, fi16.bits_per_sample, fi16.channels), (96000, 16, 1));

        // 24-bit / 96 kHz ALAC → FLAC preserving 96 kHz / 24-bit / stereo.
        let alac = make_tone(&ffmpeg, &dir, "alac96.m4a", &["-c:a", "alac", "-ar", "96000", "-ac", "2", "-sample_fmt", "s32p"]);
        let alac_info = probe(&ffmpeg, &alac).unwrap();
        assert_eq!(alac_info.compatible_ext(), None);
        assert_eq!(alac_info.target_format(), TargetFormat::Flac);
        let flac96 = dir.join("alac96.flac");
        transcode_standard(&ffmpeg, &alac, &flac96, &alac_info, ChannelLimit::Original).unwrap();
        let fi96 = verify_standard_output(&ffmpeg, &flac96, "flac").unwrap();
        assert_eq!((fi96.sample_rate, fi96.bits_per_sample, fi96.channels), (96000, 24, 2));

        // OGG Vorbis 192 kbps / 44.1 kHz / stereo → MP3 192 kbps / 44.1 kHz / stereo, MPEG-1 Layer III.
        let ogg = make_tone(&ffmpeg, &dir, "ogg192.ogg", &["-c:a", "libvorbis", "-b:a", "192k", "-ar", "44100", "-ac", "2"]);
        let o_info = probe(&ffmpeg, &ogg).unwrap();
        assert_eq!(o_info.compatible_ext(), None);
        assert_eq!(o_info.target_format(), TargetFormat::Mp3);
        let mp3_out = dir.join("ogg192.mp3");
        transcode_standard(&ffmpeg, &ogg, &mp3_out, &o_info, ChannelLimit::Original).unwrap();
        let mi = verify_standard_output(&ffmpeg, &mp3_out, "mp3").unwrap();
        assert_eq!((mi.codec.as_str(), mi.sample_rate, mi.channels), ("mp3", 44100, 2));
        assert!(mp3_is_mpeg1_layer3(&mp3_out));
        assert_eq!(mp3_bitrate_kbps_from_rate(mi.bit_rate), 192);

        // 5.1 (640 kbps) OGG → FLAC 5.1 / 48 kHz / 24-bit, no downmix / no MP3 downgrade.
        let ogg51 = make_tone(&ffmpeg, &dir, "ogg51.ogg", &["-c:a", "libvorbis", "-ac", "6", "-ar", "48000", "-strict", "-2"]);
        let m_info = probe(&ffmpeg, &ogg51).unwrap();
        assert_eq!(m_info.channels, 6);
        assert_eq!(m_info.target_format(), TargetFormat::Flac);
        // Lofty must be able to write standard Vorbis Comments to Ogg Vorbis too
        // (used for >8-channel spatial Ogg files that are kept untouched).
        let meta_ogg = crate::tagger::SongMeta {
            title: "MultiOgg".into(), artist: "MusicHub".into(), album: "Test".into(),
            year: Some(2026), track: Some(1), disc: Some(1),
        };
        crate::tagger::write_tags(&ogg51, &meta_ogg, None, None, true).unwrap();
        crate::tagger::verify_tags(&ogg51, "MultiOgg", false, false, crate::tagger::COVER_MAX_SIDE, None).unwrap();
        let flac51 = dir.join("multi51.flac");
        transcode_standard(&ffmpeg, &ogg51, &flac51, &m_info, ChannelLimit::Original).unwrap();
        let fi51 = verify_standard_output(&ffmpeg, &flac51, "flac").unwrap();
        assert_eq!((fi51.codec.as_str(), fi51.sample_rate, fi51.channels, fi51.bits_per_sample), ("flac", 48000, 6, 24));
        // Lofty must be able to tag a multichannel / hi-res FLAC.
        let meta = crate::tagger::SongMeta {
            title: "Multi".into(), artist: "MusicHub".into(), album: "Test".into(),
            year: Some(2026), track: Some(1), disc: Some(1),
        };
        crate::tagger::write_tags(&flac51, &meta, None, None, true).unwrap();
        crate::tagger::verify_tags(&flac51, "Multi", false, false, crate::tagger::COVER_MAX_SIDE, None).unwrap();

        // 5.1 Dolby (E-AC-3 in MP4, 448 kbps) → FLAC 5.1 / 48 kHz / 24-bit.
        let dolby = make_tone(&ffmpeg, &dir, "dolby.mp4", &["-c:a", "eac3", "-ac", "6", "-ar", "48000", "-b:a", "448k"]);
        let d_info = probe(&ffmpeg, &dolby).unwrap();
        assert_eq!(d_info.channels, 6);
        assert_eq!(d_info.compatible_ext(), None);
        assert_eq!(d_info.target_format(), TargetFormat::Flac);
        let flac_d = dir.join("dolby.flac");
        transcode_standard(&ffmpeg, &dolby, &flac_d, &d_info, ChannelLimit::Original).unwrap();
        let fd = verify_standard_output(&ffmpeg, &flac_d, "flac").unwrap();
        assert_eq!((fd.codec.as_str(), fd.sample_rate, fd.channels, fd.bits_per_sample), ("flac", 48000, 6, 24));

        // MPEG-2 Layer III 22050 Hz / 64 kbps MP3 → MPEG-1 Layer III 32000 Hz / 64 kbps.
        let low = make_tone(&ffmpeg, &dir, "low64.mp3", &["-c:a", "libmp3lame", "-b:a", "64k", "-ar", "22050", "-ac", "2"]);
        let l_info = probe(&ffmpeg, &low).unwrap();
        assert_eq!(l_info.sample_rate, 22050);
        assert_eq!(l_info.compatible_ext(), None);
        assert!(!mp3_is_mpeg1_layer3(&low));
        assert_eq!(l_info.target_format(), TargetFormat::Mp3);
        let low_out = dir.join("low64-mpeg1.mp3");
        transcode_standard(&ffmpeg, &low, &low_out, &l_info, ChannelLimit::Original).unwrap();
        let li = verify_standard_output(&ffmpeg, &low_out, "mp3").unwrap();
        assert!(mp3_is_mpeg1_layer3(&low_out));
        assert_eq!((li.sample_rate, li.channels), (32000, 2));
        assert_eq!(mp3_bitrate_kbps_from_rate(li.bit_rate), 64);

        // AAC-LC M4A 192 kbps / 44.1 kHz is already compatible and kept untouched.
        let aac = make_tone(&ffmpeg, &dir, "aac.m4a", &["-c:a", "aac", "-b:a", "192k", "-ar", "44100", "-ac", "2"]);
        let aa = probe(&ffmpeg, &aac).unwrap();
        assert_eq!(aa.compatible_ext(), Some("m4a"));
        let ai = verify_standard_output(&ffmpeg, &aac, "m4a").unwrap();
        assert_eq!((ai.codec.as_str(), ai.sample_rate, ai.channels), ("aac", 44100, 2));

        // Channel limit: 5.1 / 48 kHz / 24-bit FLAC downmixed to stereo and mono FLAC,
        // preserving sample rate and bit depth.
        let mut flac51_src = make_tone(&ffmpeg, &dir, "ch51.flac", &["-c:a", "flac", "-ar", "48000", "-ac", "6", "-sample_fmt", "s32", "-bits_per_raw_sample", "24"]);
        let c_info = probe(&ffmpeg, &flac51_src).unwrap();
        assert_eq!(c_info.channels, 6);
        assert_eq!(c_info.compatible_ext_with(ChannelLimit::Stereo), None);
        let stereo_out = dir.join("ch_stereo.flac");
        transcode_standard(&ffmpeg, &flac51_src, &stereo_out, &c_info, ChannelLimit::Stereo).unwrap();
        let si = verify_standard_output(&ffmpeg, &stereo_out, "flac").unwrap();
        assert_eq!((si.sample_rate, si.bits_per_sample, si.channels), (48000, 24, 2));
        let mono_out = dir.join("ch_mono.flac");
        transcode_standard(&ffmpeg, &flac51_src, &mono_out, &c_info, ChannelLimit::Mono).unwrap();
        let mi_ch = verify_standard_output(&ffmpeg, &mono_out, "flac").unwrap();
        assert_eq!((mi_ch.sample_rate, mi_ch.bits_per_sample, mi_ch.channels), (48000, 24, 1));
        // 2-channel FLAC needs no audio transcode when "stereo" is selected (mono stays mono).
        let stereo_src = make_tone(&ffmpeg, &dir, "ch2.flac", &["-c:a", "flac", "-ar", "44100", "-ac", "2", "-sample_fmt", "s16"]);
        let s_info = probe(&ffmpeg, &stereo_src).unwrap();
        assert_eq!(s_info.compatible_ext_with(ChannelLimit::Stereo), Some("flac"));
        assert_eq!(s_info.compatible_ext_with(ChannelLimit::Mono), None);
        // MP3 stereo → mono MPEG-1 Layer III, keeping 320 kbps / 44.1 kHz.
        let mono_mp3 = dir.join("mono320.mp3");
        transcode_standard(&ffmpeg, &mp3, &mono_mp3, &info, ChannelLimit::Mono).unwrap();
        let mm = verify_standard_output(&ffmpeg, &mono_mp3, "mp3").unwrap();
        assert_eq!((mm.sample_rate, mm.channels), (44100, 1));
        assert!(mp3_is_mpeg1_layer3(&mono_mp3));
        assert_eq!(mp3_bitrate_kbps_from_rate(mm.bit_rate), 320);
        // 12-channel spatial Ogg with a stereo limit → FLAC stereo, keeping sample rate.
        let spatial_info = parse_probe_text(OGG_VORBIS_71_4).unwrap();
        assert_eq!(spatial_info.compatible_ext_with(ChannelLimit::Stereo), None);
        assert_eq!(spatial_info.target_format_with(ChannelLimit::Stereo), TargetFormat::Flac);
        let sp_args = spatial_info.target_format_with(ChannelLimit::Stereo).ffmpeg_args(&spatial_info, ChannelLimit::Stereo);
        let sp_joined = sp_args.iter().map(|a| a.to_string_lossy().to_string()).collect::<Vec<_>>().join(" ");
        assert!(sp_joined.contains("-ac 2"), "{sp_joined}");
        assert!(!sp_joined.contains("-ar"), "{sp_joined}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
