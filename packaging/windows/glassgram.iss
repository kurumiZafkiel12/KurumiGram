; Windows installer (Inno Setup 6), built by .github/workflows/release.yml:
;   cargo build --release, ffmpeg into dist\ffmpeg, then ISCC with GLASSGRAM_VERSION set.
; Paths are relative to this file.

#define AppVersion GetEnv("GLASSGRAM_VERSION")
; Windows version fields take numbers only: "0.6.0-alpha" goes in as 0.6.0.
#define NumVersion Copy(AppVersion, 1, Pos("-", AppVersion + "-") - 1)
#if AppVersion == ""
  #define AppVersion "0.0.0"
#endif

[Setup]
; Keep this id: Windows matches upgrades and the uninstaller by it.
AppId={{A767D82D-4A6D-4CC6-A253-4D09C2A20F67}
AppName=KurumiGram
AppVersion={#AppVersion}
AppPublisher=petro-pixel
; Code signing (SignPath) checks these against the release version.
VersionInfoVersion={#NumVersion}
VersionInfoProductName=KurumiGram
VersionInfoProductVersion={#AppVersion}
VersionInfoProductTextVersion={#AppVersion}
AppPublisherURL=https://github.com/petro-pixel/glassgram
AppSupportURL=https://github.com/petro-pixel/glassgram/issues
DefaultDirName={autopf}\KurumiGram
DefaultGroupName=KurumiGram
DisableProgramGroupPage=yes
LicenseFile=..\..\LICENSE
OutputDir=..\..\dist
OutputBaseFilename=KurumiGram-{#AppVersion}-setup
SetupIconFile=..\icons\glassgram.ico
UninstallDisplayIcon={app}\glassgram.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Per-user install without admin rights is offered too.
PrivilegesRequiredOverridesAllowed=dialog
; Glassgram must not be running while files are replaced.
CloseApplications=yes

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "uk"; MessagesFile: "compiler:Languages\Ukrainian.isl"
Name: "zh"; MessagesFile: "ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\..\target\release\glassgram.exe"; DestDir: "{app}"; Flags: ignoreversion
; ffmpeg next to the exe is where platform::tool looks first.
Source: "..\..\dist\ffmpeg\ffmpeg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\ffmpeg\ffplay.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\dist\ffmpeg\LICENSE.txt"; DestDir: "{app}"; DestName: "FFMPEG-LICENSE.txt"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\assets\CLDR-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\assets\ayu-emoji\SOURCE.md"; DestDir: "{app}"; DestName: "AYUGRAM-EMOJI-SOURCE.md"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\KurumiGram"; Filename: "{app}\glassgram.exe"; AppUserModelID: "KurumiGram.Desktop"
Name: "{autodesktop}\KurumiGram"; Filename: "{app}\glassgram.exe"; AppUserModelID: "KurumiGram.Desktop"; Tasks: desktopicon

[Run]
Filename: "{app}\glassgram.exe"; Description: "{cm:LaunchProgram,KurumiGram}"; Flags: nowait postinstall skipifsilent

; The session and settings in %APPDATA%\glassgram-dev stay after uninstalling.
