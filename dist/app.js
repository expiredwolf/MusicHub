const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const state = {
  account: null,
  version: '',
  likedSets: { ne: new Set(), qq: new Set() },
  likedReady: { ne: false, qq: false },
  libraryLoading: { ne: null, qq: null },
  favBusy: false,
  language: 'zh',
  view: 'home',
  daily: [],
  liked: [],
  playlists: [],
  tasks: [],
  songs: new Map(),
  qqSongs: new Map(),
  qq: null,
  qqLoaded: false,
  settings: null,
  defaultDirs: null,
  homePlatform: 'ne',
  searchPlatform: 'ne',
  searchType: 'song',
  searchResultsData: null,
  searchDetail: null,
  libraryPlatform: 'ne',
  libraryScroll: { ne: { liked: 0, playlists: 0 }, qq: { liked: 0, playlists: 0 } },
  lists: {},
  cache: { ne: { home: null, library: null }, qq: { home: null, library: null } },
  currentLibrary: null,
  currentPlaylistSongs: [],
  player: {
    queue: [], index: -1, current: null,
    mode: 'list', history: [],
    lyricLines: [], wordTimed: false, activeLyric: -1, actualQuality: '',
    lyricReqId: 0, coverReqId: 0, playReqId: 0, queueOpen: false,
    lyricEls: [], lyricWordEls: [], lyricZoom: 1,
    resumeTime: 0, resumeKey: '', resumeDuration: 0, loadedKey: '',
  },
  coverFlow: { open: false, index: 0, queue: [], size: 0, lyricVisible: false, lyricLine: -2, lyricLinesRef: null, lyricWords: [], lyricFitWidth: 0 },
  coverDataCache: new Map(),
  coverColorCache: new Map(),
  loginTab: 'netease',
  loginTimer: null,
  downloadQueue: [],
  taskTab: 'download',
  settingsTab: 'download',
  fullscreen: false,
  viewScroll: {},
  convert: { files: [], mode: 'convert', results: [], history: [], busy: false, remaining: 0, nextId: 1 },
  playQuality: { ne: '', qq: '' },
  openTaskActions: '',
  taskHoldRender: false,
  taskRenderPending: false,
  tasksLoaded: false,
  confirmGroup: null,
};

let taskSeq = 0;
let lastPointerType = 'mouse';

const spectrumState = {
  ctx: null, sourceNode: null, splitter: null, silentGain: null,
  analyserL: null, analyserR: null, freqL: null, freqR: null,
  bands: 48, curL: null, curR: null, curB: null, targetL: null, targetR: null,
  canvas: null, ctx2d: null, w: 0, h: 0,
  decayRaf: 0, decayActive: false,
};

const $ = (id) => document.getElementById(id);
const esc = (s) => String(s ?? '').replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));

function toast(msg, type = '') {
  const t = $('toast');
  t.textContent = msg;
  t.className = 'toast ' + type;
  clearTimeout(toast._t);
  toast._t = setTimeout(() => t.classList.add('hidden'), 3200);
}

let confirmResolver = null;
function askConfirm(message, title = '') {
  return new Promise((resolve) => {
    confirmResolver = resolve;
    $('confirmTitle').textContent = title || tr('请确认');
    $('confirmMessage').textContent = message;
    $('confirmModal').classList.remove('hidden');
  });
}
function closeConfirm(ok) {
  $('confirmModal').classList.add('hidden');
  const r = confirmResolver;
  confirmResolver = null;
  if (r) r(!!ok);
}

function closeErrorSummary() {
  const m = $('errorSummaryModal');
  if (m) m.classList.add('hidden');
}
function showDownloadErrorSummary(title, summary, failures) {
  if (!failures || !failures.length) return;
  $('errorSummaryTitle').textContent = title || tr('下载失败汇总');
  $('errorSummaryText').textContent = summary || '';
  $('errorSummaryList').innerHTML = failures.map(f => {
    const who = `${f.name || tr('未知歌曲')}${f.artist ? ' — ' + f.artist : ''}`;
    return `<div class="error-summary-item"><div class="error-summary-name">${esc(who)}</div><div class="error-summary-msg">${esc(f.error || tr('下载失败'))}</div></div>`;
  }).join('');
  $('errorSummaryModal').classList.remove('hidden');
}

function openCloseWarning(active) {
  const running = state.tasks.filter(t => t.status === 'running').length;
  const n = running || Math.max(1, Number(active) || 1);
  $('closeWarnText').textContent = tr('仍有 {n} 个下载任务正在进行，关闭软件将中断下载。确定要关闭吗？', { n });
  const btn = $('closeWarnConfirm');
  if (btn) btn.disabled = false;
  $('closeWarnModal').classList.remove('hidden');
}
function cancelCloseWarning() {
  const m = $('closeWarnModal');
  if (m) m.classList.add('hidden');
  const btn = $('closeWarnConfirm');
  if (btn) btn.disabled = false;
}
async function confirmCloseApp() {
  const btn = $('closeWarnConfirm');
  if (btn) btn.disabled = true;
  try {
    await invoke('force_close_app');
  } catch (e) {
    if (btn) btn.disabled = false;
    toast(String(e), 'err');
  }
}
function updateFullscreenIcons(fs) {
  state.fullscreen = !!fs;
  const label = state.fullscreen ? tr('退出全屏') : tr('全屏');
  for (const [btnId, iconId] of [['playFullscreenBtn', 'playFullscreenIcon'], ['coverFlowFullscreenBtn', 'coverFlowFullscreenIcon']]) {
    const btn = $(btnId), icon = $(iconId);
    if (btn) { btn.title = label; btn.setAttribute('aria-label', label); }
    if (icon) { icon.dataset.icon = state.fullscreen ? 'minimize' : 'maximize'; setMorphIcon(icon, state.fullscreen ? 'minimize' : 'maximize'); }
  }
}
async function toggleFullscreen() {
  try {
    const fs = await invoke('toggle_fullscreen');
    updateFullscreenIcons(typeof fs === 'boolean' ? fs : !state.fullscreen);
  } catch (e) {
    toast(tr('全屏切换失败：{err}', { err: e }), 'err');
  }
}
async function toggleFullscreenFromPlay() { return toggleFullscreen(); }

function fmtDuration(sec) {
  if (!sec) return '';
  const m = Math.floor(sec / 60), s = Math.floor(sec % 60);
  return `${m}:${String(s).padStart(2, '0')}`;
}
function fmtDate(ms) {
  if (!ms) return tr('未知');
  const d = new Date(Number(ms));
  if (isNaN(d.getTime())) return tr('未知');
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
}
function fmtBytes(n) {
  if (!n) return '0 B';
  if (n > 1048576 * 1024) return (n / 1073741824).toFixed(2) + ' GiB';
  if (n > 1048576) return (n / 1048576).toFixed(1) + ' MiB';
  if (n > 1024) return (n / 1024).toFixed(1) + ' KiB';
  return n + ' B';
}
// Compact byte label used by download cards ("9.1MB/13.0MB").
function fmtBytesCompact(n) {
  n = Number(n) || 0;
  if (n <= 0) return '0MB';
  if (n >= 1073741824) return (n / 1073741824).toFixed(2) + 'GB';
  if (n >= 1048576) return (n / 1048576).toFixed(1) + 'MB';
  if (n >= 1024) return Math.round(n / 1024) + 'KB';
  return Math.round(n) + 'B';
}
function fmtSpeed(bps) {
  const v = Number(bps) || 0;
  if (v <= 0) return '';
  return `${fmtBytesCompact(v)}/s`;
}
function fmtEta(sec) {
  const s = Math.ceil(Number(sec) || 0);
  if (s <= 0) return '';
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), ss = s % 60;
  if (h > 0) return `${h}:${String(m).padStart(2, '0')}:${String(ss).padStart(2, '0')}`;
  return `${String(m).padStart(2, '0')}:${String(ss).padStart(2, '0')}`;
}
function fmtDateTime(ms) {
  if (!ms) return '';
  const d = new Date(Number(ms));
  if (isNaN(d.getTime())) return '';
  const p = (v) => String(v).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}
function isTouchUi() {
  try { return !!(window.matchMedia && window.matchMedia('(hover: none)').matches); } catch (_) { return false; }
}

// ==================== App version ====================
// Version source of truth: Cargo.toml / Cargo package version, displayed as v x.x.xx.
function formatAppVersion(v) {
  const raw = String(v ?? '').trim();
  const m = raw.match(/^v?(\d+)\.(\d+)\.(\d+)/);
  if (!m) return raw ? `v${raw}` : '';
  return `v${m[1]}.${m[2]}.${m[3].padStart(2, '0')}`;
}
async function tauriCurrentWindow() {
  try { return (window.__TAURI__ && window.__TAURI__.window && window.__TAURI__.window.getCurrentWindow) ? window.__TAURI__.window.getCurrentWindow() : null; }
  catch (_) { return null; }
}
async function windowMinimize() { const w = await tauriCurrentWindow(); if (w) { try { await w.minimize(); } catch (_) {} } }
async function windowToggleMaximize() { const w = await tauriCurrentWindow(); if (w) { try { await w.toggleMaximize(); } catch (_) {} } }
async function windowClose() { const w = await tauriCurrentWindow(); if (w) { try { await w.close(); } catch (_) {} } }
async function syncMaximizeButton() {
  const w = await tauriCurrentWindow();
  if (!w) return;
  try {
    const max = await w.isMaximized();
    setMorphIcon($('tbMaxIcon'), max ? 'copy' : 'square', true);
    const btn = $('tbMax');
    if (btn) { const label = tr(max ? '还原' : '最大化'); btn.title = label; btn.setAttribute('aria-label', label); }
  } catch (_) {}
}
async function loadAppVersion() {
  let v = '';
  try { v = await invoke('app_version'); } catch (_) {
    try { if (window.__TAURI__ && window.__TAURI__.app && window.__TAURI__.app.getVersion) v = await window.__TAURI__.app.getVersion(); } catch (_) {}
  }
  const display = formatAppVersion(v || '1.0.50');
  state.version = display;
  const verEl = $('appVersion');
  if (verEl) verEl.textContent = `${display} · ${tr('重要信息使用 Windows DPAPI 加密存储')}`;
  const about = $('aboutVersion');
  if (about) about.textContent = display;
}

// ==================== Language / localization ====================
const SETTINGS_NOTE_KEY = '两个平台默认分别保存到系统「音乐」文件夹下的「Music_Hub/Netease_Download」和「Music_Hub/QQ_Music_Download」，安装程序与应用启动时会自动创建；点击下载位置文本框可直接选择文件夹，右侧「打开」可查看目录。所有设置修改后会自动保存。下载整理采用兼容模式：标签按标准写入（MP3 使用 ID3v2.3，FLAC / Ogg Vorbis 使用 Vorbis Comments，M4A 使用 iTunes ilst），封面默认为正方形 JPEG 500×500 或以下（高质量专辑封面开启时以最高像素写入，仍为标准 JPEG），文本剔除非法字符；音频数据不会降级，仅在不兼容时通过 FFmpeg 转为同质量的兼容格式，并通过完整解码与标签校验后才会输出文件。';
function applyStaticI18n(root = document) {
  root.querySelectorAll('[data-i18n]').forEach(el => { el.textContent = tr(el.dataset.i18n); });
  root.querySelectorAll('[data-i18n-html]').forEach(el => { el.innerHTML = tr(el.dataset.i18nHtml); });
  root.querySelectorAll('[data-i18n-quality]').forEach(el => { el.textContent = trQuality(el.dataset.i18nQuality); });
  root.querySelectorAll('[data-i18n-title]').forEach(el => { el.title = tr(el.dataset.i18nTitle); });
  root.querySelectorAll('[data-i18n-placeholder]').forEach(el => { el.placeholder = tr(el.dataset.i18nPlaceholder); });
  root.querySelectorAll('[data-i18n-alt]').forEach(el => { el.alt = tr(el.dataset.i18nAlt); });
  root.querySelectorAll('[data-i18n-aria-label]').forEach(el => { el.setAttribute('aria-label', tr(el.dataset.i18nAriaLabel)); });
  const note = $('settingsNote');
  if (note) note.innerHTML = tr(SETTINGS_NOTE_KEY);
  // The Cover Flow lyric mode options use the same Chinese words as other UI
  // strings ("关闭" = Close), so translate them contextually here.
  const L = state.language;
  const optAuto = L === 'en' ? 'Auto' : L === 'zh-Hant' ? '自動' : '自动';
  const optOn = L === 'en' ? 'On' : L === 'zh-Hant' ? '開啟' : '开启';
  const optOff = L === 'en' ? 'Off' : L === 'zh-Hant' ? '關閉' : '关闭';
  const optLabels = [
    ['#setCoverflowLyrics', { auto: optAuto, on: optOn, off: optOff }],
    ['#setSpectrumEnabled', { on: optOn, off: optOff }],
    ['#setAutoNumber', { on: optOn, off: optOff }],
  ];
  for (const [sel, labels] of optLabels) {
    document.querySelectorAll(sel + ' option').forEach(opt => {
      if (labels[opt.value]) opt.textContent = labels[opt.value];
    });
  }
}
function viewMetaFor(view) {
  switch (view) {
    case 'search': return [tr('搜索下载'), tr('搜索歌曲或粘贴歌曲链接，按设置中的音质下载')];
    case 'library': return [tr('我的音乐'), tr('我喜欢的音乐与我的歌单')];
    case 'downloads': return [tr('任务'), tr('下载、转码与补全任务')];
    case 'account': return [tr('账号'), tr('网易云音乐与 QQ 音乐账号信息')];
    case 'settings': return [tr('设置'), tr('配置下载音质、标准输出、全局歌词与保存目录')];
    default: return [tr('发现'), tr('网易云音乐与 QQ 音乐推荐内容')];
  }
}
function refreshSearchTexts() {
  const status = $('searchStatus');
  const out = $('searchResults');
  if (!out) return;
  const detail = state.searchDetail;
  if (detail) { renderSearchDetail(); return; }
  const data = state.searchResultsData;
  if (!data || !data.items || !data.items.length) {
    if (status) status.textContent = '';
    out.classList.remove('hidden');
    out.className = 'song-list empty-state';
    out.textContent = data && data.error ? data.error : tr('输入关键词或粘贴歌曲链接开始搜索');
    return;
  }
  if (data.kind === 'song') {
    out.classList.remove('hidden');
    renderSongs(out, data.items, tr('没有找到相关歌曲'));
    if (status) status.textContent = tr('找到 {n} 首歌曲', { n: data.items.length });
  } else {
    out.classList.remove('hidden');
    renderSearchCards(out, data.kind, data.items);
    if (status) status.textContent = data.kind === 'album' ? tr('找到 {n} 张专辑', { n: data.items.length }) : tr('找到 {n} 位艺术家', { n: data.items.length });
  }
}
function normalizeLangPref(v) {
  return ['auto', 'zh', 'zh-Hant', 'en'].includes(v) ? v : 'auto';
}
async function resolveEffectiveLanguage(pref) {
  const p = normalizeLangPref(pref);
  if (p === 'zh' || p === 'zh-Hant' || p === 'en') return p;
  if (!state.systemLanguage) {
    try { state.systemLanguage = await invoke('system_language'); } catch (_) { state.systemLanguage = 'zh'; }
    if (!['zh', 'zh-Hant', 'en'].includes(state.systemLanguage)) state.systemLanguage = 'en';
  }
  return state.systemLanguage;
}
function documentLangCode(lang) {
  return lang === 'en' ? 'en' : lang === 'zh-Hant' ? 'zh-TW' : 'zh-CN';
}
function applyLanguage(lang, opts = {}) {
  state.language = (lang === 'en' || lang === 'zh-Hant') ? lang : 'zh';
  I18N.setLang(state.language);
  document.documentElement.lang = documentLangCode(state.language);
  closeInfoTip();
  applyStaticI18n();
  // Topbar title/subtitle
  const [title, sub] = viewMetaFor(state.view);
  $('viewTitle').textContent = title;
  $('viewSub').textContent = sub;
  // Settings language selector + platform labels
  const langSel = $('setLanguage');
  if (langSel) langSel.value = normalizeLangPref(state.settings && state.settings.language);
  // Sidebar, hero and top account button
  renderAccountArea();
  // Version footer / about
  if (state.version) {
    const verEl = $('appVersion');
    if (verEl) verEl.textContent = `${state.version} · ${tr('重要信息使用 Windows DPAPI 加密存储')}`;
    const about = $('aboutVersion');
    if (about) about.textContent = state.version;
  }
  // Player & play view dynamic texts
  const pq = $('playerQuality');
  const prevQ = pq && pq.options.length ? pq.value : undefined;
  const prevSrc = (pq && pq.dataset.source) || 'ne';
  fillPlayerQuality(prevSrc, prevQ);
  updatePlayOrderUI(false);
  updateFavoriteUI(false);
  updateNowPlayingSource(state.player.current);
  syncPlayerStaticTexts();
  setActualQuality(state.player.actualQuality);
  if (state.player.current) syncPlayView(true);
  if (state.coverFlow && state.coverFlow.open) updateCoverFlowMeta();
  // Re-render the current view's dynamic content
  if (state.view === 'home') loadHomeContent(false);
  else if (state.view === 'search') refreshSearchTexts();
  else if (state.view === 'library') { loadLibrary(false); reRenderOpenPlaylistTracks(); }
  else if (state.view === 'downloads') { renderTasks(); if (state.taskTab === 'convert' || state.taskTab === 'repair') renderConvertPage(); }
  else if (state.view === 'account') renderAccountView();
  else if (state.view === 'settings') renderSettings();
  if (!$('playQueuePanel').classList.contains('hidden')) renderPlayQueue();
  renderDownloadNav();
  if (state.coverFlow && state.coverFlow.open) updateCoverFlowMeta();
}
function syncPlayerStaticTexts() {
  const s = state.player.current;
  if (!s) {
    $('playerTitle').textContent = tr('未在播放');
    $('playerArtist').textContent = tr('点击任意歌曲开始播放');
    $('playTitle').textContent = tr('未在播放');
    $('playArtist').textContent = tr('点击任意歌曲开始播放');
    $('playAlbum').textContent = '';
    const box = $('playLyrics');
    if (box && box.querySelector('.play-lyrics-empty')) box.innerHTML = `<div class="play-lyrics-empty">${tr('暂无歌词')}</div>`;
  }
}
function reRenderOpenPlaylistTracks() {
  const panel = $('playlistTracksPanel');
  if (!panel || panel.classList.contains('hidden')) return;
  const songs = state.currentPlaylistSongs || [];
  renderSongs($('playlistTracks'), songs, tr('歌单为空'));
  $('playlistTracksSub').textContent = tr('{n} 首', { n: songs.length });
}
async function onLanguageChange() {
  const pref = normalizeLangPref($('setLanguage') ? $('setLanguage').value : 'auto');
  state.settings = state.settings || {};
  state.settings.language = pref;
  const eff = await resolveEffectiveLanguage(pref);
  applyLanguage(eff);
  await autoSaveSettings(true);
}

// ==================== Info tooltip (fixed global layer) ====================
let activeInfoTip = null;
let activeInfoTipPinned = false;
function infoTipText(tip) {
  if (!tip) return '';
  const src = tip.querySelector('.info-tip-pop');
  return (src ? src.textContent : (tip.dataset.tip || '')).trim();
}
function positionInfoTip(tip) {
  const pop = $('infoTipPop');
  if (!pop || !tip) return;
  const margin = 8;
  const r = tip.getBoundingClientRect();
  const pw = pop.offsetWidth || 260;
  const ph = pop.offsetHeight || 48;
  const vw = window.innerWidth || document.documentElement.clientWidth || 1024;
  const vh = window.innerHeight || document.documentElement.clientHeight || 768;
  let left = r.left + r.width / 2 - pw / 2;
  left = Math.max(margin, Math.min(left, vw - pw - margin));
  let top = r.bottom + 8;
  if (top + ph > vh - margin) top = r.top - ph - 8;
  top = Math.max(margin, Math.min(top, vh - ph - margin));
  pop.style.left = Math.round(left) + 'px';
  pop.style.top = Math.round(top) + 'px';
}
function closeInfoTip() {
  const pop = $('infoTipPop');
  if (pop) { pop.classList.remove('show'); pop.textContent = ''; pop.style.left = ''; pop.style.top = ''; }
  if (activeInfoTip) activeInfoTip.setAttribute('aria-expanded', 'false');
  activeInfoTip = null;
  activeInfoTipPinned = false;
}
function openInfoTip(tip, pinned) {
  if (!tip) return;
  const pop = $('infoTipPop');
  if (!pop) return;
  const text = infoTipText(tip);
  if (!text) return;
  if (activeInfoTip && activeInfoTip !== tip) activeInfoTip.setAttribute('aria-expanded', 'false');
  activeInfoTip = tip;
  activeInfoTipPinned = !!pinned;
  tip.setAttribute('aria-expanded', 'true');
  pop.textContent = text;
  pop.classList.add('show');
  positionInfoTip(tip);
}
function initInfoTips(root = document) {
  root.querySelectorAll('.info-tip').forEach(tip => {
    if (tip.dataset.tipBound) return;
    tip.dataset.tipBound = '1';
    tip.setAttribute('role', 'button');
    tip.setAttribute('aria-expanded', 'false');
    const canHover = () => { try { return window.matchMedia('(hover: hover) and (pointer: fine)').matches; } catch (_) { return true; } };
    tip.addEventListener('mouseenter', () => {
      if (!canHover()) return;
      if (activeInfoTip && activeInfoTip !== tip && activeInfoTipPinned) return;
      openInfoTip(tip, false);
    });
    tip.addEventListener('mouseleave', () => {
      if (canHover() && activeInfoTip === tip && !activeInfoTipPinned) closeInfoTip();
    });
    tip.addEventListener('click', (e) => {
      e.preventDefault();
      e.stopPropagation();
      if (activeInfoTip === tip && activeInfoTipPinned) closeInfoTip();
      else openInfoTip(tip, true);
    });
    tip.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' || e.key === ' ') {
        e.preventDefault();
        e.stopPropagation();
        if (activeInfoTip === tip && activeInfoTipPinned) closeInfoTip();
        else openInfoTip(tip, true);
      }
    });
  });
}
let infoTooltipGlobalBound = false;
function initInfoTooltipSystem() {
  initInfoTips(document);
  if (infoTooltipGlobalBound) return;
  infoTooltipGlobalBound = true;
  // Any interaction outside the active (i) icon dismisses the tooltip:
  // clicks/taps, scrolling, wheel, touch swipe/drag, window resize, Esc.
  document.addEventListener('pointerdown', (e) => {
    if (!activeInfoTip) return;
    if (e.target && e.target.closest && e.target.closest('.info-tip')) return;
    closeInfoTip();
  }, { capture: true, passive: true });
  document.addEventListener('wheel', () => { if (activeInfoTip) closeInfoTip(); }, { capture: true, passive: true });
  document.addEventListener('touchstart', (e) => {
    if (!activeInfoTip) return;
    if (e.target && e.target.closest && e.target.closest('.info-tip')) return;
    closeInfoTip();
  }, { capture: true, passive: true });
  document.addEventListener('touchmove', () => { if (activeInfoTip) closeInfoTip(); }, { capture: true, passive: true });
  document.addEventListener('scroll', () => { if (activeInfoTip) closeInfoTip(); }, { capture: true, passive: true });
  window.addEventListener('resize', () => { if (activeInfoTip) closeInfoTip(); });
  document.addEventListener('keydown', (e) => { if (e.key === 'Escape' && activeInfoTip) closeInfoTip(); }, true);
}

// ==================== Morphicons ====================
function setMorphIcon(el, name, animate = true) {
  if (!el) return;
  const icon = (window.MORPH_ICONS || {})[name];
  if (!icon) return;
  if (!el.dataset.state) {
    el.icon = icon;
    el.dataset.state = name;
  } else if (el.dataset.state !== name) {
    el.dataset.state = name;
    if (!animate) {
      if (typeof el.set === 'function') el.set(icon);
      else el.icon = icon;
    } else if (typeof el.morphTo === 'function') el.morphTo(icon, 'snappy');
    else el.icon = icon;
  }
}
function initMorphIcons(root = document) {
  root.querySelectorAll('morph-icon[data-icon]').forEach(el => {
    if (!el.hasAttribute('size')) el.setAttribute('size', el.dataset.size || '18');
    if (!el.hasAttribute('stroke-width')) el.setAttribute('stroke-width', el.dataset.stroke || '1.9');
    if (!el.hasAttribute('reduced-motion')) el.setAttribute('reduced-motion', 'user');
    setMorphIcon(el, el.dataset.icon);
  });
}
function updatePlayIcons() {
  const a = audioEl();
  const name = (!a.src || a.paused) ? 'play' : 'pause';
  setMorphIcon($('playPauseMini'), name);
  setMorphIcon($('playPauseBig'), name);
  const flow = $('coverFlow');
  if (flow) flow.classList.toggle('cf-paused', !a.src || a.paused);
}

// ==================== Play order (shuffle / in-order / list-loop / single-loop) ====================
const PLAY_ORDERS = [
  { id: 'random', label: '随机', icon: 'shuffle' },
  { id: 'order', label: '顺序', icon: 'list-ordered' },
  { id: 'list', label: '列表循环', icon: 'repeat' },
  { id: 'single', label: '单曲循环', icon: 'repeat-1' },
];
const PLAY_ORDER_STORAGE_KEY = 'musichub.playOrder';
function playOrderInfo(id = state.player.mode) {
  return PLAY_ORDERS.find(o => o.id === id) || PLAY_ORDERS[2];
}
function loadPlayOrder() {
  try {
    const saved = localStorage.getItem(PLAY_ORDER_STORAGE_KEY);
    if (PLAY_ORDERS.some(o => o.id === saved)) return saved;
  } catch (_) {}
  return 'list';
}
function savePlayOrder() {
  try { localStorage.setItem(PLAY_ORDER_STORAGE_KEY, state.player.mode); } catch (_) {}
}
function updatePlayOrderUI(animate = false) {
  const info = playOrderInfo();
  const label = tr(info.label);
  const btn = $('playModeBtn');
  if (btn) {
    btn.title = tr('播放顺序：{mode}（点击切换）', { mode: label });
    btn.setAttribute('aria-label', tr('播放顺序：{mode}', { mode: label }));
    btn.dataset.mode = info.id;
  }
  const text = $('playModeText');
  if (text) text.textContent = label;
  // Same-position icon swap uses morphicons spring "snappy" at 1x speed.
  setMorphIcon($('playModeIcon'), info.icon, animate);
  const a = audioEl();
  if (a) a.loop = state.player.mode === 'single';
}
function cyclePlayOrder() {
  const idx = PLAY_ORDERS.findIndex(o => o.id === state.player.mode);
  const next = PLAY_ORDERS[(idx + 1 + PLAY_ORDERS.length) % PLAY_ORDERS.length];
  state.player.mode = next.id;
  state.player.history = [];
  savePlayOrder();
  updatePlayOrderUI(true);
  toast(tr('播放顺序：{mode}', { mode: tr(next.label) }));
}
// ==================== Cover loading / retry (visible area only) ====================
// Backoff delays (ms) for automatic image retries. List covers are loaded and
// retried only while their row is inside the current visible list viewport;
// off-screen rows keep their URL in data-cover-src and are never preloaded.
const COVER_RETRY_DELAYS = [700, 1500, 3000, 5000, 8000, 12000];
// Keep enough proxied cover data URLs for the Cover Flow window plus the
// current play/meta covers, without retaining dozens of large base64 strings.
const COVER_DATA_CACHE_MAX = 16;
const listCoverObservers = new WeakMap();
const listCoverState = new WeakMap();

async function fetchCoverData(url) {
  if (!url) return '';
  const cached = state.coverDataCache.get(url);
  if (cached) return cached;
  try {
    const dataUrl = await invoke('fetch_cover', { url });
    if (dataUrl) { cacheSet(state.coverDataCache, url, dataUrl, COVER_DATA_CACHE_MAX); return dataUrl; }
  } catch (_) {}
  return '';
}

const MINI_COVER_RETRY_LIMIT = COVER_RETRY_DELAYS.length;
let miniCoverToken = 0;
let miniCoverTimer = null;

function setMiniCover(pic) {
  const wrap = $('playerCoverWrap'), img = $('playerCover');
  if (!wrap || !img) return;
  const token = ++miniCoverToken;
  if (miniCoverTimer) { clearTimeout(miniCoverTimer); miniCoverTimer = null; }
  img.onload = null; img.onerror = null;
  wrap.classList.remove('has-cover');
  img.removeAttribute('src');
  if (!pic) return;
  const isCurrent = () => token === miniCoverToken;
  let failures = 0;
  const fail = () => {
    if (!isCurrent()) return;
    img.onload = null; img.onerror = null;
    wrap.classList.remove('has-cover');
    img.removeAttribute('src');
    if (failures >= MINI_COVER_RETRY_LIMIT) return;
    const delay = COVER_RETRY_DELAYS[failures];
    failures++;
    if (miniCoverTimer) clearTimeout(miniCoverTimer);
    miniCoverTimer = setTimeout(() => {
      miniCoverTimer = null;
      if (isCurrent()) retryLoad();
    }, delay);
  };
  const applySrc = (src, isProxy) => {
    if (!isCurrent()) return;
    img.onload = () => {
      if (!isCurrent()) return;
      img.onload = null; img.onerror = null;
      wrap.classList.add('has-cover');
    };
    img.onerror = () => {
      if (!isCurrent()) return;
      if (isProxy) { try { state.coverDataCache.delete(pic); } catch (_) {} }
      fail();
    };
    img.src = src;
    if (img.complete && img.naturalWidth > 0 && img.onload) img.onload();
  };
  const retryLoad = async () => {
    if (!isCurrent()) return;
    const dataUrl = await fetchCoverData(pic);
    if (!isCurrent()) return;
    if (!dataUrl) { fail(); return; }
    applySrc(dataUrl, true);
  };
  // First attempt uses the direct URL for instant display; retries go through
  // the Rust fetch proxy (with its own transport retries) and backoff.
  applySrc(pic, false);
}

// ==================== Last played session persistence ====================
const PLAYBACK_SESSION_KEY = 'musichub.playbackSession.v1';
let lastPlaybackSessionSave = 0;

function songForSession(s) {
  if (!s || typeof s !== 'object') return null;
  const out = {};
  for (const k of Object.keys(s)) {
    const v = s[k];
    if (v === null || typeof v === 'string' || typeof v === 'number' || typeof v === 'boolean') out[k] = v;
  }
  const ok = out.source === 'qq' ? !!out.mid : out.id != null;
  return ok ? out : null;
}

function currentPlaybackTime(a) {
  const p = state.player, s = p.current;
  if (!s) return 0;
  if (a && a.src && p.loadedKey === songPlaybackKey(s)) {
    const t = Number(a.currentTime);
    if (isFinite(t) && t > 0) return t;
  }
  return p.resumeKey === songPlaybackKey(s) ? (Number(p.resumeTime) || 0) : 0;
}

function audioLoadedForCurrent() {
  const a = audioEl();
  const s = state.player.current;
  return !!(a && a.src && s && state.player.loadedKey === songPlaybackKey(s));
}

function playbackClockTime() {
  const a = audioEl();
  if (audioLoadedForCurrent()) return Math.max(0, Number(a.currentTime) || 0);
  const s = state.player.current;
  if (s && state.player.resumeKey === songPlaybackKey(s)) return Math.max(0, Number(state.player.resumeTime) || 0);
  return 0;
}

function savePlaybackSession(force = false) {
  const now = Date.now();
  if (!force && now - lastPlaybackSessionSave < 1500) return;
  lastPlaybackSessionSave = now;
  try {
    const p = state.player, s = p.current;
    if (!s || !Array.isArray(p.queue) || !p.queue.length) return;
    const a = audioEl();
    const queue = p.queue.map(songForSession).filter(Boolean);
    if (!queue.length) return;
    let idx = Number(p.index);
    if (!Number.isInteger(idx) || idx < 0 || idx >= queue.length) {
      idx = queue.findIndex(x => songPlaybackKey(x) === songPlaybackKey(s));
      const curForFallback = songForSession(s);
      if (idx < 0 && curForFallback) { queue.push(curForFallback); idx = queue.length - 1; }
    }
    const cur = queue[idx] || songForSession(s);
    if (!cur) return;
    const total = a && isFinite(a.duration) && a.duration > 0
      ? a.duration
      : (Number(cur.duration) || Number(p.resumeDuration) || 0);
    let time = currentPlaybackTime(a);
    if (total > 0) time = Math.min(time, Math.max(0, total - 0.1));
    const data = {
      v: 1, queue, index: idx,
      time: Number.isFinite(time) ? Number(time.toFixed(2)) : 0,
      duration: total || 0,
      history: (p.history || []).filter(i => Number.isInteger(i) && i >= 0 && i < queue.length).slice(-200),
      mode: p.mode || 'list',
      savedAt: now,
    };
    let json = JSON.stringify(data);
    if (json.length > 1600000) {
      // Very large queues: keep the current track so the last played song still restores.
      data.queue = [cur]; data.index = 0; data.history = [];
      json = JSON.stringify(data);
    }
    localStorage.setItem(PLAYBACK_SESSION_KEY, json);
  } catch (_) {}
}

function loadPlaybackSession() {
  try {
    const raw = localStorage.getItem(PLAYBACK_SESSION_KEY);
    if (!raw) return null;
    const data = JSON.parse(raw);
    if (!data || data.v !== 1 || !Array.isArray(data.queue)) return null;
    const queue = data.queue.map(songForSession).filter(Boolean);
    if (!queue.length) return null;
    let idx = Number(data.index);
    if (!Number.isInteger(idx) || idx < 0 || idx >= queue.length) idx = 0;
    const time = Math.max(0, Number(data.time) || 0);
    const duration = Math.max(0, Number(data.duration) || 0);
    const history = Array.isArray(data.history)
      ? data.history.filter(i => Number.isInteger(i) && i >= 0 && i < queue.length)
      : [];
    return { queue, index: idx, time, duration, history };
  } catch (_) { return null; }
}

function restorePlaybackSession() {
  const data = loadPlaybackSession();
  if (!data) return false;
  const s = data.queue[data.index];
  const p = state.player;
  p.queue = data.queue;
  p.index = data.index;
  p.history = data.history;
  p.current = s;
  const total = Number(s.duration) || data.duration || 0;
  const dur = total > 0 ? total : 0;
  const time = dur > 0 ? Math.min(data.time, Math.max(0, dur - 0.2)) : data.time;
  p.resumeTime = time;
  p.resumeDuration = dur;
  p.resumeKey = songPlaybackKey(s);
  // Reflect the restored track immediately in the mini player bar and player view.
  $('playerTitle').textContent = s.name || tr('未知歌曲');
  $('playerArtist').textContent = `${s.artist || ''}${s.album ? ' · ' + s.album : ''}`;
  updateNowPlayingSource(s);
  updateFavoriteUI(false);
  updatePlayIcons();
  const source = songSource(s);
  const pq = $('playerQuality');
  if (pq && pq.dataset.source !== source) fillPlayerQuality(source);
  if (pq) setQualitySelects(pq.value);
  $('playTitle').dataset.songKey = '';
  setActualQuality(null);
  setMiniCover(s.pic || '');
  applyCoverTheme(s);
  loadPlayerLyrics(s);
  syncPlayView(true);
  updateProgressUI(audioEl());
  pushSmtc(true);
  renderPlayQueueIfOpen();
  return true;
}

function setupLazyCovers(container) {
  if (!container) return;
  const prev = listCoverObservers.get(container);
  if (prev) { prev.disconnect(); listCoverObservers.delete(container); }
  const imgs = Array.from(container.querySelectorAll('img[data-cover-src]'));
  if (!imgs.length) return;
  if (!('IntersectionObserver' in window)) {
    imgs.forEach(img => { img.src = img.dataset.coverSrc; });
    return;
  }
  const io = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      const img = entry.target;
      let st = listCoverState.get(img);
      if (!st) {
        st = { visible: false, loading: false, loaded: false, attempt: 0, gen: 0, timer: null };
        listCoverState.set(img, st);
      }
      if (entry.isIntersecting) {
        const wasVisible = st.visible;
        st.visible = true;
        if (!st.loaded && !st.loading) {
          if (!wasVisible && st.attempt > COVER_RETRY_DELAYS.length) st.attempt = 0;
          beginCoverLoad(img, container);
        }
      } else {
        st.visible = false;
        st.gen = (st.gen || 0) + 1;
        st.loading = false;
        if (st.timer) { clearTimeout(st.timer); st.timer = null; }
      }
    }
  }, { root: null, rootMargin: '0px', threshold: 0.01 });
  listCoverObservers.set(container, io);
  imgs.forEach(img => {
    if (!listCoverState.has(img)) listCoverState.set(img, { visible: false, loading: false, loaded: false, attempt: 0, gen: 0, timer: null });
    io.observe(img);
  });
}

function beginCoverLoad(img, container) {
  const st = listCoverState.get(img);
  if (!st || !st.visible || st.loaded || st.loading) return;
  const url = img.dataset.coverSrc;
  if (!url) return;
  if (st.timer) { clearTimeout(st.timer); st.timer = null; }
  const gen = st.gen = (st.gen || 0) + 1;
  const attempt = st.attempt || 0; // retries already performed
  const alive = () => st.gen === gen && st.visible && img.isConnected && !st.loaded;
  const ok = () => {
    if (st.gen !== gen) return;
    img.onload = null; img.onerror = null;
    st.loading = false; st.loaded = true; st.attempt = 0;
    if (st.timer) { clearTimeout(st.timer); st.timer = null; }
    const io = listCoverObservers.get(container);
    if (io) io.unobserve(img);
    img.classList.add('cover-loaded');
  };
  const fail = () => {
    if (st.gen !== gen) return;
    img.onload = null; img.onerror = null;
    st.loading = false;
    img.removeAttribute('src');
    img.classList.remove('cover-loaded');
    if (!st.visible || !img.isConnected) return;
    st.attempt = attempt + 1;
    if (st.attempt > COVER_RETRY_DELAYS.length) return;
    const delay = COVER_RETRY_DELAYS[attempt];
    st.timer = setTimeout(() => {
      st.timer = null;
      if (st.gen === gen && st.visible && img.isConnected && !st.loaded) beginCoverLoad(img, container);
    }, delay);
  };
  const apply = (src, isProxy) => {
    if (st.gen !== gen) return;
    img.onload = ok;
    img.onerror = () => {
      if (st.gen !== gen) return;
      // A cached proxy result that cannot be decoded must not poison later retries.
      if (isProxy) { try { state.coverDataCache.delete(url); } catch (_) {} }
      fail();
    };
    img.src = src;
    if (img.complete && img.naturalWidth > 0) ok();
  };
  st.loading = true;
  if (attempt === 0) {
    // Initial load: direct image request, only for the visible viewport area.
    apply(url, false);
    return;
  }
  // Retries: fetch through the Rust proxy (cached data URL), only while visible.
  const finishProxy = (dataUrl) => {
    if (!alive()) { if (st.gen === gen) st.loading = false; return; }
    if (!dataUrl) { fail(); return; }
    apply(dataUrl, true);
  };
  const cached = state.coverDataCache.get(url);
  if (cached) { finishProxy(cached); return; }
  invoke('fetch_cover', { url }).then(dataUrl => {
    if (!alive()) return '';
    if (dataUrl) cacheSet(state.coverDataCache, url, dataUrl, COVER_DATA_CACHE_MAX);
    return dataUrl || '';
  }).catch(() => '').then(finishProxy);
}

function cacheSong(s) { if (s && s.id) state.songs.set(s.id, s); }

function songRow(s, idx, listId) {
  const isQq = s.source === 'qq';
  if (isQq) state.qqSongs.set(s.mid, s); else cacheSong(s);
  const pic = s.pic ? `<img class="song-cover lazy-cover" alt="" data-cover-src="${esc(s.pic)}" decoding="async">` : `<div class="song-cover"></div>`;
  const action = isQq ? `qqDownloadSong('${esc(s.mid)}')` : `downloadSong(${s.id})`;
  return `<div class="song-row" onclick="playFrom('${listId}',${idx},event)">
    ${pic}
    <div class="song-main">
      <div class="song-title"><span class="song-title-text">${esc(s.name)}</span>${s.vip ? '<span class="vip-badge">VIP</span>' : ''}</div>
      <div class="song-meta">${esc(s.artist)} · ${esc(s.album)}${s.duration ? ' · ' + fmtDuration(s.duration) : ''}</div>
    </div>
    <div class="song-actions">
      <button class="btn btn-primary btn-sm" onclick="event.stopPropagation();${action}">${tr('下载')}</button>
    </div>
  </div>`;
}

function renderSkeleton(el, kind = 'song', count = 6) {
  if (!el) return;
  const n = Math.max(1, count);
  // Only lists that are scrollable by design should keep their own scroll container;
  // the home/search results must let the whole main view scroll instead.
  const keepScroll = el.dataset.scroll === '1' || el.classList.contains('scroll-list') || el.classList.contains('playlist-grid');
  if (keepScroll) el.dataset.scroll = '1';
  if (kind === 'cards') {
    el.className = 'playlist-grid skeleton-grid';
    el.innerHTML = Array.from({ length: n }, () => `<div class="playlist-card skeleton-card"><div class="skeleton skeleton-cover"></div><div style="flex:1;min-width:0"><div class="skeleton skeleton-line w70"></div><div class="skeleton skeleton-line w45 sm"></div></div></div>`).join('');
  } else {
    el.className = 'song-list skeleton-list';
    el.innerHTML = Array.from({ length: n }, () => `<div class="song-row skeleton-row"><div class="skeleton skeleton-cover"></div><div class="song-main"><div class="skeleton skeleton-line w55"></div><div class="skeleton skeleton-line w35 sm"></div></div><div class="skeleton skeleton-pill"></div></div>`).join('');
  }
}
function renderSongs(el, songs, emptyText) {
  state.lists[el.id] = songs || [];
  const keepScroll = el.dataset.scroll === '1' || el.classList.contains('scroll-list');
  if (keepScroll) el.dataset.scroll = '1';
  const cls = 'song-list' + (keepScroll ? ' scroll-list' : '');
  if (!songs || !songs.length) { el.className = cls + ' empty-state'; el.innerHTML = emptyText; setupLazyCovers(el); return; }
  el.className = cls;
  el.innerHTML = songs.map((s, i) => songRow(s, i, el.id)).join('');
  setupLazyCovers(el);
}

// ==================== Session ====================
async function refreshSession() {
  try {
    const a = await invoke('session_status');
    state.account = a && a.logged_in ? a : null;
  } catch (e) { state.account = null; }
  state.cache.ne = { home: null, library: null };
  state.likedSets.ne = new Set();
  state.likedReady.ne = false;
  state.libraryLoading.ne = null;
  updateFavoriteUI(false);
  renderAccountArea();
  if (state.view === 'account') renderAccountView();
  if (state.view === 'home') await loadHomeContent(false);
  if (state.view === 'library' && state.libraryPlatform === 'ne') await loadLibrary(false);
}

function defaultHeroHtml() {
  return `<div class="hero-copy">
      <div class="pill">WELCOME TO MUSICHUB</div>
      <h2>${tr('把喜欢的音乐，<br><span class="grad-text">留在自己的设备里。</span>')}</h2>
      <p>${esc(tr('搜索网易云音乐与 QQ 音乐曲库、解析歌曲链接，按设置中的最高音质自动降级下载，并将封面、歌词与元数据完整写入音频文件。'))}</p>
      <div class="hero-actions">
        <button class="btn btn-primary btn-with-icon" onclick="openLogin('netease')"><morph-icon data-icon="qr-code" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('登录网易云账号')}</span></button>
        <button class="btn btn-ghost btn-with-icon" onclick="switchView('account')"><morph-icon data-icon="user-round" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('登录 QQ 音乐')}</span></button>
      </div>
    </div>
    <div class="hero-art">
      <div class="disc"></div>
      <morph-icon class="note n1" data-icon="music-2" data-size="26" data-stroke="1.8"></morph-icon><morph-icon class="note n2" data-icon="audio-lines" data-size="26" data-stroke="1.8"></morph-icon><morph-icon class="note n3" data-icon="music-2" data-size="20" data-stroke="1.8"></morph-icon>
    </div>`;
}

function renderAccountArea() {
  const a = state.account, q = state.qq;
  const names = [a && a.nickname, q && (q.nickname || tr('QQ 音乐用户'))].filter(Boolean);
  $('sidebarName').textContent = names.length ? names.join(' / ') : tr('未登录');
  const loginBtn = $('sidebarLoginBtn');
  loginBtn.innerHTML = `<morph-icon data-icon="${names.length ? 'user-round' : 'qr-code'}" data-size="14" data-stroke="1.9"></morph-icon><span>${esc(names.length ? tr('查看账号') : tr('扫码登录'))}</span>`;
  loginBtn.classList.add('btn-with-icon');
  initMorphIcons(loginBtn);
  const parts = [];
  if (a) parts.push(`${a.nickname} · ${tr('网易云 VIP')}${a.vip_level || 0}`);
  if (q) parts.push(`${q.nickname || tr('QQ 音乐用户')} · ${q.vip && Number(q.vip.svip) ? 'SVIP' : 'VIP'}${q.vip ? (q.vip.level || '') : ''}`);
  $('topAccountBtn').textContent = parts.length ? parts.join('  |  ') : tr('未登录');
  $('topAccountBtn').title = parts.length ? parts.join(' | ') : tr('账号');
  const hero = $('hero');
  if (a) {
    hero.innerHTML = `<div class="hero-copy">
      <div class="pill">${a.vip_type > 0 ? `VIP ${a.vip_level || ''} · ${tr('有效期至 {date}', { date: fmtDate(a.vip_expire) })}` : tr('已登录')}</div>
      <h2>${tr('你好，')}<span class="grad-text">${esc(a.nickname)}</span></h2>
      <p>${esc(a.signature || tr('今天想听点什么？从每日推荐开始，或者直接搜索想收藏的歌曲。'))}</p>
      <div class="hero-actions"><button class="btn btn-primary btn-with-icon" onclick="switchView('search')"><morph-icon data-icon="search" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('搜索歌曲')}</span></button><button class="btn btn-ghost btn-with-icon" onclick="switchView('library')"><morph-icon data-icon="heart" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('我的音乐')}</span></button></div>
    </div><div class="hero-art"><div class="disc"></div><morph-icon class="note n1" data-icon="music-2" data-size="26" data-stroke="1.8"></morph-icon><morph-icon class="note n2" data-icon="audio-lines" data-size="26" data-stroke="1.8"></morph-icon><morph-icon class="note n3" data-icon="music-2" data-size="20" data-stroke="1.8"></morph-icon></div>`;
  } else if (q) {
    hero.innerHTML = `<div class="hero-copy">
      <div class="pill">${tr('QQ 音乐已登录')}${q.vip ? ` · ${q.vip.svip && Number(q.vip.svip) ? 'SVIP' : 'VIP'} ${q.vip.level || ''} · ${tr('有效期至 {date}', { date: q.vip.overdate || tr('未知') })}` : ''}</div>
      <h2>${tr('你好，')}<span class="grad-text">${esc(q.nickname || tr('QQ 音乐用户'))}</span></h2>
      <p>${esc(tr('发现、搜索下载与我的音乐都已支持 QQ 音乐，可在各页面顶部的平台切换中切换平台。'))}</p>
      <div class="hero-actions"><button class="btn btn-primary btn-with-icon" onclick="switchView('search')"><morph-icon data-icon="search" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('搜索歌曲')}</span></button><button class="btn btn-ghost btn-with-icon" onclick="switchView('library')"><morph-icon data-icon="heart" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('我的音乐')}</span></button></div>
    </div><div class="hero-art"><div class="disc"></div><morph-icon class="note n1" data-icon="music-2" data-size="26" data-stroke="1.8"></morph-icon><morph-icon class="note n2" data-icon="audio-lines" data-size="26" data-stroke="1.8"></morph-icon><morph-icon class="note n3" data-icon="music-2" data-size="20" data-stroke="1.8"></morph-icon></div>`;
  } else {
    hero.innerHTML = defaultHeroHtml();
  }
  initMorphIcons(hero);
}

function renderAccountView() {
  const el = $('accountPanel');
  const a = state.account, q = state.qq;
  const ne = a ? `<div class="account-card">
    ${a.avatar ? `<img class="account-avatar" src="${esc(a.avatar)}">` : ''}
    <div style="flex:1;min-width:0">
      <h2 class="account-name">${esc(a.nickname)} <span class="badge ${a.vip_type > 0 ? 'green' : ''}">${a.vip_type > 0 ? tr('黑胶 VIP {level}', { level: a.vip_level || '' }) : tr('普通账号')}</span></h2>
      <p class="account-sign">${esc(a.signature || tr('这个人很懒，什么都没有写'))}</p>
      <div class="song-meta">${tr('网易云音乐 · UID {uid} · 会员到期 {date}', { uid: a.uid, date: fmtDate(a.vip_expire) })}</div>
    </div>
    <button class="btn btn-ghost btn-with-icon" onclick="confirmLogoutNe()"><morph-icon data-icon="log-out" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('退出网易云')}</span></button>
  </div>
  <div class="stats">
    <div class="stat"><b>${a.level ?? '-'}</b><span>${tr('网易云等级')}</span></div>
    <div class="stat"><b>${a.follows ?? 0}</b><span>${tr('关注')}</span></div>
    <div class="stat"><b>${a.followeds ?? 0}</b><span>${tr('粉丝')}</span></div>
    <div class="stat"><b>${a.vip_level || 0}</b><span>${tr('黑胶 VIP 等级')}</span></div>
  </div>` : `<div class="login-prompt"><p class="muted">${esc(tr('尚未登录网易云音乐，支持网易云 App 扫码或微信扫码。'))}</p><div class="search-row" style="flex-wrap:wrap"><button class="btn btn-primary btn-sm btn-with-icon" onclick="openLogin('netease')"><morph-icon data-icon="qr-code" data-size="14" data-stroke="1.9"></morph-icon><span>${tr('网易云扫码登录')}</span></button><button class="btn btn-primary btn-sm btn-with-icon" onclick="openLogin('wechat')"><morph-icon data-icon="message-circle" data-size="14" data-stroke="1.9"></morph-icon><span>${tr('微信扫码登录')}</span></button></div></div>`;
  const qqLogin = `<div class="qq-login-box">
    <div class="search-row" style="margin-bottom:12px;flex-wrap:wrap">
      <button class="btn btn-primary btn-sm btn-with-icon" onclick="qqQrLogin('qq')"><morph-icon data-icon="qr-code" data-size="14" data-stroke="1.9"></morph-icon><span>${tr('QQ 扫码登录')}</span></button>
      <button class="btn btn-primary btn-sm btn-with-icon" onclick="qqQrLogin('wx')"><morph-icon data-icon="message-circle" data-size="14" data-stroke="1.9"></morph-icon><span>${tr('微信扫码登录')}</span></button>
    </div>
    <div class="field-hint" style="margin:0 0 12px">${esc(tr('QQ 与微信账号不互通，请使用对应账号扫码登录。'))}</div>
    <div id="qqQrPanel" class="hidden" style="text-align:center">
      <div class="qr-wrap"><img id="qqQrImg" alt="${esc(tr('QQ 登录二维码'))}"><div class="qr-loading hidden" id="qqQrLoading">${tr('加载中…')}</div></div>
      <div class="login-status" id="qqQrStatus"></div>
      <button class="btn btn-ghost btn-sm btn-with-icon" onclick="qqRefreshQr()"><morph-icon data-icon="refresh-cw" data-size="14" data-stroke="2"></morph-icon><span>${tr('刷新二维码')}</span></button>
    </div>
    <details class="cred-import">
      <summary class="muted small"><morph-icon data-icon="file-input" data-size="14" data-stroke="1.9"></morph-icon> <span>${esc(tr('或导入 QQMusicapi 的 credential.json（备用）'))}</span></summary>
      <textarea id="qqCredInput" class="input" style="width:100%;height:78px;resize:vertical;margin-top:8px" placeholder="${esc(tr('粘贴 credential.json 完整内容…'))}"></textarea>
      <div class="login-actions"><button class="btn btn-primary btn-sm btn-with-icon" onclick="qqImport()"><morph-icon data-icon="file-input" data-size="14" data-stroke="1.9"></morph-icon><span>${tr('导入凭证并登录')}</span></button></div>
      <div class="login-status" id="qqImportStatus"></div>
    </details>
  </div>`;
  const qqAvatarImg = q && q.avatar
    ? `<img class="qq-avatar-img" src="${esc(q.avatar)}" alt="" loading="eager" referrerpolicy="no-referrer" onerror="this.remove()">`
    : '';
  const qq = q ? `<div class="account-card">
    <div class="account-avatar qq-avatar"><span class="qq-avatar-fallback">Q</span>${qqAvatarImg}</div>
    <div style="flex:1;min-width:0">
      <h2 class="account-name">${esc(q.nickname || tr('QQ 音乐用户'))} <span class="badge green">${q.vip && Number(q.vip.svip) ? 'SVIP' : 'VIP'} ${q.vip ? (q.vip.level || '') : ''}</span></h2>
      <p class="account-sign">${tr('QQ 音乐账号 · UID {uid}', { uid: q.musicid })}</p>
      <div class="song-meta">${tr('会员到期 {date}', { date: q.vip ? q.vip.overdate : tr('未知') })}</div>
    </div>
    <button class="btn btn-ghost btn-with-icon" onclick="confirmLogoutQq()"><morph-icon data-icon="log-out" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('退出 QQ 音乐')}</span></button>
  </div>
  <div class="stats">
    <div class="stat"><b>${q.vip && Number(q.vip.svip) ? 'SVIP' : 'VIP'}</b><span>${tr('会员类型')}</span></div>
    <div class="stat"><b>${q.vip ? (q.vip.level ?? '-') : '-'}</b><span>${tr('会员等级')}</span></div>
    <div class="stat"><b>${q.vip ? esc(q.vip.overdate || '-') : '-'}</b><span>${tr('到期时间')}</span></div>
  </div>` : `<div class="login-prompt"><p class="muted">${esc(tr('尚未登录 QQ 音乐，支持手机 QQ 扫码、微信扫码或导入凭证。'))}</p>${qqLogin}</div>`;
  const canExport = !!(a || q);
  const exportTitle = canExport ? '' : ` title="${esc(tr('请先登录至少一个账号'))}"`;
  const cookiePanel = `<div class="panel cookie-panel">
    <div class="cookie-panel-copy">
      <div class="section-head compact"><div><h2><morph-icon data-icon="cookie" data-size="18" data-stroke="1.9"></morph-icon><span>${tr('Cookie 组')}</span></h2><p class="muted">${esc(tr('在已登录的账号页面导出包含登录凭证的 Cookie 组文件，可在其他未登录的 MusicHub 中导入使用。'))}</p></div></div>
      <div class="cookie-panel-note"><morph-icon data-icon="shield-alert" data-size="14" data-stroke="1.9"></morph-icon><span>${esc(tr('导出文件包含明文凭证，请勿分享或上传到公共位置。'))}</span></div>
    </div>
    <div class="cookie-panel-actions">
      <button class="btn btn-primary btn-with-icon" onclick="openCookieExportWarn()" ${canExport ? '' : 'disabled'}${exportTitle}><morph-icon data-icon="export" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('导出 Cookie 组')}</span></button>
      <button class="btn btn-ghost btn-with-icon" onclick="importCookieBundle()"><morph-icon data-icon="cookie" data-size="15" data-stroke="1.9"></morph-icon><span>${tr('导入 Cookie 组')}</span></button>
    </div>
  </div>`;
  el.className = '';
  el.innerHTML = `<div class="two-col">
    <div class="panel"><div class="section-head compact"><div><h2>${tr('网易云音乐')}</h2><p class="muted">${tr('账号与会员信息')}</p></div></div>${ne}</div>
    <div class="panel"><div class="section-head compact"><div><h2>${tr('QQ 音乐')}</h2><p class="muted">${tr('账号与会员信息')}</p></div></div>${qq}</div>
  </div>
  ${cookiePanel}
  <div class="account-footnote song-meta"><morph-icon data-icon="shield-check" data-size="14" data-stroke="1.9"></morph-icon><span>${esc(tr('两个平台的登录凭证均使用 Windows DPAPI 加密保存于 %APPDATA%\\MusicHub，不保存明文 Cookie 或密码。'))}</span></div>`;
  initMorphIcons(el);
}

// ==================== Cookie bundle import / export ====================
let cookieBusy = false;
function cookiePlatformName(platform) {
  if (platform === 'qq') return tr('QQ 音乐');
  if (platform === 'netease') return tr('网易云音乐');
  return '';
}
function openCookieExportWarn() {
  if (cookieBusy) return;
  const names = [];
  if (state.account) names.push(tr('网易云音乐'));
  if (state.qq) names.push(tr('QQ 音乐'));
  if (!names.length) { toast(tr('请先登录至少一个账号'), 'err'); return; }
  const sep = state.language === 'en' ? ', ' : '、';
  $('cookieExportPlatforms').textContent = tr('将导出：{platforms}', { platforms: names.join(sep) });
  $('cookieExportModal').classList.remove('hidden');
}
function closeCookieExport(ok) {
  $('cookieExportModal').classList.add('hidden');
  if (ok) exportCookieBundle();
}
async function exportCookieBundle() {
  if (cookieBusy) return;
  cookieBusy = true;
  try {
    const res = await invoke('export_cookie_bundle');
    if (res && res.saved) toast(tr('Cookie 组已导出：{path}', { path: res.path }), 'ok');
  } catch (e) {
    toast(tr('Cookie 组导出失败：{err}', { err: String(e) }), 'err');
  } finally {
    cookieBusy = false;
  }
  if (state.view === 'account') renderAccountView();
}
async function importCookieBundle() {
  if (cookieBusy) return;
  cookieBusy = true;
  try {
    const res = await invoke('import_cookie_bundle');
    if (!res || res.cancelled) return;
    const sep = state.language === 'en' ? ', ' : '、';
    const okNames = (res.platforms || []).map(cookiePlatformName).filter(Boolean);
    const failed = res.failed || [];
    if (okNames.length) {
      state.qq = null;
      state.qqLoaded = false;
      await refreshSession();
      await qqRefresh(true);
      prefetchLibraries();
      if (failed.length) {
        const failNames = failed.map(f => cookiePlatformName(f.platform)).filter(Boolean).join(sep);
        toast(tr('已导入：{ok}；未导入：{failed}', { ok: okNames.join(sep), failed: failNames || tr('部分账号') }), 'err');
      } else {
        toast(tr('已导入 Cookie 组：{platforms}', { platforms: okNames.join(sep) }), 'ok');
      }
    } else if (failed.length) {
      const detail = failed.map(f => `${cookiePlatformName(f.platform)}：${f.error || tr('导入失败')}`).join(' ; ');
      toast(tr('Cookie 组导入失败：{err}', { err: detail }), 'err');
    }
  } catch (e) {
    toast(tr('Cookie 组导入失败：{err}', { err: String(e) }), 'err');
  } finally {
    cookieBusy = false;
  }
  if (state.view === 'account') renderAccountView();
}

async function confirmLogoutNe() {
  if (await askConfirm(tr('确定要退出当前网易云音乐账号吗？'), tr('退出账号'))) await doLogout();
}
async function confirmLogoutQq() {
  if (await askConfirm(tr('确定要退出当前 QQ 音乐账号吗？'), tr('退出账号'))) await qqLogout();
}
async function doLogout() {
  await invoke('logout');
  state.account = null;
  state.daily = []; state.liked = []; state.playlists = [];
  state.cache.ne = { home: null, library: null };
  state.likedSets.ne = new Set();
  state.likedReady.ne = false;
  state.libraryLoading.ne = null;
  updateFavoriteUI(false);
  renderAccountArea();
  if (state.view === 'account') renderAccountView();
  renderSongs($('dailyList'), [], tr('登录后查看每日推荐歌曲'));
  toast(tr('已退出登录'));
}

// ==================== Views ====================
function switchView(view) {
  const main = document.querySelector('.main');
  const prevView = state.view;
  if (main && prevView && prevView !== view) state.viewScroll[prevView] = main.scrollTop || 0;
  state.view = view;
  if (view !== 'account') qqStopPoll();
  document.querySelectorAll('.nav-item').forEach(b => b.classList.toggle('active', b.dataset.view === view));
  document.querySelectorAll('.view').forEach(v => v.classList.toggle('active', v.id === 'view-' + view));
  const [metaTitle, metaSub] = viewMetaFor(view);
  $('viewTitle').textContent = metaTitle;
  $('viewSub').textContent = metaSub;
  // Each top-level page keeps its own main-container scroll position; a page
  // never inherits a deep scroll position from a previously viewed page (which
  // made lists appear to jump straight to the bottom).
  const targetScroll = (prevView === view) ? (state.viewScroll[view] || 0) : (state.viewScroll[view] || 0);
  if (main) main.scrollTop = targetScroll;
  if (view === 'home') loadHomeContent(false);
  if (view === 'library') loadLibrary(false);
  if (view === 'account') { renderAccountView(); qqRefresh(); }
  if (view === 'settings') renderSettings();
  if (view === 'downloads') {
    renderTasks();
    if (state.taskTab === 'convert' || state.taskTab === 'repair') renderConvertPage();
  }
}

async function loadDaily(force = false) { return loadHomeContent(force); }

async function loadHomeContent(force = false) {
  const el = $('dailyList');
  const p = state.homePlatform;
  const platform = p === 'qq' ? 'qq' : 'ne';
  const cached = state.cache[platform].home;
  if (cached && !force) {
    if (platform === 'ne') { $('dailyTitle').textContent = tr('每日推荐'); $('dailySub').textContent = tr('共 {n} 首 · 每天 6:00 更新', { n: cached.length }); }
    else { $('dailyTitle').textContent = tr('每日推荐'); $('dailySub').textContent = tr('共 {n} 首 · QQ 音乐每日推荐', { n: cached.length }); }
    renderSongs(el, cached, tr('暂无内容'));
    return;
  }
  if (platform === 'ne') {
    if (!state.account) { renderSongs(el, [], tr('登录后查看每日推荐歌曲')); $('dailySub').textContent = tr('登录后为你生成'); return; }
    $('dailyTitle').textContent = tr('每日推荐');
    $('dailySub').textContent = tr('正在加载…');
    renderSkeleton(el, 'song', 8);
    try {
      const songs = await invoke('get_daily');
      state.cache.ne.home = songs; state.daily = songs;
      renderSongs(el, songs, tr('暂无每日推荐'));
      $('dailySub').textContent = tr('共 {n} 首 · 每天 6:00 更新', { n: songs.length });
    } catch (e) { $('dailySub').textContent = tr('加载失败'); renderSongs(el, [], String(e)); }
  } else {
    if (!state.qq) { renderSongs(el, [], tr('请先在「账号」页面登录 QQ 音乐')); $('dailySub').textContent = tr('QQ 音乐未登录'); return; }
    $('dailyTitle').textContent = tr('每日推荐');
    $('dailySub').textContent = tr('正在加载…');
    renderSkeleton(el, 'song', 8);
    try {
      const data = await invoke('qq_daily');
      const songs = (data && data.songs) || [];
      state.cache.qq.home = songs;
      renderSongs(el, songs, tr('暂无 QQ 音乐每日推荐'));
      $('dailySub').textContent = tr('共 {n} 首 · QQ 音乐每日推荐', { n: songs.length });
    } catch (e) { $('dailySub').textContent = tr('加载失败'); renderSongs(el, [], String(e)); }
  }
}

function renderLibraryData(data) {
  state.currentLibrary = data;
  const platform = data.platform === 'qq' ? 'qq' : 'ne';
  const scroll = state.libraryScroll[platform] || (state.libraryScroll[platform] = { liked: 0, playlists: 0 });
  const likedEl = $('likedList');
  const cards = $('playlistCards');
  renderSongs(likedEl, data.liked, tr('还没有喜欢的歌曲'));
  $('likedSub').textContent = tr('共 {n} 首 · {platform}', { n: data.liked.length, platform: platform === 'qq' ? tr('QQ 音乐') : tr('网易云音乐') });
  const playlistCardHtml = (p) => `<button class="playlist-card" onclick="loadPlaylist(${p.id})">
      ${p.cover ? `<img class="lazy-cover" alt="" data-cover-src="${esc(p.cover)}" decoding="async">` : '<div class="song-cover"></div>'}
      <div style="min-width:0"><div class="playlist-name">${esc(p.name)}</div><div class="playlist-sub">${esc(tr('{creator} · {count} 首', { creator: p.creator || '', count: p.count }))}${p.subscribed ? tr(' · 收藏') : ''}</div></div>
    </button>`;
  $('playlistSub').textContent = tr('共 {n} 个歌单', { n: data.lists.length });
  if (!data.lists.length) {
    cards.className = 'playlist-grid empty-state';
    cards.innerHTML = tr('暂无歌单');
    setupLazyCovers(cards);
  } else if (platform === 'ne') {
    const created = data.lists.filter(p => !p.subscribed);
    const collected = data.lists.filter(p => !!p.subscribed);
    cards.className = 'playlist-groups';
    cards.innerHTML = `<section class="playlist-group" data-group="collected">
        <div class="playlist-group-title">${esc(tr('收藏的歌单'))}<span>${collected.length}</span></div>
        ${collected.length ? `<div class="playlist-grid">${collected.map(playlistCardHtml).join('')}</div>` : `<div class="playlist-group-empty">${esc(tr('暂无收藏歌单'))}</div>`}
      </section>
      <section class="playlist-group" data-group="created">
        <div class="playlist-group-title">${esc(tr('创建的歌单'))}<span>${created.length}</span></div>
        ${created.length ? `<div class="playlist-grid">${created.map(playlistCardHtml).join('')}</div>` : `<div class="playlist-group-empty">${esc(tr('暂无歌单'))}</div>`}
      </section>`;
    setupLazyCovers(cards);
  } else {
    cards.className = 'playlist-grid';
    cards.innerHTML = data.lists.map(playlistCardHtml).join('');
    setupLazyCovers(cards);
  }
  // Each platform keeps its own list scroll positions; switching platforms
  // restores that platform's position instead of inheriting the other one.
  const restoreScroll = () => {
    likedEl.scrollTop = scroll.liked || 0;
    cards.scrollTop = scroll.playlists || 0;
  };
  restoreScroll();
  requestAnimationFrame(() => {
    if (state.view !== 'library') return;
    if ((state.libraryPlatform === 'qq' ? 'qq' : 'ne') !== platform) return;
    restoreScroll();
  });
}

function rebuildLikedSet(platform, liked) {
  const set = new Set();
  (liked || []).forEach(song => { const key = favKeyFor(platform, song); if (key) set.add(key); });
  state.likedSets[platform] = set;
  state.likedReady[platform] = true;
}
async function fetchLibrary(platform) {
  if (platform === 'qq') {
    if (!state.qq) throw new Error(tr('请先在「账号」页面登录 QQ 音乐'));
    const [liked, lists] = await Promise.all([invoke('qq_liked'), invoke('qq_playlists')]);
    const data = { liked, lists, platform: 'qq' };
    state.cache.qq.library = data;
    rebuildLikedSet('qq', liked);
    return data;
  }
  if (!state.account) throw new Error(tr('请先登录网易云音乐'));
  const bundle = await invoke('get_ne_library');
  const liked = bundle.liked || [], lists = bundle.playlists || [];
  state.liked = liked; state.playlists = lists;
  const data = { liked, lists, platform: 'ne' };
  state.cache.ne.library = data;
  rebuildLikedSet('ne', liked);
  return data;
}
// Shared in-flight/cached loader. Liked data is fetched only at startup,
// when entering the library page, after login, or on manual refresh.
async function ensureLibrary(platform, force = false) {
  platform = platform === 'qq' ? 'qq' : 'ne';
  if (!force && state.cache[platform].library) return state.cache[platform].library;
  if (state.libraryLoading[platform]) return state.libraryLoading[platform];
  const task = fetchLibrary(platform).then((data) => {
    updateFavoriteUI();
    return data;
  }).finally(() => {
    if (state.libraryLoading[platform] === task) state.libraryLoading[platform] = null;
  });
  state.libraryLoading[platform] = task;
  return task;
}
function prefetchLibraries() {
  if (state.account) {
    ensureLibrary('ne').then(() => {
      if (state.view === 'library' && state.libraryPlatform === 'ne') renderLibraryData(state.cache.ne.library);
    }).catch(() => {});
  }
  if (state.qq) {
    ensureLibrary('qq').then(() => {
      if (state.view === 'library' && state.libraryPlatform === 'qq') renderLibraryData(state.cache.qq.library);
    }).catch(() => {});
  }
}
async function loadLibrary(force = false) {
  const platform = state.libraryPlatform === 'qq' ? 'qq' : 'ne';
  if (!force && state.cache[platform].library) { renderLibraryData(state.cache[platform].library); updateFavoriteUI(); return; }
  if (platform === 'ne') {
    if (!state.account) { renderSongs($('likedList'), [], tr('登录后查看收藏的歌曲')); $('likedSub').textContent = tr('登录后查看'); $('playlistCards').className = 'playlist-grid empty-state'; $('playlistCards').innerHTML = tr('登录后查看歌单'); return; }
  } else {
    if (!state.qq) { renderSongs($('likedList'), [], tr('请先在「账号」页面登录 QQ 音乐')); $('likedSub').textContent = tr('QQ 音乐未登录'); $('playlistCards').className = 'playlist-grid empty-state'; $('playlistCards').innerHTML = tr('请先登录 QQ 音乐'); return; }
  }
  $('likedSub').textContent = tr('加载中…');
  $('playlistSub').textContent = tr('加载中…');
  renderSkeleton($('likedList'), 'song', 6);
  renderSkeleton($('playlistCards'), 'cards', 6);
  try {
    const data = await ensureLibrary(platform, force);
    if (state.view === 'library' && state.libraryPlatform === platform) {
      renderLibraryData(data);
      updateFavoriteUI();
    }
  } catch (e) {
    if (state.view === 'library' && state.libraryPlatform === platform) {
      $('likedSub').textContent = tr('加载失败');
      renderSongs($('likedList'), [], String(e));
    }
  }
}

async function loadPlaylist(id) {
  const platform = state.libraryPlatform === 'qq' ? 'qq' : 'ne';
  const lists = (state.currentLibrary && state.currentLibrary.lists) || [];
  const p = lists.find(x => x.id === id);
  const panel = $('playlistTracksPanel');
  const viewLib = $('view-library');
  const twoCol = viewLib ? viewLib.querySelector(':scope > .two-col') : null;
  if (panel.classList.contains('hidden')) {
    // Freeze the lists' filled height before the tracks panel opens so the
    // two-column area keeps its size and the page scrolls to the panel below.
    if (twoCol && window.matchMedia('(min-width: 1121px)').matches) {
      twoCol.style.height = Math.round(twoCol.getBoundingClientRect().height) + 'px';
    }
    panel.classList.remove('hidden');
    if (viewLib) viewLib.classList.add('tracks-open');
  }
  $('playlistTracksTitle').textContent = p ? p.name : tr('歌单');
  $('playlistTracksSub').textContent = tr('加载中…');
  renderSkeleton($('playlistTracks'), 'song', 6);
  $('playlistTracks').classList.add('scroll-list');
  try {
    const songs = platform === 'qq' ? await invoke('qq_playlist_tracks', { id }) : await invoke('get_playlist_tracks', { id });
    state.currentPlaylistSongs = songs;
    $('playlistTracksSub').textContent = tr('{n} 首', { n: songs.length });
    renderSongs($('playlistTracks'), songs, tr('歌单为空'));
    panel.scrollIntoView({ behavior: 'smooth', block: 'start' });
  } catch (e) { $('playlistTracksSub').textContent = tr('加载失败'); $('playlistTracks').className = 'song-list scroll-list empty-state'; $('playlistTracks').textContent = String(e); }
}
function closePlaylist() {
  $('playlistTracksPanel').classList.add('hidden');
  const viewLib = $('view-library');
  const twoCol = viewLib ? viewLib.querySelector(':scope > .two-col') : null;
  if (viewLib) viewLib.classList.remove('tracks-open');
  if (twoCol) twoCol.style.height = '';
}

async function batchDownloadSongs(songs, label) {
  if (!songs || !songs.length) { toast(tr('没有可下载的歌曲'), 'err'); return; }
  const ok = await askConfirm(tr('确定批量下载？共{total}首，下载耗时可能较久', { total: songs.length }), tr('批量下载'));
  if (!ok) return;
  const batchId = `batch-${Date.now()}-${++taskSeq}`;
  toast(tr('开始批量下载{label}：共 {n} 首', { label, n: songs.length }));
  try { await invoke('begin_download_hold'); } catch (_) {}
  const tasks = [];
  for (let i = 0; i < songs.length; i++) {
    const s = songs[i];
    if (!s) continue;
    if (s.source === 'qq') state.qqSongs.set(s.mid, s); else cacheSong(s);
    const t = enqueueSongTask(s, { batchId, batchLabel: label, number: i });
    if (t) tasks.push(t);
  }
  const pendingConfirm = tasks.filter(t => t.status === 'confirm').length;
  if (pendingConfirm) toast(tr('有 {n} 首歌曲已经下载过，请在「下载」中确认是否再次下载', { n: pendingConfirm }));
  let stoppedByDisk = false;
  let finished = 0;
  let cancelled = 0;
  const failures = [];
  try {
    for (const t of tasks) {
      const r = await t._promise;
      if (!r || r.cancelled) { cancelled++; continue; }
      if (r.ok) { finished++; continue; }
      failures.push({ name: t.title || tr('未知歌曲'), artist: t.artist || '', error: r.error || tr('下载失败') });
      if (r.diskFull) {
        stoppedByDisk = true;
        // Stop the rest of this batch from starting after the disk is full.
        state.downloadQueue = state.downloadQueue.filter(k => {
          const other = state.tasks.find(x => x.key === k);
          if (!other || other.batchId !== batchId) return true;
          if (other.status !== 'queued' && other.status !== 'confirm') return true;
          dropTask(other);
          const rr = other._resolve; other._resolve = null;
          if (rr) rr({ ok: false, cancelled: true });
          return false;
        });
        renderTasks();
        break;
      }
    }
  } finally {
    try { await invoke('end_download_hold'); } catch (_) {}
  }
  if (stoppedByDisk) {
    toast(tr('磁盘空间不足，已自动停止批量下载（已完成 {done}/{total} 首）', { done: finished, total: songs.length }), 'err');
  } else if (failures.length) {
    toast(tr('批量下载完成：成功 {ok} 首，失败 {failed} 首', { ok: finished, failed: failures.length }), 'err');
  } else if (cancelled) {
    toast(tr('批量下载已结束：完成 {ok} 首，取消 {cancelled} 首', { ok: finished, cancelled }), 'ok');
  } else {
    toast(tr('{label}批量下载完成', { label }), 'ok');
  }
  if (failures.length) {
    const summary = `${tr('成功 {ok} 首，失败 {failed} 首', { ok: finished, failed: failures.length })} · ${tr('以下歌曲下载失败：')}`;
    showDownloadErrorSummary(tr('下载失败汇总'), summary, failures);
  }
}
async function batchDownloadLiked() { await batchDownloadSongs((state.currentLibrary && state.currentLibrary.liked) || [], tr('我喜欢')); }
async function batchDownloadCurrentPlaylist() { await batchDownloadSongs(state.currentPlaylistSongs || [], tr('歌单')); }

// ==================== Search / link ====================
function looksLikeLink(text) {
  const t = String(text || '').trim();
  if (!t) return false;
  const urlMatch = t.match(/https?:\/\/[^\s]+/i);
  const probe = urlMatch ? urlMatch[0] : t;
  if (/^https?:\/\//i.test(probe)) return true;
  if (/^(music\.163\.com|y\.qq\.com|c\.y\.qq\.com|i\.y\.qq\.com|163cn\.tv)\//i.test(probe)) return true;
  if (/[?&](id|songid|songmid|mid)=\w+/i.test(t)) return true;
  if (/^[A-Za-z0-9]{14}$/.test(t)) return true;
  if (/^\d{5,}$/.test(t)) return true;
  return false;
}
function detectLinkPlatform(text) {
  const t = String(text || '');
  if (urlMatchHost(t)) {
    const host = urlMatchHost(t);
    if (/qq\.com$/i.test(host)) return 'qq';
    if (/163\.com$|163cn\.tv$/i.test(host)) return 'ne';
  }
  if (/songmid=|songid=/i.test(t)) return 'qq';
  if (/[?&]mid=/i.test(t)) return 'qq';
  const trimmed = t.trim();
  if (/^[A-Za-z0-9]{14}$/.test(trimmed)) return 'qq';
  if (/^\d{5,}$/.test(trimmed)) return 'ne';
  return '';
}
function urlMatchHost(text) {
  const m = String(text || '').match(/https?:\/\/([^/?#\s]+)/i);
  if (!m) return '';
  return m[1].replace(/^[^@]*@/, '').split(':')[0].toLowerCase();
}
function extractLinkInput(text) {
  const t = String(text || '').trim();
  const url = t.match(/https?:\/\/[^\s]+/i);
  return url ? url[0] : t;
}
function setSearchTypeUi(type) {
  state.searchType = type === 'album' || type === 'artist' ? type : 'song';
  document.querySelectorAll('#searchTypeTabs .tab').forEach(x => x.classList.toggle('active', x.dataset.type === state.searchType));
}
function resetSearchResults() {
  closeSearchDetail();
  state.searchResultsData = null;
  state.lists['searchResults'] = [];
  const out = $('searchResults');
  if (!out) return;
  out.classList.remove('hidden');
  out.className = 'song-list empty-state';
  out.textContent = tr('输入关键词或粘贴歌曲链接开始搜索');
  const status = $('searchStatus');
  if (status) status.textContent = '';
}
function renderSearchCardSkeleton(el, n = 6) {
  if (!el) return;
  el.classList.remove('hidden');
  el.className = 'result-grid skeleton-grid';
  el.innerHTML = Array.from({ length: Math.max(1, n) }, () => `<div class="result-card skeleton-card"><div class="skeleton result-cover"></div><div class="result-info"><div class="skeleton skeleton-line w70"></div><div class="skeleton skeleton-line w45 sm"></div></div></div>`).join('');
}
function renderSearchCards(el, kind, items) {
  const isAlbum = kind === 'album';
  if (!items || !items.length) {
    el.className = 'result-grid empty-state';
    el.textContent = isAlbum ? tr('没有找到相关专辑') : tr('没有找到相关艺术家');
    return;
  }
  el.className = 'result-grid';
  el.innerHTML = items.map((it, i) => {
    const pic = it.pic || '';
    const cover = pic
      ? `<img class="result-cover lazy-cover" alt="" data-cover-src="${esc(pic)}" decoding="async">`
      : `<div class="result-cover result-cover-fallback" aria-hidden="true">${isAlbum ? '♪' : '♫'}</div>`;
    const meta = isAlbum
      ? [it.artist, it.song_count ? tr('{n} 首', { n: it.song_count }) : '', it.year ? String(it.year) : ''].filter(Boolean).join(' · ')
      : [it.alias, it.song_count ? tr('{n} 首歌曲', { n: it.song_count }) : '', it.album_count ? tr('{n} 张专辑', { n: it.album_count }) : ''].filter(Boolean).join(' · ');
    return `<button type="button" class="result-card ${isAlbum ? 'album-card' : 'artist-card'}" onclick="openSearchCard(${i})" aria-label="${esc(it.name || '')}">
      ${cover}
      <span class="result-info">
        <span class="result-name">${esc(it.name || '')}</span>
        <span class="result-meta">${esc(meta || (isAlbum ? tr('专辑') : tr('艺术家')))}</span>
      </span>
      <span class="result-arrow" aria-hidden="true"><morph-icon data-icon="chevron-right" data-size="18" data-stroke="2"></morph-icon></span>
    </button>`;
  }).join('');
  initMorphIcons(el);
  setupLazyCovers(el);
}

async function doSearch() {
  const kw = $('searchInput').value.trim();
  if (!kw) { toast(tr('请输入搜索关键词'), 'err'); return; }
  if (looksLikeLink(kw)) return parseLink();
  const pTabs = $('searchPlatformTabs'), tTabs = $('searchTypeTabs');
  if (pTabs) pTabs.classList.remove('hidden');
  if (tTabs) tTabs.classList.remove('hidden');
  closeSearchDetail();
  const status = $('searchStatus');
  const out = $('searchResults');
  const type = state.searchType || 'song';
  const platform = state.searchPlatform === 'qq' ? 'qq' : 'ne';
  const seq = (doSearch._seq = (doSearch._seq || 0) + 1);
  out.classList.remove('hidden');
  status.textContent = tr('正在搜索…');
  state.searchResultsData = null;
  if (type === 'song') renderSkeleton(out, 'song', 6); else renderSearchCardSkeleton(out, 6);
  try {
    let items, msg;
    if (type === 'song') {
      items = platform === 'qq' ? await invoke('qq_search', { keyword: kw, limit: 30 }) : await invoke('search_songs', { keyword: kw, limit: 30 });
      msg = tr('找到 {n} 首歌曲', { n: items.length });
    } else if (type === 'album') {
      items = platform === 'qq' ? await invoke('qq_search_albums', { keyword: kw, limit: 30 }) : await invoke('search_albums', { keyword: kw, limit: 30 });
      msg = tr('找到 {n} 张专辑', { n: items.length });
    } else {
      items = platform === 'qq' ? await invoke('qq_search_artists', { keyword: kw, limit: 30 }) : await invoke('search_artists', { keyword: kw, limit: 30 });
      msg = tr('找到 {n} 位艺术家', { n: items.length });
    }
    if (seq !== doSearch._seq) return;
    state.searchResultsData = { kind: type, platform, items, keyword: kw };
    if (type === 'song') renderSongs(out, items, tr('没有找到相关歌曲'));
    else renderSearchCards(out, type, items);
    status.textContent = msg;
  } catch (e) {
    if (seq !== doSearch._seq) return;
    status.textContent = '';
    state.searchResultsData = { kind: type, platform, items: [], keyword: kw, error: String(e) };
    renderSongs(out, [], String(e));
    toast(String(e), 'err');
  }
}

async function parseLink() {
  const raw = $('searchInput').value.trim();
  if (!raw) { toast(tr('请粘贴歌曲链接或 ID'), 'err'); return; }
  const detected = detectLinkPlatform(raw);
  const platform = detected || state.searchPlatform || 'ne';
  closeSearchDetail();
  const out = $('searchResults');
  out.classList.remove('hidden');
  const status = $('searchStatus');
  const seq = (parseLink._seq = (parseLink._seq || 0) + 1);
  status.textContent = tr('正在解析…');
  state.searchResultsData = null;
  renderSkeleton(out, 'song', 1);
  try {
    const res = await invoke('resolve_link', { platform, input: raw });
    if (seq !== parseLink._seq) return;
    const kind = (res && res.kind) || 'song';
    if (kind === 'song') {
      const song = res;
      if (song.source === 'qq') state.qqSongs.set(song.mid, song); else cacheSong(song);
      state.searchResultsData = { kind: 'song', platform: song.source || platform, items: [song], keyword: raw, link: true };
      $('searchDetail').classList.add('hidden');
      renderSongs(out, [song], '');
      status.textContent = tr('解析成功');
    } else {
      const songs = (res && res.songs) || [];
      for (const s of songs) { if (s.source === 'qq') state.qqSongs.set(s.mid, s); else cacheSong(s); }
      state.searchDetail = { kind, platform: res.source || platform, info: res, songs, loading: false };
      out.classList.add('hidden');
      renderSearchDetail();
      status.textContent = kind === 'playlist'
        ? tr('已解析歌单：{name}', { name: res.name || tr('歌单') })
        : kind === 'album'
          ? tr('已解析专辑：{name}', { name: res.name || tr('专辑') })
          : tr('已解析艺术家：{name}', { name: res.name || tr('艺术家') });
    }
    switchView('search');
    const target = kind === 'song' ? $('searchResults') : $('searchDetail');
    if (target && target.scrollIntoView) target.scrollIntoView({ behavior: 'smooth', block: 'center' });
  } catch (e) {
    if (seq !== parseLink._seq) return;
    status.textContent = '';
    $('searchDetail').classList.add('hidden');
    out.classList.remove('hidden');
    renderSongs(out, [], String(e));
    toast(String(e), 'err');
  }
}

async function openSearchCard(idx) {
  const data = state.searchResultsData;
  if (!data || (data.kind !== 'album' && data.kind !== 'artist')) return;
  const it = data.items && data.items[Number(idx)];
  if (!it) return;
  const kind = data.kind, platform = data.platform;
  const detail = { kind, platform, info: it, songs: [], loading: true };
  state.searchDetail = detail;
  $('searchResults').classList.add('hidden');
  renderSearchDetail();
  const listEl = $('searchDetailList');
  renderSkeleton(listEl, 'song', 6);
  $('searchDetail').scrollIntoView({ behavior: 'smooth', block: 'start' });
  try {
    let res;
    if (kind === 'album') {
      res = platform === 'qq' ? await invoke('qq_album_detail', { mid: it.mid }) : await invoke('album_detail', { id: it.id });
    } else {
      res = platform === 'qq' ? await invoke('qq_artist_detail', { mid: it.mid }) : await invoke('artist_detail', { id: it.id });
    }
    if (state.searchDetail !== detail) return;
    const songs = (res && res.songs) || [];
    for (const s of songs) { if (s.source === 'qq') state.qqSongs.set(s.mid, s); else cacheSong(s); }
    detail.songs = songs;
    detail.info = Object.assign({}, it, res || {}, {
      pic: (res && res.pic) || it.pic || '',
      name: (res && res.name) || it.name || '',
      artist: (res && res.artist) || it.artist || '',
      alias: (res && res.alias) || it.alias || '',
      year: (res && res.year) || it.year || 0,
      album_count: (res && res.album_count) || it.album_count || 0,
      song_count: songs.length || (res && res.song_count) || it.song_count || 0,
    });
    detail.loading = false;
    renderSearchDetail();
  } catch (e) {
    if (state.searchDetail !== detail) return;
    detail.loading = false;
    detail.error = String(e);
    renderSearchDetail();
    toast(String(e), 'err');
  }
}

function renderSearchDetail() {
  const d = state.searchDetail;
  const panel = $('searchDetail'), listEl = $('searchDetailList');
  if (!panel || !listEl) return;
  if (!d) {
    panel.classList.add('hidden');
    const out = $('searchResults'); if (out) out.classList.remove('hidden');
    return;
  }
  panel.classList.remove('hidden');
  const it = d.info || {};
  const isAlbum = d.kind === 'album';
  const isPlaylist = d.kind === 'playlist';
  $('searchDetailTitle').textContent = it.name || (isAlbum ? tr('专辑') : isPlaylist ? tr('歌单') : tr('艺术家'));
  const cover = $('searchDetailCover');
  if (cover) {
    if (it.pic) { cover.src = it.pic; cover.style.display = ''; }
    else { cover.removeAttribute('src'); cover.style.display = 'none'; }
  }
  const metaBits = [];
  if (isPlaylist) {
    if (it.creator || it.artist) metaBits.push(tr('创建者：{name}', { name: it.creator || it.artist }));
    if (it.song_count) metaBits.push(tr('共 {n} 首', { n: it.song_count }));
  } else if (isAlbum) {
    if (it.artist) metaBits.push(tr('艺术家：{name}', { name: it.artist }));
    if (it.year) metaBits.push(tr('发行年份：{year}', { year: it.year }));
    if (it.song_count) metaBits.push(tr('共 {n} 首', { n: it.song_count }));
    if (it.company) metaBits.push(it.company);
  } else {
    if (it.alias) metaBits.push(it.alias);
    if (it.song_count) metaBits.push(tr('共 {n} 首歌曲', { n: it.song_count }));
    if (it.album_count) metaBits.push(tr('{n} 张专辑', { n: it.album_count }));
  }
  $('searchDetailMeta').textContent = metaBits.join(' · ');
  const desc = $('searchDetailDesc');
  if (desc) { desc.textContent = it.description || ''; desc.classList.toggle('hidden', !it.description); }
  const btn = $('searchDetailBatchBtn');
  if (btn) { btn.disabled = !!d.loading || !d.songs || !d.songs.length; }
  if (d.error) {
    state.lists['searchDetailList'] = [];
    listEl.className = 'song-list empty-state';
    listEl.textContent = d.error;
    return;
  }
  if (d.loading) return;
  renderSongs(listEl, d.songs, tr('暂无可下载歌曲'));
}
function closeSearchDetail() {
  state.searchDetail = null;
  const panel = $('searchDetail'); if (panel) panel.classList.add('hidden');
  const out = $('searchResults'); if (out) out.classList.remove('hidden');
}
function batchDownloadSearchDetail() {
  const d = state.searchDetail;
  if (!d || !d.songs || !d.songs.length) { toast(tr('没有可下载的歌曲'), 'err'); return; }
  const label = (d.info && d.info.name) || (d.kind === 'album' ? tr('专辑') : d.kind === 'playlist' ? tr('歌单') : tr('艺术家'));
  batchDownloadSongs(d.songs, label);
}

// ==================== Download ====================
const DOWNLOAD_CONCURRENCY = 3;
const DOWNLOAD_HISTORY_KEY = 'musichub.downloadHistory.v1';
const TASK_ICONS = {
  pause: '<morph-icon data-icon="pause" data-size="15" data-stroke="2"></morph-icon>',
  play: '<morph-icon data-icon="play" data-size="15" data-stroke="2"></morph-icon>',
  x: '<morph-icon data-icon="x" data-size="16" data-stroke="2"></morph-icon>',
  trash: '<morph-icon data-icon="trash-2" data-size="16" data-stroke="2"></morph-icon>',
  alert: '<morph-icon data-icon="circle-alert" data-size="15" data-stroke="2"></morph-icon>',
  check: '<morph-icon data-icon="circle-check" data-size="14" data-stroke="2"></morph-icon>',
  retry: '<morph-icon data-icon="rotate-cw" data-size="14" data-stroke="2"></morph-icon>',
};

function showDownloadDoneToast(song, res, batch) {
  const name = song.name || song.title || tr('未知歌曲');
  const folder = res && res.path ? String(res.path).replace(/[\\/][^\\/]*$/, '') : '';
  if (res && res.dir_fallback) {
    toast(tr('下载完成：{name}（原下载目录无效，已自动回退）', { name }), 'ok');
  } else if (folder && !batch) {
    toast(tr('下载完成：{name}（已保存到 {path}）', { name, path: folder }), 'ok');
  } else {
    toast(tr('下载完成：{name}', { name }), 'ok');
  }
}

function loadDownloadHistory() {
  if (state.tasksLoaded) return;
  state.tasksLoaded = true;
  try {
    const raw = JSON.parse(localStorage.getItem(DOWNLOAD_HISTORY_KEY) || '[]');
    if (!Array.isArray(raw)) return;
    const seen = new Set();
    for (const h of raw) {
      if (!h || !h.key || !h.title || seen.has(h.key)) continue;
      seen.add(h.key);
      const size = Number(h.size) || 0;
      state.tasks.push({
        key: h.key, source: h.source === 'qq' ? 'qq' : 'ne', songId: Number(h.songId) || 0, mid: h.mid || '',
        title: h.title, artist: h.artist || '', status: 'done', paused: false, cancelRequested: false,
        percent: 100, received: size, total: size, speed: 0, eta: 0,
        stage: '', retryMsg: '', msg: h.msg || '', path: h.path || '', label: h.label || '', size,
        warning: h.warning || '', degraded: !!h.degraded, batchId: '', batchLabel: '', number: null,
        completedAt: Number(h.completedAt) || Date.now(), createdAt: Number(h.completedAt) || Date.now(), order: 0, history: true,
      });
    }
  } catch (_) {}
}
function persistDownloadHistory() {
  try {
    const done = state.tasks.filter(t => t.status === 'done').sort((a, b) => (b.completedAt || 0) - (a.completedAt || 0)).slice(0, 300)
      .map(t => ({ key: t.key, source: t.source, songId: t.songId || 0, mid: t.mid || '', title: t.title, artist: t.artist || '', path: t.path || '', label: t.label || '', size: t.size || 0, warning: t.warning || '', degraded: !!t.degraded, msg: t.msg || '', completedAt: t.completedAt || 0 }));
    localStorage.setItem(DOWNLOAD_HISTORY_KEY, JSON.stringify(done));
  } catch (_) {}
}
const CONVERT_HISTORY_KEY = 'musichub.convertHistory.v1';
function loadConvertHistory() {
  try {
    const raw = JSON.parse(localStorage.getItem(CONVERT_HISTORY_KEY) || '[]');
    if (Array.isArray(raw)) {
      state.convert.history = raw.filter(h => h && h.id && h.name && (h.type === 'convert' || h.type === 'repair')).slice(0, 300);
    }
  } catch (_) { state.convert.history = []; }
}
function persistConvertHistory() {
  try { localStorage.setItem(CONVERT_HISTORY_KEY, JSON.stringify((state.convert.history || []).slice(0, 300))); } catch (_) {}
}
function findDoneTask(source, songId, mid) {
  if (source === 'qq') return state.tasks.find(t => t.status === 'done' && t.source === 'qq' && !!t.mid && t.mid === mid);
  return state.tasks.find(t => t.status === 'done' && t.source !== 'qq' && Number(t.songId) === Number(songId) && Number(songId) > 0);
}
function dropTask(task) {
  const i = state.tasks.indexOf(task);
  if (i >= 0) state.tasks.splice(i, 1);
  const qi = state.downloadQueue.indexOf(task.key);
  if (qi >= 0) state.downloadQueue.splice(qi, 1);
}
function resolveTask(task, result) {
  const r = task && task._resolve;
  if (task) task._resolve = null;
  if (r) r(result);
}
function enqueueSongTask(song, opts = {}) {
  const source = song && song.source === 'qq' ? 'qq' : 'ne';
  const songId = source === 'ne' ? (Number(song && song.id) || 0) : 0;
  const mid = source === 'qq' ? String((song && song.mid) || '') : '';
  if ((source === 'qq' && !mid) || (source === 'ne' && !songId)) { toast(tr('无效的歌曲'), 'err'); return null; }
  const already = findDoneTask(source, songId, mid);
  const order = ++taskSeq;
  const task = {
    key: `t${Date.now()}-${order}-${source}`, source, songId, mid,
    title: (song && song.name) || (source === 'qq' ? tr('QQ 歌曲 {mid}', { mid }) : tr('歌曲 {id}', { id: songId })),
    artist: (song && song.artist) || '',
    status: already ? 'confirm' : 'queued',
    paused: false, cancelRequested: false,
    percent: 0, received: 0, total: 0, speed: 0, eta: 0,
    stage: '', retryMsg: '', msg: '',
    path: '', label: '', size: 0, warning: '', degraded: false,
    prevPath: already ? (already.path || '') : '',
    batchId: opts.batchId || '', batchLabel: opts.batchLabel || '',
    number: (Number.isInteger(opts.number) ? opts.number : null),
    completedAt: 0, createdAt: Date.now(), order,
  };
  task._promise = new Promise((resolve) => { task._resolve = resolve; });
  state.tasks.unshift(task);
  if (already) {
    if (!state.confirmGroup) state.confirmGroup = { keys: [] };
    state.confirmGroup.keys.push(task.key);
  } else {
    state.downloadQueue.push(task.key);
  }
  renderTasks();
  if (!already) pumpDownloadQueue();
  return task;
}
function confirmReDownload(key) {
  const task = state.tasks.find(t => t.key === key);
  if (!task || task.status !== 'confirm') return;
  task.status = 'queued'; task.createdAt = Date.now(); task.order = ++taskSeq;
  if (state.confirmGroup) state.confirmGroup.keys = state.confirmGroup.keys.filter(k => k !== key);
  if (!state.downloadQueue.includes(key)) state.downloadQueue.push(key);
  renderTasks();
  pumpDownloadQueue();
}
function activeDownloadCount() {
  return state.tasks.filter(t => t.status === 'running' || t.status === 'queued').length;
}
function renderDownloadNav() {
  const nav = $('navDownloads'), text = $('navDownloadsText'), icon = $('navDownloadsIcon');
  if (!nav || !text) return;
  const dCount = activeDownloadCount();
  const cBusy = state.convert && state.convert.busy ? state.convert.mode : '';
  const cCount = cBusy === 'convert' ? Math.max(1, Number(state.convert.remaining) || 0) : 0;
  const rCount = cBusy === 'repair' ? Math.max(1, Number(state.convert.remaining) || 0) : 0;
  const total = dCount + cCount + rCount;
  const kinds = (dCount > 0 ? 1 : 0) + (cCount > 0 ? 1 : 0) + (rCount > 0 ? 1 : 0);
  nav.classList.remove('is-downloading');
  nav.classList.toggle('is-converting', total > 0);
  if (icon) { icon.dataset.icon = 'save'; setMorphIcon(icon, 'save', false); }
  if (total > 0) {
    if (kinds === 1) text.textContent = tr('剩余 {n} 首', { n: dCount || cCount || rCount });
    else text.textContent = tr('剩余 {d}/{c}/{r}', { d: dCount, c: cCount, r: rCount });
    const parts = [];
    if (dCount) parts.push(tr('下载 {n} 首', { n: dCount }));
    if (cCount) parts.push(tr('转码 {n} 项', { n: cCount }));
    if (rCount) parts.push(tr('补全 {n} 项', { n: rCount }));
    nav.title = parts.join(' · ');
  } else {
    text.textContent = tr('任务');
    nav.title = tr('任务');
  }
}
function runningTaskCount() { return state.tasks.filter(t => t.status === 'running').length; }
function pumpDownloadQueue() {
  while (runningTaskCount() < DOWNLOAD_CONCURRENCY) {
    let task = null;
    while (state.downloadQueue.length) {
      const k = state.downloadQueue.shift();
      const t = state.tasks.find(x => x.key === k);
      if (t && t.status === 'queued') { task = t; break; }
    }
    if (!task) break;
    runDownloadTask(task);
  }
  renderDownloadNav();
}
async function runDownloadTask(task) {
  if (!task || task.status !== 'queued') return;
  task.status = 'running'; task.paused = false; task.cancelRequested = false; task.stage = 'preparing'; task.retryMsg = ''; task.speed = 0; task.eta = 0; task.percent = 0; task.received = 0; task.total = 0;
  task.startedAt = Date.now();
  renderTasks();
  let result;
  try {
    const args = { taskKey: task.key };
    if (state.settings && state.settings.auto_number && Number.isInteger(task.number)) args.number = task.number;
    let res;
    if (task.source === 'qq') { args.mid = task.mid; res = await invoke('qq_download', args); }
    else { args.songId = task.songId; res = await invoke('download_song', args); }
    task.status = 'done'; task.percent = 100; task.paused = false; task.cancelRequested = false; task.speed = 0; task.eta = 0; task.stage = ''; task.retryMsg = ''; task.error = '';
    task.size = Number(res.size) || task.size || 0;
    task.received = task.size || task.received; task.total = task.size || task.total;
    task.label = res.label || res.quality || res.level || '';
    task.warning = res.warning || ''; task.degraded = !!res.degraded;
    task.transcoded = !!res.transcoded; task.format = res.format || '';
    task.path = res.path || ''; task.completedAt = Date.now(); task.history = false;
    task.msg = `${trQuality(task.label)}${task.degraded ? tr('（已自动降级）') : ''}${task.transcoded ? tr(' · 已转换为兼容格式') : ''} · ${fmtBytes(task.size)}${task.warning ? ' · ' + task.warning : ''}`;
    persistDownloadHistory();
    showDownloadDoneToast(task, res, !!task.batchId);
    result = { ok: true, res };
  } catch (e) {
    const msg = String(e);
    const cancelled = task.cancelRequested || msg.includes('已取消下载');
    if (cancelled) {
      dropTask(task);
      result = { ok: false, cancelled: true };
    } else {
      task.status = 'error'; task.paused = false; task.speed = 0; task.eta = 0; task.stage = ''; task.retryMsg = ''; task.msg = msg; task.error = msg;
      result = { ok: false, error: msg, diskFull: msg.includes('磁盘空间不足') };
      if (!task.batchId) {
        toast(tr('下载失败：{name} · {msg}', { name: task.title, msg }), 'err');
        showDownloadErrorSummary(tr('下载失败'), tr('该歌曲暂时无法下载，错误信息如下：'), [{ name: task.title, artist: task.artist || '', error: msg }]);
      }
    }
  }
  if (state.openTaskActions === task.key) state.openTaskActions = '';
  resolveTask(task, result);
  renderTasks();
  pumpDownloadQueue();
}
async function downloadSong(songId, opts = {}) {
  const song = state.songs.get(songId) || { id: songId, name: tr('歌曲 {id}', { id: songId }), artist: '' };
  return enqueueSingleDownload(song, opts);
}
async function enqueueSingleDownload(song, opts = {}) {
  const source = song && song.source === 'qq' ? 'qq' : 'ne';
  const busy = state.tasks.find(t => (t.status === 'queued' || t.status === 'running') && t.source === source && (source === 'qq' ? t.mid === song.mid : Number(t.songId) === Number(song.id)));
  if (busy) { toast(tr('该歌曲正在下载中，请稍候'), 'err'); return { ok: false, duplicate: true }; }
  const pending = state.tasks.find(t => t.status === 'confirm' && t.source === source && (source === 'qq' ? t.mid === song.mid : Number(t.songId) === Number(song.id)));
  if (pending) {
    toast(tr('该歌曲已经下载过，请在「下载」中确认是否再次下载'));
    switchView('downloads');
    switchTaskTab('download');
    return { ok: false, pendingConfirm: true };
  }
  const t = enqueueSongTask(song, { batchId: '', number: null });
  if (!t) return { ok: false, duplicate: true };
  if (t.status === 'confirm') {
    toast(tr('《{name}》已经下载过，请在「下载」中确认是否再次下载', { name: t.title }));
    switchView('downloads');
    switchTaskTab('download');
  } else {
    toast(tr('开始下载：{name}', { name: t.title }));
  }
  return t._promise;
}
async function togglePauseTask(key) {
  const task = state.tasks.find(t => t.key === key);
  if (!task || task.status !== 'running') return;
  const next = !task.paused;
  task.paused = next;
  task.retryMsg = next ? tr('正在暂停…') : tr('正在继续…');
  if (next) { task.speed = 0; task.eta = 0; }
  renderTasks();
  try {
    const res = await invoke('pause_download', { taskKey: key, paused: next });
    if ((!res || !res.ok) && task.status === 'running' && task.paused === next) {
      task.paused = !next; task.retryMsg = ''; renderTasks();
    }
  } catch (e) {
    if (task.status === 'running' && task.paused === next) { task.paused = !next; task.retryMsg = ''; renderTasks(); toast(String(e), 'err'); }
  }
}
async function cancelTask(key) {
  const task = state.tasks.find(t => t.key === key);
  if (!task) return;
  if (state.openTaskActions === key) state.openTaskActions = '';
  if (task.status === 'done') return;
  if (task.status === 'running') {
    task.cancelRequested = true; task.retryMsg = tr('正在取消…'); task.speed = 0; task.eta = 0;
    renderTasks();
    try {
      const res = await invoke('cancel_download', { taskKey: key });
      if ((!res || !res.ok) && task.status === 'running') {
        task.cancelRequested = false; task.retryMsg = ''; renderTasks();
      }
    } catch (_) {
      if (task.status === 'running') { task.cancelRequested = false; task.retryMsg = ''; renderTasks(); }
    }
    return;
  }
  // queued / confirm / error tasks are removed immediately
  dropTask(task);
  if (state.confirmGroup) state.confirmGroup.keys = state.confirmGroup.keys.filter(k => k !== key);
  resolveTask(task, { ok: false, cancelled: true });
  renderTasks();
  pumpDownloadQueue();
}
function retryTask(key) {
  const task = state.tasks.find(t => t.key === key);
  if (!task || task.status !== 'error') return;
  task.status = 'queued'; task.msg = ''; task.error = ''; task.percent = 0; task.received = 0; task.total = 0; task.speed = 0; task.eta = 0; task.retryMsg = ''; task.paused = false; task.cancelRequested = false; task.createdAt = Date.now(); task.order = ++taskSeq;
  task._promise = new Promise((resolve) => { task._resolve = resolve; });
  if (!state.downloadQueue.includes(key)) state.downloadQueue.push(key);
  renderTasks();
  pumpDownloadQueue();
}
async function deleteTaskFileIfNeeded(task) {
  if (!(state.settings && state.settings.delete_file_on_record_remove !== false)) return true;
  if (!task || !task.path) return true;
  try { await invoke('delete_download_file', { path: task.path }); return true; }
  catch (e) { toast(tr('删除歌曲文件失败：{err}', { err: String(e) }), 'err'); return false; }
}
async function removeTask(key) {
  const task = state.tasks.find(t => t.key === key);
  if (!task || task.status !== 'done') return;
  const delFile = !!(state.settings && state.settings.delete_file_on_record_remove !== false && task.path);
  if (!(await deleteTaskFileIfNeeded(task))) return;
  dropTask(task);
  if (state.openTaskActions === key) state.openTaskActions = '';
  persistDownloadHistory();
  renderTasks();
  toast(delFile ? tr('已删除记录与歌曲文件：{name}', { name: task.title }) : tr('已从下载列表移除：{name}', { name: task.title }));
}
function switchTaskTab(tab) {
  state.taskTab = ['download', 'convert', 'repair', 'done'].includes(tab) ? tab : 'download';
  if (state.taskTab === 'convert' || state.taskTab === 'repair') state.convert.mode = state.taskTab;
  state.openTaskActions = '';
  renderTasks();
  if (state.taskTab === 'convert' || state.taskTab === 'repair') renderConvertPage();
}
async function clearActiveTasks() {
  const active = state.tasks.filter(t => t.status !== 'done');
  if (!active.length) return;
  const pending = active.filter(t => t.status === 'running' || t.status === 'queued' || t.status === 'confirm').length;
  if (pending) {
    const ok = await askConfirm(tr('有 {n} 个下载中或待确认的任务，清空后将取消这些下载并移除记录，确定继续吗？', { n: pending }), tr('清空下载中'));
    if (!ok) return;
  }
  state.downloadQueue = [];
  if (state.confirmGroup) state.confirmGroup = null;
  const keepDone = state.tasks.filter(t => t.status === 'done');
  const keepRunning = [];
  for (const t of active) {
    if (t.status === 'running') {
      t.cancelRequested = true; t.retryMsg = tr('正在取消…'); t.speed = 0; t.eta = 0;
      keepRunning.push(t);
      invoke('cancel_download', { taskKey: t.key }).catch(() => {});
    } else {
      resolveTask(t, { ok: false, cancelled: true });
    }
  }
  state.tasks = keepDone.concat(keepRunning);
  state.openTaskActions = '';
  renderTasks();
  renderDownloadNav();
}
async function clearCompletedTasks() {
  const done = state.tasks.filter(t => t.status === 'done');
  const hist = (state.convert.history || []).slice();
  if (!done.length && !hist.length) return;
  const delFile = !(state.settings && state.settings.delete_file_on_record_remove === false);
  const anyPaths = done.some(t => !!t.path) || hist.some(h => !!h.path);
  if (delFile && anyPaths) {
    const ok = await askConfirm(tr('将清空 {n} 条已完成任务记录，并同时删除对应音频文件（不会删除歌词文件），确定继续吗？', { n: done.length + hist.length }), tr('清空已完成'));
    if (!ok) return;
  }
  let removed = 0, failed = 0;
  for (const t of done) {
    if (delFile && t.path) {
      try { await invoke('delete_download_file', { path: t.path }); }
      catch (_) { failed++; continue; }
    }
    dropTask(t);
    removed++;
  }
  const keepHist = [];
  for (const h of hist) {
    if (delFile && h.path) {
      try { await invoke('delete_download_file', { path: h.path }); }
      catch (_) { failed++; keepHist.push(h); continue; }
    }
    removed++;
  }
  state.convert.history = keepHist;
  persistConvertHistory();
  if (state.openTaskActions) state.openTaskActions = '';
  persistDownloadHistory();
  renderTasks();
  if (failed) toast(tr('已清空 {ok} 条，{failed} 条因文件删除失败已保留', { ok: removed, failed }), 'err');
  else toast(tr('已清空已完成任务'));
}
async function removeConvertHistory(id) {
  const h = (state.convert.history || []).find(x => String(x.id) === String(id));
  if (!h) return;
  const delFile = !(state.settings && state.settings.delete_file_on_record_remove === false);
  if (delFile && h.path) {
    try { await invoke('delete_download_file', { path: h.path }); }
    catch (e) { toast(tr('删除歌曲文件失败：{err}', { err: String(e) }), 'err'); return; }
  }
  state.convert.history = (state.convert.history || []).filter(x => String(x.id) !== String(id));
  persistConvertHistory();
  renderTasks();
  toast(delFile && h.path ? tr('已删除记录与歌曲文件：{name}', { name: h.name || '' }) : tr('已从已完成任务移除：{name}', { name: h.name || '' }));
}
async function clearCurrentTaskTab() {
  if (state.taskTab === 'done') return clearCompletedTasks();
  if (state.taskTab === 'download') return clearActiveTasks();
  return undefined;
}
function onTaskCardClick(event, key) {
  if (event && event.target && event.target.closest && event.target.closest('button')) return;
  if (!(lastPointerType === 'touch' || isTouchUi())) return;
  state.openTaskActions = state.openTaskActions === key ? '' : key;
  renderTasks();
}
function renderActiveTaskCard(t) {
  const open = state.openTaskActions === t.key;
  const confirm = t.status === 'confirm';
  const running = t.status === 'running';
  const queued = t.status === 'queued';
  const error = t.status === 'error';
  const paused = running && t.paused;
  const cls = `task-card ${t.status}${open ? ' actions-open' : ''}${paused ? ' paused' : ''}${t.cancelRequested ? ' cancelling' : ''}`;
  let info = '';
  if (confirm) {
    info = `<div class="task-confirm-msg">${TASK_ICONS.alert}<span>${tr('该歌曲已经下载过，是否再次下载？')}</span>${t.prevPath ? `<span class="task-prev-path">${esc(t.prevPath)}</span>` : ''}</div>`;
  } else if (error) {
    info = `<div class="task-msg err">${esc(t.msg || tr('下载失败'))}</div>`;
  } else if (queued) {
    info = `<div class="task-msg">${tr('排队等待下载…')}</div>`;
  } else if (running) {
    const prog = (t.total || t.received) ? `${fmtBytesCompact(t.received)}/${t.total ? fmtBytesCompact(t.total) : '?'}` : '';
    const bits = [];
    if (prog) bits.push(`<span class="task-bytes">${prog}</span>`);
    if (t.cancelRequested) bits.push(`<span class="task-state">${tr('正在取消…')}</span>`);
    else if (paused) bits.push(`<span class="task-state paused">${t.retryMsg || tr('已暂停')}</span>`);
    else if (t.retryMsg) bits.push(`<span class="task-state retry">${esc(t.retryMsg)}</span>`);
    else {
      if (t.speed > 0) bits.push(`<span class="task-speed">${fmtSpeed(t.speed)}</span>`);
      if (t.eta > 0) bits.push(`<span class="task-eta">${tr('剩余 {time}', { time: fmtEta(t.eta) })}</span>`);
      if (!prog && !t.speed) bits.push(`<span class="task-state">${tr('正在获取下载链接…')}</span>`);
    }
    info = `<div class="task-metrics">${bits.join('')}</div>`;
  }
  const pct = error ? 0 : Math.max(0, Math.min(100, Math.round(t.percent || 0)));
  const pctText = confirm ? tr('待确认') : queued ? tr('排队中') : error ? tr('失败') : paused ? tr('已暂停') : `${pct}%`;
  let actions = '';
  if (running) {
    const pTitle = t.paused ? tr('继续') : tr('暂停');
    actions += `<button type="button" class="task-action-btn task-pause-btn${t.paused ? ' active' : ''}" onclick="event.stopPropagation();togglePauseTask('${esc(t.key)}')" title="${pTitle}" aria-label="${pTitle}" ${t.cancelRequested ? 'disabled' : ''}>${t.paused ? TASK_ICONS.play : TASK_ICONS.pause}</button>`;
  }
  actions += `<button type="button" class="task-action-btn task-cancel-btn" onclick="event.stopPropagation();cancelTask('${esc(t.key)}')" title="${tr('取消')}" aria-label="${tr('取消')}">${TASK_ICONS.x}</button>`;
  const confirmBtn = confirm ? `<button type="button" class="btn btn-warn btn-sm task-confirm-btn" onclick="event.stopPropagation();confirmReDownload('${esc(t.key)}')">${tr('确认下载')}</button>` : '';
  const retryBtn = error ? `<button type="button" class="btn btn-ghost btn-sm task-retry-btn" onclick="event.stopPropagation();retryTask('${esc(t.key)}')">${TASK_ICONS.retry}<span>${tr('重试')}</span></button>` : '';
  const bar = (confirm || error) ? '' : `<div class="progress"><i style="width:${queued ? 0 : pct}%"></i></div>`;
  return `<div class="${cls}" data-task-key="${esc(t.key)}" onclick="onTaskCardClick(event,'${esc(t.key)}')">
    <div class="task-row">
      <div class="task-main">
        <div class="task-title"><span class="task-title-text">${esc(t.title)}</span>${t.artist ? `<span class="task-artist">${esc(t.artist)}</span>` : ''}</div>
        ${info}
      </div>
      <div class="task-right">
        <span class="task-pct">${pctText}</span>
        ${confirmBtn}${retryBtn}
        <span class="task-actions">${actions}</span>
      </div>
    </div>
    ${bar}
  </div>`;
}
function renderDoneTaskCard(t) {
  const open = state.openTaskActions === t.key;
  const folder = t.path ? String(t.path).replace(/[\\/][^\\/]*$/, '') : '';
  const openBtn = folder ? `<button type="button" class="task-link" onclick="event.stopPropagation();openFolderPath(this.dataset.folder)" data-folder="${esc(folder)}">${tr('打开文件夹')}</button>` : '';
  const when = fmtDateTime(t.completedAt);
  const msg = t.msg || `${trQuality(t.label || '')}${t.size ? ' · ' + fmtBytes(t.size) : ''}`;
  return `<div class="task-card done${open ? ' actions-open' : ''}" data-task-key="${esc(t.key)}" onclick="onTaskCardClick(event,'${esc(t.key)}')">
    <div class="task-row">
      <div class="task-main">
        <div class="task-title"><span class="task-title-text">${esc(t.title)}</span><span class="task-type-badge download"><morph-icon data-icon="download" data-size="11" data-stroke="2"></morph-icon><span>${esc(tr('下载'))}</span></span>${t.artist ? `<span class="task-artist">${esc(t.artist)}</span>` : ''}</div>
        <div class="task-msg">${esc(msg)}</div>
        <div class="task-path">${t.path ? `<span class="task-path-text">${esc(t.path)}</span>` : ''}${openBtn}${when ? `<span class="task-when">${esc(when)}</span>` : ''}</div>
      </div>
      <div class="task-right">
        <span class="task-done-badge">${TASK_ICONS.check}<span>${tr('已下载')}</span></span>
        <span class="task-actions">
          <button type="button" class="task-action-btn task-trash-btn" onclick="event.stopPropagation();removeTask('${esc(t.key)}')" title="${tr('移出列表')}" aria-label="${tr('移出列表')}">${TASK_ICONS.trash}</button>
        </span>
      </div>
    </div>
  </div>`;
}
let tasksRenderTimer = null;
function scheduleRenderTasks() {
  if (state.taskHoldRender) { state.taskRenderPending = true; return; }
  if (tasksRenderTimer) return;
  tasksRenderTimer = setTimeout(() => {
    tasksRenderTimer = null;
    if (state.taskHoldRender) { state.taskRenderPending = true; return; }
    renderTasks();
  }, 90);
}
function renderTasks() {
  const activeEl = $('downloadActiveList'), doneEl = $('completedTaskList');
  if (!activeEl || !doneEl) return;
  if (state.openTaskActions && !state.tasks.some(t => t.key === state.openTaskActions)) state.openTaskActions = '';
  const active = state.tasks.filter(t => t.status !== 'done').sort((a, b) => (a.order || 0) - (b.order || 0));
  const done = state.tasks.filter(t => t.status === 'done').sort((a, b) => (b.completedAt || 0) - (a.completedAt || 0));
  const running = active.filter(t => t.status === 'running').length;
  const queued = active.filter(t => t.status === 'queued').length;
  const confirming = active.filter(t => t.status === 'confirm').length;
  const failed = active.filter(t => t.status === 'error').length;
  const sub = $('downloadSub');
  if (sub) {
    const parts = [];
    if (running) parts.push(tr('正在下载 {n} 首', { n: running }));
    if (queued) parts.push(tr('排队 {n} 首', { n: queued }));
    if (confirming) parts.push(tr('待确认 {n} 首', { n: confirming }));
    if (failed) parts.push(tr('失败 {n} 首', { n: failed }));
    sub.textContent = parts.length ? parts.join(' · ') : tr('实时显示下载进度');
  }
  const tc = $('taskDownloadCount'); if (tc) tc.textContent = String(active.length);
  const completedTotal = done.length + (state.convert.history || []).length;
  const dc = $('taskDoneCount'); if (dc) dc.textContent = String(completedTotal);
  if (active.length) { activeEl.className = 'task-list'; activeEl.innerHTML = active.map(renderActiveTaskCard).join(''); }
  else { activeEl.className = 'task-list empty-state'; activeEl.textContent = tr('暂无下载任务'); }
  initMorphIcons(activeEl);
  renderCompletedTasks();
  const tab = state.taskTab || 'download';
  document.querySelectorAll('#taskTabs .task-tab').forEach(b => b.classList.toggle('active', b.dataset.taskTab === tab));
  const paneDownload = $('tasksPane-download'), paneDone = $('tasksPane-done'), paneTools = $('tasksPane-tools');
  if (paneDownload) paneDownload.classList.toggle('hidden', tab !== 'download');
  if (paneDone) paneDone.classList.toggle('hidden', tab !== 'done');
  if (paneTools) paneTools.classList.toggle('hidden', !(tab === 'convert' || tab === 'repair'));
  const clearBtn = $('clearTasksBtn'); const clearTxt = $('clearTasksBtnText');
  const showClear = tab === 'download' || tab === 'done';
  if (clearBtn) {
    clearBtn.classList.toggle('hidden', !showClear);
    clearBtn.disabled = tab === 'done' ? completedTotal === 0 : active.length === 0;
  }
  if (clearTxt) clearTxt.textContent = tab === 'done' ? tr('清空已完成') : tr('清空下载中');
  renderDownloadNav();
  if (tab === 'convert' || tab === 'repair') renderConvertRunState();
}
function renderConvertHistoryCard(h) {
  const folder = h.path ? String(h.path).replace(/[\\/][^\\/]*$/, '') : '';
  const openBtn = folder ? `<button type="button" class="task-link" onclick="event.stopPropagation();openFolderPath(this.dataset.folder)" data-folder="${esc(folder)}">${tr('打开文件夹')}</button>` : '';
  const when = fmtDateTime(h.completedAt);
  const isRepair = h.type === 'repair';
  const label = isRepair ? tr('补全') : tr('转码');
  const icon = isRepair ? 'file-audio' : 'wrench';
  return `<div class="task-card done" data-history-id="${esc(h.id)}">
    <div class="task-row">
      <div class="task-main">
        <div class="task-title"><span class="task-title-text">${esc(h.name || '')}</span><span class="task-type-badge ${isRepair ? 'repair' : 'convert'}"><morph-icon data-icon="${icon}" data-size="11" data-stroke="2"></morph-icon><span>${esc(label)}</span></span></div>
        <div class="task-msg">${esc(h.detail || '')}</div>
        <div class="task-path">${h.path ? `<span class="task-path-text">${esc(h.path)}</span>` : ''}${openBtn}${when ? `<span class="task-when">${esc(when)}</span>` : ''}</div>
      </div>
      <div class="task-right">
        <span class="task-done-badge">${TASK_ICONS.check}<span>${esc(tr('已完成'))}</span></span>
        <span class="task-actions">
          <button type="button" class="task-action-btn task-trash-btn" onclick="event.stopPropagation();removeConvertHistory('${esc(h.id)}')" title="${esc(tr('移除'))}" aria-label="${esc(tr('移除'))}">${TASK_ICONS.trash}</button>
        </span>
      </div>
    </div>
  </div>`;
}
function renderCompletedTasks() {
  const el = $('completedTaskList');
  if (!el) return;
  const done = state.tasks.filter(t => t.status === 'done').sort((a, b) => (b.completedAt || 0) - (a.completedAt || 0));
  const hist = (state.convert.history || []).slice().sort((a, b) => (b.completedAt || 0) - (a.completedAt || 0));
  if (!done.length && !hist.length) {
    el.className = 'task-list empty-state';
    el.textContent = tr('暂无已完成任务');
    return;
  }
  const items = [];
  for (const t of done) items.push({ ts: t.completedAt || 0, html: renderDoneTaskCard(t) });
  for (const h of hist) items.push({ ts: h.completedAt || 0, html: renderConvertHistoryCard(h) });
  items.sort((a, b) => b.ts - a.ts);
  el.className = 'task-list';
  el.innerHTML = items.map(x => x.html).join('');
  initMorphIcons(el);
}

// ==================== Convert & Repair ====================
const CONVERT_FORMAT_VALUES = ['mp3', 'flac', 'm4a', 'ogg', 'wav'];
const CONVERT_SR_VALUES = ['source', '32000', '44100', '48000', '96000', '192000'];
const CONVERT_BR_VALUES = ['source', '128', '160', '192', '256', '320'];
const CONVERT_CH_VALUES = ['original', 'stereo', 'mono'];
const REPAIR_QUALITY_VALUES = ['default', 'standard', 'exhigh', 'lossless', 'hires', 'jyeffect', 'sky', 'jymaster', 'dolby'];

function convertBaseName(p) { return String(p || '').split(/[\\/]/).pop() || String(p || ''); }

function convertAudioSummary(info) {
  if (!info) return '';
  const bits = [];
  if (info.container) bits.push(info.container);
  if (info.codec) bits.push(info.codec);
  if (info.sample_rate) bits.push(`${info.sample_rate} Hz`);
  if (info.channels) bits.push(`${info.channels} ${tr('声道')}`);
  if (info.bitrate_kbps) bits.push(`${info.bitrate_kbps} kbps`);
  bits.push(info.lossless ? tr('无损') : tr('有损'));
  if (info.comment) bits.push(tr('备注：{comment}', { comment: String(info.comment).slice(0, 40) }));
  return bits.join(' · ');
}

function renderConvertFileList() {
  const el = $('convertFileList');
  if (!el) return;
  const files = state.convert.files || [];
  if (!files.length) {
    el.className = 'convert-file-list empty-state';
    el.textContent = tr('尚未导入音频文件');
    return;
  }
  el.className = 'convert-file-list';
  el.innerHTML = files.map(f => {
    let meta = '';
    if (f.status === 'probing') meta = tr('正在解析音频信息…');
    else if (f.status === 'error' && !f.info) meta = tr('无法读取：{err}', { err: f.error || '' });
    else if (f.info) meta = convertAudioSummary(f.info);
    let badge = '';
    const id = f.info && f.info.netease_id;
    if (f.status === 'done') badge = `<span class="convert-file-id ok">${esc(tr('已处理'))}</span>`;
    else if (f.status === 'failed') badge = `<span class="convert-file-id">${esc(tr('失败'))}</span>`;
    else if (f.status === 'working') badge = `<span class="convert-file-id">${esc(tr('处理中…'))}</span>`;
    else badge = `<span class="convert-file-id${id ? ' ok' : ''}">${esc(id ? tr('歌曲 ID：{id}', { id }) : tr('无网易云 ID'))}</span>`;
    return `<div class="convert-file-row" data-file-id="${f.id}">
      <div class="convert-file-main">
        <div class="convert-file-name">${esc(f.name)}${badge}</div>
        <div class="convert-file-meta">${esc(meta)}</div>
      </div>
      <button type="button" class="btn btn-ghost btn-sm convert-file-remove" onclick="convertRemoveFile(${f.id})" title="${esc(tr('移除'))}" aria-label="${esc(tr('移除'))}" ${state.convert.busy ? 'disabled' : ''}><morph-icon data-icon="x" data-size="14" data-stroke="2"></morph-icon></button>
    </div>`;
  }).join('');
  initMorphIcons(el);
}

function renderConvertResults() {
  const el = $('convertResults');
  if (!el) return;
  const results = state.convert.results || [];
  if (!results.length) { el.innerHTML = ''; return; }
  el.innerHTML = results.map(r => {
    const cls = r.status === 'ok' ? 'ok' : r.status === 'err' ? 'err' : 'running';
    return `<div class="convert-result-row ${cls}"><div style="min-width:0;flex:1">
      <div class="convert-result-name">${esc(r.name)}</div>
      <div class="convert-result-detail">${esc(r.detail || '')}</div>
    </div></div>`;
  }).join('');
}

function convertQuickMetaDeps() {
  const meta = $('cvMetaWrite'); const hq = $('cvHqCover');
  if (meta && hq) hq.disabled = !meta.checked;
}

const MIRROR_CONTROL_MAP = {
  setMetadataWrite: { key: 'metadata_write', kind: 'chk' }, setRepairMetaWrite: { key: 'metadata_write', kind: 'chk' }, cvMetaWrite: { key: 'metadata_write', kind: 'chk' },
  setHqCover: { key: 'hq_cover', kind: 'chk' }, setRepairHqCover: { key: 'hq_cover', kind: 'chk' }, cvHqCover: { key: 'hq_cover', kind: 'chk' },
  setLyricsSidecar: { key: 'lyrics_sidecar', kind: 'chk' }, setRepairLyricsSidecar: { key: 'lyrics_sidecar', kind: 'chk' }, cvLyricsSidecar: { key: 'lyrics_sidecar', kind: 'chk' },
  setLyricsEmbed: { key: 'lyrics_embed', kind: 'chk' }, setRepairLyricsEmbed: { key: 'lyrics_embed', kind: 'chk' }, cvLyricsEmbed: { key: 'lyrics_embed', kind: 'chk' },
  setLyricsTranslation: { key: 'lyrics_translation', kind: 'val' }, setRepairLyricsTranslation: { key: 'lyrics_translation', kind: 'val' }, cvLyricsTranslation: { key: 'lyrics_translation', kind: 'val' },
};
function syncMetadataLyricsMirrors(s) {
  s = s || state.settings || {};
  const pairs = [
    ['metadata_write', s.metadata_write !== false, 'chk', ['setMetadataWrite', 'setRepairMetaWrite', 'cvMetaWrite']],
    ['hq_cover', s.hq_cover === true, 'chk', ['setHqCover', 'setRepairHqCover', 'cvHqCover']],
    ['lyrics_sidecar', s.lyrics_sidecar !== false, 'chk', ['setLyricsSidecar', 'setRepairLyricsSidecar', 'cvLyricsSidecar']],
    ['lyrics_embed', s.lyrics_embed === true, 'chk', ['setLyricsEmbed', 'setRepairLyricsEmbed', 'cvLyricsEmbed']],
    ['lyrics_translation', ['classic', 'standard', 'none'].includes(s.lyrics_translation) ? s.lyrics_translation : 'none', 'val', ['setLyricsTranslation', 'setRepairLyricsTranslation', 'cvLyricsTranslation']],
  ];
  for (const [, v, kind, ids] of pairs) {
    for (const id of ids) {
      const el = $(id); if (!el) continue;
      if (kind === 'chk') el.checked = !!v; else el.value = v;
    }
  }
  convertQuickMetaDeps();
  syncSettingsDependencies();
}
function handleMirrorControlChange(sourceId) {
  const info = MIRROR_CONTROL_MAP[sourceId];
  if (!info) return false;
  const el = $(sourceId); if (!el) return false;
  const v = info.kind === 'chk' ? !!el.checked : el.value;
  const s = state.settings || (state.settings = {});
  s[info.key] = v;
  syncMetadataLyricsMirrors(s);
  autoSaveSettings(true);
  return true;
}
function syncOutputDirControls(dir) {
  const v = String(dir || '');
  for (const id of ['setConvertOutputDir', 'cvOutputDir']) {
    const el = $(id); if (el) el.value = v;
  }
}
async function pickConvertOutputDir() {
  const cur = (state.settings && state.settings.convert_output_dir) || '';
  try {
    const dir = await invoke('pick_folder', { defaultPath: cur || null, title: tr('选择输出文件夹') });
    if (!dir) return;
    state.settings = state.settings || {};
    state.settings.convert_output_dir = dir;
    syncOutputDirControls(dir);
    await autoSaveSettings(true);
  } catch (e) { toast(String(e), 'err'); }
}
function clearConvertOutputDir() {
  state.settings = state.settings || {};
  state.settings.convert_output_dir = '';
  syncOutputDirControls('');
  autoSaveSettings(true);
}
function syncConvertQuickSettings() {
  if (!$('cvFormat')) return;
  const s = state.settings || {};
  const set = (id, v) => { const el = $(id); if (!el) return; if (el.type === 'checkbox') el.checked = !!v; else el.value = v; };
  const has = (id, v) => { const el = $(id); return el && [...el.options].some(o => o.value === v); };
  set('cvFormat', CONVERT_FORMAT_VALUES.includes(s.convert_format) ? s.convert_format : 'mp3');
  set('cvSampleRate', CONVERT_SR_VALUES.includes(s.convert_sample_rate) ? s.convert_sample_rate : 'source');
  set('cvBitrate', CONVERT_BR_VALUES.includes(s.convert_bitrate) ? s.convert_bitrate : 'source');
  set('cvChannels', CONVERT_CH_VALUES.includes(s.convert_channels) ? s.convert_channels : 'original');
  set('cvKeepMetadata', s.convert_keep_metadata !== false);
  set('cvKeepCover', s.convert_keep_cover !== false);
  set('cvKeepLyrics', s.convert_keep_lyrics !== false);
  set('cvRepairQuality', has('cvRepairQuality', s.repair_quality) ? s.repair_quality : 'default');
  syncMetadataLyricsMirrors(s);
  syncOutputDirControls(s.convert_output_dir || '');
  updateConvertConstraints();
  renderConvertRunState();
}

function readConvertOptionsFromControls() {
  const val = (id) => $(id) ? $(id).value : 'source';
  return {
    format: val('cvFormat') || 'mp3',
    sampleRate: val('cvSampleRate') === 'source' ? null : val('cvSampleRate'),
    bitrate: val('cvBitrate') === 'source' ? null : val('cvBitrate'),
    channels: val('cvChannels') || 'original',
    keepMetadata: $('cvKeepMetadata') ? $('cvKeepMetadata').checked : true,
    keepCover: $('cvKeepCover') ? $('cvKeepCover').checked : true,
    keepLyrics: $('cvKeepLyrics') ? $('cvKeepLyrics').checked : true,
  };
}

function updateConvertConstraints() {
  const files = state.convert.files || [];
  const infos = files.map(f => f.info).filter(Boolean);
  const hasFiles = files.length > 0;
  const hasInfo = infos.length > 0;
  const probing = files.some(f => f.status === 'probing');
  const srs = infos.map(i => Number(i.sample_rate) || 0).filter(v => v > 0);
  const brs = infos.map(i => Number(i.bitrate_kbps) || 0).filter(v => v > 0);
  const minSr = srs.length ? Math.min(...srs) : 0;
  const minBr = brs.length ? Math.min(...brs) : 0;
  const hasLossy = infos.some(i => !i.lossless);
  const allLossless = hasInfo && !hasLossy;

  const fmt = $('cvFormat');
  if (fmt) {
    [...fmt.options].forEach(o => {
      const dis = hasFiles && hasInfo && (o.value === 'flac' || o.value === 'wav') && hasLossy;
      o.disabled = !!dis;
    });
    if (fmt.selectedOptions[0] && fmt.selectedOptions[0].disabled) fmt.value = 'mp3';
  }
  const chosenFmt = fmt ? fmt.value : 'mp3';
  const sr = $('cvSampleRate');
  if (sr) {
    [...sr.options].forEach(o => {
      if (o.value === 'source') { o.disabled = false; return; }
      const v = Number(o.value);
      let dis = hasInfo && minSr > 0 && v > minSr;
      if (chosenFmt === 'mp3' && ![32000, 44100, 48000].includes(v)) dis = true;
      o.disabled = !!dis;
    });
    if (sr.selectedOptions[0] && sr.selectedOptions[0].disabled) sr.value = 'source';
  }
  const br = $('cvBitrate');
  if (br) {
    const noBr = chosenFmt === 'flac' || chosenFmt === 'wav';
    br.disabled = noBr;
    [...br.options].forEach(o => {
      if (o.value === 'source') { o.disabled = false; return; }
      const v = Number(o.value);
      o.disabled = hasInfo && minBr > 0 && v > minBr;
    });
    if (noBr || (br.selectedOptions[0] && br.selectedOptions[0].disabled)) br.value = 'source';
  }
  const hint = $('convertConstraintHint');
  if (hint) {
    if (!hasFiles) hint.textContent = tr('请先导入音频文件；转码选项会根据本批音频的最低源质量动态限制。');
    else if (!hasInfo || probing) hint.textContent = tr('正在解析音频信息…');
    else if (hasFiles && files.some(f => f.status === 'error' && !f.info)) hint.textContent = tr('部分文件无法读取，将跳过这些文件；其余文件按最低源质量限制选项。');
    else {
      const kind = allLossless ? tr('无损') : tr('含压缩音频');
      hint.textContent = tr('本批最低源质量：{sr} Hz · {br} kbps · {kind}；高于最低源质量的格式 / 采样率 / 比特率已置灰不可选。', {
        sr: minSr || '—', br: minBr || '—', kind,
      });
    }
  }
}

function renderConvertRunState() {
  const busy = state.convert.busy;
  const btn = $('convertRunBtn');
  if (btn) btn.disabled = busy;
  const txt = $('convertRunBtnText');
  if (txt) txt.textContent = state.convert.mode === 'repair' ? tr('开始补全信息') : tr('开始转码');
  const icon = $('convertRunIcon');
  if (icon) {
    const nextIcon = state.convert.mode === 'repair' ? 'file-audio' : 'wrench';
    icon.dataset.icon = nextIcon;
    setMorphIcon(icon, nextIcon, false);
  }
  const hint = $('convertRunHint');
  if (hint) hint.textContent = state.convert.mode === 'repair'
    ? tr('读取备注中的网易云歌曲 ID，按全新下载音质重新下载并补齐信息')
    : tr('按所选格式与参数转码输出，不会高于最低源质量');
}

function setConvertMode(mode, silent = false) {
  state.convert.mode = mode === 'repair' ? 'repair' : 'convert';
  if (state.taskTab === 'convert' || state.taskTab === 'repair') state.taskTab = state.convert.mode;
  const cp = $('convertModePanel-convert'), rp = $('convertModePanel-repair');
  if (cp) cp.classList.toggle('hidden', state.convert.mode !== 'convert');
  if (rp) rp.classList.toggle('hidden', state.convert.mode !== 'repair');
  renderConvertRunState();
}

function renderConvertPage() {
  if (!$('cvFormat')) return;
  syncConvertQuickSettings();
  setConvertMode(state.convert.mode, true);
  renderConvertFileList();
  renderConvertResults();
  renderConvertRunState();
}

async function commitQuickSettings() {
  if (!$('cvFormat')) return;
  updateConvertConstraints();
  const s = state.settings || (state.settings = {});
  const val = (id, fb) => $(id) ? $(id).value : fb;
  const chk = (id, fb) => $(id) ? $(id).checked : fb;
  s.convert_format = CONVERT_FORMAT_VALUES.includes(val('cvFormat', 'mp3')) ? val('cvFormat', 'mp3') : 'mp3';
  s.convert_sample_rate = CONVERT_SR_VALUES.includes(val('cvSampleRate', 'source')) ? val('cvSampleRate', 'source') : 'source';
  s.convert_bitrate = CONVERT_BR_VALUES.includes(val('cvBitrate', 'source')) ? val('cvBitrate', 'source') : 'source';
  s.convert_channels = CONVERT_CH_VALUES.includes(val('cvChannels', 'original')) ? val('cvChannels', 'original') : 'original';
  s.convert_keep_metadata = chk('cvKeepMetadata', true);
  s.convert_keep_cover = chk('cvKeepCover', true);
  s.convert_keep_lyrics = chk('cvKeepLyrics', true);
  s.convert_output_dir = $('cvOutputDir') ? $('cvOutputDir').value.trim() : (s.convert_output_dir || '');
  s.repair_quality = REPAIR_QUALITY_VALUES.includes(val('cvRepairQuality', 'default')) ? val('cvRepairQuality', 'default') : 'default';
  s.metadata_write = chk('cvMetaWrite', s.metadata_write !== false);
  s.hq_cover = chk('cvHqCover', s.hq_cover === true);
  s.lyrics_sidecar = chk('cvLyricsSidecar', s.lyrics_sidecar !== false);
  s.lyrics_embed = chk('cvLyricsEmbed', s.lyrics_embed === true);
  s.lyrics_translation = ['classic', 'standard', 'none'].includes(val('cvLyricsTranslation', 'none')) ? val('cvLyricsTranslation', 'none') : 'none';
  // Mirror the quick controls into the main Settings page so both places share
  // one source of truth and collectSettingsFromDom saves the same values.
  const mirror = (id, v) => { const el = $(id); if (!el) return; if (el.type === 'checkbox') el.checked = !!v; else el.value = v; };
  mirror('setConvertFormat', s.convert_format);
  mirror('setConvertSampleRate', s.convert_sample_rate);
  mirror('setConvertBitrate', s.convert_bitrate);
  mirror('setConvertChannels', s.convert_channels);
  mirror('setConvertKeepMetadata', s.convert_keep_metadata);
  mirror('setConvertKeepCover', s.convert_keep_cover);
  mirror('setConvertKeepLyrics', s.convert_keep_lyrics);
  mirror('setConvertOutputDir', s.convert_output_dir);
  mirror('setRepairQuality', s.repair_quality);
  syncMetadataLyricsMirrors(s);
  syncOutputDirControls(s.convert_output_dir);
  updateConvertConstraints();
  try { await autoSaveSettings(true); } catch (_) {}
  renderConvertRunState();
}

async function convertPickFiles() {
  if (state.convert.busy) return;
  try {
    const paths = await invoke('pick_audio_files', { defaultPath: null, title: tr('选择音频文件') });
    if (paths && paths.length) convertAddPaths(paths);
  } catch (e) { toast(String(e), 'err'); }
}
async function convertPickFolder() {
  if (state.convert.busy) return;
  try {
    const dir = await invoke('pick_folder', { defaultPath: null, title: tr('选择音频文件夹') });
    if (!dir) return;
    const paths = await invoke('scan_audio_folder', { path: dir });
    if (!paths || !paths.length) { toast(tr('文件夹中没有找到音频文件'), 'err'); return; }
    convertAddPaths(paths);
  } catch (e) { toast(String(e), 'err'); }
}
function convertAddPaths(paths) {
  const existing = new Set((state.convert.files || []).map(f => String(f.path).toLowerCase()));
  const added = [];
  for (const raw of (paths || [])) {
    const path = String(raw || '').trim();
    if (!path || existing.has(path.toLowerCase())) continue;
    existing.add(path.toLowerCase());
    const entry = { id: state.convert.nextId++, path, name: convertBaseName(path), status: 'probing', info: null, error: '' };
    state.convert.files.push(entry);
    added.push(entry);
  }
  if (!added.length) return;
  renderConvertFileList();
  updateConvertConstraints();
  (async () => {
    for (const entry of added) {
      if (!state.convert.files.includes(entry)) continue;
      try {
        const info = await invoke('probe_audio_file', { path: entry.path });
        entry.info = info; entry.status = 'ready'; entry.error = '';
      } catch (e) {
        entry.status = 'error'; entry.error = String(e);
      }
      renderConvertFileList();
      updateConvertConstraints();
      renderConvertRunState();
    }
  })();
}
function convertRemoveFile(id) {
  if (state.convert.busy) return;
  state.convert.files = state.convert.files.filter(f => f.id !== id);
  renderConvertFileList();
  updateConvertConstraints();
  renderConvertRunState();
}
function convertClearFiles() {
  if (state.convert.busy) return;
  state.convert.files = [];
  state.convert.results = [];
  const status = $('convertRunStatus'); if (status) status.textContent = '';
  renderConvertFileList();
  renderConvertResults();
  updateConvertConstraints();
  renderConvertRunState();
}
async function runConvertOrRepair() {
  if (state.convert.busy) return;
  const files = state.convert.files || [];
  if (!files.length) { toast(tr('请先导入音频文件'), 'err'); return; }
  await commitQuickSettings();
  const mode = state.convert.mode;
  const targets = files.slice();
  state.convert.busy = true;
  state.convert.remaining = targets.length;
  state.convert.results = [];
  const statusEl = $('convertRunStatus');
  if (statusEl) statusEl.textContent = '';
  renderConvertRunState();
  renderDownloadNav();
  let okCount = 0, failCount = 0;
  for (let i = 0; i < targets.length; i++) {
    const entry = targets[i];
    if (!state.convert.files.includes(entry)) continue;
    state.convert.remaining = targets.length - i;
    renderDownloadNav();
    if (entry.status === 'error' || !entry.info) {
      const errDetail = entry.error || tr('无法读取音频文件');
      state.convert.results.push({ id: entry.id, name: entry.name, status: 'err', detail: errDetail });
      failCount++;
      entry.status = 'failed';
      renderConvertResults(); renderConvertFileList();
      continue;
    }
    const result = { id: entry.id, name: entry.name, status: 'running', detail: tr('正在处理…') };
    state.convert.results.push(result);
    entry.status = 'working';
    renderConvertResults(); renderConvertFileList();
    if (statusEl) statusEl.textContent = tr('正在处理 {i}/{n}：{name}', { i: i + 1, n: targets.length, name: entry.name });
    try {
      if (mode === 'convert') {
        const opts = readConvertOptionsFromControls();
        const res = await invoke('convert_audio_file', { path: entry.path, options: opts });
        result.status = 'ok';
        result.path = res.path || '';
        result.detail = tr('输出：{path}', { path: res.path || '' }) + (res.warning ? ` · ${res.warning}` : '');
      } else {
        if (!entry.info.netease_id) throw new Error(tr('歌曲备注中没有有效的网易云歌曲 ID'));
        const res = await invoke('repair_audio_file', { path: entry.path });
        result.status = 'ok';
        result.path = res.path || '';
        result.lrc = res.lrc || '';
        result.detail = tr('已完成全新下载与信息补全：{path}', { path: res.path || '' })
          + (res.lrc ? tr(' · 歌词文件：{path}', { path: res.lrc }) : '')
          + (res.warning ? ` · ${res.warning}` : '');
      }
      entry.status = 'done';
      okCount++;
      const hist = {
        id: `${Date.now()}-${mode}-${entry.id}-${Math.random().toString(36).slice(2, 6)}`,
        type: mode, name: entry.name, path: result.path || '', lrc: result.lrc || '', detail: result.detail, completedAt: Date.now(),
      };
      state.convert.history.unshift(hist);
      persistConvertHistory();
    } catch (e) {
      result.status = 'err';
      result.detail = String(e && e.message ? e.message : e);
      entry.status = 'failed';
      entry.error = result.detail;
      failCount++;
    }
    renderConvertResults(); renderConvertFileList();
  }
  state.convert.busy = false;
  state.convert.remaining = 0;
  if (statusEl) statusEl.textContent = tr('处理完成：成功 {ok} 个，失败 {failed} 个', { ok: okCount, failed: failCount });
  renderConvertRunState();
  renderDownloadNav();
  renderTasks();
  if (failCount) toast(tr('处理完成：成功 {ok} 个，失败 {failed} 个', { ok: okCount, failed: failCount }), 'err');
  else toast(tr('处理完成：成功 {ok} 个', { ok: okCount }), 'ok');
}

// ==================== Login ====================
let loginQrId = null;
let loginStartSeq = 0;
function stopLoginPolling() {
  if (state.loginTimer) { clearTimeout(state.loginTimer); state.loginTimer = null; }
  loginQrId = null;
  loginStartSeq++;
}
function loginPollActive(kind, id) {
  return state.loginTab === kind && loginQrId === id;
}

function openLogin(tab = 'netease') {
  $('loginModal').classList.remove('hidden');
  switchLoginTab(tab);
}
function closeLogin() {
  stopLoginPolling();
  $('loginModal').classList.add('hidden');
}

function switchLoginTab(tab) {
  stopLoginPolling();
  state.loginTab = tab;
  document.querySelectorAll('#loginTabs .tab').forEach(b => b.classList.toggle('active', b.dataset.tab === tab));
  ['netease', 'wechat'].forEach(t => $('pane-' + t).classList.toggle('hidden', t !== tab));
  if (tab === 'netease' || tab === 'wechat') startQrLogin(tab);
}

function setLoginStatus(kind, msg, cls = '') {
  const el = $('status-' + kind);
  el.textContent = msg;
  el.className = 'login-status ' + cls;
}

async function startQrLogin(kind) {
  stopLoginPolling();
  const seq = ++loginStartSeq;
  const img = $('qr-' + kind), loading = $('qr-loading-' + kind);
  img.classList.remove('show'); img.removeAttribute('src');
  loading.classList.remove('hidden'); loading.textContent = tr('加载中…');
  setLoginStatus(kind, tr('正在获取二维码…'));
  try {
    const d = await invoke('start_login', { kind });
    if (seq !== loginStartSeq || state.loginTab !== kind) return;
    loginQrId = d.id;
    img.src = d.image; img.classList.add('show'); loading.classList.add('hidden');
    setLoginStatus(kind, kind === 'wechat' ? tr('请使用微信扫描二维码，并在微信中点击允许登录') : tr('请使用网易云音乐 App 扫码登录'));
    pollLogin(kind, d.id);
  } catch (e) {
    if (seq !== loginStartSeq || state.loginTab !== kind) return;
    loading.textContent = tr('获取失败');
    setLoginStatus(kind, String(e), 'err');
  }
}

async function pollLogin(kind, id) {
  if (!loginPollActive(kind, id)) return;
  try {
    const r = await invoke('poll_login', { kind, id });
    if (!loginPollActive(kind, id)) return;
    if (r.logged_in) {
      setLoginStatus(kind, tr('登录成功！'), 'ok');
      await afterLogin();
      return;
    }
    const rawMsg = state.language === 'en' ? '' : (r.message || '');
    if (r.code === 800 || r.code === 403) { setLoginStatus(kind, rawMsg || tr('二维码已失效，请刷新'), 'err'); return; }
    if (r.code === 802) setLoginStatus(kind, rawMsg || tr('已扫码，请在手机上确认'));
    else if (r.code === 801 || r.code === 408) setLoginStatus(kind, rawMsg || (kind === 'wechat' ? tr('等待使用微信扫码…') : tr('等待扫码…')));
    else if (r.message) setLoginStatus(kind, tr(r.message));
    if (loginPollActive(kind, id)) state.loginTimer = setTimeout(() => pollLogin(kind, id), kind === 'wechat' ? 300 : 2000);
  } catch (e) {
    if (!loginPollActive(kind, id)) return;
    setLoginStatus(kind, String(e), 'err');
    state.loginTimer = setTimeout(() => pollLogin(kind, id), 3000);
  }
}

async function afterLogin() {
  stopLoginPolling();
  $('loginModal').classList.add('hidden');
  await refreshSession();
  prefetchLibraries();
  toast(tr('登录成功，会话已加密保存'), 'ok');
}

// ==================== QQ Music ====================
async function qqRefresh(force = false) {
  const prev = state.qq && state.qq.musicid;
  if (!state.qqLoaded || force) {
    try {
      const s = await invoke('qq_status');
      state.qq = s && s.logged_in ? s : null;
    } catch (_) { state.qq = null; }
    state.qqLoaded = true;
  }
  const now = state.qq && state.qq.musicid;
  if (prev !== now) {
    state.cache.qq = { home: null, library: null };
    state.likedSets.qq = new Set();
    state.likedReady.qq = false;
    state.libraryLoading.qq = null;
    updateFavoriteUI(false);
    if (state.qq) prefetchLibraries();
  }
  renderAccountArea();
  if (state.view === 'account') renderAccountView();
  if (state.qq) {
    if (state.view === 'home' && state.homePlatform === 'qq') loadHomeContent(false);
    if (state.view === 'library' && state.libraryPlatform === 'qq') loadLibrary(false);
  }
}

let qqQrKind = null, qqQrTimer = null;
function qqStopPoll() { if (qqQrTimer) { clearTimeout(qqQrTimer); qqQrTimer = null; } qqQrKind = null; }
async function qqQrLogin(kind) {
  qqStopPoll();
  qqQrKind = kind;
  const panel = $('qqQrPanel'); if (!panel) return;
  panel.classList.remove('hidden');
  const img = $('qqQrImg'), loading = $('qqQrLoading'), st = $('qqQrStatus');
  img.classList.remove('show'); img.removeAttribute('src'); loading.classList.remove('hidden'); loading.textContent = tr('加载中…');
  st.textContent = tr('正在获取二维码…'); st.className = 'login-status';
  try {
    const d = await invoke('qq_login_start', { kind });
    if (qqQrKind !== kind) return;
    img.src = d.image; img.classList.add('show'); loading.classList.add('hidden');
    st.textContent = kind === 'wx' ? tr('请使用微信扫描二维码，并在微信中点击允许登录') : tr('请使用手机 QQ 扫码登录');
    qqPollQr(kind);
  } catch (e) { loading.textContent = tr('获取失败'); st.textContent = String(e); st.className = 'login-status err'; }
}
async function qqPollQr(kind) {
  if (qqQrKind !== kind) return;
  try {
    const r = await invoke('qq_login_poll', { kind });
    if (qqQrKind !== kind) return;
    if (r.logged_in) {
      const st = $('qqQrStatus'); if (st) { st.textContent = tr('登录成功！'); st.className = 'login-status ok'; }
      qqStopPoll(); state.qq = null; state.qqLoaded = false;
      await qqRefresh(true);
      toast(tr('QQ 音乐登录成功'), 'ok');
      return;
    }
    const st = $('qqQrStatus'); if (!st) return;
    const rawQqMsg = state.language === 'en' ? '' : (r.message || '');
    st.textContent = rawQqMsg || (r.code === 801 ? tr('等待扫码…') : r.code === 802 ? tr('已扫码，请确认') : '');
    st.className = 'login-status';
    if (r.code === 800 || r.code === 403) { st.className = 'login-status err'; return; }
    qqQrTimer = setTimeout(() => qqPollQr(kind), kind === 'wx' ? 300 : 2000);
  } catch (e) { const st = $('qqQrStatus'); if (st) { st.textContent = String(e); st.className = 'login-status err'; } qqQrTimer = setTimeout(() => qqPollQr(kind), 3000); }
}
function qqRefreshQr() { if (qqQrKind) qqQrLogin(qqQrKind); }
async function qqImport() {
  const text = $('qqCredInput').value.trim();
  const st = $('qqImportStatus');
  if (!text) { st.textContent = tr('请粘贴 credential.json 内容'); st.className = 'login-status err'; return; }
  st.textContent = tr('正在验证并加密保存凭证…'); st.className = 'login-status';
  try {
    await invoke('qq_import', { jsonText: text });
    st.textContent = tr('导入成功'); st.className = 'login-status ok';
    $('qqCredInput').value = '';
    state.qq = null; state.qqLoaded = false;
    await qqRefresh(true);
    toast(tr('QQ 音乐登录成功'), 'ok');
  } catch (e) { st.textContent = String(e); st.className = 'login-status err'; }
}

async function qqLogout() {
  qqStopPoll();
  await invoke('qq_logout');
  state.qq = null; state.qqLoaded = true; state.qqSongs.clear();
  state.cache.qq = { home: null, library: null };
  state.likedSets.qq = new Set();
  state.likedReady.qq = false;
  state.libraryLoading.qq = null;
  updateFavoriteUI(false);
  renderAccountArea();
  if (state.view === 'account') renderAccountView();
  if (state.view === 'library' && state.libraryPlatform === 'qq') loadLibrary(false);
  if (state.view === 'home' && state.homePlatform === 'qq') loadHomeContent(false);
  toast(tr('已退出 QQ 音乐'));
}

async function qqDownloadSong(mid, opts = {}) {
  const song = state.qqSongs.get(mid) || { mid, source: 'qq', name: tr('QQ 歌曲 {mid}', { mid }), artist: '' };
  const s = Object.assign({}, song, { source: 'qq', mid });
  return enqueueSingleDownload(s, opts);
}

// ==================== Settings ====================
const NAMING_DEFAULT = '{title} - {artist}';
function namingInput(platform) { return $(platform === 'qq' ? 'setQqNaming' : 'setNeNaming'); }
function namingPreviewEl(platform) { return $(platform === 'qq' ? 'setQqNamingPreview' : 'setNeNamingPreview'); }
function renderNamingSample(tpl) {
  const tplStr = (tpl || '').trim() || NAMING_DEFAULT;
  const title = tr('晴天'), artist = tr('周杰伦'), album = tr('叶惠美');
  return tplStr.replaceAll('{title}', title).replaceAll('{artist}', artist).replaceAll('{album}', album)
    .replaceAll('%title%', title).replaceAll('%artist%', artist).replaceAll('%album%', album);
}
function updateNamingPreview(platform) {
  const input = namingInput(platform); if (!input) return;
  const el = namingPreviewEl(platform);
  if (el) el.textContent = tr('实际示例：{sample}', { sample: renderNamingSample(input.value) });
}
function insertNaming(platform, token) {
  const input = namingInput(platform); if (!input) return;
  const start = input.selectionStart ?? input.value.length;
  const end = input.selectionEnd ?? input.value.length;
  input.value = input.value.slice(0, start) + token + input.value.slice(end);
  input.focus();
  const pos = start + token.length;
  try { input.setSelectionRange(pos, pos); } catch (_) {}
  updateNamingPreview(platform);
  autoSaveSettings(false);
}
function resetNaming(platform) {
  const input = namingInput(platform); if (!input) return;
  input.value = NAMING_DEFAULT;
  updateNamingPreview(platform);
  autoSaveSettings(false);
}
function setDefaultDir(platform) {
  const dirs = state.defaultDirs || {};
  const input = $(platform === 'qq' ? 'setQqDir' : 'setNeDir');
  if (input) input.value = platform === 'qq' ? (dirs.qq || '') : (dirs.ne || '');
  autoSaveSettings(true);
}
let pickingDir = false;
async function pickDownloadDir(platform) {
  if (pickingDir) return;
  pickingDir = true;
  const input = $(platform === 'qq' ? 'setQqDir' : 'setNeDir');
  const dirs = state.defaultDirs || {};
  const current = ((input && input.value.trim()) || (platform === 'qq' ? dirs.qq : dirs.ne) || '').trim();
  try {
    const picked = await invoke('pick_folder', {
      defaultPath: current || null,
      title: platform === 'qq' ? tr('选择 QQ 音乐下载目录') : tr('选择网易云音乐下载目录'),
    });
    if (picked && input) {
      input.value = picked;
      await autoSaveSettings(true);
    }
  } catch (e) { toast(String(e), 'err'); }
  finally { pickingDir = false; }
}
async function openFolderPath(path) {
  const target = String(path || '').trim();
  if (!target) { toast(tr('下载目录为空'), 'err'); return; }
  try { await invoke('open_download_folder', { path: target }); }
  catch (e) { toast(String(e), 'err'); }
}
function openDownloadDir(platform) {
  const dirs = state.defaultDirs || {};
  const input = $(platform === 'qq' ? 'setQqDir' : 'setNeDir');
  const path = ((input && input.value.trim()) || (platform === 'qq' ? dirs.qq : dirs.ne) || '').trim();
  return openFolderPath(path);
}

function effectiveTheme() {
  const pref = (state.settings && state.settings.theme) || 'system';
  if (pref === 'light' || pref === 'dark') return pref;
  try { return window.matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark'; } catch (_) { return 'dark'; }
}
function applyThemeSetting() {
  const theme = effectiveTheme();
  document.documentElement.dataset.theme = theme;
  document.documentElement.dataset.themePref = (state.settings && state.settings.theme) || 'system';
  document.documentElement.style.colorScheme = theme;
}
function syncSettingsDependencies() {
  const metaEl = $('setMetadataWrite');
  const hqEl = $('setHqCover');
  const row = $('rowHqCover');
  if (!metaEl || !hqEl) return;
  const on = !!metaEl.checked;
  hqEl.disabled = !on;
  if (row) row.classList.toggle('is-disabled', !on);
  const sw = hqEl.closest && hqEl.closest('label.switch');
  if (sw) {
    sw.classList.toggle('is-disabled', !on);
    sw.title = on ? '' : tr('元数据写入未开启');
  }
}
function applySettingsTab() {
  const tab = ['download', 'tools', 'playback'].includes(state.settingsTab) ? state.settingsTab : 'download';
  document.querySelectorAll('#settingsTabs .settings-tab').forEach(b => b.classList.toggle('active', b.dataset.settingsTab === tab));
  document.querySelectorAll('#view-settings .settings-pane').forEach(p => p.classList.toggle('hidden', p.dataset.settingsPane !== tab));
}
function switchSettingsTab(tab) {
  state.settingsTab = ['download', 'tools', 'playback'].includes(tab) ? tab : 'download';
  applySettingsTab();
  const main = document.querySelector('.main');
  if (main) main.scrollTop = 0;
}
function renderSettings() {
  const raw = state.settings || {};
  const s = Object.assign({}, raw);
  const set = (id, v) => { const el = $(id); if (!el) return; if (el.type === 'checkbox') el.checked = !!v; else el.value = v || ''; };
  const hasOpt = (id, v) => { const el = $(id); return el && [...el.options].some(o => o.value === v); };
  set('setNeQuality', hasOpt('setNeQuality', s.netease_quality) ? s.netease_quality : 'default');
  set('setQqQuality', hasOpt('setQqQuality', s.qq_quality) ? s.qq_quality : 'default');
  set('setChannels', ['original', 'stereo', 'mono'].includes(s.channels) ? s.channels : 'original');
  set('setMetadataWrite', s.metadata_write !== false);
  set('setHqCover', s.hq_cover === true);
  set('setLyricsSidecar', s.lyrics_sidecar !== false);
  set('setLyricsEmbed', s.lyrics_embed === true);
  set('setLyricsTranslation', ['classic', 'standard', 'none'].includes(s.lyrics_translation) ? s.lyrics_translation : 'none');
  set('setTheme', ['system', 'dark', 'light'].includes(s.theme) ? s.theme : 'system');
  set('setDevicePreset', ['default', 'mp3', 'pen', 'bbk'].includes(s.device_preset) ? s.device_preset : 'default');
  set('setNeDir', s.netease_dir || (state.defaultDirs && state.defaultDirs.ne) || '');
  set('setNeNaming', s.netease_naming || NAMING_DEFAULT);
  set('setQqDir', s.qq_dir || (state.defaultDirs && state.defaultDirs.qq) || '');
  set('setQqNaming', s.qq_naming || NAMING_DEFAULT);
  set('setLanguage', normalizeLangPref(s.language));
  set('setCoverflowLyrics', s.coverflow_lyrics || 'auto');
  set('setSpectrumEnabled', s.spectrum_enabled === false ? 'off' : 'on');
  set('setAutoNumber', s.auto_number ? 'on' : 'off');
  set('setProgressiveCover', s.progressive_cover !== false);
  set('setDeleteFileWithRecord', s.delete_file_on_record_remove !== false);
  set('setConvertFormat', ['mp3', 'flac', 'm4a', 'ogg', 'wav'].includes(s.convert_format) ? s.convert_format : 'mp3');
  set('setConvertSampleRate', ['source', '32000', '44100', '48000', '96000', '192000'].includes(s.convert_sample_rate) ? s.convert_sample_rate : 'source');
  set('setConvertBitrate', ['source', '128', '160', '192', '256', '320'].includes(s.convert_bitrate) ? s.convert_bitrate : 'source');
  set('setConvertChannels', ['original', 'stereo', 'mono'].includes(s.convert_channels) ? s.convert_channels : 'original');
  set('setConvertKeepMetadata', s.convert_keep_metadata !== false);
  set('setConvertKeepCover', s.convert_keep_cover !== false);
  set('setConvertKeepLyrics', s.convert_keep_lyrics !== false);
  set('setConvertOutputDir', s.convert_output_dir || '');
  set('setRepairQuality', hasOpt('setRepairQuality', s.repair_quality) ? s.repair_quality : 'default');
  if (typeof syncConvertQuickSettings === 'function') syncConvertQuickSettings();
  const dirs = state.defaultDirs || {};
  const neDir = $('setNeDir'), qqDir = $('setQqDir');
  const musicDefault = tr('默认：系统 Music 文件夹');
  if (neDir) neDir.placeholder = dirs.ne ? tr('默认：{dir}', { dir: dirs.ne }) : musicDefault;
  if (qqDir) qqDir.placeholder = dirs.qq ? tr('默认：{dir}', { dir: dirs.qq }) : musicDefault;
  syncSettingsDependencies();
  updateNamingPreview('ne');
  updateNamingPreview('qq');
  applySettingsTab();
}

// One-click presets: only adjust download-related settings, never lock or touch
// save locations, theme, language, cover flow lyrics or spectrum settings.
function applyDevicePreset(preset) {
  const s = state.settings || (state.settings = {});
  const setVal = (id, v) => { const el = $(id); if (el) el.value = v; };
  const setChk = (id, v) => { const el = $(id); if (el) el.checked = !!v; };
  if (preset === 'mp3') {
    setVal('setNeQuality', 'exhigh');
    setVal('setQqQuality', 'M800');
    setVal('setChannels', 'stereo');
    setChk('setMetadataWrite', true);
    setChk('setHqCover', false);
    s.cover_limit = 300;
    setChk('setLyricsSidecar', true);
    setVal('setLyricsTranslation', 'standard');
    setChk('setLyricsEmbed', false);
  } else if (preset === 'bbk') {
    setVal('setNeQuality', 'exhigh');
    setVal('setQqQuality', 'M800');
    setVal('setChannels', 'stereo');
    setChk('setMetadataWrite', false);
    setChk('setHqCover', false);
    s.cover_limit = 0;
    setChk('setLyricsSidecar', false);
    setVal('setLyricsTranslation', 'none');
    setChk('setLyricsEmbed', false);
  } else if (preset === 'pen') {
    setVal('setNeQuality', 'hires');
    setVal('setQqQuality', 'Q000');
    setVal('setChannels', 'stereo');
    setChk('setMetadataWrite', true);
    setChk('setHqCover', false);
    s.cover_limit = 0;
    setChk('setLyricsSidecar', true);
    setVal('setLyricsTranslation', 'none');
    setChk('setLyricsEmbed', false);
  } else {
    preset = 'default';
    setVal('setNeQuality', 'default');
    setVal('setQqQuality', 'default');
    setVal('setChannels', 'original');
    setChk('setMetadataWrite', true);
    setChk('setHqCover', false);
    s.cover_limit = 500;
    setChk('setLyricsSidecar', true);
    setVal('setLyricsTranslation', 'none');
    setChk('setLyricsEmbed', false);
  }
  s.device_preset = preset;
  setVal('setDevicePreset', preset);
  syncSettingsDependencies();
  autoSaveSettings(true);
}

// ---------- Auto-saving settings (no explicit save button) ----------
let settingsSaveTimer = null;
let settingsSaveSeq = 0;
function collectSettingsFromDom() {
  const cur = state.settings || {};
  const val = (id, fallback) => { const el = $(id); return el ? el.value : fallback; };
  const chk = (id, fallback) => { const el = $(id); return el ? el.checked : fallback; };
  const neQ = val('setNeQuality', cur.netease_quality || 'default');
  const qqQ = val('setQqQuality', cur.qq_quality || 'default');
  return Object.assign({}, cur, {
    netease_quality: neQ || 'default', qq_quality: qqQ || 'default',
    metadata_write: chk('setMetadataWrite', cur.metadata_write !== false),
    hq_cover: chk('setHqCover', !!cur.hq_cover),
    cover_limit: [0, 300, 500].includes(Number(cur.cover_limit)) ? Number(cur.cover_limit) : 500,
    channels: val('setChannels', cur.channels || 'original') || 'original',
    lyrics_sidecar: chk('setLyricsSidecar', cur.lyrics_sidecar !== false),
    lyrics_embed: chk('setLyricsEmbed', cur.lyrics_embed === true),
    lyrics_translation: (() => { const v = val('setLyricsTranslation', cur.lyrics_translation || 'none'); return ['classic', 'standard', 'none'].includes(v) ? v : 'none'; })(),
    theme: (() => { const v = val('setTheme', cur.theme || 'system'); return ['system', 'dark', 'light'].includes(v) ? v : 'system'; })(),
    device_preset: (() => { const v = val('setDevicePreset', cur.device_preset || 'default'); return ['default', 'mp3', 'pen', 'bbk'].includes(v) ? v : 'default'; })(),
    delete_file_on_record_remove: chk('setDeleteFileWithRecord', cur.delete_file_on_record_remove !== false),
    convert_format: (() => { const v = val('setConvertFormat', cur.convert_format || 'mp3'); return ['mp3', 'flac', 'm4a', 'ogg', 'wav'].includes(v) ? v : 'mp3'; })(),
    convert_sample_rate: (() => { const v = val('setConvertSampleRate', cur.convert_sample_rate || 'source'); return ['source', '32000', '44100', '48000', '96000', '192000'].includes(v) ? v : 'source'; })(),
    convert_bitrate: (() => { const v = val('setConvertBitrate', cur.convert_bitrate || 'source'); return ['source', '128', '160', '192', '256', '320'].includes(v) ? v : 'source'; })(),
    convert_channels: (() => { const v = val('setConvertChannels', cur.convert_channels || 'original'); return ['original', 'stereo', 'mono'].includes(v) ? v : 'original'; })(),
    convert_keep_metadata: chk('setConvertKeepMetadata', cur.convert_keep_metadata !== false),
    convert_keep_cover: chk('setConvertKeepCover', cur.convert_keep_cover !== false),
    convert_keep_lyrics: chk('setConvertKeepLyrics', cur.convert_keep_lyrics !== false),
    convert_output_dir: $('setConvertOutputDir') ? $('setConvertOutputDir').value.trim() : (cur.convert_output_dir || ''),
    repair_upgrade_audio: false,
    repair_quality: (() => { const v = val('setRepairQuality', cur.repair_quality || 'default'); return ['default','standard','exhigh','lossless','hires','jyeffect','sky','jymaster','dolby'].includes(v) ? v : 'default'; })(),
    netease_dir: ($('setNeDir') ? $('setNeDir').value.trim() : (cur.netease_dir || '')),
    qq_dir: ($('setQqDir') ? $('setQqDir').value.trim() : (cur.qq_dir || '')),
    netease_naming: ($('setNeNaming') ? $('setNeNaming').value.trim() : '') || cur.netease_naming || NAMING_DEFAULT,
    qq_naming: ($('setQqNaming') ? $('setQqNaming').value.trim() : '') || cur.qq_naming || NAMING_DEFAULT,
    language: normalizeLangPref($('setLanguage') ? $('setLanguage').value : (cur.language || 'auto')),
    progressive_cover: chk('setProgressiveCover', cur.progressive_cover !== false),
    coverflow_lyrics: $('setCoverflowLyrics') ? $('setCoverflowLyrics').value : (cur.coverflow_lyrics || 'auto'),
    spectrum_enabled: $('setSpectrumEnabled') ? $('setSpectrumEnabled').value !== 'off' : (cur.spectrum_enabled !== false),
    auto_number: $('setAutoNumber') ? $('setAutoNumber').value === 'on' : !!cur.auto_number,
  });
}
function setSettingsStatus(text, cls = 'ok') {
  const st = $('settingsStatus');
  if (!st) return;
  st.textContent = text || '';
  st.className = 'login-status settings-autosave-status' + (text ? ' ' + cls : '');
}
async function autoSaveSettings(immediate = false) {
  if (settingsSaveTimer) { clearTimeout(settingsSaveTimer); settingsSaveTimer = null; }
  if (!immediate) {
    settingsSaveTimer = setTimeout(() => { settingsSaveTimer = null; autoSaveSettings(true); }, 320);
    return;
  }
  const s = collectSettingsFromDom();
  const seq = ++settingsSaveSeq;
  // Unlock the AudioContext during the user gesture when the spectrum is enabled.
  if (s.spectrum_enabled) warmSpectrumAudio();
  try {
    const saved = await invoke('save_settings', { settings: s });
    if (seq !== settingsSaveSeq) return;
    state.settings = saved;
    applyThemeSetting();
    syncSettingsDependencies();
    if (state.coverFlow && state.coverFlow.open) syncCoverFlowLyric(true);
    applySpectrumSetting();
    if (typeof syncConvertQuickSettings === 'function') syncConvertQuickSettings();
    setSettingsStatus(tr('已自动保存'), 'ok');
    clearTimeout(autoSaveSettings._hide);
    autoSaveSettings._hide = setTimeout(() => { if (seq === settingsSaveSeq) setSettingsStatus('', 'ok'); }, 2200);
  } catch (e) {
    if (seq === settingsSaveSeq) { setSettingsStatus(String(e), 'err'); toast(String(e), 'err'); }
  }
}

// ==================== Player ====================
const NE_QUALITIES = [
  ['default', '默认（最高质量）'],
  ['standard', '标准 16bit 44.1kHz Mp3'],
  ['exhigh', '极高 16bit 44.1kHz Mp3'],
  ['lossless', '无损 16bit 44.1kHz Flac'],
  ['hires', '高解析 24bit 96kHz Flac'],
  ['jyeffect', '高清臻音 24bit 96kHz Flac'],
  ['sky', '沉浸环绕 24bit 96kHz Flac'],
  ['jymaster', '超清母带 24bit 192kHz Flac'],
  ['dolby', '杜比全景声 24bit 48kHz Mp4'],
];
const QQ_QUALITIES = [
  ['default', '默认（最高质量）'],
  ['AI00', '臻品母带 24bit 192kHz Flac'],
  ['Q000', '臻品音质 24bit 48kHz Flac'],
  ['Q001', '臻品全景声 5.1 24bit 48kHz Flac'],
  ['Q003', '臻品全景声 7.1 24bit 48kHz Ogg'],
  ['DT03', 'DTS:X 24bit 48kHz Mp4'],
  ['F000', 'SQ 无损 16bit 44.1kHz Flac'],
  ['O801', 'OGG 640 16bit 44.1kHz Ogg'],
  ['M800', 'MP3 320 16bit 44.1kHz Mp3'],
  ['M500', 'MP3 128 16bit 44.1kHz Mp3'],
];
const DEFAULT_THEME = '210, 210, 214';
// Derive a higher-resolution cover URL for large displays.  QQ Music's
// photo_new service supports fixed buckets (300/500/800/1200; R1000 is 404);
// NetEase's image CDN accepts a `param={w}y{h}` resize query.
function hiresCoverUrl(url, size = 1200) {
  const raw = String(url || '').trim();
  if (!raw) return '';
  if (/^(data:|blob:)/i.test(raw)) return raw;
  const qq = raw.replace(/(\/T\d{3})(?:R\d+x\d+)?(M000[^/?#]+\.(?:jpe?g|png|webp))/i, `$1R${size}x${size}$2`);
  if (qq !== raw) return qq;
  if (/music\.126\.net/i.test(raw)) {
    try {
      const u = new URL(raw);
      u.searchParams.set('param', `${size}y${size}`);
      return u.toString();
    } catch (_) {}
  }
  return raw;
}
const audioEl = () => $('audio');
function songSource(s) { return s.source === 'qq' ? 'qq' : 'ne'; }
function songKey(s) { return s.source === 'qq' ? s.mid : String(s.id); }
function songPlaybackKey(s) { return s ? `${songSource(s)}:${songKey(s)}` : ''; }
function songSourceName(s) { return songSource(s) === 'qq' ? tr('QQ 音乐') : tr('网易云音乐'); }

// ==================== Favorites (like / unlike) ====================
function favKeyFor(platform, song) {
  if (!song) return '';
  if (platform === 'qq') {
    const mid = song.mid != null ? String(song.mid).trim() : '';
    if (mid) return mid;
    const id = Number(song.id);
    return id > 0 ? String(id) : '';
  }
  const id = Number(song.id);
  return id > 0 ? String(id) : '';
}
function favKeyOf(song) { return favKeyFor(songSource(song), song); }
function isFavoriteSong(song) {
  if (!song) return false;
  const platform = songSource(song);
  const key = favKeyFor(platform, song);
  return !!key && state.likedSets[platform].has(key);
}
function updateNowPlayingSource(s) {
  const platform = s ? songSource(s) : '';
  const name = s ? songSourceName(s) : '';
  const playerEl = $('playerSource');
  if (playerEl) {
    playerEl.textContent = name;
    if (s) playerEl.dataset.platform = platform; else delete playerEl.dataset.platform;
    playerEl.classList.toggle('hidden', !s);
  }
  const playEl = $('playSource');
  if (playEl) {
    playEl.textContent = s ? name : 'MusicHub';
    playEl.dataset.platform = platform;
  }
}
function updateFavoriteUI(animate = true) {
  const s = state.player.current;
  const enabled = !!s;
  const liked = enabled && isFavoriteSong(s);
  const busy = state.favBusy;
  const tip = busy && enabled ? tr('正在更新收藏状态…') : (!enabled ? tr('收藏（暂无播放歌曲）') : (liked ? tr('取消收藏') : tr('添加到收藏')));
  const defs = [
    { btn: 'playerFavBtn', icon: 'playerFavIcon', text: null },
    { btn: 'playFavBtn', icon: 'playFavIcon', text: 'playFavText' },
  ];
  for (const d of defs) {
    const btn = $(d.btn), icon = $(d.icon);
    if (btn) {
      btn.disabled = !enabled || busy;
      btn.classList.toggle('is-fav', liked);
      btn.setAttribute('aria-pressed', liked ? 'true' : 'false');
      btn.title = tip;
      btn.setAttribute('aria-label', tip);
    }
    if (icon) setMorphIcon(icon, liked ? 'heart-filled' : 'heart', animate);
    if (d.text) { const t = $(d.text); if (t) t.textContent = liked ? tr('已收藏') : tr('收藏'); }
  }
}
function applyFavoriteLocal(platform, song, liked) {
  const key = favKeyFor(platform, song);
  if (!key) return;
  const set = state.likedSets[platform];
  if (liked) set.add(key); else set.delete(key);
  state.likedReady[platform] = true;
  const data = state.cache[platform].library;
  if (data && Array.isArray(data.liked)) {
    if (liked) {
      if (!data.liked.some(x => favKeyFor(platform, x) === key)) {
        const entry = platform === 'qq'
          ? { ...song, source: 'qq' }
          : { id: Number(song.id) || 0, name: song.name || tr('未知歌曲'), artist: song.artist || '', album: song.album || '', pic: song.pic || '', duration: Number(song.duration) || 0, no: Number(song.no) || 0 };
        data.liked = [entry, ...data.liked];
      }
    } else {
      data.liked = data.liked.filter(x => favKeyFor(platform, x) !== key);
    }
    state.cache[platform].library = data;
    if (platform === 'ne') { state.liked = data.liked; state.playlists = data.lists || state.playlists; }
    if (state.view === 'library' && state.libraryPlatform === platform) renderLibraryData(data);
  }
  updateFavoriteUI(true);
}
async function toggleFavorite() {
  const s = state.player.current;
  if (!s) { toast(tr('当前没有播放歌曲'), 'err'); return; }
  if (state.favBusy) return;
  const platform = songSource(s);
  if (platform === 'ne' && !state.account) { toast(tr('请先登录网易云音乐'), 'err'); return; }
  if (platform === 'qq' && !state.qq) { toast(tr('请先登录 QQ 音乐'), 'err'); return; }
  const key = favKeyFor(platform, s);
  if (!key) { toast(tr('歌曲信息不完整，无法收藏'), 'err'); return; }
  state.favBusy = true;
  updateFavoriteUI(false);
  try {
    if (!state.likedReady[platform]) {
      try { await ensureLibrary(platform); }
      catch (e) { throw new Error(tr('无法获取收藏状态：{err}', { err: e })); }
    }
    const target = !state.likedSets[platform].has(key);
    if (platform === 'qq') {
      await invoke('qq_set_like', { mid: String(s.mid || ''), songId: Number(s.id) || 0, liked: target });
    } else {
      await invoke('ne_set_like', { songId: Number(s.id) || 0, liked: target });
    }
    state.favBusy = false;
    applyFavoriteLocal(platform, s, target);
    const songName = s.name || tr('未知歌曲');
    toast(target ? tr('已收藏：{name}', { name: songName }) : tr('已取消收藏：{name}', { name: songName }), 'ok');
  } catch (e) {
    state.favBusy = false;
    updateFavoriteUI(false);
    toast(tr('收藏操作失败：{err}', { err: e }), 'err');
  }
}

let lastSmtcPush = 0;
async function pushSmtc(force = false) {
  const now = Date.now();
  if (!force && now - lastSmtcPush < 850) return;
  lastSmtcPush = now;
  const s = state.player.current;
  const a = audioEl();
  const hasMedia = !!s;
  const hasSrc = audioLoadedForCurrent();
  const playing = hasSrc && !a.paused && !a.ended;
  const pending = s && state.player.resumeKey === songPlaybackKey(s) ? (Number(state.player.resumeTime) || 0) : 0;
  const duration = hasMedia
    ? (hasSrc && isFinite(a.duration) && a.duration > 0
        ? a.duration
        : (Number(s.duration) || (pending ? Number(state.player.resumeDuration) || 0 : 0)))
    : 0;
  const srcTime = hasSrc && isFinite(a.currentTime) ? Number(a.currentTime) || 0 : 0;
  const position = hasMedia ? (srcTime > 0 ? srcTime : pending) : 0;
  const payload = {
    title: hasMedia ? (s.name || tr('未知歌曲')) : '',
    artist: hasMedia ? (s.artist || '') : '',
    album: hasMedia ? (s.album || '') : '',
    cover: s ? (s.pic || '') : '',
    playing,
    position: Number(position.toFixed(2)),
    duration: Number((duration || 0).toFixed(2)),
    hasMedia,
  };
  try { await invoke('smtc_update', payload); } catch (_) {}
}

const PLAY_QUALITY_KEY = 'musichub.playQuality.v1';
function loadPlayQualityPrefs() {
  try {
    const o = JSON.parse(localStorage.getItem(PLAY_QUALITY_KEY) || '{}') || {};
    state.playQuality = { ne: typeof o.ne === 'string' ? o.ne : '', qq: typeof o.qq === 'string' ? o.qq : '' };
  } catch (_) { state.playQuality = { ne: '', qq: '' }; }
}
function savePlayQualityPrefs() {
  try { localStorage.setItem(PLAY_QUALITY_KEY, JSON.stringify(state.playQuality || {})); } catch (_) {}
}
function onPlayQualityChange(value) {
  const src = ($('playerQuality') && $('playerQuality').dataset.source === 'qq') ? 'qq' : 'ne';
  if (!state.playQuality) state.playQuality = { ne: '', qq: '' };
  state.playQuality[src] = value;
  savePlayQualityPrefs();
  setQualitySelects(value);
  playCurrent(true);
}
function fillPlayerQuality(source, prefer) {
  const platform = source === 'qq' ? 'qq' : 'ne';
  const list = platform === 'qq' ? QQ_QUALITIES : NE_QUALITIES;
  const settingPref = platform === 'qq' ? (state.settings && state.settings.qq_quality) : (state.settings && state.settings.netease_quality);
  const savedPref = state.playQuality ? state.playQuality[platform] : '';
  const def = [prefer, savedPref, settingPref, list[0][0]].find(v => v && list.some(([k]) => k === v)) || list[0][0];
  const val = def;
  // Playback quality selectors show only the quality name (e.g. 无损 / 臻品音质),
  // without bit depth, sample rate or container details.
  const shortQuality = (label) => String(label).replace(/\s+\d+bit\s+.*$/i, '').trim();
  const opts = list.map(([v, l]) => `<option value="${v}">${esc(trQuality(shortQuality(l)))}</option>`).join('');
  const sel = $('playerQuality'), ps = $('playQualitySelect');
  sel.innerHTML = opts; sel.value = val; sel.dataset.source = source;
  if (ps) { ps.innerHTML = opts; ps.value = val; ps.dataset.source = source; }
}
function setQualitySelects(value) {
  const sel = $('playerQuality'), ps = $('playQualitySelect');
  if (sel && [...sel.options].some(o => o.value === value)) sel.value = value;
  if (ps && [...ps.options].some(o => o.value === value)) ps.value = value;
}

function rgbToHsl(r, g, b) {
  r /= 255; g /= 255; b /= 255;
  const max = Math.max(r, g, b), min = Math.min(r, g, b);
  let h = 0, s = 0; const l = (max + min) / 2;
  if (max !== min) {
    const d = max - min;
    s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
    switch (max) {
      case r: h = (g - b) / d + (g < b ? 6 : 0); break;
      case g: h = (b - r) / d + 2; break;
      default: h = (r - g) / d + 4;
    }
    h /= 6;
  }
  return [h, s, l];
}
function hslToRgb(h, s, l) {
  const hue2rgb = (p, q, t) => {
    if (t < 0) t += 1; if (t > 1) t -= 1;
    if (t < 1 / 6) return p + (q - p) * 6 * t;
    if (t < 1 / 2) return q;
    if (t < 2 / 3) return p + (q - p) * (2 / 3 - t) * 6;
    return p;
  };
  if (s === 0) { const v = Math.round(l * 255); return [v, v, v]; }
  const q = l < 0.5 ? l * (1 + s) : l + s - l * s;
  const p = 2 * l - q;
  return [Math.round(hue2rgb(p, q, h + 1 / 3) * 255), Math.round(hue2rgb(p, q, h) * 255), Math.round(hue2rgb(p, q, h - 1 / 3) * 255)];
}
function extractThemeFromDataUrl(dataUrl) {
  return new Promise((resolve) => {
    if (!dataUrl) { resolve(DEFAULT_THEME); return; }
    const img = new Image();
    img.onload = () => {
      try {
        const c = document.createElement('canvas'); c.width = 28; c.height = 28;
        const ctx = c.getContext('2d', { willReadFrequently: true });
        ctx.drawImage(img, 0, 0, 28, 28);
        const d = ctx.getImageData(0, 0, 28, 28).data;
        const buckets = Array.from({ length: 12 }, () => ({ w: 0, r: 0, g: 0, b: 0 }));
        for (let i = 0; i < d.length; i += 4) {
          const r = d[i], g = d[i + 1], b = d[i + 2], a = d[i + 3];
          if (a < 128) continue;
          const [h, s, l] = rgbToHsl(r, g, b);
          if (l < 0.08 || l > 0.94 || s < 0.10) continue;
          const bi = Math.min(11, Math.floor(h * 12));
          const w = 0.35 + s * 1.4 + (1 - Math.abs(l - 0.5) * 2) * 0.4;
          buckets[bi].w += w; buckets[bi].r += r * w; buckets[bi].g += g * w; buckets[bi].b += b * w;
        }
        let best = null;
        for (const bk of buckets) if (bk.w > 0 && (!best || bk.w > best.w)) best = bk;
        if (!best) { resolve(DEFAULT_THEME); return; }
        const [h, s, l] = rgbToHsl(best.r / best.w, best.g / best.w, best.b / best.w);
        const ns = Math.max(0.34, Math.min(0.78, s));
        const nl = Math.max(0.56, Math.min(0.72, l));
        const [r, g, b] = hslToRgb(h, ns, nl);
        resolve(`${r}, ${g}, ${b}`);
      } catch (_) { resolve(DEFAULT_THEME); }
    };
    img.onerror = () => resolve(DEFAULT_THEME);
    img.src = dataUrl;
  });
}
function cacheSet(map, key, value, max) {
  if (map.has(key)) map.delete(key);
  map.set(key, value);
  if (map.size > max) map.delete(map.keys().next().value);
}
let playCoverRetryTimer = null;
let playCoverNatural = { w: 0, h: 0 };
function fitPlayCoverFrame(w, h) {
  const frame = $('playCoverFrame'), wrap = $('playCoverWrap');
  if (!frame || !wrap) return;
  const W = wrap.clientWidth;
  if (!w || !h || !W) {
    frame.style.width = '100%';
    frame.style.height = '100%';
    return;
  }
  const ar = w / h;
  let fw, fh;
  if (ar >= 1) { fw = W; fh = W / ar; } else { fh = W; fw = W * ar; }
  frame.style.width = `${fw.toFixed(1)}px`;
  frame.style.height = `${fh.toFixed(1)}px`;
}
async function applyCoverTheme(s) {
  const reqId = ++state.player.coverReqId;
  const pic = s ? (s.pic || '') : '';
  const coverImg = $('playCover'), hiImg = $('playCoverHi'), fallback = $('playCoverFallback');
  const bgArt = $('playBgArt');
  const showFallback = () => {
    if (coverImg) coverImg.style.display = 'none';
    if (hiImg) hiImg.style.display = 'none';
    if (fallback) fallback.style.display = 'grid';
  };
  const showCover = () => {
    if (coverImg) coverImg.style.display = 'block';
    if (fallback) fallback.style.display = 'none';
  };
  const resetHi = () => {
    if (!hiImg) return;
    hiImg.onload = null; hiImg.onerror = null;
    hiImg.classList.remove('is-visible');
    hiImg.removeAttribute('src');
    hiImg.style.display = 'none';
  };
  if (playCoverRetryTimer) { clearTimeout(playCoverRetryTimer); playCoverRetryTimer = null; }
  if (coverImg) { coverImg.onload = null; coverImg.onerror = null; }
  resetHi();
  playCoverNatural = { w: 0, h: 0 };
  fitPlayCoverFrame(0, 0);
  if (!pic) {
    showFallback();
    if (coverImg) coverImg.removeAttribute('src');
    if (bgArt) bgArt.style.backgroundImage = '';
    document.documentElement.style.setProperty('--theme-rgb', DEFAULT_THEME);
    return;
  }
  showFallback();
  if (coverImg) coverImg.removeAttribute('src');
  if (bgArt) bgArt.style.backgroundImage = '';
  document.documentElement.style.setProperty('--theme-rgb', state.coverColorCache.get(pic) || DEFAULT_THEME);
  const isCurrent = () => reqId === state.player.coverReqId;
  const progressive = !(state.settings && state.settings.progressive_cover === false);
  let failures = 0, done = false, runSeq = 0, imgSeq = 0;

  const loadInto = (img, src) => new Promise((resolve) => {
    if (!img || !src || !isCurrent()) { resolve(false); return; }
    const seq = ++imgSeq;
    let settled = false;
    const finish = (ok) => {
      if (settled) return;
      settled = true;
      img.onload = null; img.onerror = null;
      resolve(!!ok && seq === imgSeq && isCurrent());
    };
    img.onload = () => finish(true);
    img.onerror = () => finish(false);
    img.src = src;
    if (img.complete && img.naturalWidth > 0) finish(true);
  });

  const applyMeta = (img, dataUrl) => {
    if (!isCurrent()) return;
    showCover();
    if (img && img.naturalWidth && img.naturalHeight) {
      playCoverNatural = { w: img.naturalWidth, h: img.naturalHeight };
      fitPlayCoverFrame(playCoverNatural.w, playCoverNatural.h);
    }
    const bgSrc = dataUrl || (img && (img.currentSrc || img.src)) || '';
    if (bgArt && bgSrc) bgArt.style.backgroundImage = `url(${JSON.stringify(bgSrc)})`;
    if (dataUrl) {
      extractThemeFromDataUrl(dataUrl).then((theme) => {
        if (!isCurrent()) return;
        cacheSet(state.coverColorCache, pic, theme, 300);
        document.documentElement.style.setProperty('--theme-rgb', theme || DEFAULT_THEME);
      }).catch(() => {});
    }
  };

  const scheduleRetry = () => {
    if (!isCurrent() || done) return;
    if (failures >= COVER_RETRY_DELAYS.length) return;
    const delay = COVER_RETRY_DELAYS[failures];
    failures++;
    if (playCoverRetryTimer) clearTimeout(playCoverRetryTimer);
    playCoverRetryTimer = setTimeout(() => {
      playCoverRetryTimer = null;
      if (isCurrent()) run();
    }, delay);
  };

  const runDirect = async (seq) => {
    const hiPic = hiresCoverUrl(pic, 800);
    let usedUrl = hiPic || pic;
    let dataUrl = '';
    if (hiPic) {
      dataUrl = state.coverDataCache.get(hiPic) || '';
      if (!dataUrl && hiPic !== pic) dataUrl = await fetchCoverData(hiPic);
      if (!isCurrent() || seq !== runSeq) return false;
    }
    if (!dataUrl) {
      usedUrl = pic;
      dataUrl = state.coverDataCache.get(pic) || '';
      if (!dataUrl) dataUrl = await fetchCoverData(pic);
      if (!isCurrent() || seq !== runSeq) return false;
    }
    const finalSrc = dataUrl || usedUrl || pic;
    const ok = await loadInto(coverImg, finalSrc);
    if (!ok) {
      if (dataUrl) { try { state.coverDataCache.delete(usedUrl); } catch (_) {} }
      return false;
    }
    if (!isCurrent() || seq !== runSeq) return false;
    applyMeta(coverImg, dataUrl);
    return true;
  };

  const runProgressive = async (seq) => {
    // 1) Low-resolution cover first so an image is visible right away.
    let lowOk = await loadInto(coverImg, pic);
    if (!isCurrent() || seq !== runSeq) return false;
    if (!lowOk) {
      let lowData = state.coverDataCache.get(pic) || '';
      if (!lowData) lowData = await fetchCoverData(pic);
      if (!isCurrent() || seq !== runSeq) return false;
      if (lowData) lowOk = await loadInto(coverImg, lowData);
      if (!isCurrent() || seq !== runSeq) return false;
    }
    if (lowOk) applyMeta(coverImg, '');
    // 2) High-resolution cover loads in the background and fades in over it.
    const hiPic = hiresCoverUrl(pic, 800) || pic;
    let hiSrc = '';
    if (hiPic) {
      hiSrc = state.coverDataCache.get(hiPic) || '';
      if (!hiSrc) hiSrc = await fetchCoverData(hiPic);
      if (!isCurrent() || seq !== runSeq) return false;
    }
    if (!hiSrc && hiPic !== pic) {
      hiSrc = state.coverDataCache.get(pic) || '';
      if (!hiSrc) hiSrc = await fetchCoverData(pic);
      if (!isCurrent() || seq !== runSeq) return false;
    }
    if (hiSrc && hiImg) {
      const pre = new Image();
      const ready = await new Promise((resolve) => {
        let settled = false;
        const donePre = (ok) => { if (settled) return; settled = true; resolve(!!ok); };
        pre.onload = () => donePre(true);
        pre.onerror = () => donePre(false);
        pre.src = hiSrc;
        if (pre.complete && pre.naturalWidth > 0) donePre(true);
      });
      if (!isCurrent() || seq !== runSeq) return false;
      if (ready) {
        hiImg.style.display = 'block';
        const okHi = await loadInto(hiImg, hiSrc);
        if (!isCurrent() || seq !== runSeq) return false;
        if (okHi) {
          if (!lowOk) showCover();
          hiImg.classList.add('is-visible');
          applyMeta(hiImg, hiSrc);
          return true;
        }
      }
    }
    return lowOk;
  };

  const run = async () => {
    if (done || !isCurrent()) return;
    const seq = ++runSeq;
    const ok = progressive ? await runProgressive(seq) : await runDirect(seq);
    if (!isCurrent() || seq !== runSeq) return;
    if (ok) { done = true; return; }
    showFallback();
    if (coverImg) coverImg.removeAttribute('src');
    resetHi();
    playCoverNatural = { w: 0, h: 0 };
    fitPlayCoverFrame(0, 0);
    scheduleRetry();
  };
  run();
}

function refreshCoverLoadingForSetting() {
  if (state.player.current) applyCoverTheme(state.player.current);
  if (state.coverFlow && state.coverFlow.open) {
    clearCoverFlowTrack();
    layoutCoverFlow();
  }
}

// ---------- Cover Flow ----------
function applyCoverFlowGlow(color) {
  const rgb = color || DEFAULT_THEME;
  const flow = $('coverFlow'), glow = $('coverFlowGlow');
  if (flow) flow.style.setProperty('--cf-rgb', rgb);
  if (glow) glow.style.setProperty('--cf-rgb', rgb);
}

let cfMouseTimer = 0;
function clearCoverFlowMouseTimer() {
  if (cfMouseTimer) { clearTimeout(cfMouseTimer); cfMouseTimer = 0; }
}
// Show Cover Flow controls (top bar, prev/next arrows, download) while the
// mouse or a touch swipe is active; hide them again after a short idle period.
function onCoverFlowMouseActivity(e) {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  if (e && e.pointerType && !['mouse', 'touch', 'pen'].includes(e.pointerType)) return;
  const flow = $('coverFlow');
  if (!flow) return;
  flow.classList.add('cf-mouse-active');
  clearCoverFlowMouseTimer();
  cfMouseTimer = setTimeout(() => {
    cfMouseTimer = 0;
    const el = $('coverFlow');
    if (el) el.classList.remove('cf-mouse-active');
  }, 2600);
}
function coverFlowDownload() {
  const cf = state.coverFlow;
  if (!cf || !cf.open || !cf.queue.length) return;
  const idx = Math.max(0, Math.min(cf.queue.length - 1, cf.displayIndex ?? cf.index));
  const s = cf.queue[idx];
  if (!s) return;
  onCoverFlowMouseActivity();
  if (s.source === 'qq') { state.qqSongs.set(s.mid, s); qqDownloadSong(s.mid); }
  else { cacheSong(s); downloadSong(s.id); }
}

function updateCoverFlowMeta(displayIndex) {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  const n = cf.queue.length;
  const rawIdx = Number.isInteger(displayIndex) ? displayIndex : (cf.displayIndex ?? cf.index);
  const idx = Math.max(0, Math.min(n - 1, rawIdx));
  const count = $('coverFlowCount');
  if (count) count.textContent = n ? `${idx + 1} / ${n}` : '0 / 0';
  const prev = $('coverFlowPrev'), next = $('coverFlowNext');
  if (prev) prev.disabled = idx <= 0;
  if (next) next.disabled = idx >= n - 1;
  const s = cf.queue[idx] || state.player.current;
  if (!s) return;
  const title = $('coverFlowTitle');
  if (title) title.textContent = s.name || tr('未知歌曲');
  const sub = $('coverFlowSub');
  if (sub) sub.textContent = [s.artist, s.album].filter(Boolean).join(' · ') || tr('未知艺术家');
  const playing = idx === state.player.index;
  const badge = $('coverFlowState');
  if (badge) {
    badge.textContent = playing ? tr('正在播放') : '';
    badge.classList.toggle('is-playing', playing);
    badge.classList.toggle('hidden', !playing);
  }
}

function clearCoverFlowSlideAnims() {
  const track = $('coverFlowTrack');
  if (!track) return;
  if (track._cfSlideAnims) {
    for (const anim of track._cfSlideAnims) { try { anim.cancel(); } catch (_) {} }
    track._cfSlideAnims = null;
  }
  track.style.transform = '';
  track.style.opacity = '';
}

function cancelCoverFlowSlide() {
  const cf = state.coverFlow;
  if (!cf) return;
  cf.slideToken = (cf.slideToken || 0) + 1;
  cf.sliding = false;
  cf.slideTarget = cf.index;
  clearCoverFlowSlideAnims();
}

const cfDelay = (ms) => new Promise(resolve => setTimeout(resolve, ms));

// Animate Cover Flow selection to `target` without blocking callers.
// Adjacent steps use the CSS card transitions; short gaps slide through each
// intermediate cover; large jumps (e.g. shuffle) slide the old strip out and
// the target strip in so even big changes read as a continuous swipe.
async function animateCoverFlowTo(target) {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  cf.slideTarget = target;
  if (cf.sliding) return;
  cf.sliding = true;
  const token = ++cf.slideToken;
  clearCoverFlowSlideAnims();
  try {
    while (cf.open && token === cf.slideToken) {
      const to = cf.slideTarget;
      if (to === cf.index) break;
      const delta = to - cf.index;
      const ad = Math.abs(delta);
      if (ad <= 4) {
        for (let step = 0; step < ad; step++) {
          if (!cf.open || token !== cf.slideToken) return;
          if (cf.slideTarget === cf.index) break;
          if (Math.abs(cf.slideTarget - cf.index) > 4) break;
          cf.index += Math.sign(cf.slideTarget - cf.index);
          layoutCoverFlow();
          if (cf.slideTarget === cf.index) break;
          await cfDelay(95);
        }
        if (cf.slideTarget === cf.index) break;
        continue;
      }
      const track = $('coverFlowTrack'), stage = $('coverFlowStage');
      if (!track || !stage) { cf.index = to; layoutCoverFlow(); break; }
      const dir = Math.sign(delta);
      const stageW = stage.clientWidth || window.innerWidth;
      const dist = Math.min(stageW * 0.48, 540);
      const out = track.animate(
        [{ transform: 'translateX(0px)', opacity: 1 }, { transform: `translateX(${(-dir * dist).toFixed(1)}px)`, opacity: 0 }],
        { duration: 165, easing: 'cubic-bezier(.4,0,.75,.35)', fill: 'forwards' }
      );
      track._cfSlideAnims = [out];
      try { await out.finished; } catch (_) {}
      if (!cf.open || token !== cf.slideToken) return;
      const swapTo = cf.slideTarget;
      const inDir = Math.sign(swapTo - cf.index) || dir;
      cf.index = swapTo;
      layoutCoverFlow();
      const inn = track.animate(
        [{ transform: `translateX(${(inDir * dist).toFixed(1)}px)`, opacity: 0 }, { transform: 'translateX(0px)', opacity: 1 }],
        { duration: 300, easing: 'cubic-bezier(.16,.78,.24,1)', fill: 'both' }
      );
      track._cfSlideAnims = [out, inn];
      try { await inn.finished; } catch (_) {}
      if (!cf.open || token !== cf.slideToken) return;
      clearCoverFlowSlideAnims();
    }
  } finally {
    if (token === cf.slideToken) {
      clearCoverFlowSlideAnims();
      cf.sliding = false;
      if (cf.open) layoutCoverFlow();
    }
  }
}

function refreshCoverFlowPlaying() {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  const idx = state.player.index;
  const changed = cf.playingIndex !== idx;
  cf.playingIndex = idx;
  const flow = $('coverFlow');
  if (flow) flow.classList.toggle('cf-paused', !audioEl().src || audioEl().paused);
  if (changed && idx >= 0 && idx < cf.queue.length) {
    // Next / previous / auto-advance: smoothly slide the newly playing song's
    // cover to the center, taking over whatever cover the user was browsing.
    animateCoverFlowTo(idx);
    return;
  }
  const track = $('coverFlowTrack');
  if (track) {
    for (const el of track.children) {
      el.classList.toggle('playing', Number(el.dataset.cfIndex) === idx);
    }
  }
  updateCoverFlowMeta();
}

// Fit a cover inside the square Cover Flow slot while keeping its natural
// aspect ratio, so non-square / irregular covers show in full without cropping.
function fitCoverFlowFrame(item, w, h) {
  const cf = state.coverFlow;
  const size = (cf && cf.size) || 300;
  if (!item) return;
  if (!w || !h) {
    item.style.setProperty('--cf-w', size + 'px');
    item.style.setProperty('--cf-h', size + 'px');
    return;
  }
  const ar = w / h;
  let fw, fh;
  if (ar >= 1) { fw = size; fh = size / ar; } else { fh = size; fw = size * ar; }
  item.style.setProperty('--cf-w', fw.toFixed(1) + 'px');
  item.style.setProperty('--cf-h', fh.toFixed(1) + 'px');
}

async function loadCoverFlowArt(item, idx) {
  const cf = state.coverFlow;
  if (!cf || !cf.open || !item) return;
  const s = cf.queue[idx];
  if (!s) return;
  const pic = s.pic || '';
  const token = pic || '__none__';
  if (item.dataset.cfLoadedPic === token) return;
  item.dataset.cfLoadedPic = token;
  delete item.dataset.cfNatW;
  delete item.dataset.cfNatH;
  fitCoverFlowFrame(item, 0, 0);
  item.classList.remove('cf-img-ready', 'cf-img-hi-ready');
  const img = item.querySelector('.cf-img:not(.cf-img-hi)');
  const hiImg = item.querySelector('.cf-img-hi');
  if (hiImg) { hiImg.onload = null; hiImg.onerror = null; hiImg.removeAttribute('src'); }
  const cachedColor = pic ? state.coverColorCache.get(pic) : '';
  const currentToken = () => state.coverFlow && state.coverFlow.open && item.isConnected && item.dataset.cfLoadedPic === token;
  const applyTheme = (theme) => {
    if (!theme || item.dataset.cfLoadedPic !== token) return;
    item.style.setProperty('--cf-rgb', theme);
    if (state.coverFlow && state.coverFlow.open && (state.coverFlow.displayIndex ?? state.coverFlow.index) === idx) applyCoverFlowGlow(theme);
  };
  item.style.setProperty('--cf-rgb', cachedColor || DEFAULT_THEME);
  if ((cf.displayIndex ?? cf.index) === idx) applyCoverFlowGlow(cachedColor || DEFAULT_THEME);
  if (!pic || !img) return;
  if (cachedColor) applyTheme(cachedColor);
  const progressive = !(state.settings && state.settings.progressive_cover === false);
  const setNat = (sourceImg) => {
    if (!sourceImg || !sourceImg.naturalWidth || !sourceImg.naturalHeight) return;
    item.dataset.cfNatW = String(sourceImg.naturalWidth);
    item.dataset.cfNatH = String(sourceImg.naturalHeight);
    fitCoverFlowFrame(item, sourceImg.naturalWidth, sourceImg.naturalHeight);
  };
  const loadImg = (target, src) => new Promise((resolve) => {
    if (!target || !src || !currentToken()) { resolve(false); return; }
    let settled = false;
    const finish = (ok) => {
      if (settled) return;
      settled = true;
      target.onload = null; target.onerror = null;
      resolve(!!ok && currentToken());
    };
    target.onload = () => finish(true);
    target.onerror = () => finish(false);
    target.src = src;
    if (target.complete && target.naturalWidth > 0) finish(true);
  });
  const extractColor = (dataUrl) => {
    if (!dataUrl || cachedColor) return;
    extractThemeFromDataUrl(dataUrl).then((theme) => {
      cacheSet(state.coverColorCache, pic, theme, 300);
      applyTheme(theme);
    }).catch(() => {});
  };
  if (progressive) {
    // Low-resolution cover first so every cover displays an image quickly.
    const lowSrc = state.coverDataCache.get(pic) || pic;
    let lowOk = await loadImg(img, lowSrc);
    if (!lowOk && currentToken()) {
      const lowData = state.coverDataCache.get(pic) || await fetchCoverData(pic);
      if (currentToken() && lowData) lowOk = await loadImg(img, lowData);
    }
    if (!currentToken()) return;
    if (lowOk) {
      item.classList.add('cf-img-ready');
      setNat(img);
    }
    extractColor(state.coverDataCache.get(pic) || '');
    // High-resolution cover fades in on top once it is available.
    const hiPic = hiresCoverUrl(pic, 1200);
    let hiSrc = '';
    if (hiPic) {
      hiSrc = state.coverDataCache.get(hiPic) || await fetchCoverData(hiPic);
      if (!currentToken()) return;
    }
    if (!hiSrc && hiPic && hiPic !== pic) {
      hiSrc = state.coverDataCache.get(pic) || await fetchCoverData(pic);
      if (!currentToken()) return;
    }
    if (hiSrc && hiImg) {
      const hiOk = await loadImg(hiImg, hiSrc);
      if (!currentToken()) return;
      if (hiOk) {
        if (!lowOk) img.classList.remove('cf-img-ready');
        item.classList.add('cf-img-ready', 'cf-img-hi-ready');
        setNat(hiImg);
        extractColor(hiSrc);
      }
    }
    return;
  }
  // Progressive loading disabled: load the high-resolution cover directly.
  const hiPic = hiresCoverUrl(pic, 1200);
  let dataUrl = '';
  if (hiPic) {
    dataUrl = state.coverDataCache.get(hiPic) || '';
    if (!dataUrl && hiPic !== pic) dataUrl = await fetchCoverData(hiPic);
    if (!currentToken()) return;
  }
  if (!dataUrl) {
    dataUrl = state.coverDataCache.get(pic) || '';
    if (!dataUrl) dataUrl = await fetchCoverData(pic);
    if (!currentToken()) return;
  }
  const targetSrc = dataUrl || hiPic || pic;
  const ok = await loadImg(img, targetSrc);
  if (!currentToken()) return;
  if (ok) {
    item.classList.add('cf-img-ready');
    setNat(img);
  }
  const colorSource = dataUrl || (/^(data:|blob:)/i.test(pic) ? pic : '');
  extractColor(colorSource);
}

function createCoverFlowItem(idx) {
  const cf = state.coverFlow;
  const s = cf.queue[idx];
  const el = document.createElement('button');
  el.className = 'cf-item' + (idx === state.player.index ? ' playing' : '');
  el.type = 'button';
  el.dataset.cfIndex = String(idx);
  const name = s.name || tr('未知歌曲');
  const label = `${name}${s.artist ? ' - ' + s.artist : ''}`;
  el.title = label;
  el.setAttribute('aria-label', label);
  el.innerHTML = `<span class="cf-frame">
      <span class="cf-halo" aria-hidden="true"></span>
      <span class="cf-art">
        <img class="cf-img" alt="" decoding="async" referrerpolicy="no-referrer">
        <img class="cf-img cf-img-hi" alt="" decoding="async" referrerpolicy="no-referrer">
        <span class="cf-fallback" aria-hidden="true"><morph-icon data-icon="music-2" data-size="46" data-stroke="1.4"></morph-icon></span>
        <span class="cf-shade" aria-hidden="true"></span>
        <span class="cf-now" aria-hidden="true"><i></i><i></i><i></i></span>
      </span>
    </span>`;
  el.addEventListener('click', () => onCoverFlowItemClick(idx));
  initMorphIcons(el);
  return el;
}

let cfDrag = null;
let cfDragRaf = 0;
function cancelCoverFlowDragRaf() {
  if (cfDragRaf) { try { cancelAnimationFrame(cfDragRaf); } catch (_) {} cfDragRaf = 0; }
}
function clearCoverFlowTrack() {
  const track = $('coverFlowTrack');
  if (!track) return;
  for (const el of track.children) {
    el.querySelectorAll('img').forEach(img => { img.onload = null; img.onerror = null; img.removeAttribute('src'); });
  }
  track.innerHTML = '';
}
function positionCoverFlowItems(center, geom) {
  const cf = state.coverFlow;
  const track = $('coverFlowTrack');
  if (!cf || !track) return -1;
  const { size, step, spread, range } = geom;
  const len = cf.queue.length;
  if (!len) return 0;
  const nearest = Math.max(0, Math.min(len - 1, Math.round(center)));
  cf.displayIndex = nearest;
  // Keep only a small window of cards in the DOM (visible covers plus one
  // preloaded buffer on each side), recentred continuously while dragging.
  const win = range + 1;
  const lo = Math.max(0, nearest - win);
  const hi = Math.min(len - 1, nearest + win);
  for (const el of Array.from(track.children)) {
    const idx = Number(el.dataset.cfIndex);
    if (idx < lo || idx > hi) {
      el.querySelectorAll('img').forEach(img => { img.onload = null; img.onerror = null; img.removeAttribute('src'); });
      el.remove();
    }
  }
  const existing = new Set(Array.from(track.children, el => Number(el.dataset.cfIndex)));
  for (let idx = lo; idx <= hi; idx++) {
    if (!existing.has(idx)) {
      const el = createCoverFlowItem(idx);
      track.appendChild(el);
      existing.add(idx);
      loadCoverFlowArt(el, idx);
    }
  }
  for (const el of Array.from(track.children)) {
    const idx = Number(el.dataset.cfIndex);
    const off = idx - center;
    const a = Math.abs(off);
    if (el.dataset.cfNatW && el.dataset.cfNatH) fitCoverFlowFrame(el, Number(el.dataset.cfNatW), Number(el.dataset.cfNatH));
    else fitCoverFlowFrame(el, 0, 0);
    // Continuous interpolation between the centre slot and the side slots so
    // covers follow the pointer/finger in real time during a drag.
    let x, z, ry, scale, opacity;
    if (a <= 1) {
      x = off * step;
      z = -a * size * 0.22;
      ry = -56 * off;
      scale = 1 - 0.14 * a;
      opacity = 1 - 0.22 * a;
    } else {
      const sgn = off > 0 ? 1 : -1;
      x = sgn * (step + (a - 1) * spread);
      z = -a * size * 0.22;
      ry = sgn > 0 ? -56 : 56;
      scale = Math.max(0.58, 0.86 - (a - 1) * 0.075);
      opacity = Math.max(0.28, 0.78 - (a - 1) * 0.17);
    }
    el.style.setProperty('--cf-x', x.toFixed(1) + 'px');
    el.style.setProperty('--cf-z', z.toFixed(1) + 'px');
    el.style.setProperty('--cf-ry', ry.toFixed(2) + 'deg');
    el.style.setProperty('--cf-s', scale.toFixed(3));
    el.style.setProperty('--cf-o', Math.max(0, Math.min(1, opacity)).toFixed(3));
    el.style.zIndex = String(Math.round(100 - a * 10));
    const hidden = a > range;
    const isSel = idx === nearest;
    el.classList.toggle('cf-hidden', hidden);
    el.classList.toggle('selected', isSel);
    el.classList.toggle('side', !isSel);
    el.classList.toggle('playing', idx === state.player.index);
    el.tabIndex = isSel ? 0 : -1;
    if (hidden) el.setAttribute('aria-hidden', 'true'); else el.removeAttribute('aria-hidden');
    el.setAttribute('aria-current', isSel ? 'true' : 'false');
  }
  const sel = track.querySelector(`.cf-item[data-cf-index="${nearest}"]`);
  applyCoverFlowGlow(sel ? (sel.style.getPropertyValue('--cf-rgb') || DEFAULT_THEME) : DEFAULT_THEME);
  return nearest;
}

function layoutCoverFlow() {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  const stage = $('coverFlowStage'), track = $('coverFlowTrack');
  if (!stage || !track) return;
  const flow = $('coverFlow');
  const topbar = document.querySelector('.cover-flow-top');
  const footer = document.querySelector('.cover-flow-footer');
  const w = stage.clientWidth || window.innerWidth;
  const vh = (flow && flow.clientHeight) || window.innerHeight || 600;
  const topH = topbar ? topbar.offsetHeight : 0;
  const stageH = stage.clientHeight || Math.max(120, vh - topH);
  const stageTop = stage.offsetTop || topH;
  const trackTop = stageTop + stageH * 0.35;
  // The glow is a direct child of .cover-flow (not the clipped stage), so set
  // its center to the cover track center; otherwise the stage top would cut it.
  const glow = $('coverFlowGlow');
  if (glow) {
    glow.style.top = Math.round(trackTop) + 'px';
    glow.style.setProperty('--cf-glow-top', Math.round(trackTop) + 'px');
  }
  // Reserve room below the cover for the title / artist / lyric block so the
  // song title can never overlap the album cover at any window size.
  const footerMin = vh < 600 ? 104 : (vh < 760 ? 122 : 142);
  const gap = 12;
  const maxByFooter = 2 * (vh - footerMin - gap - trackTop);
  const maxByTop = 2 * (trackTop - topH - 6);
  const hardMax = Math.min(620, w * 0.30, stageH * 0.60, vh * 0.56, maxByFooter, maxByTop);
  const size = Math.round(Math.max(112, Math.min(620, hardMax)));
  cf.size = size;
  track.style.setProperty('--cf-size', size + 'px');
  const step = size * 0.64;
  const spread = size * 0.30;
  let range = 3;
  while (range < 5) {
    const nextRange = range + 1;
    const xNext = step + (nextRange - 1) * spread;
    if (xNext > w / 2 - size * 0.24) break;
    range = nextRange;
  }
  cf.range = range;
  cf.geom = { size, step, spread, range };
  cf.displayIndex = cf.index;
  positionCoverFlowItems(cf.index, cf.geom);
  const coverBottom = trackTop + size / 2;
  if (footer) {
    const maxTop = Math.max(0, vh - footerMin);
    const wantTop = Math.max(vh * 0.5, coverBottom + gap);
    const top = Math.max(0, Math.min(wantTop, maxTop));
    footer.style.top = Math.round(top) + 'px';
  }
  const navTop = stageTop + stageH * 0.35;
  const prevBtn = $('coverFlowPrev'), nextBtn = $('coverFlowNext');
  if (prevBtn) prevBtn.style.top = navTop + 'px';
  if (nextBtn) nextBtn.style.top = navTop + 'px';
  if (flow) flow.classList.toggle('cf-paused', !audioEl().src || audioEl().paused);
  updateCoverFlowMeta(cf.index);
  syncCoverFlowLyric();
}

function openCoverFlow() {
  if (!state.player.current) {
    toast(tr('还没有播放歌曲，请先点击歌曲播放'), 'err');
    return;
  }
  const queue = (state.player.queue || []).filter(Boolean);
  if (!queue.length) return;
  const cf = state.coverFlow;
  cf.queue = queue.slice();
  const cur = currentQueueIndex();
  cf.index = cur >= 0 && cur < cf.queue.length ? cur : 0;
  cf.playingIndex = state.player.index;
  cf.open = true;
  cf.size = 0;
  cf.dragJustEnded = 0;
  cf.displayIndex = cf.index;
  cf.geom = null;
  cf.sliding = false;
  cf.slideTarget = cf.index;
  cf.slideToken = (cf.slideToken || 0) + 1;
  cf.lyricVisible = false;
  cf.lyricLine = -2;
  cf.lyricLinesRef = null;
  cf.lyricWords = [];
  cf.lyricFitWidth = 0;
  stopCoverFlowLyricLoop();
  stopPlayerControlsIdleTimer();
  const pvNow = $('playView');
  if (pvNow) pvNow.classList.remove('controls-idle');
  clearCoverFlowSlideAnims();
  cfDrag = null;
  cancelCoverFlowDragRaf();
  const ae = document.activeElement;
  if (ae && ae !== document.body && /^(INPUT|SELECT|TEXTAREA)$/.test(ae.tagName)) {
    try { ae.blur(); } catch (_) {}
  }
  $('playQueuePanel').classList.add('hidden');
  state.player.queueOpen = false;
  const pv = $('playView');
  if (pv) pv.classList.add('cover-flow-open');
  const flow = $('coverFlow');
  if (flow) flow.classList.remove('hidden', 'cf-dragging', 'cf-paused', 'cf-mouse-active');
  updateFullscreenIcons(state.fullscreen);
  clearCoverFlowMouseTimer();
  clearCoverFlowTrack();
  applyCoverFlowGlow(DEFAULT_THEME);
  layoutCoverFlow();
  requestAnimationFrame(() => { if (state.coverFlow.open) layoutCoverFlow(); });
}

function closeCoverFlow() {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  cf.open = false;
  cancelCoverFlowSlide();
  cfDrag = null;
  cancelCoverFlowDragRaf();
  clearCoverFlowMouseTimer();
  const flow = $('coverFlow');
  if (flow) flow.classList.add('hidden');
  if (flow) flow.classList.remove('cf-dragging', 'cf-mouse-active');
  const pv = $('playView');
  if (pv) pv.classList.remove('cover-flow-open');
  clearCoverFlowTrack();
  stopCoverFlowLyricLoop();
  const lyricEl = $('coverFlowLyric');
  if (lyricEl) {
    lyricEl.classList.add('hidden');
    lyricEl.innerHTML = '';
    lyricEl.classList.remove('is-empty');
    lyricEl.style.fontSize = '';
  }
  cf.lyricVisible = false;
  cf.lyricLine = -2;
  cf.lyricLinesRef = null;
  cf.lyricWords = [];
  cf.lyricFitWidth = 0;
  requestAnimationFrame(resumePlayerAfterCoverFlow);
}

function setCoverFlowIndex(idx) {
  const cf = state.coverFlow;
  if (!cf || !cf.open || !cf.queue.length) return;
  const next = Math.max(0, Math.min(cf.queue.length - 1, idx));
  if (next === cf.index) return;
  cancelCoverFlowSlide();
  cf.index = next;
  cf.slideTarget = next;
  layoutCoverFlow();
}

function stepCoverFlow(delta) {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  setCoverFlowIndex(cf.index + delta);
}

async function onCoverFlowItemClick(idx) {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  if (cf.dragJustEnded && performance.now() - cf.dragJustEnded < 400) return;
  if (idx !== cf.index) { setCoverFlowIndex(idx); return; }
  if (idx === state.player.index) { closeCoverFlow(); return; }
  closeCoverFlow();
  await playQueueIndex(idx);
}

// Enter on a selected non-playing cover: start playback while staying in
// Cover Flow (do not return to the regular player view).
async function playCoverFlowSelection() {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  const idx = cf.index;
  if (idx === state.player.index) return;
  cancelCoverFlowSlide();
  await playQueueIndex(idx);
}

function applyCoverFlowLiveDrag() {
  cfDragRaf = 0;
  const cf = state.coverFlow;
  if (!cf || !cf.open || !cfDrag || !cfDrag.active) return;
  const geom = cf.geom;
  const len = cf.queue.length;
  if (!geom || !len) return;
  const unit = cfDrag.unit || Math.max(80, geom.size * 0.44);
  let center = cf.index - cfDrag.dx / unit;
  const maxCenter = len - 1;
  if (center < 0) center *= 0.35;
  else if (center > maxCenter) center = maxCenter + (center - maxCenter) * 0.35;
  cfDrag.center = center;
  const prevDisplay = cf.displayIndex;
  const nearest = positionCoverFlowItems(center, geom);
  if (nearest !== prevDisplay) updateCoverFlowMeta(nearest);
}
function scheduleCoverFlowLiveDrag() {
  if (cfDragRaf) return;
  cfDragRaf = requestAnimationFrame(applyCoverFlowLiveDrag);
}

function cfDragUnit(pointerType, size) {
  // Touch drags map finger travel to cover movement more directly (and with a
  // smaller unit than before) so covers stay glued to the finger; mouse drags
  // keep a slightly calmer ratio.
  return pointerType === 'touch' ? Math.max(62, size * 0.33) : Math.max(86, size * 0.44);
}

function onCoverFlowPointerDown(e) {
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  if (e.pointerType === 'mouse' && e.button !== 0) return;
  cancelCoverFlowSlide();
  cancelCoverFlowDragRaf();
  const now = performance.now();
  const geom = cf.geom || { size: cf.size || 300 };
  const pointerType = e.pointerType || 'mouse';
  cfDrag = {
    id: e.pointerId, pointerType, startX: e.clientX, startY: e.clientY, dx: 0,
    active: false, lastX: e.clientX, lastT: now, lastMoveT: now, vel: 0,
    samples: [{ x: e.clientX, t: now }],
    unit: cfDragUnit(pointerType, geom.size || cf.size || 300),
    center: cf.index,
  };
}

function onCoverFlowPointerMove(e) {
  if (!cfDrag || e.pointerId !== cfDrag.id) return;
  let dx = e.clientX - cfDrag.startX;
  const dy = e.clientY - cfDrag.startY;
  const threshold = cfDrag.pointerType === 'touch' ? 5 : 8;
  if (!cfDrag.active) {
    if (Math.abs(dx) < threshold) return;
    if (Math.abs(dy) > Math.abs(dx) * 1.15) { cfDrag = null; return; }
    cfDrag.active = true;
    // Re-anchor at the activation point so live movement starts smoothly with
    // no jump; covers then follow the pointer/finger immediately.
    cfDrag.startX = e.clientX;
    cfDrag.startY = e.clientY;
    dx = 0;
    cfDrag.lastX = e.clientX;
    cfDrag.lastT = performance.now();
    cfDrag.lastMoveT = cfDrag.lastT;
    cfDrag.vel = 0;
    cfDrag.samples = [{ x: e.clientX, t: cfDrag.lastT }];
    const stage = $('coverFlowStage');
    const flow = $('coverFlow');
    if (stage && stage.setPointerCapture) { try { stage.setPointerCapture(e.pointerId); } catch (_) {} }
    if (flow) flow.classList.add('cf-dragging');
  } else {
    const now = performance.now();
    const dt = Math.max(1, now - cfDrag.lastT);
    const instV = (e.clientX - cfDrag.lastX) / dt; // px per ms
    cfDrag.vel = cfDrag.vel * 0.55 + instV * 0.45;
    cfDrag.lastX = e.clientX;
    cfDrag.lastT = now;
    cfDrag.lastMoveT = now;
    cfDrag.samples.push({ x: e.clientX, t: now });
    // Keep only the last ~110 ms of movement for a stable fling velocity.
    while (cfDrag.samples.length > 2 && now - cfDrag.samples[0].t > 110) cfDrag.samples.shift();
    cfDrag.dx = dx;
    // Apply synchronously inside the pointer event rather than waiting for the
    // next animation frame: this removes a frame of lag and feels more responsive.
    cancelCoverFlowDragRaf();
    applyCoverFlowLiveDrag();
  }
  if (e.cancelable) e.preventDefault();
}

function endCoverFlowDrag(e) {
  if (!cfDrag) return;
  if (e && e.pointerId !== undefined && e.pointerId !== cfDrag.id) return;
  // Touch pointers have implicit capture on the pressed cover; when the drag
  // moves capture to the stage, the child's bubbling lostpointercapture must
  // not end the gesture.
  if (e && e.type === 'lostpointercapture') {
    const stageEl = $('coverFlowStage');
    if (stageEl && e.target !== stageEl) return;
  }
  const drag = cfDrag;
  cfDrag = null;
  cancelCoverFlowDragRaf();
  const stage = $('coverFlowStage');
  if (stage && stage.releasePointerCapture && stage.hasPointerCapture && stage.hasPointerCapture(drag.id)) {
    try { stage.releasePointerCapture(drag.id); } catch (_) {}
  }
  const flow = $('coverFlow');
  if (flow) flow.classList.remove('cf-dragging');
  if (!drag.active) return;
  const cf = state.coverFlow;
  if (!cf || !cf.open) return;
  cf.dragJustEnded = performance.now();
  const geom = cf.geom || { size: cf.size || 300, step: (cf.size || 300) * 0.64, spread: (cf.size || 300) * 0.30, range: cf.range || 3 };
  const unit = drag.unit || Math.max(80, geom.size * 0.44);
  const len = cf.queue.length;
  if (!len) return;
  const dx = drag.dx;
  const now = performance.now();
  const idle = now - drag.lastMoveT;
  let speed = 0;
  if (idle <= 140) {
    const samples = drag.samples || [];
    if (samples.length >= 2) {
      const first = samples[0], last = samples[samples.length - 1];
      const dt = Math.max(1, last.t - first.t);
      speed = (last.x - first.x) / dt;
    } else {
      speed = drag.vel;
    }
  }
  const absSpeed = Math.abs(speed);
  const isTouch = drag.pointerType === 'touch';
  // Momentum: projected fling distance grows linearly with flick speed, and
  // harder swipes get an extra boost so a strong flick can skip many covers.
  let momentum = 0;
  if (absSpeed > 0.16) {
    const flingMs = isTouch ? 380 : 310;
    const boostMs = absSpeed > 0.9 ? (isTouch ? 560 : 380) * (absSpeed - 0.9) : 0;
    const projectedPx = absSpeed * flingMs + boostMs;
    momentum = -Math.sign(speed) * Math.min(60 * unit, projectedPx / unit);
  }
  let targetFloat = (cf.index - dx / unit) + momentum;
  if (Math.abs(dx) < 10 && absSpeed < 0.25) targetFloat = cf.index;
  const target = Math.max(0, Math.min(len - 1, Math.round(targetFloat)));
  if (target !== cf.index) {
    if (Math.abs(target - cf.index) >= 2) animateCoverFlowTo(target);
    else setCoverFlowIndex(target);
  } else {
    layoutCoverFlow();
  }
}

// ---------- Full player view ----------
const PLAY_CONTROLS_IDLE_MS = 3000;
let playIdleTimer = null;
function playerControlsIdleAllowed() {
  const pv = $('playView');
  if (!pv || pv.classList.contains('hidden')) return false;
  if (state.coverFlow && state.coverFlow.open) return false;
  if (state.player.queueOpen) return false;
  if (document.querySelector('.modal-mask:not(.hidden)')) return false;
  return true;
}
function stopPlayerControlsIdleTimer() {
  if (playIdleTimer) { clearTimeout(playIdleTimer); playIdleTimer = null; }
}
function updateIdleSpectrumShift() {
  const pv = $('playView'), row = document.querySelector('.play-control-row'), prog = document.querySelector('.play-progress-row'), controls = document.querySelector('.play-controls'), spec = document.querySelector('.play-spectrum-wrap');
  if (!pv || !row || !controls) return;
  const cs = getComputedStyle(controls);
  const gap = parseFloat(cs.rowGap) || 0;
  const padBottom = parseFloat(cs.paddingBottom) || 0;
  const specMargin = spec ? (parseFloat(getComputedStyle(spec).marginBottom) || 0) : 0;
  const rowH = row.getBoundingClientRect().height;
  const progH = prog ? prog.getBoundingClientRect().height : 0;
  // Both the control row and the progress row fade out when idle; slide the
  // spectrum all the way down across their combined space and the bottom
  // padding so its lower edge sits flush against the bottom of the window.
  const shift = Math.max(0, Math.round(rowH + progH + gap * 2 + padBottom + specMargin));
  pv.style.setProperty('--idle-spectrum-shift', shift + 'px');
}
function resetPlayerControlsIdleTimer() {
  stopPlayerControlsIdleTimer();
  if (!playerControlsIdleAllowed()) return;
  playIdleTimer = setTimeout(() => {
    playIdleTimer = null;
    if (!playerControlsIdleAllowed()) return;
    const pv = $('playView');
    if (pv) pv.classList.add('controls-idle');
    updateIdleSpectrumShift();
  }, PLAY_CONTROLS_IDLE_MS);
}
function wakePlayerControls() {
  if (!playerControlsIdleAllowed()) return;
  const pv = $('playView');
  if (pv) pv.classList.remove('controls-idle');
  resetPlayerControlsIdleTimer();
}
function onPlayerPointerActivity() {
  if (!playerControlsIdleAllowed()) return;
  wakePlayerControls();
}
function openPlayerView() {
  if (!state.player.current) {
    toast(tr('还没有播放歌曲，请先点击歌曲播放'), 'err');
    return;
  }
  $('playView').classList.remove('hidden');
  document.documentElement.classList.add('play-open');
  $('playQueuePanel').classList.add('hidden');
  state.player.queueOpen = false;
  updateFullscreenIcons(state.fullscreen);
  warmSpectrumAudio();
  fitPlayCoverFrame(playCoverNatural.w, playCoverNatural.h);
  syncPlayView(true);
  updateProgressUI(audioEl());
  state.player.activeLyric = -1;
  syncPlayLyrics();
  wakePlayerControls();
  applySpectrumSetting();
  startPlayerLoop();
}
function closePlayerView() {
  closeCoverFlow();
  stopPlayerControlsIdleTimer();
  cancelSpectrumDecay();
  $('playView').classList.remove('controls-idle');
  $('playView').classList.add('hidden');
  document.documentElement.classList.remove('play-open');
  $('playQueuePanel').classList.add('hidden');
  state.player.queueOpen = false;
}
function togglePlaylistPanel(force) {
  const panel = $('playQueuePanel');
  const show = typeof force === 'boolean' ? force : panel.classList.contains('hidden');
  panel.classList.toggle('hidden', !show);
  state.player.queueOpen = show;
  if (show) {
    stopPlayerControlsIdleTimer();
    const pv = $('playView');
    if (pv) pv.classList.remove('controls-idle');
    renderPlayQueue();
  } else {
    resetPlayerControlsIdleTimer();
  }
}
function renderPlayQueue() {
  const list = state.player.queue || [];
  $('playQueueCount').textContent = list.length;
  $('playQueueSub').textContent = tr('{n} 首', { n: list.length });
  const box = $('playQueueList');
  if (!list.length) { box.innerHTML = `<div class="play-queue-empty">${tr('播放列表为空')}</div>`; setupLazyCovers(box); return; }
  box.innerHTML = list.map((s, i) => `<button class="play-queue-item ${i === state.player.index ? 'active' : ''}" onclick="playQueueIndex(${i})">
    ${s.pic ? `<img class="lazy-cover" alt="" data-cover-src="${esc(s.pic)}" decoding="async">` : '<div class="play-queue-cover"></div>'}
    <div class="play-queue-main"><div class="play-queue-name"><span class="play-queue-name-text">${esc(s.name || tr('未知歌曲'))}</span>${s.vip ? '<span class="vip-badge">VIP</span>' : ''}</div><div class="play-queue-artist">${esc(s.artist || '')}</div></div>
    <div class="play-queue-dur">${s.duration ? fmtDuration(Number(s.duration)) : ''}</div>
  </button>`).join('');
  setupLazyCovers(box);
}
async function playQueueIndex(i) {
  if (!state.player.queue[i]) return;
  const cur = currentQueueIndex();
  if (state.player.mode === 'random' && cur >= 0 && cur !== i) rememberPlayedIndex();
  state.player.index = i;
  renderPlayQueueIfOpen();
  await playCurrent(false);
}
function renderPlayQueueIfOpen() { if (!$('playQueuePanel').classList.contains('hidden')) renderPlayQueue(); }
// actualQuality state: null | 'loading' | 'error' | { label, quality, degraded }
function setActualQuality(info) {
  state.player.actualQuality = info || null;
  const el = $('playActualQuality');
  if (!el) return;
  if (!info) { el.textContent = tr('音质 —'); return; }
  if (info === 'loading') { el.textContent = tr('正在获取音质…'); return; }
  if (info === 'error') { el.textContent = tr('音质获取失败'); return; }
  const label = trQuality(info.label || info.quality || '');
  el.textContent = `${label}${info.degraded ? tr(' · 已自动降级') : ''}`;
}
function syncPlayView(forceMeta = false) {
  const s = state.player.current;
  const a = audioEl();
  updateNowPlayingSource(s);
  const hasVip = !!(s && s.vip);
  const pvip = $('playerVipBadge'); if (pvip) pvip.classList.toggle('hidden', !hasVip);
  const plvip = $('playVipBadge'); if (plvip) plvip.classList.toggle('hidden', !hasVip);
  if (s) {
    const key = `${songSource(s)}:${songKey(s)}`;
    if (forceMeta || $('playTitle').dataset.songKey !== key) {
      $('playTitle').dataset.songKey = key;
      $('playSource').textContent = songSourceName(s);
      $('playTitle').textContent = s.name || tr('未知歌曲');
      $('playArtist').textContent = s.artist || tr('未知艺术家');
      $('playAlbum').textContent = s.album ? tr('专辑 · {album}', { album: s.album }) : '';
    }
  }
  updatePlayIcons();
  updateFavoriteUI();
  const qlen = (state.player.queue || []).length;
  $('playQueueCount').textContent = qlen;
  const qsub = $('playQueueSub'); if (qsub) qsub.textContent = tr('{n} 首', { n: qlen });
  renderPlayQueueIfOpen();
  if (state.coverFlow && state.coverFlow.open) refreshCoverFlowPlaying();
}
function updateProgressUI(a) {
  const hasSrc = audioLoadedForCurrent();
  let d = hasSrc && isFinite(a.duration) && a.duration > 0 ? a.duration : 0;
  let cur = hasSrc ? (Number(a.currentTime) || 0) : 0;
  if (!hasSrc || !d) {
    const s = state.player.current;
    if (s) {
      const pending = state.player.resumeKey === songPlaybackKey(s);
      const pendingTime = pending ? (Number(state.player.resumeTime) || 0) : 0;
      if (!d) d = Number(s.duration) || (pending ? (Number(state.player.resumeDuration) || 0) : 0);
      if (!hasSrc) cur = pendingTime;
      else if (pending) cur = pendingTime;
      if (d > 0) cur = Math.min(cur, d);
    }
  }
  const pct = d > 0 ? (cur / d * 100) : 0;
  // The range inputs use step 0.1; write only when the sanitized value changes.
  const pctVal = Math.round(pct * 10) / 10;
  const pctCss = pct.toFixed(2) + '%';
  for (const el of [$('progressBar'), $('playProgress')]) {
    if (!el) continue;
    if (el._lastPct !== pctVal) { el._lastPct = pctVal; el.value = pctVal; }
    if (el._lastPctCss !== pctCss) { el._lastPctCss = pctCss; el.style.setProperty('--pct', pctCss); }
  }
  const curStr = fmtDuration(cur), durStr = fmtDuration(d);
  const tc = $('timeCur'); if (tc && tc.textContent !== curStr) tc.textContent = curStr;
  const td = $('timeDur'); if (td && td.textContent !== durStr) td.textContent = durStr;
  const pc = $('playTimeCur'); if (pc && pc.textContent !== curStr) pc.textContent = curStr;
  const pd = $('playTimeDur'); if (pd && pd.textContent !== durStr) pd.textContent = durStr;
}
let playerLoopStarted = false;
function playerLoopWanted() {
  const a = audioEl();
  return !$('playView').classList.contains('hidden')
    && !(state.coverFlow && state.coverFlow.open)
    && !!a.src && !a.paused && !a.ended;
}
function startPlayerLoop() {
  if (playerLoopStarted || !playerLoopWanted()) return;
  playerLoopStarted = true;
  const tick = () => {
    if (!playerLoopWanted()) {
      playerLoopStarted = false;
      return;
    }
    updateProgressUI(audioEl());
    syncPlayLyrics();
    updatePlaySpectrum();
    requestAnimationFrame(tick);
  };
  requestAnimationFrame(tick);
}
function resumePlayerAfterCoverFlow() {
  if (state.coverFlow && state.coverFlow.open) return;
  if ($('playView').classList.contains('hidden')) return;
  const a = audioEl();
  updateProgressUI(a);
  syncPlayLyrics();
  wakePlayerControls();
  if (!a.paused) { updatePlaySpectrum(); startPlayerLoop(); }
  else drawPlaySpectrumIdle();
}

async function loadPlayerLyrics(s) {
  const reqId = ++state.player.lyricReqId;
  state.player.lyricLines = [];
  state.player.wordTimed = false;
  state.player.activeLyric = -1;
  state.player.lyricEls = [];
  state.player.lyricWordEls = [];
  const box = $('playLyrics');
  if (box) box.innerHTML = `<div class="play-lyrics-empty">${tr('正在加载歌词…')}</div>`;
  syncCoverFlowLyric(true);
  try {
    const data = await invoke('get_rich_lyrics', { source: songSource(s), key: songKey(s) });
    if (reqId !== state.player.lyricReqId) return;
    state.player.lyricLines = (data && data.lines) || [];
    state.player.wordTimed = !!(data && data.word_timed);
    renderPlayLyrics();
  } catch (e) {
    if (reqId !== state.player.lyricReqId) return;
    state.player.lyricLines = [];
    state.player.lyricEls = [];
    state.player.lyricWordEls = [];
    if (box) box.innerHTML = `<div class="play-lyrics-empty">${tr('暂无歌词')}</div>`;
    syncCoverFlowLyric(true);
  }
}
function renderPlayLyrics() {
  const box = $('playLyrics');
  if (!box) return;
  const lines = state.player.lyricLines || [];
  if (!lines.length) {
    box.innerHTML = `<div class="play-lyrics-empty">${tr('暂无歌词')}</div>`;
    state.player.lyricEls = [];
    state.player.lyricWordEls = [];
    syncCoverFlowLyric(true);
    return;
  }
  box.innerHTML = lines.map((l, i) => {
    const words = Array.isArray(l.words) && l.words.length
      ? l.words.map(w => `<span class="lyric-word" data-t="${Number(w.time) || 0}" data-e="${(Number(w.time) || 0) + (Number(w.duration) || 0)}">${esc(w.text)}</span>`).join('')
      : esc(l.text || '');
    const trans = l.trans ? `<span class="play-lyric-trans">${esc(l.trans)}</span>` : '';
    return `<div class="play-lyric-line" data-i="${i}" data-time="${Number(l.time) || 0}" onclick="seekToTime(${Number(l.time) || 0})"><span class="play-lyric-orig">${words}</span>${trans}</div>`;
  }).join('');
  // Cache the line / word nodes and their timestamps so per-frame syncing does
  // not query the DOM or re-parse data attributes.
  const lineEls = Array.from(box.querySelectorAll('.play-lyric-line'));
  state.player.lyricEls = lineEls;
  state.player.lyricWordEls = lineEls.map(el => {
    const list = [];
    for (const w of el.querySelectorAll('.lyric-word')) {
      const t = Number(w.dataset.t) || 0;
      list.push({ el: w, t, e: Number(w.dataset.e) || t, state: 0 });
    }
    return list;
  });
  state.player.activeLyric = -1;
  syncPlayLyrics();
  syncCoverFlowLyric(true);
}
function scrollLyricIntoCenter(box, el, smooth = true) {
  if (!box || !el) return;
  // Keep the active line near the top of the lyrics area (about one previous
  // line group above it), matching the reference player layout.
  const target = el.offsetTop - box.clientHeight * 0.14;
  box.scrollTo({ top: Math.max(0, target), behavior: smooth ? 'smooth' : 'auto' });
}
function syncPlayLyrics() {
  const box = $('playLyrics');
  const lines = state.player.lyricLines || [];
  if (!box || !lines.length) return;
  // Strict synchronization against the media clock: no artificial look-ahead,
  // so line activation and per-word progress land on their exact timestamps.
  const cur = playbackClockTime();
  let idx = -1;
  for (let i = 0; i < lines.length; i++) { if ((Number(lines[i].time) || 0) <= cur) idx = i; else break; }
  const lineEls = state.player.lyricEls || [];
  const wordEls = state.player.lyricWordEls || [];
  const prev = state.player.activeLyric;
  if (idx !== prev) {
    if (prev >= 0 && lineEls[prev]) lineEls[prev].classList.remove('active');
    const prevWords = wordEls[prev];
    if (prevWords) {
      for (let i = 0; i < prevWords.length; i++) {
        const w = prevWords[i];
        if (w.state !== 0) { w.state = 0; w.el.classList.remove('sung', 'singing'); }
      }
    }
    state.player.activeLyric = idx;
    if (idx >= 0 && lineEls[idx]) {
      lineEls[idx].classList.add('active');
      scrollLyricIntoCenter(box, lineEls[idx]);
    }
  }
  const words = idx >= 0 ? wordEls[idx] : null;
  if (words) {
    for (let i = 0; i < words.length; i++) {
      const w = words[i];
      // 0 = upcoming, 1 = singing now, 2 = finished.
      const s = cur >= w.e ? 2 : (cur >= w.t ? 1 : 0);
      if (s !== w.state) {
        w.state = s;
        w.el.classList.toggle('sung', s === 2);
        w.el.classList.toggle('singing', s === 1);
      }
    }
  }
}

// ---------- Cover Flow single-line lyrics ----------
// In "auto" mode the line is shown only when the window is large enough to
// leave room under the song info; "on" / "off" force it regardless of size.
const COVER_FLOW_LYRIC_MIN_W = 820;
const COVER_FLOW_LYRIC_MIN_H = 560;
let cfLyricLoopStarted = false;
let cfLyricRaf = 0;

function coverFlowLyricMode() {
  const m = state.settings && state.settings.coverflow_lyrics;
  return (m === 'on' || m === 'off') ? m : 'auto';
}
function coverFlowLyricShouldShow() {
  const mode = coverFlowLyricMode();
  if (mode === 'off') return false;
  if (mode === 'on') return true;
  return window.innerWidth >= COVER_FLOW_LYRIC_MIN_W && window.innerHeight >= COVER_FLOW_LYRIC_MIN_H;
}
function stopCoverFlowLyricLoop() {
  if (cfLyricRaf) { try { cancelAnimationFrame(cfLyricRaf); } catch (_) {} cfLyricRaf = 0; }
  cfLyricLoopStarted = false;
}
function startCoverFlowLyricLoop() {
  if (cfLyricLoopStarted) return;
  const cf = state.coverFlow, a = audioEl();
  if (!cf || !cf.open || !cf.lyricVisible || !(state.player.lyricLines || []).length) return;
  if (!a.src || a.paused || a.ended) return;
  cfLyricLoopStarted = true;
  const tick = () => {
    const c = state.coverFlow, au = audioEl();
    if (!c || !c.open || !c.lyricVisible || !au.src || au.paused || au.ended) {
      cfLyricLoopStarted = false;
      cfLyricRaf = 0;
      return;
    }
    syncCoverFlowLyric();
    cfLyricRaf = requestAnimationFrame(tick);
  };
  cfLyricRaf = requestAnimationFrame(tick);
}
function fitCoverFlowLyricLine(el) {
  if (!el) return;
  el.style.fontSize = '';
  if (!el.clientWidth) return;
  const base = parseFloat(getComputedStyle(el).fontSize) || 18;
  const sw = el.scrollWidth, cw = el.clientWidth;
  if (sw > cw + 1) {
    const size = Math.max(12, Math.floor(base * (cw / sw) * 10) / 10 - 0.2);
    el.style.fontSize = size + 'px';
  }
}
function syncCoverFlowLyric(force = false) {
  const cf = state.coverFlow;
  const el = $('coverFlowLyric');
  if (!cf || !cf.open || !el) return;
  const want = coverFlowLyricShouldShow();
  if (!want) {
    if (cf.lyricVisible !== false || el.innerHTML || !el.classList.contains('hidden')) {
      el.classList.add('hidden');
      el.innerHTML = '';
      el.classList.remove('is-empty');
      el.style.fontSize = '';
    }
    cf.lyricVisible = false;
    cf.lyricLine = -2;
    cf.lyricLinesRef = null;
    cf.lyricWords = [];
    stopCoverFlowLyricLoop();
    return;
  }
  if (cf.lyricVisible !== true) {
    cf.lyricVisible = true;
    cf.lyricLine = -2;
    cf.lyricLinesRef = null;
    cf.lyricWords = [];
  }
  const lines = state.player.lyricLines || [];
  if (!lines.length) {
    el.classList.add('hidden');
    el.innerHTML = '';
    el.classList.remove('is-empty');
    el.style.fontSize = '';
    cf.lyricLine = -1;
    cf.lyricWords = [];
    cf.lyricLinesRef = lines;
    stopCoverFlowLyricLoop();
    return;
  }
  el.classList.remove('hidden');
  const cur = playbackClockTime();
  let idx = -1;
  for (let i = 0; i < lines.length; i++) { if ((Number(lines[i].time) || 0) <= cur) idx = i; else break; }
  const lineChanged = force || cf.lyricLinesRef !== lines || cf.lyricLine !== idx;
  if (lineChanged) {
    cf.lyricLinesRef = lines;
    cf.lyricLine = idx;
    cf.lyricWords = [];
    const line = idx >= 0 ? lines[idx] : null;
    if (!line) {
      el.innerHTML = '';
      el.classList.add('is-empty');
      el.style.fontSize = '';
    } else {
      el.classList.remove('is-empty');
      const frag = document.createDocumentFragment();
      if (Array.isArray(line.words) && line.words.length) {
        for (const w of line.words) {
          const t = Number(w.time) || 0;
          const e = t + (Number(w.duration) || 0);
          const span = document.createElement('span');
          span.className = 'cf-lyric-word';
          span.textContent = w.text || '';
          frag.appendChild(span);
          cf.lyricWords.push({ el: span, t, e, state: 0 });
        }
      } else {
        frag.appendChild(document.createTextNode(line.text || ''));
      }
      el.replaceChildren(frag);
      fitCoverFlowLyricLine(el);
    }
  }
  // Same exact media-clock rules as the full player lyrics.
  const words = cf.lyricWords || [];
  for (let i = 0; i < words.length; i++) {
    const w = words[i];
    const s = cur >= w.e ? 2 : (cur >= w.t ? 1 : 0);
    if (s !== w.state) {
      w.state = s;
      w.el.classList.toggle('sung', s === 2);
      w.el.classList.toggle('singing', s === 1);
    }
  }
  const a = audioEl();
  if (a.src && !a.paused && !a.ended) startCoverFlowLyricLoop(); else stopCoverFlowLyricLoop();
}

// ---------- Player lyric zoom (Ctrl + +/- and Ctrl + mouse wheel) ----------
const LYRIC_ZOOM_KEY = 'musichub.lyricScale';
const LYRIC_ZOOM_MIN = 0.6;
const LYRIC_ZOOM_MAX = 2.0;
const LYRIC_ZOOM_STEP = 0.1;
function loadLyricZoom() {
  try {
    const v = Number(localStorage.getItem(LYRIC_ZOOM_KEY));
    if (Number.isFinite(v) && v > 0) return Math.round(Math.max(LYRIC_ZOOM_MIN, Math.min(LYRIC_ZOOM_MAX, v)) * 100) / 100;
  } catch (_) {}
  return 1;
}
function recenterActiveLyric(instant = true) {
  const box = $('playLyrics');
  if (!box || $('playView').classList.contains('hidden')) return;
  if (state.coverFlow && state.coverFlow.open) return;
  const el = (state.player.lyricEls || [])[state.player.activeLyric];
  if (el) scrollLyricIntoCenter(box, el, !instant);
}
function applyLyricZoom(scale, persist = false) {
  const v = Math.round(Math.max(LYRIC_ZOOM_MIN, Math.min(LYRIC_ZOOM_MAX, Number(scale) || 1)) * 100) / 100;
  state.player.lyricZoom = v;
  document.documentElement.style.setProperty('--lyric-scale', String(v));
  if (persist) { try { localStorage.setItem(LYRIC_ZOOM_KEY, String(v)); } catch (_) {} }
  recenterActiveLyric(true);
}
function zoomLyrics(delta) {
  const next = Math.round((state.player.lyricZoom + delta * LYRIC_ZOOM_STEP) * 100) / 100;
  const clamped = Math.round(Math.max(LYRIC_ZOOM_MIN, Math.min(LYRIC_ZOOM_MAX, next)) * 100) / 100;
  if (clamped === state.player.lyricZoom) return;
  applyLyricZoom(clamped, true);
}
function handleLyricZoomKey(e) {
  if (!e.ctrlKey || e.metaKey || e.altKey) return false;
  const pv = $('playView');
  if (!pv || pv.classList.contains('hidden')) return false;
  if (document.querySelector('.modal-mask:not(.hidden)')) return false;
  const code = e.code || '';
  const key = e.key || '';
  let dir = 0;
  if (code === 'Equal' || code === 'NumpadAdd' || key === '+' || key === '=') dir = 1;
  else if (code === 'Minus' || code === 'NumpadSubtract' || key === '-' || key === '_') dir = -1;
  if (!dir) return false;
  e.preventDefault();
  if (!(state.coverFlow && state.coverFlow.open)) zoomLyrics(dir);
  return true;
}
let lyricWheelAccum = 0;
let lyricWheelResetTimer = null;
function onPlayerLyricWheel(e) {
  if (!e.ctrlKey) return;
  const pv = $('playView');
  if (!pv || pv.classList.contains('hidden')) return;
  if (document.querySelector('.modal-mask:not(.hidden)')) return;
  e.preventDefault();
  if (state.coverFlow && state.coverFlow.open) return;
  const unit = e.deltaMode === 1 ? 40 : (e.deltaMode === 2 ? 800 : 1);
  const dy = (Number(e.deltaY) || 0) * unit;
  if (!dy) return;
  // Reverse direction immediately instead of carrying a stale remainder.
  if ((lyricWheelAccum > 0 && dy < 0) || (lyricWheelAccum < 0 && dy > 0)) lyricWheelAccum = 0;
  lyricWheelAccum += dy;
  if (lyricWheelResetTimer) clearTimeout(lyricWheelResetTimer);
  lyricWheelResetTimer = setTimeout(() => { lyricWheelAccum = 0; lyricWheelResetTimer = null; }, 180);
  let steps = 0;
  while (Math.abs(lyricWheelAccum) >= 100 && steps < 3) {
    const dir = lyricWheelAccum < 0 ? 1 : -1;
    zoomLyrics(dir);
    lyricWheelAccum += dir * 100;
    steps++;
  }
}

// ---------- Realtime left/right channel spectrum (QQ Music style) ----------
const SPECTRUM_FRONT_SCALE = 0.82;
const SPECTRUM_RIGHT_OPACITY = 0.50;
const SPECTRUM_BACK_OPACITY = 0.42;
const SPECTRUM_BACK_SCALE = 1.22;
const SPECTRUM_DECAY_TAU = 0.15;
function spectrumSettingEnabled() {
  return !(state.settings && state.settings.spectrum_enabled === false);
}
function warmSpectrumAudio() {
  if (!spectrumSettingEnabled()) return false;
  if (!('AudioContext' in window || 'webkitAudioContext' in window)) return false;
  const sp = spectrumState;
  try {
    if (!sp.ctx) {
      const AC = window.AudioContext || window.webkitAudioContext;
      sp.ctx = new AC();
      sp.ctx.addEventListener('statechange', () => {
        if (sp.ctx && sp.ctx.state === 'running') {
          ensureSpectrumAudioGraph();
          if (!$('playView').classList.contains('hidden') && !audioEl().paused) updatePlaySpectrum();
        }
      });
    }
    if (sp.ctx.state === 'suspended') {
      const p = sp.ctx.resume();
      if (p && p.catch) p.catch(() => {});
    }
    return sp.ctx.state === 'running';
  } catch (_) { return false; }
}
function ensureSpectrumAudioGraph() {
  const sp = spectrumState;
  if (sp.sourceNode) return true;
  if (!spectrumSettingEnabled()) return false;
  if (!sp.ctx || sp.ctx.state !== 'running') return false;
  const a = audioEl();
  if (!a || !a.src || a.readyState < 1) return false;
  try {
    const src = sp.ctx.createMediaElementSource(a);
    const splitter = sp.ctx.createChannelSplitter(2);
    const anL = sp.ctx.createAnalyser();
    const anR = sp.ctx.createAnalyser();
    anL.fftSize = 2048; anR.fftSize = 2048;
    anL.smoothingTimeConstant = 0.72; anR.smoothingTimeConstant = 0.72;
    anL.minDecibels = -95; anR.minDecibels = -95;
    anL.maxDecibels = -10; anR.maxDecibels = -10;
    const silent = sp.ctx.createGain();
    silent.gain.value = 0;
    // Direct source -> destination keeps playback audible; the splitter /
    // analyser branch passes through a silent gain so it is processed without
    // duplicating the sound.
    src.connect(sp.ctx.destination);
    src.connect(splitter);
    splitter.connect(anL, 0);
    splitter.connect(anR, 1);
    anL.connect(silent);
    anR.connect(silent);
    silent.connect(sp.ctx.destination);
    sp.sourceNode = src;
    sp.splitter = splitter;
    sp.silentGain = silent;
    sp.analyserL = anL;
    sp.analyserR = anR;
    sp.freqL = new Float32Array(anL.frequencyBinCount);
    sp.freqR = new Float32Array(anR.frequencyBinCount);
    if (!sp.curL) {
      const n = sp.bands;
      sp.curL = new Float32Array(n);
      sp.curR = new Float32Array(n);
      sp.curB = new Float32Array(n);
      sp.targetL = new Float32Array(n);
      sp.targetR = new Float32Array(n);
    }
    return true;
  } catch (_) { return false; }
}
function applySpectrumSetting() {
  const wrap = $('playSpectrumWrap');
  if (!wrap) return;
  const enabled = spectrumSettingEnabled();
  wrap.classList.toggle('hidden', !enabled);
  if (!enabled) {
    cancelSpectrumDecay();
    const sp = spectrumState;
    if (sp.ctx2d && sp.canvas) { try { sp.ctx2d.clearRect(0, 0, sp.canvas.width, sp.canvas.height); } catch (_) {} }
    return;
  }
  if (!$('playView').classList.contains('hidden') && !(state.coverFlow && state.coverFlow.open)) {
    const a = audioEl();
    if (a.src && !a.paused && !a.ended) updatePlaySpectrum();
    else drawPlaySpectrumIdle();
  }
}
function ensureSpectrumCanvas() {
  const sp = spectrumState;
  const canvas = $('playSpectrum');
  if (!canvas) return false;
  if (sp.canvas !== canvas || !sp.ctx2d) {
    sp.canvas = canvas;
    sp.ctx2d = canvas.getContext('2d');
  }
  if (!sp.ctx2d) return false;
  const cw = Math.max(1, canvas.clientWidth || 560);
  const ch = Math.max(1, canvas.clientHeight || 52);
  const dpr = Math.max(1, Math.min(2, window.devicePixelRatio || 1));
  const bw = Math.max(1, Math.round(cw * dpr));
  const bh = Math.max(1, Math.round(ch * dpr));
  if (canvas.width !== bw || canvas.height !== bh) { canvas.width = bw; canvas.height = bh; }
  sp.w = cw; sp.h = ch;
  sp.ctx2d.setTransform(dpr, 0, 0, dpr, 0, 0);
  return true;
}
function spectrumThemeRgb() {
  return (document.documentElement.style.getPropertyValue('--theme-rgb') || DEFAULT_THEME).trim() || DEFAULT_THEME;
}
function fillSpectrumArea(ctx, vals, cw, ch, color, alpha, scale = 1) {
  const n = vals.length;
  if (!n) return;
  const inset = 2;
  const baseY = ch;
  const maxH = Math.max(4, ch - 4);
  const step = (cw - inset * 2) / (n - 1 || 1);
  const pts = new Array(n);
  for (let i = 0; i < n; i++) {
    const v = Math.max(0, Math.min(1, vals[i] * scale));
    pts[i] = [inset + i * step, baseY - v * maxH];
  }
  ctx.beginPath();
  ctx.moveTo(pts[0][0], baseY);
  ctx.lineTo(pts[0][0], pts[0][1]);
  for (let i = 1; i < n - 1; i++) {
    const xc = (pts[i][0] + pts[i + 1][0]) / 2;
    const yc = (pts[i][1] + pts[i + 1][1]) / 2;
    ctx.quadraticCurveTo(pts[i][0], pts[i][1], xc, yc);
  }
  ctx.lineTo(pts[n - 1][0], pts[n - 1][1]);
  ctx.lineTo(pts[n - 1][0], baseY);
  ctx.closePath();
  ctx.fillStyle = alpha >= 0.999 ? `rgb(${color})` : `rgba(${color}, ${alpha})`;
  ctx.fill();
}
function renderSpectrumFrame(ctx, cw, ch) {
  const sp = spectrumState;
  const color = spectrumThemeRgb();
  ctx.clearRect(0, 0, cw, ch);
  ctx.fillStyle = `rgba(${color}, .18)`;
  ctx.fillRect(2, ch - 1, cw - 4, 1);
  if (!sp.curL) return;
  // QQ Music style: a slowly moving, taller translucent back silhouette with
  // the brighter stereo wave in front. Both ends fade symmetrically via the
  // wrap's horizontal mask, so the wave keeps its rolling shape edge to edge.
  if (sp.curB) fillSpectrumArea(ctx, sp.curB, cw, ch, color, SPECTRUM_BACK_OPACITY, SPECTRUM_BACK_SCALE);
  if (sp.curR) fillSpectrumArea(ctx, sp.curR, cw, ch, color, SPECTRUM_RIGHT_OPACITY, SPECTRUM_FRONT_SCALE);
  fillSpectrumArea(ctx, sp.curL, cw, ch, color, 1, SPECTRUM_FRONT_SCALE);
}
function cancelSpectrumDecay() {
  const sp = spectrumState;
  sp.decayActive = false;
  if (sp.decayRaf) {
    try { cancelAnimationFrame(sp.decayRaf); } catch (_) {}
    sp.decayRaf = 0;
  }
}
function drawPlaySpectrumIdle() {
  cancelSpectrumDecay();
  if (!spectrumSettingEnabled()) return;
  const pv = $('playView');
  if (!pv || pv.classList.contains('hidden')) return;
  if (state.coverFlow && state.coverFlow.open) return;
  if (!ensureSpectrumCanvas()) return;
  const sp = spectrumState, ctx = sp.ctx2d, cw = sp.w, ch = sp.h;
  ctx.clearRect(0, 0, cw, ch);
  const color = spectrumThemeRgb();
  ctx.fillStyle = `rgba(${color}, .22)`;
  ctx.fillRect(2, ch - 1, cw - 4, 1);
  if (sp.curL) sp.curL.fill(0);
  if (sp.curR) sp.curR.fill(0);
  if (sp.curB) sp.curB.fill(0);
}
// When the song is paused the wave keeps falling smoothly toward the baseline
// instead of vanishing in a single frame.
function startSpectrumPauseDecay() {
  if (!spectrumSettingEnabled()) return;
  const sp = spectrumState;
  cancelSpectrumDecay();
  const pv = $('playView');
  if (!pv || pv.classList.contains('hidden') || (state.coverFlow && state.coverFlow.open)) { drawPlaySpectrumIdle(); return; }
  if (!sp.curL || !sp.curR || !sp.curB) { drawPlaySpectrumIdle(); return; }
  let initialMax = 0;
  for (let i = 0; i < sp.curL.length; i++) {
    initialMax = Math.max(initialMax, sp.curL[i], sp.curR[i], sp.curB[i]);
  }
  if (initialMax < 0.012) { drawPlaySpectrumIdle(); return; }
  sp.decayActive = true;
  let last = performance.now();
  const step = (now) => {
    if (!sp.decayActive) { sp.decayRaf = 0; return; }
    const a = audioEl();
    const pvNow = $('playView');
    if ((a.src && !a.paused && !a.ended) || !spectrumSettingEnabled() || !pvNow || pvNow.classList.contains('hidden')
        || (state.coverFlow && state.coverFlow.open)) {
      sp.decayActive = false; sp.decayRaf = 0; return;
    }
    const dt = Math.min(0.05, Math.max(0.001, (now - last) / 1000));
    last = now;
    const k = 1 - Math.exp(-dt / SPECTRUM_DECAY_TAU);
    let maxVal = 0;
    for (let i = 0; i < sp.curL.length; i++) {
      sp.curL[i] -= sp.curL[i] * k;
      sp.curR[i] -= sp.curR[i] * k;
      sp.curB[i] -= sp.curB[i] * k;
      if (sp.curL[i] > maxVal) maxVal = sp.curL[i];
      if (sp.curR[i] > maxVal) maxVal = sp.curR[i];
      if (sp.curB[i] > maxVal) maxVal = sp.curB[i];
    }
    if (maxVal < 0.012) {
      sp.decayActive = false; sp.decayRaf = 0;
      drawPlaySpectrumIdle();
      return;
    }
    if (ensureSpectrumCanvas()) renderSpectrumFrame(sp.ctx2d, sp.w, sp.h);
    sp.decayRaf = requestAnimationFrame(step);
  };
  sp.decayRaf = requestAnimationFrame(step);
}
function updatePlaySpectrum() {
  if (!spectrumSettingEnabled()) return;
  const wrap = $('playSpectrumWrap'), pv = $('playView');
  if (!wrap || wrap.classList.contains('hidden') || !pv || pv.classList.contains('hidden')) return;
  if (state.coverFlow && state.coverFlow.open) return;
  if (!ensureSpectrumCanvas()) return;
  const sp = spectrumState, ctx = sp.ctx2d, cw = sp.w, ch = sp.h;
  const a = audioEl();
  if (!a.src || a.paused || a.ended) {
    if (!sp.decayActive) drawPlaySpectrumIdle();
    return;
  }
  if (sp.decayActive) cancelSpectrumDecay();
  if (!sp.sourceNode) ensureSpectrumAudioGraph();
  if (!sp.analyserL || !sp.analyserR || !sp.curL || !sp.curR || !sp.curB || !sp.freqL || !sp.freqR) {
    // AudioContext may still be resuming; keep a clean baseline in the meantime.
    ctx.clearRect(0, 0, cw, ch);
    ctx.fillStyle = `rgba(${spectrumThemeRgb()}, .2)`;
    ctx.fillRect(2, ch - 1, cw - 4, 1);
    return;
  }
  try {
    sp.analyserL.getFloatFrequencyData(sp.freqL);
    sp.analyserR.getFloatFrequencyData(sp.freqR);
  } catch (_) { drawPlaySpectrumIdle(); return; }
  const bands = sp.bands;
  const binCount = sp.analyserL.frequencyBinCount;
  const binHz = (sp.ctx.sampleRate / 2) / binCount;
  const fMin = 35, fMax = Math.min(14000, sp.ctx.sampleRate * 0.45);
  const logSpan = Math.log(fMax / fMin);
  const curL = sp.curL, curR = sp.curR, curB = sp.curB;
  const fl = sp.freqL, fr = sp.freqR;
  for (let i = 0; i < bands; i++) {
    const f0 = fMin * Math.exp(logSpan * (i / bands));
    const f1 = fMin * Math.exp(logSpan * ((i + 1) / bands));
    const b0 = Math.max(1, Math.min(binCount - 1, Math.floor(f0 / binHz)));
    const b1 = Math.max(b0 + 1, Math.min(binCount, Math.ceil(f1 / binHz)));
    let maxL = -120, maxR = -120;
    for (let b = b0; b < b1; b++) {
      const vL = fl[b], vR = fr[b];
      if (vL > maxL) maxL = vL;
      if (vR > maxR) maxR = vR;
    }
    // Broad, slow-rolling gain shape closer to QQ Music: moderate expansion
    // of the dB range keeps gentle ripple detail without a domed silhouette
    // (the fade at both ends is handled symmetrically by the CSS mask).
    const normL = Math.max(0, Math.min(1, (maxL + 84) / 66));
    const normR = Math.max(0, Math.min(1, (maxR + 84) / 66));
    const tL = Math.pow(normL, 0.82);
    const tR = Math.pow(normR, 0.82);
    curL[i] += (tL - curL[i]) * (tL > curL[i] ? 0.36 : 0.085);
    curR[i] += (tR - curR[i]) * (tR > curR[i] ? 0.36 : 0.085);
    const tB = Math.max(tL, tR);
    curB[i] += (tB - curB[i]) * (tB > curB[i] ? 0.12 : 0.04);
  }
  renderSpectrumFrame(ctx, cw, ch);
}
function seekToTime(t) {
  const a = audioEl();
  if (!audioLoadedForCurrent() || !isFinite(a.duration)) {
    const s = state.player.current;
    if (!audioLoadedForCurrent() && s) {
      const total = Number(s.duration) || Number(state.player.resumeDuration) || 0;
      if (total <= 0) return;
      state.player.resumeKey = songPlaybackKey(s);
      state.player.resumeDuration = total;
      state.player.resumeTime = Math.max(0, Math.min(total, Number(t) || 0));
      updateProgressUI(a);
      syncPlayLyrics();
      syncCoverFlowLyric();
      pushSmtc(true);
      savePlaybackSession(true);
    }
    return;
  }
  a.currentTime = Math.max(0, Math.min(a.duration, Number(t) || 0));
  updateProgressUI(a);
  syncPlayLyrics();
  syncCoverFlowLyric();
  pushSmtc(true);
  savePlaybackSession(true);
}
function seekAudioBy(delta) {
  const a = audioEl();
  if (!audioLoadedForCurrent()) {
    const s = state.player.current;
    if (!s) return;
    const total = Number(s.duration) || Number(state.player.resumeDuration) || 0;
    if (total <= 0) return;
    const cur = state.player.resumeKey === songPlaybackKey(s) ? (Number(state.player.resumeTime) || 0) : 0;
    state.player.resumeKey = songPlaybackKey(s);
    state.player.resumeDuration = total;
    state.player.resumeTime = Math.max(0, Math.min(total, cur + delta));
    updateProgressUI(a);
    syncPlayLyrics();
    syncCoverFlowLyric();
    pushSmtc(true);
    savePlaybackSession(true);
    return;
  }
  const cur = Number(a.currentTime) || 0;
  const dur = isFinite(a.duration) && a.duration > 0 ? a.duration : 0;
  const target = Math.max(0, Math.min(dur || Infinity, cur + delta));
  try { a.currentTime = target; } catch (_) { return; }
  updateProgressUI(a);
  syncPlayLyrics();
  syncCoverFlowLyric();
  pushSmtc(true);
  savePlaybackSession(true);
}
// Player-view keyboard shortcuts: L / Z toggle favorite, Space toggles
// play/pause of the current song.  ArrowLeft / ArrowRight seek ±5s in the
// normal player, and slide covers while Cover Flow is open.
function handlePlayerShortcut(e) {
  if (e.ctrlKey || e.metaKey || e.altKey) return false;
  const target = e.target;
  if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT' || target.isContentEditable)) return false;
  const playView = $('playView');
  if (!playView || playView.classList.contains('hidden')) return false;
  if (document.querySelector('.modal-mask:not(.hidden)')) return false;
  const code = e.code || '';
  const key = (e.key || '').toLowerCase();
  const isLike = code === 'KeyL' || code === 'KeyZ' || key === 'l' || key === 'z';
  const isLeft = code === 'ArrowLeft' || key === 'arrowleft';
  const isRight = code === 'ArrowRight' || key === 'arrowright';
  const isSpace = code === 'Space' || key === ' ' || key === 'spacebar';
  const isEnter = code === 'Enter' || code === 'NumpadEnter' || key === 'enter';
  const cfOpen = !!(state.coverFlow && state.coverFlow.open);
  if (!isLike && !isLeft && !isRight && !isSpace && !(isEnter && cfOpen)) return false;
  e.preventDefault();
  if (isEnter) {
    if (!e.repeat) playCoverFlowSelection();
    return true;
  }
  if (isLike) {
    if (!e.repeat) toggleFavorite();
  } else if (isLeft) {
    if (cfOpen) stepCoverFlow(-1); else seekAudioBy(-5);
  } else if (isRight) {
    if (cfOpen) stepCoverFlow(1); else seekAudioBy(5);
  } else if (isSpace) {
    if (!e.repeat) togglePlay();
  }
  return true;
}

async function playFrom(listId, idx, ev) {
  if (ev && ev.target && ev.target.closest('button')) return;
  const list = state.lists[listId] || [];
  if (!list[idx]) return;
  if (listId === 'searchResults') {
    // 搜索点播：播放列表只包含当前这一首
    state.player.queue = [list[idx]];
    state.player.index = 0;
  } else {
    state.player.queue = list;
    state.player.index = idx;
  }
  state.player.history = [];
  state.player.current = state.player.queue[state.player.index];
  openPlayerView();
  await playCurrent(false);
}

const PLAY_URL_TIMEOUT_MS = 10000;
async function playCurrent(keepTime = false) {
  const s = state.player.queue[state.player.index];
  if (!s) return;
  warmSpectrumAudio();
  state.player.current = s;
  const reqId = ++state.player.playReqId;
  const a = audioEl();
  const playbackKey = songPlaybackKey(s);
  const pendingTime = state.player.resumeKey === playbackKey ? (Number(state.player.resumeTime) || 0) : 0;
  const currentSrcTime = keepTime && a.src ? (Number(a.currentTime) || 0) : 0;
  const resumeAt = keepTime ? (currentSrcTime || pendingTime) : pendingTime;
  if (state.player.resumeKey !== playbackKey) {
    state.player.resumeTime = 0; state.player.resumeKey = ''; state.player.resumeDuration = 0;
  }
  // Stop the previous track before requesting the new URL.  If the request
  // fails, nothing from the previous song may keep playing in the background.
  a.onloadedmetadata = null;
  a.pause();
  a.removeAttribute('src');
  a.load();
  state.player.loadedKey = '';
  a.loop = state.player.mode === 'single';
  $('playerTitle').textContent = s.name || tr('未知歌曲');
  $('playerArtist').textContent = `${s.artist || ''}${s.album ? ' · ' + s.album : ''}`;
  updateNowPlayingSource(s);
  updateFavoriteUI();
  updatePlayIcons();
  updateProgressUI(a);
  pushSmtc(true);
  savePlaybackSession(true);
  setMiniCover(s.pic || '');
  const source = songSource(s);
  if ($('playerQuality').dataset.source !== source) fillPlayerQuality(source);
  const q = $('playerQuality').value;
  setQualitySelects(q);
  // 立即刷新播放页元数据、主题色与歌词
  $('playTitle').dataset.songKey = '';
  setActualQuality('loading');
  applyCoverTheme(s);
  loadPlayerLyrics(s);
  syncPlayView(true);
  try {
    // Never let a stalled source lookup block playback controls: fail cleanly
    // after a short timeout so previous/next songs remain usable.
    const info = await new Promise((resolve, reject) => {
      let settled = false;
      const timer = setTimeout(() => {
        if (settled) return;
        settled = true;
        reject(tr('获取音质超时，请稍后重试'));
      }, PLAY_URL_TIMEOUT_MS);
      invoke('play_url', { source, key: songKey(s), quality: q, mediaMid: s.media_mid || '' }).then((res) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        resolve(res);
      }, (err) => {
        if (settled) return;
        settled = true;
        clearTimeout(timer);
        reject(err);
      });
    });
    if (reqId !== state.player.playReqId) return;
    a.onloadedmetadata = () => {
      if (reqId !== state.player.playReqId) return;
      ensureSpectrumAudioGraph();
      if (resumeAt > 0) {
        try {
          const d = isFinite(a.duration) && a.duration > 0 ? a.duration : 0;
          a.currentTime = d ? Math.min(resumeAt, Math.max(0, d - 0.05)) : resumeAt;
        } catch (_) {}
      }
      if (state.player.resumeKey === playbackKey) {
        state.player.resumeTime = 0; state.player.resumeKey = ''; state.player.resumeDuration = 0;
      }
      updateProgressUI(a);
      savePlaybackSession(true);
      a.play().catch((err) => {
        if (reqId !== state.player.playReqId) return;
        if (err && (err.name === 'AbortError' || err.name === 'NotAllowedError')) return;
        updatePlayIcons();
      });
    };
    a.src = info.url; a.load();
    state.player.loadedKey = playbackKey;
    setActualQuality(info);
    pushSmtc(true);
    const qText = trQuality(info.label || info.quality || '');
    toast(info.degraded ? tr('正在播放：{name}（已自动降级为 {quality}）', { name: s.name, quality: qText }) : tr('正在播放：{name}', { name: s.name }));
  } catch (e) {
    if (reqId !== state.player.playReqId) return;
    a.onloadedmetadata = null;
    a.pause();
    a.removeAttribute('src');
    a.load();
    state.player.loadedKey = '';
    setActualQuality('error');
    updatePlayIcons();
    updateProgressUI(a);
    pushSmtc(true);
    savePlaybackSession(true);
    toast(tr('播放失败：{err}', { err: e }), 'err');
  }
}

function togglePlay() { const a = audioEl(); if (!audioLoadedForCurrent()) { if (state.player.queue.length) playCurrent(false); return; } warmSpectrumAudio(); if (a.paused) a.play().catch(() => {}); else a.pause(); }
function currentQueueIndex() {
  const len = state.player.queue.length;
  const idx = Number(state.player.index);
  return Number.isInteger(idx) && idx >= 0 && idx < len ? idx : -1;
}
function rememberPlayedIndex() {
  const idx = currentQueueIndex();
  if (idx < 0) return;
  const h = state.player.history;
  if (h[h.length - 1] !== idx) h.push(idx);
  if (h.length > 500) h.splice(0, h.length - 500);
}
function pickRandomIndex(len, cur) {
  if (len <= 1) return 0;
  let next = cur;
  while (next === cur) next = Math.floor(Math.random() * len);
  return next;
}
function replayCurrent() {
  const a = audioEl();
  if (!state.player.current) return;
  if (!a.src) { playCurrent(false); return; }
  try { a.currentTime = 0; } catch (_) {}
  a.play().catch(() => playCurrent(false));
  updatePlayIcons();
  pushSmtc(true);
}
function stopAtQueueEnd(notify = false) {
  const a = audioEl();
  a.pause();
  try { a.currentTime = 0; } catch (_) {}
  updatePlayIcons();
  updateProgressUI(a);
  renderPlayQueueIfOpen();
  pushSmtc(true);
  savePlaybackSession(true);
  if (notify) toast(tr('已播放到列表末尾'));
}
// `fromEnded` is true when called by the audio `ended` event (auto-advance).
function nextSong(fromEnded = false) {
  const len = state.player.queue.length;
  if (!len) return;
  const mode = state.player.mode;
  const cur = currentQueueIndex();
  // 单曲循环：自然播完重播当前曲；手动“下一首”仍切到下一首。
  if (mode === 'single' && fromEnded) { replayCurrent(); return; }
  // 顺序播放：播放到列表末尾后停止；手动下一首到尾同样停止。
  if (mode === 'order' && cur >= len - 1) { stopAtQueueEnd(!fromEnded); return; }
  if (mode === 'random') {
    if (len === 1) { if (fromEnded) replayCurrent(); else playCurrent(false); return; }
    if (cur >= 0) rememberPlayedIndex();
    state.player.index = pickRandomIndex(len, cur);
  } else {
    state.player.index = ((cur >= 0 ? cur : -1) + 1) % len;
  }
  renderPlayQueueIfOpen();
  playCurrent(false);
  if (fromEnded) pushSmtc(true);
}
function prevSong() {
  const len = state.player.queue.length;
  if (!len) return;
  const cur = currentQueueIndex();
  if (state.player.mode === 'random') {
    const h = state.player.history;
    let prev = -1;
    while (h.length) {
      const cand = h.pop();
      if (cand >= 0 && cand < len && cand !== cur) { prev = cand; break; }
    }
    if (prev < 0) prev = pickRandomIndex(len, cur);
    state.player.index = prev;
  } else {
    state.player.index = (cur <= 0 ? len : cur) - 1;
  }
  renderPlayQueueIfOpen();
  playCurrent(false);
}
function playerDownload() { const s = state.player.current; if (!s) { toast(tr('当前没有播放歌曲'), 'err'); return; } if (s.source === 'qq') { state.qqSongs.set(s.mid, s); qqDownloadSong(s.mid); } else { cacheSong(s); downloadSong(s.id); } }

// ==================== Init ====================
// ==================== GitHub profile (settings footer) ====================
const GITHUB_PROFILE_KEY = 'musichub.githubProfile.v2';
let githubRetryTimer = 0;
let githubRetryDelay = 3000;
function renderGithubProfile(p) {
  if (!p) return;
  const img = $('githubAvatar'), name = $('githubName'), login = $('githubLogin');
  if (img && p.avatar_data) img.src = p.avatar_data;
  if (name) name.textContent = p.name || p.login || 'expiredwolf';
  if (login) login.textContent = '@' + (p.login || 'expiredwolf');
}
function loadCachedGithubProfile() {
  try {
    const p = JSON.parse(localStorage.getItem(GITHUB_PROFILE_KEY) || 'null');
    if (p && p.avatar_data) renderGithubProfile(p);
  } catch (_) {}
}
async function refreshGithubProfileOnce() {
  if (githubRetryTimer) { clearTimeout(githubRetryTimer); githubRetryTimer = 0; }
  try {
    const p = await invoke('github_profile');
    if (!p || !p.avatar_data) throw new Error('empty');
    try { localStorage.setItem(GITHUB_PROFILE_KEY, JSON.stringify(p)); } catch (_) {}
    renderGithubProfile(p);
    githubRetryDelay = 3000;
  } catch (_) {
    const delay = githubRetryDelay;
    githubRetryDelay = Math.min(30000, Math.round(githubRetryDelay * 1.7));
    githubRetryTimer = setTimeout(() => { githubRetryTimer = 0; refreshGithubProfileOnce(); }, delay);
  }
}

window.addEventListener('DOMContentLoaded', async () => {
  // Load persisted settings first so the saved display language applies before
  // any dynamic view is rendered.
  try { state.defaultDirs = await invoke('get_default_dirs'); } catch (_) { state.defaultDirs = null; }
  try { state.settings = await invoke('get_settings'); } catch (_) { state.settings = null; }
  const langPref = normalizeLangPref(state.settings && state.settings.language);
  state.language = await resolveEffectiveLanguage(langPref);
  I18N.setLang(state.language);
  document.documentElement.lang = documentLangCode(state.language);
  applyThemeSetting();
  applyStaticI18n();
  try {
    const mq = window.matchMedia('(prefers-color-scheme: light)');
    const onSysTheme = () => { if (((state.settings && state.settings.theme) || 'system') === 'system') applyThemeSetting(); };
    if (mq.addEventListener) mq.addEventListener('change', onSysTheme); else if (mq.addListener) mq.addListener(onSysTheme);
  } catch (_) {}
  (async () => {
    const w = await tauriCurrentWindow();
    if (w && w.onResized) { try { await w.onResized(() => { syncMaximizeButton(); }); } catch (_) {} }
    syncMaximizeButton();
  })();
  {
    const [t0, s0] = viewMetaFor(state.view);
    $('viewTitle').textContent = t0;
    $('viewSub').textContent = s0;
  }
  initMorphIcons(document);
  initInfoTooltipSystem();
  applyLyricZoom(loadLyricZoom());
  state.player.mode = loadPlayOrder();
  updatePlayOrderUI(false);
  updateFavoriteUI(false);
  renderAccountArea();
  syncPlayerStaticTexts();
  setActualQuality(null);
  restorePlaybackSession();
  loadAppVersion();
  document.querySelectorAll('.nav-item').forEach(b => b.addEventListener('click', () => switchView(b.dataset.view)));
  $('sidebarLoginBtn').addEventListener('click', () => switchView('account'));
  $('topAccountBtn').addEventListener('click', () => switchView('account'));
  document.querySelectorAll('#loginTabs .tab').forEach(b => b.addEventListener('click', () => switchLoginTab(b.dataset.tab)));
  $('loginModal').addEventListener('click', (e) => { if (e.target.id === 'loginModal') closeLogin(); });
  $('confirmModal').addEventListener('click', (e) => { if (e.target.id === 'confirmModal') closeConfirm(false); });
  $('cookieExportModal').addEventListener('click', (e) => { if (e.target.id === 'cookieExportModal') closeCookieExport(false); });
  $('searchInput').addEventListener('keydown', (e) => { if (e.key === 'Enter') doSearch(); });
  // Pasting a song link into the search box resolves it automatically.
  $('searchInput').addEventListener('paste', () => {
    setTimeout(() => {
      const v = $('searchInput').value.trim();
      if (looksLikeLink(v)) parseLink();
    }, 40);
  });
  document.querySelectorAll('#searchTypeTabs .tab').forEach(b => b.addEventListener('click', () => {
    const type = b.dataset.type || 'song';
    if (state.searchType === type) return;
    setSearchTypeUi(type);
    resetSearchResults();
    const kw = $('searchInput').value.trim();
    if (kw && !looksLikeLink(kw)) doSearch();
  }));
  // Track the last pointer type so task cards can reveal their action buttons
  // on a touch tap (and keep them hidden until hover with a mouse).
  document.addEventListener('pointerdown', (e) => { lastPointerType = e.pointerType || 'mouse'; }, { capture: true, passive: true });
  // Settings auto-save (no explicit save button anymore).
  ['setNeQuality', 'setQqQuality', 'setChannels', 'setMetadataWrite', 'setRepairMetaWrite', 'setHqCover', 'setRepairHqCover', 'setLyricsSidecar', 'setRepairLyricsSidecar', 'setLyricsEmbed', 'setRepairLyricsEmbed', 'setLyricsTranslation', 'setRepairLyricsTranslation', 'setTheme', 'setCoverflowLyrics', 'setSpectrumEnabled', 'setAutoNumber', 'setProgressiveCover', 'setDeleteFileWithRecord', 'setConvertFormat', 'setConvertSampleRate', 'setConvertBitrate', 'setConvertChannels', 'setConvertKeepMetadata', 'setConvertKeepCover', 'setConvertKeepLyrics', 'setRepairQuality'].forEach(id => {
    const el = $(id);
    if (!el) return;
    el.addEventListener('change', () => {
      if (MIRROR_CONTROL_MAP[id]) { handleMirrorControlChange(id); return; }
      if (id === 'setProgressiveCover') {
        autoSaveSettings(true).then(() => refreshCoverLoadingForSetting());
        return;
      }
      autoSaveSettings(true);
    });
  });
  ['cvFormat', 'cvSampleRate', 'cvBitrate', 'cvChannels', 'cvKeepMetadata', 'cvKeepCover', 'cvKeepLyrics', 'cvLyricsTranslation', 'cvRepairQuality', 'cvMetaWrite', 'cvHqCover', 'cvLyricsSidecar', 'cvLyricsEmbed'].forEach(id => {
    const el = $(id);
    if (!el) return;
    el.addEventListener('change', () => {
      if (id === 'cvMetaWrite') convertQuickMetaDeps();
      commitQuickSettings();
    });
  });
  const presetEl = $('setDevicePreset');
  if (presetEl) presetEl.addEventListener('change', () => applyDevicePreset(presetEl.value));
  ['setNeNaming', 'setQqNaming'].forEach(id => {
    const el = $(id);
    if (!el) return;
    el.addEventListener('input', () => { updateNamingPreview(id === 'setQqNaming' ? 'qq' : 'ne'); autoSaveSettings(false); });
  });
  // Hold task list re-rendering while a pointer is pressed so tap/click on a
  // task action button is never lost to a progress re-render.
  ['downloadActiveList', 'completedTaskList'].forEach(id => {
    const el = $(id);
    if (!el) return;
    el.addEventListener('pointerdown', () => { state.taskHoldRender = true; });
  });
  const releaseTaskHold = () => {
    if (!state.taskHoldRender) return;
    state.taskHoldRender = false;
    if (state.taskRenderPending) { state.taskRenderPending = false; setTimeout(renderTasks, 40); }
  };
  window.addEventListener('pointerup', releaseTaskHold);
  window.addEventListener('pointercancel', releaseTaskHold);
  // Tapping outside an open task card closes its revealed action buttons.
  document.addEventListener('pointerdown', (e) => {
    if (!state.openTaskActions) return;
    if (e.target && e.target.closest && e.target.closest('.task-card')) return;
    state.openTaskActions = '';
    if (state.view === 'downloads') renderTasks();
  }, { capture: true, passive: true });
  window.addEventListener('wheel', onPlayerLyricWheel, { passive: false });
  const bindLibraryScroll = (id, key) => {
    const el = $(id);
    if (!el) return;
    el.addEventListener('scroll', () => {
      if (state.view !== 'library') return;
      const p = state.libraryPlatform === 'qq' ? 'qq' : 'ne';
      const slot = state.libraryScroll[p];
      if (slot) slot[key] = el.scrollTop;
    }, { passive: true });
  };
  bindLibraryScroll('likedList', 'liked');
  bindLibraryScroll('playlistCards', 'playlists');

  const bindPlatform = (id, key, onChange) => {
    document.querySelectorAll(`#${id} .tab`).forEach(b => b.addEventListener('click', () => {
      if (key === 'libraryPlatform' && state.view === 'library') {
        // Persist the outgoing platform's exact scroll positions before switching.
        const oldP = state.libraryPlatform === 'qq' ? 'qq' : 'ne';
        const slot = state.libraryScroll[oldP];
        const likedEl = $('likedList'), cards = $('playlistCards');
        if (slot) {
          if (likedEl) slot.liked = likedEl.scrollTop;
          if (cards) slot.playlists = cards.scrollTop;
        }
      }
      document.querySelectorAll(`#${id} .tab`).forEach(x => x.classList.toggle('active', x === b));
      state[key] = b.dataset.platform;
      if (onChange) onChange();
    }));
  };
  bindPlatform('homePlatformTabs', 'homePlatform', () => loadHomeContent(false));
  bindPlatform('searchPlatformTabs', 'searchPlatform', () => {
    closeSearchDetail();
    const kw = $('searchInput').value.trim();
    if (kw && !looksLikeLink(kw)) doSearch();
    else if (!kw || !looksLikeLink(kw)) {
      state.searchResultsData = null;
      const out = $('searchResults');
      if (out && !state.lists['searchResults']) {
        out.classList.remove('hidden');
        out.className = 'song-list empty-state';
        out.textContent = tr('输入关键词或粘贴歌曲链接开始搜索');
      }
    }
  });
  bindPlatform('libraryPlatformTabs', 'libraryPlatform', () => loadLibrary(false));

  const pb = $('playerBar');
  const syncPlayerH = () => document.documentElement.style.setProperty('--player-h', (pb.offsetHeight || 84) + 'px');
  syncPlayerH();
  if (window.ResizeObserver) new ResizeObserver(syncPlayerH).observe(pb);
  window.addEventListener('resize', () => {
    syncPlayerH();
    fitPlayCoverFrame(playCoverNatural.w, playCoverNatural.h);
    if (state.coverFlow && state.coverFlow.open) { layoutCoverFlow(); syncCoverFlowLyric(true); }
    if (!$('playView').classList.contains('hidden')) {
      if ($('playView').classList.contains('controls-idle')) updateIdleSpectrumShift();
      if (!audioEl().paused && !(state.coverFlow && state.coverFlow.open)) updatePlaySpectrum();
      else if (audioEl().paused && !spectrumState.decayActive) drawPlaySpectrumIdle();
    }
  });

  const a = audioEl();
  a.crossOrigin = 'anonymous';
  const pvEl = $('playView');
  if (pvEl) ['pointermove', 'pointerdown', 'wheel', 'touchstart', 'touchmove'].forEach(type => pvEl.addEventListener(type, onPlayerPointerActivity, { passive: true }));
  const resumeSpectrumOnGesture = () => {
    const sp = spectrumState;
    if (!sp.ctx) return;
    if (sp.ctx.state === 'suspended') {
      const p = sp.ctx.resume();
      if (p && p.catch) p.catch(() => {});
    }
  };
  ['pointerdown', 'keydown', 'touchstart'].forEach(type => document.addEventListener(type, resumeSpectrumOnGesture, { capture: true, passive: true }));
  a.addEventListener('timeupdate', () => {
    const cfOpen = state.coverFlow && state.coverFlow.open;
    if (!playerLoopStarted && !cfOpen) {
      updateProgressUI(a);
      syncPlayLyrics();
    }
    if (cfOpen && !cfLyricLoopStarted) syncCoverFlowLyric();
    pushSmtc(false);
    savePlaybackSession(false);
  });
  a.addEventListener('play', () => { updatePlayIcons(); updateProgressUI(a); syncPlayLyrics(); syncCoverFlowLyric(); ensureSpectrumAudioGraph(); cancelSpectrumDecay(); updatePlaySpectrum(); startPlayerLoop(); pushSmtc(true); savePlaybackSession(true); });
  a.addEventListener('pause', () => { updatePlayIcons(); syncCoverFlowLyric(); startSpectrumPauseDecay(); pushSmtc(true); savePlaybackSession(true); });
  a.addEventListener('ended', () => { nextSong(true); });
  a.addEventListener('loadedmetadata', () => { syncPlayView(false); updateProgressUI(a); syncPlayLyrics(); syncCoverFlowLyric(); pushSmtc(true); savePlaybackSession(true); });
  a.addEventListener('durationchange', () => { updateProgressUI(a); pushSmtc(true); });
  a.addEventListener('seeking', () => { updateProgressUI(a); syncPlayLyrics(); syncCoverFlowLyric(); });
  a.addEventListener('error', () => {
    if (!a.src) return;
    // A resolved URL can still fail at the CDN/decoder.  Stop and clear it so
    // the UI does not claim playback while nothing is actually playing.
    a.onloadedmetadata = null;
    try { a.pause(); } catch (_) {}
    a.removeAttribute('src');
    a.load();
    state.player.loadedKey = '';
    setActualQuality('error');
    updatePlayIcons();
    updateProgressUI(a);
    pushSmtc(true);
    toast(tr('播放失败：{err}', { err: tr('音频加载失败') }), 'err');
  });
  a.addEventListener('seeked', () => { updateProgressUI(a); syncPlayLyrics(); syncCoverFlowLyric(); pushSmtc(true); savePlaybackSession(true); });
  const seekByPct = (v) => {
    const loaded = audioLoadedForCurrent();
    const d = loaded ? (a.duration || 0) : 0;
    if (d) {
      a.currentTime = d * (Number(v) / 100);
      updateProgressUI(a);
      syncPlayLyrics();
      syncCoverFlowLyric();
      pushSmtc(true);
      savePlaybackSession(true);
      return;
    }
    const s = state.player.current;
    if (loaded || !s) return;
    const total = Number(s.duration) || Number(state.player.resumeDuration) || 0;
    if (total <= 0) return;
    state.player.resumeKey = songPlaybackKey(s);
    state.player.resumeDuration = total;
    state.player.resumeTime = Math.max(0, Math.min(total, total * (Number(v) / 100)));
    updateProgressUI(a);
    syncPlayLyrics();
    syncCoverFlowLyric();
    pushSmtc(true);
    savePlaybackSession(true);
  };
  $('progressBar').addEventListener('input', (e) => seekByPct(e.target.value));
  $('playProgress').addEventListener('input', (e) => seekByPct(e.target.value));
  window.addEventListener('beforeunload', () => savePlaybackSession(true));
  window.addEventListener('pagehide', () => savePlaybackSession(true));
  document.addEventListener('visibilitychange', () => { if (document.hidden) savePlaybackSession(true); });
  $('playerQuality').addEventListener('change', (e) => { onPlayQualityChange(e.target.value); });
  $('playQualitySelect').addEventListener('change', (e) => { onPlayQualityChange(e.target.value); });
  document.addEventListener('keydown', (e) => {
    if (e.key === 'F11' || e.code === 'F11') {
      e.preventDefault();
      if (!e.repeat) toggleFullscreen();
      return;
    }
    if (e.key === 'Escape' && !$('cookieExportModal').classList.contains('hidden')) { closeCookieExport(false); return; }
    if (e.key === 'Escape' && !$('closeWarnModal').classList.contains('hidden')) { cancelCloseWarning(); return; }
    if (e.key === 'Escape' && state.coverFlow && state.coverFlow.open) { closeCoverFlow(); return; }
    if (e.key === 'Escape' && !$('playView').classList.contains('hidden')) { closePlayerView(); return; }
    if (handleLyricZoomKey(e)) return;
    handlePlayerShortcut(e);
  });
  const cfStage = $('coverFlowStage');
  if (cfStage) {
    cfStage.addEventListener('pointerdown', onCoverFlowPointerDown);
    cfStage.addEventListener('pointermove', onCoverFlowPointerMove);
    cfStage.addEventListener('pointerup', endCoverFlowDrag);
    cfStage.addEventListener('pointercancel', endCoverFlowDrag);
    cfStage.addEventListener('lostpointercapture', endCoverFlowDrag);
    cfStage.addEventListener('dragstart', (e) => e.preventDefault());
  }
  const cfFlow = $('coverFlow');
  if (cfFlow) {
    // Mouse movement reveals the top-right download button; it hides again after idle.
    cfFlow.addEventListener('pointermove', onCoverFlowMouseActivity, { passive: true });
    cfFlow.addEventListener('pointerdown', onCoverFlowMouseActivity, { passive: true });
    cfFlow.addEventListener('pointerleave', (e) => {
      if (e && e.pointerType && e.pointerType !== 'mouse') return;
      const cf = state.coverFlow;
      if (cf && cf.open) { clearCoverFlowMouseTimer(); cfFlow.classList.remove('cf-mouse-active'); }
    });
  }

  try {
    await listen('close-blocked', (ev) => {
      openCloseWarning(ev && ev.payload ? ev.payload.active : 0);
    });
  } catch (_) {}

  try {
    await listen('media-command', (ev) => {
      const p = ev.payload || {};
      const a = audioEl();
      if (p.action === 'toggle') {
        togglePlay();
      } else if (p.action === 'play') {
        if (a.src) a.play().catch(() => {});
        else if (state.player.queue.length) playCurrent(false);
      } else if (p.action === 'pause') {
        if (a.src) a.pause();
      } else if (p.action === 'next') {
        nextSong();
      } else if (p.action === 'previous') {
        prevSong();
      } else if (p.action === 'seek') {
        const d = a.duration;
        if (isFinite(d) && d > 0) {
          a.currentTime = Math.max(0, Math.min(d, Number(p.position) || 0));
          updateProgressUI(a);
          syncPlayLyrics();
          syncCoverFlowLyric();
          pushSmtc(true);
        }
      }
    });
  } catch (_) {}

  try {
    await listen('download-progress', (ev) => {
      const p = ev.payload || {};
      let t = null;
      if (p.task_key) t = state.tasks.find(x => x.key === p.task_key);
      if (!t) t = state.tasks.find(x => x.status === 'running' && ((p.mid && x.mid === p.mid) || (!p.mid && !x.mid && Number(x.songId) === Number(p.song_id))));
      if (!t || t.status !== 'running') return;
      if (typeof p.received === 'number') t.received = p.received;
      if (typeof p.total === 'number' && p.total > 0) t.total = p.total;
      if (typeof p.percent === 'number') t.percent = p.percent;
      if (p.stage === 'error') {
        if (p.error) t.retryMsg = String(p.error);
      } else if (p.stage === 'paused') {
        t.paused = true; t.stage = 'paused'; t.speed = 0; t.eta = 0; t.retryMsg = '';
        if (t.cancelRequested) t.retryMsg = tr('正在取消…');
      } else if (p.stage === 'resumed') {
        t.paused = false; t.stage = 'downloading'; t.retryMsg = '';
      } else if (p.stage === 'downloading') {
        t.stage = 'downloading';
        if (!t.paused && !t.cancelRequested) {
          t.retryMsg = '';
          if (typeof p.speed === 'number') t.speed = p.speed;
          t.eta = (p.eta !== null && p.eta !== undefined) ? Number(p.eta) : 0;
        }
      } else if (p.stage === 'retry') {
        t.stage = 'retry'; t.speed = 0; t.eta = 0;
        if (!t.paused && !t.cancelRequested) t.retryMsg = p.message || tr('网络波动，正在自动重试…');
        if (!t.cancelRequested) t.paused = false;
      } else if (p.stage === 'resuming') {
        t.stage = 'resuming';
        if (!t.paused && !t.cancelRequested) t.retryMsg = p.message || tr('连接中断，正在续传…');
      }
      scheduleRenderTasks();
    });
  } catch (_) {}
  loadDownloadHistory();
  loadConvertHistory();
  loadCachedGithubProfile();
  renderTasks();
  renderDownloadNav();
  refreshGithubProfileOnce();
  loadPlayQualityPrefs();
  if (state.settings) fillPlayerQuality(state.player.current ? songSource(state.player.current) : 'ne');
  await refreshSession();
  await qqRefresh();
  prefetchLibraries();
  await loadHomeContent(false);
  renderSettings();
  applySpectrumSetting();
  syncPlayerH();
});
