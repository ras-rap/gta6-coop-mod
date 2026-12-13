param(
    [string]$LarpDir = "C:\Larp-Oficial",
    [switch]$SkipBuild,
    [switch]$Bin
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path "$PSScriptRoot\..").Path
$BinDir = Join-Path $LarpDir "bin"
if (-not (Test-Path -LiteralPath (Join-Path $BinDir "larp.exe"))) {
    throw "larp.exe not found in $BinDir. Pass -LarpDir with the LarpCity folder."
}

if (-not $SkipBuild) {
    Push-Location $Root
    try {
        Write-Host "[1/3] Building dxgi.dll + coop_core.dll (release)..." -ForegroundColor Cyan
        & cargo build --release --workspace
        if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }
    } finally {
        Pop-Location
    }
}

$DxgiSrc = Join-Path $Root "target\release\dxgi.dll"
$CoreSrc = Join-Path $Root "target\release\coop_core.dll"
if (-not (Test-Path $DxgiSrc) -or -not (Test-Path $CoreSrc)) {
    throw "DLLs not found in target\release\. Run Build-Coop.cmd first."
}

# mods\ is the primary install path: LarpCity loads every .dll there. bin\dxgi.dll still works
# as a process-wide DXGI proxy, but it has to hijack the real dxgi.dll to do it.
$InstallDir = if ($Bin) { $BinDir } else { Join-Path $LarpDir "mods" }
$DxgiDst = Join-Path $InstallDir "dxgi.dll"
$StuffDir = Join-Path $InstallDir "coopStuff"
New-Item -ItemType Directory -Force -Path $StuffDir | Out-Null

if (-not $Bin) {
    $Host_ = $env:LARP_NO_MODS
    if ($Host_ -and $Host_.Trim() -eq "1") {
        Write-Host "[Warn] LARP_NO_MODS=1 is set: LarpCity will not load anything from mods\." -ForegroundColor Yellow
    }
}

# A foreign dxgi.dll in the same folder would be shadowed: LarpCity loads one file per name.
if (Test-Path -LiteralPath $DxgiDst) {
    $raw = [System.IO.File]::ReadAllBytes($DxgiDst)
    $txt = [System.Text.Encoding]::ASCII.GetString($raw)
    if ($txt.IndexOf("GTA6CoopDXGIProxyV1") -lt 0) {
        $bak = Join-Path $InstallDir "dxgi.dll.bak"
        if (-not (Test-Path -LiteralPath $bak)) {
            Copy-Item -LiteralPath $DxgiDst -Destination $bak -Force
            Write-Host "[Chain] Previous dxgi.dll saved as dxgi.dll.bak." -ForegroundColor Yellow
        }
    }
}

Write-Host "[2/3] Installing dxgi.dll and coopStuff\coop_core.dll into $InstallDir..." -ForegroundColor Cyan
Copy-Item -LiteralPath $DxgiSrc -Destination $DxgiDst -Force
Copy-Item -LiteralPath $CoreSrc -Destination (Join-Path $StuffDir "coop_core.dll") -Force

# Copies the local Menyoo rvas.json when available (optional; the 1.0.2.1 defaults are already embedded in coop_core.dll)
$MenyooRvas = "C:\games\Menyoo-DX12\Menyoo-DX12-v3.1.0-Windows-x64\menyooStuff\rvas.json"
if ((Test-Path -LiteralPath $MenyooRvas) -and (-not (Test-Path -LiteralPath (Join-Path $StuffDir "rvas.json")))) {
    Copy-Item -LiteralPath $MenyooRvas -Destination (Join-Path $StuffDir "rvas.json") -Force
}

$Uninst = Join-Path $LarpDir "Desinstalar-Coop.cmd"
@"
@echo off
title Uninstall GTA VI Co-op Mod
echo Removing GTA VI Co-op Mod from mods\ and bin\...
for %%D in ("%~dp0mods" "%~dp0bin") do (
    if exist "%%~D\dxgi.dll" del /f /q "%%~D\dxgi.dll"
    if exist "%%~D\dxgi.dll.bak" (
        ren "%%~D\dxgi.dll.bak" "dxgi.dll"
        echo Previous dxgi.dll restored in %%~D.
    )
    if exist "%%~D\coopStuff" rmdir /s /q "%%~D\coopStuff"
)
echo Done! Your saves were not touched.
pause
"@ | Set-Content -LiteralPath $Uninst -Encoding ASCII

Write-Host "[3/3] Installed successfully!" -ForegroundColor Green
Write-Host "  Mode   : $(if ($Bin) { 'bin\dxgi.dll proxy (legacy)' } else { 'mods\ loader (primary)' })"
Write-Host "  Proxy  : $DxgiDst"
Write-Host "  Core   : $StuffDir\coop_core.dll (F6 = live hot-reload)"
Write-Host "  Config : $StuffDir\coop.ini (created on first boot)"
Write-Host "  Log    : $StuffDir\coop_proxy.log (should show game_base detectado and hook main_tick instalado)"
Write-Host "  Shortcuts: F6 Hot-Reload | F7 Revive / Accept Swap | F8 On/Off | F9 Request Jason<->Lucia Swap"
