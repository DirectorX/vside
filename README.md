<p align="center">
  <img src="assets/icon.png" width="96" height="96" alt="vside logo">
</p>

<h1 align="center">vside</h1>

<p align="center">
  VapourSynth editor for macOS and Linux, focused on accurate video preview.<br>
  Native HDR for PQ and HLG, with Dolby Vision reconstruction for supported profiles.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-black.svg" alt="MIT license"></a>
</p>

![vside in action](assets/previews/preview0.png)

## Features

- VapourSynth frame preview with output selection, frame stepping and playback.
- Native HDR preview for PQ and HLG, with tone-mapped SDR fallback. Linux HDR is experimental and opt-in.
- [Dolby Vision preview](#dolby-vision-limitations) reconstructs supported profiles from per-frame metadata, including P7 FEL with an explicitly paired enhancement layer.

## Dolby Vision limitations

Dolby Vision reconstruction supports a subset of P5/P8 and canonical zero-residual P7 MEL. Supply original progressive 10-bit YUV and matching per-frame RPU metadata; unsupported or invalid metadata is rejected rather than borrowed from another frame. Scripts that change pixels while retaining stale RPU can produce wrong colors.

P7 FEL requires an [explicitly paired enhancement frame](docs/dolby-vision-enhancement.md). Without one, vside applies the mapping to the base layer only and labels the picture **DV · approximate**, including in saved snapshots; turn this off in **Settings → Preview** to get an error instead. Half-resolution pairs with left-center or top-left chroma are supported. SDR/HDR preview uses generic display mapping, not Dolby CM2.9/CM4 trims or calibrated output. Playback is best-effort and silent; snapshots capture the rendered preview. No Dolby SDK is required, and the preview is not Dolby-certified.

**Credits:** [dovi_tool / libdovi](https://github.com/quietvoid/dovi_tool) for RPU syntax and tooling ([MIT notice](assets/licenses/dovi-tool.txt)); [ETSI GS CCM 001](https://www.etsi.org/deliver/etsi_gs/CCM/001_099/001/01.01.01_60/gs_CCM001v010101p.pdf) for composer mathematics. Validation used [libplacebo](https://github.com/haasn/libplacebo), [vs-placebo](https://github.com/Lypheo/vs-placebo), [zimg](https://github.com/sekrit-twc/zimg), [FelBaker](https://github.com/bbeny123/felbaker) (derived from [DoViBaker](https://github.com/erazortt/DoViBaker)), [FFmpeg/FATE](https://ffmpeg.org/fate.html), [FFMS2](https://github.com/FFMS/ffms2), and MakeMKV test media. Reference binaries and media are not bundled.

## Platforms

**Early preview:** expect bugs and behavior changes. This is not a certified or calibrated reference player.

Available for macOS, with universal Apple Silicon and Intel packaging. Linux builds are experimental. Windows support is planned.

On Linux, enable HDR in your desktop display settings, then turn on **Native HDR** in the preview’s **Display** panel. This requires compositor-drawn window decorations on Wayland and a Vulkan driver that exposes a 10-bit or float BT.2100 PQ swapchain. X11 and unsupported configurations fall back to an sRGB preview with tone mapping for PQ, HLG, and reconstructed Dolby Vision. PNG snapshots of that fallback are saved as tagged 16-bit sRGB. Linux follows the Wayland compositor’s preferred HDR target. If the compositor explicitly reports no HDR headroom, vside uses SDR. If luminance feedback is unavailable, native HDR uses a nominal 1,000-nit target. Hover the HDR badge to see the reported target and reference white; neither measures your panel. If native HDR looks too dark or too bright, check the desktop’s HDR brightness calibration and compare against another native HDR player on the same display. An SDR desktop screenshot is not an HDR reference. Where Vulkan HDR metadata is supported, vside signals the rendered output peak to the compositor. Source mastering and Dolby Vision metadata are not passed through.

## Install

1. Download the latest preview DMG from [Releases](https://github.com/DirectorX/vside/releases).
2. Open the DMG and drag vside into Applications.
3. Install VapourSynth and the Python dependencies/plugins required by your scripts, then launch vside.

VapourSynth and Python are external runtimes and must match the app's architecture. Common Homebrew installations are detected automatically. For a custom setup, launch vside normally and open **Settings → VapourSynth**. Choose your Python virtual environment, add any extra Python module or native plugin folders, and leave **VSScript library** on Automatic unless you need an override. Only select environments and plugins you trust. Click **Test Setup**, then **Save Setup** and quit and reopen vside. The editor can open without VapourSynth, but preview requires it.

Existing shell setups still work. Source your environment script, then launch vside from that shell. Set `VSIDE_USE_LAUNCH_ENV=1` for that launch to ignore saved vside runtime settings without deleting them.

Distribution builds are currently unsigned and not notarized.

## built with

- [Rust](https://www.rust-lang.org/)
- [GPUI Kit](https://crates.io/crates/gpui-kit) and GPUI for the native interface.
- [VapourSynth](https://www.vapoursynth.com/) for script execution and video frames.
- [Tree-sitter](https://tree-sitter.github.io/tree-sitter/) for Python parsing.
- Metal/Core Animation on macOS and wgpu/Vulkan on Linux for native HDR presentation.

## Build from source

### Requirements

#### macOS

- macOS and a current stable [Rust toolchain](https://rustup.rs/) supporting Rust edition 2024.
- Xcode Command Line Tools (`xcode-select --install`). Full Xcode is required for app/DMG packaging.
- VapourSynth, Python and any plugins needed by your scripts, matching your build architecture.

### Build and run

```sh
git clone https://github.com/DirectorX/vside.git
cd vside
cargo build --release
./target/release/vside
```

For development, use `cargo run --bin vside`.
This uses a debug build, which can significantly hurt preview and playback performance.
Use a release build when evaluating performance.

#### Linux development with Distrobox

From the project root on a Linux host with Distrobox installed:

```sh
distrobox assemble create --file distrobox.ini
distrobox enter vside-void -- rustup-init -y --no-modify-path
./scripts/void-cargo                   # cargo build --locked
./scripts/void-cargo build --release
./scripts/void-cargo run --release
```

The script forwards arguments to Cargo and keeps container build artifacts in
`target/void/`. Linux builds are experimental. For preview, set up VapourSynth,
Python and any plugins where they can be loaded from inside the container.

To benchmark 4K HDR upload, conversion, and PQ rendering on your GPU:

```sh
./scripts/void-cargo test --release --locked benchmark_4k_hdr_gpu -- --ignored --nocapture
```

The benchmark waits for each stage and reports p50/p95 wall-clock latency. It excludes VapourSynth, Dolby Vision reconstruction, and swapchain/compositor timing, so it is not a playback FPS measurement. See the [Linux preview plan](docs/linux-preview-plan.md) for color and playback diagnostics.

### Packaging

#### macOS

With full Xcode installed and selected:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
cargo xtask package-macos
```

Outputs the app bundle, DMG and checksum to `dist/`.
Use `--no-dmg` for an app bundle only, or `--layout plain` to create a DMG without Finder automation.
See [packaging tasks](xtask/README.md) for more options.

Metal shaders compile at runtime; the optional Xcode Metal Toolchain download is not required.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for development checks, project layout and bug-report guidance.

## License

[MIT](LICENSE)
