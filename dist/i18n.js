// MusicHub UI localization (Simplified Chinese / English).
// Keys are the Simplified Chinese source strings; English is a redesigned UI copy.
(function () {
  const EN = {
    // Brand / navigation / account area
    '网易云音乐 · QQ 音乐': 'NetEase · QQ Music',
    '发现': 'Discover',
    '搜索下载': 'Search & Download',
    '我的音乐': 'My Music',
    '下载任务': 'Downloads',
    '账号': 'Account',
    '设置': 'Settings',
    '当前账号': 'CURRENT ACCOUNT',
    '未登录': 'Not signed in',
    '扫码登录': 'Sign in with QR',
    '查看账号': 'View account',
    '重要信息使用 Windows DPAPI 加密存储': 'Sensitive data is encrypted with Windows DPAPI',
    'QQ 音乐用户': 'QQ Music user',
    '网易云 VIP': 'NetEase VIP',
    '你好，': 'Hi, ',

    // View headings
    '网易云音乐与 QQ 音乐推荐内容': 'Recommendations from NetEase Cloud Music & QQ Music',
    '搜索歌曲或粘贴歌曲链接，按设置中的音质下载': 'Search songs or paste a link, then download at your chosen quality',
    '我喜欢的音乐与我的歌单': 'Liked songs and playlists',
    '实时显示下载进度': 'Live download progress',
    '网易云音乐与 QQ 音乐账号信息': 'NetEase Cloud Music & QQ Music account details',
    '分平台配置下载音质、元数据、歌词、命名与保存目录': 'Configure quality, metadata, lyrics, naming and folders for each platform',

    // Hero
    '把喜欢的音乐，<br><span class="grad-text">留在自己的设备里。</span>': 'Keep the music you love,<br><span class="grad-text">right on your device.</span>',
    '搜索网易云音乐与 QQ 音乐曲库、解析歌曲链接，按设置中的最高音质自动降级下载，并将封面、歌词与元数据完整写入音频文件。': 'Search NetEase Cloud Music and QQ Music, parse song links, download at the highest quality with automatic fallback, and embed covers, lyrics and metadata into every file.',
    '登录网易云账号': 'Sign in to NetEase',
    '登录 QQ 音乐': 'Sign in to QQ Music',
    '有效期至 {date}': 'Valid until {date}',
    '已登录': 'Signed in',
    '你好，{name}': 'Hi, {name}<span class="grad-text">{name}</span>',
    '今天想听点什么？从每日推荐开始，或者直接搜索想收藏的歌曲。': 'What would you like to hear today? Start with the Daily Mix, or search for a song to save.',
    '搜索歌曲': 'Search Songs',
    'QQ 音乐已登录': 'QQ Music signed in',
    '发现、搜索下载与我的音乐都已支持 QQ 音乐，可在各页面顶部的平台切换中切换平台。': 'Discover, Search & Download and My Music all support QQ Music. Switch platforms with the tabs at the top of each page.',

    // Home
    '每日推荐': 'Daily Recommendations',
    '共 {n} 首 · 每天 6:00 更新': '{n} songs · Updated daily at 6:00',
    '共 {n} 首 · QQ 音乐每日推荐': '{n} songs · QQ Music Daily Mix',
    '刷新': 'Refresh',
    '登录后查看推荐歌曲': 'Sign in to view daily recommendations',
    '登录后查看每日推荐歌曲': 'Sign in to view daily recommendations',
    '登录后为你生成': 'Personalized after you sign in',
    '暂无内容': 'No content yet',
    '暂无每日推荐': 'No daily recommendations yet',
    '请先在「账号」页面登录 QQ 音乐': 'Sign in to QQ Music on the Account page first',
    'QQ 音乐未登录': 'QQ Music not signed in',
    '暂无 QQ 音乐每日推荐': 'No QQ Music recommendations yet',

    // Search
    '搜索歌曲、歌手、专辑…  也可以粘贴歌曲链接 / ID': 'Search songs, artists, albums… or paste a song link / ID',
    '搜索': 'Search',
    '解析链接': 'Parse Link',
    '下载音质、元数据、歌词及保存目录请在「设置」中配置': 'Download quality, metadata, lyrics and folders are configured in Settings',
    '输入关键词或粘贴歌曲链接开始搜索': 'Enter a keyword or paste a song link to start searching',
    '请输入搜索关键词': 'Enter a search keyword',
    '正在搜索…': 'Searching…',
    '搜索中…': 'Searching…',
    '没有找到相关歌曲': 'No matching songs found',
    '找到 {n} 首歌曲': 'Found {n} songs',
    '请粘贴歌曲链接或 ID': 'Paste a song link or ID',
    '正在解析…': 'Parsing link…',
    '解析中…': 'Parsing…',
    '解析成功': 'Link parsed',

    // Library
    '我喜欢的音乐': 'Liked Songs',
    '登录后查看': 'Sign in to view',
    '批量下载': 'Batch Download',
    '手动刷新': 'Refresh',
    '登录后查看收藏的歌曲': 'Sign in to view your liked songs',
    '我的歌单': 'My Playlists',
    '创建与收藏的歌单': 'Created and saved playlists',
    '登录后查看歌单': 'Sign in to view playlists',
    '还没有喜欢的歌曲': 'No liked songs yet',
    '共 {n} 首 · {platform}': '{n} songs · {platform}',
    '共 {n} 个歌单': '{n} playlists',
    '暂无歌单': 'No playlists yet',
    '{creator} · {count} 首': '{creator} · {count} songs',
    ' · 收藏': ' · Saved',
    '歌单': 'Playlist',
    '{n} 首': '{n} songs',
    '正在加载歌单歌曲…': 'Loading playlist tracks…',
    '歌单为空': 'Playlist is empty',
    '批量下载歌单': 'Download Playlist',
    '收起': 'Collapse',
    '没有可下载的歌曲': 'No songs to download',
    '确定批量下载？共{total}首，下载耗时可能较久': 'Start batch download for {total} songs? This may take a while.',
    '开始批量下载{label}：共 {n} 首': 'Starting batch download: {label} ({n} songs)',
    '磁盘空间不足，已自动停止批量下载（已完成 {done}/{total} 首）': 'Not enough disk space. Batch download stopped ({done}/{total} completed).',
    '{label}批量下载完成': '{label} batch download complete',
    '我喜欢': 'Liked Songs',

    // Settings
    '显示语言': 'Display language',
    '界面显示语言，切换后立即生效': 'Applies immediately and is saved automatically.',
    '下载最高音质、元数据、歌词与目录': 'Quality, metadata, lyrics and folder',
    '下载最高音质': 'Maximum download quality',
    '按最高标准拉取；歌曲没有该音质时会自动逐级降级重试。': 'Tries this quality first and automatically steps down when it is unavailable.',
    '写入元数据与封面': 'Write metadata and cover art',
    '保存歌词文件（.lrc）': 'Save lyrics file (.lrc)',
    '内嵌歌词到音频文件': 'Embed lyrics into audio file',
    '下载目录': 'Download folder',
    '默认：系统 Music 文件夹': 'Default: system Music folder',
    '默认：{dir}': 'Default: {dir}',
    '默认': 'Default',
    '歌曲命名模板': 'Track naming template',
    '可选按钮：': 'Insert tag:',
    '艺术家': 'Artist',
    '标题': 'Title',
    '恢复默认': 'Reset',
    '“ - ”等分隔符请手动输入': 'Type separators such as " - " manually.',
    '实际示例：{sample}': 'Preview: {sample}',
    '晴天': 'Sunny Day',
    '周杰伦': 'Jay Chou',
    '两个平台默认分别保存到系统 Music 文件夹下的「Music_Hub/Netease_Download」和「Music_Hub/QQ_Music_Download」；如需保存到同一目录，把两处下载目录改成相同路径即可。命名模板支持 <code>{title}</code> 与 <code>{artist}</code>，默认 <code>{title} - {artist}</code>。': 'By default NetEase Cloud Music saves to “Music_Hub/Netease_Download” and QQ Music saves to “Music_Hub/QQ_Music_Download” inside the system Music folder. To share one folder, set both download folders to the same path. Naming templates support <code>{title}</code> and <code>{artist}</code>, defaulting to <code>{title} - {artist}</code>.',
    '保存设置': 'Save Settings',
    '设置已保存': 'Settings saved',
    '64 位 Windows 8.1 / 10 / 11': '64-bit Windows 8.1 / 10 / 11',
    '网易云音乐 & QQ 音乐': 'NetEase Cloud Music & QQ Music',

    // Downloads
    '暂无下载任务': 'No download tasks yet',
    '正在下载 {running} 首 · 已完成 {done} 首': 'Downloading {running} · Completed {done}',
    ' · 失败 {failed} 首': ' · Failed {failed}',
    '准备下载…': 'Preparing…',
    '歌曲 {id}': 'Song {id}',
    'QQ 歌曲 {mid}': 'QQ Song {mid}',
    '开始下载：{name}': 'Downloading: {name}',
    '（已自动降级）': ' (quality lowered automatically)',
    '下载完成：{name}': 'Download complete: {name}',
    '下载完成：{name}（原下载目录无效，已自动回退）': 'Download complete: {name} (invalid folder, fell back automatically)',
    '下载失败：{name} · {msg}': 'Download failed: {name} · {msg}',
    '完成': 'Done',
    '失败': 'Failed',

    // Login
    '登录网易云音乐': 'Sign in to NetEase Cloud Music',
    'Cookie 经 Windows DPAPI 加密后保存在本机，不会上传到任何第三方。': 'Cookies are encrypted with Windows DPAPI and kept on this device. Nothing is uploaded to third parties.',
    '网易云 App 扫码': 'NetEase App QR',
    '微信扫码': 'WeChat QR',
    '二维码': 'QR code',
    '微信二维码': 'WeChat QR code',
    '加载中…': 'Loading…',
    '正在加载…': 'Loading…',
    '加载失败': 'Failed to load',
    '请先登录网易云音乐': 'Sign in to NetEase Cloud Music first',
    '请先登录 QQ 音乐': 'Sign in to QQ Music first',
    '等待生成二维码…': 'Waiting for QR code…',
    '刷新二维码': 'Refresh QR code',
    '正在获取二维码…': 'Generating QR code…',
    '请使用微信扫描二维码，并在微信中点击允许登录': 'Scan with WeChat and approve the sign-in',
    '请使用网易云音乐 App 扫码登录': 'Scan with the NetEase Cloud Music app',
    '获取失败': 'Failed to load',
    '登录成功！': 'Signed in!',
    '二维码已失效，请刷新': 'QR code expired. Refresh to try again.',
    '已扫码，请在手机上确认': 'Scanned. Confirm on your phone.',
    '等待使用微信扫码…': 'Waiting for WeChat scan…',
    '等待扫码…': 'Waiting for scan…',
    '登录成功，会话已加密保存': 'Signed in. Session saved securely.',
    '请使用手机 QQ 扫码登录': 'Scan with mobile QQ',
    '已扫码，请确认': 'Scanned. Please confirm.',
    '请粘贴 credential.json 内容': 'Paste the contents of credential.json',
    '正在验证并加密保存凭证…': 'Validating and saving credentials securely…',
    '导入成功': 'Imported',
    'QQ 音乐登录成功': 'Signed in to QQ Music',
    '已退出 QQ 音乐': 'Signed out of QQ Music',
    '已退出登录': 'Signed out',

    // Account page
    '黑胶 VIP {level}': 'Black Vinyl VIP {level}',
    '普通账号': 'Standard account',
    '这个人很懒，什么都没有写': 'This user keeps it mysterious.',
    '网易云音乐 · UID {uid} · 会员到期 {date}': 'NetEase Cloud Music · UID {uid} · Membership expires {date}',
    '退出网易云': 'Sign out of NetEase',
    '网易云等级': 'NetEase Level',
    '关注': 'Following',
    '粉丝': 'Followers',
    '黑胶 VIP 等级': 'Black Vinyl VIP Level',
    '尚未登录网易云音乐，支持网易云 App 扫码或微信扫码。': 'Not signed in to NetEase Cloud Music. Use the NetEase App or WeChat QR code.',
    '网易云扫码登录': 'Sign in with QR',
    'QQ 扫码登录': 'Sign in with QQ',
    '微信扫码登录': 'Sign in with WeChat',
    'QQ 登录二维码': 'QQ login QR code',
    '或导入 QQMusicapi 的 credential.json（备用）': 'Or import credential.json from QQMusicapi (fallback)',
    '粘贴 credential.json 完整内容…': 'Paste the full contents of credential.json…',
    '导入凭证并登录': 'Import & Sign In',
    'QQ 音乐账号 · UID {uid}': 'QQ Music account · UID {uid}',
    '会员到期 {date}': 'Membership expires {date}',
    '退出 QQ 音乐': 'Sign out of QQ Music',
    '会员类型': 'Membership',
    '会员等级': 'VIP Level',
    '到期时间': 'Expires',
    '尚未登录 QQ 音乐，支持手机 QQ 扫码、微信扫码或导入凭证。': 'Not signed in to QQ Music. Sign in with QQ QR, WeChat QR, or import credentials.',
    '账号与会员信息': 'Account & membership',
    '两个平台的登录凭证均使用 Windows DPAPI 加密保存于 %APPDATA%\\\\MusicHub，不保存明文 Cookie 或密码。': 'Credentials for both platforms are encrypted with Windows DPAPI in %APPDATA%\\MusicHub. Plain-text cookies and passwords are never stored.',
    '两个平台的登录凭证均使用 Windows DPAPI 加密保存于 %APPDATA%\\MusicHub，不保存明文 Cookie 或密码。': 'Credentials for both platforms are encrypted with Windows DPAPI in %APPDATA%\\MusicHub. Plain-text cookies and passwords are never stored.',

    // Modals
    '关闭': 'Close',
    '批量下载': 'Batch Download',
    '取消': 'Cancel',
    '确定': 'Confirm',

    // Player bar & play view
    '未在播放': 'Nothing playing',
    '点击任意歌曲开始播放': 'Pick a song to start listening',
    '上一首': 'Previous track',
    '播放/暂停': 'Play / Pause',
    '下一首': 'Next track',
    '播放音质': 'Playback quality',
    '播放页': 'Player',
    '下载': 'Download',
    '返回': 'Back',
    '正在播放': 'Now Playing',
    '播放列表': 'Queue',
    '下载当前歌曲': 'Download current song',
    '音质 —': 'Quality —',
    '暂无歌词': 'No lyrics',
    '正在加载歌词…': 'Loading lyrics…',
    '播放顺序': 'Play order',
    '随机': 'Random',
    '顺序': 'In Order',
    '列表循环': 'List Loop',
    '单曲循环': 'Single Loop',
    '播放顺序：{mode}（点击切换）': 'Play order: {mode} (click to switch)',
    '播放顺序：{mode}': 'Play order: {mode}',
    '收藏': 'Favorite',
    '已收藏': 'Favorited',
    '取消收藏': 'Remove from favorites',
    '收藏（暂无播放歌曲）': 'Favorite (nothing playing)',
    '添加到收藏': 'Add to favorites',
    '正在更新收藏状态…': 'Updating…',
    '当前没有播放歌曲': 'No song is playing',
    '歌曲信息不完整，无法收藏': 'Song information is incomplete; cannot add to favorites',
    '无法获取收藏状态：{err}': 'Could not load favorite status: {err}',
    '已收藏：{name}': 'Added to favorites: {name}',
    '已取消收藏：{name}': 'Removed from favorites: {name}',
    '收藏操作失败：{err}': 'Could not update favorite: {err}',
    '还没有播放歌曲，请先点击歌曲播放': 'Nothing is playing yet. Choose a song first.',
    '播放列表为空': 'Queue is empty',
    '未知歌曲': 'Unknown song',
    '未知艺术家': 'Unknown artist',
    '专辑 · {album}': 'Album · {album}',
    '正在获取音质…': 'Fetching quality…',
    '音质获取失败': 'Failed to fetch quality',
    ' · 已自动降级': ' · Auto-fallback',
    '正在播放：{name}': 'Now playing: {name}',
    '正在播放：{name}（已自动降级为 {quality}）': 'Now playing: {name} (auto-fallback to {quality})',
    '播放失败：{err}': 'Playback failed: {err}',
    '已播放到列表末尾': 'Reached the end of the queue',
    '不再提示': 'Don\'t show again',
    '未知': 'Unknown',
    '网易云音乐': 'NetEase Cloud Music',
    'QQ 音乐': 'QQ Music',
    '正在播放：': 'Now playing: '
  };

  // Quality names used in labels like "无损 16bit 44.1kHz Flac".
  const QUALITY_PREFIX = {
    '标准': 'Standard',
    '极高': 'Very High',
    '无损': 'Lossless',
    '高解析': 'Hi-Res',
    '高清臻音': 'HD Studio',
    '沉浸环绕': 'Immersive Surround',
    '超清母带': 'Ultra HD Master',
    '杜比全景声': 'Dolby Atmos',
    '臻品母带': 'Premium Master',
    '臻品音质': 'Premium Sound',
    '臻品全景声 5.1': 'Premium Surround 5.1',
    '臻品全景声 7.1': 'Premium Surround 7.1',
    '臻品全景声': 'Premium Surround',
    'SQ 无损': 'SQ Lossless',
    '腾讯自研 AICodec': 'Tencent AICodec',
    '未知音质': 'Unknown quality'
  };

  let lang = 'zh';
  const hasOwn = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
  function interpolate(s, vars) {
    if (!vars) return s;
    return String(s).replace(/\{(\w+)\}/g, (m, k) => (vars[k] !== undefined && vars[k] !== null ? String(vars[k]) : m));
  }
  function t(text, vars) {
    const src = String(text ?? '');
    let out = interpolate(lang === 'en' && hasOwn(EN, src) ? EN[src] : src, vars);
    if (lang === 'en') out = out.replace(/\b1 songs\b/g, '1 song').replace(/\b1 playlists\b/g, '1 playlist');
    return out;
  }
  function quality(label) {
    const s = String(label ?? '');
    if (lang !== 'en') return s;
    const m = s.match(/^(.*?)\s+(\d+bit\s+.*)$/);
    if (m) {
      const prefix = QUALITY_PREFIX[m[1]] || EN[m[1]] || m[1];
      return `${prefix} ${m[2]}`;
    }
    return QUALITY_PREFIX[s] || EN[s] || s;
  }

  window.I18N = {
    get lang() { return lang; },
    setLang(next) { lang = next === 'en' ? 'en' : 'zh'; },
    t,
    quality
  };
  window.tr = t;
  window.trQuality = quality;
})();
