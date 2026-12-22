#[cfg(target_os = "macos")]
mod mac;

use super::*;
use directories::UserDirs;
use gpui::{Div, ScrollStrategy, Stateful, UniformListScrollHandle, uniform_list};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pick {
    Images,
    Folder,
    Output,
    Models,
    ModelDir,
}

impl Pick {
    fn title(self) -> &'static str {
        match self {
            Self::Images => "Open images",
            Self::Folder => "Open image folder",
            Self::Output => "Select output folder",
            Self::ModelDir => "Import models folder",
            Self::Models => "Import PULSE models",
        }
    }

    fn folders(self) -> bool {
        matches!(self, Self::Folder | Self::Output | Self::ModelDir)
    }

    fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Images => upscayl_core::files::EXTENSIONS,
            Self::Models => &["safetensors"],
            _ => &[],
        }
    }

    fn allows(self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| {
                self.extensions()
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case(ext))
            })
    }
}

struct File {
    path: PathBuf,
    name: String,
    folder: bool,
    length: u64,
}

pub(super) struct Browser {
    kind: Pick,
    path: PathBuf,
    files: Vec<File>,
    selected: BTreeSet<usize>,
    cursor: Option<usize>,
    hidden: bool,
    scroll: UniformListScrollHandle,
    loading: bool,
    message: Option<String>,
    typed: String,
    entering: bool,
    creating: bool,
    matches: usize,
}

impl Browser {
    fn new(kind: Pick, path: PathBuf) -> Self {
        Self {
            kind,
            path,
            files: vec![],
            selected: BTreeSet::new(),
            cursor: None,
            scroll: UniformListScrollHandle::new(),
            loading: true,
            hidden: false,
            message: None,
            typed: String::new(),
            entering: false,
            creating: false,
            matches: 0,
        }
    }

    fn accept(&self) -> Vec<PathBuf> {
        if self.kind.folders() {
            let dir = self
                .cursor
                .and_then(|i| self.files.get(i))
                .map(|f| &f.path)
                .unwrap_or(&self.path);
            vec![dir.clone()]
        } else {
            self.selected
                .iter()
                .filter_map(|&i| self.files.get(i))
                .filter(|f| !f.folder)
                .map(|f| f.path.clone())
                .collect()
        }
    }

    fn select(&mut self, index: usize, shift: bool, toggle: bool) {
        let Some(file) = self.files.get(index) else {
            return;
        };
        self.entering = false;
        if !self.kind.folders()
            && !file.folder
            && shift
            && let Some(from) = self.cursor
        {
            self.selected
                .extend((from.min(index)..=from.max(index)).filter(|&i| !self.files[i].folder));
        } else if !file.folder && toggle {
            if !self.selected.remove(&index) {
                self.selected.insert(index);
            }
        } else {
            self.selected.clear();
            self.selected.insert(index);
        }
        self.cursor = Some(index);
        self.scroll.scroll_to_item(index, ScrollStrategy::Center);
    }
}

fn list(path: &Path, kind: Pick, hidden: bool) -> std::io::Result<(Vec<File>, usize)> {
    let mut files = vec![];
    let mut matches = 0;
    for entry in path.read_dir()? {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') && !hidden {
            continue;
        }
        let path = entry.path();
        let Ok(info) = std::fs::metadata(&path) else {
            continue;
        };
        if info.is_file()
            && match kind {
                Pick::Folder => Pick::Images.allows(&path),
                Pick::ModelDir => Pick::Models.allows(&path),
                _ => false,
            }
        {
            matches += 1;
        }
        if info.is_dir() || (info.is_file() && kind.allows(&path)) {
            files.push(File {
                path,
                name,
                folder: info.is_dir(),
                length: info.len(),
            });
        }
    }
    files.sort_by_cached_key(|entry| (!entry.folder, entry.name.to_lowercase()));
    Ok((files, matches))
}

fn new_folder(parent: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let name = name.trim();
    anyhow::ensure!(
        !name.is_empty()
            && !name.contains(['/', '\\'])
            && name != "."
            && name != ".."
            && Path::new(name).file_name() == Some(name.as_ref()),
        "Type a folder name without a path"
    );
    let path = parent.join(name);
    std::fs::create_dir(&path)?;
    Ok(path)
}

fn counted(n: usize, singular: &str) -> String {
    format!("{n} {singular}{}", if n == 1 { "" } else { "s" })
}

impl Studio {
    pub(super) fn pick(&mut self, kind: Pick, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.sheet = None;
        if cfg!(target_os = "linux") {
            self.open_browser(kind, cx);
            return;
        }
        #[cfg(target_os = "macos")]
        let prompt = mac::prompt(kind, self.picker_directory(kind));
        #[cfg(not(target_os = "macos"))]
        let prompt = {
            let paths = cx.prompt_for_paths(gpui::PathPromptOptions {
                files: !kind.folders(),
                directories: kind.folders(),
                multiple: !kind.folders(),
                prompt: Some(kind.title().into()),
            });
            async move { paths.await? }
        };
        cx.spawn(async move |this, cx| {
            let answer = prompt.await;
            let _ = this.update(cx, |s, cx| match answer {
                Ok(Some(paths)) => s.picked(kind, paths, cx),
                Ok(None) => {}
                Err(_) => s.open_browser(kind, cx),
            });
        })
        .detach();
    }

    fn picker_directory(&self, kind: Pick) -> Option<PathBuf> {
        let current = if kind == Pick::Output {
            self.prefs.output.as_ref()
        } else {
            None
        };
        current
            .cloned()
            .or_else(|| self.last_dir.clone())
            .or_else(|| {
                self.current()
                    .and_then(|item| item.path.parent().map(Path::to_owned))
            })
            .filter(|p| !p.starts_with(&self.paths.inbox))
    }

    fn open_browser(&mut self, kind: Pick, cx: &mut Context<Self>) {
        let path = self
            .picker_directory(kind)
            .filter(|p| p.is_dir())
            .or_else(|| {
                self.paths
                    .pictures
                    .is_dir()
                    .then(|| self.paths.pictures.clone())
            })
            .or_else(|| UserDirs::new().map(|u| u.home_dir().to_owned()))
            .unwrap_or_else(|| PathBuf::from("."));
        self.picker = Some(Browser::new(kind, path.clone()));
        self.browse(path, cx);
    }

    fn browse(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(p) = &mut self.picker else {
            return;
        };
        let kind = p.kind;
        let hidden = p.hidden;
        *p = Browser::new(kind, path.clone());
        p.hidden = hidden;
        let task = cx.background_executor().spawn(async move {
            let result = list(&path, kind, hidden);
            (path, result)
        });
        cx.spawn(async move |this, cx| {
            let (path, result) = task.await;
            let _ = this.update(cx, |s, cx| {
                if let Some(p) = &mut s.picker
                    && p.path == path
                    && p.kind == kind
                    && p.hidden == hidden
                {
                    p.loading = false;
                    match result {
                        Ok((files, matches)) => {
                            p.files = files;
                            p.matches = matches;
                        }
                        Err(e) => p.message = Some(format!("Cannot open folder. {e}")),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn up(&mut self, cx: &mut Context<Self>) {
        if let Some(parent) = self.picker.as_ref().and_then(|p| p.path.parent()) {
            self.browse(parent.to_owned(), cx);
        }
    }

    fn picked(&mut self, kind: Pick, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(first) = paths.first() else {
            return;
        };
        self.last_dir = first.parent().map(Path::to_owned);
        self.picker = None;
        match kind {
            Pick::Images | Pick::Folder => self.import(paths, self.batch, cx),
            Pick::Output => self.prefs.output = Some(first.clone()),
            Pick::Models | Pick::ModelDir => self.import_models(paths, cx),
        }
        self.changed(cx);
    }

    fn accept_picker(&mut self, enter: bool, cx: &mut Context<Self>) {
        let Some(p) = &mut self.picker else {
            return;
        };
        if p.creating {
            match new_folder(&p.path, &p.typed) {
                Ok(path) => self.browse(path, cx),
                Err(e) => p.message = Some(format!("Cannot create folder. {e}")),
            }
            return;
        }
        if p.entering {
            let typed = PathBuf::from(&p.typed);
            let path = if let Ok(tail) = typed.strip_prefix("~")
                && let Some(u) = UserDirs::new()
            {
                u.home_dir().join(tail)
            } else {
                p.path.join(typed)
            };
            if path.is_dir() {
                self.browse(path.canonicalize().unwrap_or(path), cx);
            } else if path.is_file() && p.kind.allows(&path) {
                let kind = p.kind;
                self.picked(kind, vec![path], cx);
            } else {
                p.message = Some("Choose an existing folder or supported file".into());
            }
            return;
        }
        if p.loading || p.message.is_some() {
            return;
        }
        if let Some(file) = p.cursor.and_then(|idx| p.files.get(idx))
            && file.folder
            && (enter || !p.kind.folders())
        {
            let path = file.path.clone();
            self.browse(path, cx);
            return;
        }
        let selection = p.accept();
        let kind = p.kind;
        self.picked(kind, selection, cx);
    }

    pub(super) fn picker_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(p) = &mut self.picker else {
            return;
        };
        let k = &event.keystroke;
        let primary = k.modifiers.control || k.modifiers.platform;
        match (primary, k.key.as_str()) {
            (_, "escape") if p.entering => {
                p.entering = false;
                p.creating = false;
                p.message = None;
            }
            (_, "escape") => self.picker = None,
            (_, "enter" | "return") => self.accept_picker(false, cx),
            (true, "l") => {
                p.creating = false;
                p.entering = true;
                p.typed.clear();
                p.message = None;
            }
            (true, "n") if k.modifiers.shift && p.kind == Pick::Output => {
                p.creating = true;
                p.entering = true;
                p.typed.clear();
                p.message = None;
            }
            (true, "v") if p.entering => {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    p.typed.push_str(text.trim());
                }
            }
            (true, "a") if p.entering => p.typed.clear(),
            (_, "backspace") if p.entering => {
                p.typed.pop();
            }
            (false, _) if p.entering => {
                if let Some(value) = &k.key_char {
                    p.typed.push_str(value);
                }
            }
            (true, "a") if !p.kind.folders() => {
                p.selected = (0..p.files.len()).filter(|&i| !p.files[i].folder).collect();
                p.cursor = p.selected.first().copied();
            }
            (_, "backspace" | "left") => self.up(cx),
            (_, "right") => self.accept_picker(true, cx),
            (_, "up" | "down") if !p.files.is_empty() => {
                let delta = if k.key == "up" { -1 } else { 1 };
                let index = p
                    .cursor
                    .map(|i| i.saturating_add_signed(delta).min(p.files.len() - 1))
                    .unwrap_or(0);
                p.select(index, k.modifiers.shift, false);
            }
            (false, "/" | "~") => {
                p.entering = true;
                p.typed = k.key.clone();
            }
            _ => {}
        }
    }

    pub(super) fn picker_view(
        &self,
        p: &Browser,
        t: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let height = (f32::from(window.viewport_size().height) - 80.).min(520.);
        let close = t
            .icon_btn("close-picker", Icon::X, "Close")
            .on_click(click(cx, |s, _, _| s.picker = None));
        let mut side = column()
            .w(px(165.))
            .h_full()
            .py(px(10.))
            .px(px(7.))
            .gap(px(2.))
            .bg(t.ink(0.035));
        let mut places = vec![];
        if let Some(dirs) = UserDirs::new() {
            places.push((Icon::House, "Home", dirs.home_dir().to_owned()));
            for (icon, label, path) in [
                (Icon::Image, "Pictures", dirs.picture_dir()),
                (Icon::Download, "Downloads", dirs.download_dir()),
                (Icon::Monitor, "Desktop", dirs.desktop_dir()),
                (Icon::File, "Documents", dirs.document_dir()),
            ] {
                if let Some(path) = path
                    && path.is_dir()
                {
                    places.push((icon, label, path.to_owned()));
                }
            }
        }
        if let Ok(path) = std::env::current_dir() {
            places.push((Icon::Folder, "Working folder", path));
        }
        if cfg!(target_family = "unix") {
            places.push((Icon::HardDrive, "Computer", PathBuf::from("/")));
        }
        for (icon, place, path) in places {
            side = side.child(
                t.menu_row(place, path == p.path)
                    .child(t.glyph(icon, 15.))
                    .child(label(place, 12.))
                    .on_click(click(cx, move |s, _, cx| s.browse(path.clone(), cx))),
            );
        }
        side = side.child(spacer()).child(
            t.menu_row("hidden", p.hidden)
                .child(t.glyph(Icon::Eye, 14.))
                .child(label("Hidden files", 12.))
                .on_click(click(cx, |s, _, cx| {
                    if let Some(p) = &mut s.picker {
                        p.hidden = !p.hidden;
                        let path = p.path.clone();
                        s.browse(path, cx);
                    }
                })),
        );
        let location = if p.creating {
            format!("New folder   {}│", p.typed)
        } else if p.entering {
            format!("{}│", p.typed)
        } else {
            p.path.to_string_lossy().into_owned()
        };
        let mut content = column()
            .flex_1()
            .min_w_0()
            .h_full()
            .gap(px(5.))
            .p(px(8.))
            .child(
                row()
                    .gap(px(4.))
                    .child(
                        t.icon_btn("up", Icon::ArrowUp, "Enclosing folder")
                            .on_click(click(cx, |s, _, cx| s.up(cx))),
                    )
                    .child(
                        t.field("path")
                            .flex_1()
                            .min_w_0()
                            .h(px(29.))
                            .when(p.entering, |b| b.border_color(t.accent))
                            .child(label(location, 12.))
                            .on_click(click(cx, |s, _, _| {
                                if let Some(p) = &mut s.picker {
                                    p.creating = false;
                                    p.entering = true;
                                    p.typed = format!("{}/", p.path.display());
                                }
                            })),
                    ),
            );
        let matches = match p.kind {
            Pick::Folder => Some(counted(p.matches, "image")),
            Pick::ModelDir => Some(counted(p.matches, "model")),
            _ => None,
        };
        if p.loading || p.files.is_empty() || p.message.is_some() || p.creating {
            let summary;
            let msg = if p.loading {
                "Reading folder…"
            } else if let Some(msg) = &p.message {
                msg.as_str()
            } else if p.creating {
                "Enter a name and press Return to create the folder"
            } else if let Some(n) = matches.as_ref() {
                summary = format!("{n} in this folder");
                &summary
            } else if p.kind.folders() {
                "No subfolders"
            } else {
                "No matching files"
            };
            content = content.child(
                row()
                    .flex_1()
                    .justify_center()
                    .child(t.small(msg.to_owned())),
            );
        } else {
            content = content.child(
                uniform_list(
                    "picker-list",
                    p.files.len(),
                    cx.processor(move |s, range: std::ops::Range<usize>, _, cx| {
                        let Some(p) = &s.picker else {
                            return vec![];
                        };
                        range
                            .filter_map(|i| {
                                let file = p.files.get(i)?;
                                let selected = p.selected.contains(&i);
                                Some(
                                    t.menu_row(("file", i), selected)
                                        .when(selected, |v| v.bg(t.accent).text_color(t.inverse))
                                        .child(t.glyph(
                                            if file.folder {
                                                Icon::Folder
                                            } else if p.kind == Pick::Models {
                                                Icon::Cpu
                                            } else {
                                                Icon::Image
                                            },
                                            15.,
                                        ))
                                        .child(label(file.name.clone(), 13.).flex_1())
                                        .when(file.folder, |r| {
                                            r.child(t.glyph(Icon::ChevronRight, 13.))
                                        })
                                        .when(!file.folder, |r| {
                                            r.child(label(bytes(file.length), 11.))
                                        })
                                        .on_click(cx.listener(move |s, e: &ClickEvent, _, cx| {
                                            cx.stop_propagation();
                                            let m = e.modifiers();
                                            if let Some(p) = &mut s.picker {
                                                p.select(i, m.shift, m.control || m.platform);
                                            }
                                            if e.click_count() >= 2 {
                                                s.accept_picker(true, cx);
                                            }
                                            cx.notify();
                                        })),
                                )
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&p.scroll)
                .flex_1()
                .min_h_0(),
            );
        }
        let count = p.selected.len();
        let footer = row()
            .flex_none()
            .h(px(55.))
            .px(px(14.))
            .gap(px(9.))
            .border_t_1()
            .border_color(t.ink(0.085))
            .child(t.small(if count > 0 {
                format!("{count} selected")
            } else if let Some(matches) = matches {
                matches
            } else {
                counted(p.files.len(), "item")
            }))
            .child(spacer())
            .when(p.kind == Pick::Output && !p.creating, |r| {
                r.child(
                    t.button("new-folder", false)
                        .child(t.glyph(Icon::FolderPlus, 15.))
                        .child("New folder")
                        .on_click(click(cx, |s, _, _| {
                            if let Some(p) = &mut s.picker {
                                p.creating = true;
                                p.entering = true;
                                p.typed.clear();
                                p.message = None;
                            }
                        })),
                )
            })
            .child(
                t.button("cancel-picker", false)
                    .child("Cancel")
                    .on_click(click(cx, |s, _, _| s.picker = None)),
            )
            .child(
                t.button("choose", true)
                    .child(if p.creating {
                        "Create"
                    } else if p.entering {
                        "Go"
                    } else if p.kind.folders() {
                        "Select folder"
                    } else {
                        "Open"
                    })
                    .when(!p.entering && !p.kind.folders() && count == 0, |b| {
                        b.opacity(0.5)
                    })
                    .on_click(click(cx, |s, _, cx| s.accept_picker(false, cx))),
            );
        let card = t
            .plate()
            .w(px(730.))
            .h(px(height))
            .child(
                row()
                    .h(px(45.))
                    .px(px(16.))
                    .justify_between()
                    .border_b_1()
                    .border_color(t.ink(0.085))
                    .child(title(p.kind.title()))
                    .child(close),
            )
            .child(row().flex_1().min_h_0().child(side).child(content))
            .child(footer);
        overlay("file-picker", card, cx, true)
    }
}

pub(super) fn overlay(
    id: &'static str,
    card: Div,
    cx: &Context<Studio>,
    picker: bool,
) -> Stateful<Div> {
    row()
        .id(id)
        .absolute()
        .inset_0()
        .justify_center()
        .bg(gpui::rgba(0x00000067))
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |s, _, _, cx| {
                if picker {
                    s.picker = None;
                } else {
                    s.sheet = None;
                }
                cx.notify();
                cx.stop_propagation();
            }),
        )
        .child(card.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_filters_cover_every_supported_image_and_only_pulse_models() {
        for ext in upscayl_core::files::EXTENSIONS {
            let path = PathBuf::from(format!("photo.{}", ext.to_ascii_uppercase()));
            assert!(Pick::Images.allows(&path));
            assert!(!Pick::Models.allows(&path));
        }
        let model = Path::new("pulse.SAFETENSORS");
        assert!(Pick::Models.allows(model));
        assert!(!Pick::Images.allows(model));
        for kind in [Pick::Output, Pick::Folder, Pick::ModelDir] {
            assert!(kind.folders());
            assert!(kind.extensions().is_empty());
        }
    }

    #[test]
    fn folder_picker_filters_files_without_hiding_folders() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("photos")).unwrap();
        for file in ["one.JPG", ".hidden.png", "two.safetensors", "readme.txt"] {
            std::fs::write(dir.path().join(file), []).unwrap();
        }
        assert_eq!(list(dir.path(), Pick::Images, false).unwrap().0.len(), 2);
        assert_eq!(list(dir.path(), Pick::Images, true).unwrap().0.len(), 3);
        assert_eq!(list(dir.path(), Pick::Output, false).unwrap().0.len(), 1);
        assert_eq!(list(dir.path(), Pick::Models, false).unwrap().0.len(), 2);
        assert_eq!(list(dir.path(), Pick::Folder, false).unwrap().1, 1);
        assert_eq!(list(dir.path(), Pick::ModelDir, false).unwrap().1, 1);
    }

    #[test]
    fn output_folder_names_cannot_escape_the_selection() {
        let dir = tempfile::tempdir().unwrap();
        for invalid in ["", "..", "a/b", "../away", "C:\\root", "."] {
            assert!(new_folder(dir.path(), invalid).is_err());
        }
        assert!(new_folder(dir.path(), "Exports").unwrap().is_dir());
        assert!(new_folder(dir.path(), "Exports").is_err());
    }
}
