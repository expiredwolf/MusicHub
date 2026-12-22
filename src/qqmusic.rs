//! QQ Music protocol using the Web comm channel (no QIMEI required).
use std::sync::Arc;
use base64::Engine as _;
use futures_util::StreamExt;
use rand::Rng;
use reqwest::cookie::{CookieStore, Jar};
use reqwest::header::{HeaderMap, HeaderValue, COOKIE, REFERER, USER_AGENT};
use reqwest::{redirect::Policy, Client};
use serde_json::{json, Value};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

#[derive(Clone)]
pub struct QqCred {
    pub musicid: i64,
    pub str_musicid: String,
    pub musickey: String,
    pub encrypt_uin: String,
    pub login_type: i64,
    pub raw_json: String,
}

impl QqCred {
    pub fn from_json(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("凭证不是有效 JSON: {e}"))?;
        let musickey = v["musickey"].as_str().unwrap_or("").to_string();
        let str_musicid = v["strMusicid"].as_str().or_else(|| v["str_musicid"].as_str())
            .map(|s| s.to_string())
            .or_else(|| v["musicid"].as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| v["musicid"].as_i64().map(|n| n.to_string()).unwrap_or_default());
        if musickey.is_empty() || str_musicid.is_empty() {
            return Err("凭证缺少 musickey 或 strMusicid/musicid".into());
        }
        let musicid = v["musicid"].as_i64().or_else(|| str_musicid.parse().ok()).unwrap_or(0);
        let login_type = v["loginType"].as_i64().or_else(|| v["login_type"].as_i64()).unwrap_or(1);
        Ok(Self {
            musicid,
            str_musicid,
            musickey,
            encrypt_uin: v["encryptUin"].as_str().or_else(|| v["encrypt_uin"].as_str()).unwrap_or("").to_string(),
            login_type,
            raw_json: text.to_string(),
        })
    }
}

fn hash33(s: &str) -> i64 {
    let mut h: i64 = 5381;
    for c in s.chars() {
        h = ((h << 5).wrapping_add(h)).wrapping_add(c as i64) & 0x7fffffff;
    }
    h
}

fn rand_hex(len: usize) -> String {
    let mut rng = rand::thread_rng();
    (0..len).map(|_| format!("{:X}", rng.gen_range(0..16u8))).collect()
}

fn cookies(cred: &QqCred) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(USER_AGENT, HeaderValue::from_static(UA));
    h.insert(REFERER, HeaderValue::from_static("https://y.qq.com/"));
    let c = format!("uin={}; qqmusic_uin={}; qm_keyst={}; qqmusic_key={};", cred.str_musicid, cred.str_musicid, cred.musickey, cred.musickey);
    if let Ok(v) = HeaderValue::from_str(&c) { h.insert(COOKIE, v); }
    h
}

fn comm(cred: &QqCred) -> Value {
    json!({
        "ct": 24, "cv": 4747474, "platform": "yqq.json", "chid": "0",
        "uin": cred.musicid, "g_tk": hash33(&cred.musickey),
        "format": "json", "inCharset": "utf-8", "outCharset": "utf-8", "notice": 0, "need_new_code": 1
    })
}

pub async fn call(client: &Client, cred: &QqCred, module: &str, method: &str, param: Value) -> Result<Value, String> {
    let payload = json!({"comm": comm(cred), "req_0": {"module": module, "method": method, "param": param}});
    let builder = client.post("https://u.y.qq.com/cgi-bin/musicu.fcg").headers(cookies(cred)).json(&payload);
    let resp = crate::netease::send_retry(builder, "QQ 请求失败").await?;
    let data: Value = resp.json().await.map_err(|e| format!("解析 QQ 响应失败: {e}"))?;
    if data["code"].as_i64().unwrap_or(0) != 0 { return Err(format!("QQ 接口异常: {}", data["msg"].as_str().unwrap_or("未知错误"))); }
    let req = &data["req_0"];
    let code = req["code"].as_i64().unwrap_or(0);
    if code != 0 { return Err(format!("QQ 业务错误 {}: {}", code, req["msg"].as_str().unwrap_or(""))); }
    Ok(req["data"].clone())
}

fn join_artists(song: &Value) -> String {
    song["singer"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join("/")).unwrap_or_default()
}

/// Cover URL for a raw `track_info` / search item.
///
/// Regular tracks use the album cover (`T002` from `album.mid`).  Album-less
/// uploads (e.g. instrumental / UGC tracks) leave `album.mid` empty but carry
/// a valid cover id in `vs[1]`, exposed as the `T062` photo set by QQ Music's
/// own song page.  Returning an empty URL only when neither source exists.
pub fn cover_url(song: &Value, size: u32) -> String {
    let album_mid = song["album"]["mid"].as_str().unwrap_or("").trim();
    if !album_mid.is_empty() {
        return format!("https://y.qq.com/music/photo_new/T002R{size}x{size}M000{album_mid}.jpg");
    }
    if let Some(id) = song["vs"].as_array().and_then(|a| a.get(1)).and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_alphanumeric()))
    {
        return format!("https://y.qq.com/music/photo_new/T062R{size}x{size}M000{id}.jpg");
    }
    String::new()
}

pub fn normalize(song: &Value) -> Value {
    let mid = song["mid"].as_str().unwrap_or("").to_string();
    let album = &song["album"];
    let album_mid = album["mid"].as_str().unwrap_or("");
    let media_mid = song["file"]["media_mid"].as_str().filter(|s| !s.is_empty()).unwrap_or(&mid);
    let pic = cover_url(song, 300);
    let pay = &song["pay"];
    let pay_play = pay["pay_play"].as_i64().unwrap_or(0);
    let pay_month = pay["pay_month"].as_i64().unwrap_or(0);
    let price_track = pay["price_track"].as_i64().unwrap_or(0);
    // QQ Music marks members-only tracks with a non-zero pay_play / pay_month flag.
    let vip = pay_play == 1 || pay_play == 3 || pay_month == 1 || (pay_play == 0 && price_track > 0);
    let mut out = json!({
        "id": song["id"].as_i64().unwrap_or(0),
        "mid": mid,
        "media_mid": media_mid,
        "name": song["name"].as_str().or_else(|| song["title"].as_str()).unwrap_or("未知歌曲"),
        "artist": join_artists(song),
        "album": album["name"].as_str().unwrap_or(""),
        "album_mid": album_mid,
        "pic": pic,
        "duration": song["interval"].as_i64().unwrap_or(0),
        "source": "qq",
        "vip": vip
    });
    #[cfg(debug_assertions)]
    {
        out["_pay"] = song["pay"].clone();
        out["_action"] = song["action"].clone();
        out["_price"] = song["price"].clone();
        out["_fee"] = song["fee"].clone();
    }
    out
}

pub async fn vip(client: &Client, cred: &QqCred) -> Result<Value, String> {
    let d = call(client, cred, "VipLogin.VipLoginInter", "vip_login_base", json!({})).await?;
    let id = &d["identity"];
    Ok(json!({
        "svip": d["svip"], "level": id["level"], "overdate": id["overdate"],
        "huge_vip": id["HugeVip"], "vip": id["vip"], "year": id["yearflag"], "weixin": id["weixinflag"]
    }))
}

pub async fn user_info(client: &Client, cred: &QqCred) -> Result<Value, String> {
    let d = call(client, cred, "music.UserInfo.userInfoServer", "GetLoginUserInfo", json!({})).await?;
    let info = &d["info"];
    Ok(json!({"nickname": info["nick"].as_str().unwrap_or(""), "avatar": info["logo"].as_str().unwrap_or("")}))
}

pub async fn search(client: &Client, cred: &QqCred, keyword: &str, limit: usize) -> Result<Vec<Value>, String> {
    let sid: u64 = rand::thread_rng().gen_range(100000000000u64..999999999999u64);
    let d = call(client, cred, "music.search.SearchCgiService", "DoSearchForQQMusicMobile", json!({
        "searchid": sid.to_string(), "query": keyword, "search_type": 0, "num_per_page": limit, "page_num": 1, "highlight": true, "grp": true
    })).await?;
    let list = d["body"]["item_song"].as_array().cloned().unwrap_or_default();
    Ok(list.iter().map(normalize).collect())
}

fn pick_str<'a>(v: &'a Value, keys: &[&str]) -> &'a str {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(|x| x.as_str()) {
            if !s.trim().is_empty() { return s; }
        }
    }
    ""
}

fn pick_i64(v: &Value, keys: &[&str]) -> i64 {
    for k in keys {
        if let Some(n) = v.get(*k).and_then(|x| x.as_i64()) {
            return n;
        }
        if let Some(n) = v.get(*k).and_then(|x| x.as_str()).and_then(|s| s.trim().parse::<i64>().ok()) {
            return n;
        }
    }
    0
}

fn year_from_date(s: &str) -> i64 {
    let t = s.trim();
    if t.len() >= 4 {
        if let Ok(y) = t[..4].parse::<i64>() { return y; }
    }
    if let Ok(ms) = t.parse::<i64>() {
        if ms > 100_000_000_000 { return chrono::DateTime::from_timestamp(ms / 1000, 0).map(|d| chrono::Datelike::year(&d) as i64).unwrap_or(0); }
    }
    0
}

fn mobile_search_list<'a>(d: &'a Value, keys: &[&str]) -> Vec<&'a Value> {
    let body = &d["body"];
    for k in keys {
        if let Some(arr) = body.get(*k).and_then(|v| v.as_array()) {
            if !arr.is_empty() { return arr.iter().collect(); }
        }
        if let Some(arr) = body.get(*k).and_then(|v| v.get("list")).and_then(|v| v.as_array()) {
            if !arr.is_empty() { return arr.iter().collect(); }
        }
    }
    Vec::new()
}

/// Album search using the mobile search endpoint (`search_type=2`).
pub async fn search_albums(client: &Client, cred: &QqCred, keyword: &str, limit: usize) -> Result<Vec<Value>, String> {
    let sid: u64 = rand::thread_rng().gen_range(100000000000u64..999999999999u64);
    let d = call(client, cred, "music.search.SearchCgiService", "DoSearchForQQMusicMobile", json!({
        "searchid": sid.to_string(), "query": keyword, "search_type": 2, "num_per_page": limit, "page_num": 1, "highlight": true, "grp": true
    })).await?;
    let items = mobile_search_list(&d, &["item_album", "album", "item_album_list"]);
    Ok(items.into_iter().map(|raw| {
        let src = if raw["basic_info"].is_object() { &raw["basic_info"] } else { raw };
        let mid = pick_str(src, &["albumMid", "albummid", "album_mid", "mid"]).to_string();
        let id = pick_i64(src, &["albumID", "albumid", "album_id", "id", "docid"]);
        let name = pick_str(src, &["albumName", "albumname", "album_name", "name", "title"]).to_string();
        let mut artist = pick_str(src, &["singerName", "singername", "singer_name", "singername_hilight", "singerName_hilight"]).to_string();
        if artist.is_empty() {
            for arr_key in ["singer_list", "singerList", "singer", "singers", "artist_list"] {
                if let Some(arr) = raw.get(arr_key).and_then(|v| v.as_array()) {
                    let names: Vec<&str> = arr.iter().map(|x| {
                        if let Some(s) = x.as_str() { s } else { pick_str(x, &["name", "singerName", "singername", "title"]) }
                    }).filter(|s| !s.is_empty()).collect();
                    if !names.is_empty() { artist = names.join("/"); break; }
                }
            }
        }
        let description = pick_str(raw, &["description", "desc", "subtitle", "subTitle"]);
        // Mobile album cards embed the artist name and date in a highlighted description
        // such as "<em>周杰伦</em>  2026-03-25".
        let desc_plain = description.replace("<em>", "").replace("</em>", "").replace("&nbsp;", " ");
        if artist.is_empty() && !desc_plain.trim().is_empty() {
            artist = desc_plain.split_whitespace().next().unwrap_or("").to_string();
        }
        let mut pic = pick_str(raw, &["albumPic", "album_pic", "pic", "cover", "photo", "albumPicUrl"]).to_string();
        if pic.is_empty() && !mid.is_empty() {
            pic = format!("https://y.qq.com/music/photo_new/T002R300x300M000{mid}.jpg");
        }
        if pic.starts_with("http://") { pic = pic.replacen("http://", "https://", 1); }
        let mut date = pick_str(src, &["publishDate", "publish_date", "time_public", "publicTime", "public_time", "publishTime", "publish_time"]).to_string();
        if date.is_empty() {
            if let Some(pos) = desc_plain.find(|c: char| c.is_ascii_digit()) {
                let tail: String = desc_plain[pos..].chars().take(10).collect();
                if tail.len() >= 4 && tail[..4].chars().all(|c| c.is_ascii_digit()) { date = tail; }
            }
        }
        json!({
            "id": id,
            "mid": mid,
            "name": if name.is_empty() { "未知专辑".to_string() } else { name },
            "artist": artist,
            "pic": pic,
            "year": year_from_date(&date),
            "song_count": pick_i64(src, &["songNum", "songnum", "song_num", "songnum_new", "songCount", "song_count", "totalNum", "total_num", "count", "size", "track_count"]),
            "company": pick_str(src, &["company", "companyName", "company_name"]),
            "source": "qq",
        })
    }).collect())
}

/// Artist search using the mobile search endpoint (`search_type=1`).
pub async fn search_artists(client: &Client, cred: &QqCred, keyword: &str, limit: usize) -> Result<Vec<Value>, String> {
    let sid: u64 = rand::thread_rng().gen_range(100000000000u64..999999999999u64);
    let d = call(client, cred, "music.search.SearchCgiService", "DoSearchForQQMusicMobile", json!({
        "searchid": sid.to_string(), "query": keyword, "search_type": 1, "num_per_page": limit, "page_num": 1, "highlight": true, "grp": true
    })).await?;
    let items = mobile_search_list(&d, &["item_singer", "singer", "item_singer_list"]);
    Ok(items.into_iter().map(|raw| {
        let src = if raw["basic_info"].is_object() { &raw["basic_info"] } else { raw };
        let mid = pick_str(src, &["mid", "singerMID", "singerMid", "singermid", "singer_mid"]).to_string();
        let name = pick_str(src, &["name", "title", "singerName", "singername", "singer_name"]).to_string();
        let mut pic = pick_str(raw, &["pic", "singerPic", "singer_pic", "avatar", "avatarUrl", "headPic", "headpic", "photo"]).to_string();
        if pic.is_empty() {
            if let Some(p) = raw["pic"].get("pic").and_then(|x| x.as_str()) { pic = p.to_string(); }
        }
        if pic.is_empty() && !mid.is_empty() {
            pic = format!("https://y.qq.com/music/photo_new/T001R300x300M000{mid}.jpg");
        }
        if pic.starts_with("http://") { pic = pic.replacen("http://", "https://", 1); }
        let mut alias = pick_str(src, &["alias", "otherName", "other_name", "alia"]).to_string();
        if alias.is_empty() {
            alias = raw["alias"].as_array().or_else(|| raw["alia"].as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" / ")).unwrap_or_default();
        }
        json!({
            "id": pick_i64(src, &["id", "singerID", "singer_id", "singid", "docid"]),
            "mid": mid,
            "name": if name.is_empty() { "未知歌手".to_string() } else { name },
            "alias": alias,
            "pic": pic,
            "song_count": pick_i64(src, &["musicSize", "music_size", "songNum", "songnum", "songnum_new", "song_count"]),
            "album_count": pick_i64(src, &["albumSize", "album_size", "albumNum", "albumnum", "albumnum", "album_count"]),
            "source": "qq",
        })
    }).collect())
}

/// Album detail + all songs (normalized) for batch download.
pub async fn album_detail(client: &Client, cred: &QqCred, album_mid: &str) -> Result<Value, String> {
    let mid = album_mid.trim();
    if mid.is_empty() { return Err("无效的专辑 ID".into()); }
    let songs_res = call(client, cred, "music.musichallAlbum.AlbumSongList", "GetAlbumSongList", json!({
        "albumMid": mid, "begin": 0, "num": 200, "order": 2
    })).await?;
    let songs: Vec<Value> = songs_res["songList"].as_array().map(|arr| {
        arr.iter().filter_map(|x| {
            let info = if x["songInfo"].is_object() { &x["songInfo"] } else { x };
            if info["mid"].as_str().unwrap_or("").is_empty() { None } else { Some(normalize(info)) }
        }).collect()
    }).unwrap_or_default();
    let info = call(client, cred, "music.musichallAlbum.AlbumInfoServer", "GetAlbumDetail", json!({ "albumMid": mid }))
        .await.unwrap_or(Value::Null);
    let basic = &info["basicInfo"];
    let mut name = basic["albumName"].as_str().map(|s| s.to_string()).unwrap_or_default();
    if name.is_empty() { name = songs.first().and_then(|s| s["album"].as_str()).unwrap_or("未知专辑").to_string(); }
    let artist = info["singer"]["singerList"].as_array()
        .map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join("/"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| songs.first().and_then(|s| s["artist"].as_str()).unwrap_or("").to_string());
    let date = basic["publishDate"].as_str().unwrap_or("");
    Ok(json!({
        "id": pick_i64(basic, &["albumID", "albumId"]),
        "mid": mid,
        "name": name,
        "artist": artist,
        "pic": format!("https://y.qq.com/music/photo_new/T002R300x300M000{mid}.jpg"),
        "year": year_from_date(date),
        "company": info["company"]["name"].as_str().unwrap_or(""),
        "description": basic["desc"].as_str().unwrap_or(""),
        "songs": songs,
        "song_count": songs.len(),
        "source": "qq",
    }))
}

/// Artist hot songs (normalized) for batch download.
pub async fn artist_detail(client: &Client, cred: &QqCred, artist_mid: &str) -> Result<Value, String> {
    let mid = artist_mid.trim();
    if mid.is_empty() { return Err("无效的歌手 ID".into()); }
    let d = call(client, cred, "musichall.song_list_server", "GetSingerSongList", json!({
        "singerMid": mid, "order": 1, "begin": 0, "number": 100, "num": 100
    })).await?;
    let songs: Vec<Value> = d["songList"].as_array().map(|arr| {
        arr.iter().filter_map(|x| {
            let info = if x["songInfo"].is_object() { &x["songInfo"] } else { x };
            if info["mid"].as_str().unwrap_or("").is_empty() { None } else { Some(normalize(info)) }
        }).collect()
    }).unwrap_or_default();
    Ok(json!({
        "mid": mid,
        "songs": songs,
        "song_count": songs.len(),
        "source": "qq",
    }))
}

pub async fn liked(client: &Client, cred: &QqCred) -> Result<Vec<Value>, String> {
    let d = call(client, cred, "music.srfDissInfo.DissInfo", "CgiGetDiss", json!({
        "disstid": 0, "dirid": 201, "tag": true, "song_begin": 0, "song_num": 500, "userinfo": true, "orderlist": true
    })).await?;
    let list = d["songlist"].as_array().cloned().unwrap_or_default();
    Ok(list.iter().map(normalize).collect())
}

/// Android client context used by QQ Music for writing to the system
/// "我喜欢" directory (dirId 201).  The web/PC context is read-only for 201
/// and returns business error 80105, so red-heart writes use ct=11 with the
/// current musicid / musickey / login type and an Android cookie header.
/// Each write is sent exactly once (never auto-retried).
async fn android_write_call(client: &Client, cred: &QqCred, module: &str, method: &str, param: Value) -> Result<Value, String> {
    const ANDROID_VERSION: i64 = 14090008;
    let comm = json!({
        "ct": 11,
        "cv": ANDROID_VERSION,
        "v": ANDROID_VERSION,
        "chid": "10003505",
        "tmeAppID": "qqmusic",
        "tmeLoginType": cred.login_type.to_string(),
        "qq": cred.str_musicid,
        "authst": cred.musickey,
        "format": "json",
    });
    let payload = json!({"comm": comm, "req_0": {"module": module, "method": method, "param": param}});
    let mut cookie = format!(
        "uin={0}; qqmusic_uin={0}; qqmusic_key={1}; qm_keyst={1}; tmeLoginType={2}",
        cred.str_musicid, cred.musickey, cred.login_type
    );
    if cred.login_type == 1 {
        cookie.push_str(&format!("; wxuin={}", cred.str_musicid));
    }
    let ua = format!("QQMusic {ANDROID_VERSION}(android 10)");
    let resp = client
        .post("https://u.y.qq.com/cgi-bin/musicu.fcg")
        .header(USER_AGENT, ua)
        .header(COOKIE, cookie)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("QQ 收藏请求失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("QQ 收藏请求失败: HTTP {}", resp.status()));
    }
    let data: Value = resp.json().await.map_err(|e| format!("解析 QQ 收藏响应失败: {e}"))?;
    let outer = data["code"].as_i64().ok_or_else(|| "QQ 接口响应缺少 code".to_string())?;
    if outer != 0 {
        return Err(format!("QQ 接口异常: {} (code {outer})", data["msg"].as_str().unwrap_or("未知错误")));
    }
    let req = &data["req_0"];
    let code = req["code"].as_i64().ok_or_else(|| "QQ 收藏响应缺少业务 code".to_string())?;
    if code != 0 {
        return Err(format!("QQ 收藏业务错误 {code}: {}", req["msg"].as_str().unwrap_or("")));
    }
    Ok(req["data"].clone())
}

/// Add or remove a song from the QQ Music "我喜欢" playlist (directory 201).
/// The write API works with numeric song IDs; resolve the ID from the song
/// mid when callers only have a mid (for example search results).
pub async fn set_like(client: &Client, cred: &QqCred, song_id: i64, mid: &str, like: bool) -> Result<(), String> {
    let mut sid = song_id;
    if sid <= 0 {
        if mid.trim().is_empty() {
            return Err("缺少歌曲 ID / mid，无法收藏".into());
        }
        let d = detail(client, cred, mid).await?;
        sid = d["id"].as_i64().unwrap_or(0);
    }
    if sid <= 0 {
        return Err("无效的 QQ 音乐歌曲 ID".into());
    }
    // Look up the account's "我喜欢" playlist (dirId 201); its tid and name
    // vary per account and are required by the write API.
    let pls = playlists(client, cred).await?;
    let liked_pl = pls.iter().find(|p| p["dir_id"].as_i64() == Some(201))
        .ok_or_else(|| "未找到 QQ 音乐「我喜欢」歌单".to_string())?;
    let tid = liked_pl["id"].as_i64().filter(|v| *v > 0)
        .ok_or_else(|| "QQ 音乐「我喜欢」歌单缺少 tid".to_string())?;
    let dir_name = liked_pl["name"].as_str().filter(|s| !s.is_empty()).unwrap_or("我喜欢").to_string();
    let method = if like { "AddSonglist" } else { "DelSonglist" };
    let data = android_write_call(client, cred, "music.musicasset.PlaylistDetailWrite", method, json!({
        "dirId": 201,
        "bFmtUtf8": true,
        "dirName": dir_name,
        "tid": tid,
        "v_songInfo": [{"songId": sid, "songType": 0}],
    })).await?;
    match data["retCode"].as_i64() {
        Some(0) => Ok(()),
        Some(rc) => Err(format!("QQ 音乐收藏操作失败: retCode {rc}")),
        None => Err("QQ 音乐收藏操作失败: 响应缺少 retCode".into()),
    }
}

pub async fn playlists(client: &Client, cred: &QqCred) -> Result<Vec<Value>, String> {
    let d = call(client, cred, "music.musicasset.PlaylistBaseRead", "GetPlaylistByUin", json!({"uin": cred.str_musicid})).await?;
    let list = d["v_playlist"].as_array().cloned().unwrap_or_default();
    Ok(list.iter().map(|p| json!({
        "id": p["tid"], "dir_id": p["dirId"], "name": p["dirName"], "cover": p["bigpicUrl"].as_str().or(p["picUrl"].as_str()).unwrap_or(""),
        "creator": "QQ 音乐", "count": p["songNum"], "subscribed": false, "source": "qq"
    })).collect())
}

/// Full QQ Music playlist detail (name / cover / creator / description + songs).
pub async fn playlist_detail(client: &Client, cred: &QqCred, tid: i64) -> Result<Value, String> {
    let d = call(client, cred, "music.srfDissInfo.DissInfo", "CgiGetDiss", json!({
        "disstid": tid, "dirid": 0, "tag": true, "song_begin": 0, "song_num": 1000, "userinfo": true, "orderlist": true
    })).await?;
    let list = d["songlist"].as_array().cloned().unwrap_or_default();
    let songs: Vec<Value> = list.iter().map(normalize).collect();
    let di = &d["dirinfo"];
    let text = |v: &Value| v.as_str().unwrap_or("").trim().to_string();
    let mut name = text(&di["title"]);
    if name.is_empty() { name = text(&di["dissname"]); }
    if name.is_empty() { name = text(&d["dissname"]); }
    if name.is_empty() { name = "歌单".into(); }
    let mut creator = text(&di["creator"]["nick"]);
    if creator.is_empty() { creator = text(&di["creator"]["name"]); }
    if creator.is_empty() { creator = text(&di["nick"]); }
    if creator.is_empty() { creator = text(&d["nickname"]); }
    let mut pic = text(&di["picurl"]);
    if pic.is_empty() { pic = text(&di["logo"]); }
    if pic.is_empty() { pic = text(&d["picurl"]); }
    if pic.is_empty() {
        pic = songs.first().and_then(|s| s["pic"].as_str()).unwrap_or("").to_string();
    }
    let mut description = text(&di["desc"]);
    if description.is_empty() { description = text(&d["desc"]); }
    let mut song_count = di["songnum"].as_u64().unwrap_or(0) as usize;
    if songs.len() > song_count { song_count = songs.len(); }
    Ok(json!({
        "kind": "playlist",
        "id": tid,
        "name": name,
        "creator": creator,
        "artist": creator,
        "pic": pic,
        "description": description,
        "song_count": song_count,
        "songs": songs,
        "source": "qq",
    }))
}

pub async fn playlist_tracks(client: &Client, cred: &QqCred, tid: i64) -> Result<Vec<Value>, String> {
    let detail = playlist_detail(client, cred, tid).await?;
    Ok(detail["songs"].as_array().cloned().unwrap_or_default())
}

fn find_daily_playlist(feed: &Value) -> Option<(String, String)> {
    let shelves = feed["v_shelf"].as_array()?;
    for shelf in shelves {
        let niches = match shelf["v_niche"].as_array() {
            Some(n) => n,
            None => continue,
        };
        for niche in niches {
            let cards = match niche["v_card"].as_array() {
                Some(c) => c,
                None => continue,
            };
            for card in cards {
                let subtype = card["subtype"].as_i64().unwrap_or(0);
                let title = card["title"].as_str().unwrap_or("");
                let is_daily = subtype == 510 || title.contains("每日30首") || title.contains("每日 30 首");
                if !is_daily { continue; }
                let id = card["id"].as_str().map(|s| s.to_string())
                    .or_else(|| card["id"].as_i64().map(|n| n.to_string()))
                    .unwrap_or_default();
                if !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()) {
                    return Some((id, if title.is_empty() { "每日30首".into() } else { title.into() }));
                }
            }
        }
    }
    None
}

/// QQ Music daily recommendations ("每日30首").
/// The home recommendation feed exposes a daily playlist card (subtype 510);
/// resolve its playlist id and then read the playlist detail.
pub async fn daily_songs(client: &Client, cred: &QqCred) -> Result<Value, String> {
    let feed = call(client, cred, "music.recommend.RecommendFeed", "get_recommend_feed", json!({
        "direction": 0, "page": 1, "v_cache": [], "v_uniq": [], "s_num": 0
    })).await?;
    let (id, title) = find_daily_playlist(&feed)
        .ok_or_else(|| "未找到 QQ 音乐每日推荐歌单，请稍后重试".to_string())?;
    let tid: i64 = id.parse().map_err(|_| "每日推荐歌单 ID 无效".to_string())?;
    let songs = playlist_tracks(client, cred, tid).await?;
    if songs.is_empty() {
        return Err("QQ 音乐每日推荐暂无可播放歌曲".into());
    }
    Ok(json!({"title": title, "playlist_id": tid, "songs": songs}))
}

pub async fn detail(client: &Client, cred: &QqCred, mid: &str) -> Result<Value, String> {
    let d = call(client, cred, "music.pf_song_detail_svr", "get_song_detail_yqq", json!({"song_mid": mid})).await?;
    let t = &d["track_info"];
    if t.is_null() { return Err("QQ 歌曲不存在".into()); }
    Ok(t.clone())
}

pub fn quality_ext(code: &str) -> &'static str {
    match code {
        "AI00" | "Q000" | "Q001" | "F000" => "flac",
        "O801" | "O800" | "O600" | "O400" | "Q003" => "ogg",
        "M800" | "M500" => "mp3",
        "C600" | "C400" | "C200" => "m4a",
        "DT03" | "D004" => "mp4",
        "TL01" => "nac",
        _ => "mp3",
    }
}

pub fn quality_label(code: &str) -> &'static str {
    match code {
        "AI00" => "臻品母带",
        "Q000" => "臻品音质",
        "Q001" => "臻品全景声 5.1",
        "Q003" => "臻品全景声 7.1",
        "D004" => "杜比全景声",
        "DT03" => "DTS:X",
        "TL01" => "腾讯自研 AICodec",
        "F000" => "SQ 无损",
        "O801" => "OGG 640",
        "O800" => "OGG 320",
        "O600" => "OGG 192",
        "O400" => "OGG 96",
        "M800" => "MP3 320",
        "M500" => "MP3 128",
        "C600" => "AAC 192",
        "C400" => "AAC 96",
        "C200" => "AAC 48",
        _ => "未知音质",
    }
}

/// Full quality ladder, highest first.  The setting is a maximum: if the
/// requested quality has no source for a song we walk down this list.
const QQ_QUALITY_LADDER: &[&str] = &[
    "AI00", "Q000", "Q001", "Q003", "DT03", "F000",
    "O801", "O800", "O600", "O400", "M800", "M500", "C600", "C400", "C200",
];

/// Codecs that WebView2/Chromium can normally decode directly.  Playback
/// skips exotic containers (DTS:X/Dolby mp4, .nac) and falls back through
/// this list when the preferred quality has no source.
const QQ_PLAYABLE_LADDER: &[&str] = &[
    "AI00", "Q000", "Q001", "F000", "O801", "O800", "O600", "O400",
    "M800", "M500", "C600", "C400", "C200",
];

fn qq_quality_chain(requested: &str, playable_only: bool) -> Vec<&'static str> {
    let requested = if requested == "default" || requested.trim().is_empty() { "AI00" } else { requested };
    let mut chain: Vec<&'static str> = Vec::new();
    if playable_only {
        if let Some(code) = QQ_QUALITY_LADDER.iter().find(|c| **c == requested) {
            chain.push(code);
        }
        for c in QQ_PLAYABLE_LADDER {
            if !chain.contains(c) {
                chain.push(c);
            }
        }
        return chain;
    }
    if let Some(pos) = QQ_QUALITY_LADDER.iter().position(|q| *q == requested) {
        chain.extend_from_slice(&QQ_QUALITY_LADDER[pos..]);
    } else if let Some(pos) = QQ_QUALITY_LADDER.iter().position(|q| *q == "F000") {
        chain.extend_from_slice(&QQ_QUALITY_LADDER[pos..]);
    }
    chain
}

fn qrc_unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&#39;", "'")
        .replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">")
        .replace("&#10;", "\n").replace("&#13;", "")
}

/// Extract the `LyricContent` attribute from a QRC XML document.  Some tracks
/// (instrumental placeholders / older plain LRC) decrypt to plain `[mm:ss]`
/// lyrics instead of QRC XML, in which case `None` is returned.
fn qrc_extract_content(text: &str) -> Option<String> {
    let re = regex::Regex::new(r#"(?s)LyricContent="(.*?)"\s*/>"#).unwrap();
    re.captures(text).map(|c| qrc_unescape(&c[1]))
}

fn plain_lrc(text: &str) -> Option<String> {
    let plain = text.trim();
    if plain.is_empty() { return None; }
    if plain.lines().any(|l| l.trim_start().starts_with('[')) { Some(plain.to_string()) } else { None }
}

fn qrc_xml_to_lrc(xml: &str) -> String {
    let content = match qrc_extract_content(xml) {
        Some(c) => c,
        None => return plain_lrc(xml).unwrap_or_default(),
    };
    let re_line = regex::Regex::new(r"^\[(\d+),(\d+)\](.*)$").unwrap();
    let re_time = regex::Regex::new(r"\(\d+,\d+\)").unwrap();
    let mut out = Vec::new();
    for line in content.lines() {
        if line.starts_with('[') && !re_line.is_match(line) {
            out.push(line.to_string());
            continue;
        }
        if let Some(c) = re_line.captures(line) {
            let start: u64 = c[1].parse().unwrap_or(0);
            let text = re_time.replace_all(&c[3], "");
            let m = start / 60000;
            let s = (start % 60000) as f64 / 1000.0;
            out.push(format!("[{:02}:{:05.2}]{}", m, s, text));
        } else {
            out.push(line.to_string());
        }
    }
    out.join("\n")
}

fn qrc_xml_to_rich_text(xml: &str) -> String {
    match qrc_extract_content(xml) {
        Some(c) => c,
        None => plain_lrc(xml).unwrap_or_default(),
    }
}

fn decode_plain_lyric(s: &str) -> String {
    let t = s.trim();
    if t.is_empty() { return String::new(); }
    match base64::engine::general_purpose::STANDARD.decode(t) {
        Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        Err(_) => t.to_string(),
    }
}

/// Plain (unencrypted base64) lyric fallback.  Used when `crypt=1` returns
/// content that is neither QRC XML nor plain LRC, so legacy/instrumental
/// tracks still surface their lyric/placeholder instead of appearing empty.
async fn lyric_plain(client: &Client, cred: &QqCred, mid: &str) -> Result<(String, String), String> {
    let d = call(client, cred, "music.musichallSong.PlayLyricInfo", "GetPlayLyricInfo", json!({
        "songMID": mid, "crypt": 0, "lrc_t": 0, "qrc": 0, "qrc_t": 0, "roma": 0, "roma_t": 0,
        "trans": 1, "trans_t": 0, "type": 1, "userIP": "127.0.0.1", "ct": 11, "cv": 14090008
    })).await?;
    Ok((
        decode_plain_lyric(d["lyric"].as_str().unwrap_or("")),
        decode_plain_lyric(d["trans"].as_str().unwrap_or("")),
    ))
}

fn decode_rich_part(raw: &str) -> String {
    if raw.is_empty() { return String::new(); }
    match crate::qrc::qrc_decrypt(raw) {
        Ok(xml) => qrc_xml_to_rich_text(&xml),
        Err(_) => qrc_xml_to_rich_text(raw),
    }
}

pub async fn lyric_rich(client: &Client, cred: &QqCred, mid: &str) -> Result<Value, String> {
    let d = call(client, cred, "music.musichallSong.PlayLyricInfo", "GetPlayLyricInfo", json!({
        "songMID": mid, "crypt": 1, "lrc_t": 0, "qrc": 1, "qrc_t": 0, "roma": 0, "roma_t": 0,
        "trans": 1, "trans_t": 0, "type": 1, "userIP": "127.0.0.1", "ct": 11, "cv": 14090008
    })).await?;
    let raw = d["lyric"].as_str().unwrap_or("");
    let raw_t = d["trans"].as_str().unwrap_or("");
    let mut orig = decode_rich_part(raw);
    let mut trans = decode_rich_part(raw_t);
    if orig.trim().is_empty() {
        if let Ok((o, t)) = lyric_plain(client, cred, mid).await {
            if !o.trim().is_empty() { orig = o; }
            if trans.trim().is_empty() && !t.trim().is_empty() { trans = t; }
        }
    }
    if orig.trim().is_empty() && !raw.is_empty() {
        orig = qrc_xml_to_rich_text(raw);
    }
    Ok(crate::lyrics::parse_rich(&orig, &trans))
}

pub async fn lyric(client: &Client, cred: &QqCred, mid: &str) -> Result<(String, String), String> {
    let d = call(client, cred, "music.musichallSong.PlayLyricInfo", "GetPlayLyricInfo", json!({
        "songMID": mid, "crypt": 1, "lrc_t": 0, "qrc": 1, "qrc_t": 0, "roma": 0, "roma_t": 0,
        "trans": 1, "trans_t": 0, "type": 1, "userIP": "127.0.0.1", "ct": 11, "cv": 14090008
    })).await?;
    let raw = d["lyric"].as_str().unwrap_or("");
    let raw_t = d["trans"].as_str().unwrap_or("");
    let decode_part = |text: &str| -> String {
        if text.is_empty() { return String::new(); }
        match crate::qrc::qrc_decrypt(text) {
            Ok(xml) => qrc_xml_to_lrc(&xml),
            Err(_) => qrc_xml_to_lrc(text),
        }
    };
    let mut orig = decode_part(raw);
    let mut trans = decode_part(raw_t);
    if orig.trim().is_empty() {
        if let Ok((o, t)) = lyric_plain(client, cred, mid).await {
            if !o.trim().is_empty() { orig = o; }
            if trans.trim().is_empty() && !t.trim().is_empty() { trans = t; }
        }
    }
    Ok((orig, trans))
}

async fn song_url_one(client: &Client, cred: &QqCred, mid: &str, media_mid: &str, quality: &str) -> Result<String, String> {
    let ext = quality_ext(quality);
    // QQ Music names a concrete media file as "<quality><media_mid>.<ext>" (a
    // single media mid).  The old "<mid><mid>" form resolved to non-existent
    // files and broke playback/download with 403/404 from the CDN.
    let file_mid = if media_mid.is_empty() { mid } else { media_mid };
    let filename = format!("{quality}{file_mid}.{ext}");
    let guid = rand_hex(32);
    // Use the classic PC vkey endpoint with platform "20" and playback context
    // ctx=1.  Without ctx=1 QQ now answers result 104003 ("no permission")
    // for every quality even on an entitled account, which is why playback
    // used to fail while the official mobile app could still play the song.
    let d = call(client, cred, "vkey.GetVkeyServer", "CgiGetVkey", json!({
        "guid": guid, "songmid": [mid], "songtype": [0], "filename": [filename],
        "uin": cred.str_musicid, "loginflag": 1, "platform": "20", "ctx": 1
    })).await?;
    let info = d["midurlinfo"].as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null);
    let purl = info["purl"].as_str().unwrap_or("");
    if purl.is_empty() {
        let result = info["result"].as_i64().unwrap_or(0);
        let msg = match result {
            104003 => "无权限 / 需要 VIP",
            104004 => "VKey 获取失败",
            104005 => "该音质文件不存在",
            104009 => "播放票据无效",
            104013 => "播放设备受限",
            _ => "无可用直链",
        };
        return Err(msg.to_string());
    }
    if purl.starts_with("http://") || purl.starts_with("https://") { return Ok(purl.to_string()); }
    let sip = d["sip"].as_array().and_then(|a| a.first()).and_then(|x| x.as_str());
    Ok(match sip {
        Some(base) => format!("{}/{}", base.trim_end_matches('/'), purl.trim_start_matches('/')),
        None => format!("https://isure.stream.qqmusic.qq.com/{}", purl.trim_start_matches('/')),
    })
}

fn url_entry(url: String, code: &str, requested: &str) -> Value {
    json!({
        "url": url,
        "quality": code,
        "ext": quality_ext(code),
        "requested": requested,
        "degraded": code != requested,
    })
}

/// Lightweight CDN check used before starting a download: confirm the resolved
/// link really serves audio (not a 403/404 page or JSON error) and supports
/// range requests.  Only the first 1 KB is read and the stream is dropped.
async fn media_url_ok(client: &Client, url: &str) -> Result<(), String> {
    let builder = client.get(url)
        .header(USER_AGENT, "Mozilla/5.0")
        .header(REFERER, "https://y.qq.com/")
        .header("Accept", "audio/*,*/*;q=0.8")
        .header("Range", "bytes=0-1023")
        .timeout(std::time::Duration::from_secs(15));
    let resp = builder.send().await.map_err(|e| format!("CDN 校验失败: {e}"))?;
    let status = resp.status();
    if !(status.is_success() || status == reqwest::StatusCode::PARTIAL_CONTENT) {
        return Err(format!("CDN 返回 HTTP {status}"));
    }
    if let Some(ct) = resp.headers().get("content-type").and_then(|v| v.to_str().ok()) {
        let ct_l = ct.to_ascii_lowercase();
        if ct_l.starts_with("text/") || ct_l.contains("json") || ct_l.contains("html") {
            return Err(format!("CDN 返回非音频内容（{ct}）"));
        }
    }
    let mut stream = resp.bytes_stream();
    let first = match stream.next().await {
        Some(Ok(b)) if !b.is_empty() => b,
        Some(Err(e)) => return Err(format!("CDN 读取失败: {e}")),
        _ => return Err("CDN 返回空内容".into()),
    };
    let head = &first[..first.len().min(96)];
    let text = String::from_utf8_lossy(head);
    let lower = text.to_ascii_lowercase();
    let trimmed = lower.trim_start();
    if (trimmed.starts_with('{') && trimmed.contains("error"))
        || trimmed.starts_with("<html") || trimmed.starts_with("<!doctype")
    {
        return Err("CDN 返回错误页面而非音频".into());
    }
    Ok(())
}

/// Resolve a QQ Music URL trying the requested quality first and automatically
/// stepping down the quality ladder until a source is available.
pub async fn song_url_info(
    client: &Client,
    cred: &QqCred,
    mid: &str,
    media_mid: &str,
    requested: &str,
    playable_only: bool,
) -> Result<Value, String> {
    let chain = qq_quality_chain(requested, playable_only);
    let mut last_err = String::new();
    for code in chain {
        match song_url_one(client, cred, mid, media_mid, code).await {
            Ok(url) => return Ok(url_entry(url, code, requested)),
            Err(e) => last_err = e,
        }
    }
    Err(if last_err.is_empty() { "当前歌曲暂无可用音质".into() } else { format!("当前歌曲暂无可用音质（{last_err}）") })
}

/// Same quality ladder as [`song_url_info`], but verifies the CDN link before
/// returning it so downloads never start from a dead/unauthorized URL.  If a
/// quality's link fails the CDN check, the next lower quality is tried.
pub async fn song_url_info_verified(
    client: &Client,
    cred: &QqCred,
    mid: &str,
    media_mid: &str,
    requested: &str,
    playable_only: bool,
) -> Result<Value, String> {
    let chain = qq_quality_chain(requested, playable_only);
    let mut last_err = String::new();
    for code in chain {
        match song_url_one(client, cred, mid, media_mid, code).await {
            Ok(url) => match media_url_ok(client, &url).await {
                Ok(()) => return Ok(url_entry(url, code, requested)),
                Err(e) => last_err = format!("{code} 链接不可用（{e}）"),
            },
            Err(e) => last_err = e,
        }
    }
    Err(if last_err.is_empty() { "当前歌曲暂无可用音质".into() } else { format!("当前歌曲暂无可用音质（{last_err}）") })
}

/// File size advertised by the song detail for a given quality code, when QQ
/// provides one.  Used to verify downloaded bytes are complete.
pub fn expected_size(raw: &Value, quality: &str) -> Option<u64> {
    let f = &raw["file"];
    let v = match quality {
        "AI00" => f["size_new"][0].as_u64(),
        "Q000" => f["size_new"][1].as_u64(),
        "Q001" => f["size_new"][2].as_u64(),
        "O800" => f["size_new"][3].as_u64(),
        "O801" => f["size_new"][5].as_u64(),
        "Q003" => f["size_new"][6].as_u64(),
        "DT03" => f["size_new"][9].as_u64(),
        "F000" => f["size_flac"].as_u64(),
        "O600" => f["size_192ogg"].as_u64(),
        "O400" => f["size_96ogg"].as_u64(),
        "M800" => f["size_320mp3"].as_u64(),
        "M500" => f["size_128mp3"].as_u64(),
        "C600" => f["size_192aac"].as_u64(),
        "C400" => f["size_96aac"].as_u64(),
        "C200" => f["size_48aac"].as_u64(),
        _ => None,
    };
    v.filter(|n| *n > 0)
}

pub async fn song_url(client: &Client, cred: &QqCred, mid: &str, quality: &str) -> Result<String, String> {
    let info = song_url_info(client, cred, mid, mid, quality, false).await?;
    info["url"].as_str().map(|s| s.to_string()).ok_or_else(|| "无可用直链".to_string())
}

// ==================== QQ Music login ====================

async fn raw_call(client: &Client, comm: Value, module: &str, method: &str, param: Value) -> Result<Value, String> {
    let payload = json!({"comm": comm, "req_0": {"module": module, "method": method, "param": param}});
    let builder = client.post("https://u.y.qq.com/cgi-bin/musicu.fcg").header(USER_AGENT, UA).header(REFERER, "https://y.qq.com/").json(&payload);
    let resp = crate::netease::send_retry(builder, "QQ 登录请求失败").await?;
    let data: Value = resp.json().await.map_err(|e| e.to_string())?;
    if data["code"].as_i64().unwrap_or(0) != 0 { return Err(format!("QQ 接口异常: {}", data["msg"].as_str().unwrap_or("未知错误"))); }
    let req = &data["req_0"];
    let code = req["code"].as_i64().unwrap_or(0);
    if code != 0 { return Err(format!("QQ 登录失败 {}: {}", code, req["msg"].as_str().unwrap_or(""))) ; }
    Ok(req["data"].clone())
}

fn login_cred(data: &Value) -> Result<QqCred, String> {
    let text = serde_json::to_string(data).map_err(|e| e.to_string())?;
    QqCred::from_json(&text)
}

fn cookie_of(jar: &Jar, url: &str, name: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let header = jar.cookies(&u)?;
    let s = header.to_str().ok()?;
    for part in s.split(';') {
        let p = part.trim();
        if let Some(v) = p.strip_prefix(&format!("{name}=")) { return Some(v.to_string()); }
    }
    None
}

pub struct QqWxSession { pub client: Client, pub jar: Arc<Jar>, pub uuid: String }

pub async fn wx_start() -> Result<(QqWxSession, Vec<u8>), String> {
    let jar = Arc::new(Jar::default());
    let client = Client::builder().cookie_provider(jar.clone()).timeout(std::time::Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let resp = client.get("https://open.weixin.qq.com/connect/qrconnect").query(&[
        ("appid", "wx48db31d50e334801"),
        ("redirect_uri", "https://y.qq.com/portal/wx_redirect.html?login_type=2&surl=https://y.qq.com/"),
        ("response_type", "code"), ("scope", "snsapi_login"), ("state", "STATE"),
        ("href", "https://y.qq.com/mediastyle/music_v17/src/css/popup_wechat.css#wechat_redirect"),
    ]).header(USER_AGENT, UA).header(REFERER, "https://y.qq.com/").send().await.map_err(|e| format!("打开微信授权失败: {e}"))?;
    let html = resp.text().await.map_err(|e| e.to_string())?;
    let re = regex::Regex::new(r"qrconnect\?uuid=([A-Za-z0-9_-]+)").unwrap();
    let re2 = regex::Regex::new(r"connect/qrcode/([A-Za-z0-9_-]+)").unwrap();
    let uuid = re.captures(&html).or_else(|| re2.captures(&html)).map(|c| c[1].to_string()).ok_or_else(|| "获取微信 uuid 失败".to_string())?;
    let img = client.get(format!("https://open.weixin.qq.com/connect/qrcode/{uuid}")).header(REFERER, "https://open.weixin.qq.com/connect/qrconnect").send().await.map_err(|e| e.to_string())?.bytes().await.map_err(|e| e.to_string())?.to_vec();
    Ok((QqWxSession { client, jar, uuid }, img))
}

pub async fn wx_poll(s: &QqWxSession) -> Result<(i64, String, Option<String>), String> {
    let resp = match s.client.get("https://lp.open.weixin.qq.com/connect/l/qrconnect").query(&[("uuid", s.uuid.as_str())]).header(REFERER, "https://open.weixin.qq.com/connect/qrconnect").timeout(std::time::Duration::from_secs(40)).send().await {
        Ok(r) => r,
        Err(e) if e.is_timeout() => return Ok((801, "等待使用微信扫码".into(), None)),
        Err(e) => return Err(format!("微信扫码请求失败: {e}")),
    };
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let err = regex::Regex::new(r"window\.wx_errcode=(\d+)").unwrap().captures(&text).and_then(|c| c[1].parse::<i64>().ok()).unwrap_or(-1);
    let code = regex::Regex::new(r"window\.wx_code='([^']*)'").unwrap().captures(&text).map(|c| c[1].to_string()).unwrap_or_default();
    match err {
        408 => Ok((801, "等待使用微信扫码".into(), None)),
        404 => Ok((802, "已扫码，请在微信中点击允许登录".into(), None)),
        402 => Ok((800, "微信二维码已过期".into(), None)),
        403 => Ok((403, "已取消微信登录".into(), None)),
        405 => {
            if code.is_empty() { return Err("微信回调缺少 code".into()); }
            let data = raw_call(&s.client, json!({"tmeLoginType": 1}), "music.login.LoginServer", "Login", json!({"code": code, "strAppid": "wx48db31d50e334801"})).await?;
            let cred = login_cred(&data)?;
            Ok((803, "登录成功".into(), Some(cred.raw_json)))
        }
        _ => Ok((-1, "微信扫码状态异常".into(), None)),
    }
}

pub struct QqQrSession { pub client: Client, pub jar: Arc<Jar>, pub qrsig: String }

pub async fn qq_qr_start() -> Result<(QqQrSession, Vec<u8>), String> {
    let jar = Arc::new(Jar::default());
    let client = Client::builder().cookie_provider(jar.clone()).redirect(Policy::none()).timeout(std::time::Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let guid = rand_hex(32);
    let resp = client.get("https://ssl.ptlogin2.qq.com/ptqrshow").query(&[
        ("appid", "716027609"), ("e", "2"), ("l", "M"), ("s", "3"), ("d", "72"), ("v", "4"),
        ("t", &guid), ("daid", "383"), ("pt_3rd_aid", "100497308"),
    ]).header(REFERER, "https://xui.ptlogin2.qq.com/").send().await.map_err(|e| format!("获取 QQ 二维码失败: {e}"))?;
    let qrsig = cookie_of(&jar, "https://ssl.ptlogin2.qq.com/", "qrsig").ok_or_else(|| "未获取到 qrsig".to_string())?;
    let img = resp.bytes().await.map_err(|e| e.to_string())?.to_vec();
    Ok((QqQrSession { client, jar, qrsig }, img))
}

fn qq_ptqrtoken(qrsig: &str) -> i64 {
    let mut e: i64 = 0;
    for c in qrsig.bytes() { e = (e << 5).wrapping_add(e).wrapping_add(c as i64) & 0x7fffffff; }
    e
}

pub async fn qq_qr_poll(s: &QqQrSession) -> Result<(i64, String, Option<String>), String> {
    let action = format!("0-0-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0));
    let resp = s.client.get("https://ssl.ptlogin2.qq.com/ptqrlogin").query(&[
        ("u1", "https://graph.qq.com/oauth2.0/login_jump"), ("ptqrtoken", &qq_ptqrtoken(&s.qrsig).to_string()),
        ("ptredirect", "0"), ("h", "1"), ("t", "1"), ("g", "1"), ("from_ui", "1"), ("ptlang", "2052"),
        ("action", &action), ("js_ver", "20102616"), ("js_type", "1"), ("pt_uistyle", "40"),
        ("aid", "716027609"), ("daid", "383"), ("pt_3rd_aid", "100497308"), ("has_onekey", "1"),
    ]).header(REFERER, "https://xui.ptlogin2.qq.com/").send().await.map_err(|e| format!("QQ 扫码请求失败: {e}"))?;
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let re_status = regex::Regex::new(r"ptuiCB\((.*?)\)").unwrap();
    let re_args = regex::Regex::new(r"'((?:\\.|[^'])*)'").unwrap();
    let cap = re_status.captures(&text).ok_or_else(|| "解析 QQ 扫码状态失败".to_string())?;
    let args: Vec<String> = re_args.captures_iter(&cap[1]).map(|c| c[1].to_string()).collect();
    let code: i64 = args.first().and_then(|s| s.parse().ok()).unwrap_or(-1);
    match code {
        66 => Ok((801, "等待使用手机 QQ 扫码".into(), None)),
        67 => Ok((802, "已扫码，请在手机上确认".into(), None)),
        65 => Ok((403, "已取消登录".into(), None)),
        0 => {
            let url = args.get(2).cloned().unwrap_or_default();
            let sigx = regex::Regex::new(r"ptsigx=([^&]+)").unwrap().captures(&url).map(|c| c[1].to_string()).ok_or_else(|| "缺少 ptsigx".to_string())?;
            let uin = regex::Regex::new(r"[?&]uin=([^&]+)").unwrap().captures(&url).map(|c| c[1].to_string()).ok_or_else(|| "缺少 uin".to_string())?;
            let data = authorize_qq_qr(s, &uin, &sigx).await?;
            let cred = login_cred(&data)?;
            Ok((803, "登录成功".into(), Some(cred.raw_json)))
        }
        other => Ok((-1, format!("QQ 扫码状态异常({other})"), None)),
    }
}

async fn authorize_qq_qr(s: &QqQrSession, uin: &str, sigx: &str) -> Result<Value, String> {
    let _ = s.client.get("https://ssl.ptlogin2.graph.qq.com/check_sig").query(&[
        ("uin", uin), ("pttype", "1"), ("service", "ptqrlogin"), ("nodirect", "0"), ("ptsigx", sigx),
        ("s_url", "https://graph.qq.com/oauth2.0/login_jump"), ("ptlang", "2052"), ("ptredirect", "100"),
        ("aid", "716027609"), ("daid", "383"), ("j_later", "0"), ("low_login_hour", "0"), ("regmaster", "0"),
        ("pt_login_type", "3"), ("pt_aid", "0"), ("pt_aaid", "16"), ("pt_light", "0"), ("pt_3rd_aid", "100497308"),
    ]).header(REFERER, "https://xui.ptlogin2.qq.com/").send().await.map_err(|e| format!("check_sig 请求失败: {e}"))?;
    let pskey = cookie_of(&s.jar, "https://ssl.ptlogin2.graph.qq.com/", "p_skey")
        .or_else(|| cookie_of(&s.jar, "https://graph.qq.com/", "p_skey"))
        .or_else(|| cookie_of(&s.jar, "https://ssl.ptlogin2.graph.qq.com/", "p_skey"))
        .ok_or_else(|| "获取 p_skey 失败".to_string())?;
    let auth_time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0).to_string();
    let ui = format!("{}-{}-{}-{}", rand_hex(8), rand_hex(4), rand_hex(4), rand_hex(12));
    let resp = s.client.post("https://graph.qq.com/oauth2.0/authorize").form(&[
        ("response_type", "code"), ("client_id", "100497308"),
        ("redirect_uri", "https://y.qq.com/portal/wx_redirect.html?login_type=1&surl=https://y.qq.com/"),
        ("scope", "get_user_info,get_app_friends"), ("state", "state"), ("switch", ""),
        ("from_ptlogin", "1"), ("src", "1"), ("update_auth", "1"), ("openapi", "1010_1030"),
        ("g_tk", &hash33(&pskey).to_string()), ("auth_time", &auth_time), ("ui", &ui),
    ]).header(REFERER, "https://xui.ptlogin2.qq.com/").send().await.map_err(|e| format!("authorize 请求失败: {e}"))?;
    let loc = resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let code = regex::Regex::new(r"code=([^&]+)").unwrap().captures(&loc).map(|c| c[1].to_string()).ok_or_else(|| format!("获取 QQ 授权 code 失败 (HTTP {})", resp.status()))?;
    raw_call(&s.client, json!({"tmeLoginType": 2}), "QQConnectLogin.LoginServer", "QQLogin", json!({"code": code})).await
}

pub async fn phone_send(client: &Client, phone: &str, country: &str) -> Result<String, String> {
    let comm = json!({"ct": 11, "cv": 14090008, "v": 14090008, "chid": "10003505", "tmeAppID": "qqmusic", "tmeLoginMethod": 3});
    let d = raw_call(client, comm, "music.login.LoginServer", "SendPhoneAuthCode", json!({"tmeAppid": "qqmusic", "areaCode": country, "phoneNo": phone})).await?;
    let _ = d;
    Ok("验证码已发送".into())
}

pub async fn phone_login(client: &Client, phone: &str, country: &str, code: &str, password: &str) -> Result<String, String> {
    let comm = json!({"ct": 11, "cv": 14090008, "v": 14090008, "chid": "10003505", "tmeAppID": "qqmusic", "tmeLoginMethod": 3, "tmeLoginType": 0});
    let mut param = json!({"loginMode": 1});
    if !code.is_empty() { param["code"] = json!(code); param["phoneNo"] = json!(phone); }
    else if !password.is_empty() { param["password"] = json!(crate::crypto::md5_lower(password)); param["phoneNo"] = json!(phone); param["areaCode"] = json!(country); }
    else { return Err("请输入验证码或密码".into()); }
    let d = raw_call(client, comm, "music.login.LoginServer", "Login", param).await?;
    let cred = login_cred(&d)?;
    Ok(cred.raw_json)
}
