use super::{Options, validate_name, validate_version};
use crate::{
    Result, cargo, ensure,
    files::{self, BundleSwap, OutputLock, PublishedFiles, TempDir},
    finder, process, root,
};
use std::{
    fs,
    io::Write,
    os::unix::fs::{MetadataExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(root());
    cmd
}

fn output_directory(path: &Path) -> Result<PathBuf> {
    let path = root().join(path);
    fs::create_dir_all(&path)?;
    Ok(path.canonicalize()?)
}

fn checksum_path(image: &Path) -> PathBuf {
    let mut name = image.as_os_str().to_owned();
    name.push(".sha256.txt");
    name.into()
}

fn available(image: &Path) -> Result {
    files::vacant(image)?;
    files::vacant(&checksum_path(image))
}

fn nonempty(path: &Path) -> Result {
    ensure(
        path.is_file() && path.metadata()?.len() > 0,
        format!("Missing or empty resource: {}", path.display()),
    )
}

fn extract(input: &str, key: &str) -> Result<String> {
    let mut child = command("plutil")
        .args(["-extract", key, "raw", "-o", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    child
        .stdin
        .take()
        .ok_or("Missing plutil stdin")?
        .write_all(input.as_bytes())?;

    let output = child.wait_with_output()?;

    ensure(
        output.status.success(),
        format!("plutil could not extract {key}"),
    )?;

    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub fn build(opts: Options) -> Result {
    let output = output_directory(&opts.output)?;
    let _lock = OutputLock::acquire(&output)?;
    let destination = output.join("vside.app");
    files::replaceable_bundle(&destination)?;
    let metadata = process::capture(cargo().args([
        "metadata",
        "--locked",
        "--no-deps",
        "--format-version",
        "1",
    ]))?;

    ensure(
        extract(&metadata, "packages.0.name")? == "vside",
        "Expected vside package in Cargo metadata",
    )?;

    let version = extract(&metadata, "packages.0.version")?;
    validate_version(&version)?;
    let target = PathBuf::from(extract(&metadata, "target_directory")?);
    let name = opts
        .name
        .unwrap_or_else(|| format!("vside-{version}-universal.dmg").into());
    validate_name(Path::new(&name))?;
    let image = output.join(&name);
    if opts.make_dmg {
        available(&image)?;
    }
    process::run(command("xcrun").args(["--find", "actool"]))?;
    let targets = ["aarch64-apple-darwin", "x86_64-apple-darwin"];
    let installed = process::capture(command("rustup").args(["target", "list", "--installed"]))?;

    for arch in targets {
        ensure(
            installed.lines().any(|line| line == arch),
            format!("Missing Rust target; run rustup target add {arch}"),
        )?;
    }

    for arch in targets {
        process::run(
            cargo()
                .args([
                    "build",
                    "--locked",
                    "--release",
                    "--bin",
                    "vside",
                    "--target",
                    arch,
                ])
                .env("MACOSX_DEPLOYMENT_TARGET", &opts.minimum),
        )?;
    }

    let work = TempDir::new_in(&output, "vside-macos")?;
    let bundle = work.path().join("vside.app");
    let contents = bundle.join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::create_dir_all(contents.join("Resources/licenses"))?;
    for notice in ["dovi-tool.txt", "catppuccin.txt", "gpui-kit-themes.txt"] {
        fs::copy(
            root().join("assets/licenses").join(notice),
            contents.join("Resources/licenses").join(notice),
        )?;
    }
    let executable = contents.join("MacOS/vside");
    process::run(
        command("lipo")
            .args(["-create", "-output"])
            .arg(&executable)
            .args(targets.map(|arch| target.join(arch).join("release/vside"))),
    )?;

    let architectures = process::capture(command("lipo").arg("-archs").arg(&executable))?;
    ensure(
        ["arm64", "x86_64"]
            .iter()
            .all(|arch| architectures.split_whitespace().any(|found| found == *arch)),
        "Executable is not universal",
    )?;

    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
    let icons = work.path().join("icons");
    fs::create_dir(&icons)?;
    process::run(
        command("xcrun")
            .args(["actool"])
            .arg(root().join("assets/macos/AppIcon.icon"))
            .arg("--compile")
            .arg(&icons)
            .args([
                "--platform",
                "macosx",
                "--target-device",
                "mac",
                "--minimum-deployment-target",
                &opts.minimum,
                "--app-icon",
                "AppIcon",
                "--output-partial-info-plist",
            ])
            .arg(icons.join("partial-info.plist"))
            .args([
                "--output-format",
                "human-readable-text",
                "--warnings",
                "--errors",
            ]),
    )?;

    for name in ["Assets.car", "AppIcon.icns"] {
        nonempty(&icons.join(name))?;
        fs::copy(icons.join(name), contents.join("Resources").join(name))?;
    }

    let plist = contents.join("Info.plist");
    fs::write(&plist, info_plist(&opts.id, &version, &opts.minimum))?;
    process::run(command("plutil").arg("-lint").arg(&plist))?;
    let installer = if opts.make_dmg {
        Some(stage_installer(
            &bundle,
            &output,
            Path::new(&name),
            &opts.layout,
        )?)
    } else {
        None
    };

    process::check_cancelled()?;
    let swap = BundleSwap::install(work, &destination)?;
    let mut links = PublishedFiles::default();
    if let Some(installer) = &installer {
        installer.publish(&mut links, &image)?;
    }
    process::check_cancelled()?;
    links.commit();
    swap.commit();
    println!(
        "Built {} (universal arm64 + x86_64, unsigned / not notarized)",
        destination.display()
    );
    if opts.make_dmg {
        println!("Built {}", image.display());
    }

    Ok(())
}

pub fn dmg(bundle: &Path, destination: &Path, layout: &str) -> Result {
    let name = destination.file_name().ok_or("Missing DMG filename")?;
    let output = output_directory(destination.parent().unwrap_or(Path::new(".")))?;
    let _lock = OutputLock::acquire(&output)?;
    let destination = output.join(name);
    available(&destination)?;
    let installer = stage_installer(
        &root().join(bundle).canonicalize()?,
        &output,
        Path::new(name),
        layout,
    )?;

    let mut links = PublishedFiles::default();
    installer.publish(&mut links, &destination)?;
    process::check_cancelled()?;
    links.commit();
    println!("Built {}", destination.display());

    Ok(())
}

struct Installer {
    _work: TempDir,
    image: PathBuf,
}

impl Installer {
    fn publish(&self, links: &mut PublishedFiles, destination: &Path) -> Result {
        links.link(&self.image, destination)?;
        links.link(&checksum_path(&self.image), &checksum_path(destination))
    }
}

struct Mounted {
    work: Option<TempDir>,
    mount: PathBuf,
    attached: bool,
}

impl Mounted {
    fn eject(&mut self) -> Result {
        process::run(command("diskutil").arg("eject").arg(&self.mount))?;
        self.attached = false;
        Ok(())
    }
    fn is_mounted(&self) -> bool {
        self.mount
            .metadata()
            .ok()
            .zip(
                self.work
                    .as_ref()
                    .and_then(|work| work.path().metadata().ok()),
            )
            .is_some_and(|(a, b)| a.dev() != b.dev())
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        if self.attached || self.is_mounted() {
            // Cleanup ignores cancellation; only our private mountpoint is ejected.
            let detached = command("diskutil")
                .arg("eject")
                .arg(&self.mount)
                .status()
                .is_ok_and(|status| status.success());
            if !detached {
                let preserved = self.work.take().unwrap().keep();
                eprintln!(
                    "Could not detach installer; preserved {}. Recovery: diskutil eject {:?}",
                    preserved.display(),
                    self.mount
                );
            }
        }
    }
}

fn stage_installer(bundle: &Path, output: &Path, name: &Path, layout: &str) -> Result<Installer> {
    let plist = process::capture(
        command("plutil")
            .args(["-extract", "CFBundleName", "raw", "-o", "-"])
            .arg(bundle.join("Contents/Info.plist")),
    )?;

    ensure(plist.trim() == "vside", "Source must be a vside app bundle")?;
    let icon = bundle.join("Contents/Resources/AppIcon.icns");
    nonempty(&icon)?;
    let work = TempDir::new_in(output, "vside-dmg")?;
    let payload = work.path().join("payload");
    let mount = work.path().join("mount");
    fs::create_dir(&payload)?;
    fs::create_dir(&mount)?;

    let mut mounted = Mounted {
        work: Some(work),
        mount,
        attached: false,
    };

    process::run(command("ditto").arg(bundle).arg(payload.join("vside.app")))?;
    symlink("/Applications", payload.join("Applications"))?;
    fs::write(payload.join(".metadata_never_index"), [])?;

    if layout == "branded" {
        fs::create_dir(payload.join(".background"))?;
        fs::copy(
            root().join("assets/macos/installer.tiff"),
            payload.join(".background/installer.tiff"),
        )?;
    }

    let writable = mounted.work.as_ref().unwrap().path().join("writable.dmg");
    process::run(
        command("hdiutil")
            .args([
                "create",
                "-quiet",
                "-fs",
                "HFS+",
                "-volname",
                "vside",
                "-format",
                "UDRW",
                "-srcfolder",
            ])
            .arg(&payload)
            .arg(&writable),
    )?;

    process::run(
        command("hdiutil")
            .args([
                "attach",
                "-quiet",
                "-readwrite",
                "-noverify",
                "-nobrowse",
                "-mountpoint",
            ])
            .arg(&mounted.mount)
            .arg(&writable),
    )?;

    mounted.attached = true;
    if layout == "branded" {
        if let Err(error) = finder::layout(&mounted.mount) {
            process::check_cancelled()?;
            return Err(format!("Finder layout failed: {error}. Allow Finder automation for your terminal, or use --layout plain for headless packaging").into());
        }
        nonempty(&mounted.mount.join(".DS_Store"))?;
    }

    fs::copy(icon, mounted.mount.join(".VolumeIcon.icns"))?;
    process::run(
        command("xcrun")
            .args(["SetFile", "-a", "C"])
            .arg(&mounted.mount),
    )?;

    mounted.eject()?;
    let image = mounted.work.as_ref().unwrap().path().join(name);
    process::run(
        command("hdiutil")
            .arg("convert")
            .arg(&writable)
            .args([
                "-quiet",
                "-format",
                "UDZO",
                "-imagekey",
                "zlib-level=9",
                "-o",
            ])
            .arg(&image),
    )?;

    process::run(command("hdiutil").arg("verify").arg(&image))?;
    let checksum = process::capture(
        command("shasum")
            .current_dir(image.parent().unwrap())
            .args(["-a", "256"])
            .arg(name),
    )?;

    fs::write(checksum_path(&image), checksum)?;

    Ok(Installer {
        _work: mounted.work.take().unwrap(),
        image,
    })
}

fn info_plist(id: &str, version: &str, minimum: &str) -> String {
    // All interpolated fields are restricted to ASCII identifier/numeric syntax.
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{id}</string>
<key>CFBundleName</key><string>vside</string>
<key>CFBundleDisplayName</key><string>vside</string>
<key>CFBundleExecutable</key><string>vside</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconName</key><string>AppIcon</string>
<key>CFBundleIconFile</key><string>AppIcon.icns</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>{version}</string>
<key>LSMinimumSystemVersion</key><string>{minimum}</string>
<key>LSApplicationCategoryType</key><string>public.app-category.video</string>
<key>NSHighResolutionCapable</key><true/>
<key>CFBundleDocumentTypes</key><array><dict>
<key>CFBundleTypeName</key><string>VapourSynth Script</string>
<key>CFBundleTypeRole</key><string>Editor</string>
<key>LSHandlerRank</key><string>Alternate</string>
<key>LSItemContentTypes</key><array><string>io.github.vside.vpy</string></array>
</dict></array>
<key>UTImportedTypeDeclarations</key><array><dict>
<key>UTTypeIdentifier</key><string>io.github.vside.vpy</string>
<key>UTTypeDescription</key><string>VapourSynth Script</string>
<key>UTTypeConformsTo</key><array><string>public.script</string><string>public.text</string></array>
<key>UTTypeTagSpecification</key><dict><key>public.filename-extension</key><array><string>vpy</string></array></dict>
</dict></array>
</dict></plist>
"#
    )
}
