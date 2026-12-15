<div align="center">

<img src="desktop/icon.png" width="112" alt="autosetup">

# autosetup

**Setup optimiser and telemetry pitwall for Le Mans Ultimate.**<br>
Drive a few laps, see where the car is actually limited, and write the next setup straight to the garage.

![version](https://img.shields.io/badge/version-1.0.0-ec5034?style=flat-square)
![platform](https://img.shields.io/badge/platform-Windows-5065ff?style=flat-square)
![license](https://img.shields.io/badge/license-Apache%202.0-2e2e48?style=flat-square)

<br>

<table>
<tr>
<td><img src="docs/screenshots/lap-analysis.png" alt="Lap Analysis"></td>
<td><img src="docs/screenshots/setup.png" alt="Setup"></td>
</tr>
</table>

</div>

<br>

## Install

Download the Windows installer from [Releases](https://github.com/tempora/autosetup/releases/latest) and run it on Windows 10 or 11. Steam installs of Le Mans Ultimate are detected automatically (or point `AUTOSETUP_LMU_DIR` at a custom install folder). Enable native telemetry recording in LMU and drive a stint; finished outings are imported automatically as soon as you return to the garage, and future updates arrive signed in-app from GitHub Releases. On first start a short walkthrough shows the loop of driving, reading the lap, setting the feel and writing the setup; it stays available under More → how to use.

## How it works

`autosetup` embeds the Rust `pitwall` engine directly inside a lightweight Tauri desktop app, reading LMU's native `.duckdb` telemetry recordings into a local store (`%LOCALAPPDATA%\autosetup\pitwall.duckdb`) with no external plugins or Python runtime required.

Each stint is analysed by corner phase (braking, turn-in, apex, exit) and speed band, diagnosing real limit saturation rather than chasing arbitrary kinematic targets: steering-versus-lateral-G plateaus flag front push, while countersteer, yaw overshoot, and exit traction-control cut flag rear instability. A phase-decomposed vehicle dynamics model pairs 4-wheel lateral load transfer with front and rear toe, spring-versus-ARB longitudinal squat and dive, brake bias, differential settings, front wing aero balance, and slow-damper pitch coupling, while a dedicated fast-damper and suspension pass handles kerb compliance and shaft-velocity histograms. Feel sliders let you shift front, rear, and high-speed balance as pure relative deltas, and every proposal writes directly into LMU's per-track `Settings` folder as a new `.svm` file without overwriting your existing setups.

## Build from source

Building requires Rust (1.90+) and the Tauri CLI (`cargo install tauri-cli --version 2.12.1 --locked`). To build, install, and launch a side-by-side debug build (`autosetup debug`, which uses its own data folder and serves `web/` live from the checkout):

```powershell
powershell -ExecutionPolicy Bypass -File desktop\install-debug.ps1
```

To build a signed release installer (and optionally publish it to GitHub Releases) or run the `pitwall` test suite:

```powershell
powershell -ExecutionPolicy Bypass -File desktop\build.ps1
cargo test -p pitwall --lib
```
