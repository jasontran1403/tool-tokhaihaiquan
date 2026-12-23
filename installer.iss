; ╔════════════════════════════════════════════════════════════════╗
; ║  Inno Setup Script cho Tool nhập Tờ khai Hải quan              ║
; ║                                                                 ║
; ║  Cách dùng:                                                     ║
; ║   1. Cài Inno Setup 6+: https://jrsoftware.org/isdl.php         ║
; ║   2. Build Rust release: cargo build --release                  ║
; ║   3. Mở file .iss này bằng Inno Setup Compiler                  ║
; ║   4. Nhấn F9 (Compile) → tạo ra installer .exe                  ║
; ║                                                                 ║
; ║  Installer sẽ:                                                  ║
; ║   - Cài tokhai_tool.exe vào C:\Program Files\TokhaiTool\        ║
; ║   - Tạo shortcut Desktop + Start Menu                           ║
; ║   - Tạo uninstaller                                             ║
; ║   - Không yêu cầu .NET / Visual C++ Redist (Rust self-contained)║
; ╚════════════════════════════════════════════════════════════════╝

#define MyAppName "Tool nhập Tờ khai Hải quan"
#define MyAppVersion "1.2.0"
#define MyAppPublisher "DDC Reconcile"
#define MyAppExeName "tokhai_tool.exe"

[Setup]
AppId={{B7A12345-6789-ABCD-EF01-234567890ABC}}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={autopf}\TokhaiTool
DefaultGroupName=Tokhai Tool
AllowNoIcons=yes
OutputBaseFilename=TokhaiTool-Setup-{#MyAppVersion}
OutputDir=.\installer_output
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=admin
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes

; Metadata
VersionInfoVersion={#MyAppVersion}
VersionInfoCompany={#MyAppPublisher}
VersionInfoDescription=Tool tự động hóa nhập Tờ khai Hải quan ECUS5-VNACCS

[Languages]
Name: "vietnamese"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Tạo shortcut Desktop"; GroupDescription: "Tuỳ chọn:"; Flags: checkedonce
Name: "quicklaunchicon"; Description: "Tạo shortcut Quick Launch"; GroupDescription: "Tuỳ chọn:"; Flags: unchecked

[Files]
; Exe chính — build bằng: cargo build --release
Source: ".\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

; Font (nếu có — optional)
Source: ".\assets\font.ttf"; DestDir: "{app}\assets"; Flags: ignoreversion skipifsourcedoesntexist

; README
Source: ".\README.md"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon
Name: "{userappdata}\Microsoft\Internet Explorer\Quick Launch\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: quicklaunchicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "Chạy ngay sau khi cài"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Xóa data config nếu user muốn clean
Type: filesandordirs; Name: "{localappdata}\tokhai_tool"
