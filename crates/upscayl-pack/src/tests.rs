use super::*;

#[test]
fn packaging_options_are_independent_and_reject_invalid_flags() {
    let parse = |flags: &[&str]| Options::parse(flags.iter().map(OsString::from));
    for (flags, no_build, with_models) in [
        (&[][..], false, false),
        (&["--no-build"], true, false),
        (&["--with-models"], false, true),
        (&["--no-build", "--with-models"], true, true),
        (&["--with-models", "--no-build"], true, true),
    ] {
        assert_eq!(
            parse(flags).unwrap(),
            Some(Options {
                no_build,
                with_models
            })
        );
    }
    assert_eq!(parse(&["-h"]).unwrap(), None);
    assert_eq!(parse(&["--with-models", "--help"]).unwrap(), None);
    assert!(parse(&["--unknown"]).is_err());
    assert!(parse(&["--with-models", "--with-models"]).is_err());
    assert!(parse(&["--no-build", "--no-build"]).is_err());
}

#[test]
fn offline_packages_have_their_own_root_and_host_specific_model_directory() -> Result<()> {
    let target = tempfile::tempdir()?;
    let root = target.path().canonicalize()?;
    let offline = bundle_root(&root, true)?;
    assert_eq!(offline, root.join("bundle-offline"));
    assert!(!root.join("bundle").exists());
    assert_eq!(bundle_root(&root, false)?, root.join("bundle"));
    let app = offline.join("Upscayl.app");
    assert_eq!(
        Host::Mac.models(&app),
        app.join("Contents/Resources/Models")
    );
    let app = offline.join("Upscayl");
    for host in [Host::Linux, Host::Windows] {
        assert_eq!(host.models(&app), app.join("Models"));
    }
    Ok(())
}

#[test]
fn repackaging_keeps_unrelated_files_inside_model_directories() -> Result<()> {
    let target = tempfile::tempdir()?;
    let root = bundle_root(target.path(), true)?;
    let old = root.join("Upscayl");
    let stage = tempfile::tempdir_in(&root)?;
    let new = stage.path().join("Upscayl");
    for bundle in [&old, &new] {
        fs::create_dir_all(Host::Linux.models(bundle))?;
    }
    let image = old.join("Models/saved.png");
    icon::render(32).save(&image)?;
    assert!(publish(stage, &new, &old).is_err());
    assert_eq!(image::image_dimensions(image)?, (32, 32));
    assert_eq!(fs::read_dir(root)?.count(), 1);
    Ok(())
}

#[cfg(unix)]
#[test]
fn only_staged_pulse_resources_become_readable_by_other_accounts() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let dir = tempfile::tempdir()?;
    let cache = dir.path().join("cache");
    let staged = Host::Mac.models(&dir.path().join("Upscayl.app"));
    fs::create_dir(&cache)?;
    fs::create_dir_all(&staged)?;
    let private = cache.join("2x_pulse.safetensors");
    fs::File::create(&private)?.set_permissions(fs::Permissions::from_mode(0o600))?;
    let resources = [
        "LICENSE",
        "ATTRIBUTION.md",
        "2x_pulse.safetensors",
        "4x_pulse.safetensors",
        "2x_pulse_fast.safetensors",
        "4x_pulse_fast.safetensors",
    ];
    for name in resources {
        fs::copy(&private, staged.join(name))?;
    }
    let unrelated = staged.join("custom.safetensors");
    fs::copy(&private, &unrelated)?;
    let mode =
        |path: &Path| -> Result<u32> { Ok(fs::metadata(path)?.permissions().mode() & 0o7777) };
    make_pulse_readable(&staged)?;
    for name in resources {
        assert_eq!(mode(&staged.join(name))?, 0o644);
    }
    assert_eq!(mode(&unrelated)?, 0o600);
    assert_eq!(mode(&private)?, 0o600);

    let weight = staged.join("2x_pulse.safetensors");
    fs::remove_file(&weight)?;
    symlink(&private, &weight)?;
    assert!(make_pulse_readable(&staged).is_err());
    assert_eq!(mode(&private)?, 0o600);
    fs::remove_file(&weight)?;
    fs::hard_link(&private, &weight)?;
    assert!(make_pulse_readable(&staged).is_err());
    assert_eq!(mode(&private)?, 0o600);
    Ok(())
}

#[test]
fn precompiles_shaders_only_for_macs_with_the_metal_toolchain() {
    for host in [Host::Mac, Host::Linux, Host::Windows] {
        for compiler in [false, true] {
            let command = release_build(host, Path::new("app"), Path::new("target"), compiler);
            assert_eq!(
                command.get_args().any(|arg| arg == "--no-default-features"),
                host == Host::Mac && compiler
            );
            assert_eq!(
                command.get_envs().any(|(key, value)| {
                    key == "MACOSX_DEPLOYMENT_TARGET" && value == Some("14.0".as_ref())
                }),
                host == Host::Mac
            );
            assert!(command.get_args().any(|arg| arg == "--locked"));
            assert!(command.get_args().any(|arg| arg == "--release"));
        }
    }
}

#[test]
fn associations_are_alternate_viewers() {
    let plist = metadata::plist();
    assert!(plist.contains("<key>CFBundleExecutable</key><string>Upscayl</string>"));
    assert!(plist.contains("<key>CFBundleIdentifier</key><string>org.upscayl.GPUI</string>"));
    assert!(plist.contains("<key>LSMinimumSystemVersion</key><string>14.0</string>"));
    assert_eq!(plist.matches("<string>Viewer</string>").count(), 9);
    assert_eq!(plist.matches("<string>Alternate</string>").count(), 9);
    for name in [
        "public.jpeg",
        "public.png",
        "public.tiff",
        "com.compuserve.gif",
        "com.microsoft.bmp",
        "org.webmproject.webp",
        "public.heic",
        "public.heif",
        "public.avif",
    ] {
        assert!(plist.contains(&format!("<string>{name}</string>")));
    }
}

#[test]
fn launcher_quotes_paths_and_accepts_multiple_images() {
    let plain = metadata::desktop(Path::new("/tmp/My App")).unwrap();
    assert!(!plain.contains("image/heic"));
    assert!(plain.contains("Exec=\"/tmp/My App/upscayl\" %F\n"));
    let desktop = metadata::desktop(Path::new("/tmp/scale=50% off/Upscayl")).unwrap();
    assert!(
        desktop.contains("Exec=/usr/bin/env -C \"/tmp/scale=50%% off/Upscayl\" ./upscayl %F\n")
    );
    assert!(desktop.contains("Icon=/tmp/scale=50% off/Upscayl/org.upscayl.GPUI.png\n"));
    assert!(
        desktop
            .contains("MimeType=image/jpeg;image/png;image/tiff;image/gif;image/bmp;image/webp;")
    );
    assert!(metadata::desktop(Path::new("/tmp/line\nbreak")).is_err());
}

#[test]
fn mark_scales_from_toolbar_to_retina() {
    for size in [16, 32, 128, 512] {
        let pixels = icon::render(size);
        assert_eq!(pixels.dimensions(), (size, size));
        assert_eq!(pixels.get_pixel(0, 0)[3], 0);
        let blue = pixels.get_pixel(size / 3, size / 4);
        assert_eq!(blue[3], 255);
        assert!(blue[2] > blue[0]);
        let arrow = pixels.get_pixel(size * 5 / 8, size * 3 / 8 - 1);
        assert!(arrow[2] < 110);
    }
}

#[test]
fn native_icons_have_complete_size_sets() {
    let dir = tempfile::tempdir().unwrap();
    let set = dir.path().join("Upscayl.iconset");
    icon::iconset(&set).unwrap();
    assert_eq!(fs::read_dir(&set).unwrap().count(), 10);
    assert_eq!(
        image::image_dimensions(set.join("icon_512x512@2x.png")).unwrap(),
        (1024, 1024)
    );
    let ico = dir.path().join("Upscayl.ico");
    icon::windows(&ico).unwrap();
    assert_eq!(&fs::read(&ico).unwrap()[..6], &[0, 0, 1, 0, 7, 0]);
    assert_eq!(image::image_dimensions(&ico).unwrap(), (256, 256));
}

fn existing_release() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("release")).unwrap();
    fs::copy(
        env::current_exe().unwrap(),
        dir.path().join("release/upscayl"),
    )
    .unwrap();
    dir
}

#[test]
fn repackaging_preserves_unrelated_files_and_prior_releases() {
    let dir = existing_release();
    let output = package(dir.path(), Host::Linux, false).unwrap();
    assert!(!output.join("Models").exists());
    assert!(!dir.path().join("bundle-offline").exists());
    let launcher = output.join("org.upscayl.GPUI.desktop");
    let original = fs::read(&launcher).unwrap();
    fs::write(&launcher, b"").unwrap();
    assert_eq!(package(dir.path(), Host::Linux, false).unwrap(), output);
    assert_eq!(fs::read(&launcher).unwrap(), original);
    let exported = output.join("saved.png");
    fs::copy(output.join("org.upscayl.GPUI.png"), &exported).unwrap();
    assert!(package(dir.path(), Host::Linux, false).is_err());
    assert_eq!(image::image_dimensions(exported).unwrap(), (512, 512));
    assert_eq!(fs::read(launcher).unwrap(), original);
    assert_eq!(fs::read_dir(dir.path().join("bundle")).unwrap().count(), 1);
}

#[cfg(unix)]
#[test]
fn a_redirected_bundle_cannot_replace_another_folder() {
    use std::os::unix::fs::symlink;
    let dir = existing_release();
    let elsewhere = tempfile::tempdir().unwrap();
    for (root, with_models) in [("bundle", false), ("bundle-offline", true)] {
        symlink(elsewhere.path(), dir.path().join(root)).unwrap();
        assert!(bundle_root(dir.path(), with_models).is_err());
    }
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn published_mac_bundles_keep_their_local_signature() {
    let dir = existing_release();
    for _ in 0..2 {
        let app = package(dir.path(), Host::Mac, false).unwrap();
        let contents = app.join("Contents");
        assert!(contents.join("MacOS/Upscayl").is_file());
        assert!(contents.join("Resources/Upscayl.icns").is_file());
        assert_eq!(
            fs::read_to_string(contents.join("Info.plist")).unwrap(),
            metadata::plist()
        );
        run(Command::new("/usr/bin/codesign")
            .args(["--verify", "--strict", "--deep"])
            .arg(app))
        .unwrap();
    }
}

#[cfg(windows)]
#[test]
fn windows_keeps_the_executable_and_icon_together() {
    let dir = existing_release();
    let source = dir.path().join("release/upscayl.exe");
    fs::rename(dir.path().join("release/upscayl"), &source).unwrap();
    let output = package(dir.path(), Host::Windows, false).unwrap();
    assert_eq!(
        fs::metadata(output.join("Upscayl.exe")).unwrap().len(),
        fs::metadata(source).unwrap().len()
    );
    assert_eq!(
        image::image_dimensions(output.join("Upscayl.ico")).unwrap(),
        (256, 256)
    );
}
