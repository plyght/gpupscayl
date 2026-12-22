use super::{
    browser::overlay,
    controls::{model_icon, text_toggle},
    *,
};
use crate::prefs::Appearance;
use gpui::{ClipboardItem, Div, FontWeight, Stateful};
use upscayl_core::{Engine, Scale};
use upscayl_models::{MODELS, Model};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tab {
    General,
    Processing,
    Output,
    Keys,
    Activity,
}

pub(super) enum Sheet {
    Error(String),
    Settings(Tab),
    Adapters,
    Recent,
    Quit,
    Models,
    Destination,
    Zoom,
    Resize(SizeInput),
}

pub(super) struct SizeInput {
    pixels: bool,
    value: String,
    all: bool,
}

impl SizeInput {
    fn new(scale: Scale, pixels: bool, source: Option<Dimensions>) -> Self {
        let value = if pixels {
            scale
                .width
                .or_else(|| scale.dimensions(source?).ok().map(|v| v.0))
                .unwrap_or(1920)
        } else {
            scale.effective()
        };
        Self {
            pixels,
            value: value.to_string(),
            all: true,
        }
    }

    fn edit(&mut self, value: &str) {
        if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
            return;
        }
        let mut next = if self.all {
            String::new()
        } else {
            self.value.clone()
        };
        next.push_str(value);
        if next.len() <= if self.pixels { 5 } else { 2 } {
            self.value = next;
            self.all = false;
        }
    }

    fn step(&mut self, increase: bool) {
        let n = self.value.parse::<u32>().unwrap_or_default();
        self.value = if increase {
            n.saturating_add(1)
        } else {
            n.saturating_sub(1)
        }
        .clamp(1, if self.pixels { 65535 } else { 16 })
        .to_string();
        self.all = true;
    }

    fn scale(&self) -> Scale {
        let n = self.value.parse().unwrap_or_default();
        if self.pixels {
            Scale {
                width: Some(n),
                ..Scale::default()
            }
        } else {
            Scale {
                factor: n,
                double: false,
                width: None,
            }
        }
    }
}

fn dialog(t: Theme, text: &'static str, width: f32, cx: &Context<Studio>) -> Div {
    t.plate().w(px(width)).p(px(16.)).gap(px(12.)).child(
        row()
            .pl(px(4.))
            .child(label(text, 16.).font_weight(FontWeight::SEMIBOLD))
            .child(spacer())
            .child(
                t.icon_btn("close-sheet", Icon::X, "Close  Esc")
                    .on_click(click(cx, |s, _, _| s.sheet = None)),
            ),
    )
}

fn help(t: Theme, text: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(t.secondary())
        .child(text.into())
}

impl Studio {
    pub(super) fn custom_size(&mut self) {
        let scale = self.prefs.options.scale;
        self.size_input(scale.width.is_some() || [2, 3, 4, 8].contains(&scale.factor));
    }

    fn size_input(&mut self, pixels: bool) {
        self.sheet = Some(Sheet::Resize(SizeInput::new(
            self.prefs.options.scale,
            pixels,
            self.current().and_then(|e| e.size),
        )));
    }

    fn size_preview(&self, input: &SizeInput) -> anyhow::Result<String> {
        let mut options = self.prefs.options.clone();
        options.scale = input.scale();
        options.validate()?;
        if let Some(source) = self.current().and_then(|e| e.size) {
            let out = options.dimensions(source)?;
            Ok(format!("{}  →  {} px", dimensions(source), dimensions(out)))
        } else {
            Ok("Original proportions will be preserved".into())
        }
    }

    fn apply_size(&mut self) {
        if let Some(Sheet::Resize(input)) = &self.sheet
            && self.size_preview(input).is_ok()
        {
            self.prefs.options.scale = input.scale();
            self.sheet = None;
        }
    }

    fn zoom_to(&mut self, zoom: Option<f32>) {
        self.viewer.reset();
        self.viewer.zoom = zoom;
        self.sheet = None;
    }

    pub(super) fn sheet_key(
        &mut self,
        event: &KeyDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let primary = key.modifiers.platform || key.modifiers.control;
        match (key.key.as_str(), self.sheet.as_mut()) {
            ("escape", Some(Sheet::Adapters)) => {
                self.sheet = Some(Sheet::Settings(Tab::Processing))
            }
            ("escape", _) => self.sheet = None,
            ("enter" | "return", Some(Sheet::Resize(_))) => self.apply_size(),
            ("enter" | "return", Some(Sheet::Error(_))) => self.sheet = None,
            ("0", Some(Sheet::Zoom)) => self.zoom_to(None),
            ("1", Some(Sheet::Zoom)) => self.zoom_to(Some(1.)),
            ("a", Some(Sheet::Resize(v))) if primary => v.all = true,
            ("v", Some(Sheet::Resize(_))) if primary => self.paste_size(cx),
            ("backspace" | "delete", Some(Sheet::Resize(v))) => {
                if v.all {
                    v.value.clear();
                } else {
                    v.value.pop();
                }
                v.all = false;
            }
            ("up" | "down", Some(Sheet::Resize(v))) => v.step(key.key == "up"),
            (_, Some(Sheet::Resize(v))) if !primary => {
                v.edit(key.key_char.as_deref().unwrap_or(&key.key))
            }
            _ => {}
        }
    }

    pub(super) fn paste_size(&self, cx: &mut Context<Self>) {
        if !matches!(self.sheet, Some(Sheet::Resize(_))) {
            return;
        }
        let read = cx.read_from_clipboard_async();
        cx.spawn(async move |s, cx| {
            if let Ok(Some(item)) = read.await
                && let Some(text) = item.text()
            {
                let _ = s.update(cx, |s, cx| {
                    if let Some(Sheet::Resize(v)) = s.sheet.as_mut() {
                        v.edit(text.trim());
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn sheet_view(
        &self,
        sheet: &Sheet,
        t: Theme,
        window: &Window,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let max_h = f32::from(window.viewport_size().height) - 64.;
        let card = match sheet {
            Sheet::Error(message) => self.error_dialog(message, t, cx),
            Sheet::Quit => self.quit_dialog(t, cx),
            Sheet::Settings(tab) => self.preferences(*tab, t, cx),
            Sheet::Adapters => self.adapter_list(t, max_h, cx),
            Sheet::Recent => self.recents(t, max_h, cx),
            Sheet::Models => self.model_list(t, max_h, cx),
            Sheet::Resize(input) => self.resize_dialog(input, t, cx),
            Sheet::Zoom => self.zoom_dialog(t, cx),
            Sheet::Destination => self.destination_dialog(t, cx),
        };
        overlay("sheet", card, cx, false)
    }

    fn error_dialog(&self, message: &str, t: Theme, cx: &Context<Self>) -> Div {
        let text = message.to_owned();
        dialog(t, "Couldn’t finish", 424., cx)
            .child(
                div()
                    .id("message")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .px(px(4.))
                    .child(message.to_owned()),
            )
            .child(
                row()
                    .gap(px(8.))
                    .child(
                        t.button("copy-error", false)
                            .child(t.glyph(Icon::Copy, 14.))
                            .child("Copy details")
                            .on_click(click(cx, move |s, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                s.sheet = None;
                                s.toast("Details copied", cx);
                            })),
                    )
                    .child(spacer())
                    .child(
                        t.button("dismiss", true)
                            .child("OK")
                            .on_click(click(cx, |s, _, _| s.sheet = None)),
                    ),
            )
    }

    fn quit_dialog(&self, t: Theme, cx: &Context<Self>) -> Div {
        let downloading = self
            .running
            .as_ref()
            .is_some_and(|job| job.installer.is_some());
        let (heading, text) = if downloading {
            (
                "Stop downloading and quit?",
                "Installed models will stay on this device. Partial downloads will be discarded.",
            )
        } else {
            (
                "Stop upscaling and quit?",
                "Images already saved will stay in the output folder. The unfinished image will be discarded.",
            )
        };
        let buttons = row()
            .justify_end()
            .gap(px(8.))
            .child(
                t.button("stay", false)
                    .child("Keep working")
                    .on_click(click(cx, |s, _, _| s.sheet = None)),
            )
            .child(
                t.button("quit", false)
                    .text_color(t.bad)
                    .child("Stop and quit")
                    .on_click(click(cx, |s, _, cx| {
                        s.sheet = None;
                        if s.running.is_some() {
                            s.quitting = true;
                            s.cancel(cx);
                        } else {
                            cx.quit();
                        }
                    })),
            );
        dialog(t, heading, 405., cx)
            .child(help(t, text).px(px(4.)))
            .child(buttons)
    }

    fn zoom_dialog(&self, t: Theme, cx: &Context<Self>) -> Div {
        dialog(t, "Zoom", 258., cx).child(column().gap(px(2.)).children(
            [0, 25, 50, 100, 150, 200, 400, 800].map(|percent| {
                let zoom = (percent != 0).then_some(percent as f32 / 100.);
                let selected = self.viewer.zoom == zoom;
                t.menu_row(("zoom-value", percent as usize), selected)
                    .child(if percent == 0 {
                        "Fit image".to_owned()
                    } else {
                        format!("{percent}%")
                    })
                    .child(spacer())
                    .when(selected, |v| v.child(t.glyph(Icon::Check, 14.)))
                    .on_click(click(cx, move |s, _, _| s.zoom_to(zoom)))
            }),
        ))
    }

    fn destination_dialog(&self, t: Theme, cx: &Context<Self>) -> Div {
        let automatic = self.prefs.output.is_none();
        let is_import = self.has_imports();
        let location = self
            .output()
            .or_else(|| self.current()?.path.parent().map(Path::to_owned));
        dialog(t, "Output folder", 414., cx)
            .when_some(location, |v, p| {
                v.child(help(t, p.display().to_string()).px(px(5.)))
            })
            .child(
                column()
                    .gap(px(4.))
                    .child(
                        t.menu_row("use-source", automatic)
                            .h(px(38.))
                            .child(t.glyph(Icon::Folder, 16.))
                            .child(if is_import {
                                "Pictures / Upscayl"
                            } else {
                                "Same as source"
                            })
                            .child(spacer())
                            .when(automatic, |v| v.child(t.glyph(Icon::Check, 15.)))
                            .on_click(click(cx, |s, _, _| {
                                s.prefs.output = None;
                                s.sheet = None;
                            })),
                    )
                    .child(
                        t.menu_row("choose-folder", !automatic)
                            .h(px(38.))
                            .child(t.glyph(Icon::FolderOpen, 16.))
                            .child("Choose folder…")
                            .child(spacer())
                            .child(t.glyph(Icon::ChevronRight, 14.))
                            .on_click(click(cx, |s, _, cx| s.pick(Pick::Output, cx))),
                    ),
            )
            .child(t.divider())
            .child(
                text_toggle(
                    t,
                    "remember",
                    "Remember output folder",
                    self.prefs.remember_output,
                )
                .px(px(6.))
                .on_click(click(cx, |s, _, _| {
                    s.prefs.remember_output = !s.prefs.remember_output
                })),
            )
    }

    fn resize_dialog(&self, input: &SizeInput, t: Theme, cx: &Context<Self>) -> Div {
        let preview = self.size_preview(input);
        let ok = preview.is_ok();
        let step = |increase| {
            t.icon_btn(
                if increase { "step-up" } else { "step-down" },
                if increase { Icon::Plus } else { Icon::Minus },
                if increase { "Increase" } else { "Decrease" },
            )
            .on_click(click(cx, move |s, _, _| {
                if let Some(Sheet::Resize(v)) = &mut s.sheet {
                    v.step(increase);
                }
            }))
        };
        dialog(t, "Custom size", 370., cx)
            .child(
                t.track()
                    .children([(true, "Width"), (false, "Scale")].map(|(pixels, text)| {
                        t.segment(text, input.pixels == pixels)
                            .child(text)
                            .on_click(click(cx, move |s, _, _| s.size_input(pixels)))
                    })),
            )
            .child(
                row()
                    .gap(px(12.))
                    .justify_center()
                    .child(step(false))
                    .child(
                        row()
                            .id("amount")
                            .h(px(43.))
                            .w(px(166.))
                            .rounded(px(9.))
                            .cursor_text()
                            .bg(t.ink(0.045))
                            .border_1()
                            .border_color(if ok { t.accent } else { t.bad })
                            .justify_center()
                            .gap(px(4.))
                            .child(
                                label(input.value.clone(), 19.)
                                    .line_height(px(26.))
                                    .when(input.all, |v| v.bg(t.accent.opacity(0.30)))
                                    .when(!input.all, |v| v.border_r_1().border_color(t.accent)),
                            )
                            .child(t.small(if input.pixels { "px" } else { "×" }))
                            .on_click(click(cx, |s, _, _| {
                                if let Some(Sheet::Resize(v)) = &mut s.sheet {
                                    v.all = true;
                                }
                            })),
                    )
                    .child(step(true)),
            )
            .child(
                row().justify_center().child(
                    help(t, preview.unwrap_or_else(|e| e.to_string()))
                        .when(!ok, |v| v.text_color(t.bad)),
                ),
            )
            .child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        t.button("cancel-size", false)
                            .child("Cancel")
                            .on_click(click(cx, |s, _, _| s.sheet = None)),
                    )
                    .child(
                        t.button("apply", true)
                            .child("Apply")
                            .when(!ok, |v| v.opacity(0.45).cursor_default())
                            .on_click(click(cx, |s, _, _| s.apply_size())),
                    ),
            )
    }

    fn model_list(&self, t: Theme, max_h: f32, cx: &Context<Self>) -> Div {
        let small = self.prefs.options.scale.small();
        let models = MODELS
            .into_iter()
            .chain(self.prefs.custom_models.iter().cloned().map(Model::Custom));
        let list = column()
            .id("model-list")
            .max_h(px((max_h - 134.).min(420.)))
            .overflow_y_scroll()
            .gap(px(2.))
            .children(models.enumerate().map(|(i, model)| {
                let selected = self.prefs.options.model == model;
                let info = model.artifact(small);
                let local = self.installed(&model, small);
                let mut item = t
                    .menu_row(("model-choice", i), selected)
                    .h(px(53.))
                    .child(t.glyph(model_icon(&model), 18.).text_color(t.accent))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .child(title(model.title().into_owned()))
                            .child(t.small(model.description())),
                    )
                    .when_some(info, |v, f| {
                        v.child(
                            t.small(format!("{}×   {}", f.scale, f.size_label()))
                                .text_size(px(11.)),
                        )
                    })
                    .when(info.is_some(), |v| {
                        let model = model.clone();
                        let icon = if local {
                            Icon::HardDrive
                        } else {
                            Icon::CloudDownload
                        };
                        let tip = if local {
                            "Show installed model"
                        } else {
                            "Download for offline use"
                        };
                        v.child(
                            t.icon_btn(("install", i), icon, tip)
                                .size(px(23.))
                                .on_click(click(cx, move |s, _, cx| {
                                    if local {
                                        cx.reveal_path(&model.path(&s.paths.models, small));
                                    } else {
                                        s.install(vec![(model.clone(), small)], cx);
                                    }
                                })),
                        )
                    })
                    .child(row().size(px(16.)).when(selected, |v| {
                        v.child(t.glyph(Icon::Check, 16.).text_color(t.accent))
                    }));
                if let Some(url) = model.website() {
                    item = item.child(
                        t.icon_btn(("source", i), Icon::ArrowUpRight, "Model source")
                            .size(px(22.))
                            .on_click(click(cx, move |_, _, cx| cx.open_url(url))),
                    );
                } else {
                    let remove = model.clone();
                    item = item.child(
                        t.icon_btn(("forget", i), Icon::X, "Remove from list")
                            .size(px(22.))
                            .on_click(click(cx, move |s, _, _| {
                                s.prefs
                                    .custom_models
                                    .retain(|p| Model::Custom(p.clone()) != remove);
                                if s.prefs.options.model == remove {
                                    s.prefs.options.model = Model::default();
                                }
                            })),
                    );
                }
                item.on_click(click(cx, move |s, _, _| {
                    s.prefs.options.model = model.clone();
                    s.sheet = None;
                }))
            }));

        let missing = upscayl_models::variants()
            .filter(|(m, small)| !self.installed(m, *small))
            .collect::<Vec<_>>();
        let footer = if let Some(job) = &self.running {
            row()
                .gap(px(10.))
                .child(title(job.text()))
                .child(div().flex_1().child(t.meter(job.fraction())))
                .child(t.small(format!("{:.0}%", job.fraction() * 100.)))
                .child(
                    t.button("cancel-install", false)
                        .child("Stop")
                        .on_click(click(cx, |s, _, cx| s.cancel(cx))),
                )
        } else {
            row()
                .gap(px(7.))
                .child(
                    t.button("import-model", false)
                        .child(t.glyph(Icon::Import, 15.))
                        .child("Import PULSE…")
                        .on_click(click(cx, |s, _, cx| s.pick(Pick::Models, cx))),
                )
                .child(
                    t.button("import-folder", false)
                        .child(t.glyph(Icon::FolderPlus, 15.))
                        .child("Add folder…")
                        .on_click(click(cx, |s, _, cx| s.pick(Pick::ModelDir, cx))),
                )
                .child(spacer())
                .when(!missing.is_empty(), |r| {
                    r.child(
                        t.button("install-all", false)
                            .child(t.glyph(Icon::Download, 15.))
                            .child("Install all")
                            .on_click(click(cx, move |s, _, cx| s.install(missing.clone(), cx))),
                    )
                })
        };
        dialog(t, "AI models", 486., cx)
            .child(list)
            .child(t.divider())
            .child(footer)
    }

    fn recents(&self, t: Theme, max_h: f32, cx: &Context<Self>) -> Div {
        let card = dialog(t, "Recent images", 485., cx);
        if self.prefs.recent.is_empty() {
            return card.child(
                row()
                    .justify_center()
                    .h(px(90.))
                    .child(t.small("No recent images")),
            );
        }
        card.child(
            column()
                .id("recent-list")
                .max_h(px((max_h - 130.).min(360.)))
                .overflow_y_scroll()
                .children(self.prefs.recent.iter().enumerate().map(|(i, path)| {
                    let path = path.clone();
                    t.menu_row(("recent-image", i), false)
                        .h(px(47.))
                        .child(t.glyph(Icon::FileImage, 17.))
                        .child(column().min_w_0().flex_1().child(title(name(&path))).child(
                            t.small(path.parent().unwrap_or(Path::new("")).display().to_string()),
                        ))
                        .on_click(click(cx, move |s, _, cx| {
                            if !s.busy() {
                                s.sheet = None;
                                s.import(vec![path.clone()], s.batch, cx);
                            }
                        }))
                })),
        )
        .child(t.divider())
        .child(
            row().justify_end().child(
                t.button("clear-recents", false)
                    .child("Clear recent images")
                    .on_click(click(cx, |s, _, _| {
                        s.prefs.recent.clear();
                        s.sheet = None;
                    })),
            ),
        )
    }

    fn general_settings(&self, content: Div, t: Theme, cx: &Context<Self>) -> Div {
        let p = &self.prefs;
        content
            .child(
                row().child("Appearance").child(spacer()).child(
                    t.track().w(px(242.)).children(
                        [
                            (Appearance::System, "System"),
                            (Appearance::Light, "Light"),
                            (Appearance::Dark, "Dark"),
                        ]
                        .map(|(mode, name)| {
                            t.segment(name, p.appearance == mode)
                                .child(name)
                                .on_click(click(cx, move |s, _, _| s.prefs.appearance = mode))
                        }),
                    ),
                ),
            )
            .child(t.divider())
            .child(
                text_toggle(t, "labels", "Show comparison labels", p.show_labels)
                    .on_click(click(cx, |s, _, _| {
                        s.prefs.show_labels = !s.prefs.show_labels
                    })),
            )
            .child(
                row()
                    .child("Lens size")
                    .child(spacer())
                    .child(t.track().w(px(242.)).children(
                        [(150, "Small"), (216, "Medium"), (316, "Large")].map(|(n, name)| {
                            t.segment(name, p.lens_size == n)
                                .child(name)
                                .on_click(click(cx, move |s, _, _| s.prefs.lens_size = n))
                        }),
                    )),
            )
            .child(t.divider())
            .child(
                text_toggle(
                    t,
                    "notifications",
                    "Notify when finished in background",
                    p.notifications,
                )
                .on_click(click(cx, |s, _, _| {
                    s.prefs.notifications = !s.prefs.notifications
                })),
            )
            .child(
                row().mt(px(25.)).child(
                    t.button("reset-prefs", false)
                        .child("Restore defaults")
                        .when(self.busy(), |v| v.opacity(0.50).cursor_default())
                        .on_click(click(cx, |s, _, cx| {
                            if s.busy() {
                                return;
                            }
                            s.prefs = Preferences {
                                recent: std::mem::take(&mut s.prefs.recent),
                                custom_models: std::mem::take(&mut s.prefs.custom_models),
                                ..Preferences::default()
                            };
                            s.sheet = None;
                            s.viewer.reset();
                            s.toast("Default settings restored", cx);
                        })),
                ),
            )
    }

    fn detect_adapters(&mut self, cx: &mut Context<Self>) {
        if !Engine::HAS_GPU {
            return;
        }
        self.adapters = None;
        let job = cx
            .background_executor()
            .spawn(async { upscayl_core::adapters() });
        cx.spawn(async move |this, cx| {
            let adapters = job.await;
            let _ = this.update(cx, |s, cx| {
                s.adapters = Some(adapters);
                cx.notify();
            });
        })
        .detach();
    }

    fn adapter_list(&self, t: Theme, max_h: f32, cx: &Context<Self>) -> Div {
        let selected = self.prefs.options.adapter.as_deref();
        let any = t
            .menu_row("gpu-default", selected.is_none())
            .h(px(38.))
            .child("System choice")
            .child(spacer())
            .when(selected.is_none(), |v| v.child(t.glyph(Icon::Check, 15.)))
            .on_click(click(cx, |s, _, _| {
                s.prefs.options.adapter = None;
                s.sheet = Some(Sheet::Settings(Tab::Processing));
            }));
        let mut list = column()
            .id("adapters")
            .overflow_y_scroll()
            .max_h(px((max_h - 110.).min(365.)))
            .gap(px(2.))
            .child(any);
        match &self.adapters {
            Some(devices) if !devices.is_empty() => {
                list = list.children(devices.iter().enumerate().map(|(i, device)| {
                    let id = device.id.clone();
                    let chosen = selected == Some(id.as_str());
                    let kind = if device.hardware { "GPU" } else { "Software" };
                    t.menu_row(("adapter", i), chosen)
                        .h(px(54.))
                        .child(t.glyph(Icon::Cpu, 15.))
                        .child(
                            column()
                                .min_w_0()
                                .flex_1()
                                .child(title(device.name.clone()))
                                .child(t.small(format!("{kind}  ·  {id}"))),
                        )
                        .when(chosen, |v| v.child(t.glyph(Icon::Check, 15.)))
                        .on_click(click(cx, move |s, _, _| {
                            s.prefs.options.adapter = Some(id.clone());
                            s.sheet = Some(Sheet::Settings(Tab::Processing));
                        }))
                }));
            }
            Some(_) => {
                list = list.child(help(
                    t,
                    "No GPU found. Select Automatic to allow CPU processing.",
                ))
            }
            None => list = list.child(help(t, "Checking for GPUs…")),
        }
        dialog(t, "GPU adapter", 470., cx).child(list)
    }

    fn adapter_field(&self, t: Theme, cx: &Context<Self>) -> Div {
        let value = match (&self.prefs.options.adapter, &self.adapters) {
            (None, _) => "System choice",
            (Some(_), None) => "Checking for GPUs…",
            (Some(id), Some(devices)) => devices
                .iter()
                .find(|d| &d.id == id)
                .map_or("Unavailable", |d| d.name.as_str()),
        };
        row().child("GPU adapter").child(spacer()).child(
            t.field("gpu-adapter")
                .w(px(257.))
                .child(label(value.to_owned(), 12.).flex_1())
                .child(t.glyph(Icon::ChevronDown, 14.))
                .on_click(click(cx, |s, _, _| s.sheet = Some(Sheet::Adapters))),
        )
    }

    fn processing_settings(&self, content: Div, t: Theme, cx: &Context<Self>) -> Div {
        let p = &self.prefs;
        let engines = [Engine::Auto, Engine::CoreMl, Engine::Gpu, Engine::Cpu]
            .into_iter()
            .filter(|e| e.supported());
        let detail = if Engine::HAS_COREML {
            "Automatic uses Core ML on Apple silicon and falls back to the CPU if needed."
        } else if Engine::HAS_GPU {
            "Automatic uses a hardware GPU when available and falls back to the CPU if needed."
        } else {
            "Automatic uses the CPU on this device."
        };
        let engine = t.track().w(px(257.)).children(engines.map(|engine| {
            t.segment(engine.label(), p.options.engine == engine)
                .child(engine.label())
                .on_click(click(cx, move |s, _, _| {
                    s.prefs.options.engine = engine;
                    if engine != Engine::Gpu {
                        s.prefs.options.adapter = None;
                    }
                }))
        }));
        let tile_sizes = [(0, "Auto"), (64, "64"), (128, "128"), (256, "256")];
        let tiles = t
            .track()
            .w(px(257.))
            .children(tile_sizes.map(|(value, text)| {
                t.segment(text, p.options.tile_size == value)
                    .child(text)
                    .on_click(click(cx, move |s, _, _| s.prefs.options.tile_size = value))
            }));
        let tta = text_toggle(t, "tta", "Test-time augmentation", p.options.tta)
            .on_click(click(cx, |s, _, _| {
                s.prefs.options.tta = !s.prefs.options.tta
            }));
        let directory = t
            .button("open-cache", false)
            .child(t.glyph(Icon::FolderOpen, 14.))
            .child("Open folder")
            .on_click(click(cx, |s, _, cx| {
                match std::fs::create_dir_all(&s.paths.models) {
                    Ok(()) => cx.open_with_system(&s.paths.models),
                    Err(e) => s.error(e.to_string(), cx),
                }
            }));
        let tile_info =
            "Smaller tiles use less memory. Each engine limits the tile size to fit the model.";
        let tta_info =
            "Average eight orientations to reduce artifacts. This takes about eight times longer.";
        content
            .child(
                column()
                    .gap(px(7.))
                    .child(row().child("Engine").child(spacer()).child(engine))
                    .when(p.options.engine == Engine::Gpu, |v| {
                        v.child(self.adapter_field(t, cx))
                    })
                    .when(p.options.engine != Engine::Gpu, |v| {
                        v.child(help(t, detail))
                    }),
            )
            .child(t.divider())
            .child(
                column()
                    .gap(px(7.))
                    .child(row().child("Tile size").child(spacer()).child(tiles))
                    .child(help(t, tile_info)),
            )
            .child(t.divider())
            .child(column().gap(px(5.)).child(tta).child(help(t, tta_info)))
            .child(t.divider())
            .child(row().child("Model folder").child(spacer()).child(directory))
    }

    fn output_settings(&self, content: Div, t: Theme, cx: &Context<Self>) -> Div {
        let p = &self.prefs;
        let folder = text_toggle(
            t,
            "remember-output",
            "Remember output folder",
            p.remember_output,
        )
        .on_click(click(cx, |s, _, _| {
            s.prefs.remember_output = !s.prefs.remember_output
        }));
        let recursive = text_toggle(t, "recursive", "Include subfolders in batches", p.recursive)
            .on_click(click(cx, |s, _, _| s.prefs.recursive = !s.prefs.recursive));
        let metadata = text_toggle(
            t,
            "metadata",
            "Copy image metadata",
            p.options.copy_metadata,
        )
        .on_click(click(cx, |s, _, _| {
            s.prefs.options.copy_metadata = !s.prefs.options.copy_metadata
        }));
        let overwrite = text_toggle(
            t,
            "overwrite",
            "Replace previous exports",
            p.options.overwrite,
        )
        .on_click(click(cx, |s, _, _| {
            s.prefs.options.overwrite = !s.prefs.options.overwrite
        }));
        let metadata_info = "Keep supported EXIF and ICC data. EXIF may include the location where a photo was taken.";
        let overwrite_info = "Replace files with matching output names. Leave this off to save a numbered copy each time.";
        content
            .child(folder)
            .child(t.divider())
            .child(recursive)
            .child(t.divider())
            .child(
                column()
                    .gap(px(5.))
                    .child(metadata)
                    .child(help(t, metadata_info)),
            )
            .child(t.divider())
            .child(
                column()
                    .gap(px(5.))
                    .child(overwrite)
                    .child(help(t, overwrite_info)),
            )
    }

    fn keys_settings(&self, content: Div, t: Theme, _cx: &Context<Self>) -> Div {
        let keys = [
            ("Open images", format!("{MOD}O")),
            ("Open folder", format!("{MOD}Shift+O")),
            ("Recent images", format!("{MOD}R")),
            ("Paste image", format!("{MOD}V")),
            ("Copy upscaled image", format!("{MOD}C")),
            ("Select output folder", format!("{MOD}S")),
            ("Start or stop", "Enter / Esc".into()),
            ("Previous or next image", "←  /  →".into()),
            ("Remove selected image", "Delete".into()),
            ("Toggle original", "Space".into()),
            ("Split, lens or side by side", "S  /  L  /  D".into()),
            ("Zoom in or out", "+  /  −".into()),
            ("Fit or actual size", "0  /  1".into()),
            ("Show or hide sidebar", format!("{MOD}B")),
            ("Open settings", format!("{MOD},")),
            ("Show shortcuts", "F1".into()),
            ("Toggle full screen", "F11".into()),
            ("Quit", format!("{MOD}Q")),
        ];
        content.gap(px(4.)).children(keys.map(|(text, key)| {
            row()
                .h(px(25.))
                .flex_none()
                .child(text)
                .child(spacer())
                .child(t.key(key))
        }))
    }

    fn activity_settings(&self, content: Div, t: Theme, cx: &Context<Self>) -> Div {
        if self.activity.is_empty() {
            content
                .items_center()
                .pt(px(134.))
                .child(t.glyph(Icon::ListChecks, 23.).text_color(t.secondary()))
                .child(t.small("No activity this session"))
        } else {
            content
                .gap(px(8.))
                .child(
                    row()
                        .gap(px(8.))
                        .child(
                            t.button("copy-log", false)
                                .child(t.glyph(Icon::Copy, 14.))
                                .child("Copy log")
                                .on_click(click(cx, |s, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        s.activity.join("\n"),
                                    ));
                                    s.sheet = None;
                                    s.toast("Activity copied", cx);
                                })),
                        )
                        .child(
                            t.button("clear-log", false)
                                .child("Clear")
                                .on_click(click(cx, |s, _, _| s.activity.clear())),
                        ),
                )
                .children(self.activity.iter().rev().map(|line| {
                    column()
                        .gap(px(7.))
                        .child(t.divider())
                        .child(help(t, line.clone()))
                }))
        }
    }

    fn preferences(&self, tab: Tab, t: Theme, cx: &Context<Self>) -> Div {
        let tabs = [
            (Tab::General, "General", Icon::Settings),
            (Tab::Processing, "Processing", Icon::Cpu),
            (Tab::Output, "Output", Icon::Folder),
            (Tab::Keys, "Shortcuts", Icon::Keyboard),
            (Tab::Activity, "Activity", Icon::ListChecks),
        ];
        let nav = column()
            .w(px(169.))
            .h_full()
            .flex_none()
            .bg(t.ink(0.04))
            .p(px(12.))
            .gap(px(4.))
            .child(
                row()
                    .pl(px(10.))
                    .h(px(40.))
                    .mb(px(3.))
                    .child(label("Settings", 16.).font_weight(FontWeight::SEMIBOLD)),
            )
            .children(tabs.map(|(choice, text, icon)| {
                t.menu_row(text, tab == choice)
                    .child(t.glyph(icon, 15.).text_color(if tab == choice {
                        t.accent
                    } else {
                        t.secondary()
                    }))
                    .child(text)
                    .on_click(click(cx, move |s, _, cx| {
                        if choice == Tab::Processing {
                            s.detect_adapters(cx);
                        }
                        s.sheet = Some(Sheet::Settings(choice))
                    }))
            }))
            .child(spacer())
            .child(
                t.small(format!("Upscayl  {}", env!("CARGO_PKG_VERSION")))
                    .pl(px(9.))
                    .text_size(px(11.)),
            );
        let content = column().gap(px(13.)).w_full();
        let page = match tab {
            Tab::General => self.general_settings(content, t, cx),
            Tab::Processing => self.processing_settings(content, t, cx),
            Tab::Output => self.output_settings(content, t, cx),
            Tab::Keys => self.keys_settings(content, t, cx),
            Tab::Activity => self.activity_settings(content, t, cx),
        };
        let blocked = self.busy() && matches!(tab, Tab::Processing | Tab::Output);
        let right = column()
            .flex_1()
            .min_w_0()
            .h_full()
            .pt(px(15.))
            .pl(px(22.))
            .pr(px(16.))
            .pb(px(15.))
            .gap(px(16.))
            .child(
                row()
                    .h(px(33.))
                    .flex_none()
                    .child(label(tabs[tab as usize].1, 15.).font_weight(FontWeight::SEMIBOLD))
                    .child(spacer())
                    .child(
                        t.icon_btn("close-settings", Icon::X, "Close  Esc")
                            .on_click(click(cx, |s, _, _| s.sheet = None)),
                    ),
            )
            .child(
                div()
                    .id(("tab-body", tab as usize))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pr(px(6.))
                    .child(page)
                    .when(blocked, |v| {
                        v.opacity(0.55).child(div().absolute().inset_0().occlude())
                    }),
            )
            .when(blocked, |v| {
                v.child(t.small("Available when processing finishes"))
            });
        t.plate()
            .w(px(672.))
            .h(px(442.))
            .flex_row()
            .child(nav)
            .child(right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_editor_selects_then_validates_user_input() {
        let mut editor = SizeInput::new(Scale::default(), true, Some((415, 373)));
        assert_eq!(editor.value, "1660");
        editor.edit("abc");
        editor.edit("21");
        editor.edit("6");
        editor.edit("0");
        assert_eq!(editor.scale().width, Some(2160));
        let mut scale = SizeInput::new(Scale::default(), false, None);
        scale.edit("17");
        assert!(scale.scale().validate().is_err());
        scale.step(false);
        assert_eq!(scale.scale().effective(), 16);
    }
}
