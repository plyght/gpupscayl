use anyhow::{Context, Result, ensure};
use std::path::Path;

pub(super) const ID: &str = "org.upscayl.GPUI";

const TYPES: [(&str, &str, &str); 6] = [
    ("JPEG", "public.jpeg", "image/jpeg"),
    ("PNG", "public.png", "image/png"),
    ("TIFF", "public.tiff", "image/tiff"),
    ("GIF", "com.compuserve.gif", "image/gif"),
    ("BMP", "com.microsoft.bmp", "image/bmp"),
    ("WebP", "org.webmproject.webp", "image/webp"),
];

pub(super) fn plist() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let apple_images = [
        ("HEIC", "public.heic", "image/heic"),
        ("HEIF", "public.heif", "image/heif"),
        ("AVIF", "public.avif", "image/avif"),
    ];
    let documents: String = TYPES
        .iter()
        .chain(&apple_images)
        .map(|(name, uti, _)| {
            format!(
                "<dict>
<key>CFBundleTypeName</key><string>{name} image</string>
<key>LSItemContentTypes</key><array><string>{uti}</string></array>
<key>CFBundleTypeRole</key><string>Viewer</string>
<key>LSHandlerRank</key><string>Alternate</string>
</dict>\n"
            )
        })
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
<key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
<key>CFBundleIdentifier</key><string>{ID}</string>
<key>CFBundleName</key><string>Upscayl</string>
<key>CFBundleDisplayName</key><string>Upscayl</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleDevelopmentRegion</key><string>en</string>
<key>CFBundleExecutable</key><string>Upscayl</string>
<key>CFBundleIconFile</key><string>Upscayl.icns</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
<key>CFBundleVersion</key><string>{version}</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>LSApplicationCategoryType</key><string>public.app-category.photography</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSPrincipalClass</key><string>NSApplication</string>
<key>CFBundleDocumentTypes</key><array>
{documents}</array>
</dict>
</plist>
"#
    )
}

pub(super) fn desktop(dir: &Path) -> Result<String> {
    let path = dir
        .to_str()
        .context("The desktop launcher needs a UTF-8 bundle path")?;
    ensure!(
        !path.chars().any(char::is_control),
        "Invalid control character in the bundle path"
    );
    let mut quoted = String::new();
    for c in path.chars() {
        if matches!(c, '\\' | '"' | '`' | '$') {
            quoted.push('\\');
        } else if c == '%' {
            quoted.push('%');
        }
        quoted.push(c);
    }
    let directory = quoted.replace('\\', "\\\\");
    let command = if path.contains(['%', '=']) {
        format!(r#"/usr/bin/env -C "{directory}" ./upscayl"#)
    } else {
        format!(r#""{directory}/upscayl""#)
    };
    let icon = path.replace('\\', "\\\\");
    let types: String = TYPES
        .iter()
        .map(|(_, _, mime)| format!("{mime};"))
        .collect();
    Ok(format!(
        r#"[Desktop Entry]
Type=Application
Name=Upscayl
Comment=Upscale images locally
Exec={command} %F
Icon={icon}/{ID}.png
Terminal=false
Categories=Graphics;Photography;
MimeType={types}
StartupWMClass={ID}
"#
    ))
}
