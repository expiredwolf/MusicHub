use std::path::Path;

use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::tag::{ItemKey, Tag, TagType};

pub const COVER_MAX_SIDE: u32 = 500;
/// Upper bound used when the high-quality cover option is enabled (the normal
/// 500×500 limit is lifted; the highest available cover is only cropped square).
pub const HQ_COVER_MAX_SIDE: u32 = 4096;
pub const DEFAULT_TITLE: &str = "未知歌曲";
pub const DEFAULT_ARTIST: &str = "未知艺术家";
pub const DEFAULT_ALBUM: &str = "未知专辑";
/// Comment marker written into every NetEase-sourced download so the
/// Convert & Repair page can recover the song id without extra metadata.
pub const NETEASE_ID_COMMENT_PREFIX: &str = "MusicHub NetEase ID: ";
pub fn netease_id_comment(id: i64) -> String { format!("{NETEASE_ID_COMMENT_PREFIX}{id}") }

pub struct SongMeta {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: Option<u32>,
    pub track: Option<u32>,
    pub disc: Option<u32>,
}

fn is_vorbis(ext: &str) -> bool {
    matches!(ext, "flac" | "ogg" | "opus")
}

/// Characters that are illegal in metadata / lyrics / tag values:
/// C0 controls (except `\n`), DEL, C1 controls, zero-width / directional
/// formatting characters, BOM, U+FFFD and Unicode noncharacters.
pub fn is_illegal_char(c: char) -> bool {
    let u = c as u32;
    (u < 0x20 && c != '\n')
        || u == 0x7F
        || (0x80..=0x9F).contains(&u)
        || matches!(u, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0xFEFF | 0xFFFD)
        || (0xFDD0..=0xFDEF).contains(&u)
        || (u & 0xFFFE) == 0xFFFE
}

pub fn has_illegal_chars(s: &str) -> bool {
    s.chars().any(is_illegal_char)
}

/// Sanitise a single-line metadata value: tabs / newlines / line separators
/// become a single space, illegal characters are removed and whitespace is
/// normalised.
pub fn sanitize_meta_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pending_space = false;
    for c in input.chars() {
        let is_break = c == '\n' || c == '\r' || c == '\t' || c == '\u{2028}' || c == '\u{2029}';
        if is_break || c == ' ' {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if is_illegal_char(c) {
            continue;
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(c);
    }
    out.trim().to_string()
}

fn non_empty(value: String, fallback: &str) -> String {
    if value.trim().is_empty() { fallback.to_string() } else { value }
}

/// Ensure a cover image is a square JPEG with side length ≤ `max_size`
/// (the download standard is JPEG 500×500 or smaller).
///
/// A JPEG that is already square and ≤ `max_size` passes through unchanged.
/// Any other image (PNG/WebP/GIF, non-square, or larger than `max_size`) is
/// center-cropped to a square, downscaled when needed (never upscaled) and
/// re-encoded as JPEG.
pub fn ensure_cover_jpeg(bytes: &[u8], max_size: u32, quality: u8) -> Result<Vec<u8>, String> {
    if bytes.is_empty() {
        return Err("封面内容为空".into());
    }
    let max_size = max_size.max(1);
    if bytes.starts_with(&[0xFF, 0xD8]) {
        if let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() {
            if reader.format() == Some(image::ImageFormat::Jpeg) {
                if let Ok((w, h)) = reader.into_dimensions() {
                    if w == h && w >= 1 && w <= max_size {
                        return Ok(bytes.to_vec());
                    }
                }
            }
        }
    }
    let img = image::load_from_memory(bytes).map_err(|e| format!("封面解码失败: {e}"))?;
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if w == 0 || h == 0 {
        return Err("封面尺寸无效".into());
    }
    let side = w.min(h);
    let ox = (w - side) / 2;
    let oy = (h - side) / 2;
    let mut square = image::RgbImage::new(side, side);
    for y in 0..side {
        for x in 0..side {
            let p = rgba.get_pixel(x + ox, y + oy);
            let a = p[3] as u32;
            // Transparent pixels are composited onto white before JPEG encoding
            // (JPEG has no alpha channel).
            let blend = |c: u8| -> u8 { ((c as u32 * a + 255 * (255 - a)) / 255) as u8 };
            square.put_pixel(x, y, image::Rgb([blend(p[0]), blend(p[1]), blend(p[2])]));
        }
    }
    let target = side.min(max_size);
    let resized = if target != side {
        image::imageops::resize(&square, target, target, image::imageops::FilterType::Lanczos3)
    } else {
        square
    };
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(40, 100));
    encoder.encode_image(&resized).map_err(|e| format!("封面转码失败: {e}"))?;
    Ok(out)
}

/// True when `bytes` is a square JPEG no larger than `max_size` × `max_size`.
pub fn is_valid_cover_jpeg(bytes: &[u8], max_size: u32) -> bool {
    if bytes.len() < 4 || !bytes.starts_with(&[0xFF, 0xD8]) {
        return false;
    }
    let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() else {
        return false;
    };
    if reader.format() != Some(image::ImageFormat::Jpeg) {
        return false;
    }
    match reader.into_dimensions() {
        Ok((w, h)) => w == h && w >= 1 && w <= max_size,
        Err(_) => false,
    }
}

fn primary_tag_type_for_ext(ext: &str) -> TagType {
    if is_vorbis(ext) {
        TagType::VorbisComments
    } else if matches!(ext, "m4a" | "mp4") {
        TagType::Mp4Ilst
    } else {
        TagType::Id3v2
    }
}

/// Standard tag-writing options: MP3 uses ID3v2.3 (UTF-16 text, the most widely
/// supported version on older players / car stereos) and every write removes
/// other stray tag types (ID3v1, APE, Lyrics3 …) to keep the file clean.
fn write_options_for(ext: &str) -> WriteOptions {
    let mut opts = WriteOptions::new().remove_others(true);
    if ext == "mp3" {
        opts = opts.use_id3v23(true);
    }
    opts
}

/// Remove every existing tag (including tags that came with the source file).
pub fn strip_all_tags(path: &Path) -> Result<(), String> {
    let tagged = lofty::read_from_path(path).map_err(|e| format!("读取音频失败: {e}"))?;
    let types: Vec<TagType> = tagged.tags().iter().map(|t| t.tag_type()).collect();
    drop(tagged);
    for tt in types {
        tt.remove_from_path(path, WriteOptions::default())
            .map_err(|e| format!("移除标签失败: {e}"))?;
    }
    Ok(())
}

pub fn write_metadata(
    path: &Path,
    meta: &SongMeta,
    cover: Option<&[u8]>,
    lyrics: Option<&str>,
) -> Result<(), String> {
    write_tags(path, meta, cover, lyrics, true)
}

/// Write standard tags to a processed audio file.
///
/// All existing tags are removed first and a fresh standard tag is created
/// (ID3v2.3 for MP3, Vorbis Comments for FLAC, iTunes ilst for M4A).  Metadata
/// text is sanitised (no control / illegal characters).  When `write_meta` is
/// false only embedded lyrics / cover / an explicit comment (such as the
/// mandatory NetEase song id) are written.
pub fn write_tags(
    path: &Path,
    meta: &SongMeta,
    cover: Option<&[u8]>,
    lyrics: Option<&str>,
    write_meta: bool,
) -> Result<(), String> {
    write_tags_ext(path, meta, cover, lyrics, write_meta, None)
}

/// Extended variant: `comment` overrides the default comment and is written
/// even when `write_meta` is false (used for the mandatory NetEase song id).
/// A non-empty `cover` is written independently of `write_meta`.
pub fn write_tags_ext(
    path: &Path,
    meta: &SongMeta,
    cover: Option<&[u8]>,
    lyrics: Option<&str>,
    write_meta: bool,
    comment: Option<&str>,
) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let opts = write_options_for(&ext);
    let lyrics_clean = lyrics
        .map(crate::lyrics::sanitize_lrc_text)
        .filter(|t| !t.trim().is_empty());
    let comment_clean = comment
        .map(sanitize_meta_text)
        .filter(|t| !t.is_empty());
    let cover_bytes = cover.filter(|b| is_valid_cover_jpeg(b, HQ_COVER_MAX_SIDE));

    // Start from a clean slate so no non-standard frames from the source survive.
    strip_all_tags(path)?;
    // Nothing to write → leave the file completely tag-free.
    if !write_meta && lyrics_clean.is_none() && comment_clean.is_none() && cover_bytes.is_none() {
        return Ok(());
    }
    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("读取音频失败: {e}"))?;
    tagged.insert_tag(Tag::new(primary_tag_type_for_ext(&ext)));
    let tag = tagged
        .primary_tag_mut()
        .ok_or_else(|| "无法创建音频标签".to_string())?;

    if write_meta {
        let title = non_empty(sanitize_meta_text(&meta.title), DEFAULT_TITLE);
        let artist = non_empty(sanitize_meta_text(&meta.artist), DEFAULT_ARTIST);
        let album = non_empty(sanitize_meta_text(&meta.album), DEFAULT_ALBUM);
        tag.set_title(title);
        tag.set_artist(artist.clone());
        tag.set_album(album);
        if let Some(year) = meta.year {
            if (1000..=9999).contains(&year) {
                // RecordingDate maps to ID3v2 TDRC → written as TYER in ID3v2.3,
                // and to DATE / ©day for Vorbis Comments / MP4.
                tag.insert_text(ItemKey::RecordingDate, year.to_string());
            }
        }
        if let Some(track) = meta.track {
            if track > 0 {
                tag.set_track(track);
            }
        }
        if let Some(disc) = meta.disc {
            if disc > 0 {
                tag.set_disk(disc);
            }
        }
        tag.insert_text(ItemKey::AlbumArtist, artist);
        let comment_text = comment_clean.unwrap_or_else(|| "Downloaded with MusicHub".to_string());
        tag.insert_text(ItemKey::Comment, comment_text);
    } else if let Some(c) = comment_clean {
        tag.insert_text(ItemKey::Comment, c);
    }
    if let Some(bytes) = cover_bytes {
        tag.remove_picture_type(PictureType::CoverFront);
        let pic = Picture::unchecked(bytes.to_vec())
            .pic_type(PictureType::CoverFront)
            .mime_type(MimeType::Jpeg)
            .description("Cover")
            .build();
        tag.push_picture(pic);
    }
    if let Some(text) = lyrics_clean {
        // Vorbis / MP4 use `Lyrics`; ID3v2 maps `UnsyncLyrics` to the standard USLT frame.
        tag.insert_text(ItemKey::Lyrics, text.clone());
        tag.insert_text(ItemKey::UnsyncLyrics, text);
    }

    tagged
        .save_to_path(path, opts)
        .map_err(|e| format!("写入标签失败: {e}"))
}

/// Extract the textual comment from a tag.  Besides the standard `COMMENT`
/// key, some writers (e.g. ffmpeg) store it as a user text frame such as
/// TXXX:comment; inspect all items whose key mentions "comment".
pub fn tag_comment_text(tag: &Tag) -> Option<String> {
    if let Some(c) = tag.get_string(ItemKey::Comment) {
        if !c.trim().is_empty() { return Some(c.trim().to_string()); }
    }
    for item in tag.items() {
        let key_dbg = format!("{:?}", item.key()).to_ascii_lowercase();
        if key_dbg.contains("comment") || key_dbg.contains("description") {
            if let Some(text) = item.value().text() {
                let s = text.to_string();
                if !s.trim().is_empty() { return Some(s.trim().to_string()); }
            }
        }
    }
    None
}

/// Re-read the finished file and verify that the tags/cover/lyrics meet the
/// download standards before the file is published.
pub fn verify_tags(
    path: &Path,
    expected_title: &str,
    expect_cover: bool,
    expect_lyrics: bool,
    cover_max_side: u32,
    expected_comment: Option<&str>,
) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let want_comment = expected_comment.map(sanitize_meta_text).filter(|s| !s.is_empty());
    // Nothing was expected to be written (metadata off + no lyrics/comment).
    let any_expected = !expected_title.is_empty() || expect_cover || expect_lyrics || want_comment.is_some();
    if !any_expected {
        return Ok(());
    }
    // MP3 must carry a standard ID3v2.3 tag (UTF-16) at the start of the file.
    if ext == "mp3" {
        use std::io::Read;
        let mut f = std::fs::File::open(path).map_err(|e| format!("无法读取输出文件: {e}"))?;
        let mut head = [0u8; 10];
        f.read_exact(&mut head).map_err(|_| "MP3 缺少 ID3v2 标签".to_string())?;
        if &head[0..3] != b"ID3" || head[3] != 3 {
            return Err(format!(
                "MP3 标签不是标准 ID3v2.3（header {:02X} {:02X} {:02X} v2.{}.{}）",
                head[0], head[1], head[2], head[3], head[4]
            ));
        }
    }
    let tagged = lofty::read_from_path(path).map_err(|e| format!("标签回读失败: {e}"))?;
    let tag = tagged.primary_tag().ok_or_else(|| "输出文件缺少标准标签".to_string())?;
    let expect_type = primary_tag_type_for_ext(&ext);
    if tag.tag_type() != expect_type {
        return Err(format!(
            "标签类型不符合标准（实际 {:?}，期望 {:?}）",
            tag.tag_type(),
            expect_type
        ));
    }
    for item in tag.items() {
        if let Some(text) = item.value().text() {
            if has_illegal_chars(text) {
                return Err(format!("标签包含非法字符（{:?}）", item.key()));
            }
        }
    }
    if !expected_title.is_empty() {
        let want = non_empty(sanitize_meta_text(expected_title), DEFAULT_TITLE);
        let got = tag.title().map(|c| c.to_string()).unwrap_or_default();
        if got != want {
            return Err(format!("标题标签校验失败（期望“{want}”，实际“{got}”）"));
        }
        if tag.artist().map(|c| c.to_string()).unwrap_or_default().trim().is_empty() {
            return Err("艺术家标签为空".into());
        }
        if tag.album().map(|c| c.to_string()).unwrap_or_default().trim().is_empty() {
            return Err("专辑标签为空".into());
        }
    }
    if let Some(want) = want_comment {
        let got = tag_comment_text(tag).unwrap_or_default();
        if got != want {
            return Err(format!("备注标签校验失败（期望“{want}”，实际“{got}”）"));
        }
    }
    if expect_cover {
        let pics = tag.pictures();
        let front = pics
            .iter()
            .find(|p| p.pic_type() == PictureType::CoverFront)
            .or_else(|| pics.first());
        let Some(pic) = front else {
            return Err("缺少内嵌封面".into());
        };
        if !matches!(pic.mime_type(), Some(MimeType::Jpeg)) {
            return Err("封面不是 JPEG 格式".into());
        }
        if !is_valid_cover_jpeg(pic.data(), cover_max_side.max(1)) {
            return Err(format!("封面不符合 JPEG 正方形且边长 ≤{} 的标准", cover_max_side.max(1)));
        }
    }
    if expect_lyrics {
        let lyr = tag
            .get_string(ItemKey::UnsyncLyrics)
            .or_else(|| tag.get_string(ItemKey::Lyrics))
            .unwrap_or("");
        if lyr.trim().is_empty() {
            return Err("内嵌歌词校验失败：未找到歌词".into());
        }
        if has_illegal_chars(lyr) {
            return Err("内嵌歌词包含非法字符".into());
        }
    }
    Ok(())
}

/// Read the textual comment of a file (all tags searched).
pub fn read_comment(path: &Path) -> Result<String, String> {
    let tagged = lofty::read_from_path(path).map_err(|e| format!("读取音频失败: {e}"))?;
    for tag in tagged.tags() {
        if let Some(c) = tag_comment_text(tag) {
            return Ok(c);
        }
    }
    Ok(String::new())
}

/// Extracted tags used when preserving metadata across format conversion.
pub struct ExtractedTags {
    pub meta: SongMeta,
    pub comment: Option<String>,
    pub cover: Option<Vec<u8>>,
    pub lyrics: Option<String>,
}

pub fn read_tags(path: &Path) -> Result<ExtractedTags, String> {
    let tagged = lofty::read_from_path(path).map_err(|e| format!("读取音频标签失败: {e}"))?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    let mut meta = SongMeta {
        title: String::new(), artist: String::new(), album: String::new(),
        year: None, track: None, disc: None,
    };
    let mut comment = None;
    let mut cover = None;
    let mut lyrics = None;
    if let Some(tag) = tag {
        meta.title = tag.title().map(|c| c.to_string()).unwrap_or_default();
        meta.artist = tag.artist().map(|c| c.to_string()).unwrap_or_default();
        meta.album = tag.album().map(|c| c.to_string()).unwrap_or_default();
        meta.year = tag.get_string(ItemKey::RecordingDate)
            .or_else(|| tag.get_string(ItemKey::Year))
            .and_then(|s| s.get(0..4))
            .and_then(|s| s.parse::<u32>().ok());
        meta.track = tag.track();
        meta.disc = tag.disk();
        comment = tag_comment_text(tag);
        lyrics = tag.get_string(ItemKey::UnsyncLyrics)
            .or_else(|| tag.get_string(ItemKey::Lyrics))
            .map(|s| s.to_string()).filter(|s| !s.trim().is_empty());
        let pics = tag.pictures();
        let pic = pics.iter().find(|p| p.pic_type() == PictureType::CoverFront).or_else(|| pics.first());
        if let Some(pic) = pic {
            cover = Some(pic.data().to_vec());
        }
    }
    Ok(ExtractedTags { meta, comment, cover, lyrics })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_is_converted_to_square_jpeg_at_most_500() {
        // Non-square PNG with alpha → square JPEG no larger than the short side.
        let mut png = Vec::new();
        let img = image::RgbaImage::from_fn(640, 360, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, 120, if x < 80 { 128 } else { 255 }])
        });
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let jpeg = ensure_cover_jpeg(&png, 500, 88).unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let (w, h) = image::ImageReader::new(std::io::Cursor::new(&jpeg))
            .with_guessed_format().unwrap().into_dimensions().unwrap();
        assert_eq!((w, h), (360, 360));
        assert!(is_valid_cover_jpeg(&jpeg, 500));

        // A small square JPEG (≤ 500) passes through unchanged (never upscaled).
        let mut small_jpg = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(300, 300, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 64])
        }))
        .write_to(&mut std::io::Cursor::new(&mut small_jpg), image::ImageFormat::Jpeg).unwrap();
        let same = ensure_cover_jpeg(&small_jpg, 500, 88).unwrap();
        assert_eq!(same, small_jpg);

        // Oversized JPEG is resized to 500×500.
        let big = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(800, 800, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 64])
        }));
        let mut big_jpg = Vec::new();
        big.write_to(&mut std::io::Cursor::new(&mut big_jpg), image::ImageFormat::Jpeg).unwrap();
        let converted = ensure_cover_jpeg(&big_jpg, 500, 88).unwrap();
        let (w2, h2) = image::ImageReader::new(std::io::Cursor::new(&converted))
            .with_guessed_format().unwrap().into_dimensions().unwrap();
        assert_eq!((w2, h2), (500, 500));
        assert!(converted.len() < big_jpg.len() + 200_000);
    }

    #[test]
    fn writes_and_verifies_standard_tags_for_all_formats() {
        let Ok(ffmpeg) = crate::media::ffmpeg_path() else {
            eprintln!("ffmpeg not available, skipping tag integration test");
            return;
        };
        let dir = std::env::temp_dir().join(format!("musichub-tag-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 800×600 PNG cover must become a square JPEG no larger than 500×500.
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(800, 600, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 80])
        }))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let cover = ensure_cover_jpeg(&png, COVER_MAX_SIDE, 88).unwrap();
        assert!(is_valid_cover_jpeg(&cover, COVER_MAX_SIDE));
        let lyrics = "[00:01.00]Hello\u{0001} World\n[00:02.00]你好\u{0000}\u{200B}世界";
        let cases: [(&str, &[&str]); 3] = [
            ("t.mp3", &["-c:a", "libmp3lame", "-b:a", "320k", "-ar", "44100", "-ac", "2"]),
            ("t.flac", &["-c:a", "flac", "-ar", "44100", "-ac", "2", "-sample_fmt", "s16"]),
            ("t.m4a", &["-c:a", "aac", "-b:a", "256k", "-ar", "44100", "-ac", "2"]),
        ];
        for (name, codec_args) in cases {
            let path = dir.join(name);
            let mut args: Vec<std::ffi::OsString> = vec![
                "-y".into(), "-hide_banner".into(), "-nostdin".into(), "-loglevel".into(), "error".into(),
                "-f".into(), "lavfi".into(), "-i".into(), "sine=frequency=440:duration=0.6".into(),
            ];
            args.extend(codec_args.iter().map(std::ffi::OsString::from));
            args.push(path.as_os_str().to_os_string());
            let st = std::process::Command::new(&ffmpeg).args(&args).status().unwrap();
            assert!(st.success(), "failed to generate {name}");
            let meta = SongMeta {
                title: "周杰伦\u{0000} 晴天\u{0007}".into(),
                artist: "周杰伦 / 方文山\u{200B}".into(),
                album: "叶惠美\u{FEFF}".into(),
                year: Some(2003), track: Some(3), disc: Some(1),
            };
            write_tags(&path, &meta, Some(&cover), Some(lyrics), true).unwrap();
            verify_tags(&path, &meta.title, true, true, COVER_MAX_SIDE, None).unwrap();
            {
                let tagged = lofty::read_from_path(&path).unwrap();
                let tag = tagged.primary_tag().unwrap();
                assert_eq!(tag.disk(), Some(1), "{name}: disc tag missing");
                let year_txt = tag
                    .get_string(ItemKey::RecordingDate)
                    .or_else(|| tag.get_string(ItemKey::Year))
                    .unwrap_or("");
                assert_eq!(year_txt, "2003", "{name}: year tag missing");
            }
            // Metadata disabled: all tags stripped, only sanitised lyrics remain.
            write_tags(&path, &meta, None, Some(lyrics), false).unwrap();
            verify_tags(&path, "", false, true, COVER_MAX_SIDE, None).unwrap();
            // Metadata and embedded lyrics both disabled → tag-free file is valid.
            write_tags(&path, &meta, None, None, false).unwrap();
            verify_tags(&path, "", false, false, COVER_MAX_SIDE, None).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn high_quality_cover_can_exceed_500_and_respects_verify_cap() {
        let dir = std::env::temp_dir().join(format!("musichub-hq-cover-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hq.mp3");
        let mut args: Vec<std::ffi::OsString> = vec![
            "-y".into(), "-hide_banner".into(), "-nostdin".into(), "-loglevel".into(), "error".into(),
            "-f".into(), "lavfi".into(), "-i".into(), "sine=frequency=440:duration=0.4".into(),
            "-c:a".into(), "libmp3lame".into(), "-b:a".into(), "128k".into(), "-ar".into(), "44100".into(), "-ac".into(), "2".into(),
        ];
        args.push(path.as_os_str().to_os_string());
        // Use ffmpeg if available; otherwise skip.
        let Ok(ffmpeg) = crate::media::ffmpeg_path() else { return; };
        let st = std::process::Command::new(&ffmpeg).args(&args).status().unwrap();
        assert!(st.success());
        let big = image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(1200, 1200, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
        }));
        let mut jpg = Vec::new();
        big.write_to(&mut std::io::Cursor::new(&mut jpg), image::ImageFormat::Jpeg).unwrap();
        let meta = SongMeta { title: "HQ".into(), artist: "A".into(), album: "B".into(), year: None, track: None, disc: None };
        write_tags(&path, &meta, Some(&jpg), None, true).unwrap();
        verify_tags(&path, "HQ", true, false, HQ_COVER_MAX_SIDE, None).unwrap();
        assert!(verify_tags(&path, "HQ", true, false, COVER_MAX_SIDE, None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_metadata_text() {
        assert_eq!(sanitize_meta_text("  Hello\u{0000}\u{0007}\u{FEFF}  World\r\nNext\tLine  "), "Hello World Next Line");
        assert_eq!(sanitize_meta_text("周杰伦\u{200B} / 方文山"), "周杰伦 / 方文山");
        assert_eq!(sanitize_meta_text("a\u{FFFF}b\u{FFFD}c"), "abc");
        assert!(!has_illegal_chars(&sanitize_meta_text("Title\u{0001} \u{202E}Name")));
        assert!(has_illegal_chars("bad\u{0001}"));
    }
}
