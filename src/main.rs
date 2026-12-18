#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod crypto;
mod lyrics;
mod netease;
mod qqmusic;
mod qrc;
mod store;
mod tagger;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use futures_util::StreamExt;
use regex::Regex;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager, State};

enum QqLoginSession {
    Wx(qqmusic::QqWxSession),
    Qr(qqmusic::QqQrSession),
}

struct AppState {
    cookie: Mutex<Option<String>>,
    uid: Mutex<Option<i64>>,
    account_cache: Mutex<Option<Value>>,
    wx: Mutex<Option<netease::WxSession>>,
    qq: Mutex<Option<qqmusic::QqCred>>,
    qq_login: Mutex<Option<QqLoginSession>>,
    download_hold: Mutex<Option<DownloadGuard>>,
    smtc: std::sync::Arc<Mutex<Option<SmtcHandle>>>,
    client: reqwest::Client,
}

fn cookie_of(state: &AppState) -> String {
    state.cookie.lock().unwrap().clone().unwrap_or_default()
}

/// Return the cached NetEase UID, fetching the account only once per session
/// (or when the session changed).  This avoids every library command hitting
/// `/api/nuser/account/get` again and triggering transient network failures.
async fn uid_of(state: &AppState) -> Result<i64, String> {
    if let Some(uid) = *state.uid.lock().unwrap() {
        return Ok(uid);
    }
    let cookie = cookie_of(state);
    let acc = netease::account(&state.client, &cookie).await?;
    let uid = acc["uid"].as_i64().ok_or_else(|| "请先登录网易云音乐".to_string())?;
    *state.uid.lock().unwrap() = Some(uid);
    Ok(uid)
}

// ==================== Windows SMTC (system media controls) ====================

const SMTC_APP_ID: &str = "com.musichub.desktop";

/// Windows 11 resolves the media flyout's app name and icon from a Start Menu
/// shortcut whose `System.AppUserModel.ID` matches the process AUMID.  Without
/// such a shortcut the flyout shows "未知应用" for unpackaged Win32 apps.
fn register_app_identity() {
    use windows::core::HSTRING;
    let app_id = HSTRING::from(SMTC_APP_ID);
    unsafe {
        let _ = windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(&app_id);
    }
}

fn ensure_start_menu_shortcut() -> Result<(), String> {
    // Keep COM initialization off the UI thread so Tauri/WebView2 keeps full
    // control over the main thread's apartment state.
    std::thread::spawn(|| ensure_start_menu_shortcut_inner())
        .join()
        .map_err(|_| "创建开始菜单快捷方式线程异常".to_string())?
}

fn ensure_start_menu_shortcut_inner() -> Result<(), String> {
    use windows::core::{GUID, HSTRING, Interface, PWSTR};
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0_0};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from).ok_or_else(|| "APPDATA 不可用".to_string())?;
    let programs = appdata.join("Microsoft").join("Windows").join("Start Menu").join("Programs");
    std::fs::create_dir_all(&programs).map_err(|e| e.to_string())?;
    let lnk_path = programs.join("MusicHub.lnk");
    let lnk_existed = lnk_path.exists();
    let exe_w = HSTRING::from(exe.to_string_lossy().as_ref());
    let lnk_w = HSTRING::from(lnk_path.to_string_lossy().as_ref());
    let workdir = exe.parent().map(|p| HSTRING::from(p.to_string_lossy().as_ref())).unwrap_or_default();
    let desc = HSTRING::from("MusicHub 音乐播放器");

    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let result = (|| -> Result<(), String> {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
            link.SetPath(&exe_w).map_err(|e| e.to_string())?;
            let _ = link.SetWorkingDirectory(&workdir);
            let _ = link.SetDescription(&desc);
            let _ = link.SetIconLocation(&exe_w, 0);
            let store: IPropertyStore = link.cast().map_err(|e| e.to_string())?;
            let mut app_id_w: Vec<u16> = SMTC_APP_ID.encode_utf16().chain(std::iter::once(0)).collect();
            let mut inner = PROPVARIANT_0_0::default();
            inner.vt = VT_LPWSTR;
            inner.Anonymous.pwszVal = PWSTR(app_id_w.as_mut_ptr());
            let mut pv = PROPVARIANT::default();
            pv.Anonymous.Anonymous = std::mem::ManuallyDrop::new(inner);
            // Keep PROPVARIANT's Drop (PropVariantClear) from freeing the stack buffer.
            let pv = std::mem::ManuallyDrop::new(pv);
            let key = PROPERTYKEY {
                fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
                pid: 5,
            };
            store.SetValue(&key, &*pv).map_err(|e| e.to_string())?;
            store.Commit().map_err(|e| e.to_string())?;
            let file: IPersistFile = link.cast().map_err(|e| e.to_string())?;
            file.Save(&lnk_w, true).map_err(|e| e.to_string())?;
            // Notify Explorer immediately so the SMTC app name/icon resolves
            // without waiting for a shell refresh.
            use std::os::windows::ffi::OsStrExt;
            use windows::Win32::UI::Shell::{SHChangeNotify, SHCNE_CREATE, SHCNE_UPDATEITEM, SHCNF_PATHW};
            let notify: Vec<u16> = lnk_path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            SHChangeNotify(
                if lnk_existed { SHCNE_UPDATEITEM } else { SHCNE_CREATE },
                SHCNF_PATHW,
                Some(notify.as_ptr() as *const core::ffi::c_void),
                None,
            );
            SHChangeNotify(SHCNE_UPDATEITEM, SHCNF_PATHW, Some(notify.as_ptr() as *const core::ffi::c_void), None);
            Ok(())
        })();
        if init.is_ok() {
            CoUninitialize();
        }
        result?;
    }
    Ok(())
}

struct SmtcHandle {
    controls: windows::Media::SystemMediaTransportControls,
    last_meta: String,
}

fn init_smtc(
    hwnd: windows::Win32::Foundation::HWND,
    app: AppHandle,
) -> Result<windows::Media::SystemMediaTransportControls, String> {
    use windows::core::HSTRING;
    use windows::Media::{
        MediaPlaybackStatus, PlaybackPositionChangeRequestedEventArgs, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    };
    use windows::Win32::System::WinRT::{
        ISystemMediaTransportControlsInterop, RoGetActivationFactory, RoInitialize,
        RO_INIT_MULTITHREADED,
    };
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    let class = HSTRING::from("Windows.Media.SystemMediaTransportControls");
    let interop: ISystemMediaTransportControlsInterop = unsafe { RoGetActivationFactory(&class) }
        .map_err(|e| format!("RoGetActivationFactory(SMTC) 失败: {e}"))?;
    let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(hwnd) }
        .map_err(|e| format!("GetForWindow(SMTC) 失败: {e}"))?;
    unsafe {
        controls.SetIsEnabled(false).map_err(|e| e.to_string())?;
        controls.SetIsPlayEnabled(true).map_err(|e| e.to_string())?;
        controls.SetIsPauseEnabled(true).map_err(|e| e.to_string())?;
        controls.SetIsStopEnabled(false).map_err(|e| e.to_string())?;
        controls.SetIsNextEnabled(true).map_err(|e| e.to_string())?;
        controls.SetIsPreviousEnabled(true).map_err(|e| e.to_string())?;
        controls.SetPlaybackStatus(MediaPlaybackStatus::Stopped).map_err(|e| e.to_string())?;
    }

    let app_btn = app.clone();
    let handler = windows::Foundation::TypedEventHandler::<
        SystemMediaTransportControls,
        SystemMediaTransportControlsButtonPressedEventArgs,
    >::new(move |_sender, args| {
        if let Some(args) = args.as_ref() {
            if let Ok(button) = args.Button() {
                let action = match button {
                    SystemMediaTransportControlsButton::Play => Some("play"),
                    SystemMediaTransportControlsButton::Pause => Some("pause"),
                    SystemMediaTransportControlsButton::Stop => Some("pause"),
                    SystemMediaTransportControlsButton::Next => Some("next"),
                    SystemMediaTransportControlsButton::Previous => Some("previous"),
                    SystemMediaTransportControlsButton::FastForward => Some("next"),
                    SystemMediaTransportControlsButton::Rewind => Some("previous"),
                    _ => None,
                };
                if let Some(action) = action {
                    let _ = app_btn.emit("media-command", json!({ "action": action }));
                }
            }
        }
        Ok(())
    });
    unsafe {
        controls.ButtonPressed(&handler).map_err(|e| e.to_string())?;
    }
    std::mem::forget(handler);

    let app_seek = app.clone();
    let seek_handler = windows::Foundation::TypedEventHandler::<
        SystemMediaTransportControls,
        PlaybackPositionChangeRequestedEventArgs,
    >::new(move |_sender, args| {
        if let Some(args) = args.as_ref() {
            if let Ok(pos) = args.RequestedPlaybackPosition() {
                let seconds = pos.Duration as f64 / 10_000_000.0;
                let _ = app_seek.emit("media-command", json!({ "action": "seek", "position": seconds }));
            }
        }
        Ok(())
    });
    unsafe {
        controls.PlaybackPositionChangeRequested(&seek_handler).map_err(|e| e.to_string())?;
    }
    std::mem::forget(seek_handler);
    Ok(controls)
}

#[allow(clippy::too_many_arguments)]
fn apply_smtc_update(
    handle: &mut SmtcHandle,
    title: &str,
    artist: &str,
    album: &str,
    cover: &str,
    playing: bool,
    position: f64,
    duration: f64,
    has_media: bool,
) -> windows::core::Result<()> {
    use windows::core::HSTRING;
    use windows::Foundation::{TimeSpan, Uri};
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControlsTimelineProperties,
    };
    use windows::Storage::Streams::RandomAccessStreamReference;

    let controls = &handle.controls;
    if !has_media {
        let _ = controls.SetPlaybackStatus(MediaPlaybackStatus::Stopped);
        let _ = controls.SetIsEnabled(false);
        handle.last_meta.clear();
        return Ok(());
    }

    let meta_key = format!("{title}\u{1f}{artist}\u{1f}{album}\u{1f}{cover}");
    if handle.last_meta != meta_key {
        let updater = controls.DisplayUpdater()?;
        updater.ClearAll()?;
        let _ = updater.SetAppMediaId(&HSTRING::from(SMTC_APP_ID));
        updater.SetType(MediaPlaybackType::Music)?;
        let music = updater.MusicProperties()?;
        music.SetTitle(&HSTRING::from(if title.is_empty() { "未知歌曲" } else { title }))?;
        music.SetArtist(&HSTRING::from(artist))?;
        music.SetAlbumArtist(&HSTRING::from(artist))?;
        music.SetAlbumTitle(&HSTRING::from(album))?;
        if !cover.is_empty() {
            if let Ok(uri) = Uri::CreateUri(&HSTRING::from(cover)) {
                if let Ok(thumb) = RandomAccessStreamReference::CreateFromUri(&uri) {
                    let _ = updater.SetThumbnail(&thumb);
                }
            }
        }
        updater.Update()?;
        handle.last_meta = meta_key;
    }

    let _ = controls.SetIsEnabled(true);
    controls.SetPlaybackStatus(if playing {
        MediaPlaybackStatus::Playing
    } else {
        MediaPlaybackStatus::Paused
    })?;

    let dur = if duration.is_finite() && duration > 0.0 { duration } else { 0.0 };
    let pos = if position.is_finite() && position > 0.0 { position.min(dur) } else { 0.0 };
    let ticks = |sec: f64| TimeSpan { Duration: (sec * 10_000_000.0) as i64 };
    let timeline = SystemMediaTransportControlsTimelineProperties::new()?;
    timeline.SetStartTime(ticks(0.0))?;
    timeline.SetMinSeekTime(ticks(0.0))?;
    timeline.SetMaxSeekTime(ticks(dur))?;
    timeline.SetEndTime(ticks(dur))?;
    timeline.SetPosition(ticks(pos))?;
    controls.UpdateTimelineProperties(&timeline)?;
    Ok(())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
fn smtc_update(
    app: AppHandle,
    state: State<'_, AppState>,
    title: String,
    artist: String,
    album: String,
    cover: String,
    playing: bool,
    position: f64,
    duration: f64,
    has_media: bool,
) -> Result<(), String> {
    let smtc = state.smtc.clone();
    let _ = app.run_on_main_thread(move || {
        if let Ok(mut guard) = smtc.lock() {
            if let Some(handle) = guard.as_mut() {
                if let Err(e) = apply_smtc_update(
                    handle, &title, &artist, &album, &cover, playing, position, duration, has_media,
                ) {
                    eprintln!("smtc_update error: {e}");
                }
            }
        }
    });
    Ok(())
}

fn qq_of(state: &AppState) -> Result<qqmusic::QqCred, String> {
    state.qq.lock().unwrap().clone().ok_or_else(|| "请先在「账号」页面登录 QQ 音乐".to_string())
}

fn set_session(state: &AppState, cookie: String) -> Result<(), String> {
    store::save_session(&cookie)?;
    *state.cookie.lock().unwrap() = Some(cookie);
    *state.uid.lock().unwrap() = None;
    Ok(())
}

fn default_netease_dir() -> String {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Music").join("Music_Hub").join("Netease_Download")
        .to_string_lossy().to_string()
}

fn default_qq_dir() -> String {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Music").join("Music_Hub").join("QQ_Music_Download")
        .to_string_lossy().to_string()
}

/// Previous default folders. Kept only to migrate existing settings that still
/// point at the old defaults; user-customized paths are never touched.
fn legacy_netease_dir() -> String {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Music").join("网易云音乐")
        .to_string_lossy().to_string()
}

fn legacy_qq_dir() -> String {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Music").join("QQ音乐")
        .to_string_lossy().to_string()
}

fn same_dir(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

fn format_song_name(template: &str, title: &str, artist: &str) -> String {
    let t = if template.trim().is_empty() { "{title} - {artist}" } else { template.trim() };
    let s = t
        .replace("{title}", title).replace("{artist}", artist)
        .replace("%title%", title).replace("%artist%", artist);
    let s = s.trim().trim_end_matches(['.', ' ']).to_string();
    if s.is_empty() { format!("{title} - {artist}") } else { s }
}

const DISK_SAFETY_MARGIN: u64 = 8 * 1024 * 1024;

fn fmt_size(n: u64) -> String {
    if n >= 1024 * 1024 * 1024 {
        format!("{:.2} GB", n as f64 / 1073741824.0)
    } else if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / 1048576.0)
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

fn free_space_bytes(dir: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free: u64 = 0;
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 { Some(free) } else { None }
}

/// Creates the directory if needed and verifies that files can actually be
/// written there (catches permission errors, read-only drives, path-is-file…).
fn ensure_writable_dir(dir: &std::path::Path) -> bool {
    if dir.as_os_str().is_empty() { return false; }
    if std::fs::create_dir_all(dir).is_err() { return false; }
    if !dir.is_dir() { return false; }
    let probe = dir.join(".musichub_write_test");
    match std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&probe) {
        Ok(_) => { let _ = std::fs::remove_file(&probe); true }
        Err(_) => false,
    }
}

fn check_disk_space(dir: &std::path::Path, needed_bytes: u64) -> Result<(), String> {
    if let Some(free) = free_space_bytes(dir) {
        let required = needed_bytes.saturating_add(DISK_SAFETY_MARGIN);
        if free < required {
            return Err(format!(
                "磁盘空间不足：还需约 {}，当前可用 {}，已自动停止下载",
                fmt_size(needed_bytes), fmt_size(free)
            ));
        }
    }
    Ok(())
}

/// Resolve the destination directory for a platform.  Order:
/// 1. user configured directory (if valid/writable)
/// 2. the last directory that was successfully used (if valid/writable)
/// 3. the platform default under the system Music folder
/// The chosen valid path is remembered as the new last-valid path.
fn resolve_download_dir(settings: &mut Settings, is_qq: bool) -> (PathBuf, Option<String>) {
    let configured = if is_qq { settings.qq_dir.trim().to_string() } else { settings.netease_dir.trim().to_string() };
    let last_valid = if is_qq { settings.qq_last_valid_dir.trim().to_string() } else { settings.netease_last_valid_dir.trim().to_string() };
    let default = if is_qq { default_qq_dir() } else { default_netease_dir() };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if !configured.is_empty() { candidates.push(PathBuf::from(&configured)); }
    if !last_valid.is_empty() { candidates.push(PathBuf::from(&last_valid)); }
    candidates.push(PathBuf::from(&default));
    let mut chosen: Option<PathBuf> = None;
    for c in candidates {
        if ensure_writable_dir(&c) { chosen = Some(c); break; }
    }
    let dir = match chosen {
        Some(d) => d,
        None => {
            let d = PathBuf::from(&default);
            let _ = std::fs::create_dir_all(&d);
            d
        }
    };
    let chosen_str = dir.to_string_lossy().to_string();
    let mut warning = None;
    if !configured.is_empty() && chosen_str != configured {
        warning = Some(format!("原下载目录无效，已自动回退到上一个有效路径：{chosen_str}"));
    }
    let slot = if is_qq { &mut settings.qq_last_valid_dir } else { &mut settings.netease_last_valid_dir };
    if *slot != chosen_str {
        *slot = chosen_str;
        let _ = persist_settings(settings);
    }
    (dir, warning)
}

fn format_khz(sr_hz: u32) -> String {
    let mut s = format!("{:.1}", sr_hz as f64 / 1000.0);
    if s.ends_with(".0") { s.truncate(s.len() - 2); }
    format!("{s}kHz")
}

fn format_name(typ: &str) -> String {
    match typ.to_ascii_lowercase().as_str() {
        "flac" => "Flac".into(),
        "mp3" => "Mp3".into(),
        "ogg" => "Ogg".into(),
        "m4a" | "aac" => "M4a".into(),
        "mp4" => "Mp4".into(),
        "wav" => "Wav".into(),
        "nac" => "Nac".into(),
        "" => "Flac".into(),
        other => other.to_string(),
    }
}

fn netease_quality_name(q: &str) -> &'static str {
    match q {
        "standard" => "标准",
        "exhigh" => "极高",
        "lossless" => "无损",
        "hires" => "高解析",
        "jyeffect" => "高清臻音",
        "sky" => "沉浸环绕",
        "jymaster" => "超清母带",
        "dolby" => "杜比全景声",
        _ => "未知音质",
    }
}

fn netease_default_sr(q: &str) -> u32 {
    match q {
        "standard" | "exhigh" | "lossless" => 44100,
        "hires" | "jyeffect" | "sky" => 96000,
        "jymaster" => 192000,
        "dolby" => 48000,
        _ => 44100,
    }
}

fn netease_default_format(q: &str) -> &'static str {
    match q {
        "standard" | "exhigh" => "mp3",
        "dolby" => "mp4",
        _ => "flac",
    }
}

/// Full quality label: 中文名 + 位深度 + 采样率 + 格式
/// e.g. `沉浸环绕 24bit 96kHz Flac`.
fn netease_quality_display(q: &str, sr_hz: u32, typ: &str) -> String {
    let typ_l = if typ.trim().is_empty() { netease_default_format(q).to_string() } else { typ.to_ascii_lowercase() };
    let sr = if sr_hz > 0 { sr_hz } else { netease_default_sr(q) };
    let bits = if typ_l == "mp3" {
        16
    } else {
        match q {
            "hires" | "jyeffect" | "sky" | "jymaster" | "dolby" => 24,
            _ => 16,
        }
    };
    format!("{} {}bit {} {}", netease_quality_name(q), bits, format_khz(sr), format_name(&typ_l))
}

fn qq_quality_meta(code: &str) -> (&'static str, u32, u32, &'static str) {
    match code {
        "AI00" => ("臻品母带", 24, 192000, "flac"),
        "Q000" => ("臻品音质", 24, 48000, "flac"),
        "Q001" => ("臻品全景声 5.1", 24, 48000, "flac"),
        "Q003" => ("臻品全景声 7.1", 24, 48000, "ogg"),
        "D004" => ("杜比全景声", 24, 48000, "mp4"),
        "DT03" => ("DTS:X", 24, 48000, "mp4"),
        "TL01" => ("腾讯自研 AICodec", 24, 48000, "nac"),
        "F000" => ("SQ 无损", 16, 44100, "flac"),
        "O801" => ("OGG 640", 16, 44100, "ogg"),
        "O800" => ("OGG 320", 16, 44100, "ogg"),
        "O600" => ("OGG 192", 16, 44100, "ogg"),
        "O400" => ("OGG 96", 16, 44100, "ogg"),
        "M800" => ("MP3 320", 16, 44100, "mp3"),
        "M500" => ("MP3 128", 16, 44100, "mp3"),
        "C600" => ("AAC 192", 16, 44100, "m4a"),
        "C400" => ("AAC 96", 16, 44100, "m4a"),
        "C200" => ("AAC 48", 16, 44100, "m4a"),
        _ => ("未知音质", 16, 44100, "mp3"),
    }
}

fn qq_quality_display(code: &str) -> String {
    let (name, bits, sr, fmt) = qq_quality_meta(code);
    format!("{} {}bit {} {}", name, bits, format_khz(sr), format_name(fmt))
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Settings {
    netease_quality: String,
    qq_quality: String,
    netease_metadata: bool,
    netease_lyrics: bool,
    netease_embed_lyrics: bool,
    qq_metadata: bool,
    qq_lyrics: bool,
    qq_embed_lyrics: bool,
    netease_dir: String,
    qq_dir: String,
    netease_naming: String,
    qq_naming: String,
    netease_last_valid_dir: String,
    qq_last_valid_dir: String,
    language: String,
    coverflow_lyrics: String,
    spectrum_enabled: bool,
}

fn default_naming() -> String { "{title} - {artist}".into() }

impl Default for Settings {
    fn default() -> Self {
        Self {
            netease_quality: "lossless".into(),
            qq_quality: "AI00".into(),
            netease_metadata: true,
            netease_lyrics: true,
            netease_embed_lyrics: true,
            qq_metadata: true,
            qq_lyrics: true,
            qq_embed_lyrics: true,
            netease_dir: default_netease_dir(),
            qq_dir: default_qq_dir(),
            netease_naming: default_naming(),
            qq_naming: default_naming(),
            netease_last_valid_dir: String::new(),
            qq_last_valid_dir: String::new(),
            language: "zh".into(),
            coverflow_lyrics: "auto".into(),
            spectrum_enabled: true,
        }
    }
}

fn settings_path() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("MusicHub")
        .join("settings.json")
}

fn load_settings() -> Settings {
    let mut s: Settings = std::fs::read_to_string(settings_path()).ok()
        .and_then(|t| serde_json::from_str::<Settings>(&t).ok())
        .unwrap_or_default();
    // Migrate old default folders to the new Music_Hub defaults. Custom paths
    // chosen by the user are preserved.
    let (old_ne, new_ne) = (legacy_netease_dir(), default_netease_dir());
    let (old_qq, new_qq) = (legacy_qq_dir(), default_qq_dir());
    let mut changed = false;
    if same_dir(&s.netease_dir, &old_ne) { s.netease_dir = new_ne.clone(); changed = true; }
    if same_dir(&s.qq_dir, &old_qq) { s.qq_dir = new_qq.clone(); changed = true; }
    if same_dir(&s.netease_last_valid_dir, &old_ne) { s.netease_last_valid_dir = new_ne; changed = true; }
    if same_dir(&s.qq_last_valid_dir, &old_qq) { s.qq_last_valid_dir = new_qq; changed = true; }
    if !matches!(s.coverflow_lyrics.as_str(), "auto" | "on" | "off") { s.coverflow_lyrics = "auto".into(); changed = true; }
    if changed { let _ = persist_settings(&s); }
    s
}

fn persist_settings(s: &Settings) -> Result<(), String> {
    let p = settings_path();
    if let Some(parent) = p.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    std::fs::write(&p, serde_json::to_string_pretty(s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

#[tauri::command]
fn app_version() -> String { env!("CARGO_PKG_VERSION").to_string() }

#[tauri::command]
fn get_settings() -> Settings { load_settings() }

#[tauri::command]
fn get_default_dirs() -> Value {
    json!({"ne": default_netease_dir(), "qq": default_qq_dir(), "naming": default_naming()})
}

#[tauri::command]
fn save_settings(mut settings: Settings) -> Result<Settings, String> {
    let existing = load_settings();
    if settings.netease_dir.trim().is_empty() { settings.netease_dir = default_netease_dir(); }
    if settings.qq_dir.trim().is_empty() { settings.qq_dir = default_qq_dir(); }
    if settings.netease_naming.trim().is_empty() { settings.netease_naming = default_naming(); }
    if settings.qq_naming.trim().is_empty() { settings.qq_naming = default_naming(); }
    if settings.language != "en" { settings.language = "zh".into(); }
    if !matches!(settings.coverflow_lyrics.as_str(), "auto" | "on" | "off") { settings.coverflow_lyrics = "auto".into(); }
    // The UI does not edit last-valid paths; preserve them across saves.
    if settings.netease_last_valid_dir.trim().is_empty() { settings.netease_last_valid_dir = existing.netease_last_valid_dir; }
    if settings.qq_last_valid_dir.trim().is_empty() { settings.qq_last_valid_dir = existing.qq_last_valid_dir; }
    persist_settings(&settings)?;
    Ok(settings)
}

static ACTIVE_DOWNLOADS: AtomicUsize = AtomicUsize::new(0);
static FORCE_CLOSE: AtomicBool = AtomicBool::new(false);
static POWER_TX: std::sync::OnceLock<std::sync::mpsc::Sender<bool>> = std::sync::OnceLock::new();

/// `SetThreadExecutionState` is thread-affine, while async download futures may
/// move between Tokio worker threads.  Keep a dedicated thread alive that owns
/// the execution-state request and toggles it on demand.
fn power_guard_sender() -> &'static std::sync::mpsc::Sender<bool> {
    POWER_TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        std::thread::Builder::new()
            .name("musichub-power-guard".into())
            .spawn(move || {
                let mut active = false;
                while let Ok(want) = rx.recv() {
                    if want && !active {
                        unsafe {
                            windows_sys::Win32::System::Power::SetThreadExecutionState(
                                windows_sys::Win32::System::Power::ES_CONTINUOUS
                                    | windows_sys::Win32::System::Power::ES_SYSTEM_REQUIRED
                                    | windows_sys::Win32::System::Power::ES_DISPLAY_REQUIRED
                                    | windows_sys::Win32::System::Power::ES_AWAYMODE_REQUIRED,
                            );
                        }
                        active = true;
                    } else if !want && active {
                        unsafe {
                            windows_sys::Win32::System::Power::SetThreadExecutionState(
                                windows_sys::Win32::System::Power::ES_CONTINUOUS,
                            );
                        }
                        active = false;
                    }
                }
            })
            .expect("spawn power guard thread");
        tx
    })
}

struct DownloadGuard { hwnd: Option<isize> }

impl DownloadGuard {
    fn acquire(app: &AppHandle) -> Self {
        if ACTIVE_DOWNLOADS.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = power_guard_sender().send(true);
            let hwnd = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as isize);
            if let Some(h) = hwnd {
                let reason: Vec<u16> = "MusicHub 正在下载歌曲，请等待下载完成后再关机\0".encode_utf16().collect();
                unsafe {
                    windows_sys::Win32::System::Shutdown::ShutdownBlockReasonCreate(h as _, reason.as_ptr());
                }
            }
            return Self { hwnd };
        }
        Self { hwnd: None }
    }
}

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        if ACTIVE_DOWNLOADS.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _ = power_guard_sender().send(false);
            if let Some(h) = self.hwnd {
                unsafe {
                    windows_sys::Win32::System::Shutdown::ShutdownBlockReasonDestroy(h as _);
                }
            }
        }
    }
}

/// Keeps the sleep/shutdown guard active for the whole batch, including the
/// short gaps between consecutive songs.
#[tauri::command]
fn begin_download_hold(app: AppHandle, state: State<'_, AppState>) -> Value {
    let mut hold = state.download_hold.lock().unwrap();
    if hold.is_none() {
        *hold = Some(DownloadGuard::acquire(&app));
    }
    json!({"ok": true})
}

#[tauri::command]
fn end_download_hold(state: State<'_, AppState>) -> Value {
    *state.download_hold.lock().unwrap() = None;
    json!({"ok": true})
}

/// Confirmed close while downloads are active: exit immediately without
/// another close-request prompt.
#[tauri::command]
fn force_close_app(app: AppHandle) {
    FORCE_CLOSE.store(true, Ordering::SeqCst);
    app.exit(0);
}

#[tauri::command]
fn toggle_fullscreen(app: AppHandle) -> Result<bool, String> {
    let win = app.get_webview_window("main").ok_or_else(|| "未找到主窗口".to_string())?;
    let next = !win.is_fullscreen().map_err(|e| e.to_string())?;
    win.set_fullscreen(next).map_err(|e| e.to_string())?;
    Ok(next)
}

fn sanitize(name: &str) -> String {
    let re = Regex::new(r#"[<>:"/\\|?*\x00-\x1f]"#).unwrap();
    let s = re.replace_all(name, "_").trim().trim_end_matches('.').to_string();
    if s.is_empty() { return "unknown".into(); }
    // Windows reserves device names such as CON/NUL/COM1 even with an
    // extension; prefix them so the file can actually be created.
    let stem = s.split('.').next().unwrap_or("").trim_end_matches([' ', '.']).to_ascii_uppercase();
    let bytes = stem.as_bytes();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (bytes.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && bytes[3].is_ascii_digit()
            && bytes[3] != b'0');
    if reserved { format!("_{s}") } else { s }
}

fn parse_song_id(input: &str) -> Option<i64> {
    let t = input.trim();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        return t.parse().ok();
    }
    for re in [r"id=(\d+)", r"/song/(\d+)", r"codekey=(\d+)"] {
        if let Some(c) = Regex::new(re).unwrap().captures(t) {
            if let Ok(v) = c[1].parse::<i64>() { return Some(v); }
        }
    }
    None
}

async fn resolve_song_id(client: &reqwest::Client, input: &str) -> Result<i64, String> {
    if let Some(id) = parse_song_id(input) {
        return Ok(id);
    }
    if input.contains("163cn.tv") || input.contains("url.cn") {
        let resp = client.get(input.trim()).send().await.map_err(|e| format!("解析短链失败: {e}"))?;
        if let Some(id) = parse_song_id(resp.url().as_str()) {
            return Ok(id);
        }
    }
    Err("无法识别歌曲链接或 ID".into())
}

fn merge_bilingual(orig: &str, trans: &str) -> String {
    let re = Regex::new(r"^(\[[^\]]+\])(.*)$").unwrap();
    let mut map: HashMap<String, String> = HashMap::new();
    for line in trans.lines() {
        if let Some(c) = re.captures(line) {
            let text = c[2].trim().to_string();
            if !text.is_empty() {
                map.insert(c[1].to_string(), text);
            }
        }
    }
    let mut out = Vec::new();
    for line in orig.lines() {
        out.push(line.to_string());
        if let Some(c) = re.captures(line) {
            if let Some(t) = map.get(&c[1]) {
                out.push(format!("{}{}", &c[1], t));
            }
        }
    }
    out.join("\n")
}

// ==================== Session / login ====================

#[tauri::command]
async fn session_status(state: State<'_, AppState>) -> Result<Value, String> {
    let cookie = cookie_of(&state);
    if cookie.is_empty() {
        *state.uid.lock().unwrap() = None;
        *state.account_cache.lock().unwrap() = None;
        return Ok(json!({"logged_in": false}));
    }
    match netease::account(&state.client, &cookie).await {
        Ok(mut v) => {
            if v["logged_in"].as_bool() == Some(false) {
                *state.uid.lock().unwrap() = None;
                *state.account_cache.lock().unwrap() = None;
                return Ok(json!({"logged_in": false}));
            }
            v["cookie_protected"] = json!(true);
            if let Some(uid) = v["uid"].as_i64().filter(|u| *u > 0) {
                *state.uid.lock().unwrap() = Some(uid);
            }
            *state.account_cache.lock().unwrap() = Some(v.clone());
            Ok(v)
        }
        Err(err) => {
            // Keep the session instead of pretending the user logged out when
            // the network is temporarily unavailable.
            if let Some(v) = state.account_cache.lock().unwrap().clone() {
                return Ok(v);
            }
            Ok(json!({
                "logged_in": true, "offline": true, "uid": 0, "nickname": "网易云用户（离线）",
                "avatar": "", "signature": format!("网络暂时不可用：{err}"), "vip_type": 0,
                "vip_level": 0, "vip_expire": 0, "follows": 0, "followeds": 0, "level": 0,
                "cookie_protected": true
            }))
        }
    }
}

#[tauri::command]
async fn start_login(state: State<'_, AppState>, kind: String) -> Result<Value, String> {
    match kind.as_str() {
        "netease" => {
            let key = netease::qr_key(&state.client).await?;
            let svg = netease::qr_svg(&format!("https://music.163.com/login?codekey={key}"))?;
            Ok(json!({"kind": "netease", "id": key, "image": format!("data:image/svg+xml;base64,{}", netease::b64(svg.as_bytes()))}))
        }
        "wechat" => {
            let start = netease::wx_start().await?;
            let id = start.session.uuid.clone();
            let image = format!("data:image/jpeg;base64,{}", netease::b64(&start.image));
            *state.wx.lock().unwrap() = Some(start.session);
            Ok(json!({"kind": "wechat", "id": id, "image": image}))
        }
        _ => Err("不支持的登录方式".into()),
    }
}

#[tauri::command]
async fn poll_login(state: State<'_, AppState>, kind: String, id: String) -> Result<Value, String> {
    match kind.as_str() {
        "netease" => {
            let r = netease::qr_poll(&state.client, &id).await?;
            if let Some(cookie) = &r.cookie {
                set_session(&state, cookie.clone())?;
            }
            Ok(json!({"code": r.code, "message": r.message, "logged_in": r.code == 803}))
        }
        "wechat" => {
            let session = {
                let mut guard = state.wx.lock().unwrap();
                match guard.as_ref() {
                    Some(s) if s.uuid == id => guard.take(),
                    _ => None,
                }
            };
            let session = match session {
                Some(s) => s,
                None => return Err("微信登录会话已失效，请重新获取二维码".into()),
            };
            let result = netease::wx_poll(&session).await;
            match result {
                Ok(r) => {
                    if r.code == 803 {
                        if let Some(cookie) = r.cookie.clone() {
                            set_session(&state, cookie)?;
                        }
                    } else if r.code == 800 || r.code == 403 {
                        // session finished; UI will regenerate QR
                    } else {
                        *state.wx.lock().unwrap() = Some(session);
                    }
                    Ok(json!({"code": r.code, "message": r.message, "logged_in": r.code == 803}))
                }
                Err(e) => Err(e),
            }
        }
        _ => Err("不支持的登录方式".into()),
    }
}

#[tauri::command]
fn logout(state: State<'_, AppState>) -> Value {
    store::clear_session();
    *state.cookie.lock().unwrap() = None;
    *state.uid.lock().unwrap() = None;
    *state.account_cache.lock().unwrap() = None;
    json!({"ok": true})
}

// ==================== Account / library ====================

#[tauri::command]
async fn get_liked(state: State<'_, AppState>) -> Result<Vec<Value>, String> {
    let cookie = cookie_of(&state);
    let uid = uid_of(&state).await?;
    netease::liked_songs(&state.client, uid, &cookie).await
}

#[tauri::command]
async fn get_playlists(state: State<'_, AppState>) -> Result<Vec<Value>, String> {
    let cookie = cookie_of(&state);
    let uid = uid_of(&state).await?;
    netease::playlists(&state.client, uid, &cookie).await
}

#[tauri::command]
async fn get_ne_library(state: State<'_, AppState>) -> Result<Value, String> {
    let cookie = cookie_of(&state);
    let uid = uid_of(&state).await?;
    netease::library_bundle(&state.client, uid, &cookie).await
}

#[tauri::command]
async fn ne_set_like(state: State<'_, AppState>, song_id: i64, liked: bool) -> Result<Value, String> {
    let cookie = cookie_of(&state);
    netease::set_like(&state.client, song_id, liked, &cookie).await?;
    Ok(json!({"ok": true, "song_id": song_id, "liked": liked}))
}

#[tauri::command]
async fn get_playlist_tracks(state: State<'_, AppState>, id: i64) -> Result<Vec<Value>, String> {
    netease::playlist_tracks(&state.client, id, &cookie_of(&state)).await
}

#[tauri::command]
async fn get_daily(state: State<'_, AppState>) -> Result<Vec<Value>, String> {
    netease::daily_songs(&state.client, &cookie_of(&state)).await
}

#[tauri::command]
async fn search_songs(state: State<'_, AppState>, keyword: String, limit: Option<usize>) -> Result<Vec<Value>, String> {
    netease::search(&state.client, &keyword, limit.unwrap_or(30), &cookie_of(&state)).await
}

#[tauri::command]
async fn resolve_song(state: State<'_, AppState>, input: String) -> Result<Value, String> {
    let id = resolve_song_id(&state.client, &input).await?;
    let raw = netease::raw_song_detail(&state.client, id, &cookie_of(&state)).await?;
    Ok(netease::normalize_song(&raw))
}

// ==================== Download ====================

/// Fetch and validate a cover image before embedding it into an audio file.
async fn fetch_cover_bytes(client: &reqwest::Client, url: &str, referer: Option<&str>) -> Result<Vec<u8>, String> {
    let url = url.trim();
    if url.is_empty() { return Err("缺少封面地址".into()); }
    let mut builder = client.get(url).header("User-Agent", "Mozilla/5.0");
    if let Some(r) = referer { builder = builder.header("Referer", r); }
    let resp = builder.send().await.map_err(|e| format!("封面获取失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("封面获取失败: HTTP {}", resp.status()));
    }
    if resp.content_length().unwrap_or(0) > 10 * 1024 * 1024 {
        return Err("封面文件过大".into());
    }
    let bytes = resp.bytes().await.map_err(|e| format!("读取封面失败: {e}"))?;
    let valid = bytes.len() >= 4 && bytes.len() <= 10 * 1024 * 1024 && (
        bytes.starts_with(&[0xFF, 0xD8, 0xFF])
            || bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47])
            || bytes.starts_with(b"GIF8")
            || (bytes.starts_with(b"RIFF") && bytes.get(8..12).map(|s| s == b"WEBP").unwrap_or(false))
    );
    if !valid { return Err("封面内容不是有效图片".into()); }
    Ok(bytes.to_vec())
}

fn lofty_supported_ext(ext: &str) -> bool {
    matches!(ext, "flac" | "mp3" | "m4a" | "mp4" | "ogg" | "opus" | "wav")
}

static DOWNLOAD_FINALIZE_LOCK: Mutex<()> = Mutex::new(());
static DOWNLOAD_PART_SEQ: AtomicUsize = AtomicUsize::new(0);

/// Each invocation writes to its own temporary `.part` file so concurrent
/// downloads (even of the same song) can never overwrite each other's stream.
fn unique_part_path(dir: &std::path::Path, ext: &str) -> PathBuf {
    let seq = DOWNLOAD_PART_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!(".musichub-{}-{}-{}.{}.part", std::process::id(), nanos, seq, ext))
}

/// Publish a completed `.part` file under a unique final name.  The lock keeps
/// two concurrent downloads of the same song from choosing the same filename.
fn finalize_download(part: &std::path::Path, dir: &std::path::Path, base: &str, ext: &str) -> Result<PathBuf, String> {
    let _guard = DOWNLOAD_FINALIZE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let stem = sanitize(base);
    let mut path = dir.join(format!("{}.{}", stem, ext));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{} ({}).{}", stem, n, ext));
        n += 1;
    }
    if let Err(e) = std::fs::rename(part, &path) {
        let _ = std::fs::remove_file(part);
        return Err(e.to_string());
    }
    Ok(path)
}

#[tauri::command]
async fn download_song(
    app: AppHandle,
    state: State<'_, AppState>,
    song_id: i64,
) -> Result<Value, String> {
    let _guard = DownloadGuard::acquire(&app);
    let mut settings = load_settings();
    let requested_quality = settings.netease_quality.clone();
    let write_metadata = settings.netease_metadata;
    let want_sidecar = settings.netease_lyrics;
    let want_embed = settings.netease_embed_lyrics;
    let cookie = cookie_of(&state);
    let raw = netease::raw_song_detail(&state.client, song_id, &cookie).await?;
    let url_info = netease::song_url_with_fallback(&state.client, song_id, &requested_quality, &cookie).await?;
    let url = url_info["url"].as_str().unwrap_or("").to_string();
    if url.is_empty() {
        return Err("无可用播放链接".into());
    }
    let actual_quality = url_info["level"].as_str().filter(|s| !s.is_empty()).unwrap_or(&requested_quality).to_string();
    let typ = url_info["type"].as_str().unwrap_or("").to_lowercase();
    let ext = match typ.as_str() {
        "flac" => "flac", "mp3" => "mp3", "m4a" => "m4a", "mp4" => "mp4",
        "ogg" => "ogg", "av3a" => "av3a", _ => "bin",
    };
    let title = raw["name"].as_str().unwrap_or("未知歌曲");
    let artist = raw["ar"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join("/")).unwrap_or_default();
    let album = raw["al"]["name"].as_str().unwrap_or("");
    let pic_url = raw["al"]["picUrl"].as_str().unwrap_or("").to_string();
    let mut year = None;
    let ms = raw["publishTime"].as_i64().or_else(|| raw["al"]["publishTime"].as_i64()).unwrap_or(0);
    if ms > 0 {
        if let Some(dt) = chrono::DateTime::from_timestamp(ms / 1000, 0) {
            year = chrono::Datelike::year(&dt).try_into().ok();
        }
    }
    let track = raw["no"].as_u64().map(|v| v as u32).filter(|v| *v > 0);

    let base = format_song_name(&settings.netease_naming, title, &artist);
    let (dir, dir_warning) = resolve_download_dir(&mut settings, false);
    let dir_fallback = dir_warning.is_some();
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建下载目录: {e}"))?;
    let part = unique_part_path(&dir, ext);

    let resp = netease::send_retry(state.client.get(&url).header("User-Agent", "Mozilla/5.0").header("Referer", "https://music.163.com/"), "下载请求失败").await?;
    if !resp.status().is_success() {
        return Err(format!("下载失败: HTTP {}", resp.status()));
    }
    let api_size = url_info["size"].as_u64().filter(|v| *v > 0);
    let http_size = resp.content_length().filter(|v| *v > 0);
    let total = http_size.or(api_size).unwrap_or(0);
    let expected_size = http_size.or(api_size);
    if let Err(e) = check_disk_space(&dir, total) {
        let _ = app.emit("download-progress", json!({"song_id": song_id, "title": title, "error": e}));
        return Err(e);
    }
    use std::io::Write;
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut stream = resp.bytes_stream();
    let mut received: u64 = 0;
    let mut next_disk_check: u64 = 1024 * 1024;
    let mut last_emit = std::time::Instant::now();
    let mut last_emitted: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => { drop(file); let _ = std::fs::remove_file(&part); return Err(format!("下载中断: {e}")); }
        };
        if let Err(e) = file.write_all(&bytes) {
            drop(file); let _ = std::fs::remove_file(&part);
            return Err(format!("写入失败（可能磁盘空间不足）: {e}"));
        }
        received += bytes.len() as u64;
        if received >= next_disk_check {
            next_disk_check = received + 1024 * 1024;
            let remaining = total.saturating_sub(received);
            if let Err(e) = check_disk_space(&dir, remaining) {
                drop(file);
                let _ = std::fs::remove_file(&part);
                let _ = app.emit("download-progress", json!({"song_id": song_id, "title": title, "error": e}));
                return Err(e);
            }
        }
        let pct = if total > 0 { (received as f64 / total as f64 * 100.0) as u32 } else { 0 };
        if received >= total || last_emit.elapsed().as_millis() >= 100 {
            last_emit = std::time::Instant::now();
            last_emitted = received;
            let _ = app.emit("download-progress", json!({"song_id": song_id, "title": title, "received": received, "total": total, "percent": pct}));
        }
    }
    if last_emitted != received {
        let _ = app.emit("download-progress", json!({"song_id": song_id, "title": title, "received": received, "total": total, "percent": if total > 0 { 100 } else { 0 }}));
    }
    drop(file);
    if received == 0 {
        let _ = std::fs::remove_file(&part);
        return Err("下载失败：未收到音频数据".into());
    }
    if let Some(exp) = expected_size {
        if received != exp {
            let _ = std::fs::remove_file(&part);
            return Err(format!("下载不完整：期望 {} 字节，实际 {} 字节", exp, received));
        }
    }
    let path = finalize_download(&part, &dir, &base, ext)?;
    if lofty_supported_ext(ext) {
        if let Err(e) = tagger::validate_audio(&path) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
    }

    let mut notes: Vec<String> = Vec::new();
    let want_lyrics = want_sidecar || want_embed;
    let mut lyric_text = String::new();
    if want_lyrics {
        match netease::lyric(&state.client, song_id, &cookie).await {
            Ok((orig, trans)) => {
                if !orig.trim().is_empty() {
                    lyric_text = merge_bilingual(&orig, &trans);
                } else {
                    notes.push("未找到歌词".into());
                }
            }
            Err(e) => notes.push(format!("歌词获取失败: {e}")),
        }
    }
    let lrc_path = path.with_extension("lrc");
    if want_sidecar && !lyric_text.is_empty() {
        std::fs::write(&lrc_path, &lyric_text).map_err(|e| e.to_string())?;
    }

    let embed_text = if want_embed && !lyric_text.is_empty() { Some(lyric_text.as_str()) } else { None };
    if write_metadata || embed_text.is_some() {
        let cover: Option<Vec<u8>> = if write_metadata {
            if pic_url.trim().is_empty() {
                notes.push("缺少封面地址".into());
                None
            } else {
                match fetch_cover_bytes(&state.client, &pic_url, Some("https://music.163.com/")).await {
                    Ok(bytes) => match tagger::ensure_cover_jpeg(&bytes, 500, 88) {
                        Ok(jpeg) => Some(jpeg),
                        Err(e) => { notes.push(e); None }
                    },
                    Err(e) => { notes.push(e); None }
                }
            }
        } else { None };
        let meta = tagger::SongMeta {
            title: title.to_string(), artist: artist.clone(), album: album.to_string(),
            year, track, disc: None,
        };
        if let Err(e) = tagger::write_metadata(&path, &meta, cover.as_deref(), embed_text) {
            notes.push(e);
        }
    }
    let mut warnings: Vec<String> = Vec::new();
    if let Some(w) = dir_warning { warnings.push(w); }
    warnings.extend(notes);
    let warning = warnings.join("；");
    Ok(json!({
        "path": path.to_string_lossy(),
        "lrc": if want_sidecar && !lyric_text.is_empty() { Some(lrc_path.to_string_lossy().to_string()) } else { None },
        "size": received,
        "quality": actual_quality,
        "requested_quality": requested_quality,
        "level": actual_quality,
        "label": netease_quality_display(&actual_quality, url_info["sr"].as_u64().unwrap_or(0) as u32, &typ),
        "degraded": actual_quality != requested_quality,
        "dir_fallback": dir_fallback,
        "type": typ,
        "br": url_info["br"],
        "sr": url_info["sr"],
        "warning": warning,
    }))
}

#[tauri::command]
async fn play_url(
    state: State<'_, AppState>,
    source: String,
    key: String,
    quality: Option<String>,
    media_mid: Option<String>,
) -> Result<Value, String> {
    let settings = load_settings();
    if source == "qq" {
        let cred = qq_of(&state)?;
        let requested = quality.unwrap_or(settings.qq_quality);
        let mm = media_mid.unwrap_or_default();
        let info = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            qqmusic::song_url_info(&state.client, &cred, &key, &mm, &requested, true),
        ).await.map_err(|_| "获取音质超时，请稍后重试".to_string())??;
        let actual = info["quality"].as_str().unwrap_or("").to_string();
        Ok(json!({
            "url": info["url"],
            "quality": actual,
            "requested": requested,
            "degraded": actual != requested,
            "label": qq_quality_display(&actual),
        }))
    } else {
        let id: i64 = key.parse().map_err(|_| "无效歌曲 ID".to_string())?;
        let requested = quality.unwrap_or(settings.netease_quality);
        let info = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            netease::song_url_with_fallback(&state.client, id, &requested, &cookie_of(&state)),
        ).await.map_err(|_| "获取音质超时，请稍后重试".to_string())??;
        let url = info["url"].as_str().filter(|s| !s.is_empty()).map(|s| s.to_string()).ok_or_else(|| "无可用播放链接".to_string())?;
        let actual = info["level"].as_str().filter(|s| !s.is_empty()).unwrap_or(&requested).to_string();
        let sr = info["sr"].as_u64().unwrap_or(0) as u32;
        let typ = info["type"].as_str().unwrap_or("");
        Ok(json!({
            "url": url,
            "quality": actual,
            "sr": sr,
            "type": typ,
            "requested": requested,
            "degraded": actual != requested,
            "label": netease_quality_display(&actual, sr, typ),
        }))
    }
}

#[tauri::command]
async fn get_lyrics(state: State<'_, AppState>, source: String, key: String) -> Result<String, String> {
    if source == "qq" {
        let cred = qq_of(&state)?;
        let (o, t) = qqmusic::lyric(&state.client, &cred, &key).await?;
        Ok(merge_bilingual(&o, &t))
    } else {
        let id: i64 = key.parse().map_err(|_| "无效歌曲 ID".to_string())?;
        let (o, t) = netease::lyric(&state.client, id, &cookie_of(&state)).await?;
        Ok(merge_bilingual(&o, &t))
    }
}

#[tauri::command]
async fn get_rich_lyrics(state: State<'_, AppState>, source: String, key: String) -> Result<Value, String> {
    if source == "qq" {
        let cred = qq_of(&state)?;
        qqmusic::lyric_rich(&state.client, &cred, &key).await
    } else {
        let id: i64 = key.parse().map_err(|_| "无效歌曲 ID".to_string())?;
        netease::lyric_rich(&state.client, id, &cookie_of(&state)).await
    }
}

#[tauri::command]
async fn fetch_cover(state: State<'_, AppState>, url: String) -> Result<String, String> {
    let url = url.trim();
    if url.is_empty() { return Err("无封面".into()); }
    let builder = state.client.get(url).header("User-Agent", "Mozilla/5.0").header("Accept", "image/avif,image/webp,image/apng,image/*,*/*;q=0.8");
    let resp = netease::send_retry(builder, "获取封面失败").await?;
    if !resp.status().is_success() {
        return Err(format!("封面请求失败: HTTP {}", resp.status()));
    }
    let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let bytes = resp.bytes().await.map_err(|e| format!("读取封面失败: {e}"))?;
    if bytes.len() > 8 * 1024 * 1024 { return Err("封面文件过大".into()); }
    let mime = if ct.starts_with("image/") {
        ct.split(';').next().unwrap_or("image/jpeg").trim().to_string()
    } else if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        "image/png".into()
    } else {
        "image/jpeg".into()
    };
    Ok(format!("data:{mime};base64,{}", netease::b64(&bytes)))
}

// ==================== QQ Music ====================

#[tauri::command]
async fn qq_login_start(state: State<'_, AppState>, kind: String) -> Result<Value, String> {
    match kind.as_str() {
        "wx" => {
            let (session, img) = qqmusic::wx_start().await?;
            let id = session.uuid.clone();
            *state.qq_login.lock().unwrap() = Some(QqLoginSession::Wx(session));
            Ok(json!({"id": id, "image": format!("data:image/jpeg;base64,{}", netease::b64(&img))}))
        }
        "qq" => {
            let (session, img) = qqmusic::qq_qr_start().await?;
            *state.qq_login.lock().unwrap() = Some(QqLoginSession::Qr(session));
            Ok(json!({"id": "qq", "image": format!("data:image/png;base64,{}", netease::b64(&img))}))
        }
        _ => Err("不支持的 QQ 登录方式".into()),
    }
}

#[tauri::command]
async fn qq_login_poll(state: State<'_, AppState>, kind: String) -> Result<Value, String> {
    let session = state.qq_login.lock().unwrap().take().ok_or_else(|| "QQ 登录会话已失效，请刷新二维码".to_string())?;
    let result = match (&session, kind.as_str()) {
        (QqLoginSession::Wx(s), "wx") => qqmusic::wx_poll(s).await,
        (QqLoginSession::Qr(s), "qq") => qqmusic::qq_qr_poll(s).await,
        _ => return Err("QQ 登录会话类型不匹配".into()),
    };
    match result {
        Ok((code, msg, cred_json)) => {
            if code == 803 {
                if let Some(raw) = cred_json {
                    let cred = qqmusic::QqCred::from_json(&raw)?;
                    store::save_qq_session(&cred.raw_json)?;
                    *state.qq.lock().unwrap() = Some(cred);
                    return Ok(json!({"code": 803, "message": msg, "logged_in": true}));
                }
                return Err("QQ 登录未返回凭证".into());
            }
            if code != 800 && code != 403 {
                *state.qq_login.lock().unwrap() = Some(session);
            }
            Ok(json!({"code": code, "message": msg, "logged_in": false}))
        }
        Err(e) => Err(e),
    }
}

#[tauri::command]
async fn qq_import(state: State<'_, AppState>, json_text: String) -> Result<Value, String> {
    let cred = qqmusic::QqCred::from_json(&json_text)?;
    let vip = qqmusic::vip(&state.client, &cred).await?;
    store::save_qq_session(&cred.raw_json)?;
    *state.qq.lock().unwrap() = Some(cred);
    Ok(json!({"ok": true, "vip": vip}))
}

#[tauri::command]
async fn qq_status(state: State<'_, AppState>) -> Result<Value, String> {
    let cred = match state.qq.lock().unwrap().clone() {
        Some(c) => c,
        None => return Ok(json!({"logged_in": false})),
    };
    let vip = qqmusic::vip(&state.client, &cred).await?;
    let info = qqmusic::user_info(&state.client, &cred).await.unwrap_or(Value::Null);
    Ok(json!({
        "logged_in": true,
        "musicid": cred.str_musicid,
        "nickname": info["nickname"].as_str().filter(|s| !s.is_empty()).unwrap_or("QQ 音乐用户"),
        "avatar": info["avatar"],
        "vip": vip,
    }))
}

#[tauri::command]
fn qq_logout(state: State<'_, AppState>) -> Value {
    store::clear_qq_session();
    *state.qq.lock().unwrap() = None;
    json!({"ok": true})
}

#[tauri::command]
async fn qq_search(state: State<'_, AppState>, keyword: String, limit: Option<usize>) -> Result<Vec<Value>, String> {
    let cred = qq_of(&state)?;
    qqmusic::search(&state.client, &cred, &keyword, limit.unwrap_or(30)).await
}

#[tauri::command]
async fn qq_daily(state: State<'_, AppState>) -> Result<Value, String> {
    let cred = qq_of(&state)?;
    qqmusic::daily_songs(&state.client, &cred).await
}

#[tauri::command]
async fn qq_liked(state: State<'_, AppState>) -> Result<Vec<Value>, String> {
    let cred = qq_of(&state)?;
    qqmusic::liked(&state.client, &cred).await
}

#[tauri::command]
async fn qq_set_like(state: State<'_, AppState>, mid: String, song_id: Option<i64>, liked: bool) -> Result<Value, String> {
    let cred = qq_of(&state)?;
    let sid = song_id.unwrap_or(0);
    qqmusic::set_like(&state.client, &cred, sid, &mid, liked).await?;
    Ok(json!({"ok": true, "mid": mid, "song_id": sid, "liked": liked}))
}

#[tauri::command]
async fn qq_playlists(state: State<'_, AppState>) -> Result<Vec<Value>, String> {
    let cred = qq_of(&state)?;
    qqmusic::playlists(&state.client, &cred).await
}

#[tauri::command]
async fn qq_playlist_tracks(state: State<'_, AppState>, id: i64) -> Result<Vec<Value>, String> {
    let cred = qq_of(&state)?;
    qqmusic::playlist_tracks(&state.client, &cred, id).await
}

#[tauri::command]
async fn qq_resolve(state: State<'_, AppState>, input: String) -> Result<Value, String> {
    let cred = qq_of(&state)?;
    let t = input.trim();
    let re_mid = Regex::new(r"songmid=([A-Za-z0-9]+)").unwrap();
    let re_id = Regex::new(r"songid=(\d+)").unwrap();
    let detail = if let Some(c) = re_mid.captures(t) {
        qqmusic::detail(&state.client, &cred, &c[1]).await?
    } else if let Some(c) = re_id.captures(t) {
        let sid: i64 = c[1].parse().unwrap_or(0);
        let d = qqmusic::call(&state.client, &cred, "music.pf_song_detail_svr", "get_song_detail_yqq", json!({"song_id": sid})).await?;
        d["track_info"].clone()
    } else if t.chars().all(|c| c.is_ascii_digit()) {
        let sid: i64 = t.parse().unwrap_or(0);
        let d = qqmusic::call(&state.client, &cred, "music.pf_song_detail_svr", "get_song_detail_yqq", json!({"song_id": sid})).await?;
        d["track_info"].clone()
    } else {
        qqmusic::detail(&state.client, &cred, t).await?
    };
    if detail.is_null() { return Err("QQ 歌曲不存在".into()); }
    Ok(qqmusic::normalize(&detail))
}

#[tauri::command]
async fn qq_download(
    app: AppHandle,
    state: State<'_, AppState>,
    mid: String,
) -> Result<Value, String> {
    let _guard = DownloadGuard::acquire(&app);
    let mut settings = load_settings();
    let requested_quality = settings.qq_quality.clone();
    let write_metadata = settings.qq_metadata;
    let want_sidecar = settings.qq_lyrics;
    let want_embed = settings.qq_embed_lyrics;
    let cred = qq_of(&state)?;
    let raw = qqmusic::detail(&state.client, &cred, &mid).await?;
    let media_mid = raw["file"]["media_mid"].as_str().filter(|s| !s.is_empty()).unwrap_or(&mid).to_string();
    // Resolve the link through the same fixed vkey path as playback and
    // verify the CDN really serves audio before downloading the whole file.
    let info = qqmusic::song_url_info_verified(&state.client, &cred, &mid, &media_mid, &requested_quality, false).await?;
    let url = info["url"].as_str().unwrap_or("").to_string();
    if url.is_empty() { return Err("无可用直链".into()); }
    let actual_quality = info["quality"].as_str().unwrap_or(&requested_quality).to_string();
    let ext = info["ext"].as_str().unwrap_or_else(|| qqmusic::quality_ext(&actual_quality));
    let title = raw["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("未知歌曲");
    let artist = raw["singer"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join("/")).unwrap_or_default();
    let album = raw["album"]["name"].as_str().filter(|s| !s.is_empty())
        .or_else(|| raw["album"]["title"].as_str()).unwrap_or("");
    let expected_size = qqmusic::expected_size(&raw, &actual_quality);
    let base = format_song_name(&settings.qq_naming, title, &artist);
    let (dir, dir_warning) = resolve_download_dir(&mut settings, true);
    let dir_fallback = dir_warning.is_some();
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建下载目录: {e}"))?;
    let part = unique_part_path(&dir, ext);
    let resp = netease::send_retry(state.client.get(&url).header("User-Agent", "Mozilla/5.0").header("Referer", "https://y.qq.com/"), "下载请求失败").await?;
    if !resp.status().is_success() { return Err(format!("下载失败: HTTP {}", resp.status())); }
    if let Some(ct) = resp.headers().get("content-type").and_then(|v| v.to_str().ok()) {
        let ct_l = ct.to_ascii_lowercase();
        if ct_l.starts_with("text/") || ct_l.contains("json") || ct_l.contains("html") {
            return Err(format!("下载失败：链接返回非音频内容（{ct}）"));
        }
    }
    let http_size = resp.content_length().filter(|v| *v > 0);
    if let (Some(exp), Some(got)) = (expected_size, http_size) {
        if exp != got {
            return Err(format!("音频文件大小与歌曲信息不一致（期望 {} 字节，实际 {} 字节）", exp, got));
        }
    }
    let total = http_size.or(expected_size).unwrap_or(0);
    if let Err(e) = check_disk_space(&dir, total) {
        let _ = app.emit("download-progress", json!({"mid": mid, "title": title, "error": e}));
        return Err(e);
    }
    use std::io::Write;
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut stream = resp.bytes_stream();
    let mut received: u64 = 0;
    let mut next_disk_check: u64 = 1024 * 1024;
    let mut last_emit = std::time::Instant::now();
    let mut last_emitted: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => { drop(file); let _ = std::fs::remove_file(&part); return Err(format!("下载中断: {e}")); }
        };
        if let Err(e) = file.write_all(&bytes) {
            drop(file); let _ = std::fs::remove_file(&part);
            return Err(format!("写入失败（可能磁盘空间不足）: {e}"));
        }
        received += bytes.len() as u64;
        if received >= next_disk_check {
            next_disk_check = received + 1024 * 1024;
            let remaining = total.saturating_sub(received);
            if let Err(e) = check_disk_space(&dir, remaining) {
                drop(file);
                let _ = std::fs::remove_file(&part);
                let _ = app.emit("download-progress", json!({"mid": mid, "title": title, "error": e}));
                return Err(e);
            }
        }
        let pct = if total > 0 { (received as f64 / total as f64 * 100.0) as u32 } else { 0 };
        if received >= total || last_emit.elapsed().as_millis() >= 100 {
            last_emit = std::time::Instant::now();
            last_emitted = received;
            let _ = app.emit("download-progress", json!({"mid": mid, "title": title, "received": received, "total": total, "percent": pct}));
        }
    }
    if last_emitted != received {
        let _ = app.emit("download-progress", json!({"mid": mid, "title": title, "received": received, "total": total, "percent": if total > 0 { 100 } else { 0 }}));
    }
    drop(file);
    if received == 0 {
        let _ = std::fs::remove_file(&part);
        return Err("下载失败：未收到音频数据".into());
    }
    let expected_total = expected_size.or(http_size);
    if let Some(exp) = expected_total {
        if received != exp {
            let _ = std::fs::remove_file(&part);
            return Err(format!("下载不完整：期望 {} 字节，实际 {} 字节", exp, received));
        }
    }
    let path = finalize_download(&part, &dir, &base, ext)?;
    if lofty_supported_ext(ext) {
        if let Err(e) = tagger::validate_audio(&path) {
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
    }
    let mut notes: Vec<String> = Vec::new();
    let want_lyrics = want_sidecar || want_embed;
    let mut lyric_text = String::new();
    if want_lyrics {
        match qqmusic::lyric(&state.client, &cred, &mid).await {
            Ok((orig, trans)) => {
                if !orig.trim().is_empty() { lyric_text = merge_bilingual(&orig, &trans); }
                else { notes.push("未找到歌词".into()); }
            }
            Err(e) => notes.push(format!("歌词获取失败: {e}")),
        }
    }
    let lrc_path = path.with_extension("lrc");
    if want_sidecar && !lyric_text.is_empty() {
        std::fs::write(&lrc_path, &lyric_text).map_err(|e| e.to_string())?;
    }
    let embed_text = if want_embed && !lyric_text.is_empty() { Some(lyric_text.as_str()) } else { None };
    if write_metadata || embed_text.is_some() {
        let cover = if write_metadata {
            // Fetch the highest-quality QQ cover available (R1200/R800 fallback
            // to R500), then normalize to exactly 500×500 JPEG before embedding.
            let mut candidates: Vec<String> = Vec::new();
            for size in [1200u32, 800, 500] {
                let u = qqmusic::cover_url(&raw, size);
                if !u.is_empty() && !candidates.contains(&u) { candidates.push(u); }
            }
            if candidates.is_empty() {
                notes.push("缺少封面地址".into());
                None
            } else {
                let mut last_err = String::new();
                let mut picked: Option<Vec<u8>> = None;
                for u in candidates {
                    match fetch_cover_bytes(&state.client, &u, Some("https://y.qq.com/")).await {
                        Ok(bytes) => match tagger::ensure_cover_jpeg(&bytes, 500, 88) {
                            Ok(jpeg) => { picked = Some(jpeg); break; }
                            Err(e) => last_err = e,
                        },
                        Err(e) => last_err = e,
                    }
                }
                if picked.is_none() {
                    notes.push(if last_err.is_empty() { "封面获取失败".into() } else { last_err });
                }
                picked
            }
        } else { None };
        let year = raw["time_public"].as_str().filter(|s| !s.is_empty())
            .or_else(|| raw["album"]["time_public"].as_str())
            .and_then(|s| s.get(0..4)).and_then(|s| s.parse::<u32>().ok());
        let track = raw["index_album"].as_u64().filter(|v| *v > 0).map(|v| v as u32);
        let disc = raw["index_cd"].as_u64().filter(|v| *v > 0).map(|v| v as u32);
        let meta = tagger::SongMeta { title: title.into(), artist: artist.clone(), album: album.into(), year, track, disc };
        if let Err(e) = tagger::write_metadata(&path, &meta, cover.as_deref(), embed_text) {
            notes.push(e);
        }
    }
    let mut warnings: Vec<String> = Vec::new();
    if let Some(w) = dir_warning { warnings.push(w); }
    warnings.extend(notes);
    let warning = warnings.join("；");
    Ok(json!({
        "path": path.to_string_lossy(),
        "lrc": if want_sidecar && !lyric_text.is_empty() { Some(lrc_path.to_string_lossy().to_string()) } else { None },
        "size": received,
        "quality": actual_quality,
        "requested_quality": requested_quality,
        "label": qq_quality_display(&actual_quality),
        "degraded": actual_quality != requested_quality,
        "dir_fallback": dir_fallback,
        "warning": warning
    }))
}

fn selftest() {
    if let Ok(p) = std::env::var("MUSIC_HUB_TAGTEST") {
        let cover = std::env::var("MUSIC_HUB_TAGCOVER").ok().and_then(|c| std::fs::read(c).ok());
        let meta = tagger::SongMeta {
            title: "Tag Test".into(), artist: "MusicHub".into(), album: "Self Test".into(),
            year: Some(2026), track: Some(3), disc: Some(1),
        };
        let r = tagger::write_metadata(std::path::Path::new(&p), &meta, cover.as_deref(), Some("[00:00.00]测试歌词\n"));
        println!("tagtest: {:?}", r);
    }
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    rt.block_on(async {
        let client = netease::http_client();
        match netease::qr_key(&client).await {
            Ok(k) => println!("qr_key: OK(len={})", k.len()),
            Err(e) => println!("qr_key: ERR {e}"),
        }
        let cookie = store::load_session().unwrap_or_default();
        println!("session_loaded: {}", !cookie.is_empty());
        match netease::account(&client, &cookie).await {
            Ok(a) => println!("account: logged_in={} uid={} nick={} vip={} level={}", a["logged_in"], a["uid"], a["nickname"], a["vip_type"], a["vip_level"]),
            Err(e) => println!("account: ERR {e}"),
        }
        match netease::search(&client, "晴天 周杰伦", 3, &cookie).await {
            Ok(v) => {
                println!("search: {} -> {:?}", v.len(), v.first().map(|x| (&x["name"], &x["artist"])));
                for s in v.iter().take(3) {
                    if let Some(id) = s["id"].as_i64() {
                        match netease::song_url_with_fallback(&client, id, "jymaster", &cookie).await {
                            Ok(info) => println!("ne_fallback: id={} name={:?} requested={} level={} type={}", id, s["name"], info["requested"], info["level"], info["type"]),
                            Err(e) => println!("ne_fallback: id={} ERR {e}", id),
                        }
                    }
                }
            }
            Err(e) => println!("search: ERR {e}"),
        }
        match netease::daily_songs(&client, &cookie).await {
            Ok(v) => println!("daily: {}", v.len()),
            Err(e) => println!("daily: ERR {e}"),
        }
        match netease::song_url(&client, 1345508968, "jyeffect", &cookie).await {
            Ok(v) => println!("song_url: OK type={} level={} sr={}", v["type"], v["level"], v["sr"]),
            Err(e) => println!("song_url: ERR {e}"),
        }
        match netease::song_url_with_fallback(&client, 1345508968, "jymaster", &cookie).await {
            Ok(v) => println!("song_url_fallback(jymaster): requested={} level={} type={} sr={}", v["requested"], v["level"], v["type"], v["sr"]),
            Err(e) => println!("song_url_fallback: ERR {e}"),
        }
        println!("naming default: {} | custom: {}", format_song_name("{title} - {artist}", "晴天", "周杰伦"), format_song_name("{artist} - {title}", "晴天", "周杰伦"));
        println!("disk_free(temp): {} | huge_check: {:?}", free_space_bytes(&std::env::temp_dir()).map(fmt_size).unwrap_or_default(), check_disk_space(&std::env::temp_dir(), u64::MAX));
        match netease::lyric(&client, 1345508968, &cookie).await {
            Ok((a, b)) => println!("lyric: orig={} trans={}", a.len(), b.len()),
            Err(e) => println!("lyric: ERR {e}"),
        }
        match netease::lyric_rich(&client, 1901371647, &cookie).await {
            Ok(v) => println!("ne_lyric_rich(1901371647): lines={} word_timed={} first={:?}", v["lines"].as_array().map(|a| a.len()).unwrap_or(0), v["word_timed"], v["lines"].as_array().and_then(|a| a.iter().find(|l| l["words"].as_array().map(|w| !w.is_empty()).unwrap_or(false))).map(|l| (&l["text"], l["words"].as_array().map(|w| w.len()).unwrap_or(0)))),
            Err(e) => println!("ne_lyric_rich: ERR {e}"),
        }
        match netease::account(&client, &cookie).await {
            Ok(a) if a["logged_in"].as_bool() == Some(true) => {
                let uid = a["uid"].as_i64().unwrap_or(0);
                match netease::liked_ids(&client, uid, &cookie).await {
                    Ok(ids) => println!("liked_ids: {}", ids.len()),
                    Err(e) => println!("liked_ids: ERR {e}"),
                }
                match netease::liked_songs(&client, uid, &cookie).await {
                    Ok(v) => println!("liked_songs: {} first={:?} last={:?}", v.len(), v.first().map(|x| (&x["name"], &x["artist"])), v.last().map(|x| (&x["name"], &x["id"]))),
                    Err(e) => println!("liked_songs: ERR {e}"),
                }
                match netease::playlists(&client, uid, &cookie).await {
                    Ok(pls) => {
                        println!("playlists: {} first={:?}", pls.len(), pls.first().map(|p| (&p["name"], &p["count"])));
                        if let Some(p) = pls.iter().find(|p| p["count"].as_i64().unwrap_or(9999) < 50).or_else(|| pls.first()) {
                            if let Some(id) = p["id"].as_i64() {
                                match netease::playlist_tracks(&client, id, &cookie).await {
                                    Ok(t) => println!("playlist_tracks({}): {}", p["name"], t.len()),
                                    Err(e) => println!("playlist_tracks: ERR {e}"),
                                }
                            }
                        }
                    }
                    Err(e) => println!("playlists: ERR {e}"),
                }
            }
            _ => {}
        }
        match netease::qr_key(&client).await {
            Ok(k) => match netease::qr_poll(&client, &k).await {
                Ok(r) => println!("app_qr_poll: code={} msg={}", r.code, r.message),
                Err(e) => println!("app_qr_poll: ERR {e}"),
            },
            Err(_) => {}
        }
        match netease::wx_start().await {
            Ok(w) => {
                println!("wx_qr: image_bytes={} uuid={}", w.image.len(), w.session.uuid);
                match netease::wx_poll(&w.session).await {
                    Ok(r) => println!("wx_poll: code={} msg={}", r.code, r.message),
                    Err(e) => println!("wx_poll: ERR {e}"),
                }
            }
            Err(e) => println!("wx_qr: ERR {e}"),
        }
        if let Ok(raw_qq) = store::load_qq_session() {
            if let Ok(cred) = qqmusic::QqCred::from_json(&raw_qq) {
                match qqmusic::vip(&client, &cred).await {
                    Ok(v) => println!("qq_vip: svip={} level={} overdate={}", v["svip"], v["level"], v["overdate"]),
                    Err(e) => println!("qq_vip: ERR {e}"),
                }
                match qqmusic::user_info(&client, &cred).await {
                    Ok(u) => println!("qq_user: nick={} avatar={}", u["nickname"], !u["avatar"].as_str().unwrap_or("").is_empty()),
                    Err(e) => println!("qq_user: ERR {e}"),
                }
                match qqmusic::search(&client, &cred, "晴天 周杰伦", 3).await {
                    Ok(v) => println!("qq_search: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["mid"]))),
                    Err(e) => println!("qq_search: ERR {e}"),
                }
                match qqmusic::liked(&client, &cred).await {
                    Ok(v) => {
                        println!("qq_liked: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["mid"])));
                        for s in v.iter().take(3) {
                            if let Some(mid) = s["mid"].as_str() {
                                let mm = s["media_mid"].as_str().unwrap_or(mid);
                                match qqmusic::song_url_info(&client, &cred, mid, mm, "AI00", false).await {
                                    Ok(info) => println!("qq_fallback: mid={} name={:?} requested={} quality={} ext={} degraded={}", mid, s["name"], info["requested"], info["quality"], info["ext"], info["degraded"]),
                                    Err(e) => println!("qq_fallback: mid={} ERR {e}", mid),
                                }
                            }
                        }
                    }
                    Err(e) => println!("qq_liked: ERR {e}"),
                }
                match qqmusic::daily_songs(&client, &cred).await {
                    Ok(v) => println!("qq_daily: title={} playlist={} songs={} first={:?}", v["title"], v["playlist_id"], v["songs"].as_array().map(|a| a.len()).unwrap_or(0), v["songs"].as_array().and_then(|a| a.first()).map(|x| (&x["name"], &x["mid"]))),
                    Err(e) => println!("qq_daily: ERR {e}"),
                }
                match qqmusic::playlists(&client, &cred).await {
                    Ok(v) => {
                        println!("qq_playlists: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["count"])));
                        if let Some(p) = v.first() {
                            if let Some(tid) = p["id"].as_i64() {
                                match qqmusic::playlist_tracks(&client, &cred, tid).await {
                                    Ok(t) => println!("qq_playlist_tracks: {}", t.len()),
                                    Err(e) => println!("qq_playlist_tracks: ERR {e}"),
                                }
                            }
                        }
                    }
                    Err(e) => println!("qq_playlists: ERR {e}"),
                }
                match qqmusic::song_url(&client, &cred, "0039MnYb0qxYhV", "AI00").await {
                    Ok(u) => println!("qq_song_url: OK len={}", u.len()),
                    Err(e) => println!("qq_song_url: ERR {e}"),
                }
                match qqmusic::song_url_info(&client, &cred, "0039MnYb0qxYhV", "0039MnYb0qxYhV", "AI00", false).await {
                    Ok(v) => println!("qq_song_url_info: requested={} quality={} ext={} degraded={}", v["requested"], v["quality"], v["ext"], v["degraded"]),
                    Err(e) => println!("qq_song_url_info: ERR {e}"),
                }
                match qqmusic::lyric(&client, &cred, "0039MnYb0qxYhV").await {
                    Ok((a, b)) => println!("qq_lyric: orig={} trans={} head={:?}", a.len(), b.len(), a.lines().take(2).collect::<Vec<_>>()),
                    Err(e) => println!("qq_lyric: ERR {e}"),
                }
                match qqmusic::lyric_rich(&client, &cred, "0039MnYb0qxYhV").await {
                    Ok(v) => println!("qq_lyric_rich: lines={} word_timed={} first={:?}", v["lines"].as_array().map(|a| a.len()).unwrap_or(0), v["word_timed"], v["lines"].as_array().and_then(|a| a.iter().find(|l| l["words"].as_array().map(|w| !w.is_empty()).unwrap_or(false))).map(|l| (&l["text"], l["words"].as_array().map(|w| w.len()).unwrap_or(0)))),
                    Err(e) => println!("qq_lyric_rich: ERR {e}"),
                }
                match qqmusic::wx_start().await {
                    Ok((s, img)) => {
                        println!("qq_wx_qr: image={} uuid={}", img.len(), s.uuid);
                        match qqmusic::wx_poll(&s).await { Ok((c, m, _)) => println!("qq_wx_poll: code={c} msg={m}"), Err(e) => println!("qq_wx_poll: ERR {e}") }
                    }
                    Err(e) => println!("qq_wx_qr: ERR {e}"),
                }
                match qqmusic::qq_qr_start().await {
                    Ok((s, img)) => {
                        println!("qq_qr_qr: image={} qrsig_len={}", img.len(), s.qrsig.len());
                        match qqmusic::qq_qr_poll(&s).await { Ok((c, m, _)) => println!("qq_qr_poll: code={c} msg={m}"), Err(e) => println!("qq_qr_poll: ERR {e}") }
                    }
                    Err(e) => println!("qq_qr_qr: ERR {e}"),
                }
            }
        }
        if std::env::var("MUSIC_HUB_DOWNLOADTEST").ok().as_deref() == Some("1") {
            let sid = 1345508968i64;
            match (netease::raw_song_detail(&client, sid, &cookie).await, netease::song_url(&client, sid, "standard", &cookie).await) {
                (Ok(raw), Ok(u)) => {
                    let url = u["url"].as_str().unwrap_or("");
                    match client.get(url).header("User-Agent", "Mozilla/5.0").send().await {
                        Ok(r) => match r.bytes().await {
                            Ok(bytes) => {
                                let path = std::env::temp_dir().join("musichub_selftest_download.mp3");
                                std::fs::write(&path, &bytes).ok();
                                let (orig, trans) = netease::lyric(&client, sid, &cookie).await.unwrap_or_default();
                                let lyric = merge_bilingual(&orig, &trans);
                                let pic = raw["al"]["picUrl"].as_str().unwrap_or("");
                                let cover = if pic.is_empty() { None } else {
                                    match client.get(pic).send().await {
                                        Ok(r) => r.bytes().await.ok().map(|b| b.to_vec()),
                                        Err(_) => None,
                                    }
                                };
                                let ms = raw["publishTime"].as_i64().or_else(|| raw["al"]["publishTime"].as_i64()).unwrap_or(0);
                                let year = if ms > 0 { chrono::DateTime::from_timestamp(ms / 1000, 0).map(|d| chrono::Datelike::year(&d) as u32) } else { None };
                                let meta = tagger::SongMeta {
                                    title: raw["name"].as_str().unwrap_or("").into(),
                                    artist: raw["ar"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join("/")).unwrap_or_default(),
                                    album: raw["al"]["name"].as_str().unwrap_or("").into(),
                                    year, track: raw["no"].as_u64().map(|v| v as u32), disc: None,
                                };
                                let res = tagger::write_metadata(&path, &meta, cover.as_deref(), Some(&lyric));
                                println!("download_test: bytes={} path={} lyric_chars={} cover={} tag={:?}", bytes.len(), path.display(), lyric.len(), cover.is_some(), res);
                            }
                            Err(e) => println!("download_test: bytes ERR {e}"),
                        },
                        Err(e) => println!("download_test: HTTP ERR {e}"),
                    }
                }
                _ => println!("download_test: detail/url ERR"),
            }
        }
    });
}

/// Ask WebView2/Chromium to composite on the high-performance (discrete) GPU
/// whenever one is available, falling back to the integrated GPU otherwise.
/// GPU rasterization is enabled so transforms/opacity animations stay on the
/// compositor instead of repainting on the CPU.  Any externally supplied
/// WebView2 arguments (for example debugging flags) are preserved.
fn configure_webview_gpu() {
    const GPU_FLAGS: [&str; 2] = ["--force_high_performance_gpu", "--enable-gpu-rasterization"];
    let existing = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").unwrap_or_default();
    let mut args = existing.trim().to_string();
    for flag in GPU_FLAGS {
        if !args.split_whitespace().any(|a| a == flag) {
            if !args.is_empty() { args.push(' '); }
            args.push_str(flag);
        }
    }
    std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", args);
}

fn main() {
    if std::env::var("MUSIC_HUB_SELFTEST").ok().as_deref() == Some("1") {
        selftest();
        return;
    }
    configure_webview_gpu();
    register_app_identity();
    if let Err(e) = ensure_start_menu_shortcut() {
        eprintln!("MusicHub Start Menu shortcut failed: {e}");
    }
    let cookie = store::load_session().ok().filter(|s| !s.trim().is_empty());
    let qq_cred = store::load_qq_session().ok().and_then(|s| qqmusic::QqCred::from_json(&s).ok());
    let smtc: std::sync::Arc<Mutex<Option<SmtcHandle>>> = std::sync::Arc::new(Mutex::new(None));
    let smtc_for_setup = smtc.clone();
    tauri::Builder::default()
        .manage(AppState {
            cookie: Mutex::new(cookie),
            uid: Mutex::new(None),
            account_cache: Mutex::new(None),
            wx: Mutex::new(None),
            qq: Mutex::new(qq_cred),
            qq_login: Mutex::new(None),
            download_hold: Mutex::new(None),
            smtc,
            client: netease::http_client(),
        })
        .setup(move |app| {
            // Fit the initial window to the current monitor in logical pixels so
            // high-DPI scaling and small/portrait screens never push it off-screen.
            if let Some(window) = app.get_webview_window("main") {
                let monitor = window.current_monitor().ok().flatten()
                    .or_else(|| window.primary_monitor().ok().flatten());
                if let Some(monitor) = monitor {
                    let scale = monitor.scale_factor().max(1.0);
                    let sw = monitor.size().width as f64 / scale;
                    let sh = monitor.size().height as f64 / scale;
                    let w = (sw * 0.92).min(1180.0).max(360.0_f64.min(sw));
                    let h = (sh * 0.86).min(780.0).max(340.0_f64.min(sh));
                    let _ = window.set_size(tauri::LogicalSize::new(w, h));
                    let _ = window.center();
                }
                if let Ok(hwnd) = window.hwnd() {
                    match init_smtc(windows::Win32::Foundation::HWND(hwnd.0), app.handle().clone()) {
                        Ok(controls) => {
                            *smtc_for_setup.lock().unwrap() = Some(SmtcHandle { controls, last_meta: String::new() });
                        }
                        Err(e) => eprintln!("MusicHub SMTC init failed: {e}"),
                    }
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let active = ACTIVE_DOWNLOADS.load(Ordering::SeqCst);
                if active > 0 && !FORCE_CLOSE.load(Ordering::SeqCst) {
                    api.prevent_close();
                    let _ = window.emit("close-blocked", json!({"active": active}));
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            session_status, start_login, poll_login, logout,
            get_liked, get_playlists, get_ne_library, ne_set_like, get_playlist_tracks, get_daily, search_songs, resolve_song,
            download_song, get_settings, get_default_dirs, save_settings, play_url, get_lyrics, get_rich_lyrics, fetch_cover,
            begin_download_hold, end_download_hold, force_close_app, toggle_fullscreen, smtc_update, app_version,
            qq_import, qq_status, qq_logout, qq_search, qq_daily, qq_liked, qq_set_like, qq_playlists, qq_playlist_tracks, qq_resolve, qq_download,
            qq_login_start, qq_login_poll
        ])
        .run(tauri::generate_context!())
        .expect("error while running MusicHub");
}
