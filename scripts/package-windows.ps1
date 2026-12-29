param(
    [string]$Version = "",
    [string]$OutDir = "dist",
    [string]$TargetDir = "target"
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path

if (-not $Version) {
    $match = Select-String -Path (Join-Path $Root "Cargo.toml") -Pattern '^version = "([^"]+)"' | Select-Object -First 1
    if (-not $match) { throw "No se pudo leer la versión desde Cargo.toml" }
    $Version = $match.Matches[0].Groups[1].Value
}
$Version = $Version -replace '^[vV]', ''

$Bin = Join-Path $Root (Join-Path $TargetDir "release\dbruster.exe")
if (-not (Test-Path $Bin)) {
    throw "No se encontró el binario: $Bin. Compila primero con: cargo build --release --locked"
}

$OutPath = Join-Path $Root $OutDir
New-Item -ItemType Directory -Force -Path $OutPath | Out-Null

$Stage = Join-Path $env:TEMP "dbruster-$Version-windows-x64"
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path $Stage | Out-Null
Copy-Item $Bin (Join-Path $Stage "dbruster.exe")
Copy-Item (Join-Path $Root "LICENSE") (Join-Path $Stage "LICENSE")
Copy-Item (Join-Path $Root "README.md") (Join-Path $Stage "README.md")

$Zip = Join-Path $OutPath "dbruster-$Version-windows-x64.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path (Join-Path $Stage "*") -DestinationPath $Zip
Write-Host "  -> $(Split-Path -Leaf $Zip)"

$IsccCandidates = @(
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
)
$Iscc = $IsccCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $Iscc) {
    $cmd = Get-Command iscc -ErrorAction SilentlyContinue
    if ($cmd) { $Iscc = $cmd.Source }
}

if ($Iscc) {
    $Iss = Join-Path $Root "packaging\windows\dbruster.iss"
    & $Iscc "/DAppVersion=$Version" "/DAppBinary=$Bin" "/O$OutPath" "/Fdbruster-$Version-windows-x64-setup" $Iss
    if ($LASTEXITCODE -ne 0) { throw "Inno Setup falló con código $LASTEXITCODE" }
    $Setup = Join-Path $OutPath "dbruster-$Version-windows-x64-setup.exe"
    if (Test-Path $Setup) { Write-Host "  -> $(Split-Path -Leaf $Setup)" }
} else {
    Write-Warning "Inno Setup (ISCC.exe) no está instalado; se generó solo el .zip portable."
}
