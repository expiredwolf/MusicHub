$ErrorActionPreference = "Stop"
$pkg = Split-Path -Parent $MyInvocation.MyCommand.Path
$root = Split-Path -Parent $pkg
$release = Join-Path $root "target\release"
$stage = Join-Path $pkg "stage\app"
$stageLite = Join-Path $pkg "stage\lite"
$cache = Join-Path $pkg "cache"
$nsis = Join-Path $pkg "nsis\nsis-3.10\Bin\makensis.exe"
$desktop = [Environment]::GetFolderPath("Desktop")
$portableOut = Join-Path $desktop "MusicHub-独立运行版"

# Version comes from Cargo.toml (single source of truth). Display format is v x.x.xx.
$cargoToml = Get-Content -Raw -Encoding UTF8 (Join-Path $root "Cargo.toml")
if ($cargoToml -notmatch '(?m)^version\s*=\s*"(\d+)\.(\d+)\.(\d+)') { throw "Cannot parse package version from Cargo.toml" }
$verMajor = [int]$Matches[1]; $verMinor = [int]$Matches[2]; $verPatch = [int]$Matches[3]
$versionDisplay = "v{0}.{1}.{2:D2}" -f $verMajor, $verMinor, $verPatch
$versionPlain = "{0}.{1}.{2}" -f $verMajor, $verMinor, $verPatch
$version4 = "{0}.{1}.{2}.0" -f $verMajor, $verMinor, $verPatch
$installerOut = Join-Path $desktop ("MusicHub-Setup-{0}.exe" -f $versionDisplay)
$installerLiteOut = Join-Path $desktop ("MusicHub-Setup-{0}-Lite.exe" -f $versionDisplay)
$gccCmd = Get-Command gcc -ErrorAction SilentlyContinue
$gcc = if ($gccCmd) { $gccCmd.Source } elseif (Test-Path "C:\MinGW64\bin\gcc.exe") { "C:\MinGW64\bin\gcc.exe" } else { throw "gcc not found in PATH" }
$pyCmd = Get-Command python -ErrorAction SilentlyContinue
if ($env:PYTHON) { $python = $env:PYTHON } elseif ($pyCmd) { $python = $pyCmd.Source } else { throw "Python 3 not found in PATH (set PYTHON to override)" }
$icon = Join-Path $root "icons\icon.ico"
if (-not (Test-Path $icon)) { throw "Application icon not found: $icon" }

Get-Process -Name musichub -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 500

$exe = Join-Path $release "musichub.exe"
$loader = Join-Path $release "WebView2Loader.dll"
if (-not (Test-Path $exe)) { throw "Release exe not found: $exe" }
if (-not (Test-Path $loader)) { throw "WebView2Loader.dll not found: $loader" }

# 1. Compatibility shim for ProcessPrng (Rust std imports it from bcryptprimitives.dll,
#    which only exists on Windows 10 1809+). Built freestanding (-nostdlib) so it only
#    depends on KERNEL32.dll and does not need the CRT.
$shim = Join-Path $pkg "musichub_prng.dll"
& $gcc -shared -O2 -s -nostdlib "-Wl,-e,DllMain" -o $shim (Join-Path $pkg "prng_shim.c") -lkernel32
if ($LASTEXITCODE -ne 0) { throw "Failed to build prng shim" }

# 2. Stages
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
& $python (Join-Path $pkg "patch_prng.py") $exe (Join-Path $stage "MusicHub.exe")
if ($LASTEXITCODE -ne 0) { throw "Failed to patch import" }
Copy-Item $loader (Join-Path $stage "WebView2Loader.dll")
Copy-Item $shim (Join-Path $stage "musichub_prng.dll")

# App-local Universal CRT (10.0.19041.789, downlevel-compatible official redistributable
# files: ucrtbase.dll + api-ms-win-crt-* forwarders). Required for Windows 8.1 systems
# without KB2999226 and for the MinGW-built binaries.
$ucrtSrc = Join-Path $pkg "redist\ucrt\x64"
if (-not (Test-Path (Join-Path $ucrtSrc "ucrtbase.dll"))) { throw "Vendored UCRT not found: $ucrtSrc" }
$ucrtFiles = Get-ChildItem $ucrtSrc -File | Where-Object { $_.Name -eq "ucrtbase.dll" -or $_.Name -like "api-ms-win-crt-*.dll" }
if ($ucrtFiles.Count -lt 16) { throw "Vendored UCRT is incomplete ($($ucrtFiles.Count) files)" }
$ucrtFiles | ForEach-Object { Copy-Item $_.FullName (Join-Path $stage $_.Name) -Force }

# WebView2 Runtime standalone installer (offline; installs Runtime 109 on Windows 8.1
# and the current Evergreen Runtime on Windows 10/11).
$wvInstaller = Join-Path $cache "MicrosoftEdgeWebView2RuntimeInstallerX64.exe"
if (-not (Test-Path $wvInstaller)) {
    curl.exe -sL "https://go.microsoft.com/fwlink/?linkid=2124701" -o $wvInstaller
    if ($LASTEXITCODE -ne 0) { throw "Failed to download WebView2 Runtime installer" }
}
Copy-Item $wvInstaller (Join-Path $stage "MicrosoftEdgeWebView2RuntimeInstallerX64.exe")

# FFmpeg (static build) used to probe, transcode and verify downloaded audio.
# Cached locally at packaging\cache\ffmpeg.exe (gitignored); downloaded on demand.
$ffmpegCache = Join-Path $cache "ffmpeg.exe"
if (-not (Test-Path $ffmpegCache)) {
    $ffmpegZip = Join-Path $cache "ffmpeg-release-essentials.zip"
    if (-not (Test-Path $ffmpegZip)) {
        curl.exe -sL "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip" -o $ffmpegZip
        if ($LASTEXITCODE -ne 0) { throw "Failed to download FFmpeg" }
    }
    $ffExtract = Join-Path $cache "ffmpeg-extract"
    if (Test-Path $ffExtract) { Remove-Item -Recurse -Force $ffExtract }
    Expand-Archive -LiteralPath $ffmpegZip -DestinationPath $ffExtract -Force
    $found = Get-ChildItem -LiteralPath $ffExtract -Recurse -Filter "ffmpeg.exe" | Select-Object -First 1
    if (-not $found) { throw "ffmpeg.exe not found in FFmpeg archive" }
    Copy-Item -LiteralPath $found.FullName -Destination $ffmpegCache -Force
    Remove-Item -Recurse -Force $ffExtract
}
Copy-Item -LiteralPath $ffmpegCache -Destination (Join-Path $stage "ffmpeg.exe") -Force

# Launcher bat (ASCII content, Chinese file name)
$bat = @'
@echo off
setlocal
cd /d "%~dp0"
set "WV_KEY=HKLM\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
set "WV_KEY2=HKCU\Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}"
reg query "%WV_KEY%" /v pv >nul 2>&1
if not errorlevel 1 goto run
reg query "%WV_KEY2%" /v pv >nul 2>&1
if not errorlevel 1 goto run
echo Installing Microsoft Edge WebView2 Runtime...
start /wait "" "%~dp0MicrosoftEdgeWebView2RuntimeInstallerX64.exe" /silent /install
reg query "%WV_KEY%" /v pv >nul 2>&1
if not errorlevel 1 goto run
reg query "%WV_KEY2%" /v pv >nul 2>&1
if not errorlevel 1 goto run
echo.
echo WebView2 Runtime installation failed. MusicHub requires Windows 8.1 x64 or later.
pause
exit /b 1
:run
start "" "%~dp0MusicHub.exe"
'@
Set-Content -LiteralPath (Join-Path $stage "启动 MusicHub.bat") -Value $bat -Encoding ASCII

$readme = @"
MusicHub $versionDisplay 独立运行版（Windows 8.1 x64 / Windows 10 x64 / Windows 11 x64）
====================================================================

本目录包含：
  MusicHub.exe                                主程序
  ffmpeg.exe                                  音频探测 / 兼容格式转换 / 校验工具（下载整理）
  WebView2Loader.dll                          WebView2 加载组件
  musichub_prng.dll                           Windows 8/8.1 随机数兼容组件
  api-ms-win-crt-*.dll / ucrtbase.dll         应用本地通用 C 运行库（UCRT 10.0.19041.789）
  MicrosoftEdgeWebView2RuntimeInstallerX64.exe  Microsoft Edge WebView2 Runtime 离线安装包
  启动 MusicHub.bat                            首次运行引导（缺少 WebView2 时自动安装）
  兼容性说明.txt                               Windows 8.1 兼容性验证说明

使用方法：
  1. 双击“启动 MusicHub.bat”即可自动检查并安装 WebView2 Runtime 后启动 MusicHub；
     如果系统已经安装 WebView2 Runtime，也可以直接双击 MusicHub.exe。
  2. 首次启动时程序会在当前用户开始菜单创建带 AppUserModelID 的 MusicHub 快捷方式，
     以便 Windows 媒体控制卡片正确显示 MusicHub 名称和图标。
  3. 账号会话与设置保存在 %APPDATA%\MusicHub 下，凭证使用 Windows DPAPI 加密。
  4. 默认下载目录：系统「音乐」文件夹下的 Music_Hub\Netease_Download 与 Music_Hub\QQ_Music_Download
     （安装时自动创建；设置页点击下载目录文本框可直接选择文件夹，设置修改后自动保存；
       也可在设置页或已下载任务中点击「打开」/「打开文件夹」直接查看）。
  5. 设置页按「下载（音频 / 元数据 / 歌词 / 保存位置 / 命名与编号）」与「播放与个性化（主题色 /
     快捷设置 / 界面与显示）」以及「转换与修复」分层排列；主题色支持跟随系统 / 深色 / 浅色，设备
     预设提供普通 MP3 / 点读笔 / 步步高词典笔 / 默认（一键调整、不锁定、不改动保存位置与主题色）；
     显示语言默认跟随系统（按 Windows 显示语言自动选择简体中文 / 繁體中文 / English），渐显封面默认
     开启；设置项 (i) 提示为顶层浮层，点击其他区域、滚动、滚轮、触摸滑动、窗口缩放或按 Esc 均会隐藏。
     新增「删除已下载记录同时删除歌曲文件」（默认开启）；网易云下载歌曲的备注（Comment）始终写入歌曲 ID。
  6. 下载歌曲会自动整理为兼容模式输出：标签按标准写入，封面默认正方形 JPEG 500×500 或以下
     （开启高质量专辑封面时以最高像素写入，仍为标准 JPEG），歌词翻译支持经典 / 标准 / 无，
     声道支持默认 / 双声道 / 单声道；音频数据不会降级，仅在不兼容时由同目录 ffmpeg.exe 转为
     同质量的兼容格式（例如 FLAC 保留原始采样率 / 位深 / 声道，MP3 输出为 MPEG-1 Layer III
     并保持原比特率 / 采样率），并通过完整解码与标签校验后才会输出文件。
  7. 搜索下载页执行搜索后才会在搜索框下方显示平台选项与单曲 / 专辑 / 艺术家类别；「解析链接」支持
     歌曲、歌单、专辑与艺术家链接，不受当前平台与类别限制。窗口内容延伸到标题栏，自绘 — / □ / ×
     按钮（播放页与 Cover Flow 中隐藏标题栏并完整占满窗口，并提供全屏按钮）；设置页采用「下载 / 转换与修复 /
     播放与个性化」标签页，设备预设位于最后；删除已完成任务只删除音频文件不删除歌词，可在设置中关闭「同步删除文件」；
     GitHub 头像以透明 PNG 显示且无外框；主内容滚动区域严格限制
     在标题栏下方与播放栏上方。Cover Flow 标题区按窗口自适应且不与封面重叠，返回 / 标题 / 计数 / 左右
     切换 / 全屏 / 下载按钮按鼠标或触摸滑动显示并自动隐藏；网易云「我的歌单」分「收藏的歌单」与「创建
     的歌单」两组（收藏在创建上方）；侧边栏「任务」（save 图标）包含「下载 / 转码 / 补全 / 已完成的任务」
     四个标签页，下载与已完成列表可独立清空，运行时侧边栏显示剩余任务数；安装 / 卸载程序启用 DPI 感知。
     任务页支持多文件 / 递归文件夹导入：转码使用 FFmpeg 输出不高于最低源质量的格式/采样率/比特率（高于
     源质量的选项置灰），支持保留元数据/封面/歌词与输出文件夹设置；补全信息读取备注中的网易云歌曲 ID，
     按「全新下载音质」全新下载音频并补齐元数据、封面与歌词后输出；相关设置完整同步到主设置页。
  8. 本目录中的 ffmpeg.exe 来自 FFmpeg 官方推荐的 Windows 构建（https://www.gyan.dev/ffmpeg/builds/ ，
     GPLv3 许可，源码见 https://ffmpeg.org/download.html ），仅用于音频格式转换与校验。

兼容性摘要：
  * 最低支持 64 位 Windows 8.1（NT 6.3），并兼容 Windows 10 / 11。
  * 原版 Windows 8（NT 6.2）已停止支持，微软没有为其提供可用的 WebView2 运行时；
    Windows 8 用户请先升级到 Windows 8.1 或更高版本。
  * 在 Windows 8.1 上，WebView2 Runtime 最高为 109 版（微软官方最终支持版本），
    本安装包内置的离线安装程序会自动安装与该系统匹配的版本。
  * Windows 8.1 上系统媒体控制卡片（SMTC）不可用时会自动跳过，不影响播放。
"@
Set-Content -LiteralPath (Join-Path $stage "使用说明.txt") -Value $readme -Encoding UTF8

$compat = @'
MusicHub Windows 8.1+ 兼容性说明
================================

一、目标系统
  * 最低：64 位 Windows 8.1（NT 6.3）。
  * 支持：64 位 Windows 8.1 / 10 / 11。
  * 不支持：32 位 Windows；原版 Windows 8（NT 6.2，2016 年已停止支持，
    微软 Edge/WebView2 未提供可用运行时）。安装包会检测并阻止在 Windows 8 原版上安装。

二、已做的兼容性处理
  1. 应用清单（嵌入 MusicHub.exe）：
     - 声明 Windows 8 / 8.1 / 10 / 11 的 supportedOS GUID；
     - DPI 感知（PerMonitorV2 / PerMonitor / System）、长路径支持；
     - Common Controls v6（TaskDialog 需要）、asInvoker 权限。
  2. 进程随机数依赖：
     - Rust 标准库静态导入 bcryptprimitives.dll!ProcessPrng（仅 Windows 10 1809+ 提供）。
     - 已把导入名改写为 musichub_prng.dll；该组件只依赖 KERNEL32.dll，
       内部改用 SystemFunction036（RtlGenRandom，Windows XP 起可用），
       在 Windows 10/11 上同样正常工作。
  3. 通用 C 运行库（UCRT）：
     - 应用目录自带微软官方可再分发的 UCRT 10.0.19041.789：
       ucrtbase.dll + 15 个 api-ms-win-crt-*.dll 转发器；
     - 这些文件仅依赖 Windows 8 起就存在的 api-ms-win-core-* API 集，
       可覆盖 MusicHub.exe 和 musichub_prng.dll 的全部 CRT 导入；
     - 无需预装 VC++ 运行库，也无需 KB2999226。
  4. WebView2：
     - WebView2Loader.dll 仅依赖 KERNEL32.dll 的 Windows 7+ 既有函数；
     - 随包附带微软官方离线安装程序；缺少运行时会静默安装。
       在 Windows 8.1 上，微软策略是安装最后受支持的 109 版；在 Windows 10/11 上安装当前最新版。
     - Windows 8.1 的 WebView2 109 基于 Chromium 109：
       前端已避免使用 Chromium 109 不支持的特性（例如播放页主题背景不再强依赖 color-mix，
       已提供 rgba 分层回退），逐字歌词、音质、扫码登录等功能均使用 Chromium 109 支持的 API。
  5. 系统媒体控制（SMTC）：
     - Windows 10/11 上正常注册与更新；
     - Windows 8.1 上若 GetForWindow 不可用，初始化失败会被安全忽略，不影响音乐播放。
  6. 窗口与下载相关 Windows API：
     - 仅使用 Windows 8.1 已存在的 Shell/COM/User32 API
       （如 SHChangeNotify、SetCurrentProcessExplicitAppUserModelID、ShutdownBlockReasonCreate、
       SetThreadExecutionState、TaskDialogIndirect 等）。
     - 安装程序为 Unicode NSIS，兼容 Windows 8.1 的 32 位 WOW64 运行环境。

三、验证情况
  * 已完成静态兼容性审计：PE 导入表、延迟导入、清单、UCRT 导出匹配、
    WebView2Loader/兼容组件依赖、NSIS 安装包系统版本检测逻辑。
  * 已在当前 Windows 11（10.0.26200）上实际运行验证：
    - 独立运行版 MusicHub.exe 正常启动并加载目录内的 ucrtbase.dll、musichub_prng.dll、
      WebView2Loader.dll；
    - 独立安装包可静默安装、启动安装后的程序，并可正常卸载；
    - 登录/页面加载、歌曲播放、SMTC 系统媒体卡片均正常工作。
  * 说明：当前环境没有 Windows 8.1 实机或虚拟机，未在真实 Windows 8.1 系统上执行运行时测试；
    Windows 8.1 兼容性结论基于上述导入/依赖审计与微软官方平台支持策略。
'@
Set-Content -LiteralPath (Join-Path $stage "兼容性说明.txt") -Value $compat -Encoding UTF8

# 2b. Lite stage for the app-only installer (exclude the bundled WebView2 Runtime installer).
if (Test-Path $stageLite) { Remove-Item -Recurse -Force $stageLite }
New-Item -ItemType Directory -Force -Path $stageLite | Out-Null
Get-ChildItem -LiteralPath $stage -File | Where-Object { $_.Name -ne "MicrosoftEdgeWebView2RuntimeInstallerX64.exe" } | ForEach-Object {
    Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $stageLite $_.Name) -Force
}

# 3. Portable folder on Desktop
if (Test-Path $portableOut) { Remove-Item -Recurse -Force $portableOut }
Copy-Item -Recurse -Force $stage $portableOut

# 4. NSIS installers on Desktop: full (bundled WebView2 Runtime) and Lite (app only)
$tpl = Get-Content -Raw -Encoding UTF8 (Join-Path $pkg "setup.nsi.in")
function Build-Installer($nsiPath, $stagePath, $outFile, $includeRuntime) {
    $nsi = $tpl.Replace("{{STAGE}}", $stagePath).Replace("{{OUTFILE}}", $outFile).Replace("{{VERSION_DISPLAY}}", $versionDisplay).Replace("{{VERSION_PLAIN}}", $versionPlain).Replace("{{VERSION4}}", $version4).Replace("{{ICON}}", $icon)
    [IO.File]::WriteAllText($nsiPath, $nsi, (New-Object System.Text.UTF8Encoding($true)))
    if (Test-Path $outFile) { Remove-Item -Force $outFile }
    Push-Location $pkg
    try {
        & $nsis /V2 "/DINCLUDE_RUNTIME=$includeRuntime" $nsiPath
        if ($LASTEXITCODE -ne 0) { throw "makensis failed ($nsiPath): $LASTEXITCODE" }
    } finally { Pop-Location }
}
$fullNsiPath = Join-Path $pkg "setup.generated.nsi"
$liteNsiPath = Join-Path $pkg "setup-lite.generated.nsi"
Build-Installer $fullNsiPath $stage $installerOut 1
Build-Installer $liteNsiPath $stageLite $installerLiteOut 0

# Remove stale installers from earlier iterations so only the current version remains.
Get-ChildItem -LiteralPath $desktop -Filter "MusicHub-Setup-*.exe" -File | Where-Object { $_.FullName -ne $installerOut -and $_.FullName -ne $installerLiteOut } | Remove-Item -Force -ErrorAction SilentlyContinue

function Get-DirSize($dir) {
    (Get-ChildItem -LiteralPath $dir -Recurse -File | Measure-Object -Property Length -Sum).Sum
}
function Get-Sha256($path) {
    (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
}
$portableSize = Get-DirSize $portableOut
$installerSize = (Get-Item $installerOut).Length
$installerLiteSize = (Get-Item $installerLiteOut).Length
Write-Host ("Version:   {0}  (Cargo {1}, file version {2})" -f $versionDisplay, ($versionDisplay -replace '^v',''), $version4)
Write-Host ("Portable:  {0}  ({1:N2} MB, {2} bytes)" -f $portableOut, ($portableSize / 1MB), $portableSize)
Write-Host ("Installer (with Runtime): {0}  ({1:N2} MB, {2} bytes)" -f $installerOut, ($installerSize / 1MB), $installerSize)
Write-Host ("Installer (Lite):         {0}  ({1:N2} MB, {2} bytes)" -f $installerLiteOut, ($installerLiteSize / 1MB), $installerLiteSize)
Write-Host ("SHA256 portable exe: {0}" -f (Get-Sha256 (Join-Path $portableOut 'MusicHub.exe')))
Write-Host ("SHA256 installer (with Runtime): {0}" -f (Get-Sha256 $installerOut))
Write-Host ("SHA256 installer (Lite):         {0}" -f (Get-Sha256 $installerLiteOut))
