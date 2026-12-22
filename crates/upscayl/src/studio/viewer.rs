use super::*;
use gpui::{
    BorderStyle, Bounds, ContentMask, Corners, CursorStyle, Div, FontWeight, MouseDownEvent,
    MouseMoveEvent, ObjectFit, Pixels, Point, ScrollEvent, canvas, img, point, quad, rgb, rgba,
    size,
};
use std::sync::OnceLock;
mod precision;
use precision::{Refinement, Sample};

pub(super) fn welcome_image() -> &'static Picture {
    static IMAGE: OnceLock<Picture> = OnceLock::new();
    IMAGE.get_or_init(|| {
        files::picture(
            image::load_from_memory(crate::prefs::SAMPLE)
                .expect("bundled sample")
                .into_rgba8(),
        )
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum View {
    Original,
    #[default]
    Compare,
    Result,
}

#[derive(Clone, Copy)]
enum Drag {
    Wipe,
    Pan {
        start: Point<Pixels>,
        offset: (f32, f32),
    },
}

pub(super) struct Viewer {
    pub original: Option<Picture>,
    pub transparent: bool,
    pub result: Option<Picture>,
    pub error: Option<String>,
    pub view: View,
    pub split: f32,
    pub zoom: Option<f32>,
    fit: f32,
    pan: (f32, f32),
    drag: Option<Drag>,
    lens: Option<(f32, f32)>,
    last_view: View,
    source_detail: Refinement,
    result_detail: Refinement,
}

impl Default for Viewer {
    fn default() -> Self {
        Self {
            original: None,
            transparent: false,
            result: None,
            error: None,
            view: View::Compare,
            split: 0.5,
            zoom: None,
            fit: 1.,
            pan: (0., 0.),
            drag: None,
            lens: None,
            last_view: View::Compare,
            source_detail: Refinement::default(),
            result_detail: Refinement::default(),
        }
    }
}

impl Viewer {
    pub fn release(&mut self, cx: &mut Context<Studio>) {
        self.clear_detail(cx);
        for pic in [self.original.take(), self.result.take()]
            .into_iter()
            .flatten()
        {
            retire(pic, cx);
        }
    }

    pub fn reset(&mut self) {
        self.zoom = None;
        self.pan = (0., 0.);
        self.drag = None;
        self.lens = None;
    }

    pub fn actual(&mut self) {
        self.zoom = Some(1.);
        self.pan = (0., 0.);
    }

    pub fn zoom_by(&mut self, factor: f32) {
        self.zoom_at(factor, 0., 0.);
    }

    fn zoom_at(&mut self, factor: f32, x: f32, y: f32) {
        let old = self.zoom.unwrap_or(self.fit);
        let new = (old * factor).clamp((self.fit * 0.2).min(0.05), (self.fit * 2.).max(12.));
        let factor = new / old;
        self.pan = (x - (x - self.pan.0) * factor, y - (y - self.pan.1) * factor);
        self.zoom = Some(new);
    }

    pub fn swap(&mut self) {
        if self.view == View::Original {
            self.view = self.last_view;
        } else {
            self.last_view = self.view;
            self.view = View::Original;
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub width: f32,
    pub height: f32,
    pub sidebar: f32,
    pub film: f32,
    pub viewport: Rect,
    pub photo: Rect,
    pub pair: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Rect {
    x: f32,
    y: f32,
    pub w: f32,
    h: f32,
}

impl Rect {
    fn bounds(self, origin: Point<Pixels>) -> Bounds<Pixels> {
        Bounds::new(
            origin + point(px(self.x), px(self.y)),
            size(px(self.w), px(self.h)),
        )
    }

    fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }

    fn offset(self, dx: f32) -> Self {
        Self {
            x: self.x + dx,
            ..self
        }
    }
}

impl Layout {
    fn local(self, pos: Point<Pixels>) -> (f32, f32) {
        (
            f32::from(pos.x) - self.viewport.x,
            f32::from(pos.y) - self.viewport.y,
        )
    }

    fn visible(self) -> Rect {
        let x = self.photo.x.max(0.);
        let y = self.photo.y.max(0.);
        let width = if self.pair {
            (self.viewport.w - 10.) * 0.5
        } else {
            self.viewport.w
        };
        Rect {
            x,
            y,
            w: (self.photo.x + self.photo.w).min(width) - x,
            h: (self.photo.y + self.photo.h).min(self.viewport.h) - y,
        }
    }
}

fn clamp_pan(delta: f32, length: f32, display: f32) -> f32 {
    let max = ((length - display) * 0.5).max(0.);
    delta.clamp(-max, max)
}

impl Studio {
    fn show_status(&self) -> bool {
        self.current().is_some_and(|item| {
            self.batch
                || !self.prefs.show_sidebar
                || item.exported.is_some()
                || item.failure.is_some()
        })
    }

    pub(super) fn layout(&mut self, window: &Window) -> Layout {
        let size = window.viewport_size();
        let width = f32::from(size.width);
        let height = f32::from(size.height);
        let sidebar = if self.prefs.show_sidebar {
            if width < 1080. { 264. } else { 292. }
        } else {
            EDGE
        };
        let film = if self.batch && !self.entries.is_empty() {
            82.
        } else {
            0.
        };
        let status = if self.show_status() { STATUS } else { 0. };
        let viewport = Rect {
            x: sidebar + 1.,
            y: TOP + 1.,
            w: (width - sidebar - EDGE - 2.).max(1.),
            h: (height - TOP - EDGE - status - film - 2.).max(1.),
        };
        let pair = self.viewer.result.is_some()
            && self.viewer.view == View::Compare
            && self.prefs.compare == Compare::SideBySide;
        let panel_width = if pair {
            (viewport.w - 10.) / 2.
        } else {
            viewport.w
        };
        let padding = if pair { 12. } else { 18. };
        let (w, h) = self
            .export()
            .map(|r| r.dimensions)
            .or_else(|| self.current().and_then(|e| e.size))
            .unwrap_or((1, 1));
        let fit = ((panel_width - 2. * padding) / w as f32)
            .min((viewport.h - 2. * padding) / h as f32)
            .max(0.001);
        let density = window.scale_factor();
        self.viewer.fit = fit * density;
        let scale = self.viewer.zoom.map_or(fit, |v| v / density);
        let (w, h) = (
            (scale * w as f32).round().max(1.),
            (scale * h as f32).round().max(1.),
        );
        let (dx, dy) = self.viewer.pan;
        let pan = (clamp_pan(dx, w, panel_width), clamp_pan(dy, h, viewport.h));
        self.viewer.pan = pan;
        let photo = Rect {
            x: ((panel_width - w) / 2. + pan.0).round(),
            y: ((viewport.h - h) / 2. + pan.1).round(),
            w,
            h,
        };
        Layout {
            width,
            height,
            sidebar,
            film,
            viewport,
            photo,
            pair,
        }
    }

    pub(super) fn pointer_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layout = self.layout(window);
        let (x, y) = layout.local(event.position);
        if event.click_count == 2 {
            if self.viewer.zoom.is_none() {
                self.viewer.actual();
            } else {
                self.viewer.reset();
            }
        } else {
            let visible = layout.visible();
            let split = visible.x + visible.w * self.viewer.split;
            let is_wipe = self.viewer.view == View::Compare
                && self.viewer.result.is_some()
                && self.prefs.compare == Compare::Split;
            if is_wipe
                && visible.contains(x, y)
                && ((split - x).abs() < 20. || self.viewer.zoom.is_none())
            {
                self.viewer.split = ((x - visible.x) / visible.w).clamp(0.0, 1.0);
                self.viewer.drag = Some(Drag::Wipe);
            } else {
                self.viewer.drag = Some(Drag::Pan {
                    start: event.position,
                    offset: self.viewer.pan,
                });
            }
        }
        cx.notify();
    }

    pub(super) fn move_pointer(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sheet.is_some() || self.picker.is_some() || self.entries.is_empty() {
            return;
        }
        let lens = self.prefs.compare == Compare::Lens
            && self.viewer.view == View::Compare
            && self.viewer.result.is_some();
        if self.viewer.drag.is_none() && !lens {
            return;
        }
        let layout = self.layout(window);
        let (x, y) = layout.local(event.position);
        let visible = layout.visible();
        if event.pressed_button != Some(MouseButton::Left) {
            self.viewer.drag = None;
        }
        let previous = (self.viewer.split, self.viewer.pan, self.viewer.lens);
        match self.viewer.drag {
            Some(Drag::Wipe) => {
                self.viewer.split = ((x - visible.x) / visible.w.max(1.)).clamp(0., 1.)
            }
            Some(Drag::Pan { start, offset }) => {
                self.viewer.pan = (
                    offset.0 + f32::from(event.position.x - start.x),
                    offset.1 + f32::from(event.position.y - start.y),
                );
            }
            None if lens && visible.contains(x, y) => self.viewer.lens = Some((x, y)),
            None => return,
        }
        if previous != (self.viewer.split, self.viewer.pan, self.viewer.lens) {
            self.panels.move_viewport(false, cx);
        }
    }

    pub(super) fn finish_drag(&mut self, cx: &mut Context<Self>) {
        if self.viewer.drag.take().is_some() {
            self.panels.move_viewport(false, cx);
        }
    }

    fn scroll_view(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(px(24.));
        if matches!(event.delta, gpui::ScrollDelta::Pixels(_))
            && !event.modifiers.control
            && !event.modifiers.platform
        {
            if self.viewer.zoom.is_some() && (delta.x != px(0.) || delta.y != px(0.)) {
                self.viewer.pan.0 += f32::from(delta.x);
                self.viewer.pan.1 += f32::from(delta.y);
                self.panels.move_viewport(false, cx);
            }
            cx.stop_propagation();
            return;
        }
        self.zoom_point(
            event.position,
            (f32::from(delta.y) * 0.004).clamp(-0.7, 0.7).exp(),
            window,
            cx,
        );
    }

    pub(super) fn zoom_point(
        &mut self,
        point: Point<Pixels>,
        factor: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let layout = self.layout(window);
        let (x, y) = layout.local(point);
        let mut dx = x - layout.viewport.w / 2.;
        if layout.pair {
            dx -= dx.signum() * (layout.viewport.w + 10.) / 4.;
        }
        let old_zoom = self.viewer.zoom;
        self.viewer.zoom_at(factor, dx, y - layout.viewport.h / 2.);
        cx.stop_propagation();
        if old_zoom != self.viewer.zoom {
            let percent = |v: f32| (v * 100.).round() as i32;
            self.panels
                .move_viewport(old_zoom.map(percent) != self.viewer.zoom.map(percent), cx);
        }
    }

    pub(super) fn workspace(&self, layout: Layout, t: Theme, cx: &Context<Self>) -> Div {
        let content = if self.entries.is_empty() {
            self.welcome(t, cx)
        } else if let Some(e) = &self.viewer.error {
            column()
                .size_full()
                .justify_center()
                .items_center()
                .gap(px(12.))
                .child(t.glyph(Icon::ImageOff, 32.))
                .child(title("Cannot preview this image"))
                .child(
                    div()
                        .max_w(px(420.))
                        .text_color(t.secondary())
                        .child(e.clone()),
                )
                .child(
                    Widgets::new(t, cx)
                        .on(t.pane)
                        .button("another", "Choose another", 144.)
                        .press(|s, _, cx| s.pick(Pick::Images, cx)),
                )
        } else if let Some(image) = &self.viewer.original {
            self.preview_view(layout, image.clone(), t, cx)
        } else {
            column()
                .size_full()
                .justify_center()
                .items_center()
                .child(t.small("Opening image…"))
        };
        column()
            .flex_1()
            .min_h_0()
            .mr(px(EDGE))
            .mb(px(EDGE))
            .rounded(px(RADIUS))
            .border_1()
            .border_color(t.ink(0.085))
            .bg(t.pane)
            .overflow_hidden()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(content),
            )
            .when(self.show_status(), |view| {
                view.child(self.panels.footer(layout.film))
            })
    }

    fn welcome(&self, t: Theme, cx: &Context<Self>) -> Div {
        let sample = welcome_image().clone();
        let batch = self.batch;
        let bg = if t.light { 0xe4e7ed } else { 0x2a2c32 };
        let art = div()
            .w(px(192.))
            .h(px(142.))
            .relative()
            .flex_none()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(26.))
                    .rounded(px(12.))
                    .w(px(140.))
                    .h(px(96.))
                    .bg(t.ink(0.075)),
            )
            .child(
                div()
                    .absolute()
                    .top(px(9.))
                    .left(px(16.))
                    .rounded(px(12.))
                    .w(px(160.))
                    .h(px(103.))
                    .bg(rgb(bg))
                    .border_1()
                    .border_color(t.ink(0.12)),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .left(px(5.))
                    .p(px(3.))
                    .rounded(px(13.))
                    .overflow_hidden()
                    .shadow_lg()
                    .bg(t.panel)
                    .border_1()
                    .border_color(t.ink(0.14))
                    .child(
                        img(sample)
                            .w(px(174.))
                            .h(px(116.))
                            .overflow_hidden()
                            .rounded(px(9.))
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .child(
                row()
                    .absolute()
                    .right_0()
                    .bottom(px(-6.))
                    .rounded_full()
                    .size(px(38.))
                    .border_color(t.pane)
                    .border_2()
                    .justify_center()
                    .bg(t.accent)
                    .text_color(t.inverse)
                    .child(t.glyph(Icon::Plus, 23.).text_color(t.inverse)),
            );
        column()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(
                div()
                    .id("try-photo")
                    .aria_label("Try the sample image")
                    .cursor_pointer()
                    .mb(px(21.))
                    .child(art)
                    .on_click(click(cx, |s, _, cx| s.use_sample(cx))),
            )
            .child(
                label(
                    if batch {
                        "Drop a folder or images here"
                    } else {
                        "Drop an image here"
                    },
                    22.,
                )
                .line_height(px(28.))
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                row()
                    .gap(px(10.))
                    .mt(px(14.))
                    .child(
                        Widgets::new(t, cx)
                            .on(t.pane)
                            .button(
                                "welcome-open",
                                if batch { "Open folder" } else { "Open image" },
                                148.,
                            )
                            .height(34.)
                            .primary()
                            .icon(if batch {
                                Icon::FolderOpen
                            } else {
                                Icon::ImagePlus
                            })
                            .press(|s, _, cx| {
                                s.pick(if s.batch { Pick::Folder } else { Pick::Images }, cx)
                            }),
                    )
                    .child(
                        Widgets::new(t, cx)
                            .on(t.pane)
                            .button("try", "Try sample", 114.)
                            .height(34.)
                            .press(|s, _, cx| s.use_sample(cx)),
                    ),
            )
    }

    fn preview_view(&self, layout: Layout, original: Picture, t: Theme, cx: &Context<Self>) -> Div {
        let viewer = &self.viewer;
        let output = viewer.result.clone();
        let mode = if output.is_some() && viewer.view == View::Compare {
            Some(self.prefs.compare)
        } else {
            None
        };
        let show_output = output.is_some() && viewer.view == View::Result;
        let rect = layout.photo;
        let visible = layout.visible();
        let line = (visible.x + visible.w * viewer.split).round();
        let is_wipe = mode == Some(Compare::Split);
        let lens = mode == Some(Compare::Lens);
        let (x, y, diameter) = viewer.lens(visible, self.prefs.lens_size);
        let radius = diameter * 0.5;
        let original = viewer.source_detail.sample(original);
        let output = output.map(|image| viewer.result_detail.sample(image));
        let transparent = viewer.transparent;
        let canvas = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let origin = bounds.origin;
                let image_bounds = rect.bounds(origin);
                let transparency = |window: &mut Window, area, radius: f32| {
                    if transparent {
                        window.paint_quad(quad(
                            area,
                            px(radius),
                            gpui::checkerboard(t.ink(0.12), 10. * window.scale_factor()),
                            px(0.),
                            t.pane,
                            BorderStyle::Solid,
                        ));
                    }
                };
                let paint = |window: &mut Window, photo: &Sample, area: Bounds<Pixels>| {
                    transparency(window, area, 6.);
                    let _ = window.paint_image(
                        area,
                        photo.bounds(area),
                        Corners::all(px(6.)),
                        photo.picture.clone(),
                        0,
                        false,
                    );
                };
                let cropped =
                    |window: &mut Window, photo: &Sample, area: Bounds<Pixels>, clip: Rect| {
                        window.with_content_mask(
                            Some(ContentMask {
                                bounds: clip.bounds(origin),
                            }),
                            |window| paint(window, photo, area),
                        );
                    };
                let w = layout.viewport.w;
                let h = layout.viewport.h;
                match (mode, output) {
                    (Some(Compare::Split), Some(right)) => {
                        cropped(
                            window,
                            &original,
                            image_bounds,
                            Rect {
                                x: 0.,
                                y: 0.,
                                w: line,
                                h,
                            },
                        );
                        cropped(
                            window,
                            &right,
                            image_bounds,
                            Rect {
                                x: line,
                                y: 0.,
                                w: w - line,
                                h,
                            },
                        );
                    }
                    (Some(Compare::SideBySide), Some(right)) => {
                        let half = (w - 10.) / 2.;
                        cropped(
                            window,
                            &original,
                            image_bounds,
                            Rect {
                                x: 0.,
                                y: 0.,
                                w: half,
                                h,
                            },
                        );
                        cropped(
                            window,
                            &right,
                            rect.offset(half + 10.).bounds(origin),
                            Rect {
                                x: half + 10.,
                                y: 0.,
                                w: half,
                                h,
                            },
                        );
                    }
                    (Some(Compare::Lens), Some(right)) => {
                        paint(window, &original, image_bounds);
                        let area = Rect {
                            x: x - radius,
                            y: y - radius,
                            w: diameter,
                            h: diameter,
                        }
                        .bounds(origin);
                        let expanded = Rect {
                            x: 2. * rect.x - x,
                            y: 2. * rect.y - y,
                            w: rect.w * 2.,
                            h: rect.h * 2.,
                        }
                        .bounds(origin);
                        window.paint_quad(quad(
                            area,
                            px(radius),
                            t.pane,
                            px(0.),
                            t.pane,
                            BorderStyle::Solid,
                        ));
                        transparency(window, area, radius);
                        let _ = window.paint_image(
                            area,
                            right.bounds(expanded),
                            Corners::all(px(radius)),
                            right.picture,
                            0,
                            false,
                        );
                    }
                    (_, Some(right)) if show_output => paint(window, &right, image_bounds),
                    _ => paint(window, &original, image_bounds),
                }
            },
        )
        .absolute()
        .size_full();
        let mut view = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .child(canvas)
            .cursor(if matches!(viewer.drag, Some(Drag::Pan { .. })) {
                CursorStyle::ClosedHand
            } else if lens {
                CursorStyle::Crosshair
            } else if is_wipe && viewer.zoom.is_none() {
                CursorStyle::ResizeLeftRight
            } else if viewer.zoom.is_some() {
                CursorStyle::OpenHand
            } else {
                CursorStyle::Arrow
            })
            .on_mouse_down(MouseButton::Left, cx.listener(Self::pointer_down))
            .on_scroll(cx.listener(Self::scroll_view))
            .on_pinch(cx.listener(|s, e: &gpui::PinchEvent, w, cx| {
                s.zoom_point(e.position, (1. + e.delta).clamp(0.25, 4.), w, cx)
            }));
        if is_wipe {
            view = view
                .child(
                    div()
                        .absolute()
                        .top(px(visible.y))
                        .left(px(line - 1.))
                        .h(px(visible.h))
                        .w(px(2.))
                        .bg(rgba(0xfffffff0))
                        .shadow_md(),
                )
                .child(
                    row()
                        .absolute()
                        .cursor(CursorStyle::ResizeLeftRight)
                        .left(px(line - 17.))
                        .top(px(visible.y + visible.h / 2. - 17.))
                        .size(px(34.))
                        .rounded_full()
                        .bg(rgb(0xffffff))
                        .text_color(rgb(0x21252d))
                        .justify_center()
                        .shadow_lg()
                        .child(
                            t.glyph(Icon::ChevronsLeftRight, 20.)
                                .text_color(rgb(0x21252d)),
                        ),
                );
        }
        if lens {
            view = view.child(
                div()
                    .absolute()
                    .left(px(x - radius))
                    .top(px(y - radius))
                    .size(px(diameter))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(0xffffff))
                    .shadow_lg(),
            );
        }
        if mode.is_some() && self.prefs.show_labels && visible.w > 134. && visible.h > 55. {
            let tag = |text: &'static str| {
                row()
                    .absolute()
                    .top(px(visible.y + 13.))
                    .h(px(25.))
                    .rounded_full()
                    .px(px(11.))
                    .bg(rgba(0x101218b8))
                    .border_1()
                    .border_color(rgba(0xffffff30))
                    .text_size(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(0xffffff))
                    .child(text)
            };
            if !is_wipe || line - visible.x > 110. {
                view = view.child(tag("Original").left(px(visible.x + 13.)));
            }
            if !is_wipe || visible.x + visible.w - line > 110. {
                let right = if layout.pair {
                    (layout.viewport.w - 10.) / 2. - visible.x - visible.w
                } else {
                    layout.viewport.w - visible.x - visible.w
                };
                view = view
                    .child(tag(if lens { "2× lens" } else { "Upscaled" }).right(px(right + 13.)));
            }
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_the_pointer_on_the_same_feature() {
        let mut v = Viewer {
            fit: 0.5,
            ..Viewer::default()
        };
        v.zoom_at(2., 100., 80.);
        assert_eq!(v.pan, (-100., -80.));
        v.zoom_at(0.5, 100., 80.);
        assert_eq!(v.pan, (0., 0.));
        assert_eq!(clamp_pan(20., 400., 600.), 0.);
        assert_eq!(clamp_pan(170., 800., 600.), 100.);
    }
}
