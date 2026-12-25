#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod crypto;
mod lyrics;
mod media;
mod netease;
mod qqmusic;
mod qrc;
mod store;
mod tagger;

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::watch;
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

// ==================== Global media keys & taskbar thumbnail toolbar ====================

static MEDIA_KEY_APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();
static TASKBAR_BUTTON_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static TASKBAR_OLD_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_MAIN_HWND: AtomicUsize = AtomicUsize::new(0);
static WINDOW_TITLE: Mutex<String> = Mutex::new(String::new());
static TASKBAR_COVER_GEN: AtomicU64 = AtomicU64::new(0);
static TASKBAR_COVER_REQ: Mutex<String> = Mutex::new(String::new());
static TASKBAR_COVER: Mutex<Option<image::RgbaImage>> = Mutex::new(None);
static DEFAULT_COVER_ART: std::sync::OnceLock<image::RgbaImage> = std::sync::OnceLock::new();

fn emit_media_command(action: &str) {
    if let Some(app) = MEDIA_KEY_APP.get() {
        let _ = app.emit("media-command", json!({"action": action}));
    }
}

/// Registers the four hardware media keys as system-wide hotkeys so HID /
/// Bluetooth headset / keyboard transport buttons control MusicHub ahead of
/// other players.  System hotkeys take priority over the media-key messages
/// that other players (such as QQ Music) listen to.  If a key is temporarily
/// owned elsewhere, registration is retried until it becomes free.
fn spawn_media_key_listener(app: AppHandle) {
    let _ = MEDIA_KEY_APP.set(app);
    let _ = std::thread::Builder::new()
        .name("musichub-media-keys".into())
        .spawn(|| {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                RegisterHotKey, MOD_NOREPEAT, VK_MEDIA_NEXT_TRACK, VK_MEDIA_PLAY_PAUSE,
                VK_MEDIA_PREV_TRACK, VK_MEDIA_STOP,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, TranslateMessage, MSG,
                PM_REMOVE, QS_ALLINPUT, WM_HOTKEY,
            };
            const HOTKEYS: [(i32, u16, &str); 4] = [
                (0x4D01, VK_MEDIA_PLAY_PAUSE, "toggle"),
                (0x4D02, VK_MEDIA_NEXT_TRACK, "next"),
                (0x4D03, VK_MEDIA_PREV_TRACK, "previous"),
                (0x4D04, VK_MEDIA_STOP, "pause"),
            ];
            let mut registered = [false; 4];
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            unsafe {
                // Ensure this thread owns a message queue before RegisterHotKey.
                let _ = PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, 0);
            }
            loop {
                for (i, &(id, vk, _)) in HOTKEYS.iter().enumerate() {
                    if !registered[i] {
                        let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), id, MOD_NOREPEAT, vk as u32) };
                        if ok != 0 { registered[i] = true; }
                    }
                }
                let any_missing = registered.iter().any(|r| !*r);
                let timeout = if any_missing { 2000 } else { u32::MAX };
                unsafe { let _ = MsgWaitForMultipleObjects(0, std::ptr::null(), 0, timeout, QS_ALLINPUT); }
                while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    if msg.message == WM_HOTKEY {
                        let id = msg.wParam as i32;
                        if let Some(&(_, _, action)) = HOTKEYS.iter().find(|(hid, _, _)| *hid == id) {
                            emit_media_command(action);
                        }
                    } else {
                        unsafe { TranslateMessage(&msg); DispatchMessageW(&msg); }
                    }
                }
            }
        });
}

struct TaskbarThumbs {
    taskbar: windows::Win32::UI::Shell::ITaskbarList3,
    hwnd: windows::Win32::Foundation::HWND,
    icon_prev: windows::Win32::UI::WindowsAndMessaging::HICON,
    icon_next: windows::Win32::UI::WindowsAndMessaging::HICON,
    icon_play: windows::Win32::UI::WindowsAndMessaging::HICON,
    icon_pause: windows::Win32::UI::WindowsAndMessaging::HICON,
    added: bool,
    playing: bool,
    has_media: bool,
}
unsafe impl Send for TaskbarThumbs {}

static TASKBAR_THUMBS: Mutex<Option<TaskbarThumbs>> = Mutex::new(None);

fn apps_use_light_theme() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut value as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    status.0 == 0 && value != 0
}

fn point_in_tri(x: f32, y: f32, p: [(f32, f32); 3]) -> bool {
    let sign = |ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32| (ax - cx) * (by - cy) - (bx - cx) * (ay - cy);
    let d1 = sign(x, y, p[0].0, p[0].1, p[1].0, p[1].1);
    let d2 = sign(x, y, p[1].0, p[1].1, p[2].0, p[2].1);
    let d3 = sign(x, y, p[2].0, p[2].1, p[0].0, p[0].1);
    let has_neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let has_pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(has_neg && has_pos)
}

fn create_glyph_icon(kind: u8, light: bool) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HGDIOBJ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};
    const SIZE: i32 = 32;
    let rgb: [u32; 3] = if light { [32, 32, 36] } else { [248, 248, 250] };
    let inside = |x: f32, y: f32| -> bool {
        match kind {
            0 => {
                let bar = x >= 3.5 && x <= 6.5 && y >= 6.0 && y <= 26.0;
                bar || point_in_tri(x, y, [(23.5, 5.0), (23.5, 27.0), (7.5, 16.0)])
            }
            1 => {
                let tri = point_in_tri(x, y, [(8.5, 5.0), (8.5, 27.0), (24.5, 16.0)]);
                let bar = x >= 25.5 && x <= 28.5 && y >= 6.0 && y <= 26.0;
                tri || bar
            }
            2 => point_in_tri(x, y, [(10.0, 5.0), (10.0, 27.0), (26.0, 16.0)]),
            _ => {
                (x >= 8.5 && x <= 13.0 && y >= 6.0 && y <= 26.0)
                    || (x >= 19.0 && x <= 23.5 && y >= 6.0 && y <= 26.0)
            }
        }
    };
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];
    for py in 0..SIZE {
        for px in 0..SIZE {
            let mut cov = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let x = px as f32 + (sx as f32 + 0.5) / 4.0;
                    let y = py as f32 + (sy as f32 + 0.5) / 4.0;
                    if inside(x, y) { cov += 1; }
                }
            }
            if cov > 0 {
                let a = cov * 255 / 16;
                let idx = ((py * SIZE + px) * 4) as usize;
                pixels[idx] = ((rgb[2] * a) / 255) as u8;
                pixels[idx + 1] = ((rgb[1] * a) / 255) as u8;
                pixels[idx + 2] = ((rgb[0] * a) / 255) as u8;
                pixels[idx + 3] = a as u8;
            }
        }
    }
    unsafe {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(color.0));
            return None;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        let zero_mask = [0u8; 256];
        let mask = CreateBitmap(SIZE, SIZE, 1, 1, Some(zero_mask.as_ptr() as *const core::ffi::c_void));
        let info = ICONINFO {
            fIcon: windows::core::BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon: Option<HICON> = CreateIconIndirect(&info).ok();
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        icon
    }
}

fn make_taskbar_buttons(st: &TaskbarThumbs) -> [windows::Win32::UI::Shell::THUMBBUTTON; 3] {
    use windows::Win32::UI::Shell::{
        THUMBBUTTON, THBF_DISABLED, THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP,
    };
    let flags = if st.has_media { THBF_ENABLED } else { THBF_DISABLED };
    let mask = THB_ICON | THB_FLAGS | THB_TOOLTIP;
    let mid_icon = if st.playing { st.icon_pause } else { st.icon_play };
    let mid_tip = if st.playing { "暂停" } else { "播放" };
    let items = [
        (1u32, st.icon_prev, "上一首"),
        (2u32, mid_icon, mid_tip),
        (3u32, st.icon_next, "下一首"),
    ];
    let mut buttons = [THUMBBUTTON::default(), THUMBBUTTON::default(), THUMBBUTTON::default()];
    for (i, (id, icon, tip)) in items.iter().enumerate() {
        buttons[i].dwMask = mask;
        buttons[i].iId = *id;
        buttons[i].iBitmap = 0;
        buttons[i].hIcon = *icon;
        buttons[i].dwFlags = flags;
        let mut buf = [0u16; 260];
        for (j, ch) in tip.encode_utf16().take(259).enumerate() { buf[j] = ch; }
        buttons[i].szTip = buf;
    }
    buttons
}

fn taskbar_update_buttons() {
    let mut guard = match TASKBAR_THUMBS.lock() { Ok(g) => g, Err(e) => e.into_inner() };
    let Some(st) = guard.as_mut() else { return; };
    let buttons = make_taskbar_buttons(st);
    let mut updated = false;
    if st.added {
        if unsafe { st.taskbar.ThumbBarUpdateButtons(st.hwnd, &buttons) }.is_ok() {
            updated = true;
        } else {
            st.added = false;
        }
    }
    if !updated {
        if let Err(e) = unsafe { st.taskbar.ThumbBarAddButtons(st.hwnd, &buttons) } {
            eprintln!("MusicHub ThumbBarAddButtons failed: {e}");
        } else {
            st.added = true;
        }
    }
}

fn taskbar_set_state(playing: bool, has_media: bool) {
    let changed = {
        let mut guard = match TASKBAR_THUMBS.lock() { Ok(g) => g, Err(e) => e.into_inner() };
        if let Some(st) = guard.as_mut() {
            let changed = st.playing != playing || st.has_media != has_media;
            st.playing = playing;
            st.has_media = has_media;
            changed
        } else { false }
    };
    if changed { taskbar_update_buttons(); }
}

unsafe extern "system" fn taskbar_window_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Graphics::Dwm::{DwmSetIconicLivePreviewBitmap, DwmSetIconicThumbnail};
    use windows::Win32::Graphics::Gdi::{DeleteObject, HGDIOBJ};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, GetClientRect, WM_COMMAND, WM_DWMSENDICONICLIVEPREVIEWBITMAP,
        WM_DWMSENDICONICTHUMBNAIL, WNDPROC,
    };
    const THBN_CLICKED: u32 = 0x1800;
    if msg == WM_COMMAND {
        let raw = wparam.0;
        let id = (raw & 0xFFFF) as u32;
        let code = ((raw >> 16) & 0xFFFF) as u32;
        if code == THBN_CLICKED {
            match id {
                1 => { emit_media_command("previous"); return windows::Win32::Foundation::LRESULT(0); }
                2 => { emit_media_command("toggle"); return windows::Win32::Foundation::LRESULT(0); }
                3 => { emit_media_command("next"); return windows::Win32::Foundation::LRESULT(0); }
                _ => {}
            }
        }
    }
    // DWM iconic thumbnails / live preview: show the current album cover
    // (or MusicHub's own artwork when no song is loaded) in the taskbar
    // hover preview instead of a live snapshot of the window.
    if msg == WM_DWMSENDICONICTHUMBNAIL {
        let lp = lparam.0;
        let max_w = ((lp >> 16) & 0xFFFF) as i32;
        let max_h = (lp & 0xFFFF) as i32;
        if let Some(hbm) = create_taskbar_bitmap(max_w.max(1), max_h.max(1)) {
            unsafe {
                let _ = DwmSetIconicThumbnail(hwnd, hbm, 0);
                let _ = DeleteObject(HGDIOBJ(hbm.0));
            }
        }
        return windows::Win32::Foundation::LRESULT(0);
    }
    if msg == WM_DWMSENDICONICLIVEPREVIEWBITMAP {
        let mut rect = windows::Win32::Foundation::RECT::default();
        let (cw, ch) = if unsafe { GetClientRect(hwnd, &mut rect) }.is_ok() {
            ((rect.right - rect.left).max(1), (rect.bottom - rect.top).max(1))
        } else {
            (512, 512)
        };
        let side = cw.min(ch).min(512).max(16);
        if let Some(hbm) = create_taskbar_bitmap(side, side) {
            unsafe {
                let _ = DwmSetIconicLivePreviewBitmap(hwnd, hbm, None, 0);
                let _ = DeleteObject(HGDIOBJ(hbm.0));
            }
        }
        return windows::Win32::Foundation::LRESULT(0);
    }
    let created_msg = TASKBAR_BUTTON_CREATED_MSG.load(Ordering::SeqCst);
    if created_msg != 0 && msg == created_msg {
        taskbar_update_buttons();
        return windows::Win32::Foundation::LRESULT(0);
    }
    let old = TASKBAR_OLD_WNDPROC.load(Ordering::SeqCst);
    if old != 0 {
        let proc: WNDPROC = std::mem::transmute(old);
        CallWindowProcW(proc, hwnd, msg, wparam, lparam)
    } else {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

fn setup_taskbar_thumbnail(app: &AppHandle) {
    use windows::core::{w, IUnknown, GUID};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::ITaskbarList3;
    use windows::Win32::UI::WindowsAndMessaging::{RegisterWindowMessageW, SetWindowLongPtrW, GWLP_WNDPROC};
    let Some(window) = app.get_webview_window("main") else { return; };
    let Ok(raw) = window.hwnd() else { return; };
    let hwnd = HWND(raw.0);
    TASKBAR_MAIN_HWND.store(raw.0 as usize, Ordering::SeqCst);
    unsafe { let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED); }
    let clsid = GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090);
    let taskbar: ITaskbarList3 = match unsafe { CoCreateInstance(&clsid, None::<&IUnknown>, CLSCTX_INPROC_SERVER) } {
        Ok(t) => t,
        Err(e) => { eprintln!("MusicHub taskbar init failed: {e}"); return; }
    };
    if let Err(e) = unsafe { taskbar.HrInit() } {
        eprintln!("MusicHub taskbar HrInit failed: {e}");
        return;
    }
    let light = apps_use_light_theme();
    let (Some(icon_prev), Some(icon_next), Some(icon_play), Some(icon_pause)) = (
        create_glyph_icon(0, light), create_glyph_icon(1, light),
        create_glyph_icon(2, light), create_glyph_icon(3, light),
    ) else {
        eprintln!("MusicHub taskbar icon creation failed");
        return;
    };
    {
        let mut guard = match TASKBAR_THUMBS.lock() { Ok(g) => g, Err(e) => e.into_inner() };
        *guard = Some(TaskbarThumbs {
            taskbar, hwnd, icon_prev, icon_next, icon_play, icon_pause,
            added: false, playing: false, has_media: false,
        });
    }
    let created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
    TASKBAR_BUTTON_CREATED_MSG.store(created_msg, Ordering::SeqCst);
    let old = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, taskbar_window_proc as usize as isize) };
    if old != 0 {
        TASKBAR_OLD_WNDPROC.store(old, Ordering::SeqCst);
    }
    enable_iconic_taskbar_preview(hwnd);
    taskbar_update_buttons();
}

fn enable_iconic_taskbar_preview(hwnd: windows::Win32::Foundation::HWND) {
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_FORCE_ICONIC_REPRESENTATION, DWMWA_HAS_ICONIC_BITMAP,
    };
    let on: i32 = 1;
    let ptr = &on as *const i32 as *const core::ffi::c_void;
    unsafe {
        if let Err(e) = DwmSetWindowAttribute(hwnd, DWMWA_HAS_ICONIC_BITMAP, ptr, 4) {
            eprintln!("MusicHub DWMWA_HAS_ICONIC_BITMAP failed: {e}");
        }
        if let Err(e) = DwmSetWindowAttribute(hwnd, DWMWA_FORCE_ICONIC_REPRESENTATION, ptr, 4) {
            eprintln!("MusicHub DWMWA_FORCE_ICONIC_REPRESENTATION failed: {e}");
        }
    }
}

fn invalidate_taskbar_iconic() {
    let raw = TASKBAR_MAIN_HWND.load(Ordering::SeqCst);
    if raw == 0 { return; }
    use windows::Win32::Graphics::Dwm::DwmInvalidateIconicBitmaps;
    let hwnd = windows::Win32::Foundation::HWND(raw as *mut core::ffi::c_void);
    unsafe { let _ = DwmInvalidateIconicBitmaps(hwnd); }
}

fn paint_rounded_rect(img: &mut image::RgbaImage, cx: f32, cy: f32, half_w: f32, half_h: f32, radius: f32, color: [u8; 3], alpha: f32) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let x0 = ((cx - half_w - 2.0).floor() as i32).max(0);
    let x1 = ((cx + half_w + 2.0).ceil() as i32).min(w - 1);
    let y0 = ((cy - half_h - 2.0).floor() as i32).max(0);
    let y1 = ((cy + half_h + 2.0).ceil() as i32).min(h - 1);
    for y in y0..=y1 {
        for x in x0..=x1 {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let qx = (px - cx).abs() - (half_w - radius);
            let qy = (py - cy).abs() - (half_h - radius);
            let ox = qx.max(0.0);
            let oy = qy.max(0.0);
            let dist = (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radius;
            let cov = (0.5 - dist).clamp(0.0, 1.0) * alpha;
            if cov <= 0.0 { continue; }
            let p = img.get_pixel_mut(x as u32, y as u32);
            for c in 0..3 {
                let dst = p[c] as f32;
                p[c] = (dst + (color[c] as f32 - dst) * cov).round().clamp(0.0, 255.0) as u8;
            }
            p[3] = 255;
        }
    }
}

/// Branded fallback shown in the taskbar preview when no song cover is loaded.
fn make_default_cover_art() -> image::RgbaImage {
    const S: u32 = 512;
    let mut img = image::RgbaImage::new(S, S);
    for y in 0..S {
        for x in 0..S {
            let fx = x as f32 / S as f32;
            let fy = y as f32 / S as f32;
            let t = (fx * 0.42 + fy * 0.58).clamp(0.0, 1.0);
            let dx = fx - 0.5;
            let dy = fy - 0.4;
            let glow = (1.0 - (dx * dx + dy * dy).sqrt() * 2.0).clamp(0.0, 1.0);
            let r = 22.0 + 18.0 * (1.0 - t) + 18.0 * glow;
            let g = 28.0 + 28.0 * (1.0 - t) + 26.0 * glow;
            let b = 44.0 + 44.0 * (1.0 - t) + 40.0 * glow;
            img.put_pixel(x, y, image::Rgba([r as u8, g as u8, b as u8, 255]));
        }
    }
    let heights = [0.22f32, 0.44, 0.70, 0.40, 0.20];
    let bar_w = 48.0f32;
    let gap = 22.0f32;
    let total = 5.0 * bar_w + 4.0 * gap;
    let start = (S as f32 - total) / 2.0;
    for (i, hf) in heights.iter().enumerate() {
        let cx = start + bar_w / 2.0 + i as f32 * (bar_w + gap);
        let half_h = (S as f32 * hf) / 2.0;
        paint_rounded_rect(&mut img, cx, S as f32 / 2.0, bar_w / 2.0, half_h, bar_w / 2.0, [244, 246, 252], 0.96);
    }
    img
}

fn taskbar_source_image() -> image::RgbaImage {
    if let Ok(guard) = TASKBAR_COVER.lock() {
        if let Some(img) = guard.as_ref() { return img.clone(); }
    }
    DEFAULT_COVER_ART.get_or_init(make_default_cover_art).clone()
}

fn rgba_to_hbitmap(img: &image::RgbaImage) -> Option<windows::Win32::Graphics::Gdi::HBITMAP> {
    use windows::Win32::Graphics::Gdi::{
        CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
    };
    let w = img.width() as i32;
    let h = img.height() as i32;
    if w <= 0 || h <= 0 { return None; }
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    for (src, dst) in img.as_raw().chunks_exact(4).zip(pixels.chunks_exact_mut(4)) {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = 255;
    }
    unsafe {
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(color.0));
            return None;
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        Some(color)
    }
}

fn create_taskbar_bitmap(max_w: i32, max_h: i32) -> Option<windows::Win32::Graphics::Gdi::HBITMAP> {
    let src = taskbar_source_image();
    let limit = max_w.min(max_h).clamp(16, 512) as u32;
    let resized = if src.width() == limit && src.height() == limit {
        src
    } else {
        image::imageops::resize(&src, limit, limit, image::imageops::FilterType::CatmullRom)
    };
    rgba_to_hbitmap(&resized)
}

fn hires_cover_url(url: &str) -> String {
    let raw = url.trim();
    if raw.is_empty() || raw.starts_with("data:") || raw.starts_with("blob:") {
        return raw.to_string();
    }
    static QQ_RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let re = QQ_RE.get_or_init(|| {
        Regex::new(r"(?i)(/T\d{3})(?:R\d+x\d+)?(M000[^/?#]+\.(?:jpe?g|png|webp))").unwrap()
    });
    if let Some(caps) = re.captures(raw) {
        let full = caps.get(0).unwrap();
        let replacement = format!("{}R800x800{}", &caps[1], &caps[2]);
        let mut out = String::with_capacity(raw.len() + 16);
        out.push_str(&raw[..full.start()]);
        out.push_str(&replacement);
        out.push_str(&raw[full.end()..]);
        return out;
    }
    if raw.contains("music.126.net") {
        if let Ok(mut u) = url::Url::parse(raw) {
            let pairs: Vec<(String, String)> = u
                .query_pairs()
                .filter(|(k, _)| k != "param")
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            u.query_pairs_mut().clear();
            for (k, v) in pairs { u.query_pairs_mut().append_pair(&k, &v); }
            u.query_pairs_mut().append_pair("param", "800y800");
            return u.to_string();
        }
    }
    raw.to_string()
}

fn cover_to_square(src: &image::RgbaImage, size: u32) -> image::RgbaImage {
    let (w, h) = (src.width(), src.height());
    let side = w.min(h).max(1);
    let cropped = if w == h {
        src.clone()
    } else {
        image::imageops::crop_imm(src, (w - side) / 2, (h - side) / 2, side, side).to_image()
    };
    if side == size {
        cropped
    } else {
        image::imageops::resize(&cropped, size, size, image::imageops::FilterType::Lanczos3)
    }
}

async fn fetch_taskbar_cover(client: &reqwest::Client, url: &str) -> Option<Vec<u8>> {
    let url = url.trim();
    if url.is_empty() { return None; }
    if let Some(rest) = url.strip_prefix("data:") {
        let (_, b64) = rest.split_once(',')?;
        use base64::Engine as _;
        return base64::engine::general_purpose::STANDARD.decode(b64.trim()).ok();
    }
    let builder = client
        .get(url)
        .header("User-Agent", "Mozilla/5.0")
        .header("Accept", "image/avif,image/webp,image/apng,image/*,*/*;q=0.8");
    let resp = netease::send_retry(builder, "获取封面失败").await.ok()?;
    if !resp.status().is_success() { return None; }
    if resp.content_length().unwrap_or(0) > 10 * 1024 * 1024 { return None; }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > 10 * 1024 * 1024 { return None; }
    Some(bytes.to_vec())
}

async fn load_taskbar_cover(app: AppHandle, client: reqwest::Client, hi_url: String, fallback_url: String, gen: u64) {
    let mut bytes = fetch_taskbar_cover(&client, &hi_url).await;
    if bytes.is_none() && !fallback_url.is_empty() && fallback_url != hi_url {
        bytes = fetch_taskbar_cover(&client, &fallback_url).await;
    }
    if TASKBAR_COVER_GEN.load(Ordering::SeqCst) != gen { return; }
    let decoded = bytes.and_then(|b| image::load_from_memory(&b).ok());
    let updated = match decoded {
        Some(img) => {
            let rgba = img.to_rgba8();
            let square = cover_to_square(&rgba, 512);
            *TASKBAR_COVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(square);
            true
        }
        None => {
            *TASKBAR_COVER.lock().unwrap_or_else(|e| e.into_inner()) = None;
            false
        }
    };
    if !updated {
        eprintln!("MusicHub taskbar cover unavailable; using default artwork");
    }
    let _ = app.run_on_main_thread(move || {
        if TASKBAR_COVER_GEN.load(Ordering::SeqCst) == gen {
            invalidate_taskbar_iconic();
        }
    });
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
    let base_cover = cover.trim().to_string();
    let desired_cover = if base_cover.is_empty() { String::new() } else { hires_cover_url(&base_cover) };
    let cover_changed = {
        let mut last = TASKBAR_COVER_REQ.lock().unwrap_or_else(|e| e.into_inner());
        if *last != desired_cover {
            *last = desired_cover.clone();
            true
        } else {
            false
        }
    };
    if cover_changed {
        let gen = TASKBAR_COVER_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        if desired_cover.is_empty() {
            *TASKBAR_COVER.lock().unwrap_or_else(|e| e.into_inner()) = None;
            let _ = app.run_on_main_thread(move || {
                if TASKBAR_COVER_GEN.load(Ordering::SeqCst) == gen {
                    invalidate_taskbar_iconic();
                }
            });
        } else {
            let client = state.client.clone();
            let cover_app = app.clone();
            tauri::async_runtime::spawn(load_taskbar_cover(cover_app, client, desired_cover, base_cover, gen));
        }
    }
    let smtc = state.smtc.clone();
    let title_app = app.clone();
    // The taskbar hover preview header shows the native window title: use the
    // current song name while a track is loaded (Windows truncates long titles
    // with an ellipsis) and restore the app name when nothing is loaded.
    let native_title = if has_media && !title.is_empty() {
        title.clone()
    } else {
        "MusicHub".to_string()
    };
    let _ = app.run_on_main_thread(move || {
        {
            let mut cur = WINDOW_TITLE.lock().unwrap_or_else(|e| e.into_inner());
            if *cur != native_title {
                *cur = native_title.clone();
                if let Some(win) = title_app.get_webview_window("main") {
                    let _ = win.set_title(&native_title);
                }
            }
        }
        taskbar_set_state(playing, has_media);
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

fn user_music_fallback_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Music")
}

/// The user's real Windows "Music" known folder (which may be redirected to
/// another drive, e.g. D:\Users\<name>\Music), falling back to %USERPROFILE%\Music.
fn known_music_dir() -> PathBuf {
    use windows::Win32::UI::Shell::{SHGetFolderPathW, CSIDL_MYMUSIC};
    let mut buf = [0u16; 260];
    let ok = unsafe { SHGetFolderPathW(None, CSIDL_MYMUSIC as i32, None, 0, &mut buf) }.is_ok();
    if ok {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        if len > 0 {
            let s = String::from_utf16_lossy(&buf[..len]);
            if !s.trim().is_empty() { return PathBuf::from(s); }
        }
    }
    user_music_fallback_dir()
}

fn default_netease_dir() -> String {
    known_music_dir().join("Music_Hub").join("Netease_Download").to_string_lossy().to_string()
}

fn default_qq_dir() -> String {
    known_music_dir().join("Music_Hub").join("QQ_Music_Download").to_string_lossy().to_string()
}

/// Previous default folders. Kept only to migrate existing settings that still
/// point at the old defaults; user-customized paths are never touched.
fn legacy_netease_dir() -> String {
    user_music_fallback_dir().join("网易云音乐").to_string_lossy().to_string()
}

fn legacy_qq_dir() -> String {
    user_music_fallback_dir().join("QQ音乐").to_string_lossy().to_string()
}

/// Default folders used by earlier versions that hard-coded %USERPROFILE%\Music
/// instead of the real (possibly redirected) Windows Music known folder.
fn previous_default_netease_dir() -> String {
    user_music_fallback_dir().join("Music_Hub").join("Netease_Download").to_string_lossy().to_string()
}

fn previous_default_qq_dir() -> String {
    user_music_fallback_dir().join("Music_Hub").join("QQ_Music_Download").to_string_lossy().to_string()
}

fn migrate_dir_files(old: &str, new: &str) {
    let oldp = PathBuf::from(old);
    let newp = PathBuf::from(new);
    if same_dir(old, new) || !oldp.is_dir() { return; }
    if std::fs::create_dir_all(&newp).is_err() { return; }
    let Ok(rd) = std::fs::read_dir(&oldp) else { return; };
    for entry in rd.flatten() {
        let src = entry.path();
        let is_file = entry.file_type().map(|t| t.is_file()).unwrap_or(false);
        if !is_file { continue; }
        let dest = newp.join(entry.file_name());
        if dest.exists() { continue; }
        if std::fs::rename(&src, &dest).is_err() && std::fs::copy(&src, &dest).is_ok() {
            let _ = std::fs::remove_file(&src);
        }
    }
    let _ = std::fs::remove_dir(&oldp);
    if let Some(parent) = oldp.parent() { let _ = std::fs::remove_dir(parent); }
}

/// Move files downloaded into the old hard-coded default folders to the real
/// system Music folder defaults (best effort, runs in a background thread).
fn migrate_previous_default_downloads() {
    migrate_dir_files(&previous_default_netease_dir(), &default_netease_dir());
    migrate_dir_files(&previous_default_qq_dir(), &default_qq_dir());
}

fn same_dir(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.trim().trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    norm(a) == norm(b)
}

fn format_song_name(template: &str, title: &str, artist: &str, album: &str) -> String {
    let t = if template.trim().is_empty() { "{title} - {artist}" } else { template.trim() };
    let s = t
        .replace("{title}", title).replace("{artist}", artist).replace("{album}", album)
        .replace("%title%", title).replace("%artist%", artist).replace("%album%", album);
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
        "default" => "默认",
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
        "jymaster" | "default" => 192000,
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
        "default" => ("默认", 24, 192000, "flac"),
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
    /// "default" (默认 / 最高质量，服务器下发为准) or a platform quality tier.
    netease_quality: String,
    qq_quality: String,
    /// Global metadata toggle (title/artist/album/cover).  Independent from lyrics.
    metadata_write: bool,
    /// High-quality cover: fetch highest resolution and write a standard JPEG
    /// without the 500×500 cap.  Requires metadata_write.
    hq_cover: bool,
    /// Cover side limit when hq_cover is off: 500 (default) or 300 (device preset);
    /// 0 means presets request no cover at all.
    cover_limit: u32,
    /// "original" | "stereo" (≤ 2 ch) | "mono"
    channels: String,
    /// Global lyrics settings (shared by NetEase Cloud Music and QQ Music).
    lyrics_sidecar: bool,
    lyrics_embed: bool,
    /// "classic" (server format) | "standard" (bilingual standard) | "none" (original only)
    lyrics_translation: String,
    /// Last applied device preset: "default" | "mp3" | "pen"
    device_preset: String,
    /// "system" | "dark" | "light"
    theme: String,
    /// Fade-in / progressive cover loading: show low-resolution cover first,
    /// then gradually load and fade in the high-resolution cover.
    progressive_cover: bool,
    /// One-time migration revision (2 = v1.0.44 quality defaults applied).
    quality_rev: u32,
    /// One-time migration revision for language (2 = v1.0.46 auto language).
    language_rev: u32,
    netease_dir: String,
    qq_dir: String,
    netease_naming: String,
    qq_naming: String,
    netease_last_valid_dir: String,
    qq_last_valid_dir: String,
    language: String,
    coverflow_lyrics: String,
    spectrum_enabled: bool,
    auto_number: bool,
    /// Delete the downloaded audio file when its download record is removed.
    delete_file_on_record_remove: bool,
    /// Defaults for the Convert & Repair page (also editable in Settings).
    convert_format: String,
    convert_sample_rate: String,
    convert_bitrate: String,
    convert_channels: String,
    convert_keep_metadata: bool,
    convert_keep_cover: bool,
    convert_keep_lyrics: bool,
    convert_output_dir: String,
    repair_upgrade_audio: bool,
    repair_quality: String,
}

fn default_naming() -> String { "{title} - {artist}".into() }

impl Default for Settings {
    fn default() -> Self {
        Self {
            netease_quality: "default".into(),
            qq_quality: "default".into(),
            metadata_write: true,
            hq_cover: false,
            cover_limit: tagger::COVER_MAX_SIDE,
            channels: "original".into(),
            lyrics_sidecar: true,
            lyrics_embed: false,
            lyrics_translation: "none".into(),
            device_preset: "default".into(),
            theme: "system".into(),
            progressive_cover: true,
            quality_rev: 2,
            language_rev: 2,
            netease_dir: default_netease_dir(),
            qq_dir: default_qq_dir(),
            netease_naming: default_naming(),
            qq_naming: default_naming(),
            netease_last_valid_dir: String::new(),
            qq_last_valid_dir: String::new(),
            language: "auto".into(),
            coverflow_lyrics: "auto".into(),
            spectrum_enabled: true,
            auto_number: false,
            delete_file_on_record_remove: true,
            convert_format: "mp3".into(),
            convert_sample_rate: "source".into(),
            convert_bitrate: "source".into(),
            convert_channels: "original".into(),
            convert_keep_metadata: true,
            convert_keep_cover: true,
            convert_keep_lyrics: true,
            convert_output_dir: String::new(),
            repair_upgrade_audio: false,
            repair_quality: "default".into(),
        }
    }
}

const NE_QUALITY_VALUES: &[&str] = &[
    "default", "standard", "exhigh", "lossless", "hires", "jyeffect", "sky", "jymaster", "dolby",
];
const QQ_QUALITY_VALUES: &[&str] = &[
    "default", "AI00", "Q000", "Q001", "Q003", "DT03", "D004", "TL01", "F000",
    "O801", "O800", "O600", "O400", "M800", "M500", "C600", "C400", "C200",
];

fn validate_settings(s: &mut Settings) -> bool {
    let mut changed = false;
    if !NE_QUALITY_VALUES.contains(&s.netease_quality.as_str()) { s.netease_quality = "default".into(); changed = true; }
    if !QQ_QUALITY_VALUES.contains(&s.qq_quality.as_str()) { s.qq_quality = "default".into(); changed = true; }
    if !matches!(s.channels.as_str(), "original" | "stereo" | "mono") { s.channels = "original".into(); changed = true; }
    if !matches!(s.lyrics_translation.as_str(), "classic" | "standard" | "none") { s.lyrics_translation = "none".into(); changed = true; }
    if !matches!(s.theme.as_str(), "system" | "dark" | "light") { s.theme = "system".into(); changed = true; }
    if !matches!(s.device_preset.as_str(), "default" | "mp3" | "pen" | "bbk") { s.device_preset = "default".into(); changed = true; }
    if !matches!(s.cover_limit, 0 | 300 | 500) { s.cover_limit = tagger::COVER_MAX_SIDE; changed = true; }
    if !matches!(s.coverflow_lyrics.as_str(), "auto" | "on" | "off") { s.coverflow_lyrics = "auto".into(); changed = true; }
    if !matches!(s.language.as_str(), "auto" | "zh" | "zh-Hant" | "en") { s.language = "auto".into(); changed = true; }
    if !matches!(s.convert_format.as_str(), "mp3" | "flac" | "m4a" | "ogg" | "wav") { s.convert_format = "mp3".into(); changed = true; }
    if !matches!(s.convert_sample_rate.as_str(), "source" | "32000" | "44100" | "48000" | "96000" | "192000") { s.convert_sample_rate = "source".into(); changed = true; }
    if !matches!(s.convert_bitrate.as_str(), "source" | "128" | "160" | "192" | "256" | "320") { s.convert_bitrate = "source".into(); changed = true; }
    if !matches!(s.convert_channels.as_str(), "original" | "stereo" | "mono") { s.convert_channels = "original".into(); changed = true; }
    if !NE_QUALITY_VALUES.contains(&s.repair_quality.as_str()) { s.repair_quality = "default".into(); changed = true; }
    if s.quality_rev < 2 { s.quality_rev = 2; changed = true; }
    if s.language_rev < 2 { s.language_rev = 2; changed = true; }
    changed
}

fn load_settings() -> Settings {
    let mut changed = false;
    let mut s: Settings = std::fs::read_to_string(settings_path()).ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|mut v| {
            if let Some(o) = v.as_object_mut() {
                let flag = |o: &serde_json::Map<String, Value>, key: &str| o.get(key).and_then(|x| x.as_bool());
                let combined = |a: Option<bool>, b: Option<bool>, default: bool| match (a, b) {
                    (Some(x), Some(y)) => x || y,
                    (Some(x), None) => x,
                    (None, Some(y)) => y,
                    (None, None) => default,
                };
                // One-time migration: per-platform lyric toggles became global.
                if !o.contains_key("lyrics_sidecar") {
                    let val = combined(flag(o, "netease_lyrics"), flag(o, "qq_lyrics"), true);
                    o.insert("lyrics_sidecar".into(), json!(val));
                    changed = true;
                }
                if !o.contains_key("lyrics_embed") {
                    let val = combined(flag(o, "netease_embed_lyrics"), flag(o, "qq_embed_lyrics"), false);
                    o.insert("lyrics_embed".into(), json!(val));
                    changed = true;
                }
                if !o.contains_key("lyrics_translation") {
                    o.insert("lyrics_translation".into(), json!("none"));
                    changed = true;
                } else {
                    let old = o.get("lyrics_translation").and_then(|x| x.as_str()).unwrap_or("none").to_string();
                    let mapped = match old.as_str() {
                        "keep" => "standard",
                        "classic" | "standard" | "none" => old.as_str(),
                        _ => "none",
                    };
                    if mapped != old { o.insert("lyrics_translation".into(), json!(mapped)); changed = true; }
                }
                // Global metadata toggle (replaces per-platform metadata flags).
                if !o.contains_key("metadata_write") {
                    let val = combined(flag(o, "netease_metadata"), flag(o, "qq_metadata"), true);
                    o.insert("metadata_write".into(), json!(val));
                    changed = true;
                }
                if o.remove("netease_metadata").is_some() { changed = true; }
                if o.remove("qq_metadata").is_some() { changed = true; }
                // One-time reset: all saved quality choices become the default option.
                let rev = o.get("quality_rev").and_then(|x| x.as_u64()).unwrap_or(1);
                if rev < 2 {
                    o.insert("netease_quality".into(), json!("default"));
                    o.insert("qq_quality".into(), json!("default"));
                    o.insert("quality_rev".into(), json!(2));
                    changed = true;
                }
                if !o.contains_key("hq_cover") { o.insert("hq_cover".into(), json!(false)); changed = true; }
                if !o.contains_key("cover_limit") { o.insert("cover_limit".into(), json!(tagger::COVER_MAX_SIDE)); changed = true; }
                if !o.contains_key("channels") { o.insert("channels".into(), json!("original")); changed = true; }
                if !o.contains_key("device_preset") { o.insert("device_preset".into(), json!("default")); changed = true; }
                if !o.contains_key("theme") { o.insert("theme".into(), json!("system")); changed = true; }
                if !o.contains_key("progressive_cover") { o.insert("progressive_cover".into(), json!(true)); changed = true; }
                if !o.contains_key("delete_file_on_record_remove") { o.insert("delete_file_on_record_remove".into(), json!(true)); changed = true; }
                if !o.contains_key("convert_format") { o.insert("convert_format".into(), json!("mp3")); changed = true; }
                if !o.contains_key("convert_sample_rate") { o.insert("convert_sample_rate".into(), json!("source")); changed = true; }
                if !o.contains_key("convert_bitrate") { o.insert("convert_bitrate".into(), json!("source")); changed = true; }
                if !o.contains_key("convert_channels") { o.insert("convert_channels".into(), json!("original")); changed = true; }
                if !o.contains_key("convert_keep_metadata") { o.insert("convert_keep_metadata".into(), json!(true)); changed = true; }
                if !o.contains_key("convert_keep_cover") { o.insert("convert_keep_cover".into(), json!(true)); changed = true; }
                if !o.contains_key("convert_keep_lyrics") { o.insert("convert_keep_lyrics".into(), json!(true)); changed = true; }
                if !o.contains_key("convert_output_dir") { o.insert("convert_output_dir".into(), json!("")); changed = true; }
                if !o.contains_key("repair_upgrade_audio") { o.insert("repair_upgrade_audio".into(), json!(false)); changed = true; }
                if !o.contains_key("repair_quality") { o.insert("repair_quality".into(), json!("default")); changed = true; }
                // One-time migration: existing saved language choices switch to
                // automatic Windows display-language adaptation.
                let lang_rev = o.get("language_rev").and_then(|x| x.as_u64()).unwrap_or(1);
                if lang_rev < 2 {
                    o.insert("language".into(), json!("auto"));
                    o.insert("language_rev".into(), json!(2));
                    changed = true;
                }
            }
            serde_json::from_value::<Settings>(v).ok()
        })
        .unwrap_or_default();
    if validate_settings(&mut s) { changed = true; }
    // Migrate old default folders to the new Music_Hub defaults under the
    // real Windows Music known folder. Custom paths chosen by the user are
    // preserved.
    let new_ne = default_netease_dir();
    let new_qq = default_qq_dir();
    let old_ne_dirs = [legacy_netease_dir(), previous_default_netease_dir()];
    let old_qq_dirs = [legacy_qq_dir(), previous_default_qq_dir()];
    if s.netease_dir.trim().is_empty() || old_ne_dirs.iter().any(|d| same_dir(&s.netease_dir, d)) {
        s.netease_dir = new_ne.clone(); changed = true;
    }
    if s.qq_dir.trim().is_empty() || old_qq_dirs.iter().any(|d| same_dir(&s.qq_dir, d)) {
        s.qq_dir = new_qq.clone(); changed = true;
    }
    if s.netease_last_valid_dir.trim().is_empty() || old_ne_dirs.iter().any(|d| same_dir(&s.netease_last_valid_dir, d)) {
        if s.netease_last_valid_dir != new_ne { s.netease_last_valid_dir = new_ne; changed = true; }
    }
    if s.qq_last_valid_dir.trim().is_empty() || old_qq_dirs.iter().any(|d| same_dir(&s.qq_last_valid_dir, d)) {
        if s.qq_last_valid_dir != new_qq { s.qq_last_valid_dir = new_qq; changed = true; }
    }
    if changed { let _ = persist_settings(&s); }
    s
}

fn persist_settings(s: &Settings) -> Result<(), String> {
    let p = settings_path();
    if let Some(parent) = p.parent() { std::fs::create_dir_all(parent).map_err(|e| e.to_string())?; }
    std::fs::write(&p, serde_json::to_string_pretty(s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn settings_path() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("MusicHub")
        .join("settings.json")
}

#[tauri::command]
async fn github_profile(state: State<'_, AppState>) -> Result<Value, String> {
    use base64::Engine as _;
    let resp = state.client
        .get("https://api.github.com/users/expiredwolf")
        .header("User-Agent", "MusicHub")
        .header("Accept", "application/vnd.github+json")
        .send().await.map_err(|e| format!("GitHub 用户信息请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub 用户信息请求失败: HTTP {}", resp.status()));
    }
    let data: Value = resp.json().await.map_err(|e| format!("GitHub 用户信息解析失败: {e}"))?;
    let login = data["login"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or("expiredwolf").to_string();
    let name = data["name"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or(&login).to_string();
    let avatar_url = data["avatar_url"].as_str().unwrap_or("").to_string();
    // Prefer a 160px PNG from GitHub (it preserves the transparent circle),
    // then fall back to the API avatar_url if needed.
    let mut candidates: Vec<String> = vec![format!("https://github.com/{login}.png?size=160")];
    if !avatar_url.trim().is_empty() {
        let with_size = if avatar_url.contains('?') { format!("{avatar_url}&size=160") } else { format!("{avatar_url}?size=160") };
        candidates.push(with_size);
        candidates.push(avatar_url.clone());
    }
    let mut best: Option<(String, Vec<u8>)> = None;
    let mut last_err = "GitHub 头像下载失败".to_string();
    for url in candidates {
        let img = match state.client.get(&url)
            .header("User-Agent", "MusicHub")
            .header("Accept", "image/png,image/*;q=0.8")
            .send().await {
            Ok(r) => r,
            Err(e) => { last_err = format!("GitHub 头像下载失败: {e}"); continue; }
        };
        if !img.status().is_success() {
            last_err = format!("GitHub 头像下载失败: HTTP {}", img.status());
            continue;
        }
        let bytes = match img.bytes().await {
            Ok(b) => b,
            Err(e) => { last_err = format!("GitHub 头像读取失败: {e}"); continue; }
        };
        if bytes.is_empty() || bytes.len() > 8 * 1024 * 1024 {
            last_err = "GitHub 头像大小无效".into();
            continue;
        }
        let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") { "image/png" }
            else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) { "image/jpeg" }
            else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" { "image/webp" }
            else { last_err = "GitHub 头像不是有效图片".into(); continue; };
        if mime == "image/png" {
            best = Some((mime.to_string(), bytes.to_vec()));
            break;
        }
        if best.is_none() {
            best = Some((mime.to_string(), bytes.to_vec()));
        }
    }
    let (mime, bytes) = best.ok_or(last_err)?;
    let avatar_data = format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(&bytes));
    Ok(json!({
        "login": login,
        "name": name,
        "avatar_url": avatar_url,
        "avatar_data": avatar_data,
        "avatar_is_png": mime == "image/png",
    }))
}

#[tauri::command]
fn delete_download_file(path: String) -> Result<Value, String> {
    let raw = path.trim();
    if raw.is_empty() { return Err("文件路径为空".into()); }
    let p = PathBuf::from(raw);
    // Lyrics / sidecar files must never be removed when cleaning task records.
    if p.extension().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("lrc")).unwrap_or(false) {
        return Err("不会删除歌词文件".into());
    }
    if !p.exists() { return Ok(json!({"deleted": false, "missing": true})); }
    if !p.is_file() { return Err("目标不是文件".into()); }
    std::fs::remove_file(&p).map_err(|e| format!("删除歌曲文件失败: {e}"))?;
    Ok(json!({"deleted": true, "missing": false}))
}

#[tauri::command]
fn app_version() -> String { env!("CARGO_PKG_VERSION").to_string() }

/// Windows display language → UI language: Simplified Chinese ("zh"),
/// Traditional Chinese ("zh-Hant"), everything else → English ("en").
#[tauri::command]
fn system_language() -> String {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetUserDefaultLocaleName(lpLocaleName: *mut u16, cchLocaleName: i32) -> i32;
            fn GetUserDefaultUILanguage() -> u16;
        }
        let mut buf = [0u16; 85];
        let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if n > 1 {
            let name = String::from_utf16_lossy(&buf[..(n as usize - 1)]);
            let lower = name.to_ascii_lowercase();
            if lower.starts_with("zh") {
                if lower.contains("hant")
                    || lower.starts_with("zh-tw")
                    || lower.starts_with("zh-hk")
                    || lower.starts_with("zh-mo")
                {
                    return "zh-Hant".into();
                }
                return "zh".into();
            }
            return "en".into();
        }
        let langid = unsafe { GetUserDefaultUILanguage() };
        if (langid & 0x3ff) == 0x04 {
            let sub = (langid >> 10) & 0x3f;
            return if matches!(sub, 0x01 | 0x03 | 0x05) { "zh-Hant".into() } else { "zh".into() };
        }
        "en".into()
    }
    #[cfg(not(windows))]
    {
        "en".into()
    }
}

#[tauri::command]
fn get_settings() -> Settings { load_settings() }

#[tauri::command]
fn get_default_dirs() -> Value {
    json!({"ne": default_netease_dir(), "qq": default_qq_dir(), "naming": default_naming()})
}

#[tauri::command]
fn open_download_folder(path: String) -> Result<(), String> {
    let raw = path.trim();
    if raw.is_empty() { return Err("下载目录为空".into()); }
    let dir = PathBuf::from(raw);
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建下载目录: {e}"))?;
    std::process::Command::new("explorer.exe")
        .arg(&dir)
        .spawn()
        .map_err(|e| format!("无法打开下载目录: {e}"))?;
    Ok(())
}

#[tauri::command]
fn save_settings(mut settings: Settings) -> Result<Settings, String> {
    let existing = load_settings();
    if settings.netease_dir.trim().is_empty() { settings.netease_dir = default_netease_dir(); }
    if settings.qq_dir.trim().is_empty() { settings.qq_dir = default_qq_dir(); }
    if settings.netease_naming.trim().is_empty() { settings.netease_naming = default_naming(); }
    if settings.qq_naming.trim().is_empty() { settings.qq_naming = default_naming(); }
    validate_settings(&mut settings);
    // The UI does not edit last-valid paths; preserve them across saves.
    if settings.netease_last_valid_dir.trim().is_empty() { settings.netease_last_valid_dir = existing.netease_last_valid_dir; }
    if settings.qq_last_valid_dir.trim().is_empty() { settings.qq_last_valid_dir = existing.qq_last_valid_dir; }
    persist_settings(&settings)?;
    let _ = std::fs::create_dir_all(settings.netease_dir.trim());
    let _ = std::fs::create_dir_all(settings.qq_dir.trim());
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

static SHUTDOWN_BLOCK_HWND: AtomicUsize = AtomicUsize::new(0);

struct DownloadGuard;

impl DownloadGuard {
    fn acquire(app: &AppHandle) -> Self {
        if ACTIVE_DOWNLOADS.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = power_guard_sender().send(true);
            let hwnd = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as usize);
            if let Some(h) = hwnd {
                SHUTDOWN_BLOCK_HWND.store(h, Ordering::SeqCst);
                let reason: Vec<u16> = "MusicHub 正在下载歌曲，请等待下载完成后再关机\0".encode_utf16().collect();
                unsafe {
                    windows_sys::Win32::System::Shutdown::ShutdownBlockReasonCreate(h as _, reason.as_ptr());
                }
            }
        }
        Self
    }
}

impl Drop for DownloadGuard {
    fn drop(&mut self) {
        if ACTIVE_DOWNLOADS.fetch_sub(1, Ordering::SeqCst) == 1 {
            let _ = power_guard_sender().send(false);
            // Always destroy against the window handle stored when the block
            // was created, even if overlapping guards finish out of order.
            let h = SHUTDOWN_BLOCK_HWND.swap(0, Ordering::SeqCst);
            if h != 0 {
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
    crate::lyrics::format_bilingual_lrc(orig, trans)
}

// ==================== Cookie bundle import / export ====================

const COOKIE_BUNDLE_FORMAT: &str = "musichub-cookie-bundle";
const COOKIE_BUNDLE_VERSION: u32 = 1;
const COOKIE_BUNDLE_MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
struct CookieBundle {
    format: String,
    version: u32,
    #[serde(default)]
    exported_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    netease: Option<CookieBundleNetease>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    qq: Option<CookieBundleQq>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CookieBundleNetease {
    cookie: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct CookieBundleQq {
    credential: Value,
}

enum CookieDialogMode {
    Open,
    Save(String),
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main_window_owner_raw(app: &AppHandle) -> Option<isize> {
    let window = app.get_webview_window("main")?;
    window.hwnd().ok().map(|h| h.0 as isize)
}

/// Run a native file dialog on its own STA thread so it never interferes with
/// Tauri/WebView2's COM apartment on the main UI thread.
fn run_sta_dialog<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    std::thread::spawn(move || {
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
        let init = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let should_uninit = init.is_ok();
        let result = f();
        if should_uninit {
            unsafe { CoUninitialize(); }
        }
        result
    })
    .join()
    .map_err(|_| "文件对话框线程异常".to_string())?
}

/// Show the modern Windows Explorer-style File Open/Save dialog.
fn show_cookie_file_dialog(owner_raw: Option<isize>, mode: CookieDialogMode) -> Result<Option<String>, String> {
    use windows::core::{IUnknown, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT,
        FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
    };
    const CANCELLED: u32 = 0x800704C7;

    let is_save = matches!(mode, CookieDialogMode::Save(_));
    let default_name = match mode {
        CookieDialogMode::Open => String::new(),
        CookieDialogMode::Save(name) => name,
    };
    run_sta_dialog(move || {
        let owner = owner_raw.map(|v| HWND(v as *mut core::ffi::c_void));
        let filter_name = wide_null("MusicHub Cookie 组 (*.json)");
        let filter_spec = wide_null("*.json");
        let all_name = wide_null("所有文件 (*.*)");
        let all_spec = wide_null("*.*");
        let filters = [
            COMDLG_FILTERSPEC { pszName: PCWSTR(filter_name.as_ptr()), pszSpec: PCWSTR(filter_spec.as_ptr()) },
            COMDLG_FILTERSPEC { pszName: PCWSTR(all_name.as_ptr()), pszSpec: PCWSTR(all_spec.as_ptr()) },
        ];
        let title = wide_null(if is_save { "导出 Cookie 组" } else { "导入 Cookie 组" });
        let ok_label = wide_null(if is_save { "保存" } else { "打开" });
        let file_label = wide_null("文件名");
        let default_ext = wide_null("json");
        let default_file = wide_null(if is_save { default_name.as_str() } else { "" });

        unsafe {
            if is_save {
                let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None::<&IUnknown>, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("无法打开保存窗口: {e}"))?;
                let opts = dialog.GetOptions().unwrap_or_default();
                dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR)
                    .map_err(|e| format!("无法初始化保存窗口: {e}"))?;
                dialog.SetFileTypes(&filters).map_err(|e| format!("无法设置文件类型: {e}"))?;
                let _ = dialog.SetFileTypeIndex(1);
                let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
                let _ = dialog.SetOkButtonLabel(PCWSTR(ok_label.as_ptr()));
                let _ = dialog.SetFileNameLabel(PCWSTR(file_label.as_ptr()));
                let _ = dialog.SetDefaultExtension(PCWSTR(default_ext.as_ptr()));
                if !default_name.is_empty() {
                    let _ = dialog.SetFileName(PCWSTR(default_file.as_ptr()));
                }
                match dialog.Show(owner) {
                    Ok(()) => {}
                    Err(e) if e.code().0 as u32 == CANCELLED => return Ok(None),
                    Err(e) => return Err(format!("保存窗口打开失败: {e}")),
                }
                let item: IShellItem = dialog.GetResult().map_err(|e| format!("无法获取保存位置: {e}"))?;
                let display = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|e| format!("无法读取保存路径: {e}"))?;
                let path = display.to_string().unwrap_or_default();
                CoTaskMemFree(Some(display.0 as *const core::ffi::c_void));
                if path.trim().is_empty() { return Err("保存路径为空".into()); }
                Ok(Some(path))
            } else {
                let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None::<&IUnknown>, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("无法打开文件选择窗口: {e}"))?;
                let opts = dialog.GetOptions().unwrap_or_default();
                dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR)
                    .map_err(|e| format!("无法初始化文件选择窗口: {e}"))?;
                dialog.SetFileTypes(&filters).map_err(|e| format!("无法设置文件类型: {e}"))?;
                let _ = dialog.SetFileTypeIndex(1);
                let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));
                let _ = dialog.SetOkButtonLabel(PCWSTR(ok_label.as_ptr()));
                let _ = dialog.SetFileNameLabel(PCWSTR(file_label.as_ptr()));
                match dialog.Show(owner) {
                    Ok(()) => {}
                    Err(e) if e.code().0 as u32 == CANCELLED => return Ok(None),
                    Err(e) => return Err(format!("文件选择窗口打开失败: {e}")),
                }
                let item: IShellItem = dialog.GetResult().map_err(|e| format!("无法获取所选文件: {e}"))?;
                let display = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|e| format!("无法读取所选文件路径: {e}"))?;
                let path = display.to_string().unwrap_or_default();
                CoTaskMemFree(Some(display.0 as *const core::ffi::c_void));
                if path.trim().is_empty() { return Err("所选文件路径为空".into()); }
                Ok(Some(path))
            }
        }
    })
}

/// Show the modern Windows Explorer folder picker (used by the settings page
/// when the download directory text box is clicked).
fn show_folder_dialog(owner_raw: Option<isize>, default_path: Option<String>, title: Option<String>) -> Result<Option<String>, String> {
    use windows::core::{IUnknown, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, SHCreateItemFromParsingName, FOS_FORCEFILESYSTEM,
        FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
    };
    const CANCELLED: u32 = 0x800704C7;
    let initial = default_path.unwrap_or_default();
    let title_text = title.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "选择文件夹".to_string());
    run_sta_dialog(move || {
        let owner = owner_raw.map(|v| HWND(v as *mut core::ffi::c_void));
        let title_w = wide_null(&title_text);
        let ok_w = wide_null("选择文件夹");
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None::<&IUnknown>, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("无法打开文件夹选择窗口: {e}"))?;
            let opts = dialog.GetOptions().unwrap_or_default();
            dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR)
                .map_err(|e| format!("无法初始化文件夹选择窗口: {e}"))?;
            let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
            let _ = dialog.SetOkButtonLabel(PCWSTR(ok_w.as_ptr()));
            if !initial.trim().is_empty() {
                let init_w = wide_null(initial.trim());
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(init_w.as_ptr()), None) {
                    let _ = dialog.SetFolder(&item);
                }
            }
            match dialog.Show(owner) {
                Ok(()) => {}
                Err(e) if e.code().0 as u32 == CANCELLED => return Ok(None),
                Err(e) => return Err(format!("文件夹选择窗口打开失败: {e}")),
            }
            let item: IShellItem = dialog.GetResult().map_err(|e| format!("无法获取所选文件夹: {e}"))?;
            let display = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|e| format!("无法读取所选文件夹路径: {e}"))?;
            let path = display.to_string().unwrap_or_default();
            CoTaskMemFree(Some(display.0 as *const core::ffi::c_void));
            if path.trim().is_empty() { return Err("所选文件夹路径为空".into()); }
            Ok(Some(path))
        }
    })
}

#[tauri::command]
async fn pick_folder(app: AppHandle, default_path: Option<String>, title: Option<String>) -> Result<Option<String>, String> {
    let owner_raw = main_window_owner_raw(&app);
    tauri::async_runtime::spawn_blocking(move || show_folder_dialog(owner_raw, default_path, title))
        .await
        .map_err(|e| format!("文件夹选择线程异常: {e}"))?
}

#[tauri::command]
async fn export_cookie_bundle(app: AppHandle, state: State<'_, AppState>) -> Result<Value, String> {
    let (netease_cookie, qq_raw) = {
        let cookie = state.cookie.lock().unwrap().clone().unwrap_or_default();
        let qq = state.qq.lock().unwrap().clone().map(|c| c.raw_json);
        (cookie, qq)
    };
    let netease = if netease_cookie.trim().is_empty() {
        None
    } else {
        Some(CookieBundleNetease { cookie: netease_cookie })
    };
    let qq = qq_raw
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .map(|credential| CookieBundleQq { credential });
    let mut platforms: Vec<&'static str> = Vec::new();
    if netease.is_some() { platforms.push("netease"); }
    if qq.is_some() { platforms.push("qq"); }
    if platforms.is_empty() {
        return Err("尚未登录任何账号，无法导出 Cookie 组".into());
    }
    let bundle = CookieBundle {
        format: COOKIE_BUNDLE_FORMAT.to_string(),
        version: COOKIE_BUNDLE_VERSION,
        exported_at: chrono::Local::now().to_rfc3339(),
        netease,
        qq,
    };
    let content = serde_json::to_string_pretty(&bundle).map_err(|e| format!("生成 Cookie 组失败: {e}"))?;
    let owner_raw = main_window_owner_raw(&app);
    let default_name = format!("MusicHub-Cookies-{}.json", chrono::Local::now().format("%Y%m%d-%H%M"));
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        show_cookie_file_dialog(owner_raw, CookieDialogMode::Save(default_name))
    })
    .await
    .map_err(|e| format!("导出 Cookie 组失败: {e}"))??;
    let Some(path) = chosen else {
        return Ok(json!({"saved": false, "cancelled": true, "platforms": platforms}));
    };
    std::fs::write(&path, content.as_bytes()).map_err(|e| format!("写入 Cookie 组文件失败: {e}"))?;
    Ok(json!({"saved": true, "path": path, "platforms": platforms}))
}

#[tauri::command]
async fn import_cookie_bundle(app: AppHandle, state: State<'_, AppState>) -> Result<Value, String> {
    let owner_raw = main_window_owner_raw(&app);
    let chosen = tauri::async_runtime::spawn_blocking(move || {
        show_cookie_file_dialog(owner_raw, CookieDialogMode::Open)
    })
    .await
    .map_err(|e| format!("打开 Cookie 组失败: {e}"))??;
    let Some(path) = chosen else {
        return Ok(json!({"imported": false, "cancelled": true, "platforms": [], "failed": []}));
    };
    let meta = std::fs::metadata(&path).map_err(|e| format!("无法读取 Cookie 组文件: {e}"))?;
    if meta.len() > COOKIE_BUNDLE_MAX_BYTES {
        return Err("Cookie 组文件过大".into());
    }
    let raw = std::fs::read_to_string(&path).map_err(|e| format!("无法读取 Cookie 组文件: {e}"))?;
    let bundle: CookieBundle = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|_| "不是有效的 MusicHub Cookie 组文件".to_string())?;
    if bundle.format != COOKIE_BUNDLE_FORMAT {
        return Err("不是有效的 MusicHub Cookie 组文件".into());
    }
    if bundle.version != COOKIE_BUNDLE_VERSION {
        return Err("不支持的 Cookie 组文件版本".into());
    }
    if bundle.netease.is_none() && bundle.qq.is_none() {
        return Err("Cookie 组中没有可导入的登录凭证".into());
    }

    let mut imported: Vec<&'static str> = Vec::new();
    let mut failed: Vec<Value> = Vec::new();

    if let Some(part) = bundle.netease {
        let cookie = part.cookie.trim().to_string();
        if cookie.is_empty() {
            failed.push(json!({"platform": "netease", "error": "Cookie 为空"}));
        } else {
            match netease::account(&state.client, &cookie).await {
                Ok(mut acc) if acc["logged_in"].as_bool() == Some(true) => {
                    match set_session(&state, cookie) {
                        Ok(()) => {
                            if let Some(uid) = acc["uid"].as_i64().filter(|u| *u > 0) {
                                *state.uid.lock().unwrap() = Some(uid);
                            }
                            acc["cookie_protected"] = json!(true);
                            *state.account_cache.lock().unwrap() = Some(acc);
                            imported.push("netease");
                        }
                        Err(e) => failed.push(json!({"platform": "netease", "error": e})),
                    }
                }
                Ok(_) => failed.push(json!({"platform": "netease", "error": "Cookie 已失效，请重新导出"})),
                Err(e) => failed.push(json!({"platform": "netease", "error": e})),
            }
        }
    }
    if let Some(part) = bundle.qq {
        let credential_text = match &part.credential {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        match qqmusic::QqCred::from_json(&credential_text) {
            Ok(cred) => match qqmusic::vip(&state.client, &cred).await {
                Ok(_) => match store::save_qq_session(&cred.raw_json) {
                    Ok(()) => {
                        *state.qq.lock().unwrap() = Some(cred);
                        imported.push("qq");
                    }
                    Err(e) => failed.push(json!({"platform": "qq", "error": e})),
                },
                Err(e) => failed.push(json!({"platform": "qq", "error": e})),
            },
            Err(e) => failed.push(json!({"platform": "qq", "error": e})),
        }
    }

    if imported.is_empty() {
        let detail = failed.iter().filter_map(|f| {
            let platform = match f["platform"].as_str() {
                Some("netease") => "网易云音乐",
                Some("qq") => "QQ 音乐",
                _ => "账号",
            };
            Some(format!("{platform}：{}", f["error"].as_str().unwrap_or("导入失败")))
        }).collect::<Vec<_>>().join("；");
        return Err(if detail.is_empty() {
            "Cookie 组导入失败".to_string()
        } else {
            format!("Cookie 组导入失败：{detail}")
        });
    }
    Ok(json!({
        "imported": true,
        "platforms": imported,
        "failed": failed,
        "path": path,
    }))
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
            // Only put the polled session back if no newer QR session replaced it
            // while this request was in flight (e.g. user refreshed the QR code).
            let restore_if_current = |state: &AppState, session: netease::WxSession| {
                let mut guard = state.wx.lock().unwrap();
                if guard.is_none() {
                    *guard = Some(session);
                }
            };
            match result {
                Ok(r) => {
                    if r.code == 803 {
                        let stale = state.wx.lock().unwrap().as_ref().map(|s| s.uuid != session.uuid).unwrap_or(false);
                        if stale {
                            return Ok(json!({"code": 800, "message": "二维码已失效，请刷新", "logged_in": false}));
                        }
                        if let Some(cookie) = r.cookie.clone() {
                            set_session(&state, cookie)?;
                        }
                    } else if r.code == 800 || r.code == 403 {
                        // session finished; UI will regenerate QR
                    } else {
                        restore_if_current(&state, session);
                    }
                    Ok(json!({"code": r.code, "message": r.message, "logged_in": r.code == 803}))
                }
                Err(e) => {
                    restore_if_current(&state, session);
                    Err(e)
                }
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
async fn search_albums(state: State<'_, AppState>, keyword: String, limit: Option<usize>) -> Result<Vec<Value>, String> {
    netease::search_albums(&state.client, &keyword, limit.unwrap_or(30).min(60), &cookie_of(&state)).await
}

#[tauri::command]
async fn search_artists(state: State<'_, AppState>, keyword: String, limit: Option<usize>) -> Result<Vec<Value>, String> {
    netease::search_artists(&state.client, &keyword, limit.unwrap_or(30).min(60), &cookie_of(&state)).await
}

#[tauri::command]
async fn album_detail(state: State<'_, AppState>, id: i64) -> Result<Value, String> {
    netease::album_detail(&state.client, id, &cookie_of(&state)).await
}

#[tauri::command]
async fn artist_detail(state: State<'_, AppState>, id: i64) -> Result<Value, String> {
    netease::artist_detail(&state.client, id, &cookie_of(&state)).await
}

#[tauri::command]
async fn resolve_song(state: State<'_, AppState>, input: String) -> Result<Value, String> {
    let id = resolve_song_id(&state.client, &input).await?;
    let raw = netease::raw_song_detail(&state.client, id, &cookie_of(&state)).await?;
    Ok(netease::normalize_song(&raw))
}

fn first_capture(text: &str, patterns: &[&str]) -> Option<String> {
    for pat in patterns {
        if let Ok(re) = Regex::new(pat) {
            if let Some(c) = re.captures(text) {
                if let Some(m) = c.get(1) {
                    return Some(m.as_str().to_string());
                }
            }
        }
    }
    None
}

/// Resolve any supported NetEase link / ID without being limited to the
/// "单曲 / 专辑 / 艺术家" search category: song, playlist (歌单), album, artist.
async fn resolve_ne_link(client: &reqwest::Client, cookie: &str, input: &str) -> Result<Value, String> {
    let mut t = input.trim().to_string();
    if t.contains("163cn.tv") || t.contains("url.cn") {
        if let Ok(resp) = client.get(&t).send().await {
            let u = resp.url().to_string();
            if !u.is_empty() { t = u; }
        }
    }
    let lower = t.to_lowercase();
    if lower.contains("playlist") {
        let id_s = first_capture(&t, &[r"(?i)playlist/(\d+)", r"(?i)[?&#]id=(\d+)"])
            .or_else(|| if t.chars().all(|c| c.is_ascii_digit()) { Some(t.clone()) } else { None })
            .ok_or_else(|| "无法识别歌单链接或 ID".to_string())?;
        let id: i64 = id_s.parse().map_err(|_| "无效的歌单 ID".to_string())?;
        return netease::playlist_detail(client, id, cookie).await;
    }
    if lower.contains("album") {
        let id_s = first_capture(&t, &[r"(?i)album/(\d+)", r"(?i)[?&#]id=(\d+)"])
            .ok_or_else(|| "无法识别专辑链接".to_string())?;
        let id: i64 = id_s.parse().map_err(|_| "无效的专辑 ID".to_string())?;
        let mut v = netease::album_detail(client, id, cookie).await?;
        v["kind"] = json!("album");
        return Ok(v);
    }
    if lower.contains("artist") {
        let id_s = first_capture(&t, &[r"(?i)artist/(\d+)", r"(?i)[?&#]id=(\d+)"])
            .ok_or_else(|| "无法识别艺术家链接".to_string())?;
        let id: i64 = id_s.parse().map_err(|_| "无效的艺术家 ID".to_string())?;
        let mut v = netease::artist_detail(client, id, cookie).await?;
        v["kind"] = json!("artist");
        if v["name"].as_str().unwrap_or("").is_empty() { v["name"] = json!("艺术家"); }
        return Ok(v);
    }
    // Song link / ID (including share text with id=, /song/, codekey=).
    let id = resolve_song_id(client, &t).await?;
    let raw = netease::raw_song_detail(client, id, cookie).await?;
    let mut v = netease::normalize_song(&raw);
    v["kind"] = json!("song");
    Ok(v)
}

async fn resolve_qq_link(client: &reqwest::Client, cred: &qqmusic::QqCred, input: &str) -> Result<Value, String> {
    let mut t = input.trim().to_string();
    if Regex::new(r"(?i)c\.y\.qq\.com/base/fcgi-bin/u").map(|re| re.is_match(&t)).unwrap_or(false) {
        if let Ok(resp) = client.get(&t).send().await {
            let u = resp.url().to_string();
            if !u.is_empty() && u != t { t = u; }
        }
    }
    let lower = t.to_lowercase();
    if lower.contains("playlist") || lower.contains("taoge") || lower.contains("dissid=") || lower.contains("disstid=") {
        let id_s = first_capture(&t, &[
            r"(?i)playlist/(\d+)",
            r"(?i)taoge\.html\?id=(\d+)",
            r"(?i)[?&](?:id|dissid|disstid)=(\d+)",
        ]).ok_or_else(|| "无法识别歌单链接或 ID".to_string())?;
        let tid: i64 = id_s.parse().map_err(|_| "无效的歌单 ID".to_string())?;
        return qqmusic::playlist_detail(client, cred, tid).await;
    }
    if lower.contains("albumdetail") || lower.contains("albummid=") || lower.contains("/album/") {
        let mid = first_capture(&t, &[
            r"(?i)albumDetail/([A-Za-z0-9]+)",
            r"(?i)albummid=([A-Za-z0-9]+)",
            r"(?i)/album/([A-Za-z0-9]+)",
        ]).ok_or_else(|| "无法识别专辑链接".to_string())?;
        let mut v = qqmusic::album_detail(client, cred, &mid).await?;
        v["kind"] = json!("album");
        return Ok(v);
    }
    if lower.contains("/singer/") || lower.contains("/artist/") || lower.contains("singermid=") {
        let mid = first_capture(&t, &[
            r"(?i)/singer/([A-Za-z0-9]+)",
            r"(?i)/artist/([A-Za-z0-9]+)",
            r"(?i)singermid=([A-Za-z0-9]+)",
        ]).ok_or_else(|| "无法识别艺术家链接".to_string())?;
        let mut v = qqmusic::artist_detail(client, cred, &mid).await?;
        v["kind"] = json!("artist");
        if v["name"].as_str().unwrap_or("").is_empty() { v["name"] = json!("艺术家"); }
        return Ok(v);
    }
    // Song link / ID.
    let re_mid = Regex::new(r"(?:songmid=|/songDetail/)([A-Za-z0-9]+)").unwrap();
    let re_id = Regex::new(r"songid=(\d+)").unwrap();
    let detail = if let Some(c) = re_mid.captures(&t) {
        qqmusic::detail(client, cred, &c[1]).await?
    } else if let Some(c) = re_id.captures(&t) {
        let sid: i64 = c[1].parse().unwrap_or(0);
        let d = qqmusic::call(client, cred, "music.pf_song_detail_svr", "get_song_detail_yqq", json!({"song_id": sid})).await?;
        d["track_info"].clone()
    } else if t.chars().all(|c| c.is_ascii_digit()) {
        let sid: i64 = t.parse().unwrap_or(0);
        let d = qqmusic::call(client, cred, "music.pf_song_detail_svr", "get_song_detail_yqq", json!({"song_id": sid})).await?;
        d["track_info"].clone()
    } else {
        qqmusic::detail(client, cred, &t).await?
    };
    if detail.is_null() { return Err("QQ 歌曲不存在".into()); }
    let mut v = qqmusic::normalize(&detail);
    v["kind"] = json!("song");
    Ok(v)
}

/// Unified link parser (song / playlist / album / artist) for both platforms.
/// Not restricted by the search page's platform or category tabs.
#[tauri::command]
async fn resolve_link(state: State<'_, AppState>, platform: String, input: String) -> Result<Value, String> {
    let t = input.trim().to_string();
    if t.is_empty() { return Err("请粘贴链接或 ID".into()); }
    let plat = if platform == "qq" { "qq" }
        else if platform == "ne" { "ne" }
        else if Regex::new(r"(?i)qq\.com").map(|re| re.is_match(&t)).unwrap_or(false) { "qq" }
        else { "ne" };
    if plat == "qq" {
        let cred = qq_of(&state)?;
        resolve_qq_link(&state.client, &cred, &t).await
    } else {
        let cookie = cookie_of(&state);
        resolve_ne_link(&state.client, &cookie, &t).await
    }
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

/// NetEase image CDN resize parameter helper (e.g. `...jpg?param=1200y1200`).
fn ne_cover_with_size(url: &str, size: u32) -> String {
    let raw = url.trim();
    if raw.is_empty() { return String::new(); }
    if let Ok(re) = Regex::new(r"([?&])param=\d+y\d+") {
        if re.is_match(raw) {
            return re.replace(raw, format!("${{1}}param={size}y{size}")).to_string();
        }
    }
    if raw.contains('?') { format!("{raw}&param={size}y{size}") } else { format!("{raw}?param={size}y{size}") }
}

/// Try cover URL candidates in order, normalising the first successfully fetched
/// image to a square JPEG with side length ≤ `cap` (never upscaled).
async fn fetch_cover_as_jpeg(
    client: &reqwest::Client,
    candidates: &[String],
    referer: Option<&str>,
    cap: u32,
) -> Result<Vec<u8>, String> {
    let mut last_err = "缺少封面地址".to_string();
    for u in candidates {
        if u.trim().is_empty() { continue; }
        match fetch_cover_bytes(client, u, referer).await {
            Ok(bytes) => match tagger::ensure_cover_jpeg(&bytes, cap, 88) {
                Ok(jpeg) => return Ok(jpeg),
                Err(e) => last_err = e,
            },
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

static DOWNLOAD_FINALIZE_LOCK: Mutex<()> = Mutex::new(());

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

// ==================== Resilient download engine ====================
//
// Weak-network friendly downloader used by both NetEase and QQ Music:
//  * dedicated HTTP client without a whole-request deadline (only a per-read
//    idle timeout), so large lossless files never fail just because the link
//    is slow;
//  * keeps a deterministic `.part` file and resumes with HTTP Range requests
//    after disconnects, stalls, network switches or app restarts;
//  * retries with exponential backoff while no bytes are arriving (progress
//    resets the retry budget, so slow-but-steady connections finish);
//  * refreshes expired CDN links and starts over if the remote file changed;
//  * supports cancel (drops the partial file) and pause/resume (keeps it).

enum DlError { Cancelled, Fatal(String) }

enum StreamEnd {
    Complete,
    Paused,
    Interrupted(String),
    Fatal(String),
}

#[derive(Debug, Clone)]
struct DlEvent {
    stage: &'static str,
    received: u64,
    total: u64,
    percent: u32,
    speed: f64,
    eta: Option<u64>,
    attempt: u32,
    delay_ms: Option<u64>,
    message: Option<String>,
    error: Option<String>,
}

fn dl_pct(received: u64, total: u64) -> u32 {
    if total > 0 { ((received.min(total) as f64 / total as f64) * 100.0).floor() as u32 } else { 0 }
}

impl DlEvent {
    fn simple(stage: &'static str, received: u64, total: u64, message: Option<&str>, error: Option<&str>) -> Self {
        Self {
            stage, received, total, percent: dl_pct(received, total), speed: 0.0, eta: None, attempt: 0, delay_ms: None,
            message: message.map(str::to_string), error: error.map(str::to_string),
        }
    }
}

fn dl_env_u64(name: &str, default: u64, min: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.trim().parse::<u64>().ok()).filter(|v| *v >= min).unwrap_or(default)
}

fn dl_idle_timeout() -> Duration { Duration::from_secs(dl_env_u64("MUSIC_HUB_DL_IDLE_SECS", 30, 1)) }
fn dl_max_no_progress() -> u32 { dl_env_u64("MUSIC_HUB_DL_RETRIES", 10, 0).min(60) as u32 }
fn dl_backoff_base_ms() -> u64 { dl_env_u64("MUSIC_HUB_DL_BACKOFF_MS", 1000, 10) }
fn dl_progress_ms() -> u64 { dl_env_u64("MUSIC_HUB_DL_PROGRESS_MS", 160, 30) }

fn dl_retry_delay(fail: u32) -> Duration {
    const STEPS: [u64; 12] = [1, 2, 3, 5, 8, 12, 16, 20, 25, 30, 40, 60];
    let idx = (fail.saturating_sub(1) as usize).min(STEPS.len() - 1);
    let base = dl_backoff_base_ms();
    let ms = base.saturating_mul(STEPS[idx]);
    let jitter = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64).unwrap_or(0) % (base / 4 + 1);
    Duration::from_millis(ms + jitter)
}

/// Dedicated client for audio downloads.  `read_timeout` is per read (resets on
/// every chunk) and there is no overall request timeout, unlike the API client.
fn media_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(dl_idle_timeout())
            .pool_idle_timeout(Duration::from_secs(20))
            .http1_only()
            .tcp_keepalive(Some(Duration::from_secs(20)))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36")
            .build()
            .expect("media client")
    })
}

struct DownloadControl {
    id: u64,
    cancel: watch::Sender<bool>,
    pause: watch::Sender<bool>,
}

static DOWNLOAD_CONTROLS: OnceLock<Mutex<HashMap<String, DownloadControl>>> = OnceLock::new();
static DOWNLOAD_CONTROL_SEQ: AtomicU64 = AtomicU64::new(1);
/// Cancel / pause requests that arrived before the download command finished
/// registering its control handle (e.g. a very fast click right after start).
static PENDING_CONTROLS: OnceLock<Mutex<HashMap<String, (bool, bool)>>> = OnceLock::new();

fn download_controls() -> &'static Mutex<HashMap<String, DownloadControl>> {
    DOWNLOAD_CONTROLS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn pending_controls() -> &'static Mutex<HashMap<String, (bool, bool)>> {
    PENDING_CONTROLS.get_or_init(|| Mutex::new(HashMap::new()))
}

struct DownloadCtlGuard { key: String, id: u64 }

impl Drop for DownloadCtlGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = download_controls().lock() {
            if map.get(&self.key).map(|c| c.id) == Some(self.id) { map.remove(&self.key); }
        }
    }
}

struct DownloadCtl {
    cancel: watch::Receiver<bool>,
    pause: watch::Receiver<bool>,
    _guard: DownloadCtlGuard,
}

impl DownloadCtl {
    fn register(key: &str) -> Self {
        // Consume any cancel/pause request that arrived before registration.
        let (pending_cancel, pending_pause) = pending_controls().lock().ok()
            .and_then(|mut m| m.remove(key)).unwrap_or((false, false));
        let (cancel_tx, cancel_rx) = watch::channel(pending_cancel);
        let (pause_tx, pause_rx) = watch::channel(pending_pause);
        let id = DOWNLOAD_CONTROL_SEQ.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut map) = download_controls().lock() {
            map.insert(key.to_string(), DownloadControl { id, cancel: cancel_tx, pause: pause_tx });
        }
        Self { cancel: cancel_rx, pause: pause_rx, _guard: DownloadCtlGuard { key: key.to_string(), id } }
    }
}

fn ctl_flag(rx: &watch::Receiver<bool>) -> bool { *rx.borrow() }

async fn wait_flag(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() { return; }
    while rx.changed().await.is_ok() {
        if *rx.borrow() { return; }
    }
    std::future::pending::<()>().await;
}

/// Cancel a queued/running download.  The running command then returns the
/// "已取消下载" error and the frontend removes the pending partial file.
#[tauri::command]
fn cancel_download(task_key: String) -> Value {
    let mut ok = false;
    if let Ok(map) = download_controls().lock() {
        if let Some(c) = map.get(&task_key) {
            ok = c.cancel.send(true).is_ok() || *c.cancel.borrow();
        }
    }
    if !ok {
        // The download command may still be starting up: remember the request so
        // it is applied as soon as the task registers its control handle.
        if let Ok(mut pend) = pending_controls().lock() {
            if pend.len() > 500 { pend.clear(); }
            pend.entry(task_key).or_insert((false, false)).0 = true;
            ok = true;
        }
    }
    json!({"ok": ok})
}

/// Pause or resume a running download.  Pausing aborts the current connection
/// while keeping the `.part` file; resuming continues with an HTTP Range request.
#[tauri::command]
fn pause_download(task_key: String, paused: bool) -> Value {
    let mut ok = false;
    if let Ok(map) = download_controls().lock() {
        if let Some(c) = map.get(&task_key) {
            ok = c.pause.send(paused).is_ok() || *c.pause.borrow() == paused;
        }
    }
    if !ok {
        if let Ok(mut pend) = pending_controls().lock() {
            if pend.len() > 500 { pend.clear(); }
            pend.entry(task_key).or_insert((false, false)).1 = paused;
            ok = true;
        }
    }
    json!({"ok": ok, "paused": paused})
}

static ACTIVE_PARTS: OnceLock<Mutex<std::collections::HashSet<PathBuf>>> = OnceLock::new();

struct PartGuard { path: PathBuf }

impl Drop for PartGuard {
    fn drop(&mut self) {
        if let Some(m) = ACTIVE_PARTS.get() {
            if let Ok(mut set) = m.lock() { set.remove(&self.path); }
        }
    }
}

/// Reserve a deterministic `.part` path for a song so interrupted downloads can
/// be resumed by later attempts (including after an app restart).  If the same
/// song is already being downloaded concurrently, a numbered variant is used.
fn claim_part_path(dir: &Path, name: &str, ext: &str) -> (PathBuf, PartGuard) {
    let set = ACTIVE_PARTS.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    let mut guard = set.lock().unwrap_or_else(|e| e.into_inner());
    let mut path = dir.join(format!(".musichub-{safe}.{ext}.part"));
    let mut n = 2;
    while guard.contains(&path) {
        path = dir.join(format!(".musichub-{safe}-{n}.{ext}.part"));
        n += 1;
    }
    guard.insert(path.clone());
    drop(guard);
    (path.clone(), PartGuard { path })
}

fn parse_content_range(v: &str) -> Option<(u64, u64, Option<u64>)> {
    let v = v.trim();
    let rest = v.strip_prefix("bytes ").or_else(|| v.strip_prefix("bytes="))?;
    let (range, total) = rest.split_once('/')?;
    let (start_s, end_s) = range.trim().split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    let total = if total.trim() == "*" { None } else { Some(total.trim().parse::<u64>().ok()?) };
    Some((start, end, total))
}

async fn probe_remote_total(client: &reqwest::Client, url: &str, referer: &str) -> Option<u64> {
    let resp = client.get(url)
        .header(reqwest::header::REFERER, referer)
        .header(reqwest::header::RANGE, "bytes=0-0")
        .send().await.ok()?;
    if let Some(v) = resp.headers().get(reqwest::header::CONTENT_RANGE).and_then(|v| v.to_str().ok()) {
        if let Some((_, _, Some(total))) = parse_content_range(v) { return Some(total); }
    }
    if resp.status().is_success() { return resp.content_length(); }
    None
}

type DlUrlFuture = Pin<Box<dyn Future<Output = Result<(String, Option<u64>), String>> + Send>>;

async fn dl_refresh_url(refresh: &mut (dyn FnMut() -> DlUrlFuture + Send), cancel: &mut watch::Receiver<bool>) -> Option<(String, Option<u64>)> {
    let fut = refresh();
    tokio::select! {
        biased;
        _ = wait_flag(cancel) => None,
        r = tokio::time::timeout(Duration::from_secs(8), fut) => match r {
            Ok(Ok((u, e))) if !u.trim().is_empty() => Some((u, e)),
            _ => None,
        }
    }
}

/// Wait out a retry backoff, or return early when paused/cancelled.
#[allow(clippy::too_many_arguments)]
async fn dl_retry_pause(
    cancel: &mut watch::Receiver<bool>,
    pause: &mut watch::Receiver<bool>,
    no_progress: &mut u32,
    max_fail: u32,
    last_error: &str,
    received: u64,
    total: u64,
    on_event: &mut (dyn FnMut(&DlEvent) + Send),
) -> Result<(), DlError> {
    *no_progress = no_progress.saturating_add(1);
    if *no_progress > max_fail {
        on_event(&DlEvent::simple("error", received, total, None, Some(last_error)));
        let keep = if received > 0 { "，已保留断点，稍后可重试续传" } else { "" };
        return Err(DlError::Fatal(format!("{last_error}（已自动重试 {max_fail} 次仍未成功{keep}）")));
    }
    let delay = dl_retry_delay(*no_progress);
    let attempt_no = *no_progress;
    let msg = format!("{last_error}；{:.1} 秒后自动重试（第 {} 次）", delay.as_secs_f64(), attempt_no);
    on_event(&DlEvent {
        stage: "retry", received, total, percent: dl_pct(received, total), speed: 0.0, eta: None,
        attempt: attempt_no, delay_ms: Some(delay.as_millis() as u64), message: Some(msg), error: None,
    });
    tokio::select! {
        biased;
        _ = wait_flag(cancel) => return Err(DlError::Cancelled),
        _ = wait_flag(pause) => return Ok(()),
        _ = tokio::time::sleep(delay) => {}
    }
    if ctl_flag(cancel) { return Err(DlError::Cancelled); }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn stream_download_resilient(
    client: &reqwest::Client,
    initial_url: &str,
    referer: &str,
    part: &Path,
    expected_size: Option<u64>,
    strict_size: bool,
    reject_non_audio_ct: bool,
    disk_dir: &Path,
    cancel: &mut watch::Receiver<bool>,
    pause: &mut watch::Receiver<bool>,
    on_event: &mut (dyn FnMut(&DlEvent) + Send),
    refresh_url: &mut (dyn FnMut() -> DlUrlFuture + Send),
) -> Result<u64, DlError> {
    use reqwest::header::{ACCEPT, CONTENT_RANGE, RANGE, REFERER};
    use reqwest::StatusCode;
    use std::io::Write as _;

    let idle_timeout = dl_idle_timeout();
    let max_fail = dl_max_no_progress();
    let progress_gap = dl_progress_ms();
    let mut url = initial_url.to_string();
    let mut expected = expected_size;
    let mut total: u64 = expected.unwrap_or(0);
    let mut total_auth = false;
    let mut received: u64 = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if received > 0 && expected.map(|e| received > e).unwrap_or(false) {
        let _ = std::fs::remove_file(part);
        received = 0;
    }
    let mut no_progress: u32 = 0;
    let mut attempt: u32 = 0;
    let mut restarts: u32 = 0;
    let mut bad_ct: u32 = 0;
    let mut last_error = String::new();

    if received > 0 {
        on_event(&DlEvent::simple("resuming", received, total, Some("检测到未完成的下载，正在续传…"), None));
    }

    'outer: loop {
        // ---------- pause / cancel gate ----------
        if ctl_flag(cancel) { return Err(DlError::Cancelled); }
        if *pause.borrow() {
            on_event(&DlEvent::simple("paused", received, total, Some("已暂停下载"), None));
            while *pause.borrow() {
                tokio::select! {
                    _ = wait_flag(cancel) => return Err(DlError::Cancelled),
                    res = pause.changed() => { if res.is_err() { break; } }
                }
            }
            if ctl_flag(cancel) { return Err(DlError::Cancelled); }
            on_event(&DlEvent::simple("resumed", received, total, Some("已继续下载"), None));
        }
        if total_auth && total > 0 && received >= total {
            if received == total { return Ok(received); }
            let _ = std::fs::remove_file(part);
            received = 0; total_auth = false; total = expected.unwrap_or(0);
        }
        attempt = attempt.saturating_add(1);
        let attempt_base = received;

        // ---------- send request ----------
        let mut req = client.get(&url)
            .header(REFERER, referer)
            .header(ACCEPT, "audio/*,application/octet-stream,*/*;q=0.8");
        if received > 0 { req = req.header(RANGE, format!("bytes={received}-")); }
        let send_result = tokio::select! {
            biased;
            _ = wait_flag(cancel) => return Err(DlError::Cancelled),
            _ = wait_flag(pause) => continue 'outer,
            r = req.send() => r,
        };
        let resp = match send_result {
            Ok(r) => r,
            Err(e) => {
                last_error = format!("网络连接失败: {}", netease::error_chain(&e));
                if no_progress >= 1 && no_progress % 2 == 0 {
                    if let Some((nu, ne)) = dl_refresh_url(refresh_url, cancel).await {
                        if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                        url = nu;
                        if ne.is_some() { expected = ne; }
                    } else if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                }
                dl_retry_pause(cancel, pause, &mut no_progress, max_fail, &last_error, received, total, on_event).await?;
                continue 'outer;
            }
        };
        let status = resp.status();

        // ---------- 416: stale or complete partial ----------
        if status == StatusCode::RANGE_NOT_SATISFIABLE && received > 0 {
            let probe = tokio::select! {
                biased;
                _ = wait_flag(cancel) => return Err(DlError::Cancelled),
                r = probe_remote_total(client, &url, referer) => r,
            };
            match probe {
                Some(t) if t == received => return Ok(received),
                Some(t) => {
                    // The remote file is smaller/larger than our partial: start over with the real size.
                    let _ = std::fs::remove_file(part);
                    received = 0; total = t; total_auth = true; expected = Some(t);
                    restarts += 1;
                    if restarts <= 6 { continue 'outer; }
                    return Err(DlError::Fatal("下载失败：服务器多次拒绝断点续传".into()));
                }
                None => {
                    // Could not probe the remote size (possibly a transient network error):
                    // keep the partial file and retry instead of throwing the progress away.
                    last_error = "断点校验失败（HTTP 416）".into();
                    dl_retry_pause(cancel, pause, &mut no_progress, max_fail, &last_error, received, total, on_event).await?;
                    continue 'outer;
                }
            }
        }

        let mut response_ok = false;

        if status == StatusCode::PARTIAL_CONTENT {
            let cr = resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(parse_content_range);
            match cr {
                Some((start, _end, cr_total)) => {
                    if start != received {
                        last_error = format!("服务器返回的续传区间异常（起始 {}，期望 {}）", start, received);
                        if received > 0 {
                            let _ = std::fs::remove_file(part);
                            received = 0; total_auth = false; total = expected.unwrap_or(0);
                            restarts += 1;
                            if restarts <= 8 { continue 'outer; }
                            return Err(DlError::Fatal("下载失败：服务器返回的续传区间异常".into()));
                        }
                    } else {
                        if let Some(t) = cr_total {
                            if total_auth && total > 0 && total != t && received > 0 {
                                // Remote file changed (for example the refreshed link switched quality): start over.
                                let _ = std::fs::remove_file(part);
                                received = 0; total_auth = false; total = t;
                                restarts += 1;
                                if restarts <= 8 { continue 'outer; }
                                return Err(DlError::Fatal("下载失败：文件内容发生变化".into()));
                            }
                            total = t; total_auth = true;
                            if expected.is_none() { expected = Some(t); }
                        } else if let Some(len) = resp.content_length() {
                            total = received.saturating_add(len); total_auth = true;
                        } else {
                            total = expected.unwrap_or(0); total_auth = false;
                        }
                        response_ok = true;
                    }
                }
                None => {
                    if received == 0 {
                        if let Some(len) = resp.content_length() { total = len; total_auth = true; }
                        response_ok = true;
                    } else {
                        // Partial response without Content-Range cannot be trusted: restart from zero.
                        let _ = std::fs::remove_file(part);
                        received = 0; total_auth = false; total = expected.unwrap_or(0);
                        restarts += 1;
                        if restarts <= 8 { continue 'outer; }
                        return Err(DlError::Fatal("下载失败：服务器返回了无法识别的续传响应".into()));
                    }
                }
            }
        } else if status.is_success() {
            // 200 OK: the full file from byte 0.  If we had a partial, start over cleanly.
            let cl = resp.content_length();
            if let (Some(exp), Some(got)) = (expected, cl) {
                if strict_size && exp != got {
                    return Err(DlError::Fatal(format!("音频文件大小与歌曲信息不一致（期望 {} 字节，实际 {} 字节）", exp, got)));
                }
            }
            if received > 0 {
                let _ = std::fs::remove_file(part);
                received = 0;
                if let Some((nu, ne)) = dl_refresh_url(refresh_url, cancel).await {
                    if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                    url = nu;
                    if ne.is_some() { expected = ne; }
                }
                on_event(&DlEvent::simple("resuming", 0, cl.or(expected).unwrap_or(0), Some("服务器不支持断点续传，正在重新下载…"), None));
                restarts += 1;
                if restarts <= 8 { continue 'outer; }
                // Too many restarts: fall through and accept the full body once.
            }
            if let Some(len) = cl { total = len; total_auth = true; }
            else { total = expected.unwrap_or(0); total_auth = false; }
            response_ok = true;
        } else if status.is_server_error() || status.as_u16() == 429 || status.as_u16() == 408 {
            last_error = format!("下载服务器暂时不可用（HTTP {}）", status.as_u16());
            if received == 0 { total = expected.unwrap_or(0); }
            if no_progress >= 2 && no_progress % 3 == 0 {
                if let Some((nu, ne)) = dl_refresh_url(refresh_url, cancel).await {
                    if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                    let changed = nu != url;
                    url = nu;
                    if ne.is_some() { expected = ne; }
                    // A fresh link is worth trying right away without spending another retry.
                    if changed { restarts += 1; if restarts <= 12 { continue 'outer; } }
                } else if ctl_flag(cancel) { return Err(DlError::Cancelled); }
            }
            dl_retry_pause(cancel, pause, &mut no_progress, max_fail, &last_error, received, total, on_event).await?;
            continue 'outer;
        } else {
            // 4xx (or unfollowed 3xx): most likely an expired / unauthorized CDN link.
            last_error = format!("下载链接已失效或无法访问（HTTP {}）", status.as_u16());
            match dl_refresh_url(refresh_url, cancel).await {
                Some((nu, ne)) => {
                    if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                    url = nu;
                    if ne.is_some() { expected = ne; }
                    // The fresh link points at the same logical file; keep the partial
                    // (a changed file is detected via Content-Range on the next response).
                    restarts += 1;
                    if restarts <= 12 { continue 'outer; }
                }
                None => {
                    if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                    last_error = format!("{last_error}（刷新下载链接失败）");
                }
            }
            dl_retry_pause(cancel, pause, &mut no_progress, max_fail, &last_error, received, total, on_event).await?;
            continue 'outer;
        }

        if !response_ok {
            dl_retry_pause(cancel, pause, &mut no_progress, max_fail, &last_error, received, total, on_event).await?;
            continue 'outer;
        }

        if strict_size {
            if let (Some(exp), true) = (expected, total_auth) {
                if total > 0 && total != exp {
                    return Err(DlError::Fatal(format!("音频文件大小与歌曲信息不一致（期望 {} 字节，实际 {} 字节）", exp, total)));
                }
            }
        }

        // ---------- content type sanity check (QQ CDN may answer with HTML/JSON errors) ----------
        if reject_non_audio_ct {
            if let Some(ct) = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) {
                let ct_l = ct.to_ascii_lowercase();
                if ct_l.starts_with("text/") || ct_l.contains("json") || ct_l.contains("html") {
                    bad_ct += 1;
                    last_error = format!("下载失败：链接返回非音频内容（{ct}）");
                    match dl_refresh_url(refresh_url, cancel).await {
                        Some((nu, ne)) => {
                            if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                            if nu != url {
                                url = nu;
                                if ne.is_some() { expected = ne; }
                                bad_ct = 0;
                                restarts += 1;
                                if restarts <= 12 { continue 'outer; }
                            }
                        }
                        None => { if ctl_flag(cancel) { return Err(DlError::Cancelled); } }
                    }
                    if bad_ct > 2 { return Err(DlError::Fatal(last_error)); }
                    dl_retry_pause(cancel, pause, &mut no_progress, max_fail, &last_error, received, total, on_event).await?;
                    continue 'outer;
                }
            }
        }

        // ---------- disk space check ----------
        let remaining = if total > received { total - received } else { 0 };
        if let Err(e) = check_disk_space(disk_dir, remaining) {
            on_event(&DlEvent::simple("error", received, total, None, Some(&e)));
            let _ = std::fs::remove_file(part);
            return Err(DlError::Fatal(e));
        }

        // ---------- stream body to the .part file ----------
        if received == 0 && part.exists() { let _ = std::fs::remove_file(part); }
        let end: StreamEnd = {
            let mut file = match std::fs::OpenOptions::new().create(true).append(true).open(part) {
                Ok(f) => f,
                Err(e) => return Err(DlError::Fatal(format!("无法创建临时文件: {e}"))),
            };
            let mut stream = resp.bytes_stream();
            let mut end = StreamEnd::Interrupted("下载中断".into());
            let mut next_disk_check = received.saturating_add(1024 * 1024);
            let mut last_emit = std::time::Instant::now();
            let mut win_start = last_emit;
            let mut win_bytes = received;
            let mut smooth_speed = 0f64;
            loop {
                let next = tokio::select! {
                    biased;
                    _ = wait_flag(cancel) => { return Err(DlError::Cancelled); }
                    _ = wait_flag(pause) => { end = StreamEnd::Paused; break; }
                    r = tokio::time::timeout(idle_timeout, stream.next()) => r,
                };
                match next {
                    Err(_) => {
                        end = StreamEnd::Interrupted(format!("网络长时间无响应（超过 {} 秒）", idle_timeout.as_secs()));
                        break;
                    }
                    Ok(None) => {
                        if total_auth && total > 0 {
                            if received < total {
                                end = StreamEnd::Interrupted(format!("连接提前中断（已下载 {} / {}）", fmt_size(received), fmt_size(total)));
                            } else {
                                end = StreamEnd::Complete;
                            }
                        } else if received == 0 {
                            end = StreamEnd::Fatal("下载失败：未收到音频数据".into());
                        } else if total > 0 && received != total {
                            end = StreamEnd::Fatal(format!("下载不完整：期望 {} 字节，实际 {} 字节", total, received));
                        } else {
                            if total == 0 { total = received; }
                            end = StreamEnd::Complete;
                        }
                        break;
                    }
                    Ok(Some(Err(e))) => {
                        end = StreamEnd::Interrupted(format!("下载中断: {}", netease::error_chain(&e)));
                        break;
                    }
                    Ok(Some(Ok(mut bytes))) => {
                        if bytes.is_empty() { continue; }
                        if total_auth && total > 0 && received + bytes.len() as u64 > total {
                            let take = (total - received) as usize;
                            bytes.truncate(take);
                            if bytes.is_empty() { end = StreamEnd::Complete; break; }
                        }
                        if let Err(e) = file.write_all(&bytes) {
                            return Err(DlError::Fatal(format!("写入失败（可能磁盘空间不足）: {e}")));
                        }
                        received += bytes.len() as u64;
                        if received >= next_disk_check {
                            next_disk_check = received.saturating_add(1024 * 1024);
                            let remain = if total_auth && total > received { total - received } else { 0 };
                            if let Err(e) = check_disk_space(disk_dir, remain) {
                                on_event(&DlEvent::simple("error", received, total, None, Some(&e)));
                                return Err(DlError::Fatal(e));
                            }
                        }
                        let done_now = total_auth && total > 0 && received >= total;
                        let now = std::time::Instant::now();
                        if done_now || now.duration_since(last_emit).as_millis() as u64 >= progress_gap {
                            let win = now.duration_since(win_start).as_secs_f64().max(0.001);
                            let inst = (received - win_bytes) as f64 / win;
                            smooth_speed = if smooth_speed <= 0.0 { inst } else { smooth_speed * 0.55 + inst * 0.45 };
                            win_start = now;
                            win_bytes = received;
                            last_emit = now;
                            let eta = if total_auth && total > received && smooth_speed > 1.0 {
                                Some(((total - received) as f64 / smooth_speed).ceil() as u64)
                            } else { None };
                            on_event(&DlEvent {
                                stage: "downloading", received, total, percent: dl_pct(received, total),
                                speed: smooth_speed, eta, attempt, delay_ms: None, message: None, error: None,
                            });
                        }
                        if done_now { end = StreamEnd::Complete; break; }
                    }
                }
            }
            end
        };
        // `file`/`stream` are dropped here.
        match end {
            StreamEnd::Complete => return Ok(received),
            StreamEnd::Fatal(msg) => {
                let _ = std::fs::remove_file(part);
                on_event(&DlEvent::simple("error", received, total, None, Some(&msg)));
                return Err(DlError::Fatal(msg));
            }
            StreamEnd::Paused => continue 'outer,
            StreamEnd::Interrupted(msg) => {
                last_error = msg;
                if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                if received > attempt_base {
                    // Real bytes arrived before the interruption: reset the no-progress
                    // budget and resume quickly from the new offset.
                    no_progress = 0;
                    let pre = if total_auth && total > 0 {
                        format!("连接中断，正在续传（{} / {}）…", fmt_size(received), fmt_size(total))
                    } else {
                        format!("连接中断，正在续传（已下载 {}）…", fmt_size(received))
                    };
                    on_event(&DlEvent::simple("resuming", received, total, Some(&pre), None));
                    tokio::select! {
                        biased;
                        _ = wait_flag(cancel) => return Err(DlError::Cancelled),
                        _ = wait_flag(pause) => continue 'outer,
                        _ = tokio::time::sleep(Duration::from_millis(350)) => {}
                    }
                    if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                    continue 'outer;
                }
                // No new bytes: refresh the link occasionally (CDN URLs expire), then back off.
                if no_progress % 2 == 0 {
                    if let Some((nu, ne)) = dl_refresh_url(refresh_url, cancel).await {
                        if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                        url = nu;
                        if ne.is_some() { expected = ne; }
                    } else if ctl_flag(cancel) { return Err(DlError::Cancelled); }
                }
                dl_retry_pause(cancel, pause, &mut no_progress, max_fail, &last_error, received, total, on_event).await?;
                continue 'outer;
            }
        }
    }
}

struct FinalizeRequest {
    part: PathBuf,
    dir: PathBuf,
    base: String,
    meta: tagger::SongMeta,
    /// Already converted to a square JPEG; side length ≤ `cover_max_side`.
    cover: Option<Vec<u8>>,
    /// 0 = no cover expected; otherwise maximum allowed cover side length.
    cover_max_side: u32,
    /// Already formatted (translation mode) and sanitised for `.lrc` / embedding.
    lyric_text: String,
    want_sidecar: bool,
    want_embed: bool,
    write_metadata: bool,
    /// Forced comment (NetEase song id marker); written even when metadata is off.
    comment: Option<String>,
    channel_limit: media::ChannelLimit,
    quality_label: String,
}

struct FinalizeResult {
    path: PathBuf,
    lrc_path: Option<PathBuf>,
    size: u64,
    final_ext: String,
    label: String,
    transcoded: bool,
    info: media::AudioInfo,
    source_codec: String,
    source_container: String,
    notes: Vec<String>,
}

fn temp_output_path(dir: &Path, ext: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    dir.join(format!(".musichub-out-{}-{}.tmp.{}", std::process::id(), nanos, ext))
}

/// Standardise, tag, verify and only then publish a downloaded audio file.
///
/// 1. Probe the raw download with ffmpeg.  In compatibility mode the audio
///    quality is never lowered: FLAC (any sample rate / bit depth / channels),
///    MPEG-1 Layer III MP3 and AAC-in-M4A files are kept untouched; other
///    lossless sources are converted to FLAC preserving sample rate, bit depth
///    and channels; other compressed sources are converted to MPEG-1 Layer III
///    MP3 preserving sample rate, channels and nearest standard CBR bitrate,
///    or decoded to lossless FLAC when MP3 cannot represent them without
///    lowering quality (multichannel / high-bitrate / non-MPEG-1 sample rate).
/// 2. Strip all previous tags and write fresh standard metadata (ID3v2.3 for
///    MP3, Vorbis Comments for FLAC, iTunes ilst for M4A), a JPEG ≤500×500
///    cover and sanitised lyrics.
/// 3. Fully verify the finished file (compatibility format parameters, MPEG-1
///    Layer III header, complete ffmpeg decode, tag/cover/lyrics read-back).
///    Only when every check passes is the file renamed to its final output
///    name; otherwise the temporary output is removed so broken or downgraded
///    files never reach the download folder.
fn finalize_and_standardize(req: FinalizeRequest) -> Result<FinalizeResult, String> {
    let ffmpeg = media::ffmpeg_path()?;
    let mut notes: Vec<String> = Vec::new();
    let source_info = media::probe(&ffmpeg, &req.part).map_err(|e| {
        let _ = std::fs::remove_file(&req.part);
        format!("源音频校验失败: {e}")
    })?;
    if source_info.duration_secs <= 0.0 {
        let _ = std::fs::remove_file(&req.part);
        return Err("源音频校验失败：时长无效".into());
    }

    // MP3 is only kept untouched when its frames really are MPEG-1 Layer III.
    // A channel limit (stereo / mono) forces a downmix when the source exceeds it.
    let compatible_ext = source_info.compatible_ext_with(req.channel_limit).filter(|ext| {
        *ext != "mp3" || media::mp3_is_mpeg1_layer3(&req.part)
    });
    let (candidate, final_ext, transcoded): (PathBuf, String, bool) = match compatible_ext {
        Some(ext) => {
            // Move the already-compliant download to a temporary output file with the
            // proper extension: tag libraries (Lofty) detect the container by extension.
            let tmp = temp_output_path(&req.dir, ext);
            if std::fs::rename(&req.part, &tmp).is_err() {
                if let Err(e2) = std::fs::copy(&req.part, &tmp) {
                    let _ = std::fs::remove_file(&req.part);
                    return Err(format!("准备输出文件失败: {e2}"));
                }
                let _ = std::fs::remove_file(&req.part);
            }
            (tmp, ext.to_string(), false)
        }
        None => {
            let target = source_info.target_format_with(req.channel_limit);
            let dst = temp_output_path(&req.dir, target.ext());
            if let Err(e) = media::transcode_standard(&ffmpeg, &req.part, &dst, &source_info, req.channel_limit) {
                let _ = std::fs::remove_file(&dst);
                let _ = std::fs::remove_file(&req.part);
                return Err(e);
            }
            let _ = std::fs::remove_file(&req.part);
            (dst, target.ext().to_string(), true)
        }
    };

    let embed = if req.want_embed && !req.lyric_text.trim().is_empty() {
        Some(req.lyric_text.as_str())
    } else {
        None
    };
    let expect_cover = req.write_metadata && req.cover.is_some();
    if let Err(e) = tagger::write_tags_ext(&candidate, &req.meta, req.cover.as_deref(), embed, req.write_metadata, req.comment.as_deref()) {
        let _ = std::fs::remove_file(&candidate);
        return Err(format!("写入标准元数据失败: {e}"));
    }
    let info = match media::verify_standard_output(&ffmpeg, &candidate, &final_ext) {
        Ok(i) => i,
        Err(e) => {
            let _ = std::fs::remove_file(&candidate);
            return Err(format!("输出校验未通过，未生成文件: {e}"));
        }
    };
    let want_channels = source_info.effective_channels(req.channel_limit);
    if want_channels > 0 && info.channels != want_channels {
        let _ = std::fs::remove_file(&candidate);
        return Err(format!(
            "输出校验未通过：声道数不符合要求（期望 {} 声道，实际 {} 声道）",
            want_channels, info.channels
        ));
    }
    let expected_title = if req.write_metadata { req.meta.title.as_str() } else { "" };
    let cover_max = req.cover_max_side.max(1);
    if let Err(e) = tagger::verify_tags(&candidate, expected_title, expect_cover, embed.is_some(), cover_max, req.comment.as_deref()) {
        let _ = std::fs::remove_file(&candidate);
        return Err(format!("输出标签校验未通过，未生成文件: {e}"));
    }
    let size = std::fs::metadata(&candidate).map(|m| m.len()).unwrap_or(0);
    if size < 1024 {
        let _ = std::fs::remove_file(&candidate);
        return Err("输出校验未通过：文件过小".into());
    }
    let path = finalize_download(&candidate, &req.dir, &req.base, &final_ext)?;
    let mut lrc_path = None;
    if req.want_sidecar && !req.lyric_text.trim().is_empty() {
        // Never overwrite a sidecar that belongs to another file with the same base
        // name but a different audio extension.
        let mut lp = path.with_extension("lrc");
        if lp.exists() {
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("lyrics").to_string();
            let mut n = 2;
            loop {
                let cand = req.dir.join(format!("{stem} ({n}).lrc"));
                if !cand.exists() { lp = cand; break; }
                n += 1;
            }
        }
        match std::fs::write(&lp, req.lyric_text.as_bytes()) {
            Ok(()) => lrc_path = Some(lp),
            Err(e) => notes.push(format!("歌词文件写入失败: {e}")),
        }
    }
    let label = if transcoded { media::standard_label(&info) } else { req.quality_label };
    Ok(FinalizeResult {
        path, lrc_path, size, final_ext, label, transcoded, info,
        source_codec: source_info.codec, source_container: source_info.container, notes,
    })
}

#[tauri::command]
async fn download_song(
    app: AppHandle,
    state: State<'_, AppState>,
    song_id: i64,
    task_key: Option<String>,
    number: Option<u32>,
) -> Result<Value, String> {
    let _guard = DownloadGuard::acquire(&app);
    let mut settings = load_settings();
    let requested_quality = settings.netease_quality.clone();
    let write_metadata = settings.metadata_write;
    let hq_cover = settings.hq_cover;
    let cover_limit = settings.cover_limit;
    let channel_limit = media::ChannelLimit::from_setting(&settings.channels);
    let want_sidecar = settings.lyrics_sidecar;
    let want_embed = settings.lyrics_embed;
    let translation_mode = lyrics::TranslationMode::from_setting(&settings.lyrics_translation);
    let auto_number = settings.auto_number;
    // Register the cancel/pause control before any network work so a task can be
    // cancelled or paused even while its metadata and download link are resolving.
    let reg_key = task_key.clone().unwrap_or_else(|| format!("ne:{song_id}"));
    let mut ctl = DownloadCtl::register(&reg_key);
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

    // Batch auto-numbering: "000 <title>", "001 <title>"… in list order.
    let base = if auto_number && number.is_some() {
        format!("{:03} {}", number.unwrap_or(0), title)
    } else {
        format_song_name(&settings.netease_naming, title, &artist, album)
    };
    let (dir, dir_warning) = resolve_download_dir(&mut settings, false);
    let dir_fallback = dir_warning.is_some();
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建下载目录: {e}"))?;
    let (part, _part_guard) = claim_part_path(&dir, &format!("ne-{song_id}"), ext);

    let task_key_ref = task_key.as_deref();
    let mut on_event = |ev: &DlEvent| {
        let mut obj = serde_json::Map::new();
        if let Some(k) = task_key_ref { obj.insert("task_key".into(), json!(k)); }
        obj.insert("song_id".into(), json!(song_id));
        obj.insert("title".into(), json!(title));
        obj.insert("stage".into(), json!(ev.stage));
        obj.insert("received".into(), json!(ev.received));
        obj.insert("total".into(), json!(ev.total));
        obj.insert("percent".into(), json!(ev.percent));
        obj.insert("speed".into(), json!(ev.speed));
        obj.insert("eta".into(), ev.eta.map(|v| json!(v)).unwrap_or(Value::Null));
        obj.insert("attempt".into(), json!(ev.attempt));
        if let Some(d) = ev.delay_ms { obj.insert("delay_ms".into(), json!(d)); }
        if let Some(m) = &ev.message { obj.insert("message".into(), json!(m)); }
        if let Some(e) = &ev.error { obj.insert("error".into(), json!(e)); }
        let _ = app.emit("download-progress", Value::Object(obj));
    };
    let refresh_client = state.client.clone();
    let refresh_cookie = cookie.clone();
    let refresh_quality = requested_quality.clone();
    let mut refresh = move || -> DlUrlFuture {
        let c = refresh_client.clone();
        let ck = refresh_cookie.clone();
        let q = refresh_quality.clone();
        Box::pin(async move {
            let info = tokio::time::timeout(
                Duration::from_secs(10),
                netease::song_url_with_fallback(&c, song_id, &q, &ck),
            ).await.map_err(|_| "刷新下载链接超时".to_string())??;
            let u = info["url"].as_str().unwrap_or("").to_string();
            if u.is_empty() { return Err("无可用播放链接".to_string()); }
            Ok((u, info["size"].as_u64().filter(|v| *v > 0)))
        })
    };
    let api_size = url_info["size"].as_u64().filter(|v| *v > 0);
    let received = match stream_download_resilient(
        media_client(), &url, "https://music.163.com/", &part, api_size, false, false, &dir,
        &mut ctl.cancel, &mut ctl.pause, &mut on_event, &mut refresh,
    ).await {
        Ok(n) => n,
        Err(DlError::Cancelled) => { let _ = std::fs::remove_file(&part); return Err("已取消下载".to_string()); }
        Err(DlError::Fatal(msg)) => return Err(msg),
    };
    let _ = received;
    let mut notes: Vec<String> = Vec::new();
    let want_lyrics = want_sidecar || want_embed;
    let mut lyric_text = String::new();
    if want_lyrics {
        match netease::lyric(&state.client, song_id, &cookie).await {
            Ok((orig, trans)) => {
                lyric_text = lyrics::format_download_lyrics_mode(&orig, &trans, translation_mode);
                if lyric_text.trim().is_empty() {
                    notes.push("未找到歌词".into());
                }
            }
            Err(e) => notes.push(format!("歌词获取失败: {e}")),
        }
    }
    let cover_cap: u32 = if hq_cover { tagger::HQ_COVER_MAX_SIDE } else { cover_limit };
    let want_cover = write_metadata && cover_cap > 0;
    let cover: Option<Vec<u8>> = if want_cover {
        if pic_url.trim().is_empty() {
            notes.push("缺少封面地址".into());
            None
        } else {
            let mut candidates: Vec<String> = Vec::new();
            if hq_cover {
                for size in [1200u32, 800] {
                    let u = ne_cover_with_size(&pic_url, size);
                    if !u.is_empty() && !candidates.contains(&u) { candidates.push(u); }
                }
            }
            if !candidates.contains(&pic_url) { candidates.push(pic_url.clone()); }
            match fetch_cover_as_jpeg(&state.client, &candidates, Some("https://music.163.com/"), cover_cap).await {
                Ok(jpeg) => Some(jpeg),
                Err(e) => { notes.push(e); None }
            }
        }
    } else { None };

    let meta = tagger::SongMeta {
        title: title.to_string(), artist: artist.clone(), album: album.to_string(),
        year, track, disc: None,
    };
    let original_label = netease_quality_display(&actual_quality, url_info["sr"].as_u64().unwrap_or(0) as u32, &typ);
    let req = FinalizeRequest {
        part: part.clone(), dir: dir.clone(), base: base.clone(), meta, cover,
        cover_max_side: if want_cover { cover_cap } else { 0 },
        lyric_text, want_sidecar, want_embed, write_metadata,
        comment: Some(tagger::netease_id_comment(song_id)),
        channel_limit, quality_label: original_label,
    };
    let fin = tauri::async_runtime::spawn_blocking(move || finalize_and_standardize(req))
        .await.map_err(|e| format!("音频处理线程异常: {e}"))??;

    let mut warnings: Vec<String> = Vec::new();
    if let Some(w) = dir_warning { warnings.push(w); }
    warnings.extend(notes);
    warnings.extend(fin.notes);
    let warning = warnings.join("；");
    let degraded = requested_quality != "default" && actual_quality != requested_quality;
    Ok(json!({
        "path": fin.path.to_string_lossy(),
        "lrc": fin.lrc_path.map(|p| p.to_string_lossy().to_string()),
        "size": fin.size,
        "quality": actual_quality,
        "requested_quality": requested_quality,
        "level": actual_quality,
        "label": fin.label,
        "degraded": degraded,
        "transcoded": fin.transcoded,
        "format": fin.final_ext,
        "source_codec": fin.source_codec,
        "source_container": fin.source_container,
        "dir_fallback": dir_fallback,
        "type": fin.final_ext,
        "br": fin.info.bit_rate,
        "sr": fin.info.sample_rate,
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
        let degraded = requested != "default" && actual != requested;
        Ok(json!({
            "url": info["url"],
            "quality": actual,
            "requested": requested,
            "degraded": degraded,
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
        let degraded = requested != "default" && actual != requested;
        Ok(json!({
            "url": url,
            "quality": actual,
            "sr": sr,
            "type": typ,
            "requested": requested,
            "degraded": degraded,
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
async fn qq_search_albums(state: State<'_, AppState>, keyword: String, limit: Option<usize>) -> Result<Vec<Value>, String> {
    let cred = qq_of(&state)?;
    qqmusic::search_albums(&state.client, &cred, &keyword, limit.unwrap_or(30).min(60)).await
}

#[tauri::command]
async fn qq_search_artists(state: State<'_, AppState>, keyword: String, limit: Option<usize>) -> Result<Vec<Value>, String> {
    let cred = qq_of(&state)?;
    qqmusic::search_artists(&state.client, &cred, &keyword, limit.unwrap_or(30).min(60)).await
}

#[tauri::command]
async fn qq_album_detail(state: State<'_, AppState>, mid: String) -> Result<Value, String> {
    let cred = qq_of(&state)?;
    qqmusic::album_detail(&state.client, &cred, &mid).await
}

#[tauri::command]
async fn qq_artist_detail(state: State<'_, AppState>, mid: String) -> Result<Value, String> {
    let cred = qq_of(&state)?;
    qqmusic::artist_detail(&state.client, &cred, &mid).await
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
    // Accept both query-style links (songmid=..., songid=...) and the share-style
    // path `https://y.qq.com/n/ryqq/songDetail/<mid>`.
    let re_mid = Regex::new(r"(?:songmid=|/songDetail/)([A-Za-z0-9]+)").unwrap();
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
    task_key: Option<String>,
    number: Option<u32>,
) -> Result<Value, String> {
    let _guard = DownloadGuard::acquire(&app);
    let mut settings = load_settings();
    let requested_quality = settings.qq_quality.clone();
    let write_metadata = settings.metadata_write;
    let hq_cover = settings.hq_cover;
    let cover_limit = settings.cover_limit;
    let channel_limit = media::ChannelLimit::from_setting(&settings.channels);
    let want_sidecar = settings.lyrics_sidecar;
    let want_embed = settings.lyrics_embed;
    let translation_mode = lyrics::TranslationMode::from_setting(&settings.lyrics_translation);
    let auto_number = settings.auto_number;
    // Register the cancel/pause control before any network work so a task can be
    // cancelled or paused even while its metadata and download link are resolving.
    let reg_key = task_key.clone().unwrap_or_else(|| format!("qq:{mid}"));
    let mut ctl = DownloadCtl::register(&reg_key);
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
    let base = if auto_number && number.is_some() {
        format!("{:03} {}", number.unwrap_or(0), title)
    } else {
        format_song_name(&settings.qq_naming, title, &artist, album)
    };
    let (dir, dir_warning) = resolve_download_dir(&mut settings, true);
    let dir_fallback = dir_warning.is_some();
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建下载目录: {e}"))?;
    let (part, _part_guard) = claim_part_path(&dir, &format!("qq-{mid}"), ext);

    let task_key_ref = task_key.as_deref();
    let mid_for_evt: &str = &mid;
    let mut on_event = |ev: &DlEvent| {
        let mut obj = serde_json::Map::new();
        if let Some(k) = task_key_ref { obj.insert("task_key".into(), json!(k)); }
        obj.insert("mid".into(), json!(mid_for_evt));
        obj.insert("title".into(), json!(title));
        obj.insert("stage".into(), json!(ev.stage));
        obj.insert("received".into(), json!(ev.received));
        obj.insert("total".into(), json!(ev.total));
        obj.insert("percent".into(), json!(ev.percent));
        obj.insert("speed".into(), json!(ev.speed));
        obj.insert("eta".into(), ev.eta.map(|v| json!(v)).unwrap_or(Value::Null));
        obj.insert("attempt".into(), json!(ev.attempt));
        if let Some(d) = ev.delay_ms { obj.insert("delay_ms".into(), json!(d)); }
        if let Some(m) = &ev.message { obj.insert("message".into(), json!(m)); }
        if let Some(e) = &ev.error { obj.insert("error".into(), json!(e)); }
        let _ = app.emit("download-progress", Value::Object(obj));
    };
    let refresh_client = state.client.clone();
    let refresh_cred = cred.clone();
    let refresh_mid = mid.clone();
    let refresh_mm = media_mid.clone();
    let refresh_quality = requested_quality.clone();
    let refresh_raw = raw.clone();
    let mut refresh = move || -> DlUrlFuture {
        let c = refresh_client.clone();
        let cr = refresh_cred.clone();
        let m = refresh_mid.clone();
        let mm = refresh_mm.clone();
        let q = refresh_quality.clone();
        let raw_c = refresh_raw.clone();
        Box::pin(async move {
            let info = tokio::time::timeout(
                Duration::from_secs(10),
                qqmusic::song_url_info_verified(&c, &cr, &m, &mm, &q, false),
            ).await.map_err(|_| "刷新下载链接超时".to_string())??;
            let u = info["url"].as_str().unwrap_or("").to_string();
            if u.is_empty() { return Err("无可用直链".to_string()); }
            let quality = info["quality"].as_str().unwrap_or(&q).to_string();
            Ok((u, qqmusic::expected_size(&raw_c, &quality)))
        })
    };
    let received = match stream_download_resilient(
        media_client(), &url, "https://y.qq.com/", &part, expected_size, true, true, &dir,
        &mut ctl.cancel, &mut ctl.pause, &mut on_event, &mut refresh,
    ).await {
        Ok(n) => n,
        Err(DlError::Cancelled) => { let _ = std::fs::remove_file(&part); return Err("已取消下载".to_string()); }
        Err(DlError::Fatal(msg)) => return Err(msg),
    };
    let _ = received;
    let mut notes: Vec<String> = Vec::new();
    let want_lyrics = want_sidecar || want_embed;
    let mut lyric_text = String::new();
    if want_lyrics {
        match qqmusic::lyric(&state.client, &cred, &mid).await {
            Ok((orig, trans)) => {
                lyric_text = lyrics::format_download_lyrics_mode(&orig, &trans, translation_mode);
                if lyric_text.trim().is_empty() { notes.push("未找到歌词".into()); }
            }
            Err(e) => notes.push(format!("歌词获取失败: {e}")),
        }
    }
    let cover_cap: u32 = if hq_cover { tagger::HQ_COVER_MAX_SIDE } else { cover_limit };
    let want_cover = write_metadata && cover_cap > 0;
    let cover: Option<Vec<u8>> = if want_cover {
        // Try the largest QQ cover first (R1200 → R800 → R500); normalise to a
        // square JPEG with side ≤ cover_cap (HQ cover lifts the 500 px cap).
        let mut candidates: Vec<String> = Vec::new();
        for size in [1200u32, 800, 500] {
            let u = qqmusic::cover_url(&raw, size);
            if !u.is_empty() && !candidates.contains(&u) { candidates.push(u); }
        }
        if candidates.is_empty() {
            notes.push("缺少封面地址".into());
            None
        } else {
            match fetch_cover_as_jpeg(&state.client, &candidates, Some("https://y.qq.com/"), cover_cap).await {
                Ok(jpeg) => Some(jpeg),
                Err(e) => { notes.push(e); None }
            }
        }
    } else { None };
    let year = raw["time_public"].as_str().filter(|s| !s.is_empty())
        .or_else(|| raw["album"]["time_public"].as_str())
        .and_then(|s| s.get(0..4)).and_then(|s| s.parse::<u32>().ok());
    let track = raw["index_album"].as_u64().filter(|v| *v > 0).map(|v| v as u32);
    let disc = raw["index_cd"].as_u64().filter(|v| *v > 0).map(|v| v as u32);
    let meta = tagger::SongMeta { title: title.into(), artist: artist.clone(), album: album.into(), year, track, disc };
    let req = FinalizeRequest {
        part: part.clone(), dir: dir.clone(), base: base.clone(), meta, cover,
        cover_max_side: if want_cover { cover_cap } else { 0 },
        lyric_text, want_sidecar, want_embed, write_metadata,
        comment: None,
        channel_limit, quality_label: qq_quality_display(&actual_quality),
    };
    let fin = tauri::async_runtime::spawn_blocking(move || finalize_and_standardize(req))
        .await.map_err(|e| format!("音频处理线程异常: {e}"))??;
    let mut warnings: Vec<String> = Vec::new();
    if let Some(w) = dir_warning { warnings.push(w); }
    warnings.extend(notes);
    warnings.extend(fin.notes);
    let warning = warnings.join("；");
    let degraded = requested_quality != "default" && actual_quality != requested_quality;
    Ok(json!({
        "path": fin.path.to_string_lossy(),
        "lrc": fin.lrc_path.map(|p| p.to_string_lossy().to_string()),
        "size": fin.size,
        "quality": actual_quality,
        "requested_quality": requested_quality,
        "label": fin.label,
        "degraded": degraded,
        "transcoded": fin.transcoded,
        "format": fin.final_ext,
        "source_codec": fin.source_codec,
        "source_container": fin.source_container,
        "dir_fallback": dir_fallback,
        "type": fin.final_ext,
        "br": fin.info.bit_rate,
        "sr": fin.info.sample_rate,
        "warning": warning
    }))
}

fn ascii_preview(v: &Value, max: usize) -> String {
    let s = v.to_string();
    let escaped: String = s.chars().map(|c| if c.is_ascii() { c } else { '?' }).collect();
    escaped.chars().take(max).collect()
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
                #[cfg(debug_assertions)]
                for s in v.iter().take(3) {
                    println!("  NE_DEBUG {:?} vip={} fee={:?} priv={:?}", s["name"], s["vip"], s["_fee"], s["_privilege"]);
                }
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
        match netease::search_albums(&client, "周杰伦", 5, &cookie).await {
            Ok(v) => println!("ne_search_albums: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["id"], &x["artist"], x["year"].as_i64(), x["song_count"].as_i64(), !x["pic"].as_str().unwrap_or("").is_empty()))),
            Err(e) => println!("ne_search_albums: ERR {e}"),
        }
        match netease::search_artists(&client, "周杰伦", 5, &cookie).await {
            Ok(v) => println!("ne_search_artists: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["id"], &x["alias"], x["song_count"].as_i64(), x["album_count"].as_i64()))),
            Err(e) => println!("ne_search_artists: ERR {e}"),
        }
        if let Ok(v) = netease::search_albums(&client, "周杰伦", 1, &cookie).await {
            if let Some(id) = v.first().and_then(|x| x["id"].as_i64()) {
                match netease::album_detail(&client, id, &cookie).await {
                    Ok(d) => println!("ne_album_detail({id}): name={:?} artist={:?} songs={} first={:?}", d["name"], d["artist"], d["song_count"], d["songs"].as_array().and_then(|a| a.first()).map(|s| (&s["name"], &s["id"], &s["artist"]))),
                    Err(e) => println!("ne_album_detail({id}): ERR {e}"),
                }
            }
        }
        if let Ok(v) = netease::search_artists(&client, "周杰伦", 1, &cookie).await {
            if let Some(id) = v.first().and_then(|x| x["id"].as_i64()) {
                match netease::artist_detail(&client, id, &cookie).await {
                    Ok(d) => println!("ne_artist_detail({id}): songs={} first={:?}", d["song_count"], d["songs"].as_array().and_then(|a| a.first()).map(|s| (&s["name"], &s["id"], &s["artist"]))),
                    Err(e) => println!("ne_artist_detail({id}): ERR {e}"),
                }
            }
        }
        match netease::song_url(&client, 1345508968, "jyeffect", &cookie).await {
            Ok(v) => println!("song_url: OK type={} level={} sr={}", v["type"], v["level"], v["sr"]),
            Err(e) => println!("song_url: ERR {e}"),
        }
        match netease::song_url_with_fallback(&client, 1345508968, "jymaster", &cookie).await {
            Ok(v) => println!("song_url_fallback(jymaster): requested={} level={} type={} sr={}", v["requested"], v["level"], v["type"], v["sr"]),
            Err(e) => println!("song_url_fallback: ERR {e}"),
        }
        println!("naming default: {} | custom: {}", format_song_name("{title} - {artist}", "晴天", "周杰伦", "叶惠美"), format_song_name("{artist} - {title}", "晴天", "周杰伦", "叶惠美"));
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
                    Ok(v) => {
                        println!("qq_search: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["mid"])));
                        #[cfg(debug_assertions)]
                        for s in v.iter().take(3) {
                            println!("  QQ_DEBUG {:?} vip={} pay={:?} price={:?} fee={:?} action={:?}", s["name"], s["vip"], s["_pay"], s["_price"], s["_fee"], s["_action"]);
                        }
                    }
                    Err(e) => println!("qq_search: ERR {e}"),
                }
                for (st, label) in [(1i64, "artists"), (2i64, "albums")] {
                    let sid: u64 = rand::Rng::gen_range(&mut rand::thread_rng(), 100000000000u64..999999999999u64);
                    match qqmusic::call(&client, &cred, "music.search.SearchCgiService", "DoSearchForQQMusicMobile", json!({
                        "searchid": sid.to_string(), "query": "周杰伦", "search_type": st, "num_per_page": 5, "page_num": 1, "highlight": true, "grp": true
                    })).await {
                        Ok(d) => {
                            let body = &d["body"];
                            let mut counts: Vec<String> = Vec::new();
                            for (k, v) in body.as_object().map(|o| o.iter().collect::<Vec<_>>()).unwrap_or_default() {
                                if let Some(arr) = v.as_array() { if !arr.is_empty() { counts.push(format!("{k}={} {}", arr.len(), ascii_preview(&arr[0], if st == 2 { 3200 } else { 900 }))); } }
                                else if let Some(arr) = v.get("list").and_then(|x| x.as_array()) { if !arr.is_empty() { counts.push(format!("{k}.list={} {}", arr.len(), ascii_preview(&arr[0], if st == 2 { 3200 } else { 900 }))); } }
                            }
                            println!("qq_search_raw({label}) keys={:?}", counts);
                        }
                        Err(e) => println!("qq_search_raw({label}): ERR {e}"),
                    }
                }
                match qqmusic::search_albums(&client, &cred, "周杰伦", 5).await {
                    Ok(v) => println!("qq_search_albums: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["mid"], &x["artist"], &x["pic"]))),
                    Err(e) => println!("qq_search_albums: ERR {e}"),
                }
                match qqmusic::search_artists(&client, &cred, "周杰伦", 5).await {
                    Ok(v) => println!("qq_search_artists: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["mid"], &x["pic"]))),
                    Err(e) => println!("qq_search_artists: ERR {e}"),
                }
                match qqmusic::album_detail(&client, &cred, "003RMaRI1iFoYd").await {
                    Ok(v) => println!("qq_album_detail: name={:?} artist={:?} year={} songs={} first={:?}", v["name"], v["artist"], v["year"], v["song_count"], v["songs"].as_array().and_then(|a| a.first()).map(|s| (&s["name"], &s["mid"], &s["artist"]))),
                    Err(e) => println!("qq_album_detail: ERR {e}"),
                }
                match qqmusic::artist_detail(&client, &cred, "0025NhlN2yWrP4").await {
                    Ok(v) => println!("qq_artist_detail: songs={} first={:?}", v["song_count"], v["songs"].as_array().and_then(|a| a.first()).map(|s| (&s["name"], &s["mid"], &s["artist"]))),
                    Err(e) => println!("qq_artist_detail: ERR {e}"),
                }
                #[cfg(debug_assertions)]
                match qqmusic::search(&client, &cred, "Re：End of a Dream", 2).await {
                    Ok(v) => {
                        for s in v.iter().take(2) {
                            println!("  QQ_DEBUG2 {:?} vip={} pay={:?} price={:?} fee={:?} action={:?}", s["name"], s["vip"], s["_pay"], s["_price"], s["_fee"], s["_action"]);
                        }
                    }
                    Err(e) => println!("qq_search2: ERR {e}"),
                }
                match qqmusic::liked(&client, &cred).await {
                    Ok(v) => {
                        println!("qq_liked: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["mid"])));
                        #[cfg(debug_assertions)]
                        for s in v.iter().take(5) {
                            println!("  QQ_LIKED_DEBUG {:?} vip={} pay={:?} price={:?} action={:?}", s["name"], s["vip"], s["_pay"], s["_price"], s["_action"]);
                        }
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

/// Keep MusicHub single-instance. Two simultaneous processes would each own an
/// audio player and SMTC registration, causing two songs to play at once and
/// the taskbar media card to show the other instance's song.
fn acquire_single_instance() -> bool {
    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *const core::ffi::c_void,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut core::ffi::c_void;
        fn CloseHandle(h_object: *mut core::ffi::c_void) -> i32;
        fn GetLastError() -> u32;
    }
    const ERROR_ALREADY_EXISTS: u32 = 183;
    let name: Vec<u16> = "Local\\MusicHub.SingleInstance.v1"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
        if handle.is_null() {
            // If the mutex cannot be created, don't block startup.
            return true;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            false
        } else {
            // Keep the mutex handle open for the process lifetime (no Drop on raw handle).
            true
        }
    }
}

/// Bring the already running MusicHub window back to the foreground.
fn focus_existing_instance() {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
    };
    unsafe {
        if let Ok(hwnd) = FindWindowW(w!("Tauri Window"), PCWSTR::null()) {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// Tell the user another MusicHub instance is already running and that no new
/// instance was started.
fn notify_existing_instance() {
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MB_TOPMOST};
    let text = w!("MusicHub 已经在运行中，不能重复启动新实例。\r\n\r\n已为你切换到正在运行的 MusicHub 窗口。");
    let caption = w!("MusicHub");
    unsafe {
        MessageBoxW(None, text, caption, MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND | MB_TOPMOST);
    }
}

// ==================== Convert & Repair ====================

const AUDIO_FILE_EXTS: &[&str] = &[
    "mp3", "flac", "m4a", "mp4", "aac", "ogg", "opus", "wav", "wma", "ape", "wv", "aiff", "aif", "av3a", "mka",
];

fn parse_netease_song_id(comment: &str) -> Option<i64> {
    let raw = comment.trim();
    if raw.is_empty() { return None; }
    let after = raw.strip_prefix(tagger::NETEASE_ID_COMMENT_PREFIX).unwrap_or(raw);
    for part in after.split(|c: char| !c.is_ascii_digit()) {
        if part.len() >= 5 && part.len() <= 18 {
            if let Ok(v) = part.parse::<i64>() {
                if v > 0 { return Some(v); }
            }
        }
    }
    None
}

/// Show the modern Windows Explorer-style multi-select audio file dialog.
fn show_audio_files_dialog(owner_raw: Option<isize>, default_path: Option<String>, title: Option<String>) -> Result<Vec<String>, String> {
    use windows::core::{IUnknown, PCWSTR};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::{
        FileOpenDialog, IFileOpenDialog, IShellItem, IShellItemArray, SHCreateItemFromParsingName,
        FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_PATHMUSTEXIST, SIGDN_FILESYSPATH,
    };
    const CANCELLED: u32 = 0x800704C7;
    let title_text = title.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "选择音频文件".to_string());
    let initial_dir = default_path.unwrap_or_default().trim().to_string();
    run_sta_dialog(move || {
        let owner = owner_raw.map(|v| HWND(v as *mut core::ffi::c_void));
        let title_w = wide_null(&title_text);
        let ok_w = wide_null("打开");
        let filter_name = wide_null("音频文件");
        let filter_spec = wide_null("*.mp3;*.flac;*.m4a;*.mp4;*.aac;*.ogg;*.opus;*.wav;*.wma;*.ape;*.wv;*.aiff;*.aif;*.av3a;*.mka");
        let all_name = wide_null("所有文件 (*.*)");
        let all_spec = wide_null("*.*");
        let filters = [
            COMDLG_FILTERSPEC { pszName: PCWSTR(filter_name.as_ptr()), pszSpec: PCWSTR(filter_spec.as_ptr()) },
            COMDLG_FILTERSPEC { pszName: PCWSTR(all_name.as_ptr()), pszSpec: PCWSTR(all_spec.as_ptr()) },
        ];
        unsafe {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None::<&IUnknown>, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("无法打开文件选择窗口: {e}"))?;
            let opts = dialog.GetOptions().unwrap_or_default();
            dialog.SetOptions(opts | FOS_ALLOWMULTISELECT | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR)
                .map_err(|e| format!("无法初始化文件选择窗口: {e}"))?;
            dialog.SetFileTypes(&filters).map_err(|e| format!("无法设置文件类型: {e}"))?;
            let _ = dialog.SetFileTypeIndex(1);
            let _ = dialog.SetTitle(PCWSTR(title_w.as_ptr()));
            let _ = dialog.SetOkButtonLabel(PCWSTR(ok_w.as_ptr()));
            if !initial_dir.is_empty() {
                let init_dir = if Path::new(&initial_dir).is_file() {
                    Path::new(&initial_dir).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or(initial_dir.clone())
                } else { initial_dir.clone() };
                let init_w = wide_null(&init_dir);
                if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(init_w.as_ptr()), None) {
                    let _ = dialog.SetFolder(&item);
                }
            }
            match dialog.Show(owner) {
                Ok(()) => {}
                Err(e) if e.code().0 as u32 == CANCELLED => return Ok(Vec::new()),
                Err(e) => return Err(format!("文件选择窗口打开失败: {e}")),
            }
            let results: IShellItemArray = dialog.GetResults().map_err(|e| format!("无法获取所选文件: {e}"))?;
            let count = results.GetCount().map_err(|e| format!("无法读取所选文件数量: {e}"))?;
            let mut paths = Vec::new();
            for i in 0..count {
                let item: IShellItem = results.GetItemAt(i).map_err(|e| format!("无法读取所选文件: {e}"))?;
                let display = item.GetDisplayName(SIGDN_FILESYSPATH).map_err(|e| format!("无法读取所选文件路径: {e}"))?;
                let path = display.to_string().unwrap_or_default();
                CoTaskMemFree(Some(display.0 as *const core::ffi::c_void));
                if !path.trim().is_empty() && Path::new(path.trim()).is_file() {
                    paths.push(path.trim().to_string());
                }
            }
            Ok(paths)
        }
    })
}

#[tauri::command]
async fn pick_audio_files(app: AppHandle, default_path: Option<String>, title: Option<String>) -> Result<Vec<String>, String> {
    let owner_raw = main_window_owner_raw(&app);
    tauri::async_runtime::spawn_blocking(move || show_audio_files_dialog(owner_raw, default_path, title))
        .await
        .map_err(|e| format!("文件选择线程异常: {e}"))?
}

fn collect_audio_files(dir: &Path, out: &mut Vec<String>, limit: usize) {
    if out.len() >= limit { return; }
    let entries = match std::fs::read_dir(dir) { Ok(e) => e, Err(_) => return };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    paths.sort();
    for p in paths {
        if out.len() >= limit { return; }
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.starts_with('.') { continue; }
        if p.is_dir() {
            collect_audio_files(&p, out, limit);
        } else if p.is_file() {
            if let Some(ext) = p.extension().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()) {
                if AUDIO_FILE_EXTS.contains(&ext.as_str()) {
                    out.push(p.to_string_lossy().to_string());
                }
            }
        }
    }
}

#[tauri::command]
fn scan_audio_folder(path: String) -> Result<Vec<String>, String> {
    let dir = PathBuf::from(path.trim());
    if !dir.is_dir() { return Err("文件夹不存在或不可访问".into()); }
    let mut out = Vec::new();
    collect_audio_files(&dir, &mut out, 3000);
    Ok(out)
}

fn probe_audio_file_sync(path: &str) -> Result<Value, String> {
    let p = PathBuf::from(path.trim());
    if !p.is_file() { return Err("文件不存在或不可访问".into()); }
    let ffmpeg = media::ffmpeg_path()?;
    let info = media::probe(&ffmpeg, &p)?;
    let comment = tagger::read_comment(&p).unwrap_or_default();
    let netease_id = parse_netease_song_id(&comment);
    let ext = p.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    Ok(json!({
        "path": p.to_string_lossy(),
        "file_name": p.file_name().and_then(|s| s.to_str()).unwrap_or(""),
        "ext": ext,
        "container": info.container,
        "codec": info.codec,
        "profile": info.profile,
        "sample_rate": info.sample_rate,
        "channels": info.channels,
        "bit_rate": info.bit_rate,
        "bitrate_kbps": if info.bit_rate > 0 { (info.bit_rate + 500) / 1000 } else { 0 },
        "bits_per_sample": info.bits_per_sample,
        "duration_secs": info.duration_secs,
        "lossless": info.is_lossless_codec(),
        "comment": comment,
        "netease_id": netease_id,
    }))
}

#[tauri::command]
async fn probe_audio_file(path: String) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || probe_audio_file_sync(&path))
        .await
        .map_err(|e| format!("音频探测线程异常: {e}"))?
}

fn convert_audio_file_sync(path: String, options: Value) -> Result<Value, String> {
    let src = PathBuf::from(path.trim());
    if !src.is_file() { return Err("文件不存在或不可访问".into()); }
    let ffmpeg = media::ffmpeg_path()?;
    let info = media::probe(&ffmpeg, &src)?;
    let format = options["format"].as_str().unwrap_or("mp3").to_string();
    let sample_rate = options["sampleRate"].as_str().and_then(|s| s.parse::<u32>().ok());
    let bitrate_kbps = options["bitrate"].as_str().and_then(|s| s.parse::<u32>().ok());
    let channels = media::ChannelLimit::from_setting(options["channels"].as_str().unwrap_or("original"));
    let keep_metadata = options["keepMetadata"].as_bool().unwrap_or(true);
    let keep_cover = options["keepCover"].as_bool().unwrap_or(true);
    let keep_lyrics = options["keepLyrics"].as_bool().unwrap_or(true);
    let resolved = media::resolve_convert_format(&format, &info)?.to_string();
    let src_parent = src.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
    let settings = load_settings();
    let parent = if !settings.convert_output_dir.trim().is_empty() {
        PathBuf::from(settings.convert_output_dir.trim())
    } else { src_parent };
    std::fs::create_dir_all(&parent).map_err(|e| format!("无法创建输出文件夹: {e}"))?;
    let tmp = temp_output_path(&parent, &resolved);
    let spec = media::ConvertSpec { format, sample_rate, bitrate_kbps, channels };
    let out_info = match media::convert_audio(&ffmpeg, &src, &tmp, &info, &spec) {
        Ok(i) => i,
        Err(e) => { let _ = std::fs::remove_file(&tmp); return Err(e); }
    };
    // Preserve requested metadata / cover / lyrics from the source file.
    let extracted = if keep_metadata || keep_cover || keep_lyrics {
        match tagger::read_tags(&src) {
            Ok(t) => Some(t),
            Err(e) => {
                if keep_metadata || keep_cover || keep_lyrics {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(format!("读取源标签失败: {e}"));
                }
                None
            }
        }
    } else { None };
    let mut notes: Vec<String> = Vec::new();
    let mut expected_cover = false;
    let mut expected_lyrics = false;
    let mut expected_comment: Option<String> = None;
    let mut expected_title = String::new();
    if let Some(ex) = extracted {
        let meta = if keep_metadata { ex.meta } else {
            tagger::SongMeta { title: String::new(), artist: String::new(), album: String::new(), year: None, track: None, disc: None }
        };
        let cover_bytes = if keep_cover {
            ex.cover.as_deref().and_then(|b| match tagger::ensure_cover_jpeg(b, tagger::HQ_COVER_MAX_SIDE, 88) {
                Ok(j) => Some(j),
                Err(e) => { notes.push(format!("封面保留失败: {e}")); None }
            })
        } else { None };
        let lyrics_ref = if keep_lyrics { ex.lyrics.as_deref().filter(|s| !s.trim().is_empty()) } else { None };
        let comment_ref = if keep_metadata { ex.comment.as_deref() } else { None };
        if keep_metadata || cover_bytes.is_some() || lyrics_ref.is_some() {
            if let Err(e) = tagger::write_tags_ext(&tmp, &meta, cover_bytes.as_deref(), lyrics_ref, keep_metadata, comment_ref) {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("写入输出标签失败: {e}"));
            }
            expected_title = if keep_metadata { meta.title.clone() } else { String::new() };
            expected_cover = cover_bytes.is_some();
            expected_lyrics = lyrics_ref.is_some();
            expected_comment = if keep_metadata { comment_ref.map(|s| s.to_string()) } else { None };
            if let Err(e) = tagger::verify_tags(&tmp, &expected_title, expected_cover, expected_lyrics, tagger::HQ_COVER_MAX_SIDE, expected_comment.as_deref()) {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!("输出标签校验失败: {e}"));
            }
        }
    }
    // Choose a non-conflicting output name in the output directory.
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("audio");
    let mut final_path = parent.join(format!("{stem} (转换).{resolved}"));
    let mut n = 2;
    while final_path.exists() {
        final_path = parent.join(format!("{stem} (转换) ({n}).{resolved}"));
        n += 1;
    }
    if let Err(e) = std::fs::rename(&tmp, &final_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("保存输出文件失败: {e}"));
    }
    let size = std::fs::metadata(&final_path).map(|m| m.len()).unwrap_or(0);
    Ok(json!({
        "path": final_path.to_string_lossy(),
        "format": resolved,
        "container": out_info.container,
        "codec": out_info.codec,
        "sample_rate": out_info.sample_rate,
        "channels": out_info.channels,
        "bit_rate": out_info.bit_rate,
        "bits_per_sample": out_info.bits_per_sample,
        "size": size,
        "kept": {"metadata": keep_metadata, "cover": expected_cover, "lyrics": expected_lyrics},
        "warning": notes.join("；"),
    }))
}

#[tauri::command]
async fn convert_audio_file(path: String, options: Value) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || convert_audio_file_sync(path, options))
        .await
        .map_err(|e| format!("转码线程异常: {e}"))?
}

#[tauri::command]
async fn repair_audio_file(state: State<'_, AppState>, path: String) -> Result<Value, String> {
    let src = PathBuf::from(path.trim());
    if !src.is_file() { return Err("文件不存在或不可访问".into()); }
    let comment = tagger::read_comment(&src).unwrap_or_default();
    let song_id = parse_netease_song_id(&comment).ok_or_else(|| "歌曲备注中没有有效的网易云歌曲 ID".to_string())?;
    let mut settings = load_settings();
    let cookie = cookie_of(&state);
    let raw = netease::raw_song_detail(&state.client, song_id, &cookie).await?;
    if raw.is_null() || raw["name"].as_str().unwrap_or("").trim().is_empty() {
        return Err("网易云歌曲不存在或已下架".into());
    }
    let title = raw["name"].as_str().unwrap_or("未知歌曲").to_string();
    let artist = raw["ar"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join("/")).unwrap_or_default();
    let album = raw["al"]["name"].as_str().unwrap_or("").to_string();
    let pic_url = raw["al"]["picUrl"].as_str().unwrap_or("").to_string();
    let mut year = None;
    let ms = raw["publishTime"].as_i64().or_else(|| raw["al"]["publishTime"].as_i64()).unwrap_or(0);
    if ms > 0 {
        if let Some(dt) = chrono::DateTime::from_timestamp(ms / 1000, 0) {
            year = chrono::Datelike::year(&dt).try_into().ok();
        }
    }
    let track = raw["no"].as_u64().map(|v| v as u32).filter(|v| *v > 0);
    let write_metadata = settings.metadata_write;
    let hq_cover = settings.hq_cover;
    let cover_limit = settings.cover_limit;
    let want_sidecar = settings.lyrics_sidecar;
    let want_embed = settings.lyrics_embed;
    let translation_mode = lyrics::TranslationMode::from_setting(&settings.lyrics_translation);
    let channel_limit = media::ChannelLimit::from_setting(&settings.channels);
    let cover_cap: u32 = if hq_cover { tagger::HQ_COVER_MAX_SIDE } else { cover_limit };
    let want_cover = write_metadata && cover_cap > 0;
    let mut notes: Vec<String> = Vec::new();

    let fetch_lyrics = |want: bool| {
        let client = state.client.clone();
        let ck = cookie.clone();
        async move {
            if !want { return (String::new(), Vec::<String>::new()); }
            let mut notes = Vec::new();
            match netease::lyric(&client, song_id, &ck).await {
                Ok((orig, trans)) => {
                    let text = lyrics::format_download_lyrics_mode(&orig, &trans, translation_mode);
                    if text.trim().is_empty() { notes.push("未找到歌词".to_string()); }
                    (text, notes)
                }
                Err(e) => { notes.push(format!("歌词获取失败: {e}")); (String::new(), notes) }
            }
        }
    };
    let fetch_cover = |want: bool| {
        let client = state.client.clone();
        let pic = pic_url.clone();
        async move {
            if !want { return (None, Vec::<String>::new()); }
            if pic.trim().is_empty() { return (None, vec!["缺少封面地址".to_string()]); }
            let mut candidates: Vec<String> = Vec::new();
            if hq_cover {
                for size in [1200u32, 800] {
                    let u = ne_cover_with_size(&pic, size);
                    if !u.is_empty() && !candidates.contains(&u) { candidates.push(u); }
                }
            }
            if !candidates.contains(&pic) { candidates.push(pic); }
            match fetch_cover_as_jpeg(&client, &candidates, Some("https://music.163.com/"), cover_cap).await {
                Ok(jpeg) => (Some(jpeg), Vec::new()),
                Err(e) => (None, vec![e]),
            }
        }
    };
    let meta = tagger::SongMeta { title: title.clone(), artist: artist.clone(), album: album.clone(), year, track, disc: None };
    let id_comment = tagger::netease_id_comment(song_id);

    let _ = settings.repair_upgrade_audio;
    {
        let requested_quality = settings.repair_quality.clone();
        let url_info = netease::song_url_with_fallback(&state.client, song_id, &requested_quality, &cookie).await?;
        let url = url_info["url"].as_str().unwrap_or("").to_string();
        if url.is_empty() { return Err("无可用播放链接".into()); }
        let actual_quality = url_info["level"].as_str().filter(|s| !s.is_empty()).unwrap_or(&requested_quality).to_string();
        let typ = url_info["type"].as_str().unwrap_or("").to_lowercase();
        let ext = match typ.as_str() {
            "flac" => "flac", "mp3" => "mp3", "m4a" => "m4a", "mp4" => "mp4",
            "ogg" => "ogg", "av3a" => "av3a", _ => "bin",
        };
        let src_parent = src.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| PathBuf::from("."));
        let parent = if !settings.convert_output_dir.trim().is_empty() {
            PathBuf::from(settings.convert_output_dir.trim())
        } else { src_parent };
        std::fs::create_dir_all(&parent).map_err(|e| format!("无法创建输出文件夹: {e}"))?;
        let part = temp_output_path(&parent, &format!("{ext}.part"));
        let api_size = url_info["size"].as_u64().filter(|v| *v > 0);
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let (pause_tx, mut pause_rx) = watch::channel(false);
        let refresh_client = state.client.clone();
        let refresh_cookie = cookie.clone();
        let refresh_quality = requested_quality.clone();
        let mut refresh = move || -> DlUrlFuture {
            let c = refresh_client.clone();
            let ck = refresh_cookie.clone();
            let q = refresh_quality.clone();
            Box::pin(async move {
                let info = netease::song_url_with_fallback(&c, song_id, &q, &ck).await?;
                let u = info["url"].as_str().unwrap_or("").to_string();
                if u.is_empty() { return Err("无可用播放链接".to_string()); }
                Ok((u, info["size"].as_u64().filter(|v| *v > 0)))
            })
        };
        let mut on_event = |_ev: &DlEvent| {};
        let dl = stream_download_resilient(
            media_client(), &url, "https://music.163.com/", &part, api_size, false, false, &parent,
            &mut cancel_rx, &mut pause_rx, &mut on_event, &mut refresh,
        ).await;
        let _keep_channels = (cancel_tx, pause_tx);
        match dl {
            Ok(_) => {}
            Err(DlError::Cancelled) => { let _ = std::fs::remove_file(&part); return Err("已取消下载".into()); }
            Err(DlError::Fatal(msg)) => { let _ = std::fs::remove_file(&part); return Err(msg); }
        }
        let want_lyrics = want_sidecar || want_embed;
        let (lyric_text, mut lynotes) = fetch_lyrics(want_lyrics).await;
        notes.append(&mut lynotes);
        let (cover, mut cvnotes) = fetch_cover(want_cover).await;
        notes.append(&mut cvnotes);
        let base = format_song_name(&settings.netease_naming, &title, &artist, &album);
        let original_label = netease_quality_display(&actual_quality, url_info["sr"].as_u64().unwrap_or(0) as u32, &typ);
        let req = FinalizeRequest {
            part: part.clone(), dir: parent, base, meta, cover,
            cover_max_side: if want_cover { cover_cap } else { 0 },
            lyric_text, want_sidecar, want_embed, write_metadata,
            comment: Some(id_comment),
            channel_limit, quality_label: original_label,
        };
        let fin = tauri::async_runtime::spawn_blocking(move || finalize_and_standardize(req))
            .await.map_err(|e| format!("音频处理线程异常: {e}"))??;
        let mut warnings = notes;
        warnings.extend(fin.notes);
        return Ok(json!({
            "upgraded": true, "path": fin.path.to_string_lossy(), "lrc": fin.lrc_path.map(|p| p.to_string_lossy().to_string()),
            "size": fin.size, "format": fin.final_ext, "label": fin.label, "quality": actual_quality,
            "transcoded": fin.transcoded, "warning": warnings.join("；"), "song_id": song_id,
        }));
    }

}

fn main() {
    if std::env::var("MUSIC_HUB_SELFTEST").ok().as_deref() == Some("1") {
        selftest();
        return;
    }
    if !acquire_single_instance() {
        focus_existing_instance();
        notify_existing_instance();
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
            // Ensure the default download folders exist as soon as the app
            // starts (the installer also creates them for installed builds) and
            // move files left in the old hard-coded default folders.
            let _ = std::fs::create_dir_all(default_netease_dir());
            let _ = std::fs::create_dir_all(default_qq_dir());
            let startup_settings = load_settings();
            let ne_dir = startup_settings.netease_dir.trim().to_string();
            let qq_dir = startup_settings.qq_dir.trim().to_string();
            if !ne_dir.is_empty() { let _ = std::fs::create_dir_all(ne_dir); }
            if !qq_dir.is_empty() { let _ = std::fs::create_dir_all(qq_dir); }
            let _ = std::thread::Builder::new()
                .name("musichub-migrate-downloads".into())
                .spawn(migrate_previous_default_downloads);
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
            spawn_media_key_listener(app.handle().clone());
            setup_taskbar_thumbnail(app.handle());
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
            get_liked, get_playlists, get_ne_library, ne_set_like, get_playlist_tracks, get_daily, search_songs, resolve_song, resolve_link,
            search_albums, search_artists, album_detail, artist_detail,
            download_song, cancel_download, pause_download, get_settings, get_default_dirs, open_download_folder, save_settings, play_url, get_lyrics, get_rich_lyrics, fetch_cover,
            begin_download_hold, end_download_hold, force_close_app, toggle_fullscreen, smtc_update, app_version, system_language, pick_folder,
            delete_download_file, github_profile, pick_audio_files, scan_audio_folder, probe_audio_file, convert_audio_file, repair_audio_file,
            qq_import, qq_status, qq_logout, qq_search, qq_daily, qq_liked, qq_set_like, qq_playlists, qq_playlist_tracks, qq_resolve, qq_download,
            qq_search_albums, qq_search_artists, qq_album_detail, qq_artist_detail,
            qq_login_start, qq_login_poll, export_cookie_bundle, import_cookie_bundle
        ])
        .run(tauri::generate_context!())
        .expect("error while running MusicHub");
}

#[cfg(test)]
mod dl_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_content(len: usize, seed: u8) -> Vec<u8> {
        (0..len).map(|i| ((i as u32 * 31 + seed as u32 * 17 + (i as u32 >> 8)) & 0xff) as u8).collect()
    }

    fn read_request(stream: &mut TcpStream) -> Option<(String, Option<u64>)> {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = stream.read(&mut tmp).ok()?;
            if n == 0 { break; }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") { break; }
        }
        if buf.is_empty() { return None; }
        let text = String::from_utf8_lossy(&buf);
        let first = text.lines().next().unwrap_or("");
        let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
        let mut range_start = None;
        for line in text.lines() {
            let lower = line.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("range: bytes=") {
                range_start = rest.split('-').next().unwrap_or("").trim().parse::<u64>().ok();
            }
        }
        Some((path, range_start))
    }

    fn spawn_server<F>(handler: F) -> String
    where
        F: Fn(&str, Option<u64>, usize, &mut TcpStream) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);
        std::thread::spawn(move || {
            let mut count = 0usize;
            for stream in listener.incoming() {
                let mut stream = match stream { Ok(s) => s, Err(_) => break };
                let Some((path, range)) = read_request(&mut stream) else { continue };
                count += 1;
                let h = handler.clone();
                std::thread::spawn(move || h(&path, range, count, &mut stream));
            }
        });
        format!("http://{}", addr)
    }

    /// Serve `content` with HTTP Range support.  `cut_at` cuts the body short
    /// (simulating a dropped connection); `ignore_range` makes the server reply
    /// 200 with the whole body even when a Range header was sent.
    fn serve_content(stream: &mut TcpStream, content: &[u8], range: Option<u64>, ignore_range: bool, cut_at: Option<usize>, delay_ms: u64) {
        let total = content.len() as u64;
        let start = if ignore_range { 0 } else { range.unwrap_or(0) };
        if start >= total {
            let _ = stream.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            let _ = stream.flush();
            return;
        }
        let body = &content[start as usize..];
        if range.is_some() && !ignore_range && start > 0 {
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/flac\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                start, total - 1, total, body.len()
            );
            if stream.write_all(head.as_bytes()).is_err() { return; }
        } else {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/flac\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            if stream.write_all(head.as_bytes()).is_err() { return; }
        }
        let _ = stream.flush();
        let end = cut_at.map(|c| c.min(body.len())).unwrap_or(body.len());
        for chunk in body[..end].chunks(16 * 1024) {
            if stream.write_all(chunk).is_err() { return; }
            let _ = stream.flush();
            if delay_ms > 0 { std::thread::sleep(Duration::from_millis(delay_ms)); }
        }
    }

    fn serve_status(stream: &mut TcpStream, status: &str) {
        let head = format!("HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: 5\r\nConnection: close\r\n\r\nerror");
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.flush();
    }

    fn test_client(read_timeout_ms: u64) -> reqwest::Client {
        reqwest::Client::builder()
            .read_timeout(Duration::from_millis(read_timeout_ms))
            .connect_timeout(Duration::from_secs(5))
            .http1_only()
            .build()
            .unwrap()
    }

    fn setup_env() {
        std::env::set_var("MUSIC_HUB_DL_IDLE_SECS", "1");
        std::env::set_var("MUSIC_HUB_DL_BACKOFF_MS", "10");
        std::env::set_var("MUSIC_HUB_DL_RETRIES", "3");
        std::env::set_var("MUSIC_HUB_DL_PROGRESS_MS", "30");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("musichub-dl-test-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    async fn run_dl(
        client: &reqwest::Client, url: &str, part: &Path, dir: &Path, expected: Option<u64>,
        cancel_rx: &mut watch::Receiver<bool>, pause_rx: &mut watch::Receiver<bool>,
        events: &Arc<Mutex<Vec<DlEvent>>>,
        refresh: &mut (dyn FnMut() -> DlUrlFuture + Send),
    ) -> Result<u64, DlError> {
        let ev = events.clone();
        let mut on_event = |e: &DlEvent| { ev.lock().unwrap().push(e.clone()); };
        stream_download_resilient(client, url, "https://example.test/", part, expected, false, false, dir, cancel_rx, pause_rx, &mut on_event, refresh).await
    }

    fn new_ctl() -> (watch::Sender<bool>, watch::Receiver<bool>, watch::Sender<bool>, watch::Receiver<bool>) {
        let (c_tx, c_rx) = watch::channel(false);
        let (p_tx, p_rx) = watch::channel(false);
        (c_tx, c_rx, p_tx, p_rx)
    }

    #[test]
    fn resumes_after_disconnect_with_range() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        setup_env();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let content = test_content(200_000, 3);
            let c = content.clone();
            let ranges = Arc::new(Mutex::new(Vec::<Option<u64>>::new()));
            let r2 = ranges.clone();
            let base = spawn_server(move |_path, range, count, stream| {
                r2.lock().unwrap().push(range);
                if count == 1 {
                    serve_content(stream, &c, range, false, Some(70_000), 0);
                } else {
                    serve_content(stream, &c, range, false, None, 0);
                }
            });
            let dir = temp_dir("resume");
            let part = dir.join("a.part");
            let (c_tx, mut c_rx, _p_tx, mut p_rx) = new_ctl();
            let events = Arc::new(Mutex::new(Vec::new()));
            let mut refresh = || -> DlUrlFuture { Box::pin(async { Err("no refresh".into()) }) };
            let res = run_dl(&test_client(2000), &format!("{base}/song"), &part, &dir, Some(content.len() as u64), &mut c_rx, &mut p_rx, &events, &mut refresh).await;
            let _ = c_tx;
            assert!(matches!(res, Ok(n) if n == content.len() as u64), "res={:?}", res.as_ref().map_err(|e| match e { DlError::Fatal(m) => m.clone(), DlError::Cancelled => "cancelled".into() }));
            assert_eq!(std::fs::read(&part).unwrap(), content);
            let seen = ranges.lock().unwrap().clone();
            assert_eq!(seen, vec![None, Some(70_000)], "server saw ranges {seen:?}");
            let evs = events.lock().unwrap();
            assert!(evs.iter().any(|e| e.stage == "retry" || e.stage == "resuming"), "expected resume/retry event");
            assert!(evs.iter().any(|e| e.stage == "downloading" && e.received == content.len() as u64 && e.percent == 100));
        });
    }

    #[test]
    fn stalls_then_resumes_after_idle_timeout() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        setup_env();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let content = test_content(180_000, 5);
            let c = content.clone();
            let base = spawn_server(move |_path, range, count, stream| {
                if count == 1 {
                    serve_content(stream, &c, range, false, Some(60_000), 0);
                    // Keep the connection open and silent longer than the idle timeout.
                    std::thread::sleep(Duration::from_millis(2200));
                } else {
                    serve_content(stream, &c, range, false, None, 0);
                }
            });
            let dir = temp_dir("stall");
            let part = dir.join("a.part");
            let (_c_tx, mut c_rx, _p_tx, mut p_rx) = new_ctl();
            let events = Arc::new(Mutex::new(Vec::new()));
            let mut refresh = || -> DlUrlFuture { Box::pin(async { Err("no refresh".into()) }) };
            let res = run_dl(&test_client(700), &format!("{base}/song"), &part, &dir, Some(content.len() as u64), &mut c_rx, &mut p_rx, &events, &mut refresh).await;
            let n = match res { Ok(n) => n, Err(DlError::Fatal(m)) => panic!("fatal: {m}"), Err(DlError::Cancelled) => panic!("cancelled") };
            assert_eq!(n, content.len() as u64);
            assert_eq!(std::fs::read(&part).unwrap(), content);
        });
    }

    #[test]
    fn restarts_cleanly_when_server_ignores_range() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        setup_env();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let content = test_content(120_000, 7);
            let c = content.clone();
            let base = spawn_server(move |_path, range, count, stream| {
                if count == 1 {
                    serve_content(stream, &c, range, false, Some(40_000), 0);
                } else {
                    serve_content(stream, &c, range, true, None, 0);
                }
            });
            let dir = temp_dir("norange");
            let part = dir.join("a.part");
            let (_c_tx, mut c_rx, _p_tx, mut p_rx) = new_ctl();
            let events = Arc::new(Mutex::new(Vec::new()));
            let mut refresh = || -> DlUrlFuture { Box::pin(async { Err("no refresh".into()) }) };
            let res = run_dl(&test_client(2000), &format!("{base}/song"), &part, &dir, Some(content.len() as u64), &mut c_rx, &mut p_rx, &events, &mut refresh).await;
            let n = match res { Ok(n) => n, Err(DlError::Fatal(m)) => panic!("fatal: {m}"), Err(DlError::Cancelled) => panic!("cancelled") };
            assert_eq!(n, content.len() as u64);
            assert_eq!(std::fs::read(&part).unwrap(), content, "file must not contain duplicated leading bytes");
        });
    }

    #[test]
    fn refreshes_expired_link_and_retries_5xx() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        setup_env();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let content = test_content(90_000, 9);
            let c = content.clone();
            let paths = Arc::new(Mutex::new(Vec::<String>::new()));
            let p2 = paths.clone();
            let base = spawn_server(move |path, range, _count, stream| {
                p2.lock().unwrap().push(path.to_string());
                match path {
                    "/expired" => serve_status(stream, "403 Forbidden"),
                    "/busy" => serve_status(stream, "503 Service Unavailable"),
                    "/fresh" => serve_content(stream, &c, range, false, None, 0),
                    _ => serve_status(stream, "404 Not Found"),
                }
            });
            let dir = temp_dir("refresh");
            let part = dir.join("a.part");
            let (_c_tx, mut c_rx, _p_tx, mut p_rx) = new_ctl();
            let events = Arc::new(Mutex::new(Vec::new()));
            let fresh = format!("{base}/fresh");
            let busy = format!("{base}/busy");
            let step = Arc::new(AtomicUsize::new(0));
            let step2 = step.clone();
            let mut refresh = move || -> DlUrlFuture {
                let n = step2.fetch_add(1, Ordering::SeqCst);
                let u = if n == 0 { busy.clone() } else { fresh.clone() };
                Box::pin(async move { Ok((u, Some(90_000))) })
            };
            let res = run_dl(&test_client(2000), &format!("{base}/expired"), &part, &dir, Some(content.len() as u64), &mut c_rx, &mut p_rx, &events, &mut refresh).await;
            let n = match res { Ok(n) => n, Err(DlError::Fatal(m)) => panic!("fatal: {m}"), Err(DlError::Cancelled) => panic!("cancelled") };
            assert_eq!(n, content.len() as u64);
            assert_eq!(std::fs::read(&part).unwrap(), content);
            let seen = paths.lock().unwrap().clone();
            assert_eq!(seen.first().map(String::as_str), Some("/expired"));
            assert!(seen.iter().any(|p| p == "/busy"), "should have tried the refreshed link that returned 503: {seen:?}");
            assert!(seen.iter().any(|p| p == "/fresh"), "should have retried after 503: {seen:?}");
        });
    }

    #[test]
    fn cancel_stops_download_quickly() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        setup_env();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let content = test_content(400_000, 11);
            let c = content.clone();
            let base = spawn_server(move |_path, range, _count, stream| {
                serve_content(stream, &c, range, false, None, 25);
            });
            let dir = temp_dir("cancel");
            let part = dir.join("a.part");
            let (c_tx, mut c_rx, _p_tx, mut p_rx) = new_ctl();
            let events = Arc::new(Mutex::new(Vec::new()));
            let ev2 = events.clone();
            let mut refresh = || -> DlUrlFuture { Box::pin(async { Err("no refresh".into()) }) };
            let cancelled = Arc::new(AtomicBool::new(false));
            let cancelled2 = cancelled.clone();
            let t0 = std::time::Instant::now();
            let client = test_client(2000);
            let url = format!("{base}/slow");
            let dl = run_dl(&client, &url, &part, &dir, Some(content.len() as u64), &mut c_rx, &mut p_rx, &events, &mut refresh);
            let trigger = async {
                loop {
                    if ev2.lock().unwrap().iter().any(|e| e.received > 0) { break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                c_tx.send(true).unwrap();
                cancelled2.store(true, Ordering::SeqCst);
            };
            let (res, _) = tokio::join!(dl, trigger);
            assert!(cancelled.load(Ordering::SeqCst));
            assert!(matches!(res, Err(DlError::Cancelled)), "expected cancel");
            assert!(t0.elapsed() < Duration::from_secs(5), "cancel took too long: {:?}", t0.elapsed());
        });
    }

    #[test]
    fn pause_keeps_partial_and_resumes() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        setup_env();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let content = test_content(260_000, 13);
            let c = content.clone();
            let ranges = Arc::new(Mutex::new(Vec::<Option<u64>>::new()));
            let r2 = ranges.clone();
            let base = spawn_server(move |_path, range, _count, stream| {
                r2.lock().unwrap().push(range);
                serve_content(stream, &c, range, false, None, 20);
            });
            let dir = temp_dir("pause");
            let part = dir.join("a.part");
            let (_c_tx, mut c_rx, p_tx, mut p_rx) = new_ctl();
            let events = Arc::new(Mutex::new(Vec::new()));
            let ev2 = events.clone();
            let mut refresh = || -> DlUrlFuture { Box::pin(async { Err("no refresh".into()) }) };
            let client = test_client(2000);
            let url = format!("{base}/slow");
            let dl = run_dl(&client, &url, &part, &dir, Some(content.len() as u64), &mut c_rx, &mut p_rx, &events, &mut refresh);
            let controller = async {
                loop {
                    if ev2.lock().unwrap().iter().any(|e| e.received > 0) { break; }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                p_tx.send(true).unwrap();
                // paused event must arrive promptly
                let mut saw_paused = false;
                for _ in 0..200 {
                    if ev2.lock().unwrap().iter().any(|e| e.stage == "paused") { saw_paused = true; break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert!(saw_paused, "expected paused event");
                let size_paused = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
                tokio::time::sleep(Duration::from_millis(350)).await;
                let size_later = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
                assert_eq!(size_paused, size_later, "no bytes should arrive while paused");
                assert!(size_paused > 0 && size_paused < content.len() as u64);
                p_tx.send(false).unwrap();
            };
            let (res, _) = tokio::join!(dl, controller);
            let n = match res { Ok(n) => n, Err(DlError::Fatal(m)) => panic!("fatal: {m}"), Err(DlError::Cancelled) => panic!("cancelled") };
            assert_eq!(n, content.len() as u64);
            assert_eq!(std::fs::read(&part).unwrap(), content);
            let evs = events.lock().unwrap();
            assert!(evs.iter().any(|e| e.stage == "resumed"));
            assert!(ranges.lock().unwrap().iter().any(|r| r.is_some()), "resume must use a Range request");
        });
    }

    #[test]
    fn keeps_partial_after_retries_exhausted() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        setup_env();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let content = test_content(150_000, 15);
            let c = content.clone();
            let base = spawn_server(move |_path, range, count, stream| {
                if count == 1 {
                    serve_content(stream, &c, range, false, Some(30_000), 0);
                } else {
                    serve_status(stream, "503 Service Unavailable");
                }
            });
            let dir = temp_dir("exhaust");
            let part = dir.join("a.part");
            let (_c_tx, mut c_rx, _p_tx, mut p_rx) = new_ctl();
            let events = Arc::new(Mutex::new(Vec::new()));
            let mut refresh = || -> DlUrlFuture { Box::pin(async { Err("no refresh".into()) }) };
            let res = run_dl(&test_client(2000), &format!("{base}/song"), &part, &dir, Some(content.len() as u64), &mut c_rx, &mut p_rx, &events, &mut refresh).await;
            match res {
                Err(DlError::Fatal(msg)) => {
                    assert!(msg.contains("已自动重试"), "msg={msg}");
                    assert!(msg.contains("已保留断点"), "msg={msg}");
                }
                other => panic!("expected fatal, got {:?}", other.map_err(|e| match e { DlError::Fatal(m) => m, DlError::Cancelled => "cancelled".into() })),
            }
            assert_eq!(std::fs::metadata(&part).unwrap().len(), 30_000);
            assert_eq!(std::fs::read(&part).unwrap(), content[..30_000]);
        });
    }

    #[test]
    fn restarts_when_remote_file_changes_after_refresh() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        setup_env();
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let old = test_content(140_000, 21);
            let new = test_content(100_000, 22);
            let old_c = old.clone();
            let new_c = new.clone();
            let base = spawn_server(move |_path, range, count, stream| {
                // count 1: old file cut at 60KB; count 2: 206 for the *new* file at 60KB-
                // (total differs -> client must restart); count 3: full new file.
                match count {
                    1 => serve_content(stream, &old_c, range, false, Some(60_000), 0),
                    2 => {
                        let total = new_c.len() as u64;
                        let start = range.unwrap_or(0);
                        let body = &new_c[start as usize..];
                        let head = format!("HTTP/1.1 206 Partial Content\r\nContent-Type: audio/flac\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", start, total - 1, total, body.len());
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(body);
                    }
                    _ => serve_content(stream, &new_c, range, false, None, 0),
                }
            });
            let dir = temp_dir("changed");
            let part = dir.join("a.part");
            let (_c_tx, mut c_rx, _p_tx, mut p_rx) = new_ctl();
            let events = Arc::new(Mutex::new(Vec::new()));
            let mut refresh = || -> DlUrlFuture { Box::pin(async { Err("no refresh".into()) }) };
            let res = run_dl(&test_client(2000), &format!("{base}/song"), &part, &dir, None, &mut c_rx, &mut p_rx, &events, &mut refresh).await;
            let n = match res { Ok(n) => n, Err(DlError::Fatal(m)) => panic!("fatal: {m}"), Err(DlError::Cancelled) => panic!("cancelled") };
            assert_eq!(n, new.len() as u64);
            assert_eq!(std::fs::read(&part).unwrap(), new);
        });
    }
}
