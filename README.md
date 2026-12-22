# ShrinkWin

Local batch photo and video compression for Windows 11 x64. Drop files or folders, choose a destination and preset, then compare compressed photos against their originals.

[Download the dashboard installer](../../releases/latest). Close running jobs first. Setup installs per user and may restart Explorer to refresh the context menu. Windows policy can restrict sparse package registration. The installer is unsigned.

**Keep copy mode enabled for important files.** Replace mode can permanently overwrite originals. Folder watching sends notifications while the app is open. Savings history starts with this dashboard build.

## Screenshots

| Choose files | Track compression | Review savings |
| :---: | :---: | :---: |
| [![Dark dashboard with a drop zone for photos or folders](docs/screenshots/dash-idle.png)](docs/screenshots/dash-idle.png) | [![Live queue compressing the third of five files](docs/screenshots/dash-running.png)](docs/screenshots/dash-running.png) | [![Light dashboard showing 45.4 KB saved and one unchanged file](docs/screenshots/dash-done.png)](docs/screenshots/dash-done.png) |

Select a screenshot to view it at full size.

## Build

Use Windows 11, WebView2, Visual Studio C++ Build Tools with Windows SDK, Rust stable MSVC, and Tauri CLI 2. Install FFmpeg separately for video and additional format support. JPEG and PNG tools and their licenses live in `src-tauri/tools`.

```powershell
cargo install tauri-cli --version "^2" --locked
cargo tauri build --no-bundle
```

The app is `src-tauri/target/release/shrinkwin.exe`. `ui/` contains the plain HTML, CSS and JavaScript. To build the Explorer extension, run this from `native` in an x64 developer command prompt:

```cmd
cl /nologo /EHsc /O2 /DUNICODE /D_UNICODE /LD ShrinkWin.Shell.cpp /link /DEF:ShrinkWin.Shell.def /OUT:ShrinkWin.Shell.dll ole32.lib oleaut32.lib shell32.lib advapi32.lib uuid.lib shlwapi.lib
```

From the repository root in Windows PowerShell, use a fresh output directory for each build:

```powershell
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$out = New-Item -ItemType Directory -Path (Join-Path $pwd ('dist\' + [guid]::NewGuid())) -Force
$stage = New-Item -ItemType Directory -Path "$out\stage"
New-Item -ItemType Directory -Path "$stage\shell"
Copy-Item src-tauri\tools $stage -Recurse
Copy-Item native\Assets,native\AppxManifest.xml,native\ShrinkWin.Shell.dll "$stage\shell" -Recurse
Copy-Item src-tauri\target\release\shrinkwin.exe $stage
Copy-Item "$stage\shrinkwin.exe" "$stage\shell\ShrinkWin.exe"
Copy-Item README.md "$stage\README.txt"
[IO.Compression.ZipFile]::CreateFromDirectory($stage.FullName,"$out\payload.zip")
& "$env:windir\Microsoft.NET\Framework64\v4.0.30319\csc.exe" /nologo /target:winexe "/out:$out\ShrinkWin-Dashboard-Setup.exe" /win32icon:src-tauri\icons\icon.ico /r:System.IO.Compression.dll /r:System.IO.Compression.FileSystem.dll "/resource:$out\payload.zip,payload.zip" Setup2.cs
if ($LASTEXITCODE) { throw 'Installer build failed' }
$out.FullName
```

The default Tauri NSIS bundle does not include this custom Explorer setup. Check both embedded executables against the release build before distributing an update.