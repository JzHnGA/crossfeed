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
    # Shared test pairing code: the Mac uses the same one (--code 246810).
    [string]$Code = "246810",
    [switch]$Send,
    [int]$Seconds = 30
)

$ErrorActionPreference = "Continue"
# crossfeed.exe prints UTF-8 (µ, –); decode it as such and write the log as UTF-8.
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$OutputEncoding = [System.Text.Encoding]::UTF8
$log = Join-Path (Get-Location) "crossfeed-windows-test.txt"
Set-Content -Path $log -Value "Crossfeed Windows test  $(Get-Date -Format o)" -Encoding utf8

function Log($line) {
    Write-Host $line
    Add-Content -Path $log -Value $line -Encoding utf8
}

function Step($title, [scriptblock]$body) {
    Log "`n===== $title ====="
    & $body 2>&1 | ForEach-Object { Log "$_" }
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
"@ | ForEach-Object { Log $_ }
    exit 1
}
Log "using $exe"

Step "system"  { [System.Environment]::OSVersion.VersionString; (Get-CimInstance Win32_Processor).Name }
Step "doctor"  { & $exe doctor }
Step "outputs" { & $exe outputs }
Step "probe (default output timestamps)" { & $exe probe }
Step "devices" { & $exe devices --wait 3 }

$recvArgs = @("receive", "--seconds", "$Seconds", "--name", "$env:COMPUTERNAME", "--code", $Code)
if ($Sender -ne "") { $recvArgs += @("--sender", $Sender) }
if ($Output -ne "") { $recvArgs += @("--output", $Output) }
Step "receive for $Seconds s (on the Mac first: crossfeed send --source tone --code $Code)" { & $exe @recvArgs }

if ($Send) {
    Read-Host "`nOn the Mac: press Ctrl-C to stop the sender. Then press Enter here; when this PC prints 'sending', run on the Mac: target/release/crossfeed receive --code $Code --seconds 25"
    Step "send test tone for $Seconds s (run 'crossfeed receive' on the Mac now)" {
        & $exe send --source tone --seconds $Seconds --code $Code
    }
    Read-Host "`nStart music on this PC (it plays into CABLE Input). Press Enter; when this PC prints 'sending', run on the Mac again: target/release/crossfeed receive --code $Code --seconds 25"
    Step "send system audio for $Seconds s (play music on this PC)" {
        & $exe send --source system --seconds $Seconds --code $Code
    }
}

Log "`nDone. Results saved to $log"
