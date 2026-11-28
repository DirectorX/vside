//! Native Linux packaging. linuxdeploy owns ELF dependency collection and SquashFS;
//! everything else (including AppRun) is Rust.
use crate::{Result, cargo, ensure, files, package, process, root};
use std::{
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug)]
struct Options {
    output: PathBuf,
    arch: String,
    appdir_only: bool,
    skip_build: bool,
}

fn parse(args: Vec<OsString>) -> Result<Options> {
    let mut opts = Options {
        output: env::var_os("OUTPUT_DIR").map_or_else(|| "dist".into(), PathBuf::from),
        arch: env::consts::ARCH.into(),
        appdir_only: false,
        skip_build: false,
    };
    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--native") => {} // Compatibility with the former shell workflow.
            Some("--appdir-only") => opts.appdir_only = true,
            Some("--skip-build") => opts.skip_build = true,
            Some("--arch" | "--output-dir") => {
                let value = args
                    .next()
                    .ok_or_else(|| format!("Missing value for {flag:?}"))?;
                if flag == "--arch" {
                    opts.arch = value
                        .into_string()
                        .map_err(|_| "Architecture must be UTF-8")?;
                } else {
                    opts.output = value.into();
                }
            }
            _ => return Err(format!("Unknown AppImage option {flag:?}").into()),
        }
    }
    ensure(
        matches!(opts.arch.as_str(), "x86_64" | "aarch64" | "both"),
        "AppImage architecture must be x86_64, aarch64, or both",
    )?;
    ensure(
        opts.arch == "both" || opts.arch == env::consts::ARCH,
        "Single-architecture packaging must match the Linux host; use --arch both for Docker builds",
    )?;
    Ok(opts)
}

fn version(manifest: &str) -> Result<String> {
    // Read our checked-in package table, not the independent xtask version.
    let mut in_package = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package
            && let Some(("version", value)) =
                line.split_once('=').map(|(k, v)| (k.trim(), v.trim()))
        {
            let value = value
                .strip_prefix('"')
                .and_then(|v| v.split_once('"'))
                .ok_or("Expected quoted package version")?
                .0;
            package::validate_version(value)?;
            return Ok(value.into());
        }
    }
    Err("Missing [package] version in Cargo.toml".into())
}

fn install(source: &Path, destination: &Path, executable: bool) -> Result {
    fs::create_dir_all(
        destination
            .parent()
            .ok_or("Missing destination directory")?,
    )?;
    fs::copy(source, destination)?;
    permissions(destination, executable)
}

fn permissions(path: &Path, executable: bool) -> Result {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if executable { 0o755 } else { 0o644 }),
        )?;
    }
    #[cfg(not(unix))]
    let _ = (path, executable);
    Ok(())
}

fn stage(appdir: &Path, binary: &Path, launcher: &Path, icon: &Path, version: &str) -> Result {
    install(binary, &appdir.join("usr/bin/vside"), true)?;
    install(launcher, &appdir.join("AppRun"), true)?;
    install(
        icon,
        &appdir.join("usr/share/icons/hicolor/1024x1024/apps/vside.png"),
        false,
    )?;
    for notice in ["dovi-tool.txt", "catppuccin.txt", "gpui-kit-themes.txt"] {
        install(
            &root().join("assets/licenses").join(notice),
            &appdir.join("usr/share/licenses/vside").join(notice),
            false,
        )?;
    }
    let desktop = appdir.join("usr/share/applications/vside.desktop");
    fs::create_dir_all(desktop.parent().unwrap())?;
    fs::write(
        &desktop,
        format!(
            "[Desktop Entry]\nType=Application\nName=vside\nComment=VapourSynth script editor and video preview\nExec=vside %F\nIcon=vside\nCategories=AudioVideo;Video;Development;\nTerminal=false\nStartupNotify=true\nStartupWMClass=vside\nX-AppImage-Version={version}\n"
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(
            "usr/share/applications/vside.desktop",
            appdir.join("vside.desktop"),
        )?;
        symlink(
            "usr/share/icons/hicolor/1024x1024/apps/vside.png",
            appdir.join("vside.png"),
        )?;
        symlink("vside.png", appdir.join(".DirIcon"))?;
    }
    Ok(())
}

fn image_in(work: &Path) -> Result<PathBuf> {
    let mut images = Vec::new();
    for entry in fs::read_dir(work)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && entry.path().extension().is_some_and(|e| e == "AppImage")
        {
            images.push(entry.path());
        }
    }
    ensure(
        images.len() == 1,
        "linuxdeploy must produce exactly one AppImage",
    )?;
    Ok(images.remove(0))
}

pub fn build(args: Vec<OsString>) -> Result {
    let opts = parse(args)?;
    if opts.arch == "both" {
        let mut command = Command::new("bash");
        command
            .arg(root().join("scripts/package-appimage"))
            .args(["--arch", "both", "--output-dir"])
            .arg(&opts.output);
        if opts.appdir_only {
            command.arg("--appdir-only");
        }
        if opts.skip_build {
            command.arg("--skip-build");
        }
        return process::run(&mut command);
    }
    ensure(
        cfg!(target_os = "linux"),
        "AppImage packaging requires Linux; run on native x86_64 or aarch64 Linux",
    )?;
    let version = version(&fs::read_to_string(root().join("Cargo.toml"))?)?;
    fs::create_dir_all(&opts.output)?;
    let output = opts.output.canonicalize()?;
    let _lock = files::OutputLock::acquire(&output)?;
    let stem = format!("vside-{version}-{}", opts.arch);
    let destination = output.join(format!(
        "{stem}.{}",
        if opts.appdir_only {
            "AppDir"
        } else {
            "AppImage"
        }
    ));
    let checksum = output.join(format!("{stem}.AppImage.sha256.txt"));
    files::vacant(&destination)?;
    if !opts.appdir_only {
        files::vacant(&checksum)?;
    }

    // Force a known target directory/triple rather than guessing Cargo config.
    let host = process::capture(
        Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into())).arg("-vV"),
    )?;
    let host = host
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .ok_or("rustc did not report host triple")?;
    ensure(
        host.starts_with(&format!("{}-", opts.arch)) && host.contains("-linux-"),
        "Rust host must match native Linux architecture",
    )?;
    let target =
        env::var_os("CARGO_TARGET_DIR").map_or_else(|| root().join("target"), PathBuf::from);
    let target = if target.is_absolute() {
        target
    } else {
        root().join(target)
    };
    if !opts.skip_build {
        process::run(
            cargo()
                .args([
                    "build",
                    "--locked",
                    "--release",
                    "--bin",
                    "vside",
                    "--target",
                    host,
                    "--target-dir",
                ])
                .arg(&target),
        )?;
    }
    let binary = target.join(host).join("release/vside");
    ensure(
        binary.is_file(),
        format!("Missing built executable: {}", binary.display()),
    )?;

    // linuxdeploy copies permissions; use native /tmp, not a Docker bind mount.
    let temporary = env::temp_dir();
    let work = files::TempDir::new_in(
        if opts.appdir_only {
            &output
        } else {
            &temporary
        },
        "vside-appimage",
    )?;
    let launcher = work.path().join("launcher");
    process::run(
        Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .arg(root().join("xtask/src/appimage_launcher.rs"))
            .args([
                "--edition=2024",
                "--crate-name",
                "vside_appimage_launcher",
                "-C",
                "opt-level=z",
                "-C",
                "strip=symbols",
                "--target",
                host,
                "-o",
            ])
            .arg(&launcher),
    )?;
    let appdir = work.path().join("vside.AppDir");
    stage(
        &appdir,
        &binary,
        &launcher,
        &root().join("assets/icon.png"),
        &version,
    )?;
    if opts.appdir_only {
        process::check_cancelled()?;
        fs::rename(&appdir, &destination)?;
        println!("Built {} (libraries not deployed)", destination.display());
        return Ok(());
    }

    let deploy = env::var_os("LINUXDEPLOY").unwrap_or_else(|| "linuxdeploy".into());
    // Resolve explicit relative paths before changing working directory.
    let deploy = if Path::new(&deploy).components().count() > 1 {
        env::current_dir()?.join(deploy).into_os_string()
    } else {
        deploy
    };
    process::run(
        Command::new(deploy)
            .current_dir(work.path())
            .env("LINUXDEPLOY_OUTPUT_VERSION", &version)
            .env("ARCH", &opts.arch)
            .env("APPIMAGE_EXTRACT_AND_RUN", "1")
            .arg("--appdir")
            .arg(&appdir)
            .args(["--output", "appimage"]),
    )?;
    let image = image_in(work.path())?;
    permissions(&image, true)?;

    let publication = files::TempDir::new_in(&output, "appimage-publish")?;
    let filename = destination.file_name().unwrap();
    let staged_image = publication.path().join(filename);
    install(&image, &staged_image, true)?;
    // Hash by basename so checksums work in any download directory.
    let digest = crate::sha256::hex(fs::File::open(&staged_image)?)?;
    let staged_checksum = publication.path().join("checksum");
    fs::write(
        &staged_checksum,
        format!(
            "{digest}  {}\n",
            filename.to_str().ok_or("AppImage name must be UTF-8")?
        ),
    )?;
    process::check_cancelled()?;
    let mut published = files::PublishedFiles::default();
    published.link(&staged_image, &destination)?;
    published.link(&staged_checksum, &checksum)?;
    published.commit();
    println!("Built {}", destination.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_options_and_rejects_cross_builds() {
        if matches!(env::consts::ARCH, "x86_64" | "aarch64") {
            let opts = parse(vec![
                "--native".into(),
                "--appdir-only".into(),
                "--skip-build".into(),
                "--output-dir".into(),
                "some path".into(),
            ])
            .unwrap();
            assert!(opts.appdir_only && opts.skip_build);
            assert_eq!(opts.output, PathBuf::from("some path"));
        }
        for args in [
            vec!["--arch"],
            vec!["--arch", "sparc"],
            vec!["--bad"],
            vec!["--output-dir"],
        ] {
            assert!(parse(args.into_iter().map(Into::into).collect()).is_err());
        }
        let other = if env::consts::ARCH == "x86_64" {
            "aarch64"
        } else {
            "x86_64"
        };
        assert!(parse(vec!["--arch".into(), other.into()]).is_err());
        let both = parse(vec!["--arch".into(), "both".into()]).unwrap();
        assert_eq!(both.arch, "both");
    }

    #[test]
    fn reads_application_not_xtask_or_dependency_version() {
        assert_eq!(
            version(
                "[package]\nname = \"vside\"\nversion = \"1.2.3\"\n[dependencies]\nversion = \"9\""
            )
            .unwrap(),
            "1.2.3"
        );
        assert!(version("[dependencies]\nversion = \"1\"").is_err());
        assert!(version("[package]\nversion = \"../oops\"").is_err());
        assert!(version(include_str!("../../Cargo.toml")).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn stages_desktop_icons_and_native_launcher() {
        use std::os::unix::fs::PermissionsExt;
        let work = files::TempDir::new_in(&env::temp_dir(), "appimage-test").unwrap();
        let source = work.path().join("source");
        fs::write(&source, "fixture").unwrap();
        let appdir = work.path().join("test.AppDir");
        stage(&appdir, &source, &source, &source, "1.2.3").unwrap();
        assert_eq!(
            fs::read_to_string(appdir.join("AppRun")).unwrap(),
            "fixture"
        );
        assert_eq!(
            fs::metadata(appdir.join("AppRun"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
        assert!(
            fs::read_to_string(appdir.join("vside.desktop"))
                .unwrap()
                .contains("X-AppImage-Version=1.2.3\n")
        );
        assert_eq!(
            fs::read_link(appdir.join(".DirIcon")).unwrap(),
            PathBuf::from("vside.png")
        );
        assert!(appdir.join(".DirIcon").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn native_launcher_preserves_arguments_cwd_and_external_runtime() {
        let work = files::TempDir::new_in(&env::temp_dir(), "appimage-launcher-test").unwrap();
        let appdir = work.path().join("with spaces.AppDir");
        fs::create_dir_all(appdir.join("usr/bin")).unwrap();
        let fixture = work.path().join("fixture.rs");
        fs::write(&fixture, r#"
fn main() {
    assert_eq!(std::env::args().skip(1).collect::<Vec<_>>(), ["script with spaces.vpy", "--flag"]);
    assert_eq!(std::env::current_dir().unwrap(), std::path::PathBuf::from(std::env::var_os("EXPECTED_CWD").unwrap()));
    assert_eq!(std::env::var("PYTHONPATH").unwrap(), "host-python");
    let appdir = std::path::PathBuf::from(std::env::var_os("APPDIR").unwrap());
    let libraries = std::env::split_paths(&std::env::var_os("LD_LIBRARY_PATH").unwrap()).collect::<Vec<_>>();
    assert_eq!(libraries, [appdir.join("usr/lib"), appdir.join("usr/lib64"), std::path::PathBuf::from("/external/libs")]);
    std::process::exit(37);
}
"#).unwrap();
        let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        process::run(
            Command::new(&rustc)
                .arg(&fixture)
                .arg("-o")
                .arg(appdir.join("usr/bin/vside")),
        )
        .unwrap();
        process::run(
            Command::new(&rustc)
                .arg(root().join("xtask/src/appimage_launcher.rs"))
                .arg("--edition=2024")
                .arg("-o")
                .arg(appdir.join("AppRun")),
        )
        .unwrap();
        let status = Command::new(appdir.join("AppRun"))
            .args(["script with spaces.vpy", "--flag"])
            .current_dir(work.path())
            .env("EXPECTED_CWD", work.path().canonicalize().unwrap())
            .env("APPDIR", "/wrong/inherited/appdir")
            .env("PYTHONPATH", "host-python")
            .env("LD_LIBRARY_PATH", "/external/libs")
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(37));
    }

    #[test]
    fn rejects_missing_or_ambiguous_linuxdeploy_output() {
        let work = files::TempDir::new_in(&env::temp_dir(), "appimage-test").unwrap();
        assert!(image_in(work.path()).is_err());
        let image = work.path().join("one.AppImage");
        fs::write(&image, "one").unwrap();
        assert_eq!(image_in(work.path()).unwrap(), image);
        fs::write(work.path().join("two.AppImage"), "two").unwrap();
        assert!(image_in(work.path()).is_err());
    }
}
