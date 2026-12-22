use gpui::{AssetSource, SharedString};
use std::borrow::Cow;

macro_rules! icons {
    ($($variant:ident => $file:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum Icon {
            $($variant),+
        }

        impl Icon {
            const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn asset_path(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("dokedu/svg/", $file, ".svg")),+
                }
            }

            pub const fn svg(self) -> &'static str {
                match self {
                    $(Self::$variant => include_str!(concat!("../../assets/dokedu/svg/", $file, ".svg"))),+
                }
            }

            fn from_path(path: &str) -> Option<Self> {
                match path {
                    $(concat!("dokedu/svg/", $file, ".svg") => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

icons! {
    Aperture => "aperture",
    ArrowRight => "arrow-right",
    ArrowUp => "arrow-up",
    ArrowUpRight => "arrow-up-right",
    Check => "check",
    ChevronDown => "chevron-down",
    ChevronLeft => "chevron-left",
    ChevronRight => "chevron-right",
    ChevronsLeftRight => "chevrons-left-right",
    ChevronsUpDown => "chevron-up-down",
    CircleCheck => "success",
    CircleStop => "circle-stop",
    ClipboardPaste => "clipboard-paste",
    Clock => "clock",
    ClockFading => "clock-fading",
    CloudDownload => "cloud-download",
    Columns2 => "columns",
    Copy => "copy",
    Cpu => "cpu",
    Download => "download",
    Expand => "expand",
    Eye => "eye",
    File => "file",
    FileImage => "file-image",
    Folder => "folder",
    FolderOpen => "folder-open",
    FolderPlus => "folder-plus",
    HardDrive => "hard-drive",
    House => "home",
    Image => "image",
    ImageOff => "image-off",
    ImagePlus => "image-plus",
    ImageUpscale => "image-upscale",
    Images => "images",
    Import => "import",
    Keyboard => "keyboard",
    ListChecks => "list-checks",
    Maximize2 => "maximize",
    Minimize => "collapse",
    Minimize2 => "minimize",
    Minus => "minus",
    Monitor => "monitor",
    Paintbrush => "paintbrush",
    PanelLeft => "sidebar",
    Plus => "plus",
    Scan => "scan",
    Search => "search",
    SeparatorVertical => "split-x",
    Settings => "settings",
    Shield => "shield",
    Sparkles => "sparkles",
    Trash => "trash",
    X => "close",
    Zap => "bolt",
}

const LICENSE_PATH: &str = "dokedu/LICENSE";

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        let bytes = match path {
            LICENSE_PATH => include_bytes!("../../assets/dokedu/LICENSE").as_slice(),
            _ => match Icon::from_path(path) {
                Some(icon) => icon.svg().as_bytes(),
                None => return Ok(None),
            },
        };
        Ok(Some(Cow::Borrowed(bytes)))
    }

    fn list(&self, prefix: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .iter()
            .map(|icon| icon.asset_path())
            .chain([LICENSE_PATH])
            .filter(|path| path.starts_with(prefix))
            .map(SharedString::from)
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::SvgRenderer;
    use std::sync::Arc;

    #[test]
    fn every_icon_renders_from_embedded_bytes() {
        let renderer = SvgRenderer::new(Arc::new(Assets));
        let paths = Assets.list("dokedu/svg/").unwrap();
        assert_eq!(paths.len(), Icon::ALL.len());
        for (&icon, path) in Icon::ALL.iter().zip(paths) {
            assert_eq!(Icon::from_path(&path), Some(icon));
            let bytes = Assets.load(&path).unwrap().unwrap();
            assert_eq!(bytes.as_ref(), icon.svg().as_bytes());
            let image = renderer.render_single_frame(&bytes, 1.).unwrap();
            let pixels = image.as_bytes(0).unwrap();
            assert!(pixels.as_chunks::<4>().0.iter().any(|p| p[3] > 0), "{path}");
        }
    }

    #[test]
    fn only_packaged_assets_are_available() {
        assert!(Assets.load(LICENSE_PATH).unwrap().is_some());
        assert!(Assets.load("dokedu/svg/unknown.svg").unwrap().is_none());
        assert!(Assets.load("../Cargo.toml").unwrap().is_none());
        assert!(Assets.list("other/").unwrap().is_empty());
    }
}
