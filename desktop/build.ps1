# Build the desktop installer: the Tauri app around the pitwall engine and the web UI.
#   powershell -ExecutionPolicy Bypass -File desktop\build.ps1
#   powershell -ExecutionPolicy Bypass -File desktop\build.ps1 -Flavour beta
#   powershell -ExecutionPolicy Bypass -File desktop\build.ps1 -Notes notes.md -Publish
#   powershell -ExecutionPolicy Bypass -File desktop\build.ps1 -Flavour debug
# Release and beta builds are signed for the updater with the key at $env:TAURI_SIGNING_PRIVATE_KEY_PATH
# (default %USERPROFILE%\.tauri\autosetup.key; its password, if it has one, in
# $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD), and that key's public half goes into the app's
# updater config, which the app checks updates against. Next to the
# installer it writes latest.json, the manifest installed apps check, with -Notes as the
# release notes. -Publish creates the GitHub release v<version> with the installer, its
# signature and latest.json (needs the GitHub CLI, signed in, and the commit pushed).
# "beta" builds "autosetup (beta)" (dev.autosetup.beta) with its own data folder beside
# autosetup, embedded web UI, and signed self-updates enabled.
# "debug" builds "autosetup debug" from whatever is checked out: it installs and runs beside
# autosetup with its own data folder and database, never updates itself, and About names the
# branch and commit it was built from.
param(
    [ValidateSet("release", "beta", "debug")][string]$Flavour = "release",
    [string]$Notes,
    [switch]$Publish
)
$ErrorActionPreference = "Stop"
# Show cargo's progress bar even when the output is piped.
if (-not $env:CARGO_TERM_PROGRESS_WHEN) { $env:CARGO_TERM_PROGRESS_WHEN = "always" }
if (-not $env:CARGO_TERM_PROGRESS_WIDTH) { $env:CARGO_TERM_PROGRESS_WIDTH = "100" }
$root = Split-Path $PSScriptRoot
$repo = "tempora/autosetup"
$tauriArgs = @()
$name = "autosetup"
if ($Flavour -eq "debug") {
    if ($Publish) { throw "Only release or beta builds are published" }
    $branch = git -C $root rev-parse --abbrev-ref HEAD
    $commit = git -C $root rev-parse --short HEAD
    $dirty = if (git -C $root status --porcelain) { " + uncommitted changes" } else { "" }
    $env:AUTOSETUP_BUILD = "debug $branch $commit$dirty"
    $tauriArgs = @("--features", "debug-build", "--config", "src-tauri\tauri.debug.conf.json")
    $name = "autosetup debug"
} else {
    $key = if ($env:TAURI_SIGNING_PRIVATE_KEY_PATH) { $env:TAURI_SIGNING_PRIVATE_KEY_PATH } else { Join-Path $env:USERPROFILE ".tauri\autosetup.key" }
    if (-not (Test-Path $key) -or -not (Test-Path "$key.pub")) {
        throw "No updater signing key at $key. Create it once with: cargo tauri signer generate -w `"$key`" (keep it and its password safe: every future update must be signed with it)"
    }
    if ($Publish -and -not $Notes) { throw "-Publish needs -Notes <file> with the release notes" }
    $env:TAURI_SIGNING_PRIVATE_KEY = (Get-Content -Raw $key).Trim()
    $override = Join-Path ([IO.Path]::GetTempPath()) "autosetup-updater.conf.json"
    $pubkey = @{ plugins = @{ updater = @{ pubkey = (Get-Content -Raw "$key.pub").Trim() } } } | ConvertTo-Json -Depth 4
    [IO.File]::WriteAllText($override, $pubkey, (New-Object Text.UTF8Encoding $false))
    if ($Flavour -eq "beta") {
        $tauriArgs = @("--features", "beta-build", "--config", "src-tauri\tauri.beta.conf.json", "--config", $override)
        $name = "autosetup (beta)"
    } else {
        $tauriArgs = @("--config", $override)
    }
}
Push-Location $PSScriptRoot
try {
    cargo tauri --version *> $null
    if ($LASTEXITCODE -ne 0) { throw "The Tauri CLI is missing. Install it once with: cargo install tauri-cli --version 2.12.1 --locked" }
    cargo tauri build @tauriArgs
    if ($LASTEXITCODE -ne 0) { throw "tauri build failed" }
} finally {
    Pop-Location
    Remove-Item Env:AUTOSETUP_BUILD, Env:TAURI_SIGNING_PRIVATE_KEY -ErrorAction SilentlyContinue
    if ($override) { Remove-Item $override -ErrorAction SilentlyContinue }
}
$out = "$PSScriptRoot\src-tauri\target\release\bundle\nsis"
if ($Flavour -ne "debug") {
    $version = (Select-String -Path "$PSScriptRoot\src-tauri\Cargo.toml" -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
    $exe = Get-Item -LiteralPath "$out\${name}_${version}_x64-setup.exe"
    $sig = (Get-Content -Raw -LiteralPath "$($exe.FullName).sig").Trim()
    $manifest = [ordered]@{
        version   = $version
        notes     = if ($Notes) { (Get-Content -Raw $Notes).Trim() } else { "" }
        pub_date  = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
        platforms = [ordered]@{
            "windows-x86_64" = [ordered]@{ signature = $sig; url = "https://github.com/$repo/releases/download/v$version/$($exe.Name)" }
        }
    }
    # UTF-8 without a byte order mark: the updater's JSON parser rejects one.
    [IO.File]::WriteAllText("$out\latest.json", ($manifest | ConvertTo-Json -Depth 4), (New-Object Text.UTF8Encoding $false))
    if ($Publish) {
        if (-not (Get-Command gh -ErrorAction SilentlyContinue)) { throw "-Publish needs the GitHub CLI (gh)" }
        $commit = git -C $root rev-parse HEAD
        $ghArgs = @("release", "create", "v$version", $exe.FullName, "$($exe.FullName).sig", "$out\latest.json", "--repo", $repo, "--target", $commit, "--title", "$name $version", "--notes-file", $Notes)
        if ($Flavour -eq "beta") { $ghArgs += "--prerelease" }
        & gh @ghArgs
        if ($LASTEXITCODE -ne 0) { throw "gh release create failed" }
    }
}
Get-ChildItem "$out\$($name)_*.exe", "$out\*.sig", "$out\latest.json" -ErrorAction SilentlyContinue | Select-Object FullName, Length
