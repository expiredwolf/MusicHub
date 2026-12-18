//! Persist the NetEase session with Windows DPAPI (per-user encryption).
use std::ffi::c_void;
use std::fs;
use std::path::PathBuf;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
};
use windows_sys::Win32::Foundation::LocalFree;

const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x1;

fn blob(data: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    }
}

fn session_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("MusicHub").join("session.bin")
}

pub fn save_session(cookie: &str) -> Result<(), String> {
    let path = session_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut input = blob(cookie.as_bytes());
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &mut input,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err("DPAPI 加密失败".to_string());
    }
    let encrypted = unsafe {
        std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
    };
    unsafe {
        LocalFree(output.pbData as *mut c_void);
    }
    fs::write(&path, encrypted).map_err(|e| e.to_string())
}

pub fn load_session() -> Result<String, String> {
    let path = session_path();
    if !path.exists() {
        return Ok(String::new());
    }
    let encrypted = fs::read(&path).map_err(|e| e.to_string())?;
    let mut input = blob(&encrypted);
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &mut input,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err("DPAPI 解密失败或会话不属于当前 Windows 用户".to_string());
    }
    let plain = unsafe {
        std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec()
    };
    unsafe {
        LocalFree(output.pbData as *mut c_void);
    }
    String::from_utf8(plain).map_err(|e| e.to_string())
}

pub fn clear_session() {
    let path = session_path();
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

fn qq_session_path() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("MusicHub")
        .join("qq_session.bin")
}

pub fn save_qq_session(json: &str) -> Result<(), String> {
    let path = qq_session_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut input = blob(json.as_bytes());
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let ok = unsafe {
        CryptProtectData(&mut input, std::ptr::null(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
    };
    if ok == 0 { return Err("DPAPI 加密失败".to_string()); }
    let encrypted = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe { LocalFree(output.pbData as *mut c_void); }
    fs::write(&path, encrypted).map_err(|e| e.to_string())
}

pub fn load_qq_session() -> Result<String, String> {
    let path = qq_session_path();
    if !path.exists() { return Ok(String::new()); }
    let encrypted = fs::read(&path).map_err(|e| e.to_string())?;
    let mut input = blob(&encrypted);
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let ok = unsafe {
        CryptUnprotectData(&mut input, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut output)
    };
    if ok == 0 { return Err("DPAPI 解密失败".to_string()); }
    let plain = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe { LocalFree(output.pbData as *mut c_void); }
    String::from_utf8(plain).map_err(|e| e.to_string())
}

pub fn clear_qq_session() {
    let path = qq_session_path();
    if path.exists() { let _ = fs::remove_file(path); }
}
