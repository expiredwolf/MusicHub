//! NetEase Cloud Music protocol (eapi / weapi), QR + WeChat + phone/email login,
//! account, liked songs, playlists, daily recommendations, search, URLs, lyrics.
use std::sync::Arc;

use base64::Engine;
use rand::Rng;
use regex::Regex;
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, REFERER, SET_COOKIE, USER_AGENT};
use reqwest::{Client, Response};
use serde_json::{json, Value};

use crate::crypto::{eapi_params, weapi_form};

pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; WOW64) AppleWebKit/537.36 (KHTML, like Gecko) Safari/537.36 Chrome/91.0.4472.164 NeteaseMusicDesktop/2.10.2.200154";
const REF: &str = "https://music.163.com/";
const SONG_URL_API: &str = "https://interface3.music.163.com/eapi/song/enhance/player/url/v1";
const QR_KEY_API: &str = "https://interface3.music.163.com/eapi/login/qrcode/unikey";
const QR_CHECK_API: &str = "https://interface3.music.163.com/eapi/login/qrcode/client/login";
const SONG_DETAIL_API: &str = "https://interface3.music.163.com/api/v3/song/detail";
const LYRIC_API: &str = "https://interface3.music.163.com/api/song/lyric";
const SEARCH_API: &str = "https://music.163.com/api/cloudsearch/pc";
const PLAYLIST_DETAIL_API: &str = "https://music.163.com/api/v6/playlist/detail";
const WX_AUTH_URL: &str = "https://music.163.com/api/sns/authorize?callbackType=Login&clientType=web2&forcelogin=true&snsType=10";
const WX_LP_URL: &str = "https://lp.open.weixin.qq.com/connect/l/qrconnect";
const WX_WEB_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const WX_BROWSER_REFERER: &str = "https://open.weixin.qq.com/";

pub fn http_client() -> Client {
    Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .connect_timeout(std::time::Duration::from_secs(10))
        // NetEase closes idle keep-alive connections aggressively; HTTP/1.1
        // with a short idle timeout avoids stale HTTP/2 connection errors.
        .http1_only()
        .pool_idle_timeout(std::time::Duration::from_secs(15))
        .build()
        .expect("http client")
}

pub fn error_chain(err: &dyn std::error::Error) -> String {
    let mut text = err.to_string();
    let mut source = err.source();
    while let Some(src) = source {
        text.push_str(": ");
        text.push_str(&src.to_string());
        source = src.source();
    }
    text
}

/// Send a request with automatic retries for transport errors, HTTP 429/5xx.
/// Request builders with in-memory bodies (forms / JSON) are clonable, so the
/// same request can be attempted again without rebuilding it at call sites.
pub async fn send_retry(builder: reqwest::RequestBuilder, context: &str) -> Result<Response, String> {
    let mut current = Some(builder);
    let mut last_err = String::new();
    for attempt in 0..3u32 {
        let Some(b) = current.take() else { break };
        let retry = if attempt < 2 { b.try_clone() } else { None };
        match b.send().await {
            Ok(resp) => {
                let status = resp.status();
                if (status.is_server_error() || status.as_u16() == 429) && attempt < 2 {
                    last_err = format!("{context}: HTTP {status}");
                    tokio::time::sleep(std::time::Duration::from_millis(250 + 400 * attempt as u64)).await;
                    current = retry;
                    continue;
                }
                return Ok(resp);
            }
            Err(e) => {
                last_err = format!("{context}: {}", error_chain(&e));
                if attempt < 2 {
                    tokio::time::sleep(std::time::Duration::from_millis(250 + 400 * attempt as u64)).await;
                    current = retry;
                }
            }
        }
    }
    Err(if last_err.is_empty() { format!("{context}: 网络请求失败") } else { last_err })
}

fn default_cookie(cookie: &str) -> String {
    if cookie.trim().is_empty() {
        "os=pc; appver=8.9.70;".to_string()
    } else if cookie.trim_end().ends_with(';') {
        format!("{} os=pc; appver=8.9.70;", cookie.trim())
    } else {
        format!("{}; os=pc; appver=8.9.70;", cookie.trim())
    }
}

fn base_headers(cookie: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(USER_AGENT, HeaderValue::from_static(UA));
    h.insert(REFERER, HeaderValue::from_static(REF));
    if let Ok(v) = HeaderValue::from_str(&default_cookie(cookie)) {
        h.insert(COOKIE, v);
    }
    h
}

fn header_config() -> String {
    let rid: u32 = rand::thread_rng().gen_range(20_000_000..30_000_000);
    json!({"os":"pc","appver":"","osver":"","deviceId":"pyncm!","requestId":rid.to_string()}).to_string()
}

async fn eapi_post(client: &Client, url: &str, payload: &Value, cookie: &str) -> Result<Response, String> {
    let params = eapi_params(url, payload);
    let builder = client
        .post(url)
        .headers(base_headers(cookie))
        .form(&[("params", params)]);
    send_retry(builder, "网易云请求失败").await
}

async fn weapi_post(client: &Client, path: &str, payload: &Value, cookie: &str) -> Result<Response, String> {
    let url = format!("https://music.163.com/weapi/{path}");
    let form = weapi_form(payload);
    let builder = client
        .post(url)
        .headers(base_headers(cookie))
        .form(&form);
    send_retry(builder, "网易云请求失败").await
}

fn music_u_from_headers(headers: &HeaderMap) -> Option<String> {
    let re = Regex::new(r"MUSIC_U=([^;,\s]+)").ok()?;
    for val in headers.get_all(SET_COOKIE).iter() {
        if let Ok(s) = val.to_str() {
            if let Some(c) = re.captures(s) {
                return Some(c[1].to_string());
            }
        }
    }
    None
}

fn session_cookie(music_u: &str) -> String {
    format!("MUSIC_U={music_u};os=pc;appver=8.9.70;")
}

// ==================== QR login ====================

pub async fn qr_key(client: &Client) -> Result<String, String> {
    let payload = json!({"type": 1, "header": header_config()});
    let resp = eapi_post(client, QR_KEY_API, &payload, "").await?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    if data["code"].as_i64() == Some(200) {
        data["unikey"].as_str().map(|s| s.to_string()).ok_or_else(|| "二维码 key 为空".to_string())
    } else {
        Err(format!("生成二维码失败: {}", data["message"].as_str().unwrap_or("未知错误")))
    }
}

pub struct QrPoll {
    pub code: i64,
    pub message: String,
    pub cookie: Option<String>,
}

pub async fn qr_poll(client: &Client, key: &str) -> Result<QrPoll, String> {
    let payload = json!({"key": key, "type": 1, "header": header_config()});
    let resp = eapi_post(client, QR_CHECK_API, &payload, "").await?;
    let headers = resp.headers().clone();
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    let code = data["code"].as_i64().unwrap_or(-1);
    let message = data["message"].as_str().unwrap_or("").to_string();
    let cookie = if code == 803 {
        let mu = music_u_from_headers(&headers).ok_or_else(|| "登录成功但未返回 MUSIC_U".to_string())?;
        Some(session_cookie(&mu))
    } else {
        None
    };
    Ok(QrPoll { code, message, cookie })
}

pub fn qr_svg(content: &str) -> Result<String, String> {
    let code = qrcode::QrCode::new(content.as_bytes()).map_err(|e| e.to_string())?;
    let svg = code.render::<qrcode::render::svg::Color>().min_dimensions(260, 260).build();
    Ok(svg)
}

// ==================== WeChat OAuth login ====================

pub struct WxSession {
    pub client: Client,
    pub jar: Arc<Jar>,
    pub uuid: String,
    pub state: String,
    pub last_errcode: std::sync::atomic::AtomicI64,
}

pub struct WxStart {
    pub session: WxSession,
    pub image: Vec<u8>,
}

pub async fn wx_start() -> Result<WxStart, String> {
    let jar = Arc::new(Jar::default());
    let client = Client::builder()
        .cookie_provider(jar.clone())
        .timeout(std::time::Duration::from_secs(30))
        .http1_only()
        .build()
        .map_err(|e| e.to_string())?;
    // Seed the same device fingerprint cookies the web login page sets via JS.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let nuid = format!("{:032x}", rand::thread_rng().gen::<u128>());
    let site = url::Url::parse("https://music.163.com/").unwrap();
    let _ = jar.add_cookie_str(&format!("_ntes_nuid={nuid}; Path=/"), &site);
    let _ = jar.add_cookie_str(&format!("_ntes_nnid={nuid},{now_ms}; Path=/"), &site);
    let _ = jar.add_cookie_str(&format!("WNMCID={nuid}.{now_ms}.01.0; Path=/"), &site);
    // Warm up the web session cookies like a real browser would before OAuth.
    let _ = client
        .get("https://music.163.com/")
        .header(USER_AGENT, WX_WEB_UA)
        .header(REFERER, REF)
        .header("Accept-Language", "zh-CN,zh;q=0.9")
        .send()
        .await;
    let resp = client
        .get(WX_AUTH_URL)
        .header(USER_AGENT, WX_WEB_UA)
        .header(REFERER, REF)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8")
        .header("Accept-Language", "zh-CN,zh;q=0.9")
        .send()
        .await
        .map_err(|e| format!("打开网易云微信授权失败: {e}"))?;
    let final_url = resp.url().clone();
    let state = final_url
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.to_string())
        .unwrap_or_default();
    let html = resp.text().await.map_err(|e| e.to_string())?;
    let re = Regex::new(r"qrconnect\?uuid=([A-Za-z0-9_-]+)").unwrap();
    let uuid = re
        .captures(&html)
        .or_else(|| Regex::new(r"connect/qrcode/([A-Za-z0-9_-]+)").unwrap().captures(&html).map(|c| c))
        .map(|c| c[1].to_string())
        .ok_or_else(|| "未能从微信授权页获取 uuid".to_string())?;
    let img = client
        .get(format!("https://open.weixin.qq.com/connect/qrcode/{uuid}"))
        .header(USER_AGENT, WX_WEB_UA)
        .header(REFERER, "https://open.weixin.qq.com/connect/qrconnect")
        .send()
        .await
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?
        .to_vec();
    Ok(WxStart {
        session: WxSession {
            client, jar, uuid, state,
            last_errcode: std::sync::atomic::AtomicI64::new(0),
        },
        image: img,
    })
}

pub struct WxPoll {
    pub code: i64,
    pub message: String,
    pub cookie: Option<String>,
}

pub async fn wx_poll(session: &WxSession) -> Result<WxPoll, String> {
    use std::sync::atomic::Ordering;
    // WeChat's QR long-poll state machine expects the previous errcode in the
    // `last` parameter (404 -> next poll returns 405 with wx_code). Without it
    // a scanned/confirmed QR can keep returning the scanned state and never log in.
    let last = session.last_errcode.load(Ordering::Relaxed);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().to_string())
        .unwrap_or_default();
    let mut query: Vec<(&str, String)> = vec![
        ("uuid", session.uuid.clone()),
        ("_", ts),
    ];
    if last != 0 {
        query.push(("last", last.to_string()));
    }
    let resp = match session
        .client
        .get(WX_LP_URL)
        .query(&query)
        .header(USER_AGENT, WX_WEB_UA)
        .header(REFERER, "https://open.weixin.qq.com/connect/qrconnect")
        .header("Accept", "*/*")
        .timeout(std::time::Duration::from_secs(40))
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            session.last_errcode.store(0, Ordering::Relaxed);
            return Ok(WxPoll { code: 801, message: "等待使用微信扫码".into(), cookie: None })
        }
        Err(e) => return Err(format!("微信扫码状态请求失败: {e}")),
    };
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let re_err = Regex::new(r"window\.wx_errcode=(\d+)").unwrap();
    let re_code = Regex::new(r"window\.wx_code='([^']*)'").unwrap();
    let errcode: i64 = re_err
        .captures(&text)
        .and_then(|c| c[1].parse().ok())
        .unwrap_or(-1);
    session.last_errcode.store(if errcode == 408 || errcode < 0 { 0 } else { errcode }, Ordering::Relaxed);
    let wx_code = re_code.captures(&text).map(|c| c[1].to_string()).unwrap_or_default();
    let (code, message) = match errcode {
        408 => (801, "等待使用微信扫码"),
        404 => (802, "已扫码，请在微信中点击允许登录"),
        402 => (800, "微信二维码已过期"),
        403 => (403, "已取消微信登录"),
        405 => (803, "授权成功，正在登录"),
        _ => (-1, "微信扫码状态异常"),
    };
    if code != 803 {
        return Ok(WxPoll { code, message: message.into(), cookie: None });
    }
    if wx_code.is_empty() {
        return Err("微信回调缺少 code".into());
    }
    let cb_resp = session
        .client
        .get("https://music.163.com/back/weichat")
        .query(&[("code", wx_code.as_str()), ("state", session.state.as_str())])
        .header(USER_AGENT, WX_WEB_UA)
        .header(REFERER, WX_BROWSER_REFERER)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8")
        .header("Accept-Language", "zh-CN,zh;q=0.9")
        .header("Sec-Fetch-Site", "cross-site")
        .header("Sec-Fetch-Mode", "navigate")
        .header("Sec-Fetch-Dest", "document")
        .header("Upgrade-Insecure-Requests", "1")
        .send()
        .await
        .map_err(|e| format!("微信登录回调失败: {e}"))?;
    let cb_body = cb_resp.text().await.unwrap_or_default();
    let url = url::Url::parse("https://music.163.com/").unwrap();
    let cookie_header = session
        .jar
        .cookies(&url)
        .and_then(|v| v.to_str().ok().map(|s| s.to_string()))
        .unwrap_or_default();
    let re_mu = Regex::new(r"MUSIC_U=([^;]+)").unwrap();
    if let Some(c) = re_mu.captures(&cookie_header) {
        let mu = c[1].to_string();
        return Ok(WxPoll { code: 803, message: "登录成功".into(), cookie: Some(session_cookie(&mu)) });
    }
    // Surface NetEase's actual risk-control / callback error instead of a generic message.
    // Use terminal code 800 so the frontend stops polling the consumed QR code.
    if let Some(raw) = cb_body.split("var _data=").nth(1).and_then(|s| s.split(";try{").next()) {
        if let Ok(v) = serde_json::from_str::<Value>(raw.trim()) {
            let code = v["code"].as_i64().unwrap_or(0);
            let msg = v["message"].as_str().unwrap_or("");
            if !msg.is_empty() {
                return Ok(WxPoll { code: 800, message: format!("网易云微信登录失败（{code}）：{msg}"), cookie: None });
            }
        }
    }
    Ok(WxPoll { code: 800, message: "微信回调成功但未获取到 MUSIC_U".into(), cookie: None })
}

// ==================== Phone / Email login ====================

async fn finish_login_response(resp: Response) -> Result<String, String> {
    let headers = resp.headers().clone();
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    let code = data["code"].as_i64().unwrap_or(-1);
    if code == 200 {
        let mu = music_u_from_headers(&headers).ok_or_else(|| "登录成功但未返回 MUSIC_U".to_string())?;
        Ok(session_cookie(&mu))
    } else {
        Err(format!(
            "{}{}",
            data["message"].as_str().unwrap_or("登录失败"),
            data["msg"].as_str().filter(|s| !s.is_empty()).map(|s| format!(": {s}")).unwrap_or_default()
        ))
    }
}

pub async fn phone_send_code(client: &Client, phone: &str, country: &str) -> Result<String, String> {
    let payload = json!({"cellphone": phone, "ctcode": country, "secrete": "music_middleuser_pclogin"});
    let resp = weapi_post(client, "sms/captcha/sent", &payload, "").await?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    let code = data["code"].as_i64().unwrap_or(-1);
    if code == 200 {
        Ok("验证码已发送".into())
    } else if code == 100001 {
        Err("触发人机验证，请稍后再试".into())
    } else {
        Err(format!("发送验证码失败: {}", data["message"].as_str().unwrap_or("未知错误")))
    }
}

pub async fn phone_login(client: &Client, phone: &str, country: &str, code: &str, password: &str) -> Result<String, String> {
    let mut payload = json!({
        "phone": phone,
        "countrycode": country,
        "rememberLogin": true,
        "type": "1"
    });
    if !code.is_empty() {
        payload["captcha"] = json!(code);
    } else if !password.is_empty() {
        payload["password"] = json!(crate::crypto::md5_lower(password));
    } else {
        return Err("请输入验证码或密码".into());
    }
    let resp = weapi_post(client, "login/cellphone", &payload, "").await?;
    finish_login_response(resp).await
}

pub async fn email_login(client: &Client, email: &str, password: &str) -> Result<String, String> {
    let payload = json!({"username": email, "password": crate::crypto::md5_lower(password), "rememberLogin": true});
    let resp = weapi_post(client, "login", &payload, "").await?;
    finish_login_response(resp).await
}

// ==================== Helpers ====================

fn join_artists(v: &Value) -> String {
    let arr = v["ar"].as_array().or_else(|| v["artists"].as_array());
    arr.map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join("/")).unwrap_or_default()
}

fn album_of<'a>(v: &'a Value) -> &'a Value {
    if v["al"].is_object() { &v["al"] } else { &v["album"] }
}

pub fn normalize_song(v: &Value) -> Value {
    let al = album_of(v);
    let dt = if v["dt"].as_i64().unwrap_or(0) > 0 { v["dt"].as_i64().unwrap_or(0) } else { v["duration"].as_i64().unwrap_or(0) };
    // NetEase fee: 1 = VIP, 4 = paid album, 8 = standard free / VIP high quality.
    let fee = v["fee"].as_i64().or_else(|| v["privilege"]["fee"].as_i64()).unwrap_or(0);
    let vip = fee == 1 || fee == 4 || fee == 8;
    let mut out = json!({
        "id": v["id"].as_i64().unwrap_or(0),
        "name": v["name"].as_str().unwrap_or("未知歌曲"),
        "artist": join_artists(v),
        "album": al["name"].as_str().unwrap_or(""),
        "pic": al["picUrl"].as_str().unwrap_or(""),
        "duration": dt / 1000,
        "no": v["no"].as_i64().unwrap_or(0),
        "vip": vip,
    });
    #[cfg(debug_assertions)]
    {
        out["_fee"] = v["fee"].clone();
        out["_privilege"] = v["privilege"].clone();
    }
    out
}

fn placeholder_song(id: i64) -> Value {
    json!({"id": id, "name": format!("歌曲 {id}（不可用或已下架）"), "artist": "", "album": "", "pic": "", "duration": 0, "no": 0})
}

pub async fn fetch_song_details(client: &Client, ids: &[i64], cookie: &str) -> Result<Vec<Value>, String> {
    let mut out = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(100) {
        let arr: Vec<Value> = chunk.iter().map(|id| json!({"id": id, "v": 0})).collect();
        let c = serde_json::to_string(&arr).unwrap();
        let builder = client
            .post(SONG_DETAIL_API)
            .headers(base_headers(cookie))
            .form(&[("c", c)]);
        let resp = send_retry(builder, "获取歌曲详情失败").await?;
        let data: Value = resp.json().await.map_err(|e| e.to_string())?;
        let mut map: std::collections::HashMap<i64, Value> = std::collections::HashMap::new();
        if let Some(songs) = data["songs"].as_array() {
            for s in songs {
                if let Some(id) = s["id"].as_i64() {
                    map.insert(id, normalize_song(s));
                }
            }
        }
        for &id in chunk {
            out.push(map.remove(&id).unwrap_or_else(|| placeholder_song(id)));
        }
    }
    Ok(out)
}

pub async fn search(client: &Client, keyword: &str, limit: usize, cookie: &str) -> Result<Vec<Value>, String> {
    let builder = client
        .post(SEARCH_API)
        .headers(base_headers(cookie))
        .form(&[("s", keyword.to_string()), ("type", "1".into()), ("limit", limit.to_string()), ("offset", "0".into())]);
    let resp = send_retry(builder, "搜索失败").await?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    if data["code"].as_i64() != Some(200) {
        return Err(format!("搜索失败: {}", data["message"].as_str().unwrap_or("未知错误")));
    }
    Ok(data["result"]["songs"].as_array().map(|a| a.iter().map(normalize_song).collect()).unwrap_or_default())
}

fn publish_year(ms: i64) -> i64 {
    if ms > 0 {
        chrono::DateTime::from_timestamp(ms / 1000, 0)
            .map(|d| chrono::Datelike::year(&d) as i64)
            .unwrap_or(0)
    } else {
        0
    }
}

fn joined_names(v: &Value) -> String {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x["name"].as_str().filter(|s| !s.is_empty())).collect::<Vec<_>>().join("/"))
        .unwrap_or_default()
}

/// Album search (`type=10`) – normalized album cards for the search page.
pub async fn search_albums(client: &Client, keyword: &str, limit: usize, cookie: &str) -> Result<Vec<Value>, String> {
    let builder = client
        .post(SEARCH_API)
        .headers(base_headers(cookie))
        .form(&[("s", keyword.to_string()), ("type", "10".into()), ("limit", limit.to_string()), ("offset", "0".into())]);
    let resp = send_retry(builder, "搜索专辑失败").await?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    if data["code"].as_i64() != Some(200) {
        return Err(format!("搜索专辑失败: {}", data["message"].as_str().unwrap_or("未知错误")));
    }
    Ok(data["result"]["albums"].as_array().map(|arr| arr.iter().map(|a| {
        let artist = &a["artist"];
        let mut artist_name = artist["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("").to_string();
        if artist_name.is_empty() { artist_name = joined_names(&a["artists"]); }
        let artist_id = artist["id"].as_i64()
            .or_else(|| a["artists"].as_array().and_then(|xs| xs.first()).and_then(|x| x["id"].as_i64()))
            .unwrap_or(0);
        let pic = a["picUrl"].as_str().filter(|s| !s.is_empty())
            .or_else(|| a["blurPicUrl"].as_str())
            .unwrap_or("");
        let publish_ms = a["publishTime"].as_i64().unwrap_or(0);
        json!({
            "id": a["id"].as_i64().unwrap_or(0),
            "name": a["name"].as_str().unwrap_or("未知专辑"),
            "artist": artist_name,
            "artist_id": artist_id,
            "pic": pic,
            "year": publish_year(publish_ms),
            "song_count": a["size"].as_i64().unwrap_or(0),
            "company": a["company"].as_str().unwrap_or(""),
            "source": "ne",
        })
    }).collect()).unwrap_or_default())
}

/// Artist search (`type=100`) – normalized artist cards for the search page.
pub async fn search_artists(client: &Client, keyword: &str, limit: usize, cookie: &str) -> Result<Vec<Value>, String> {
    let builder = client
        .post(SEARCH_API)
        .headers(base_headers(cookie))
        .form(&[("s", keyword.to_string()), ("type", "100".into()), ("limit", limit.to_string()), ("offset", "0".into())]);
    let resp = send_retry(builder, "搜索歌手失败").await?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    if data["code"].as_i64() != Some(200) {
        return Err(format!("搜索歌手失败: {}", data["message"].as_str().unwrap_or("未知错误")));
    }
    Ok(data["result"]["artists"].as_array().map(|arr| arr.iter().map(|a| {
        let alias_val = if a["alias"].as_array().map(|x| !x.is_empty()).unwrap_or(false) { &a["alias"] } else { &a["alia"] };
        let alias = alias_val.as_array().map(|xs| xs.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" / ")).unwrap_or_default();
        json!({
            "id": a["id"].as_i64().unwrap_or(0),
            "name": a["name"].as_str().unwrap_or("未知歌手"),
            "alias": alias,
            "pic": a["picUrl"].as_str().or_else(|| a["img1v1Url"].as_str()).unwrap_or(""),
            "song_count": a["musicSize"].as_i64().unwrap_or(0),
            "album_count": a["albumSize"].as_i64().unwrap_or(0),
            "source": "ne",
        })
    }).collect()).unwrap_or_default())
}

/// Album detail + complete track list (normalized songs) for batch download.
pub async fn album_detail(client: &Client, album_id: i64, cookie: &str) -> Result<Value, String> {
    let builder = client
        .get(format!("https://music.163.com/api/v1/album/{album_id}"))
        .headers(base_headers(cookie));
    let resp = send_retry(builder, "获取专辑详情失败").await?;
    let data: Value = resp.json().await.map_err(|e| format!("解析专辑详情失败: {e}"))?;
    if data["code"].as_i64().is_some_and(|c| c != 200) {
        return Err(format!("获取专辑失败: {}", data["message"].as_str().unwrap_or("未知错误")));
    }
    let al = &data["album"];
    let songs: Vec<Value> = data["songs"].as_array().map(|arr| arr.iter().map(normalize_song).collect()).unwrap_or_default();
    let mut artist_name = al["artist"]["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("").to_string();
    if artist_name.is_empty() { artist_name = joined_names(&al["artists"]); }
    Ok(json!({
        "id": album_id,
        "name": al["name"].as_str().unwrap_or("未知专辑"),
        "artist": artist_name,
        "pic": al["picUrl"].as_str().filter(|s| !s.is_empty()).or_else(|| al["blurPicUrl"].as_str()).unwrap_or(""),
        "year": publish_year(al["publishTime"].as_i64().unwrap_or(0)),
        "company": al["company"].as_str().unwrap_or(""),
        "description": al["description"].as_str().unwrap_or(""),
        "songs": songs,
        "song_count": songs.len(),
        "source": "ne",
    }))
}

/// Hot songs of an artist (up to 50) for batch download.
pub async fn artist_detail(client: &Client, artist_id: i64, cookie: &str) -> Result<Value, String> {
    let builder = client
        .get("https://music.163.com/api/artist/top/song")
        .headers(base_headers(cookie))
        .query(&[("id", artist_id.to_string())]);
    let resp = send_retry(builder, "获取歌手歌曲失败").await?;
    let data: Value = resp.json().await.map_err(|e| format!("解析歌手歌曲失败: {e}"))?;
    if data["code"].as_i64().is_some_and(|c| c != 200) {
        return Err(format!("获取歌手歌曲失败: {}", data["message"].as_str().unwrap_or("未知错误")));
    }
    let songs: Vec<Value> = data["songs"].as_array().map(|arr| arr.iter().map(normalize_song).collect()).unwrap_or_default();
    Ok(json!({
        "id": artist_id,
        "songs": songs,
        "song_count": songs.len(),
        "source": "ne",
    }))
}

// ==================== Account / library ====================

pub async fn account(client: &Client, cookie: &str) -> Result<Value, String> {
    let builder = client
        .get("https://music.163.com/api/nuser/account/get")
        .headers(base_headers(cookie));
    let resp = send_retry(builder, "获取网易云账号信息失败").await?;
    let data: Value = resp.json().await.map_err(|e| format!("解析网易云账号信息失败: {e}"))?;
    let profile = &data["profile"];
    if profile.is_null() {
        return Ok(json!({"logged_in": false}));
    }
    let uid = profile["userId"].as_i64().unwrap_or(0);
    let vip_builder = client
        .get("https://music.163.com/api/music-vip-membership/client/vip/info")
        .headers(base_headers(cookie))
        .query(&[("userId", uid.to_string())]);
    let vip = match send_retry(vip_builder, "获取会员信息失败").await {
        Ok(r) => r.json::<Value>().await.unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    let assoc = &vip["data"]["associator"];
    Ok(json!({
        "logged_in": true,
        "uid": uid,
        "nickname": profile["nickname"],
        "avatar": profile["avatarUrl"],
        "signature": profile["signature"],
        "vip_type": profile["vipType"],
        "vip_level": vip["data"]["redVipLevel"].as_i64().unwrap_or(0),
        "vip_expire": assoc["expireTime"],
        "follows": profile["follows"],
        "followeds": profile["followeds"],
        "level": profile["level"],
    }))
}

/// Add or remove a song from the user's "我喜欢的音乐" playlist.
pub async fn set_like(client: &Client, song_id: i64, like: bool, cookie: &str) -> Result<(), String> {
    if song_id <= 0 {
        return Err("无效的歌曲 ID".into());
    }
    if cookie.trim().is_empty() {
        return Err("请先登录网易云音乐".into());
    }
    let payload = json!({
        "alg": "itembased",
        "trackId": song_id.to_string(),
        "like": if like { "true" } else { "false" },
        "time": "3",
    });
    let resp = weapi_post(client, "song/like", &payload, cookie).await?;
    let data: Value = resp.json().await.map_err(|e| format!("解析收藏结果失败: {e}"))?;
    if data["code"].as_i64() == Some(200) {
        Ok(())
    } else {
        Err(format!("网易云收藏操作失败: {} (code {})", data["message"].as_str().unwrap_or("未知错误"), data["code"]))
    }
}

pub async fn liked_ids(client: &Client, uid: i64, cookie: &str) -> Result<Vec<i64>, String> {
    let resp = weapi_post(client, "song/like/get", &json!({"uid": uid}), cookie).await?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok(data["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_i64()).collect()).unwrap_or_default())
}

/// Fetch playlists and liked songs together with as few requests as possible.
/// NetEase marks "我喜欢的音乐" with specialType = 5.  Fetching its playlist
/// detail with `n=1000&s=8` returns complete track objects in one response
/// (same approach as Netease_Player).  Only when tracks appear missing do we
/// fall back to `song/like/get` + batched song details.
pub async fn library_bundle(client: &Client, uid: i64, cookie: &str) -> Result<Value, String> {
    let pls = playlists(client, uid, cookie).await?;
    let special = pls.iter().find(|p| p["special"].as_i64() == Some(5)).cloned();
    let expected = special.as_ref().and_then(|p| p["count"].as_i64()).unwrap_or(0).max(0) as usize;
    let mut songs: Vec<Value> = Vec::new();
    if let Some(pid) = special.as_ref().and_then(|p| p["id"].as_i64()) {
        if let Ok(tracks) = playlist_tracks(client, pid, cookie).await {
            songs = tracks;
        }
    }
    let complete_by_expected = expected > 0 && songs.len() >= expected;
    if songs.is_empty() || !complete_by_expected {
        let ids = liked_ids(client, uid, cookie).await.unwrap_or_default();
        if songs.is_empty() {
            if !ids.is_empty() {
                songs = fetch_song_details(client, &ids, cookie).await
                    .unwrap_or_else(|_| ids.iter().map(|id| placeholder_song(*id)).collect());
            }
        } else if !ids.is_empty() {
            let present: std::collections::HashSet<i64> = songs.iter().filter_map(|s| s["id"].as_i64()).collect();
            let missing: Vec<i64> = ids.iter().copied().filter(|id| !present.contains(id)).collect();
            if !missing.is_empty() {
                match fetch_song_details(client, &missing, cookie).await {
                    Ok(extra) => songs.extend(extra),
                    Err(_) => songs.extend(missing.into_iter().map(placeholder_song)),
                }
            }
        }
    }
    Ok(json!({"liked": songs, "playlists": pls}))
}

pub async fn liked_songs(client: &Client, uid: i64, cookie: &str) -> Result<Vec<Value>, String> {
    let bundle = library_bundle(client, uid, cookie).await?;
    Ok(bundle["liked"].as_array().cloned().unwrap_or_default())
}

fn map_playlist_item(p: &Value) -> Value {
    json!({
        "id": p["id"],
        "name": p["name"],
        "cover": p["coverImgUrl"],
        "creator": p["creator"]["nickname"],
        "count": p["trackCount"],
        "subscribed": p["subscribed"].as_bool().unwrap_or(false),
        "special": p["specialType"],
    })
}

fn append_playlist_items(out: &mut Vec<Value>, seen: &mut std::collections::HashSet<i64>, items: &[Value]) -> usize {
    let mut added = 0;
    for p in items {
        let id = p["id"].as_i64().unwrap_or(0);
        if id > 0 && seen.insert(id) {
            out.push(map_playlist_item(p));
            added += 1;
        }
    }
    added
}

/// User playlists: both created and collected (subscribed) playlists.
/// The weapi endpoint normally returns both; additionally query the legacy API
/// with `includeSubscribed=true` and merge the results so collected playlists
/// are never dropped.
pub async fn playlists(client: &Client, uid: i64, cookie: &str) -> Result<Vec<Value>, String> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen: std::collections::HashSet<i64> = std::collections::HashSet::new();
    let mut last_err = String::new();
    let mut ok_any = false;

    // 1) weapi user/playlist (created + subscribed), paged.
    for offset in [0i64, 1000] {
        let payload = json!({
            "uid": uid, "limit": 1000, "offset": offset,
            "includeVideo": true, "includeSubscribed": true,
        });
        match weapi_post(client, "user/playlist", &payload, cookie).await {
            Ok(resp) => match resp.json::<Value>().await {
                Ok(data) => {
                    if data["code"].as_i64().is_some_and(|c| c != 200) {
                        last_err = format!("获取歌单列表失败: {}", data["msg"].as_str().or(data["message"].as_str()).unwrap_or("未知错误"));
                    } else {
                        ok_any = true;
                        let arr = data["playlist"].as_array().cloned().unwrap_or_default();
                        let added = append_playlist_items(&mut out, &mut seen, &arr);
                        if added == 0 || data["more"].as_bool() != Some(true) { break; }
                    }
                }
                Err(e) => last_err = format!("解析歌单列表失败: {e}"),
            },
            Err(e) => last_err = e,
        }
    }

    // 2) Legacy endpoint explicitly requesting subscribed playlists, merged in.
    let builder = client
        .get("https://music.163.com/api/user/playlist")
        .headers(base_headers(cookie))
        .query(&[
            ("uid", uid.to_string()),
            ("limit", "1000".into()),
            ("offset", "0".into()),
            ("includeSubscribed", "true".into()),
        ]);
    if let Ok(resp) = send_retry(builder, "获取歌单列表失败").await {
        if let Ok(data) = resp.json::<Value>().await {
            if !data["code"].as_i64().is_some_and(|c| c != 200) {
                ok_any = true;
                let arr = data["playlist"].as_array().cloned().unwrap_or_default();
                append_playlist_items(&mut out, &mut seen, &arr);
            }
        }
    }

    if ok_any {
        Ok(out)
    } else {
        Err(if last_err.is_empty() { "获取歌单列表失败".into() } else { last_err })
    }
}

/// Full playlist detail (name / cover / creator / description + complete song list).
pub async fn playlist_detail(client: &Client, playlist_id: i64, cookie: &str) -> Result<Value, String> {
    let builder = client
        .get(PLAYLIST_DETAIL_API)
        .headers(base_headers(cookie))
        .query(&[("id", playlist_id.to_string()), ("n", "1000".into()), ("s", "8".into())]);
    let resp = send_retry(builder, "获取歌单详情失败").await?;
    let data: Value = resp.json().await.map_err(|e| format!("解析歌单详情失败: {e}"))?;
    if data["code"].as_i64().is_some_and(|c| c != 200) {
        return Err(format!("获取歌单失败: {}", data["message"].as_str().unwrap_or("未知错误")));
    }
    let pl = &data["playlist"];
    let ids: Vec<i64> = pl["trackIds"].as_array().map(|a| a.iter().filter_map(|x| x["id"].as_i64()).collect()).unwrap_or_default();
    let tracks = pl["tracks"].as_array().cloned().unwrap_or_default();
    let mut map: std::collections::HashMap<i64, Value> = std::collections::HashMap::new();
    for s in &tracks {
        if let Some(id) = s["id"].as_i64() {
            map.insert(id, normalize_song(s));
        }
    }
    let songs: Vec<Value> = if ids.is_empty() {
        tracks.iter().map(normalize_song).collect()
    } else {
        let mut slots: Vec<Option<Value>> = ids.iter().map(|id| map.remove(id)).collect();
        let missing: Vec<i64> = ids.iter().zip(slots.iter()).filter(|(_, s)| s.is_none()).map(|(id, _)| *id).collect();
        if !missing.is_empty() {
            match fetch_song_details(client, &missing, cookie).await {
                Ok(extra) => {
                    let mut extra_map: std::collections::HashMap<i64, Value> = extra.into_iter()
                        .filter_map(|s| s["id"].as_i64().map(|id| (id, s)))
                        .collect();
                    for (id, slot) in ids.iter().zip(slots.iter_mut()) {
                        if slot.is_none() {
                            *slot = Some(extra_map.remove(id).unwrap_or_else(|| placeholder_song(*id)));
                        }
                    }
                }
                Err(_) => {
                    for (id, slot) in ids.iter().zip(slots.iter_mut()) {
                        if slot.is_none() { *slot = Some(placeholder_song(*id)); }
                    }
                }
            }
        }
        slots.into_iter().zip(ids.iter()).map(|(s, id)| s.unwrap_or_else(|| placeholder_song(*id))).collect()
    };
    Ok(json!({
        "kind": "playlist",
        "id": playlist_id,
        "name": pl["name"].as_str().unwrap_or("歌单"),
        "creator": pl["creator"]["nickname"].as_str().unwrap_or(""),
        "artist": pl["creator"]["nickname"].as_str().unwrap_or(""),
        "pic": pl["coverImgUrl"].as_str().filter(|s| !s.is_empty()).or(pl["coverImgUrl"].as_str()).unwrap_or(""),
        "description": pl["description"].as_str().unwrap_or(""),
        "song_count": songs.len(),
        "songs": songs,
        "source": "ne",
    }))
}

pub async fn playlist_tracks(client: &Client, playlist_id: i64, cookie: &str) -> Result<Vec<Value>, String> {
    let detail = playlist_detail(client, playlist_id, cookie).await?;
    Ok(detail["songs"].as_array().cloned().unwrap_or_default())
}

pub async fn daily_songs(client: &Client, cookie: &str) -> Result<Vec<Value>, String> {
    let payload = json!({"limit": 30, "offset": 0, "total": true, "n": 1000});
    let resp = weapi_post(client, "v3/discovery/recommend/songs", &payload, cookie).await?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    if data["code"].as_i64() != Some(200) {
        return Err(format!("获取每日推荐失败: {}", data["message"].as_str().unwrap_or("未知错误")));
    }
    let list = data["data"]["dailySongs"].as_array().cloned().unwrap_or_default();
    Ok(list.iter().map(normalize_song).collect())
}

// ==================== Song URL / lyric ====================

pub async fn song_url(client: &Client, song_id: i64, quality: &str, cookie: &str) -> Result<Value, String> {
    let mut payload = json!({
        "ids": [song_id],
        "level": quality,
        "encodeType": if quality == "dolby" { "mp4" } else { "flac" },
        "header": header_config(),
    });
    if quality == "sky" {
        payload["immerseType"] = json!("c51");
    }
    let resp = eapi_post(client, SONG_URL_API, &payload, cookie).await?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    if data["code"].as_i64() != Some(200) {
        return Err(format!("获取播放链接失败: {}", data["message"].as_str().unwrap_or("未知错误")));
    }
    let item = data["data"].as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    if item["url"].as_str().unwrap_or("").is_empty() {
        return Err("无可用播放链接（可能需要 VIP 或该音质不可用）".into());
    }
    Ok(item)
}

/// Quality preference is a maximum: try the requested level first and then
/// step down through every lower level until a playable URL is returned.
const NE_QUALITY_LADDER: &[&str] = &["jymaster", "sky", "jyeffect", "hires", "lossless", "exhigh", "standard"];

fn ne_quality_chain(requested: &str) -> Vec<&'static str> {
    let mut chain: Vec<&'static str> = Vec::new();
    // "default" (默认 / 最高质量): start from the highest ladder entry and let
    // the server's actual delivery + automatic fallback decide.
    let requested = if requested == "default" || requested.trim().is_empty() { "jymaster" } else { requested };
    if requested == "dolby" {
        chain.push("dolby");
        chain.extend_from_slice(NE_QUALITY_LADDER);
        return chain;
    }
    if let Some(pos) = NE_QUALITY_LADDER.iter().position(|q| *q == requested) {
        chain.extend_from_slice(&NE_QUALITY_LADDER[pos..]);
    } else if let Some(pos) = NE_QUALITY_LADDER.iter().position(|q| *q == "lossless") {
        chain.extend_from_slice(&NE_QUALITY_LADDER[pos..]);
    }
    chain
}

pub async fn song_url_with_fallback(client: &Client, song_id: i64, requested: &str, cookie: &str) -> Result<Value, String> {
    let chain = ne_quality_chain(requested);
    let mut last_err = String::new();
    for q in chain {
        match song_url(client, song_id, q, cookie).await {
            Ok(mut item) => {
                item["requested"] = json!(requested);
                item["requested_level"] = json!(q);
                return Ok(item);
            }
            Err(e) => last_err = e,
        }
    }
    Err(if last_err.is_empty() { "当前歌曲暂无可用音质".into() } else { last_err })
}

pub async fn raw_song_detail(client: &Client, song_id: i64, cookie: &str) -> Result<Value, String> {
    let c = serde_json::to_string(&vec![json!({"id": song_id, "v": 0})]).unwrap();
    let builder = client
        .post(SONG_DETAIL_API)
        .headers(base_headers(cookie))
        .form(&[("c", c)]);
    let resp = send_retry(builder, "获取歌曲详情失败").await?;
    let data: Value = resp.json().await.map_err(|e| format!("解析歌曲详情失败: {e}"))?;
    data["songs"].as_array().and_then(|a| a.first()).cloned().ok_or_else(|| "歌曲不存在".to_string())
}

pub async fn lyric(client: &Client, song_id: i64, cookie: &str) -> Result<(String, String), String> {
    let builder = client
        .post(LYRIC_API)
        .headers(base_headers(cookie))
        .form(&[("id", song_id.to_string()), ("cp", "false".into()), ("tv", "0".into()), ("lv", "0".into()), ("rv", "0".into()), ("kv", "0".into()), ("yv", "0".into()), ("ytv", "0".into()), ("yrv", "0".into())]);
    let resp = send_retry(builder, "获取歌词失败").await?;
    let data: Value = resp.json().await.map_err(|e| format!("解析歌词失败: {e}"))?;
    Ok((
        data["lrc"]["lyric"].as_str().unwrap_or("").to_string(),
        data["tlyric"]["lyric"].as_str().unwrap_or("").to_string(),
    ))
}

/// Rich lyrics for the player view: prefers word-timed YRC (`yv=1`) when the
/// song provides it and falls back to line-synced LRC with translation.
pub async fn lyric_rich(client: &Client, song_id: i64, cookie: &str) -> Result<Value, String> {
    let builder = client
        .post(LYRIC_API)
        .headers(base_headers(cookie))
        .form(&[
            ("id", song_id.to_string()), ("cp", "true".into()), ("tv", "1".into()),
            ("lv", "0".into()), ("rv", "0".into()), ("kv", "0".into()), ("yv", "1".into()),
            ("ytv", "1".into()), ("yrv", "0".into()),
        ]);
    let resp = send_retry(builder, "获取歌词失败").await?;
    let data: Value = resp.json().await.map_err(|e| format!("解析歌词失败: {e}"))?;
    let yrc = data["yrc"]["lyric"].as_str().unwrap_or("");
    let lrc = data["lrc"]["lyric"].as_str().unwrap_or("");
    let orig = if !yrc.trim().is_empty() { yrc } else { lrc };
    let trans = data["tlyric"]["lyric"].as_str().filter(|s| !s.trim().is_empty())
        .or_else(|| data["ytlrc"]["lyric"].as_str())
        .unwrap_or("");
    Ok(crate::lyrics::parse_rich(orig, trans))
}

pub fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}
