# Builds dist\Moorage-<version>-windows.zip, and a setup .exe if Inno Setup 6.3 or newer is there.
# Needs Rust and the Visual Studio C++ build tools with a Windows SDK. Runs in Windows PowerShell
# 5.1 and PowerShell 7:
#   powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)

$target = 'x86_64-pc-windows-msvc'
$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value

# Links the C runtime in, so the app does not need the Visual C++ redistributable. With --target
# the flag does not reach build scripts and proc macros.
# The remapping keeps the name of the user who builds out of the panic messages in the binary. That
# name may hold a space, so the flags are passed separated by 0x1f, which replaces RUSTFLAGS.
$oldFlags = $env:CARGO_ENCODED_RUSTFLAGS
$flags = if ($oldFlags) { $oldFlags -split [char]0x1f } else { -split $env:RUSTFLAGS }
$flags = @($flags) + '-C' + 'target-feature=+crt-static' + "--remap-path-prefix=$env:USERPROFILE=~"
$env:CARGO_ENCODED_RUSTFLAGS = @($flags | Where-Object { $_ }) -join [char]0x1f
try {
    cargo build --release --locked -p moorage --target $target
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed: $LASTEXITCODE" }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $oldFlags
}

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$exe = (Resolve-Path (Join-Path $targetDir "$target\release\moorage.exe")).Path
New-Item -ItemType Directory -Force dist | Out-Null
$zip = "dist\Moorage-$version-windows.zip"
Compress-Archive -Path $exe, LICENSE -DestinationPath $zip -Force
Write-Output $zip

$iscc = @(
    (Get-Command iscc -ErrorAction SilentlyContinue).Source
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if ($iscc) {
    & $iscc /Qp "/DVersion=$version" "/DExe=$exe" scripts\moorage.iss
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed: $LASTEXITCODE" }
    Write-Output "dist\Moorage-$version-windows-setup.exe"
} else {
    Write-Output 'Inno Setup was not found: no setup .exe was built.'
}
