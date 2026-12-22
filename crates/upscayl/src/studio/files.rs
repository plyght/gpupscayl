use super::*;
use anyhow::{Context as _, Result, ensure};
use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
use image::{DynamicImage, Frame, RgbaImage};
use std::collections::HashSet;
use upscayl_core::files as io;
use upscayl_models::Model;

pub(super) fn picture(mut data: RgbaImage) -> Picture {
    for pixel in data.as_mut().as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new([Frame::new(data)]))
}

struct Preview {
    picture: Picture,
    thumb: Picture,
    size: Dimensions,
    bytes: u64,
    transparent: bool,
}

fn preview(path: &Path) -> Result<Preview> {
    let size = io::inspect(path)?;
    let data = io::preview(path, 4096)?;
    let transparent = data.as_raw().as_chunks::<4>().0.iter().any(|p| p[3] < 255);
    let (picture, thumb) = if data.width().max(data.height()) > 128 {
        let original = DynamicImage::ImageRgba8(data);
        let thumb = original.thumbnail(128, 128).into_rgba8();
        (picture(original.into_rgba8()), picture(thumb))
    } else {
        let image = picture(data);
        (image.clone(), image)
    };
    Ok(Preview {
        picture,
        thumb,
        size,
        bytes: path.metadata()?.len(),
        transparent,
    })
}

impl Studio {
    pub(super) fn use_sample(&mut self, cx: &mut Context<Self>) {
        match self.paths.sample() {
            Ok(path) => self.open_import(Entry::new(path), cx),
            Err(e) => self.error(format!("Cannot open sample. {e:#}"), cx),
        }
    }

    fn open_import(&mut self, entry: Entry, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.sheet = None;
        if !self.batch {
            self.clear(cx);
        } else if let Some(i) = self.entries.iter().position(|e| e.path == entry.path) {
            self.select(i, cx);
            return;
        }
        self.entries.push(entry);
        self.select(self.entries.len() - 1, cx);
    }

    pub(super) fn import(&mut self, paths: Vec<PathBuf>, append: bool, cx: &mut Context<Self>) {
        if self.busy() || paths.is_empty() {
            return;
        }
        self.sheet = None;
        self.loading = true;
        let recursive = self.prefs.recursive;
        let task = cx.background_executor().spawn(async move {
            let folder = paths.iter().any(|p| p.is_dir());
            let images = io::inputs(&paths, recursive)?;
            Ok::<_, anyhow::Error>((images, folder))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.loading = false;
                let (images, folder) = match result {
                    Ok(images) => images,
                    Err(e) => return s.error(format!("Cannot open selection. {e:#}"), cx),
                };
                if !append {
                    s.clear(cx);
                }
                let mut existing: HashSet<_> = s.entries.iter().map(|e| e.path.clone()).collect();
                let old = s.entries.len();
                let batch = folder || images.len() > 1 || append;
                for path in images {
                    if existing.insert(path.clone()) {
                        s.entries.push(Entry::new(path));
                    }
                }
                s.batch = batch;
                if old == s.entries.len() {
                    s.toast("Already in the queue", cx);
                } else {
                    s.selected = old;
                    for entry in s.entries.iter().skip(old).take(18).rev() {
                        if !entry.path.starts_with(&s.paths.inbox) {
                            s.prefs.remember(&entry.path);
                        }
                    }
                    s.select(old, cx);
                }
                s.changed(cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn import_models(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.busy() || paths.is_empty() {
            return;
        }
        self.loading = true;
        let task = cx.background_executor().spawn(async move {
            let mut models = vec![];
            let mut error = None;
            for path in paths {
                let files = if path.is_dir() {
                    path.read_dir()?
                        .filter_map(Result::ok)
                        .map(|f| f.path())
                        .filter(|p| {
                            p.extension()
                                .is_some_and(|ext| ext.eq_ignore_ascii_case("safetensors"))
                        })
                        .take(64)
                        .collect()
                } else {
                    vec![path]
                };
                for file in files {
                    match upscayl_core::validate_model(&file) {
                        Ok(_) => models.push(file.canonicalize()?),
                        Err(e) => error = Some(e),
                    }
                    if models.len() >= 64 {
                        break;
                    }
                }
            }
            if models.is_empty()
                && let Some(e) = error
            {
                return Err(e);
            }
            ensure!(
                !models.is_empty(),
                "Select 2× or 4× PULSE .safetensors weights"
            );
            models.sort();
            models.dedup();
            Ok::<_, anyhow::Error>(models)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.loading = false;
                match result {
                    Ok(models) => {
                        let count = models.len();
                        s.prefs.options.model = Model::Custom(models[0].clone());
                        for model in models.into_iter().rev() {
                            s.prefs.custom_models.retain(|p| p != &model);
                            s.prefs.custom_models.insert(0, model);
                        }
                        s.prefs.custom_models.truncate(64);
                        s.refresh_models(cx);
                        s.sheet = None;
                        s.toast(
                            format!(
                                "Added {count} PULSE model{}",
                                if count == 1 { "" } else { "s" }
                            ),
                            cx,
                        );
                        s.changed(cx);
                    }
                    Err(e) => s.error(format!("{e:#}"), cx),
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn navigate(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.entries.len() <= 1 {
            return;
        }
        let index = self
            .selected
            .saturating_add_signed(delta)
            .min(self.entries.len() - 1);
        if index != self.selected {
            self.select(index, cx);
        }
    }

    pub(super) fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.entries.len() {
            return;
        }
        self.selected = index;
        self.revisions += 1;
        let revision = self.revisions;
        self.viewer.release(cx);
        self.viewer.reset();
        self.viewer.split = 0.5;
        self.viewer.view = View::Compare;
        self.viewer.error = None;
        let path = self.entries[index].path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { preview(&path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                if s.revisions != revision {
                    return;
                }
                match result {
                    Ok(preview) => {
                        let entry = &mut s.entries[index];
                        entry.size = Some(preview.size);
                        entry.bytes = preview.bytes;
                        if entry.thumbnail.is_none() {
                            entry.thumbnail = Some(preview.thumb);
                        }
                        s.viewer.transparent = preview.transparent;
                        s.viewer.original = Some(preview.picture);
                    }
                    Err(e) => s.viewer.error = Some(format!("{e:#}")),
                }
                cx.notify();
            });
        })
        .detach();
        self.load_result(cx);
        if self.batch {
            self.thumbnails(cx);
        }
        cx.notify();
    }

    pub(super) fn load_result(&mut self, cx: &mut Context<Self>) {
        let Some(export) = self.export() else {
            return;
        };
        let path = export.path.clone();
        let revision = self.revisions;
        let task = cx.background_executor().spawn(async move {
            let result = io::preview(&path, 4096).map(picture);
            (path, result)
        });
        cx.spawn(async move |this, cx| {
            let (path, result) = task.await;
            let _ = this.update(cx, |s, cx| {
                if revision != s.revisions || s.export().is_none_or(|e| e.path != path) {
                    return;
                }
                match result {
                    Ok(image) => {
                        s.viewer.clear_detail(cx);
                        if let Some(old) = s.viewer.result.replace(image) {
                            cx.drop_image(old, None);
                        }
                        s.viewer.view = View::Compare;
                    }
                    Err(e) => s.error(format!("Cannot read exported image. {e:#}"), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn thumbnails(&mut self, cx: &mut Context<Self>) {
        let start = self.selected.saturating_sub(10);
        let end = (self.selected + 11).min(self.entries.len());
        let mut pending = vec![];
        for (i, entry) in self.entries.iter_mut().enumerate() {
            if (start..end).contains(&i) {
                if i != self.selected && entry.thumbnail.is_none() {
                    pending.push((i, entry.path.clone()));
                }
            } else if let Some(pic) = entry.thumbnail.take() {
                cx.drop_image(pic, None);
            }
        }
        let revision = self.revisions;
        cx.spawn(async move |this, cx| {
            for (i, path) in pending {
                let thumb = cx
                    .background_executor()
                    .spawn(async move { io::preview(&path, 128).map(picture) })
                    .await;
                let valid = this.update(cx, |s, cx| {
                    if s.revisions != revision {
                        return false;
                    }
                    if let Ok(image) = thumb {
                        s.entries[i].thumbnail = Some(image);
                        cx.notify();
                    }
                    true
                });
                if !valid.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn remove(&mut self, cx: &mut Context<Self>) {
        if self.entries.is_empty() || self.busy() {
            return;
        }
        let item = self.entries.remove(self.selected);
        if let Some(pic) = item.thumbnail {
            cx.drop_image(pic, None);
        }
        if self.entries.is_empty() {
            self.clear(cx);
        } else {
            self.select(self.selected.min(self.entries.len() - 1), cx);
        }
    }

    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.revisions += 1;
        self.selected = 0;
        self.viewer.release(cx);
        self.viewer = Viewer::default();
        for entry in self.entries.drain(..) {
            if let Some(pic) = entry.thumbnail {
                cx.drop_image(pic, None);
            }
        }
        cx.notify();
    }

    pub(super) fn switch_mode(&mut self, batch: bool, cx: &mut Context<Self>) {
        if self.busy() || self.batch == batch {
            return;
        }
        self.batch = batch;
        if !batch && self.entries.len() > 1 {
            let item = self.entries.remove(self.selected);
            self.clear(cx);
            self.entries.push(item);
            self.select(0, cx);
        }
    }

    pub(super) fn paste(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let read = cx.read_from_clipboard_async();
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |s, cx| {
                if s.busy() {
                    return;
                }
                match result {
                    Ok(Some(item)) => s.handle_clipboard(item, cx),
                    Ok(None) => s.toast("The clipboard is empty", cx),
                    Err(e) => s.error(format!("Cannot read clipboard. {e}"), cx),
                }
            });
        })
        .detach();
    }

    fn handle_clipboard(&mut self, item: ClipboardItem, cx: &mut Context<Self>) {
        for entry in item.entries() {
            match entry {
                ClipboardEntry::Image(image) => {
                    let ext = image.format.extension();
                    if !io::EXTENSIONS.contains(&ext) {
                        continue;
                    }
                    match self.paths.pasted(&image.bytes, ext) {
                        Ok(file) => {
                            let mut entry = Entry::new(file.to_path_buf());
                            entry.paste = Some(file);
                            self.open_import(entry, cx);
                        }
                        Err(e) => self.error(format!("{e:#}"), cx),
                    }
                    return;
                }
                ClipboardEntry::ExternalPaths(paths) => {
                    self.import(paths.paths().to_vec(), self.batch, cx);
                    return;
                }
                _ => {}
            }
        }
        if let Some(text) = item.text() {
            let paths = text
                .lines()
                .map(|s| PathBuf::from(s.trim()))
                .filter(|p| p.exists())
                .collect::<Vec<_>>();
            if !paths.is_empty() {
                self.import(paths, self.batch, cx);
                return;
            }
        }
        self.toast("Copy an image or file first", cx);
    }

    pub(super) fn copy_result(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.export().map(|e| e.path.clone()) else {
            return;
        };
        let task = cx.background_executor().spawn(async move {
            let format = match path.extension().and_then(|s| s.to_str()) {
                Some("jpg") => ImageFormat::Jpeg,
                Some("webp") => ImageFormat::Webp,
                _ => ImageFormat::Png,
            };
            let bytes =
                std::fs::read(&path).with_context(|| format!("Cannot read {}", path.display()))?;
            Ok::<_, anyhow::Error>(Image::from_bytes(format, bytes))
        });
        cx.spawn(async move |this, cx| {
            let image = task.await;
            let _ = this.update(cx, |s, cx| match image {
                Ok(image) => {
                    cx.write_to_clipboard(ClipboardItem::new_image(&image));
                    s.toast("Copied upscaled image", cx);
                }
                Err(e) => s.error(format!("{e:#}"), cx),
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn the_preview_preserves_alpha_and_only_grids_transparent_photos() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("alpha.png");
        let mut input = RgbaImage::from_pixel(20, 14, Rgba([104, 20, 67, 255]));
        input.save(&path)?;
        let opaque = preview(&path)?;
        assert!(!opaque.transparent);
        assert_eq!(opaque.size, input.dimensions());
        input.put_pixel(0, 0, Rgba([23, 42, 106, 128]));
        input.save(&path)?;
        let result = preview(&path)?;
        assert!(result.transparent);
        assert_eq!(
            &result.picture.as_bytes(0).unwrap()[..4],
            &[106, 42, 23, 128]
        );
        Ok(())
    }
}
