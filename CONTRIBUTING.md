# Contributing to vside

vside is an early-preview VapourSynth editor. macOS is the primary platform;
Linux support is experimental. Issues and focused pull requests are welcome.

## Development

Use a current stable Rust toolchain with Rust edition 2024 support. See
[Build from source](README.md#build-from-source) for platform prerequisites and
the Linux Distrobox workflow. On macOS, Xcode Command Line Tools are sufficient
for development; full Xcode is needed for packaging.

```sh
cargo build --locked
cargo run --locked --bin vside
```

VapourSynth, Python and script plugins are external runtimes. They are needed
for live script preview, not for editing or the default test suite. Use a release
build when assessing preview or playback performance:

```sh
cargo run --locked --release --bin vside
```

## Checks

Run these from the repository root before opening a pull request:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets

cargo fmt --manifest-path xtask/Cargo.toml -- --check
cargo clippy --locked --manifest-path xtask/Cargo.toml --all-targets -- -D warnings
cargo test --locked --manifest-path xtask/Cargo.toml --all-targets
```

The application and `xtask` are separate crates with separate lockfiles. CI
checks formatting and builds, lints and tests both platforms' applicable code on
macOS and Linux. GPUI UI tests use headless test windows. Tests marked ignored
require additional runtimes, GPU hardware or manual performance measurement;
run a specific test only after checking its requirements. Passing CI does not
validate native HDR output on a physical display.

## Project layout

- `src/editor/`: documents, Python analysis, completion and workspace behavior.
- `src/preview/`: preview UI, playback, crop tools and native HDR presentation.
- `src/services/`: VapourSynth integration and runtime configuration.
- `src/video/`: frame data, color conversion and Dolby Vision reconstruction.
- `src/settings/`: themes and runtime settings UI.
- `xtask/`: macOS and Linux packaging; see its [task guide](xtask/README.md).
- `assets/`: artwork, themes and third-party license notices.
- `docs/`: technical notes and platform limitations.

Tests generally live alongside the code they cover, in `tests.rs` files or
inline test modules.

## Pull requests

- Keep changes focused. Explain the problem, approach and how you tested it.
- Add regression tests for behavior changes where practical.
- For UI changes, include a screenshot. For platform-specific changes, state
  which OS and architecture you tested.
- Color/HDR changes should identify source format and metadata, expected output,
  and comparison method. Distinguish numerical validation from visual checks.
- Do not commit private paths, credentials, generated build artifacts or media
  you do not have permission to redistribute. Use synthetic fixtures where possible.
- Preserve third-party notices and include appropriate notices for new assets.

For larger changes, open an issue first to agree on scope.

## Bug reports

Include reproduction steps, expected and actual behavior, vside version or
commit, OS version and CPU architecture. For runtime problems, include
VapourSynth/Python/plugin versions and a minimal script with private paths removed.
For preview/HDR issues, also include GPU, display, compositor where applicable,
HDR settings and relevant frame properties. Do not upload private or copyrighted
source media; describe it or provide a redistributable reproduction instead.
