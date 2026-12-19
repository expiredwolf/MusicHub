use std::path::Path;

use lofty::config::WriteOptions;
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::tag::{ItemKey, Tag, TagType};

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

/// Verify that a downloaded file is a readable audio container before it is
/// published as a finished download (and before metadata is written).
pub fn validate_audio(path: &Path) -> Result<(), String> {
    lofty::read_from_path(path)
        .map(|_| ())
        .map_err(|e| format!("音频文件校验失败: {e}"))
}

/// Ensure a cover image is a JPEG of exactly `size` × `size`.
///
/// Downloads cap embedded covers at 500×500 JPEG.  If the fetched image is a
/// different format (PNG/WebP/GIF), a different size, or non-square, decode it,
/// center-crop to a square, resize with Lanczos3 and re-encode as JPEG.
pub fn ensure_cover_jpeg(bytes: &[u8], size: u32, quality: u8) -> Result<Vec<u8>, String> {
    if bytes.is_empty() { return Err("封面内容为空".into()); }
    // Fast path: already a JPEG with the exact requested dimensions.
    if bytes.starts_with(&[0xFF, 0xD8]) {
        if let Ok(reader) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() {
            if let Ok((w, h)) = reader.into_dimensions() {
                if w == size && h == size { return Ok(bytes.to_vec()); }
            }
        }
    }
    let img = image::load_from_memory(bytes).map_err(|e| format!("封面解码失败: {e}"))?;
    let rgba = img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if w == 0 || h == 0 { return Err("封面尺寸无效".into()); }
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
    let resized = image::imageops::resize(&square, size, size, image::imageops::FilterType::Lanczos3);
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(40, 100));
    encoder.encode_image(&resized).map_err(|e| format!("封面转码失败: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cover_is_converted_to_exact_jpeg() {
        // Non-square PNG with alpha -> 500×500 JPEG.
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
        assert_eq!((w, h), (500, 500));

        // A 500×500 JPEG passes through unchanged.
        let same = ensure_cover_jpeg(&jpeg, 500, 88).unwrap();
        assert_eq!(same, jpeg);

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
    }
}

pub fn write_metadata(
    path: &Path,
    meta: &SongMeta,
    cover: Option<&[u8]>,
    lyrics: Option<&str>,
) -> Result<(), String> {
    write_tags(path, meta, cover, lyrics, true)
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

/// Write tags to a downloaded audio file.  When `write_meta` is false (the
/// user disabled "写入元数据与封面"), all existing tags and covers are stripped
/// first so the result contains no metadata; only embedded lyrics (if
/// requested) are written.
pub fn write_tags(
    path: &Path,
    meta: &SongMeta,
    cover: Option<&[u8]>,
    lyrics: Option<&str>,
    write_meta: bool,
) -> Result<(), String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    if !write_meta {
        strip_all_tags(path)?;
        let text = lyrics.unwrap_or("").trim();
        if text.is_empty() { return Ok(()); }
        let mut tagged = lofty::read_from_path(path).map_err(|e| format!("读取音频失败: {e}"))?;
        tagged.insert_tag(Tag::new(primary_tag_type_for_ext(&ext)));
        let tag = tagged
            .primary_tag_mut()
            .ok_or_else(|| "无法创建音频标签".to_string())?;
        tag.insert_text(ItemKey::Lyrics, text.to_string());
        tag.insert_text(ItemKey::UnsyncLyrics, text.to_string());
        return tagged
            .save_to_path(path, WriteOptions::default())
            .map_err(|e| format!("写入标签失败: {e}"));
    }

    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("读取音频失败: {e}"))?;
    if tagged.primary_tag().is_none() {
        tagged.insert_tag(Tag::new(primary_tag_type_for_ext(&ext)));
    }
    let tag = tagged
        .primary_tag_mut()
        .ok_or_else(|| "无法创建音频标签".to_string())?;

    tag.set_title(meta.title.clone());
    tag.set_artist(meta.artist.clone());
    tag.set_album(meta.album.clone());
    if let Some(year) = meta.year {
        tag.insert_text(ItemKey::Year, year.to_string());
    }
    if let Some(track) = meta.track {
        tag.set_track(track);
    }
    if let Some(disc) = meta.disc {
        tag.set_disk(disc);
    }
    tag.insert_text(ItemKey::AlbumArtist, meta.artist.clone());
    tag.insert_text(ItemKey::Comment, "Downloaded with MusicHub".to_string());
    // Replace existing front cover with the new one.
    tag.remove_picture_type(PictureType::CoverFront);
    if let Some(bytes) = cover {
        if !bytes.is_empty() {
            let mime = if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) { MimeType::Png } else { MimeType::Jpeg };
            let pic = Picture::unchecked(bytes.to_vec())
                .pic_type(PictureType::CoverFront)
                .mime_type(mime)
                .description("Cover")
                .build();
            tag.push_picture(pic);
        }
    }
    if let Some(text) = lyrics {
        if !text.trim().is_empty() {
            tag.insert_text(ItemKey::Lyrics, text.to_string());
            tag.insert_text(ItemKey::UnsyncLyrics, text.to_string());
        }
    }

    tagged
        .save_to_path(path, WriteOptions::default())
        .map_err(|e| format!("写入标签失败: {e}"))
}
