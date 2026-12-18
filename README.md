<p align="center">
  <img src="icons/icon.png" width="112" alt="MusicHub icon">
</p>

<h1 align="center">MusicHub</h1>

> **仅供学习，严禁商业化或推广**

MusicHub 是一个基于 **Rust + Tauri 2 + WebView2** 的 Windows 桌面音乐客户端，将网易云音乐与 QQ 音乐作为对等平台接入：发现、搜索下载、我的音乐、账号、收藏、播放与歌词都支持双平台切换，界面默认单色风格，支持简体中文 / English。

## 功能特性

- **双平台账号**
  - 网易云音乐：网易云 App 扫码 / 微信扫码。
  - QQ 音乐：手机 QQ 扫码 / 微信扫码，或导入 `credential.json`。
  - 账号页同时展示网易云音乐与 QQ 音乐账号信息与会员状态。
- **发现 / 搜索下载 / 我的音乐**
  - 三个页面顶部均可切换网易云音乐 / QQ 音乐。
  - 每日推荐：网易云每日推荐与 QQ 音乐「每日30首」。
  - 我喜欢的音乐与歌单按平台独立缓存，仅在启动、进入页面或手动刷新时请求；两个平台的「我喜欢的音乐」与「我的歌单」滚动位置彼此独立、各自记忆。
  - 搜索点播时播放列表仅包含当前歌曲。
- **收藏与当前平台指示**
  - 主界面底部播放栏与全屏播放页均有当前平台徽标与心形收藏按钮。
  - 空心 = 未收藏，实心 = 已收藏，单击即可收藏 / 取消收藏并同步「我喜欢的音乐」。
- **播放与歌词**
  - 全屏播放页：左侧居中大专辑封面、右侧上方歌曲信息与下方歌词、底部实时频谱（约 60% 窗口宽居中，高度随窗口宽度自适应加厚）/ 控制按钮 / 进度条（播放顺序在左端、播放音质在右端，均与进度条两端对齐）；鼠标静止 3 秒后自动隐藏顶部与底部控制按钮，仅保留进度条、时间和实时频谱（若开启），键盘快捷键在隐藏状态下仍可使用，移动鼠标立即恢复控件。
  - 实时频谱：设置中可开启 / 关闭「实时频谱显示」（默认开启）；播放时在底部显示左右声道叠加的平滑频谱，左声道 100% 不透明度，右声道略低（55%）。
  - 封面自动提取主题色并应用到播放页；其他界面保持单色极简。
  - 播放顺序：随机 / 顺序 / 列表循环 / 单曲循环，图标由 morphicons 以 `snappy` 弹簧动画切换，选择会被记住。
  - 歌词支持逐字高亮并严格跟随音频时钟（无额外提前量、无颜色过渡延迟）：网易云 YRC、QQ 音乐 QRC，缺失时回退 LRC；播放、拖动进度、快捷键快进 / 快退与系统媒体控制跳转后逐行 / 逐字高亮立即对齐，纯音乐占位歌词与无专辑封面自动回退。
  - Cover Flow：点击播放页专辑封面进入 3D 封面流，纯黑背景，根据各封面取色在图片周围形成减淡发光；封面与间距随窗口自适应放大，歌曲信息在下半部分水平垂直居中；支持 `←` / `→` 键、鼠标左键滑动或触控滑动切换封面（根据滑动距离与甩动力度决定切换张数，封面列本身不会被拖动）；下一首 / 上一首或自动连播时会平滑切到正在播放歌曲的封面，随机播放跨度较大时以滑出 / 滑入动画模拟滑动；`Space` 仍暂停 / 播放正在播放的歌曲，选中未播放歌曲的封面后按 `Enter` 可直接播放并停留在 Cover Flow；支持非正方形 / 异形封面，播放页与封面流均保持原始宽高比、不裁剪；封面流仅渲染可视范围及邻近缓冲项，进入与滑动动画更流畅；快速切歌时界面与动画先同步完成，不等待音频地址获取。
  - Cover Flow 歌词：窗口足够大时在歌曲信息下方显示当前一行歌词，并支持 YRC / QRC 逐字高亮与长句自适应缩放；可在设置中调整「Cover Flow 歌词显示：自动 / 开启 / 关闭」（默认自动，开启 / 关闭强制生效）。
  - 歌词缩放：播放界面按 `Ctrl` + `+` / `-` 或 `Ctrl` + 鼠标滚轮缩放歌词字号（60%–200%，逐字与翻译同步缩放，当前倍率自动记住）。
  - 封面清晰度：播放页优先加载 800px 封面、Cover Flow 优先加载 1200px 高清封面，失败时自动回退到 300px 原图；下载时优先拉取 QQ 音乐高清封面并统一转为 500×500 JPEG（格式或尺寸不符自动转码）。
  - 播放页快捷键：`L` / `Z` 收藏或取消收藏，`←` / `→` 快退 / 快进 5 秒（Cover Flow 中改为滑动封面），`Space` 暂停 / 播放；`F11` 全局切换全屏。
  - 无版权 / 无音源歌曲会展示歌曲信息与失败提示并停止播放，不会卡住，仍可正常切换上一首 / 下一首。
  - 接入 Windows 系统媒体控制（SMTC），支持系统媒体卡片与媒体键控制。
- **下载**
  - 音质为「最高标准」：拉取失败或无该音质时自动逐级降级重试。
  - 音质统一显示为 `名称 位深度 采样率 格式`，例如 `Lossless 16bit 44.1kHz Flac`。
  - 分平台设置：最高音质、写入元数据与封面、保存 `.lrc`、内嵌歌词、下载目录、命名模板（支持 `{title}` / `{artist}` 与 `%title%` / `%artist%`）。
  - 下载任务页实时显示进度、速度、状态与保存路径。
  - 下载前校验音频链接，校验文件大小与音频容器完整性，并校验封面、歌词与元数据后写入；QQ 音乐下载优先获取高清封面，所有下载封面统一规范为 500×500 JPEG（非 JPEG、异形或尺寸不符时自动裁剪、缩放并转码）。
  - 单首或批量下载失败时弹出错误汇总弹窗，逐条列出失败歌曲及原因。
  - 批量下载前确认；磁盘空间不足时自动停止并清理 `.part` 文件；下载期间通过 Windows API 阻止休眠 / 关机。
  - 重复点击同一首歌不会创建重复任务；即使同时发起多次下载，每次下载也使用独立临时文件并在完成时自动生成不冲突的文件名（`(2)`、`(3)`…），互不覆盖；自动规避 Windows 保留设备名（如 `CON`、`NUL`）。
  - 有下载任务时关闭软件会弹出应用内警告，确认后才会直接退出；取消则继续下载。
  - 下载目录无效时自动回退到上一个有效目录，再回退到默认目录并提示。
- **性能与资源占用**
  - Release 构建启用体积优化（`opt-level = "s"`、Fat LTO、单代码生成单元、`panic = "abort"`、strip），主程序 `MusicHub.exe` 由约 24.8 MB 精简至约 7.4 MB；安装包与独立运行版同步缩减（其中约 281.5 MB 为保留离线安装能力的 WebView2 Runtime 安装程序）。
  - 实时频谱优先复用已开启的 Web Audio `AnalyserNode` 与播放页逐帧循环，暂停、离开播放页、打开 Cover Flow 或关闭频谱时自动停止绘制，不额外常驻动画循环。
  - WebView2 自动优先请求高性能独立显卡（`--force_high_performance_gpu`），并启用 GPU 光栅化（`--enable-gpu-rasterization`）；无独立显卡时自动回退到集成显卡。封面流与界面动画使用 `transform` / `opacity` 合成层，并以 `will-change` 提示浏览器提前提升到 GPU 图层。
  - 歌词逐字同步缓存行 / 词节点，仅在实际状态变化时写入样式；播放页逐帧刷新仅在歌曲正在播放、播放页可见且未打开 Cover Flow 时运行，暂停或打开 Cover Flow 后自动停止，关闭后立即恢复并同步。
  - 进度条 / 时间文本仅在数值变化时更新 DOM；封面 data URL 缓存限制为 16 项，移除或关闭 Cover Flow 封面时立即释放图片引用；外部传入的 WebView2 参数（如调试参数）会原样保留并追加 GPU 参数。
- **默认下载目录**
  - 网易云音乐：`%USERPROFILE%\Music\Music_Hub\Netease_Download`
  - QQ 音乐：`%USERPROFILE%\Music\Music_Hub\QQ_Music_Download`
  - 可分别修改，也可改为同一目录；旧版默认目录会在加载配置时自动迁移，自定义目录不会被覆盖。
- **显示语言**
  - 设置页可切换 **简体中文 / English**，立即生效并自动保存。
- **Windows 兼容性**
  - 支持 64 位 Windows 8.1 / 10 / 11（Windows 8.1 上 WebView2 Runtime 固定为最后受支持的 109 版本）。
  - 提供独立运行版与 NSIS 安装包，安装包内置 WebView2 Runtime 离线安装程序。

## 隐私与安全

- 网易云音乐会话 Cookie 使用 **Windows DPAPI（`CryptProtectData`，绑定当前 Windows 用户）** 加密保存：
  `%APPDATA%\MusicHub\session.bin`
- QQ 音乐会话同样使用 DPAPI 加密保存：
  `%APPDATA%\MusicHub\qq_session.bin`
- 应用设置保存在 `%APPDATA%\MusicHub\settings.json`。
- 本仓库不包含任何登录会话、Cookie、账号密码、凭证文件或用户配置；`.gitignore` 已排除相关本地文件。
- 所有网络请求由 Rust 侧通过 HTTPS 发往对应平台的官方接口，WebView UI 不直接持有登录凭证。
- 使用系统 WebView2，不打包 Electron。

## 构建

需要 Rust（GNU 或 MSVC 工具链均可）、MinGW gcc / windres（GNU 工具链）以及 WebView2 Runtime（Windows 11 一般已自带）。

> Windows GNU 工具链下，`windres` 可能不支持含空格的路径；如遇问题可用 `subst` 映射一个无空格盘符。

```powershell
# 方式一：使用构建脚本，产物位于 target\release\musichub.exe
.\build.ps1

# 方式二：手动构建（示例路径可按需替换）
subst X: "C:\dev\MusicHub"
$env:Path = "$env:USERPROFILE\.cargo\bin;C:\MinGW64\bin;$env:Path"
Set-Location X:\
cargo build --release
```

开发时可直接运行：

```powershell
cargo run
```

## 打包说明

打包脚本位于 `packaging/`：

- `package.ps1`：生成桌面「独立运行版」文件夹与 NSIS 安装包。
- `setup.nsi.in`：NSIS 安装脚本模板（包含系统版本检测、WebView2 离线安装、快捷方式与卸载信息）。
- `patch_prng.py` + `prng_shim.c`：为 Windows 8.1 替换 `ProcessPrng` 导入，改用 `RtlGenRandom`。
- `redist/ucrt/x64`、`cache/`、`nsis/` 为本地打包依赖与缓存，不提交到仓库：
  - `packaging/redist/ucrt/x64/`：Microsoft 可再分发 UCRT 文件（`ucrtbase.dll` 与 `api-ms-win-crt-*.dll`）。
  - `packaging/cache/MicrosoftEdgeWebView2RuntimeInstallerX64.exe`：WebView2 离线安装程序。
  - `packaging/nsis/nsis-3.10/`：NSIS 3.10 解压目录。

打包需要 PATH 中可用的 `gcc`、`python` 与上述本地依赖。版本号以 `Cargo.toml` 为唯一来源，显示格式为 `v x.x.xx`，安装包文件名、Windows 版本资源与卸载信息会自动同步。

## 目录结构

```text
MusicHub/
├─ src/
│  ├─ main.rs     # Tauri 命令、窗口、下载、磁盘检查、电源阻止、SMTC、安装包设置
│  ├─ netease.rs  # 网易云 eapi / weapi：扫码登录、账号、歌单、收藏、播放链接、歌词
│  ├─ qqmusic.rs  # QQ 音乐协议：登录、账号、歌单、收藏、每日推荐、播放链接、歌词
│  ├─ lyrics.rs   # YRC / QRC / LRC 歌词解析
│  ├─ qrc.rs      # QQ QRC 解密
│  ├─ crypto.rs   # eapi AES-ECB、weapi 双层 AES-CBC + RSA
│  ├─ store.rs    # Windows DPAPI 加密会话存储
│  └─ tagger.rs   # Lofty 写入标签、封面与歌词
├─ dist/          # Web UI：HTML / CSS / JS、i18n、vendored morphicons 与图标数据
├─ icons/         # MusicHub 应用图标与安装程序图标
├─ packaging/     # NSIS 打包脚本与本地打包依赖（大文件已忽略）
├─ capabilities/  # Tauri 2 权限配置
├─ tauri.conf.json
├─ Cargo.toml
├─ LICENSE
└─ THIRD_PARTY_NOTICES.md
```

## 说明

- 网易云部分接口可能触发官方风控，遇到限制请优先使用 App 扫码或微信扫码。
- 平台接口仅在启动、进入相关页面或手动刷新时请求，避免频繁调用。
- 本项目按 `v x.x.xx` 规则迭代版本，每个迭代版本号末位递增。

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。

## 鸣谢

感谢以下开源项目、工具与内容（完整第三方声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)）：

- **Tauri 2 / wry / tao / webview2-com** — 桌面应用框架、窗口与 WebView2 绑定。
- **Rust / Tokio / reqwest / serde / Lofty** — 编程语言、异步运行时、网络与音频元数据写入。
- **windows-rs / windows-sys** — Windows API、WinRT、SMTC 与电源管理绑定。
- **Lucide Icons**（ISC）— 界面图标数据。
- **Morphicons**（MIT，https://www.morphicons.com/ ）— 图标形变与 `snappy` 弹簧动画。
- **qrcode、rand、regex、chrono、aes、md-5、base64、hex、num-bigint、num-traits、flate2、futures-util、embed-resource** 等 Rust 生态 crate。
- **NSIS** — Windows 安装包制作工具。
- **Microsoft Edge WebView2 Runtime / Universal CRT** — Windows WebView2 运行时与通用 C 运行库。
- **NeteaseCloudMusicApi、QQMusicApi（luren-dc / jsososo 等）、simple-music、whatsqqmusic 文档** — 仅作为公开协议与接口行为研究参考，未包含其源代码。
- **网易云音乐、QQ 音乐** — 平台接口、曲库与内容版权归各平台及其权利人所有；本项目不附带、不存储、不分发任何音乐、封面或歌词内容。

---

**仅供学习，严禁商业化或推广。**
