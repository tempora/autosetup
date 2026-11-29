# Build "autosetup debug" from what is checked out, install it over the previous debug install and start it.
#   powershell -ExecutionPolicy Bypass -File desktop\install-debug.ps1
# Every step prints its name and how long it took; cargo's progress bar shows the compile.
# Only Rust changes need this: the debug app reads web/ from this checkout and reloads on edits.
# The debug app has its own data folder and never touches the release install.
$ErrorActionPreference = "Stop"
$started = Get-Date
$step = 0
function Step([string]$name) {
    $script:step++
    $t = (Get-Date) - $started
    Write-Host ""
    Write-Host ("[{0}/4 {1:mm\:ss}] {2}" -f $script:step, $t, $name) -ForegroundColor Yellow
}

$env:CARGO_TERM_PROGRESS_WHEN = "always"
$env:CARGO_TERM_PROGRESS_WIDTH = "100"
$env:CARGO_TERM_COLOR = "always"

Step "build (cargo compile, installer)"
& powershell -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot "build.ps1") -Flavour debug
if ($LASTEXITCODE -ne 0) { Write-Host "build failed" -ForegroundColor Red; exit 1 }

Step "close the running debug app"
$exe = Join-Path $env:LOCALAPPDATA "autosetup debug\autosetup-desktop.exe"
Get-Process autosetup-desktop -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe } | ForEach-Object {
    Write-Host "  stopping pid $($_.Id)"
    $_.CloseMainWindow() | Out-Null
    if (-not $_.WaitForExit(5000)) { $_.Kill() }
}

Step "install"
$setup = Get-ChildItem (Join-Path $PSScriptRoot "src-tauri\target\release\bundle\nsis") -Filter "autosetup debug_*-setup.exe" | Sort-Object LastWriteTime | Select-Object -Last 1
Write-Host "  $($setup.Name)"
$p = Start-Process -FilePath $setup.FullName -ArgumentList "/S" -Wait -PassThru
if ($p.ExitCode -ne 0) { Write-Host "installer failed ($($p.ExitCode))" -ForegroundColor Red; exit 1 }

Step "start"
if (-not (Get-Process autosetup-desktop -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe })) { Start-Process $exe }
Write-Host ("done in {0:mm\:ss}" -f ((Get-Date) - $started)) -ForegroundColor Green
