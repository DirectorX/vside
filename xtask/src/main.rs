mod appimage;
// Native packaging helpers remain unit-testable on non-macOS CI hosts.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod files;
#[cfg(target_os = "macos")]
mod finder;
mod package;
mod process;
mod sha256;

use std::{
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
fn ensure(condition: bool, message: impl Into<String>) -> Result {
    if condition {
        Ok(())
    } else {
        Err(message.into().into())
    }
}
fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask lives in repository")
        .to_owned()
}
fn cargo() -> Command {
    let mut command = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.current_dir(root());
    command
}
const HELP: &str = "cargo xtask <task>

  package-appimage             Native Linux AppImage + checksum
    --arch x86_64|aarch64|both Native by default; both uses Docker
    --appdir-only              Stage AppDir without deploying libraries
    --skip-build               Reuse target/<host>/release/vside
    --output-dir PATH          Output directory (OUTPUT_DIR; default dist)
    --native                   Accepted for shell-workflow compatibility

  package-macos (alias: dist)   Universal app + DMG
    --no-dmg                   Build only app bundle
    --output-dir PATH          Output directory (OUTPUT_DIR; default dist)
    --bundle-id ID             BUNDLE_ID; default io.github.vside
    --minimum VERSION          MACOSX_DEPLOYMENT_TARGET; default 11.0
    --layout branded|plain     DMG_LAYOUT; plain needs no Finder/desktop
    --dmg-name NAME.dmg        Alternate filename; never overwrite installers
                                   dmg APP DEST.dmg [--layout branded|plain]
                                   Installer from existing bundle

CREATE_DMG=0 also disables DMG creation. macOS packaging needs macOS and Xcode.
Native AppImage packaging needs Linux, Rust, and linuxdeploy (or LINUXDEPLOY).
Multi-architecture packaging needs Docker with amd64 and arm64 support.
Task runner uses only Rust std and native system utilities; no crate dependencies.
";

fn execute(mut args: Vec<OsString>) -> Result {
    if args.is_empty() || matches!(args[0].to_str(), Some("-h" | "--help" | "help")) {
        print!("{HELP}");
        return Ok(());
    }
    let task = args.remove(0);
    if matches!(
        task.to_str(),
        Some("package-macos" | "dist" | "dmg" | "package-appimage")
    ) && (args == ["--help"] || args == ["-h"])
    {
        print!("{HELP}");
        return Ok(());
    }
    match task.to_str().ok_or("Task must be UTF-8")? {
        "package-macos" | "dist" => package::build(args),
        "package-appimage" => appimage::build(args),
        "dmg" => package::dmg(args),
        task => Err(format!("Unknown task {task:?}. Run cargo xtask --help").into()),
    }
}
fn main() {
    if let Err(error) =
        process::install_signal_handler().and_then(|()| execute(env::args_os().skip(1).collect()))
    {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn does_not_wrap_native_cargo_commands() {
        for task in [
            "dev", "run", "build", "fmt", "lint", "clippy", "test", "check", "clean",
        ] {
            let error = execute(vec![task.into()]).unwrap_err();
            assert!(
                error.to_string().contains("Unknown task"),
                "{task}: {error}"
            );
        }
    }
}
