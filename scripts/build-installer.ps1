param([string]$Compiler = '')
$ErrorActionPreference = 'Stop'
if (-not $Compiler) { $Compiler = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Inno Setup 6/ISCC.exe' }
$root = Split-Path $PSScriptRoot -Parent
$manifest = Get-Content -LiteralPath (Join-Path $root 'Cargo.toml') -Raw
$version = [regex]::Match($manifest, '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"').Groups[1].Value
if (-not $version) { throw 'Cannot read stable version from Cargo.toml.' }
if (-not (Test-Path -LiteralPath $Compiler -PathType Leaf)) { throw 'Install Inno Setup 6 or pass -Compiler with the ISCC.exe path.' }
# Always package the bundled build so end users never need FFmpeg on PATH.
& (Join-Path $PSScriptRoot 'build-windows.ps1')
& $Compiler "/DAppVersion=$version" (Join-Path $root 'installer/pakat.iss')
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed ($LASTEXITCODE)." }
$installer = Join-Path $root "target/installer/pakat-v$version-windows-x64.exe"
if (-not (Test-Path -LiteralPath $installer -PathType Leaf)) { throw "Missing installer: $installer" }
(Get-FileHash -LiteralPath $installer -Algorithm SHA256).Hash.ToLowerInvariant() |
    Set-Content -LiteralPath "$installer.sha256" -Encoding ASCII
Write-Host "Release installer: $installer"
Write-Host "Checksum: $installer.sha256"
