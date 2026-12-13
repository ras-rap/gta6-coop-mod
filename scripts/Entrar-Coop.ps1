param(
    [string]$LarpDir = "C:\Larp-Oficial",
    [string]$RelayHost = "72.60.255.96",
    [int]$UdpPort = 7777,
    [int]$HttpPort = 7778,
    [string]$PlayerName = "",
    [string]$RoomCode = "",
    [switch]$SeriesX,
    [switch]$NoLaunch
)
$ErrorActionPreference = 'Stop'

function Get-RoomKeyHex([string]$Code) {
    $bytes = [System.Text.Encoding]::UTF8.GetBytes($Code.Trim().ToLowerInvariant())
    [uint64]$h = 14695981039346656037
    [uint64]$prime = 1099511628211
    foreach ($b in $bytes) {
        $h = $h -bxor [uint64]$b
        $h = [uint64](([System.Numerics.BigInteger]::Multiply($h, $prime)) % ([System.Numerics.BigInteger]::Pow(2, 64)))
    }
    return $h.ToString("x16")
}

Write-Host "=====================================================" -ForegroundColor Cyan
Write-Host "  GTA VI CO-OP - JOIN THE HOST'S WORLD (2nd PLAYER)" -ForegroundColor Cyan
Write-Host "=====================================================" -ForegroundColor Cyan

try {
    $Salas = Invoke-RestMethod -Uri "http://${RelayHost}:${HttpPort}/salas" -TimeoutSec 4
    if ($Salas -and $Salas.Count -gt 0) {
        Write-Host "`nPublic rooms online right now:" -ForegroundColor Green
        foreach ($s in $Salas) {
            $svTag = if ($s.tem_save) { "SAVE OK ($($s.save_kb) KB, Host=$($s.host_protag))" } else { "no save" }
            Write-Host "  - $($s.sala) | Host: $($s.host) | [$($s.online)/$($s.max)] | $svTag"
        }
        Write-Host ""
    }
} catch {}

if (-not $PlayerName) { $PlayerName = Read-Host "Your Co-op name (e.g. Friend)" }
if (-not $PlayerName) { $PlayerName = "Amigo" }
if (-not $RoomCode)   { $RoomCode   = Read-Host "Host's room code (e.g. vice6)" }
if (-not $RoomCode)   { $RoomCode   = "vice6" }

$RoomKey = Get-RoomKeyHex $RoomCode
$DownloadUrl = "http://${RelayHost}:${HttpPort}/save/${RoomKey}"
$ZipPath = Join-Path $env:TEMP "gta6_join_save_$RoomKey.zip"
if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }

Write-Host "[1/4] Downloading the Host Save ($DownloadUrl)..." -ForegroundColor Yellow
$WebResp = Invoke-WebRequest -Uri $DownloadUrl -OutFile $ZipPath -PassThru -UseBasicParsing
$HostProtag = "$($WebResp.Headers['X-Host-Protag'])".Trim().ToLowerInvariant()
if ($HostProtag -notin @("jason","lucia")) { $HostProtag = "jason" }
$MyProtag = if ($HostProtag -eq "jason") { "lucia" } else { "jason" }
Write-Host "      Save received! Host plays '$HostProtag' -> you will join as '$MyProtag'!" -ForegroundColor Green

# TOTAL isolation from the solo save: the Co-op session uses a separate LARP_DATA_DIR!
$CoopDataRoot = Join-Path $LarpDir "data_coop_session"
$CoopTitleDir = Join-Path $CoopDataRoot "7952987A"
if (Test-Path -LiteralPath $CoopTitleDir) {
    Remove-Item -LiteralPath $CoopTitleDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $CoopTitleDir | Out-Null

Write-Host "[2/4] Setting up an isolated session folder ($CoopDataRoot); your solo save will NOT be touched..." -ForegroundColor Yellow
Expand-Archive -Path $ZipPath -DestinationPath $CoopTitleDir -Force
Remove-Item -LiteralPath $ZipPath -Force -ErrorAction SilentlyContinue

# Keeps the friend PC graphics settings.ini (its own resolution/DLSS/VRAM)
$SoloSettings = Join-Path $LarpDir "data\7952987A\settings.ini"
if (Test-Path -LiteralPath $SoloSettings) {
    Copy-Item -LiteralPath $SoloSettings -Destination (Join-Path $CoopTitleDir "settings.ini") -Force
}
$SoloStorage = Join-Path $LarpDir "data\7952987A\storage"
$CoopStorage = Join-Path $CoopTitleDir "storage"
if (-not (Test-Path -LiteralPath $CoopStorage)) {
    New-Item -ItemType Directory -Force -Path $CoopStorage | Out-Null
}

$StuffDir = Join-Path $LarpDir "bin\coopStuff"
New-Item -ItemType Directory -Force -Path $StuffDir | Out-Null
$JoinJson = @{
    role             = "client"
    relay            = "${RelayHost}:${UdpPort}"
    room             = $RoomCode
    room_key         = $RoomKey
    name             = $PlayerName
    public_room_name = ""
    target_protag    = $MyProtag
} | ConvertTo-Json -Depth 3
Set-Content -LiteralPath (Join-Path $StuffDir "coop_join.json") -Value $JoinJson -Encoding UTF8

# Injects the isolated LARP_DATA_DIR through a temporary user.ps1 and restores it automatically when the game exits
$UserPs1 = Join-Path $LarpDir "user.ps1"
$UserPs1Bak = Join-Path $LarpDir "user.ps1.coop_bak"
$HadUserPs1 = Test-Path -LiteralPath $UserPs1
if ($HadUserPs1) {
    Copy-Item -LiteralPath $UserPs1 -Destination $UserPs1Bak -Force
}

$OverrideLine = "`$env:LARP_DATA_DIR = '$CoopDataRoot'"
if ($HadUserPs1) {
    Add-Content -LiteralPath $UserPs1 -Value "`r`n# [GTA6-COOP-TEMP]`r`n$OverrideLine"
} else {
    Set-Content -LiteralPath $UserPs1 -Value "# [GTA6-COOP-TEMP]`r`n$OverrideLine" -Encoding UTF8
}

Write-Host "[3/4] Starting LarpCity in the Host's world (as $MyProtag)..." -ForegroundColor Cyan
try {
    if (-not $NoLaunch) {
        $Launcher = Join-Path $LarpDir "bin\launch.ps1"
        if ($SeriesX) {
            & powershell -NoProfile -ExecutionPolicy Bypass -File $Launcher
        } else {
            & powershell -NoProfile -ExecutionPolicy Bypass -File $Launcher -SeriesS
        }
    }
} finally {
    Write-Host "[4/4] Restoring LarpCity's solo configuration..." -ForegroundColor Yellow
    if ($HadUserPs1 -and (Test-Path -LiteralPath $UserPs1Bak)) {
        Move-Item -LiteralPath $UserPs1Bak -Destination $UserPs1 -Force
    } elseif (-not $HadUserPs1 -and (Test-Path -LiteralPath $UserPs1)) {
        Remove-Item -LiteralPath $UserPs1 -Force
    }
    Write-Host "      Your solo save in C:\Larp-Oficial\data is still 100% intact!" -ForegroundColor Green
}
