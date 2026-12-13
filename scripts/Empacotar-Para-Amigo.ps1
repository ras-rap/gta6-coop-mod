param(
    [string]$OutZip = "D:\Games\gta6-coop-mod\GTA6-Coop-Mod-v1.0.0-Ready.zip"
)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path "$PSScriptRoot\..").Path
$Stage = Join-Path $env:TEMP "gta6_coop_release_stage"
if (Test-Path -LiteralPath $Stage) { Remove-Item -LiteralPath $Stage -Recurse -Force }
New-Item -ItemType Directory -Force -Path "$Stage\target\release", "$Stage\scripts" | Out-Null

Copy-Item "$Root\target\release\dxgi.dll" "$Stage\target\release\dxgi.dll" -Force
Copy-Item "$Root\target\release\coop_core.dll" "$Stage\target\release\coop_core.dll" -Force
Copy-Item "$Root\scripts\*.ps1" "$Stage\scripts\" -Force
Copy-Item "$Root\0-INSTALAR-NO-LARP.cmd" "$Stage\" -Force
Copy-Item "$Root\1-HOSPEDAR-MEU-MUNDO.cmd" "$Stage\" -Force
Copy-Item "$Root\2-ENTRAR-NO-MUNDO-DO-HOST.cmd" "$Stage\" -Force
Copy-Item "$Root\README.md" "$Stage\" -Force

# Patch the packaged 0-INSTALAR-NO-LARP.cmd to use -SkipBuild (your friend does not need Rust!)
@"
@echo off
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\Instalar-Coop.ps1" -SkipBuild
pause
"@ | Set-Content -LiteralPath "$Stage\0-INSTALAR-NO-LARP.cmd" -Encoding ASCII

if (Test-Path -LiteralPath $OutZip) { Remove-Item -LiteralPath $OutZip -Force }
Compress-Archive -Path "$Stage\*" -DestinationPath $OutZip -CompressionLevel Optimal -Force
Remove-Item -LiteralPath $Stage -Recurse -Force -ErrorAction SilentlyContinue
$kb = [math]::Round((Get-Item -LiteralPath $OutZip).Length / 1KB, 1)
Write-Host "PACKAGE READY TO SEND TO YOUR FRIEND: $OutZip ($kb KB)" -ForegroundColor Green
