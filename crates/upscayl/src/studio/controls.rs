use super::viewer::Layout;
use super::*;
use gpui::{CursorStyle, Div, FontWeight, ObjectFit, ResizeEdge, Stateful, img, rgb};
use upscayl_core::files::Format;
use upscayl_models::Model;

pub(super) fn model_icon(model: &Model) -> Icon {
    match model {
        Model::Photo => Icon::Image,
        Model::Detail => Icon::Aperture,
        Model::Anime => Icon::Sparkles,
        Model::Illustration => Icon::Paintbrush,
        Model::Clean => Icon::Scan,
        Model::Fast => Icon::Zap,
        Model::Custom(_) => Icon::Cpu,
    }
}

pub(super) fn text_toggle(
    t: Theme,
    id: &'static str,
    text: &'static str,
    checked: bool,
) -> Stateful<Div> {
    row()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(text)
        .gap(px(8.))
        .justify_between()
        .cursor_pointer()
        .h(px(28.))
        .child(label(text, 13.))
        .child(t.switch(checked))
}

fn mark(t: Theme) -> Div {
    let mut mark = div()
        .relative()
        .size(px(23.))
        .flex_none()
        .rounded(px(6.))
        .overflow_hidden()
        .bg(t.accent)
        .text_color(t.inverse);
    for y in 0..4 {
        for x in 0..3 {
            if (x + y) % 2 == 0 {
                mark = mark.child(
                    div()
                        .absolute()
                        .left(px(1. + x as f32 * 4.))
                        .top(px(5. + y as f32 * 4.))
                        .size(px(4.))
                        .bg(t.inverse.opacity(0.34)),
                );
            }
        }
    }
    mark.child(
        div()
            .absolute()
            .top(px(0.))
            .right(px(1.))
            .child(t.glyph(Icon::ArrowUpRight, 17.).text_color(t.inverse)),
    )
}

impl Studio {
    pub(super) fn sidebar(&self, layout: Layout, t: Theme, cx: &Context<Self>) -> Div {
        let mac = cfg!(target_os = "macos");
        let top = row()
            .h(px(TOP))
            .flex_none()
            .pl(px(if mac { 83. } else { 18. }))
            .pr(px(13.))
            .child(
                draggable()
                    .flex_1()
                    .gap(px(8.))
                    .h_full()
                    .child(mark(t))
                    .child(label("Upscayl", 16.).font_weight(FontWeight::SEMIBOLD)),
            )
            .child(
                t.icon_btn(
                    "hide-side",
                    Icon::PanelLeft,
                    format!("Hide sidebar  {MOD}B"),
                )
                .on_click(click(cx, |s, _, _| s.prefs.show_sidebar = false)),
            );
        let mode = t.track().children(
            [
                (false, "Single", Icon::Image),
                (true, "Batch", Icon::Images),
            ]
            .map(|(batch, text, icon)| {
                t.segment(text, self.batch == batch)
                    .child(t.glyph(icon, 14.))
                    .child(text)
                    .on_click(click(cx, move |s, _, cx| s.switch_mode(batch, cx)))
            }),
        );
        let short = layout.height < 675.;
        let gap = if short {
            8.
        } else if layout.height < 730. {
            13.
        } else {
            19.
        };
        let mut body = column()
            .gap(px(gap))
            .pt(px(if short { 2. } else { 6. }))
            .pb(px(4.))
            .child(
                column()
                    .gap(px(if short { 6. } else { 13. }))
                    .child(mode)
                    .child(self.source(t, cx)),
            )
            .child(t.divider())
            .child(self.model_field(short, t, cx))
            .child(self.scale_field(t, cx).when(short, |v| v.gap(px(4.))))
            .child(t.divider())
            .child(self.output_fields(t, cx).when(short, |v| v.gap(px(5.))));
        if self.busy() {
            body = body
                .opacity(0.60)
                .child(div().absolute().inset_0().occlude());
        }
        let footer = row()
            .px(px(12.))
            .h(px(44.))
            .flex_none()
            .gap(px(4.))
            .child(
                row()
                    .id("preferences")
                    .cursor_pointer()
                    .rounded_full()
                    .h(px(28.))
                    .px(px(6.))
                    .gap(px(6.))
                    .text_color(t.secondary())
                    .hover(move |s| s.bg(t.ink(0.08)).text_color(t.ink))
                    .child(t.glyph(Icon::Settings, 15.))
                    .child(label("Settings", 12.))
                    .on_click(click(cx, |s, _, _| {
                        s.sheet = Some(Sheet::Settings(Tab::General))
                    })),
            )
            .child(spacer())
            .child(
                t.icon_btn(
                    "recents",
                    Icon::ClockFading,
                    format!("Recent images  {MOD}R"),
                )
                .on_click(click(cx, |s, _, _| s.sheet = Some(Sheet::Recent))),
            )
            .child(
                t.icon_btn("keys", Icon::Keyboard, "Keyboard shortcuts  F1")
                    .on_click(click(cx, |s, _, _| {
                        s.sheet = Some(Sheet::Settings(Tab::Keys))
                    })),
            );
        column()
            .w(px(layout.sidebar))
            .h_full()
            .flex_none()
            .child(top)
            .child(
                div()
                    .id("sidebar-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(18.))
                    .child(body),
            )
            .child(self.primary(t, cx))
            .child(footer)
    }

    fn source(&self, t: Theme, cx: &Context<Self>) -> Div {
        if let Some(item) = self.current() {
            let len = self.entries.len();
            let batch = self.batch;
            let detail = if batch {
                format!("{len} image{} in queue", if len == 1 { "" } else { "s" })
            } else {
                item.size
                    .map(|size| format!("{}  ·  {}", dimensions(size), bytes(item.bytes)))
                    .unwrap_or_else(|| "Reading image".into())
            };
            row()
                .gap(px(4.))
                .h(px(42.))
                .child(
                    row()
                        .id("change-source")
                        .cursor_pointer()
                        .gap(px(10.))
                        .rounded(px(8.))
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .hover(move |s| s.bg(t.ink(0.055)))
                        .child(
                            div()
                                .size(px(40.))
                                .rounded(px(7.))
                                .overflow_hidden()
                                .bg(t.ink(0.07))
                                .flex_none()
                                .when_some(item.thumbnail.clone(), |v, p| {
                                    v.child(
                                        img(p)
                                            .size_full()
                                            .object_fit(ObjectFit::Cover)
                                            .rounded(px(7.)),
                                    )
                                }),
                        )
                        .child(
                            column()
                                .min_w_0()
                                .flex_1()
                                .child(label(name(&item.path), 13.).font_weight(FontWeight::MEDIUM))
                                .child(t.small(detail).text_size(px(11.))),
                        )
                        .on_click(click(cx, |s, _, cx| s.pick(Pick::Images, cx))),
                )
                .child(
                    t.icon_btn("remove", Icon::X, "Remove selected image")
                        .on_click(click(cx, |s, _, cx| s.remove(cx))),
                )
        } else {
            let batch = self.batch;
            row()
                .gap(px(6.))
                .child(
                    t.field("open-source")
                        .flex_1()
                        .min_w_0()
                        .h(px(36.))
                        .child(t.glyph(
                            if batch {
                                Icon::FolderOpen
                            } else {
                                Icon::ImagePlus
                            },
                            16.,
                        ))
                        .child(label(
                            if batch {
                                "Select folder"
                            } else {
                                "Select image"
                            },
                            13.,
                        ))
                        .child(spacer())
                        .child(
                            t.small(if batch {
                                format!("{MOD}⇧O")
                            } else {
                                format!("{MOD}O")
                            })
                            .text_size(px(11.)),
                        )
                        .on_click(click(cx, move |s, _, cx| {
                            s.pick(if batch { Pick::Folder } else { Pick::Images }, cx)
                        })),
                )
                .child(
                    t.icon_btn("paste", Icon::ClipboardPaste, format!("Paste  {MOD}V"))
                        .on_click(click(cx, |s, _, cx| s.paste(cx))),
                )
        }
    }

    fn model_field(&self, short: bool, t: Theme, cx: &Context<Self>) -> Div {
        let model = &self.prefs.options.model;
        let small = self.prefs.options.scale.small();
        let file = model.artifact(small);
        let installed = self.installed(model, small);
        column()
            .gap(px(7.))
            .child(
                row()
                    .h(px(20.))
                    .child(title("AI model"))
                    .child(spacer())
                    .when_some(file, |r, f| {
                        r.child(t.small(f.size_label()).text_size(px(11.)))
                    }),
            )
            .child(
                t.field("model")
                    .child(
                        row()
                            .text_color(t.accent)
                            .child(t.glyph(model_icon(model), 16.).text_color(t.accent)),
                    )
                    .child(
                        label(model.title().into_owned(), 13.)
                            .font_weight(FontWeight::MEDIUM)
                            .flex_1(),
                    )
                    .when(!installed, |v| v.child(t.glyph(Icon::CloudDownload, 14.)))
                    .child(t.glyph(Icon::ChevronsUpDown, 14.))
                    .on_click(click(cx, |s, _, _| s.sheet = Some(Sheet::Models))),
            )
            .when(!short, |v| {
                v.child(t.small(model.description()).text_size(px(11.)).pl(px(2.)))
            })
    }

    fn scale_field(&self, t: Theme, cx: &Context<Self>) -> Div {
        let scale = self.prefs.options.scale;
        let custom = scale.width.is_some() || ![2, 3, 4, 8].contains(&scale.factor);
        let can_double = scale.width.is_none() && (2..=4).contains(&scale.factor);
        let double = text_toggle(t, "double", "Double Upscayl", scale.double)
            .when(!can_double, |v| v.opacity(0.5).cursor_default())
            .when(can_double, |v| {
                v.on_click(click(cx, |s, _, _| {
                    s.prefs.options.scale.double = !s.prefs.options.scale.double
                }))
            });
        let value = if scale.double {
            format!("{}× total", scale.effective())
        } else if custom {
            scale
                .width
                .map(|w| format!("{w} px"))
                .unwrap_or_else(|| format!("{}×", scale.factor))
        } else {
            String::new()
        };
        column()
            .gap(px(9.))
            .child(
                row()
                    .child(title("Image scale"))
                    .child(spacer())
                    .child(t.small(value)),
            )
            .child(
                t.track()
                    .children([2, 3, 4, 8].map(|v| {
                        t.segment(("factor", v as usize), !custom && scale.factor == v)
                            .child(format!("{v}×"))
                            .on_click(click(cx, move |s, _, _| {
                                let scale = &mut s.prefs.options.scale;
                                scale.factor = v;
                                scale.width = None;
                                if v > 4 {
                                    scale.double = false;
                                }
                            }))
                    }))
                    .child(
                        t.segment("custom", custom)
                            .flex_none()
                            .w(px(69.))
                            .child("Custom")
                            .on_click(click(cx, |s, _, _| s.custom_size())),
                    ),
            )
            .child(double)
    }

    fn output_fields(&self, t: Theme, cx: &Context<Self>) -> Div {
        let options = &self.prefs.options;
        let destination = self.output();
        let location = destination
            .as_deref()
            .map(name)
            .unwrap_or_else(|| "Same as source".to_string());
        column()
            .gap(px(10.))
            .child(title("Output"))
            .child(
                t.field("destination")
                    .child(t.glyph(Icon::Folder, 16.))
                    .child(label(location, 13.).flex_1())
                    .child(t.glyph(Icon::ChevronDown, 14.))
                    .on_click(click(cx, |s, _, _| s.sheet = Some(Sheet::Destination))),
            )
            .child(
                t.track().children(
                    [
                        (Format::Png, "PNG"),
                        (Format::Jpeg, "JPG"),
                        (Format::Webp, "WebP"),
                    ]
                    .map(|(format, text)| {
                        t.segment(text, options.format == format)
                            .child(text)
                            .on_click(click(cx, move |s, _, _| s.prefs.options.format = format))
                    }),
                ),
            )
            .when(options.format != Format::Png, |c| {
                c.child(
                    row()
                        .h(px(26.))
                        .child(t.small("Quality"))
                        .child(spacer())
                        .child(
                            t.icon_btn("quality-less", Icon::Minus, "Lower quality")
                                .size(px(23.))
                                .on_click(click(cx, |s, _, _| {
                                    let q = &mut s.prefs.options.quality;
                                    *q = q.saturating_sub(5).max(1);
                                })),
                        )
                        .child(
                            row()
                                .justify_center()
                                .w(px(48.))
                                .child(label(format!("{}%", options.quality), 12.)),
                        )
                        .child(
                            t.icon_btn("quality-more", Icon::Plus, "Higher quality")
                                .size(px(23.))
                                .on_click(click(cx, |s, _, _| {
                                    let q = &mut s.prefs.options.quality;
                                    *q = (*q + 5).min(100);
                                })),
                        ),
                )
            })
    }

    fn primary(&self, t: Theme, cx: &Context<Self>) -> Div {
        let frame = column()
            .flex_none()
            .gap(px(11.))
            .pt(px(12.))
            .mx(px(18.))
            .pb(px(6.));
        if let Some(job) = &self.running {
            return frame
                .child(
                    row()
                        .justify_between()
                        .child(title(job.text()))
                        .child(t.small(format!("{:.0}%", job.fraction() * 100.))),
                )
                .child(t.meter(job.fraction()))
                .child(
                    t.button("stop", false)
                        .h(px(36.))
                        .child(t.glyph(Icon::CircleStop, 16.))
                        .child("Stop")
                        .on_click(click(cx, |s, _, cx| s.cancel(cx))),
                );
        }
        let options = &self.prefs.options;
        let amount = self.entries.len();
        let has_model = self.installed(&options.model, options.scale.small());
        let install = !has_model && options.model.website().is_some();
        let choose = !has_model && !install;
        let inactive = self.loading || amount == 0 && has_model;
        let action = if choose {
            "Choose model".to_owned()
        } else if install && amount == 0 {
            "Download model".to_owned()
        } else if install {
            "Download & Upscayl".to_owned()
        } else if self.batch && amount > 1 {
            format!("Upscayl {amount} images")
        } else {
            "Upscayl".to_owned()
        };
        let dimensions_row = if let Some(source) = self.current().and_then(|e| e.size) {
            let out = options.dimensions(source);
            row()
                .justify_center()
                .gap(px(7.))
                .text_color(t.secondary())
                .child(label(dimensions(source), 12.))
                .child(t.glyph(Icon::ArrowRight, 13.))
                .child(match out {
                    Ok(out) => label(dimensions(out), 13.)
                        .text_color(t.ink)
                        .font_weight(FontWeight::MEDIUM),
                    Err(_) => label("Too large", 12.).text_color(t.bad),
                })
        } else {
            row()
                .justify_center()
                .gap(px(5.))
                .text_color(t.secondary())
                .child(t.glyph(Icon::Shield, 12.))
                .child(label("Processed on this device", 11.))
        };
        frame.child(dimensions_row).child(
            t.button("upscale", true)
                .h(px(38.))
                .gap(px(8.))
                .child(
                    t.glyph(
                        if choose {
                            Icon::FolderOpen
                        } else if install {
                            Icon::Download
                        } else {
                            Icon::ImageUpscale
                        },
                        17.,
                    )
                    .text_color(t.inverse),
                )
                .child(label(action, 14.).font_weight(FontWeight::SEMIBOLD))
                .when(inactive, |b| b.opacity(0.42).cursor_default())
                .when(!inactive, |b| {
                    b.on_click(click(cx, move |s, _, cx| {
                        if choose {
                            s.sheet = Some(Sheet::Models);
                        } else if amount == 0 {
                            let options = &s.prefs.options;
                            s.install(vec![(options.model.clone(), options.scale.small())], cx);
                        } else {
                            s.start(cx);
                        }
                    }))
                }),
        )
    }

    pub(super) fn toolbar(
        &self,
        layout: Layout,
        t: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let panel = self.prefs.show_sidebar;
        let mac = cfg!(target_os = "macos");
        let width = layout.width - layout.sidebar;
        let full = window.is_fullscreen();
        let compact = width < 855.;
        let ready = self.viewer.result.is_some();
        let has_image = !self.entries.is_empty();
        let icon = |id, svg, title| t.icon_btn(id, svg, title);
        let mut top = row()
            .flex_none()
            .h(px(TOP))
            .pl(px(if mac && !panel {
                84.
            } else if !panel {
                14.
            } else {
                3.
            }))
            .pr(px(12.))
            .gap(px(4.))
            .when(!panel, |r| {
                r.child(
                    icon("show-side", Icon::PanelLeft, "Show sidebar")
                        .on_click(click(cx, |s, _, _| s.prefs.show_sidebar = true)),
                )
            })
            .when(self.entries.len() > 1, |r| {
                r.child(
                    icon("prev", Icon::ChevronLeft, "Previous image")
                        .on_click(click(cx, |s, _, cx| s.navigate(-1, cx))),
                )
                .child(
                    icon("next", Icon::ChevronRight, "Next image")
                        .on_click(click(cx, |s, _, cx| s.navigate(1, cx))),
                )
            })
            .child(
                draggable()
                    .h_full()
                    .min_w(px(28.))
                    .flex_1()
                    .gap(px(10.))
                    .child(
                        label(
                            self.current()
                                .map(|e| name(&e.path))
                                .unwrap_or_else(|| "Preview".into()),
                            14.,
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(self.entries.len() > 1 && !compact, |r| {
                        r.child(t.small(format!("{} of {}", self.selected + 1, self.entries.len())))
                    }),
            );
        if ready {
            let compare = self.prefs.compare;
            let mut group = t.track().h(px(30.)).px(px(3.));
            for (idx, mode, svg, text) in [
                (0, Compare::Split, Icon::SeparatorVertical, "Split"),
                (1, Compare::Lens, Icon::Search, "Lens"),
                (2, Compare::SideBySide, Icon::Columns2, "Side by side"),
            ] {
                let selected = self.viewer.view == View::Compare && compare == mode;
                group = group.child(
                    t.segment(("view", idx as usize), selected)
                        .flex_none()
                        .px(px(if compact { 9. } else { 12. }))
                        .aria_label(text)
                        .child(t.glyph(svg, 14.))
                        .when(!compact, |v| v.child(text))
                        .on_click(click(cx, move |s, _, _| s.set_compare(mode))),
                );
            }
            top = top.child(group).child(t.separator());
        }
        if has_image {
            let zoom = self
                .viewer
                .zoom
                .map(|m| format!("{:.0}%", 100. * m))
                .unwrap_or_else(|| "Fit".into());
            top = top.child(
                row()
                    .gap(px(1.))
                    .child(
                        icon("zoom-out", Icon::Minus, "Zoom out  −")
                            .on_click(click(cx, |s, _, _| s.viewer.zoom_by(0.8))),
                    )
                    .child(
                        row()
                            .id("zoom")
                            .cursor_pointer()
                            .justify_center()
                            .min_w(px(41.))
                            .h(px(25.))
                            .rounded_full()
                            .gap(px(3.))
                            .hover(move |s| s.bg(t.ink(0.09)))
                            .child(label(zoom, 12.))
                            .child(t.glyph(Icon::ChevronDown, 11.))
                            .on_click(click(cx, |s, _, _| s.sheet = Some(Sheet::Zoom))),
                    )
                    .child(
                        icon("zoom-in", Icon::Plus, "Zoom in  +")
                            .on_click(click(cx, |s, _, _| s.viewer.zoom_by(1.25))),
                    ),
            );
            if ready {
                top = top
                    .child(t.separator())
                    .child(
                        icon("copy", Icon::Copy, "Copy output image")
                            .on_click(click(cx, |s, _, cx| s.copy_result(cx))),
                    )
                    .child(
                        icon("reveal", Icon::FolderOpen, "Show output in folder")
                            .on_click(click(cx, |s, _, cx| s.reveal(cx))),
                    );
            }
        }
        if width > 620. || !ready {
            top = top.child(
                icon(
                    "fullscreen",
                    if full { Icon::Minimize } else { Icon::Expand },
                    "Toggle full screen  F11",
                )
                .on_click(click(cx, |_, w, _| w.toggle_fullscreen())),
            );
        }
        if !mac && !full {
            top = top
                .child(t.separator())
                .child(
                    icon("min", Icon::Minus, "Minimize")
                        .on_click(click(cx, |_, w, _| w.minimize_window())),
                )
                .child(
                    icon(
                        "maximize",
                        if window.is_maximized() {
                            Icon::Minimize2
                        } else {
                            Icon::Maximize2
                        },
                        "Maximize or restore",
                    )
                    .on_click(click(cx, |_, w, _| w.zoom_window())),
                )
                .child(
                    icon("close", Icon::X, "Close").on_click(click(cx, |s, w, cx| s.close(w, cx))),
                );
        }
        top
    }

    pub(super) fn reveal(&self, cx: &mut Context<Self>) {
        if let Some(export) = self.export() {
            if cfg!(target_os = "linux") {
                if let Some(path) = export.path.parent() {
                    cx.open_with_system(path);
                }
            } else {
                cx.reveal_path(&export.path);
            }
        }
    }

    pub(super) fn status(&self, layout: Layout, t: Theme, cx: &Context<Self>) -> Div {
        let bar = row()
            .h(px(STATUS))
            .flex_none()
            .px(px(15.))
            .gap(px(8.))
            .border_t_1()
            .border_color(t.ink(0.065))
            .text_color(t.secondary())
            .text_size(px(12.));
        let Some(item) = self.current() else {
            return bar
                .child(t.glyph(Icon::Image, 14.))
                .child(if self.batch {
                    "No images in queue"
                } else {
                    "No image selected"
                })
                .child(spacer())
                .child(t.small("Upscayl").text_size(px(11.)));
        };
        let mut bar = bar.child(t.glyph(Icon::Scan, 14.));
        if let Some(size) = item.size {
            bar = bar.child(label(dimensions(size), 12.));
        }
        let compact = layout.viewport.w < 730.;
        if let Some(export) = &item.exported {
            bar = bar
                .child(t.glyph(Icon::ArrowRight, 12.))
                .child(label(dimensions(export.dimensions), 12.).text_color(t.ink))
                .child(t.separator())
                .child(label(
                    export
                        .path
                        .extension()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_uppercase(),
                    11.,
                ))
                .child(label(bytes(export.bytes), 12.));
            if !compact {
                bar = bar
                    .child(t.separator())
                    .child(t.glyph(Icon::CircleCheck, 14.).text_color(t.good))
                    .child(label(
                        format!(
                            "{} · {:.1} s",
                            export.engine.label(),
                            export.elapsed.as_secs_f32()
                        ),
                        12.,
                    ));
            }
            bar = bar.child(spacer());
            if self.viewer.result.is_some() {
                bar = bar.child(
                    t.track().h(px(25.)).p(px(2.)).children(
                        [
                            (View::Original, "Original"),
                            (View::Compare, "Compare"),
                            (View::Result, "Upscaled"),
                        ]
                        .map(|(view, text)| {
                            t.segment(text, self.viewer.view == view)
                                .flex_none()
                                .px(px(if compact { 6. } else { 10. }))
                                .text_size(px(11.))
                                .child(text)
                                .on_click(click(cx, move |s, _, _| {
                                    s.viewer.view = view;
                                    s.viewer.reset();
                                }))
                        }),
                    ),
                );
            }
        } else {
            bar = bar
                .child(t.separator())
                .child(label(
                    item.path
                        .extension()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_uppercase(),
                    11.,
                ))
                .child(label(bytes(item.bytes), 12.))
                .child(spacer());
            if let Some(e) = &item.failure {
                bar = bar.child(label(e.clone(), 12.).text_color(t.bad));
            } else if let Some(job) = &self.running {
                bar = bar
                    .child(label(job.text(), 12.))
                    .child(div().w(px(120.)).child(t.meter(job.fraction())));
            } else {
                bar = bar.child(label("Original", 12.));
            }
        }
        bar
    }

    pub(super) fn filmstrip(&self, layout: Layout, t: Theme, cx: &Context<Self>) -> Div {
        let count = ((layout.viewport.w - 172.) / 70.).floor().clamp(2., 15.) as usize;
        let start = self
            .selected
            .saturating_sub(count / 2)
            .min(self.entries.len().saturating_sub(count));
        let mut strip = row()
            .flex_none()
            .h(px(layout.film))
            .gap(px(8.))
            .px(px(15.))
            .border_t_1()
            .border_color(t.ink(0.07));
        for (index, item) in self.entries.iter().enumerate().skip(start).take(count) {
            let chosen = self.selected == index;
            let pending = self
                .running
                .as_ref()
                .is_some_and(|job| job.installer.is_none() && job.index == index);
            let good = item.exported.is_some() && item.failure.is_none();
            let failed = item.failure.is_some();
            let tip = name(&item.path);
            strip = strip.child(
                row()
                    .relative()
                    .id(("thumb", index))
                    .w(px(62.))
                    .h(px(55.))
                    .cursor_pointer()
                    .justify_center()
                    .border_2()
                    .rounded(px(9.))
                    .border_color(if chosen { t.accent } else { t.ink(0.) })
                    .hover(move |s| s.bg(t.ink(0.08)))
                    .aria_label(tip)
                    .when_some(item.thumbnail.clone(), |r, p| {
                        r.child(
                            img(p)
                                .object_fit(ObjectFit::Cover)
                                .w(px(54.))
                                .h(px(47.))
                                .rounded(px(5.)),
                        )
                    })
                    .when(item.thumbnail.is_none(), |r| {
                        r.child(t.glyph(Icon::Image, 16.).text_color(t.secondary()))
                    })
                    .when(good || failed || pending, |r| {
                        r.child(
                            row()
                                .absolute()
                                .bottom(px(4.))
                                .right(px(4.))
                                .justify_center()
                                .size(px(16.))
                                .rounded_full()
                                .bg(if pending {
                                    t.accent
                                } else if failed {
                                    t.bad
                                } else {
                                    t.good
                                })
                                .text_color(rgb(0x16191c))
                                .child(
                                    t.glyph(
                                        if pending {
                                            Icon::Clock
                                        } else if failed {
                                            Icon::X
                                        } else {
                                            Icon::Check
                                        },
                                        11.,
                                    )
                                    .text_color(t.inverse),
                                ),
                        )
                    })
                    .on_click(click(cx, move |s, _, cx| s.select(index, cx))),
            );
        }
        strip
            .child(spacer())
            .child(
                t.icon_btn("add-images", Icon::ImagePlus, "Add images")
                    .on_click(click(cx, |s, _, cx| s.pick(Pick::Images, cx))),
            )
            .child(
                t.icon_btn("add-folder", Icon::FolderPlus, "Add folder")
                    .on_click(click(cx, |s, _, cx| s.pick(Pick::Folder, cx))),
            )
            .child(
                t.icon_btn("clear", Icon::Trash, "Clear queue")
                    .on_click(click(cx, |s, _, cx| s.clear(cx))),
            )
    }

    pub(super) fn with_resize_edges(
        &self,
        mut shell: Stateful<Div>,
        window: &Window,
    ) -> Stateful<Div> {
        if cfg!(target_os = "macos") || window.is_maximized() || window.is_fullscreen() {
            return shell;
        }
        use ResizeEdge::*;
        for (edge, cursor) in [
            (Top, CursorStyle::ResizeUpDown),
            (Bottom, CursorStyle::ResizeUpDown),
            (Left, CursorStyle::ResizeLeftRight),
            (Right, CursorStyle::ResizeLeftRight),
            (TopLeft, CursorStyle::ResizeUpLeftDownRight),
            (TopRight, CursorStyle::ResizeUpRightDownLeft),
            (BottomLeft, CursorStyle::ResizeUpRightDownLeft),
            (BottomRight, CursorStyle::ResizeUpLeftDownRight),
        ] {
            let corner = !matches!(edge, Top | Bottom | Left | Right);
            let area = div()
                .absolute()
                .cursor(cursor)
                .when(matches!(edge, Top | TopLeft | TopRight), |s| s.top_0())
                .when(matches!(edge, Bottom | BottomLeft | BottomRight), |s| {
                    s.bottom_0()
                })
                .when(matches!(edge, Left | TopLeft | BottomLeft), |s| s.left_0())
                .when(matches!(edge, Right | TopRight | BottomRight), |s| {
                    s.right_0()
                })
                .when(corner, |s| s.size(px(8.)))
                .when(matches!(edge, Top | Bottom), |s| s.w_full().h(px(4.)))
                .when(matches!(edge, Left | Right), |s| s.h_full().w(px(4.)))
                .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                    cx.stop_propagation();
                    w.start_window_resize(edge);
                });
            shell = shell.child(area);
        }
        shell
    }
}
