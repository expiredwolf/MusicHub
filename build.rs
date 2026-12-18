use std::fmt::Write as _;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    // Windows version resource (shown in Explorer / file properties and used
    // by installers). Version format: Cargo semver x.y.z -> display v x.y.zz.
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let nums: Vec<u32> = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    let maj = nums.first().copied().unwrap_or(0);
    let min = nums.get(1).copied().unwrap_or(0);
    let pat = nums.get(2).copied().unwrap_or(0);
    let rev = nums.get(3).copied().unwrap_or(0);
    let display = format!("v{maj}.{min}.{pat:02}");
    let v4 = format!("{maj}.{min}.{pat}.{rev}");
    let vcsv = format!("{maj},{min},{pat},{rev}");

    let mut rc = String::new();
    writeln!(rc, "#include <winver.h>").unwrap();
    writeln!(rc, "1 VERSIONINFO").unwrap();
    writeln!(rc, "FILEVERSION {vcsv}").unwrap();
    writeln!(rc, "PRODUCTVERSION {vcsv}").unwrap();
    writeln!(rc, "FILEFLAGSMASK 0x3fL").unwrap();
    writeln!(rc, "FILEFLAGS 0x0L").unwrap();
    writeln!(rc, "FILEOS 0x40004L").unwrap();
    writeln!(rc, "FILETYPE 0x1L").unwrap();
    writeln!(rc, "FILESUBTYPE 0x0L").unwrap();
    writeln!(rc, "BEGIN").unwrap();
    writeln!(rc, "  BLOCK \"StringFileInfo\"").unwrap();
    writeln!(rc, "  BEGIN").unwrap();
    writeln!(rc, "    BLOCK \"080404b0\"").unwrap();
    writeln!(rc, "    BEGIN").unwrap();
    writeln!(rc, "      VALUE \"CompanyName\", \"MusicHub\"").unwrap();
    writeln!(rc, "      VALUE \"FileDescription\", \"MusicHub Music Player\"").unwrap();
    writeln!(rc, "      VALUE \"FileVersion\", \"{display}\"").unwrap();
    writeln!(rc, "      VALUE \"InternalName\", \"MusicHub\"").unwrap();
    writeln!(rc, "      VALUE \"LegalCopyright\", \"Copyright (C) 2026 MusicHub\"").unwrap();
    writeln!(rc, "      VALUE \"OriginalFilename\", \"MusicHub.exe\"").unwrap();
    writeln!(rc, "      VALUE \"ProductName\", \"MusicHub\"").unwrap();
    writeln!(rc, "      VALUE \"ProductVersion\", \"{display}\"").unwrap();
    writeln!(rc, "    END").unwrap();
    writeln!(rc, "  END").unwrap();
    writeln!(rc, "  BLOCK \"VarFileInfo\"").unwrap();
    writeln!(rc, "  BEGIN").unwrap();
    writeln!(rc, "    VALUE \"Translation\", 0x0804, 1200").unwrap();
    writeln!(rc, "  END").unwrap();
    writeln!(rc, "END").unwrap();

    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let rc_path = out_dir.join("musichub_version.rc");
    std::fs::write(&rc_path, rc).expect("write version.rc");
    embed_resource::compile(&rc_path, embed_resource::NONE)
        .manifest_optional()
        .expect("failed to embed Windows version resource");

    let _ = v4;

    // Custom manifest: declare Windows 8 / 8.1 / 10 / 11 compatibility, DPI
    // awareness, long paths and Common Controls v6 (required by TaskDialog).
    let manifest = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="1.0.0.0" processorArchitecture="*" name="MusicHub" type="win32"/>
  <description>MusicHub Music Player</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{e2011457-1546-43c5-a5fe-008deee3d3f0}"/>
      <supportedOS Id="{35138b9a-5d96-4fbd-8e2d-a2440225f93a}"/>
      <supportedOS Id="{4a2f28e3-53b9-4441-ba9c-d69d4a4a6e38}"/>
      <supportedOS Id="{1f676c76-80e1-4239-95bb-83d0f6d0da78}"/>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
  <asmv3:application xmlns:asmv3="urn:schemas-microsoft-com:asm.v3">
    <asmv3:windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2, PerMonitor, System</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </asmv3:windowsSettings>
  </asmv3:application>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v2">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>"#;
    let windows = tauri_build::WindowsAttributes::new().app_manifest(manifest);
    tauri_build::try_build(tauri_build::Attributes::new().windows_attributes(windows))
        .expect("failed to run tauri-build");
}
