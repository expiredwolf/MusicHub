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

pub fn write_metadata(
    path: &Path,
    meta: &SongMeta,
    cover: Option<&[u8]>,
    lyrics: Option<&str>,
) -> Result<(), String> {
    let mut tagged = lofty::read_from_path(path).map_err(|e| format!("读取音频失败: {e}"))?;
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    if tagged.primary_tag().is_none() {
        let tag_type = if is_vorbis(&ext) {
            TagType::VorbisComments
        } else if matches!(ext.as_str(), "m4a" | "mp4") {
            TagType::Mp4Ilst
        } else {
            TagType::Id3v2
        };
        tagged.insert_tag(Tag::new(tag_type));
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
    if let Some(text) = lyrics {
        if !text.trim().is_empty() {
            tag.insert_text(ItemKey::Lyrics, text.to_string());
            tag.insert_text(ItemKey::UnsyncLyrics, text.to_string());
        }
    }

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

    tagged
        .save_to_path(path, WriteOptions::default())
        .map_err(|e| format!("写入标签失败: {e}"))
}
