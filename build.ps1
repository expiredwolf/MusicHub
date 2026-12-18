$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$drive = "X:"
if (-not (Test-Path "$drive\")) {
    subst $drive $root
}
$env:Path = "$env:USERPROFILE\.cargo\bin;C:\MinGW64\bin;$env:Path"
Push-Location "$drive\"
try {
    cargo build --release
} finally {
    Pop-Location
}
Write-Host "Built: $root\target\release\musichub.exe"
