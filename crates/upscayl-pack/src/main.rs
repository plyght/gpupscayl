mod icon;
mod metadata;

#[cfg(test)]
mod tests;

use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

#[derive(Clone, Copy, PartialEq)]
enum Host {
    Mac,
    Linux,
    Windows,
}

impl Host {
    fn current() -> Result<Self> {
        match env::consts::OS {
            "macos" => Ok(Self::Mac),
            "linux" => Ok(Self::Linux),
            "windows" => Ok(Self::Windows),
            other => bail!("Packaging is unavailable on {other}"),
        }
    }

    fn models(self, bundle: &Path) -> PathBuf {
        match self {
            Self::Mac => bundle.join("Contents/Resources/Models"),
            Self::Linux | Self::Windows => bundle.join("Models"),
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Options {
    no_build: bool,
    with_models: bool,
}

impl Options {
    fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<Self>> {
        let mut options = Self::default();
        for flag in args {
            match flag.to_str() {
                Some("--no-build") if !options.no_build => options.no_build = true,
                Some("--with-models") if !options.with_models => options.with_models = true,
                Some("-h" | "--help") => return Ok(None),
                _ => bail!(
                    "Unknown or repeated option {}. Run cargo bundle --help.",
                    flag.display()
                ),
            }
        }
        Ok(Some(options))
    }
}

fn main() -> Result<()> {
    let Some(options) = Options::parse(env::args_os().skip(1))? else {
        println!("cargo bundle [--no-build] [--with-models]");
        println!("Build and package Upscayl for this computer in target/bundle.");
        println!("  --no-build     Package an existing release.");
        println!("  --with-models  Download and package PULSE models in target/bundle-offline.");
        return Ok(());
    };
    let host = Host::current()?;
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .context("Cannot locate the workspace")?;
    let target = env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("target"));
    let target = std::path::absolute(target)?;
    if !options.no_build {
        let precompile = host == Host::Mac && metal_toolchain().unwrap_or(false);
        run(&mut release_build(host, workspace, &target, precompile))?;
    }
    let path = package(&target, host, options.with_models)?;
    println!("{}", path.display());
    Ok(())
}

fn metal_toolchain() -> std::io::Result<bool> {
    let dir = tempfile::tempdir()?;
    let sdk = env::var_os("SDKROOT").unwrap_or_else(|| "macosx".into());
    fs::write(
        dir.path().join("probe.metal"),
        "kernel void probe(device float *pixel [[buffer(0)]]) { *pixel = 1.0f; }",
    )?;
    let compile = |args: &[&str]| {
        Command::new("/usr/bin/xcrun")
            .current_dir(dir.path())
            .arg("-sdk")
            .arg(&sdk)
            .args(args)
            .output()
            .map(|output| output.status.success())
    };
    Ok(compile(&[
        "metal",
        "-gline-tables-only",
        "-mmacosx-version-min=12.0",
        "-MO",
        "-c",
        "probe.metal",
        "-o",
        "probe.air",
    ])? && compile(&["metallib", "probe.air", "-o", "probe.metallib"])?
        && dir.path().join("probe.metallib").metadata()?.len() > 0)
}

fn release_build(host: Host, workspace: &Path, target: &Path, precompile: bool) -> Command {
    let mut cargo = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cargo
        .current_dir(workspace)
        .args(["build", "--release", "--locked", "-p", "upscayl"])
        .env("CARGO_TARGET_DIR", target);
    if host == Host::Mac {
        cargo.env("MACOSX_DEPLOYMENT_TARGET", "14.0");
        if precompile {
            eprintln!("Building with precompiled Metal shaders");
            cargo.arg("--no-default-features");
        } else {
            eprintln!("Metal compiler unavailable. GPUI will compile shaders at launch.");
        }
    }
    cargo
}

fn run(command: &mut Command) -> Result<()> {
    let tool = command.get_program().to_owned();
    let status = command
        .status()
        .with_context(|| format!("Could not run {}", tool.display()))?;
    ensure!(status.success(), "{} exited with {status}", tool.display());
    Ok(())
}

fn executable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    ensure!(
        fs::metadata(path)?.len() > 0,
        "Empty file at {}",
        path.display()
    );
    Ok(())
}

#[cfg(unix)]
fn make_pulse_readable(folder: &Path) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use upscayl_models::Model;

    ensure!(
        fs::symlink_metadata(folder)?.is_dir(),
        "Expected a model staging directory at {}",
        folder.display()
    );
    let weights = upscayl_models::variants()
        .filter(|(model, _)| matches!(model, Model::Clean | Model::Fast))
        .filter_map(|(model, small)| model.artifact(small).map(|file| file.filename));
    for name in ["LICENSE", "ATTRIBUTION.md"].into_iter().chain(weights) {
        let path = folder.join(name);
        let staged = fs::symlink_metadata(&path)?;
        ensure!(
            staged.is_file() && staged.nlink() == 1,
            "Invalid staged model resource {name}"
        );
        let file = fs::File::open(&path)?;
        let opened = file.metadata()?;
        ensure!(
            staged.dev() == opened.dev() && staged.ino() == opened.ino() && opened.nlink() == 1,
            "Staged model resource {name} changed"
        );
        file.set_permissions(fs::Permissions::from_mode(0o644))?;
    }
    Ok(())
}

fn macos(stage: &Path, bundle: &Path) -> Result<()> {
    let contents = bundle.join("Contents");
    let resources = contents.join("Resources");
    fs::create_dir_all(&resources)?;
    let info = contents.join("Info.plist");
    fs::write(&info, metadata::plist())?;
    run(Command::new("/usr/bin/plutil").arg("-lint").arg(info))?;
    let set = stage.join("Upscayl.iconset");
    icon::iconset(&set)?;
    run(Command::new("/usr/bin/iconutil")
        .args(["-c", "icns", "-o"])
        .arg(resources.join("Upscayl.icns"))
        .arg(set))?;
    run(Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-", "--timestamp=none"])
        .arg(bundle))?;
    run(Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict", "--deep"])
        .arg(bundle))
}

fn bundle_root(target: &Path, with_models: bool) -> Result<PathBuf> {
    let root = target.canonicalize()?.join(if with_models {
        "bundle-offline"
    } else {
        "bundle"
    });
    if let Err(error) = fs::create_dir(&root)
        && error.kind() != ErrorKind::AlreadyExists
    {
        return Err(error.into());
    }
    ensure!(
        fs::symlink_metadata(&root)?.is_dir(),
        "Expected a directory at {}",
        root.display()
    );
    Ok(root)
}

fn package(target: &Path, host: Host, with_models: bool) -> Result<PathBuf> {
    let binary = if host == Host::Windows {
        "upscayl.exe"
    } else {
        "upscayl"
    };
    let source = target.join("release").join(binary);
    let info = fs::symlink_metadata(&source).with_context(|| {
        format!(
            "Cannot open {}. Run cargo bundle to build it.",
            source.display()
        )
    })?;
    ensure!(
        info.is_file() && info.len() > 0,
        "Invalid release binary at {}",
        source.display()
    );
    let root = bundle_root(target, with_models)?;
    let name = if host == Host::Mac {
        "Upscayl.app"
    } else {
        "Upscayl"
    };
    let destination = root.join(name);
    let stage = tempfile::Builder::new()
        .prefix(".upscayl-")
        .tempdir_in(&root)?;
    let bundle = stage.path().join(name);
    let program = match host {
        Host::Mac => bundle.join("Contents/MacOS/Upscayl"),
        Host::Windows => bundle.join("Upscayl.exe"),
        Host::Linux => bundle.join("upscayl"),
    };
    fs::create_dir_all(program.parent().context("Missing program directory")?)?;
    fs::copy(&source, &program)
        .with_context(|| format!("Could not package {}", source.display()))?;
    executable(&program)?;
    if with_models {
        let models = host.models(&bundle);
        fs::create_dir_all(&models)?;
        upscayl_models::package_pulse(&models).context("Could not bundle PULSE models")?;
        #[cfg(unix)]
        make_pulse_readable(&models)?;
    }
    match host {
        Host::Mac => macos(stage.path(), &bundle)?,
        Host::Linux => {
            let launcher = bundle.join(format!("{}.desktop", metadata::ID));
            fs::write(&launcher, metadata::desktop(&destination)?)?;
            executable(&launcher)?;
            icon::render(512).save(bundle.join(format!("{}.png", metadata::ID)))?;
        }
        Host::Windows => icon::windows(&bundle.join("Upscayl.ico"))?,
    }
    publish(stage, &bundle, &destination)?;
    Ok(destination)
}

fn same_layout(old: &Path, new: &Path) -> Result<bool> {
    let previous = fs::symlink_metadata(old)?;
    if previous.is_symlink() || previous.file_type() != fs::symlink_metadata(new)?.file_type() {
        return Ok(false);
    }
    if previous.is_file() {
        return Ok(true);
    }
    let names = |dir: &Path| {
        fs::read_dir(dir)?
            .map(|entry| entry.map(|file| file.file_name()))
            .collect::<std::io::Result<BTreeSet<OsString>>>()
    };
    let files = names(old)?;
    if files != names(new)? {
        return Ok(false);
    }
    for file in files {
        if !same_layout(&old.join(&file), &new.join(&file))? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn publish(stage: TempDir, bundle: &Path, destination: &Path) -> Result<()> {
    let backup = stage.path().join("previous");
    let replace = destination.try_exists()? || destination.is_symlink();
    if replace {
        ensure!(
            same_layout(destination, bundle)?,
            "The existing bundle at {} has different files. Move it aside to keep those files safe.",
            destination.display()
        );
        fs::rename(destination, &backup)?;
    }
    if let Err(error) = fs::rename(bundle, destination) {
        if replace && fs::rename(&backup, destination).is_err() {
            let previous = stage.keep().join("previous");
            bail!(
                "Packaging failed ({error}). The previous bundle is safe at {}",
                previous.display()
            );
        }
        return Err(error.into());
    }
    Ok(())
}
