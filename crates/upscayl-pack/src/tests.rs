use super::*;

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
    let output = package(dir.path(), Host::Linux).unwrap();
    let launcher = output.join("org.upscayl.GPUI.desktop");
    let original = fs::read(&launcher).unwrap();
    fs::write(&launcher, b"").unwrap();
    assert_eq!(package(dir.path(), Host::Linux).unwrap(), output);
    assert_eq!(fs::read(&launcher).unwrap(), original);
    let exported = output.join("saved.png");
    fs::copy(output.join("org.upscayl.GPUI.png"), &exported).unwrap();
    assert!(package(dir.path(), Host::Linux).is_err());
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
    symlink(elsewhere.path(), dir.path().join("bundle")).unwrap();
    assert!(package(dir.path(), Host::Linux).is_err());
    assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn published_mac_bundles_keep_their_local_signature() {
    let dir = existing_release();
    for _ in 0..2 {
        let app = package(dir.path(), Host::Mac).unwrap();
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
    let output = package(dir.path(), Host::Windows).unwrap();
    assert_eq!(
        fs::metadata(output.join("Upscayl.exe")).unwrap().len(),
        fs::metadata(source).unwrap().len()
    );
    assert_eq!(
        image::image_dimensions(output.join("Upscayl.ico")).unwrap(),
        (256, 256)
    );
}
