<#
.SYNOPSIS
  Builds a Windows release of Phorge: a portable .zip and, when Inno Setup
  is installed, a setup.exe.

.EXAMPLE
  ./scripts/build-windows.ps1
  ./scripts/build-windows.ps1 -Target aarch64-pc-windows-msvc
  ./scripts/build-windows.ps1 -NoInstaller -OutDir C:\releases

  Code signing (optional): set PHORGE_SIGN_PFX to a .pfx certificate and
  PHORGE_SIGN_PASSWORD to its password; phorge.exe and the setup.exe are
  then signed with signtool (Windows SDK) and time-stamped.
#>
[CmdletBinding()]
param(
    # Rust target triple; defaults to this machine's.
    [string]$Target = "",
    # Where the .zip / setup.exe go.
    [string]$OutDir = "",
    # Skip the Inno Setup installer even when ISCC.exe is available.
    [switch]$NoInstaller
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
if (-not $OutDir) { $OutDir = Join-Path $Root "dist" }
# Absolute: Inno Setup resolves OutputDir relative to the .iss file.
if (-not [IO.Path]::IsPathRooted($OutDir)) { $OutDir = Join-Path (Get-Location) $OutDir }
$OutDir = [IO.Path]::GetFullPath($OutDir)

function Fail([string]$msg) { Write-Host "error: $msg" -ForegroundColor Red; exit 1 }

# Signs a file when a certificate is configured; otherwise does nothing.
function Sign-Binary([string]$file) {
    if (-not $env:PHORGE_SIGN_PFX) { return }
    $signtool = (Get-Command signtool.exe -ErrorAction SilentlyContinue).Source
    if (-not $signtool) {
        $signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending | Select-Object -First 1 -ExpandProperty FullName
    }
    if (-not $signtool) { Fail "PHORGE_SIGN_PFX is set but signtool.exe was not found (Windows SDK)" }
    & $signtool sign /f $env:PHORGE_SIGN_PFX /p $env:PHORGE_SIGN_PASSWORD /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 /d Phorge $file
    if ($LASTEXITCODE -ne 0) { Fail "signing $file failed" }
    Write-Host "Signed:    $file" -ForegroundColor Green
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Fail "cargo not found. Install Rust from https://rustup.rs (with the MSVC build tools)."
}

# Version from the workspace manifest.
$manifest = Get-Content (Join-Path $Root "Cargo.toml") -Raw
if ($manifest -notmatch '(?m)^version\s*=\s*"([^"]+)"') { Fail "no version in Cargo.toml" }
$Version = $Matches[1]

$arch = if ($Target) { ($Target -split "-")[0] } else { $env:PROCESSOR_ARCHITECTURE.ToLower() }
$arch = switch ($arch) { "amd64" { "x64" } "x86_64" { "x64" } "arm64" { "arm64" } "aarch64" { "arm64" } default { $arch } }
$Name = "phorge-$Version-windows-$arch"

Write-Host "Building Phorge $Version ($arch)..." -ForegroundColor Cyan
$cargoArgs = @("build", "--release", "--locked", "-p", "phorge")
if ($Target) { $cargoArgs += @("--target", $Target) }
Push-Location $Root
try { & cargo @cargoArgs; if ($LASTEXITCODE -ne 0) { Fail "cargo build failed" } }
finally { Pop-Location }

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root "target" }
$exe = if ($Target) { Join-Path $targetDir "$Target/release/phorge.exe" } else { Join-Path $targetDir "release/phorge.exe" }
if (-not (Test-Path $exe)) { Fail "built binary not found at $exe" }

# Stage: the binary embeds its plugins, themes and assets; docs ride along.
$stage = Join-Path $OutDir $Name
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item $exe $stage
Sign-Binary (Join-Path $stage "phorge.exe")
Copy-Item (Join-Path $Root "README.md") $stage
foreach ($f in "LICENSE", "LICENSE.md", "CHANGELOG.md") {
    $p = Join-Path $Root $f
    if (Test-Path $p) { Copy-Item $p $stage }
}
Copy-Item -Recurse (Join-Path $Root "plugins") (Join-Path $stage "plugins")
Copy-Item (Join-Path $Root "packaging/phorge.svg") $stage

$zip = Join-Path $OutDir "$Name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $stage "*") -DestinationPath $zip
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
"$hash  $Name.zip" | Set-Content -Encoding ascii "$zip.sha256"
Write-Host "Portable:  $zip" -ForegroundColor Green

# Optional installer (Inno Setup 6).
# Path to ISCC.exe: on PATH, or in Inno Setup's usual install folders.
$iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (-not $iscc) {
    foreach ($p in "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") {
        if (Test-Path $p) { $iscc = $p; break }
    }
}
if ($NoInstaller) {
    Write-Host "Installer: skipped (-NoInstaller)"
} elseif (-not $iscc) {
    Write-Host "Installer: skipped (Inno Setup not found; winget install JRSoftware.InnoSetup)" -ForegroundColor Yellow
} else {
    $iss = Join-Path $OutDir "$Name.iss"
    $archAllowed = if ($arch -eq "arm64") { "arm64" } else { "x64compatible" }
    @"
[Setup]
AppId={{6F1B7C3E-5A2D-4E8B-9C41-2D7A0F3B8E15}
AppName=Phorge
AppVersion=$Version
AppPublisher=Phorge
DefaultDirName={autopf}\Phorge
DefaultGroupName=Phorge
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=$archAllowed
ArchitecturesInstallIn64BitMode=$archAllowed
OutputDir=$OutDir
OutputBaseFilename=$Name-setup
Compression=lzma2
SolidCompression=yes
ChangesEnvironment=yes
UninstallDisplayIcon={app}\phorge.exe
SetupIconFile=$(Join-Path $Root "packaging\windows\phorge.ico")
WizardStyle=modern

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "addtopath"; Description: "Add phorge to PATH (open projects with: phorge <folder>)"; Flags: unchecked

[Files]
Source: "$stage\*"; DestDir: "{app}"; Flags: recursesubdirs ignoreversion

[Icons]
Name: "{group}\Phorge"; Filename: "{app}\phorge.exe"
Name: "{autodesktop}\Phorge"; Filename: "{app}\phorge.exe"; Tasks: desktopicon

[Registry]
; Per-user installs change the user PATH, all-users installs the system PATH.
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: (not IsAdminInstallMode) and NeedsAddPath(ExpandConstant('{app}'))
Root: HKLM; Subkey: "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: IsAdminInstallMode and NeedsAddPath(ExpandConstant('{app}'))

[Run]
Filename: "{app}\phorge.exe"; Description: "Launch Phorge"; Flags: nowait postinstall skipifsilent
; Phorge updates itself with /SILENT /relaunch=1 (crates/phorge-app/src/updates.rs).
Filename: "{app}\phorge.exe"; Flags: nowait runasoriginaluser; Check: Relaunch

[Code]
function Relaunch: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:relaunch|0}') = '1');
end;

function NeedsAddPath(Dir: string): Boolean;
var Paths: string;
    Ok: Boolean;
begin
  if IsAdminInstallMode then
    Ok := RegQueryStringValue(HKEY_LOCAL_MACHINE, 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment', 'Path', Paths)
  else
    Ok := RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Paths);
  if not Ok then Paths := '';
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';') = 0;
end;
"@ | Set-Content -Encoding utf8 $iss
    & $iscc /Q $iss
    if ($LASTEXITCODE -ne 0) { Fail "Inno Setup failed" }
    Remove-Item $iss
    Sign-Binary (Join-Path $OutDir "$Name-setup.exe")
    Write-Host "Installer: $(Join-Path $OutDir "$Name-setup.exe")" -ForegroundColor Green
}
