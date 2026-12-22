pub(crate) mod startup;

use super::*;
use anyhow::{Context as _, Result, ensure};
use gpui::{ClipboardEntry, ClipboardItem, Image, ImageFormat};
use image::{DynamicImage, Frame, RgbaImage};
use std::{
    collections::{HashSet, VecDeque},
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};
use upscayl_core::files as io;
use upscayl_models::Model;

pub(super) const PREVIEW_EDGE: u32 = 2560;
const THUMB_EDGE: u32 = 128;

#[derive(Default)]
pub(super) struct Previews {
    visible: Range<usize>,
    pending: VecDeque<Request>,
    active: [Option<Active>; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Source,
    Result,
    Thumbnail,
}

struct Request {
    path: PathBuf,
    index: usize,
    target: Target,
    needs_thumb: bool,
}

struct Active {
    target: Target,
    cancel: Arc<AtomicBool>,
}

impl Previews {
    fn cancel(&mut self, target: Option<Target>) {
        self.pending
            .retain(|r| target.is_some_and(|t| t != r.target));
        for active in self.active.iter().flatten() {
            if target.is_none_or(|t| active.target == t) {
                active.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    fn take(&mut self) -> Option<(usize, Request, Arc<AtomicBool>)> {
        let slot = self.active.iter().position(Option::is_none)?;
        let request = self.pending.pop_front()?;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active[slot] = Some(Active {
            target: request.target,
            cancel: cancel.clone(),
        });
        Some((slot, request, cancel))
    }
}

impl Drop for Previews {
    fn drop(&mut self) {
        self.cancel(None);
    }
}

pub(super) fn picture(mut data: RgbaImage) -> Picture {
    for pixel in data.as_mut().as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new([Frame::new(data)]))
}

struct Preview {
    picture: Picture,
    thumb: Option<Picture>,
    size: Dimensions,
    bytes: u64,
    transparent: bool,
}

fn display(image: DynamicImage) -> (Picture, bool) {
    let (pixels, transparent) = if let DynamicImage::ImageRgb8(rgb) = image {
        let (w, h) = rgb.dimensions();
        let bytes = rgb
            .as_raw()
            .as_chunks::<3>()
            .0
            .iter()
            .map(|&[r, g, b]| [b, g, r, 255])
            .collect::<Vec<_>>()
            .into_flattened();
        (RgbaImage::from_raw(w, h, bytes).unwrap(), false)
    } else {
        let mut pixels = image.into_rgba8();
        let mut transparent = false;
        for pixel in pixels.as_mut().as_chunks_mut::<4>().0 {
            transparent |= pixel[3] != 255;
            pixel.swap(0, 2);
        }
        (pixels, transparent)
    };
    (
        Arc::new(RenderImage::new([Frame::new(pixels)])),
        transparent,
    )
}

fn preview(request: &Request, cancel: &AtomicBool) -> Result<Preview> {
    let edge = if request.target == Target::Thumbnail {
        THUMB_EDGE
    } else {
        PREVIEW_EDGE
    };
    let io::Preview { image, size, bytes } = io::preview_with_info(&request.path, edge, cancel)?;
    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
    let small = image.width().max(image.height()) <= THUMB_EDGE;
    let mut thumb = if request.needs_thumb && !small {
        Some(display(io::thumbnail(&image, THUMB_EDGE)?).0)
    } else {
        None
    };
    let (picture, transparent) = display(image);
    if request.needs_thumb && small {
        thumb = Some(picture.clone());
    }
    Ok(Preview {
        picture,
        thumb,
        size,
        bytes,
        transparent,
    })
}

fn filmstrip_range(index: usize, count: usize) -> Range<usize> {
    let start = index.saturating_sub(10).min(count.saturating_sub(21));
    start..(start + 21).min(count)
}

fn discard(files: impl Send + 'static, cx: &mut Context<Studio>) {
    cx.background_executor()
        .spawn_with_priority(gpui::Priority::Low, async move { drop(files) })
        .detach();
}

enum Prepared {
    Entry(Entry),
    Paths(Vec<PathBuf>),
}

fn clipboard(item: ClipboardItem, paths: &Paths) -> Result<Prepared> {
    for entry in item.entries() {
        match entry {
            ClipboardEntry::Image(image) => {
                let ext = image.format.extension();
                if !io::EXTENSIONS.contains(&ext) {
                    continue;
                }
                let file = paths.pasted(&image.bytes, ext)?;
                let mut entry = Entry::new(file.to_path_buf());
                entry.paste = Some(file);
                return Ok(Prepared::Entry(entry));
            }
            ClipboardEntry::ExternalPaths(files) => {
                return Ok(Prepared::Paths(files.paths().to_vec()));
            }
            _ => {}
        }
    }
    Ok(Prepared::Paths(
        item.text()
            .unwrap_or_default()
            .lines()
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| p.exists())
            .collect(),
    ))
}

impl Studio {
    pub(super) fn use_sample(&mut self, cx: &mut Context<Self>) {
        self.prepare(cx, |paths| {
            let path = paths.sample().context("Cannot open sample")?;
            Ok(Prepared::Entry(Entry::new(path)))
        });
    }

    fn prepare(
        &mut self,
        cx: &mut Context<Self>,
        load: impl FnOnce(&Paths) -> Result<Prepared> + Send + 'static,
    ) {
        if self.busy() {
            return;
        }
        self.loading = true;
        let paths = self.paths.clone();
        let task = cx.background_executor().spawn(async move { load(&paths) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.loading = false;
                match result {
                    Ok(Prepared::Entry(entry)) => s.open_import(entry, cx),
                    Ok(Prepared::Paths(files)) if files.is_empty() => {
                        s.toast("Copy an image or file first", cx)
                    }
                    Ok(Prepared::Paths(files)) => s.import(files, s.batch, cx),
                    Err(e) => s.error(format!("{e:#}"), cx),
                }
            });
        })
        .detach();
        cx.notify();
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
        self.import_count += usize::from(entry.is_import(&self.paths));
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
        let location = self.paths.clone();
        let task = cx.background_executor().spawn(async move {
            let (images, folder) = io::scan(&paths, recursive)?;
            let batch = folder || images.len() > 1 || append;
            let entries = images.into_iter().map(Entry::new).collect::<Vec<_>>();
            let imported = entries.iter().filter(|e| e.is_import(&location)).count();
            Ok::<_, anyhow::Error>((entries, batch, imported))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.loading = false;
                let (entries, batch, imported) = match result {
                    Ok(images) => images,
                    Err(e) => return s.error(format!("Cannot open selection. {e:#}"), cx),
                };
                if !append {
                    s.clear(cx);
                }
                let old = s.entries.len();
                if old == 0 {
                    s.entries = entries;
                    s.import_count = imported;
                } else {
                    let existing: HashSet<_> = s.entries.iter().map(|e| e.path.as_path()).collect();
                    let selected: Vec<_> = entries
                        .into_iter()
                        .filter(|e| !existing.contains(e.path.as_path()))
                        .collect();
                    s.import_count += selected.iter().filter(|e| e.is_import(&s.paths)).count();
                    s.entries.extend(selected);
                }
                s.batch = batch;
                if old == s.entries.len() {
                    s.toast("Already in the queue", cx);
                } else {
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
        self.keep_thumbnail();
        self.selected = index;
        self.revisions += 1;
        self.previews.cancel(None);
        self.viewer.release(cx);
        self.viewer.reset();
        self.viewer.split = 0.5;
        self.viewer.view = View::Compare;
        self.viewer.error = None;
        let entry = &self.entries[index];
        self.viewer.original.clone_from(&entry.thumbnail);
        self.viewer.transparent = entry
            .thumbnail
            .as_ref()
            .and_then(|pic| pic.as_bytes(0))
            .is_some_and(|pixels| pixels.as_chunks::<4>().0.iter().any(|p| p[3] < 255));
        self.previews.pending.push_back(Request {
            path: entry.path.clone(),
            index,
            target: Target::Source,
            needs_thumb: entry.thumbnail.is_none(),
        });
        self.queue_result();
        if self.batch {
            self.thumbnails(cx);
        }
        self.pump_previews(cx);
        cx.notify();
    }

    fn keep_thumbnail(&mut self) {
        if let (Some(original), Some(thumb)) = (
            &self.viewer.original,
            self.current().and_then(|e| e.thumbnail.as_ref()),
        ) && Arc::ptr_eq(original, thumb)
        {
            self.viewer.original = None;
        }
    }

    fn queue_result(&mut self) {
        if let Some(export) = self.export() {
            let path = export.path.clone();
            self.previews.cancel(Some(Target::Result));
            let first = usize::from(
                self.previews
                    .pending
                    .front()
                    .is_some_and(|r| r.target == Target::Source),
            );
            self.previews.pending.insert(
                first,
                Request {
                    path,
                    index: self.selected,
                    target: Target::Result,
                    needs_thumb: false,
                },
            );
        }
    }

    pub(super) fn load_result(&mut self, cx: &mut Context<Self>) {
        self.queue_result();
        self.pump_previews(cx);
    }

    fn pump_previews(&mut self, cx: &mut Context<Self>) {
        while let Some((slot, request, cancel)) = self.previews.take() {
            let priority = match request.target {
                Target::Thumbnail => gpui::Priority::Low,
                _ => gpui::Priority::Medium,
            };
            let task = cx
                .background_executor()
                .spawn_with_priority(priority, async move {
                    let loaded = preview(&request, &cancel);
                    (!cancel.load(Ordering::Relaxed)).then_some((request, loaded))
                });
            cx.spawn(async move |this, cx| {
                let completed = task.await;
                let _ = this.update(cx, |s, cx| {
                    let active = s.previews.active[slot].take();
                    if let Some((request, result)) = completed
                        && active.is_some_and(|a| !a.cancel.load(Ordering::Relaxed))
                    {
                        s.apply_preview(request, result, cx);
                    }
                    s.pump_previews(cx);
                });
            })
            .detach();
        }
    }

    fn apply_preview(&mut self, request: Request, result: Result<Preview>, cx: &mut Context<Self>) {
        let entry = &mut self.entries[request.index];
        match (request.target, result) {
            (Target::Source, Ok(preview)) => {
                entry.size = Some(preview.size);
                entry.bytes = preview.bytes;
                if let Some(thumb) = preview.thumb {
                    entry.thumbnail = Some(thumb);
                }
                self.viewer.transparent = preview.transparent;
                self.viewer.original = Some(preview.picture);
            }
            (Target::Source, Err(e)) => self.viewer.error = Some(format!("{e:#}")),
            (Target::Thumbnail, Ok(preview)) => {
                entry.size = Some(preview.size);
                entry.bytes = preview.bytes;
                entry.thumbnail = Some(preview.picture);
            }
            (Target::Thumbnail, Err(_)) => return,
            (Target::Result, Ok(preview)) => {
                self.viewer.clear_detail(cx);
                if let Some(old) = self.viewer.result.replace(preview.picture) {
                    super::retire(old, cx);
                }
                self.viewer.view = View::Compare;
            }
            (Target::Result, Err(e)) => {
                return self.error(format!("Cannot read exported image. {e:#}"), cx);
            }
        }
        cx.notify();
    }

    fn thumbnails(&mut self, cx: &mut Context<Self>) {
        let visible = filmstrip_range(self.selected, self.entries.len());
        for index in self.previews.visible.clone() {
            if !visible.contains(&index)
                && let Some(pic) = self
                    .entries
                    .get_mut(index)
                    .and_then(|entry| entry.thumbnail.take())
            {
                super::retire(pic, cx);
            }
        }
        self.previews.visible.clone_from(&visible);
        let mut neighbors: Vec<_> = visible
            .filter(|&i| i != self.selected && self.entries[i].thumbnail.is_none())
            .collect();
        neighbors.sort_by_key(|i| i.abs_diff(self.selected));
        for index in neighbors {
            self.previews.pending.push_back(Request {
                path: self.entries[index].path.clone(),
                index,
                target: Target::Thumbnail,
                needs_thumb: false,
            });
        }
    }

    pub(super) fn remove(&mut self, cx: &mut Context<Self>) {
        if self.entries.is_empty() || self.busy() {
            return;
        }
        self.keep_thumbnail();
        let item = self.entries.remove(self.selected);
        self.import_count -= usize::from(item.is_import(&self.paths));
        if let Some(pic) = item.thumbnail {
            super::retire(pic, cx);
        }
        if let Some(file) = item.paste {
            discard(file, cx);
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
        self.previews.cancel(None);
        let visible = std::mem::take(&mut self.previews.visible);
        self.keep_thumbnail();
        let imports = std::mem::take(&mut self.import_count);
        let mut entries = std::mem::take(&mut self.entries);
        for index in visible.chain(std::iter::once(self.selected)) {
            if let Some(pic) = entries.get_mut(index).and_then(|e| e.thumbnail.take()) {
                super::retire(pic, cx);
            }
        }
        self.selected = 0;
        self.viewer.release(cx);
        self.viewer = Viewer::default();
        if imports > 0 || entries.len() > 128 {
            discard(entries, cx);
        }
        cx.notify();
    }

    pub(super) fn switch_mode(&mut self, batch: bool, cx: &mut Context<Self>) {
        if self.busy() || self.batch == batch {
            return;
        }
        self.batch = batch;
        if !batch && self.entries.len() > 1 {
            self.keep_thumbnail();
            let item = self.entries.remove(self.selected);
            self.clear(cx);
            self.import_count = usize::from(item.is_import(&self.paths));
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
                    Ok(Some(item)) => s.prepare(cx, move |paths| clipboard(item, paths)),
                    Ok(None) => s.toast("The clipboard is empty", cx),
                    Err(e) => s.error(format!("Cannot read clipboard. {e}"), cx),
                }
            });
        })
        .detach();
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
                    cx.write_to_clipboard(ClipboardItem {
                        entries: vec![ClipboardEntry::Image(image)],
                    });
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
    use image::{Rgb, RgbImage, Rgba};

    fn request(index: usize, target: Target) -> Request {
        Request {
            index,
            target,
            path: PathBuf::new(),
            needs_thumb: target == Target::Source,
        }
    }

    #[test]
    fn changing_selection_cancels_in_flight_and_waiting_images() {
        let mut queue = Previews::default();
        queue.pending.extend([
            request(0, Target::Source),
            request(0, Target::Result),
            request(1, Target::Thumbnail),
        ]);
        let (slot, _, first) = queue.take().unwrap();
        let (_, _, result) = queue.take().unwrap();
        assert!(queue.take().is_none());
        queue.cancel(Some(Target::Result));
        assert!(!first.load(Ordering::Relaxed));
        assert!(result.load(Ordering::Relaxed));
        assert_eq!(queue.pending.len(), 1);
        for index in 1..=500 {
            queue.cancel(None);
            queue.pending.push_back(request(index, Target::Source));
            assert!(queue.take().is_none());
        }
        assert!(first.load(Ordering::Relaxed));
        queue.active[slot] = None;
        let (_, latest, cancel) = queue.take().unwrap();
        assert_eq!(latest.index, 500);
        assert!(queue.pending.is_empty());
        drop(queue);
        assert!(cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn thumbnails_cover_visible_edges_and_stay_bounded_for_large_queues() {
        for total in [1, 6, 15, 22, 100_000] {
            for index in [0, total / 2, total - 1] {
                let visible = filmstrip_range(index, total);
                assert!(visible.len() <= 21 && visible.contains(&index));
                assert!(visible.end <= total);
                for count in 2..=15 {
                    let first = index
                        .saturating_sub(count / 2)
                        .min(total.saturating_sub(count));
                    assert!(visible.start <= first);
                    assert!(visible.end >= (first + count).min(total));
                }
            }
        }
    }

    #[test]
    fn preview_size_does_not_change_source_metadata() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("wide.png");
        let size = (PREVIEW_EDGE + 321, 407);
        RgbImage::from_pixel(size.0, size.1, Rgb([185, 97, 28])).save(&path)?;
        let mut req = request(0, Target::Source);
        req.path = path.clone();
        let cancel = AtomicBool::new(false);
        let image = preview(&req, &cancel)?;
        assert_eq!(image.size, size);
        assert_eq!(image.bytes, path.metadata()?.len());
        assert_eq!(u32::from(image.picture.size(0).width), PREVIEW_EDGE);
        assert_eq!(u32::from(image.thumb.unwrap().size(0).width), THUMB_EDGE);
        assert!(!image.transparent);
        assert_eq!(
            &image.picture.as_bytes(0).unwrap()[..4],
            &[28, 97, 185, 255]
        );
        req.target = Target::Thumbnail;
        req.needs_thumb = false;
        let thumb = preview(&req, &cancel)?;
        assert!(thumb.thumb.is_none());
        assert_eq!(thumb.size, size);
        assert_eq!(u32::from(thumb.picture.size(0).width), THUMB_EDGE);
        Ok(())
    }

    #[test]
    fn the_preview_preserves_alpha_and_only_grids_transparent_photos() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("alpha.png");
        let mut input = RgbaImage::from_pixel(20, 14, Rgba([104, 20, 67, 255]));
        input.save(&path)?;
        let request = Request {
            path: path.clone(),
            index: 0,
            target: Target::Source,
            needs_thumb: true,
        };
        let cancel = AtomicBool::new(false);
        let opaque = preview(&request, &cancel)?;
        assert!(!opaque.transparent);
        assert!(Arc::ptr_eq(&opaque.picture, opaque.thumb.as_ref().unwrap()));
        assert_eq!(opaque.size, input.dimensions());
        input.put_pixel(0, 0, Rgba([23, 42, 106, 128]));
        input.save(&path)?;
        let result = preview(&request, &cancel)?;
        assert!(result.transparent);
        assert_eq!(
            &result.picture.as_bytes(0).unwrap()[..4],
            &[106, 42, 23, 128]
        );
        Ok(())
    }
}
