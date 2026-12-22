use super::*;
use crate::studio::detail::{self, Crop};
use image::DynamicImage;
use upscayl_core::files as io;

pub(super) struct Sample {
    pub picture: Picture,
    part: Option<(Crop, Dimensions)>,
}

impl Sample {
    pub fn bounds(&self, area: Bounds<Pixels>) -> Bounds<Pixels> {
        let Some((crop, (width, height))) = self.part else {
            return area;
        };
        let x = area.size.width / width as f32;
        let y = area.size.height / height as f32;
        Bounds::new(
            area.origin + point(x * crop.x as f32, y * crop.y as f32),
            size(x * crop.w as f32, y * crop.h as f32),
        )
    }
}

#[derive(Default)]
pub(super) struct Refinement {
    pixels: Option<Arc<DynamicImage>>,
    frame: Option<(Crop, Picture)>,
    pending: bool,
    display: bool,
    failed: bool,
    version: u64,
}

impl Refinement {
    fn clear_if_loaded(&mut self, cx: &mut Context<Studio>) {
        if self.pixels.is_some() || self.pending {
            self.clear(cx);
        }
    }

    fn clear(&mut self, cx: &mut Context<Studio>) {
        if let Some((_, photo)) = self.frame.take() {
            retire(photo, cx);
        }
        *self = Self {
            version: self.version.wrapping_add(1),
            ..Self::default()
        };
    }

    pub fn sample(&self, base: Picture) -> Sample {
        if self.display
            && let (Some((crop, frame)), Some(image)) = (&self.frame, &self.pixels)
        {
            Sample {
                picture: frame.clone(),
                part: Some((*crop, (image.width(), image.height()))),
            }
        } else {
            Sample {
                picture: base,
                part: None,
            }
        }
    }
}

impl Viewer {
    pub(crate) fn clear_detail(&mut self, cx: &mut Context<Studio>) {
        self.source_detail.clear(cx);
        self.result_detail.clear(cx);
    }

    fn detail(&mut self, result: bool) -> &mut Refinement {
        if result {
            &mut self.result_detail
        } else {
            &mut self.source_detail
        }
    }

    pub(super) fn lens(&self, visible: Rect, size: u32) -> (f32, f32, f32) {
        let diameter = (size as f32).min(visible.w.min(visible.h)).max(0.);
        let radius = diameter * 0.5;
        let (x, y) = self
            .lens
            .unwrap_or((visible.x + visible.w * 0.5, visible.y + visible.h * 0.5));
        let x = (x - visible.x).max(radius).min(visible.w - radius) + visible.x;
        let y = (y - visible.y).max(radius).min(visible.h - radius) + visible.y;
        (x, y, diameter)
    }
}

impl Studio {
    pub(in crate::studio) fn prepare_detail(
        &mut self,
        layout: Layout,
        density: f32,
        cx: &mut Context<Self>,
    ) {
        if self.busy() || self.entries.is_empty() {
            return;
        }
        let Some(entry) = self.entries.get(self.selected) else {
            return;
        };
        let source = entry.size.map(|size| (size, &entry.path));
        let export = entry.exported.as_ref().map(|e| (e.dimensions, &e.path));
        if [source, export]
            .into_iter()
            .flatten()
            .all(|((w, h), _)| w.max(h) <= files::PREVIEW_EDGE)
        {
            return;
        }
        let result = self.viewer.result.is_some();
        let pair = self.viewer.view == View::Compare;
        let lens = result && pair && self.prefs.compare == Compare::Lens;
        let visible = layout.visible();
        let rect = layout.photo;
        let (x, y, d) = self.viewer.lens(visible, self.prefs.lens_size);
        let revision = self.revisions;
        for (after, data) in [(false, source), (true, export)] {
            let Some((size, path)) = data else {
                continue;
            };
            if size.0.max(size.1) <= files::PREVIEW_EDGE {
                continue;
            }
            if after && (!result || self.viewer.view == View::Original) {
                self.viewer.detail(after).clear_if_loaded(cx);
                continue;
            }
            if !after
                && (self.viewer.original.is_none() || result && self.viewer.view == View::Result)
            {
                self.viewer.detail(after).clear_if_loaded(cx);
                continue;
            }
            let detail = self.viewer.detail(after);
            let (photo, clip) = if after && lens {
                (
                    (2. * rect.x - x, 2. * rect.y - y, 2. * rect.w, 2. * rect.h),
                    (x - d * 0.5, y - d * 0.5, d, d),
                )
            } else {
                (
                    (rect.x, rect.y, rect.w, rect.h),
                    (visible.x, visible.y, visible.w, visible.h),
                )
            };
            let Some(crop) = detail::plan(size, photo, clip, density, None) else {
                detail.display = false;
                if !detail.pending && detail.pixels.is_some() && self.viewer.zoom.is_none() {
                    self.viewer.detail(after).clear(cx);
                }
                continue;
            };
            detail.display = detail.frame.as_ref().is_some_and(|(current, _)| {
                detail::plan(size, photo, clip, density, Some(*current)).is_none()
            });
            if detail.display || detail.pending || detail.failed {
                continue;
            }
            detail.pending = true;
            let version = detail.version;
            let cached = detail.pixels.clone();
            let path = path.clone();
            let task = cx.background_executor().spawn(async move {
                let pixels = match cached {
                    Some(img) => img,
                    None => Arc::new(io::decode(&path)?),
                };
                anyhow::ensure!(
                    (pixels.width(), pixels.height()) == size,
                    "Image dimensions changed"
                );
                let image = files::picture(crop.extract(&pixels)?);
                Ok::<_, anyhow::Error>((pixels, image))
            });
            cx.spawn(async move |this, cx| {
                let image = task.await;
                let _ = this.update(cx, |s, cx| {
                    if s.revisions != revision {
                        return;
                    }
                    let detail = s.viewer.detail(after);
                    if detail.version != version {
                        return;
                    }
                    detail.pending = false;
                    match image {
                        Ok((pixels, image)) => {
                            detail.pixels = Some(pixels);
                            if let Some((_, old)) = detail.frame.replace((crop, image)) {
                                retire(old, cx);
                            }
                        }
                        Err(e) => {
                            detail.failed = true;
                            s.log(format!("Detailed preview unavailable. {e:#}"));
                            s.toast("Showing reduced preview", cx);
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_registration_at_zoom() {
        let picture = files::picture(image::RgbaImage::new(1, 1));
        let sample = Sample {
            picture,
            part: Some((
                Crop {
                    x: 2000,
                    y: 500,
                    w: 2048,
                    h: 1536,
                },
                (8000, 6000),
            )),
        };
        let bounds = sample.bounds(Bounds::new(
            point(px(-1400.), px(-300.)),
            size(px(6400.), px(4800.)),
        ));
        assert_eq!(bounds.origin, point(px(200.), px(100.)));
        assert_eq!(bounds.size, size(px(1638.4), px(1228.8)));
    }
}
