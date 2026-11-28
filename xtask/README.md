# Tasks

Run from repository root. Xtask handles project-specific workflows Cargo does not provide. It is **std-only**, with no third-party Rust dependencies.

Current tasks:

```sh
cargo xtask package-macos          # universal app + branded DMG + checksum
cargo xtask package-macos --no-dmg  # app bundle only
cargo xtask package-macos --layout plain # headless installer, no Finder
cargo xtask dmg dist/vside.app /tmp/vside.dmg # installer without rebuilding
cargo xtask package-appimage       # native Linux AppImage + checksum
cargo xtask package-appimage --appdir-only # inspect staging without linuxdeploy
cargo xtask --help
```

Use native Cargo commands for running, building, formatting, linting, testing and cleaning. The application and xtask are independent crates:

```sh
cargo run --bin vside
cargo build --release
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets

cargo fmt --manifest-path xtask/Cargo.toml -- --check
cargo clippy --manifest-path xtask/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path xtask/Cargo.toml --all-targets
```

`dist` aliases `package-macos`. Packaging requires macOS, full Xcode with `actool`, and both Rust targets:

```sh
rustup target add aarch64-apple-darwin x86_64-apple-darwin
```

Defaults: output `dist`, bundle ID `io.github.vside`, minimum macOS `11.0`.
Override with `--output-dir`, `--bundle-id`, `--minimum`, `--layout` or `--dmg-name`.
Existing `OUTPUT_DIR`, `BUNDLE_ID`, `MACOSX_DEPLOYMENT_TARGET`, `CREATE_DMG=0|1` and `DMG_LAYOUT=branded|plain` environment settings remain supported.

App bundle replacement is staged with rollback. Existing DMGs/checksums, including dangling symlinks, are never overwritten; choose a fresh `--dmg-name` or output directory. Concurrent packaging into the same directory is locked. If a process is killed without cleanup, remove `.vside-package.lock` only after confirming no packaging process remains. Failed detach preserves staging and prints recovery instructions; only the task's own mountpoint is ejected.

Branded layout needs a logged-in Finder and terminal permission to automate it. Layout uses native Apple events, not AppleScript. `--layout plain` skips Finder. Background is checked-in, losslessly compressed `assets/macos/installer.tiff`, carrying 680×440 at 1× and 1360×880 at 2×; no artwork compiler runs during packaging. Build orchestration invokes Cargo/macOS utilities directly; no shell, Swift, or AppleScript files are used.

Distribution remains unsigned and not notarized. VapourSynth/Python are external runtimes and must match execution architecture.

## Linux AppImage

Run `cargo xtask package-appimage` on **native x86_64 or aarch64 Linux** with Rust, the application's Linux build dependencies, `linuxdeploy` (including its AppImage output plugin) installed. Set `LINUXDEPLOY=/absolute/path/to/linuxdeploy-<arch>.AppImage` to use a downloaded tool. Tools run with `APPIMAGE_EXTRACT_AND_RUN=1`, so FUSE is not required during packaging.

Output: `dist/vside-<version>-<arch>.AppImage` and `.AppImage.sha256.txt`. Verify downloaded files with `sha256sum -c vside-<version>-<arch>.AppImage.sha256.txt`.

Options:

- `--arch x86_64|aarch64|both`: defaults to the native Linux architecture. A single architecture must match the host. `both` uses `scripts/package-appimage` and requires Docker with `linux/amd64` and `linux/arm64` support (including emulation for the non-native architecture). With `--skip-build`, it reuses the release binary in each Docker build cache, not `target/void`.
- `--native`: accepted for compatibility with the reference shell workflow; already the default.
- `--output-dir PATH` / `OUTPUT_DIR`: override `dist`.
- `--appdir-only`: publish an inspectable AppDir without bundled shared libraries or an AppImage. Does not need linuxdeploy.
- `--skip-build`: reuse `target/<rust-host-triple>/release/vside`. Xtask always selects the native Rust target explicitly; `CARGO_TARGET_DIR` overrides the target directory, relative to repository root.

AppDir metadata, icon links, staging, SHA-256 checksums, publication and cleanup are implemented in Rust. `AppRun` is a small native Rust executable, not a shell script. It preserves arguments, working directory and external Python/VapourSynth configuration, while adding bundled libraries to `LD_LIBRARY_PATH`. Only Cargo/rustc and linuxdeploy are invoked: linuxdeploy handles ELF dependency collection and AppImage creation. No third-party xtask crates added.

Existing AppImages/checksums are never overwritten; publication rolls back partial output. Output locking is shared with macOS packaging. AppDir destinations must also be absent. VapourSynth, Python and plugins remain external; AppImages do not install those runtimes or desktop integration. Packaging support does not imply Linux application/runtime compatibility has been validated; see the platform status in the root README.
