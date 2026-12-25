# Builds everything people need into dist\: the installer, and a zip for those who don't want one.
#   powershell -ExecutionPolicy Bypass -File build.ps1
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
# Your own folder names stay out of the programs.
$flags = "target.x86_64-pc-windows-msvc.rustflags=['--remap-path-prefix=$env:USERPROFILE=~']"
foreach ($part in '.', 'voice', 'setup') {
    Push-Location $part
    cargo build --release --config $flags
    if ($LASTEXITCODE) { throw "$part could not be built" }
    Pop-Location
}
New-Item -ItemType Directory -Force dist | Out-Null
$files = 'target\release\notch.exe', 'voice\target\release\notch-voice.exe'
Copy-Item $files[0] dist\Notch.exe
Copy-Item $files[1] dist\notch-voice.exe
Copy-Item setup\target\release\notch-setup.exe dist\Notch-Setup.exe
Compress-Archive -Force dist\Notch.exe, dist\notch-voice.exe, README.md, LICENSE dist\Notch-portable.zip
Get-FileHash dist\Notch-Setup.exe, dist\Notch-portable.zip | ForEach-Object { "$($_.Hash.ToLower())  $(Split-Path -Leaf $_.Path)" } | Set-Content -Encoding ascii dist\SHA256.txt
Get-ChildItem dist | Format-Table Name, Length -AutoSize
