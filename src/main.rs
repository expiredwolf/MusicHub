#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod crypto;
mod lyrics;
mod netease;
mod qqmusic;
mod qrc;
mod store;
mod tagger;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, AtomicU64, AtomicUsize, Ordering};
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
    // Migrate old default folders to the new Music_Hub defaults under the
    // real Windows Music known folder. Custom paths chosen by the user are
    // preserved.
    let new_ne = default_netease_dir();
    let new_qq = default_qq_dir();
    let old_ne_dirs = [legacy_netease_dir(), previous_default_netease_dir()];
    let old_qq_dirs = [legacy_qq_dir(), previous_default_qq_dir()];
    let mut changed = false;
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
    if settings.language != "en" { settings.language = "zh".into(); }
    if !matches!(settings.coverflow_lyrics.as_str(), "auto" | "on" | "off") { settings.coverflow_lyrics = "auto".into(); }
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
    if lofty_supported_ext(ext) {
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
        if let Err(e) = tagger::write_tags(&path, &meta, cover.as_deref(), embed_text, write_metadata) {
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
    if lofty_supported_ext(ext) {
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
        if let Err(e) = tagger::write_tags(&path, &meta, cover.as_deref(), embed_text, write_metadata) {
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
                    Ok(v) => {
                        println!("qq_search: {} first={:?}", v.len(), v.first().map(|x| (&x["name"], &x["mid"])));
                        #[cfg(debug_assertions)]
                        for s in v.iter().take(3) {
                            println!("  QQ_DEBUG {:?} vip={} pay={:?} price={:?} fee={:?} action={:?}", s["name"], s["vip"], s["_pay"], s["_price"], s["_fee"], s["_action"]);
                        }
                    }
                    Err(e) => println!("qq_search: ERR {e}"),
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

fn main() {
    if std::env::var("MUSIC_HUB_SELFTEST").ok().as_deref() == Some("1") {
        selftest();
        return;
    }
    if !acquire_single_instance() {
        focus_existing_instance();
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
            get_liked, get_playlists, get_ne_library, ne_set_like, get_playlist_tracks, get_daily, search_songs, resolve_song,
            download_song, get_settings, get_default_dirs, open_download_folder, save_settings, play_url, get_lyrics, get_rich_lyrics, fetch_cover,
            begin_download_hold, end_download_hold, force_close_app, toggle_fullscreen, smtc_update, app_version,
            qq_import, qq_status, qq_logout, qq_search, qq_daily, qq_liked, qq_set_like, qq_playlists, qq_playlist_tracks, qq_resolve, qq_download,
            qq_login_start, qq_login_poll, export_cookie_bundle, import_cookie_bundle
        ])
        .run(tauri::generate_context!())
        .expect("error while running MusicHub");
}
