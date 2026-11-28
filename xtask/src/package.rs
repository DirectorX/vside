use crate::{Result, ensure};
use std::{
    env,
    ffi::OsString,
    path::{Component, Path, PathBuf},
};

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod native;

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub struct Options {
    pub output: PathBuf,
    pub id: String,
    pub minimum: String,
    pub make_dmg: bool,
    pub layout: String,
    pub name: Option<OsString>,
}

fn setting(name: &str, default: &str) -> Result<String> {
    match env::var(name) {
        Ok(value) => Ok(value),
        Err(env::VarError::NotPresent) => Ok(default.into()),
        Err(error) => Err(error.into()),
    }
}

fn layout(value: &str) -> Result {
    ensure(
        matches!(value, "branded" | "plain"),
        "Layout must be branded or plain",
    )
}

pub fn validate_name(name: &Path) -> Result {
    let text = name.to_str().ok_or("Installer name must be UTF-8")?;
    ensure(
        name.components().count() == 1
            && matches!(name.components().next(), Some(Component::Normal(_)))
            && name.extension().is_some_and(|ext| ext == "dmg")
            && !text.contains(['\\', '\n', '\r']),
        "Installer name must be a single filename ending in .dmg",
    )
}

fn validate_id(value: &str) -> Result {
    ensure(
        value
            .split(['.', '-'])
            .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric())),
        "Invalid bundle identifier",
    )
}

pub fn validate_version(value: &str) -> Result {
    ensure(
        value
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit())),
        "Version must contain only numeric components",
    )
}

fn validate_minimum(value: &str) -> Result {
    validate_version(value)?;
    ensure(
        value.split('.').count() <= 3
            && value
                .split('.')
                .next()
                .and_then(|v| v.parse::<u32>().ok())
                .is_some_and(|v| v >= 11),
        "Minimum macOS version must be 11.0 or newer",
    )
}

fn parse(args: Vec<OsString>) -> Result<Options> {
    let create = setting("CREATE_DMG", "1")?;
    ensure(
        matches!(create.as_str(), "0" | "1"),
        "CREATE_DMG must be 0 or 1",
    )?;

    let mut opts = Options {
        output: env::var_os("OUTPUT_DIR").map_or_else(|| "dist".into(), PathBuf::from),
        id: setting("BUNDLE_ID", "io.github.vside")?,
        minimum: setting("MACOSX_DEPLOYMENT_TARGET", "11.0")?,
        make_dmg: create == "1",
        layout: setting("DMG_LAYOUT", "branded")?,
        name: None,
    };

    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        if flag == "--no-dmg" {
            opts.make_dmg = false;
            continue;
        }
        let value = args
            .next()
            .ok_or_else(|| format!("Missing value for {flag:?}"))?;
        match flag.to_str() {
            Some("--output-dir") => opts.output = value.into(),
            Some("--dmg-name") => opts.name = Some(value),
            Some("--bundle-id") => {
                opts.id = value.into_string().map_err(|_| "Bundle ID must be UTF-8")?
            }
            Some("--minimum") => {
                opts.minimum = value.into_string().map_err(|_| "Minimum must be UTF-8")?
            }
            Some("--layout") => {
                opts.layout = value.into_string().map_err(|_| "Layout must be UTF-8")?
            }
            _ => return Err(format!("Unknown package option {flag:?}").into()),
        }
    }

    validate_id(&opts.id)?;
    validate_minimum(&opts.minimum)?;
    layout(&opts.layout)?;
    if let Some(name) = &opts.name {
        validate_name(Path::new(name))?;
    }

    Ok(opts)
}

pub fn build(args: Vec<OsString>) -> Result {
    let opts = parse(args)?;
    #[cfg(target_os = "macos")]
    {
        native::build(opts)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = opts;
        Err("macOS packaging requires macOS and full Xcode".into())
    }
}

pub fn dmg(args: Vec<OsString>) -> Result {
    ensure(
        args.len() == 2 || args.len() == 4 && args[2] == "--layout",
        "Usage: cargo xtask dmg APP DEST.dmg [--layout branded|plain]",
    )?;

    let selected = if args.len() == 4 {
        args[3].to_str().ok_or("Layout must be UTF-8")?.to_owned()
    } else {
        setting("DMG_LAYOUT", "branded")?
    };

    layout(&selected)?;
    let destination = PathBuf::from(&args[1]);
    validate_name(Path::new(
        destination
            .file_name()
            .ok_or("Missing installer filename")?,
    ))?;

    #[cfg(target_os = "macos")]
    {
        native::dmg(Path::new(&args[0]), &destination, &selected)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("DMG creation requires macOS".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_packaging_inputs() {
        for value in ["", "../app", "io..vside", "bad<&id"] {
            assert!(validate_id(value).is_err());
        }

        for value in ["", "10.15", "11.0.0.1", "11;rm", "99999999999999999"] {
            assert!(validate_minimum(value).is_err());
        }

        for value in ["11", "11.0", "26.1.0"] {
            validate_minimum(value).unwrap();
        }

        for value in ["../x.dmg", "/tmp/x.dmg", "x.zip", "x\n.dmg", "x\\y.dmg"] {
            assert!(validate_name(Path::new(value)).is_err());
        }

        validate_name(Path::new("vside installer.dmg")).unwrap();
    }

    #[test]
    fn runner_must_remain_dependency_free() {
        assert_eq!(
            include_str!("../Cargo.lock").matches("[[package]]").count(),
            1
        );
    }
}
