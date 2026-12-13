param(
    [string]$LarpDir = "C:\Larp-Oficial",
    [string]$RelayHost = "72.60.255.96",
    [int]$UdpPort = 7777,
    [int]$HttpPort = 7778,
    [string]$PlayerName = "",
    [string]$RoomCode = "",
    [string]$RoomTitle = "",
    [ValidateSet("jason","lucia")]
    [string]$HostProtag = "jason",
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

Write-Host "=================================================" -ForegroundColor Cyan
Write-Host "  GTA VI CO-OP - HOST MY WORLD (HOST SAVE)" -ForegroundColor Cyan
Write-Host "=================================================" -ForegroundColor Cyan

if (-not $PlayerName) { $PlayerName = Read-Host "Your Co-op name (e.g. Paulo)" }
if (-not $PlayerName) { $PlayerName = "Host" }
if (-not $RoomCode)   { $RoomCode   = Read-Host "Room code (e.g. vice6)" }
if (-not $RoomCode)   { $RoomCode   = "vice6" }
if (-not $RoomTitle)  { $RoomTitle  = Read-Host "Public room name (empty = private)" }

$RoomKey = Get-RoomKeyHex $RoomCode
$SavesDir = Join-Path $LarpDir "data\7952987A\saves"
if (-not (Test-Path -LiteralPath $SavesDir)) {
    throw "Host save folder not found at $SavesDir"
}

$ZipPath = Join-Path $env:TEMP "gta6_host_save_$RoomKey.zip"
if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }

Write-Host "[1/3] Compressing your save ($SavesDir)..." -ForegroundColor Yellow
Compress-Archive -Path $SavesDir -DestinationPath $ZipPath -CompressionLevel Optimal -Force
$SizeKB = [math]::Round((Get-Item -LiteralPath $ZipPath).Length / 1KB, 1)
Write-Host "      Package ready: $SizeKB KB (room_key=$RoomKey)" -ForegroundColor Green

$UploadUrl = "http://${RelayHost}:${HttpPort}/save/${RoomKey}"
Write-Host "[2/3] Uploading Host Save to the VPS ($UploadUrl)..." -ForegroundColor Yellow
$Bytes = [System.IO.File]::ReadAllBytes($ZipPath)
$Resp = Invoke-RestMethod -Uri $UploadUrl -Method Post -Body $Bytes -ContentType "application/zip" -Headers @{
    "X-Host-Protag" = $HostProtag
    "X-Host-Name"   = $PlayerName
}
Remove-Item -LiteralPath $ZipPath -Force -ErrorAction SilentlyContinue
Write-Host "      Save published to the VPS! sha256=$($Resp.sha256.Substring(0,16))..." -ForegroundColor Green

$StuffDir = Join-Path $LarpDir "bin\coopStuff"
New-Item -ItemType Directory -Force -Path $StuffDir | Out-Null
$JoinJson = @{
    role             = "host"
    relay            = "${RelayHost}:${UdpPort}"
    room             = $RoomCode
    room_key         = $RoomKey
    name             = $PlayerName
    public_room_name = $RoomTitle
    target_protag    = $HostProtag
} | ConvertTo-Json -Depth 3
Set-Content -LiteralPath (Join-Path $StuffDir "coop_join.json") -Value $JoinJson -Encoding UTF8

Write-Host "[3/3] All set! Give the code '$RoomCode' to your friend." -ForegroundColor Cyan
if (-not $NoLaunch) {
    $Launcher = Join-Path $LarpDir "bin\launch.ps1"
    if ($SeriesX) {
        & powershell -NoProfile -ExecutionPolicy Bypass -File $Launcher
    } else {
        & powershell -NoProfile -ExecutionPolicy Bypass -File $Launcher -SeriesS
    }
}
