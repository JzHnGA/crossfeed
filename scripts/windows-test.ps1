# Crossfeed milestone 2 — Windows hardware test.
#
# Usage (PowerShell, in the repo root or next to crossfeed.exe):
#   .\scripts\windows-test.ps1                      # checks + receive from the Mac
#   .\scripts\windows-test.ps1 -Sender 192.168.1.20:47800
#   .\scripts\windows-test.ps1 -Send                # also test sending from this PC
#
#   .\windows-test.ps1 -Sender IP:PORT -Output "Speakers"   # force an output device
#
# It writes everything to crossfeed-windows-test.txt — paste that file back.

param(
    [string]$Sender = "",
    [string]$Output = "",
    [switch]$Send,
    [int]$Seconds = 30
)

$ErrorActionPreference = "Continue"
$log = Join-Path (Get-Location) "crossfeed-windows-test.txt"
"Crossfeed Windows test  $(Get-Date -Format o)" | Out-File $log -Encoding utf8

function Step($title, [scriptblock]$body) {
    "`n===== $title =====" | Tee-Object -FilePath $log -Append
    & $body 2>&1 | ForEach-Object { "$_" } | Tee-Object -FilePath $log -Append
}

$exe = $null
$candidates = @(
    (Join-Path (Get-Location) "crossfeed.exe"),
    (Join-Path $PSScriptRoot "crossfeed.exe"),
    (Join-Path $PSScriptRoot "..\target\release\crossfeed.exe"),
    (Join-Path $HOME "Downloads\crossfeed-windows\crossfeed.exe"),
    (Join-Path $HOME "Downloads\crossfeed-windows\crossfeed-windows\crossfeed.exe"),
    (Join-Path $HOME "Desktop\crossfeed-windows\crossfeed.exe")
)
foreach ($c in $candidates) { if (Test-Path $c) { $exe = (Resolve-Path $c).Path; break } }
if (-not $exe -and (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Push-Location (Join-Path $PSScriptRoot "..")
    Step "build" { cargo build --release -p crossfeed-cli }
    Pop-Location
    $exe = (Resolve-Path (Join-Path $PSScriptRoot "..\target\release\crossfeed.exe")).Path
}
if (-not $exe) {
    @"
crossfeed.exe not found. Download crossfeed-windows.zip from
  https://github.com/JzHnGA/crossfeed/releases/tag/m2-windows-test
unzip it, and copy crossfeed.exe into this folder:
  $PSScriptRoot
then run this script again.
"@ | Tee-Object -FilePath $log -Append
    exit 1
}
"using $exe" | Tee-Object -FilePath $log -Append

Step "system"  { [System.Environment]::OSVersion.VersionString; (Get-CimInstance Win32_Processor).Name }
Step "doctor"  { & $exe doctor }
Step "outputs" { & $exe outputs }
Step "probe (default output timestamps)" { & $exe probe }
Step "devices" { & $exe devices --wait 3 }

$recvArgs = @("receive", "--seconds", "$Seconds", "--name", "$env:COMPUTERNAME")
if ($Sender -ne "") { $recvArgs += @("--sender", $Sender) }
if ($Output -ne "") { $recvArgs += @("--output", $Output) }
Step "receive for $Seconds s (start 'crossfeed send' on the Mac first)" { & $exe @recvArgs }

if ($Send) {
    Step "send test tone for $Seconds s (run 'crossfeed receive' on the Mac now)" {
        & $exe send --source tone --seconds $Seconds
    }
    Step "send system audio for $Seconds s (play music on this PC)" {
        & $exe send --source system --seconds $Seconds
    }
}

"`nDone. Results saved to $log" | Tee-Object -FilePath $log -Append
