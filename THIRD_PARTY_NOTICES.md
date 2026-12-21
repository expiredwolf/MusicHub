# Third-Party Notices / 第三方开源声明

MusicHub 使用或参考了以下开源项目与内容。完整依赖列表及版本见 `Cargo.lock`。

## Bundled / vendored assets

### Lucide Icons

- Project: https://github.com/lucide-icons/lucide
- License: ISC
- Usage: icon geometry data in `dist/vendor/icons.js`, rendered and animated with morphicons.

```text
ISC License

Copyright (c) 2026 Lucide Icons and Contributors

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

### Morphicons

- Project: https://github.com/guillermolg00/morphicons
- Website: https://www.morphicons.com/
- License: MIT
- Usage: vendored runtime in `dist/vendor/morphicons/` for stroke / fill icon morphing with spring physics.

```text
MIT License

Copyright (c) 2026 Guillermo

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

## Rust crates and tooling

| Project | License | Usage |
| --- | --- | --- |
| Tauri 2 (`tauri`, `tauri-build`, `tauri-runtime-wry`) | Apache-2.0 / MIT | Desktop application framework |
| wry / tao | MIT / Apache-2.0 | WebView2 windowing and runtime |
| webview2-com | MIT / Apache-2.0 | WebView2 COM bindings |
| Rust standard library | MIT / Apache-2.0 | Programming language and runtime |
| Tokio | MIT | Async runtime |
| reqwest | MIT / Apache-2.0 | HTTP client |
| serde / serde_json | MIT / Apache-2.0 | Serialization |
| Lofty | MIT / Apache-2.0 | Audio metadata and cover writing |
| image | MIT / Apache-2.0 | Cover decoding, resizing and JPEG conversion |
| windows / windows-sys | MIT / Apache-2.0 | Windows API, WinRT, SMTC bindings |
| qrcode | MIT / Apache-2.0 | QR code rendering |
| rand, regex, url, chrono, flate2, futures-util | MIT / Apache-2.0 | Common utilities |
| aes, md-5, base64, hex, num-bigint, num-traits | MIT / Apache-2.0 | Protocol encryption and encoding helpers |
| embed-resource | MIT | Embedding Windows version resources |

## Packaging / runtime components

- **NSIS 3.10** — zlib/libpng license — Windows installer generation.
- **FFmpeg 8.0** (`ffmpeg.exe`, Windows x64 static build by Gyan, https://www.gyan.dev/ffmpeg/builds/ ) — GPL v3 license (because the build enables GPL components; FFmpeg is a trademark of Fabrice Bellard, originator of the FFmpeg project). Bundled unmodified as a separate executable for probing, transcoding and verifying downloaded audio. Corresponding source code is available at https://ffmpeg.org/download.html and https://github.com/GyanD/codexffmpeg . The file is not committed to this repository; packaging downloads/caches it under `packaging/cache/ffmpeg.exe`.
- **Microsoft Edge WebView2 Runtime** — Microsoft proprietary redistributable, installed by the bundled offline installer when missing.
- **Microsoft Universal CRT (UCRT)** redistributable files — used for Windows 8.1 app-local deployment in packaged builds (not committed to this repository).
- **Microsoft Windows SDK** — Windows API metadata and headers via the `windows` crates.

## Protocol research references (no source code bundled)

The following community projects and public documentation were consulted only as protocol / API behavior references. No source code from them is included in or linked into MusicHub:

- NeteaseCloudMusicApi (Binaryify) — NetEase Cloud Music API protocol reference.
- QQMusicApi (luren-dc, jsososo, Rain120 and contributors) — QQ Music API protocol reference.
- simple-music, whatsqqmusic/Kanade documentation — QQ Music red-heart write channel behavior reference.

## Music content and trademarks

- 网易云音乐 and QQ 音乐 names, interfaces, covers, lyrics, audio and other content are trademarks or copyrighted works of their respective owners.
- MusicHub does not bundle or distribute any music, cover art or lyric content. All data is fetched at runtime from the corresponding platform using the user's own account and is intended for personal study only.

---

**仅供学习，严禁商业化或推广。**
