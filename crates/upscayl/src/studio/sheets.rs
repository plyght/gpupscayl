use super::{browser::overlay, controls::model_icon, *};
use gpui::{ClipboardItem, Div, FontWeight, Stateful};
use upscayl_core::Scale;
use upscayl_models::{MODELS, Model};

pub(super) const ZOOM_LEVELS: [u16; 8] = [0, 25, 50, 100, 150, 200, 400, 800];

pub(super) enum Sheet {
    Error(String),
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
                Widgets::new(t, cx).tool("close-sheet", Icon::X, "Close  Esc", |s, _, _| {
                    s.sheet = None
                }),
            ),
    )
}

pub(super) fn help(t: Theme, text: impl Into<gpui::SharedString>) -> Div {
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

    pub(super) fn zoom_to(&mut self, zoom: Option<f32>) {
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
                        Widgets::new(t, cx)
                            .button("copy-error", "Copy details", 136.)
                            .icon(Icon::Copy)
                            .press(move |s, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                s.sheet = None;
                                s.toast("Details copied", cx);
                            }),
                    )
                    .child(spacer())
                    .child(
                        Widgets::new(t, cx)
                            .button("dismiss", "OK", 74.)
                            .primary()
                            .press(|s, _, _| s.sheet = None),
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
                Widgets::new(t, cx)
                    .button("stay", "Keep working", 132.)
                    .press(|s, _, _| s.sheet = None),
            )
            .child(
                Widgets::new(t, cx)
                    .button("quit", "Stop and quit", 132.)
                    .press(|s, _, cx| {
                        s.sheet = None;
                        if s.running.is_some() {
                            s.quitting = true;
                            s.cancel(cx);
                        } else {
                            cx.quit();
                        }
                    }),
            );
        dialog(t, heading, 405., cx)
            .child(help(t, text).px(px(4.)))
            .child(buttons)
    }

    fn zoom_dialog(&self, t: Theme, cx: &Context<Self>) -> Div {
        dialog(t, "Zoom", 258., cx).child(column().gap(px(2.)).children(ZOOM_LEVELS.map(
            |percent| {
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
            },
        )))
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
                Widgets::new(t, cx)
                    .toggle(
                        "remember",
                        "Remember output folder",
                        self.prefs.remember_output,
                        |s, value| s.prefs.remember_output = value,
                    )
                    .px(px(6.)),
            )
    }

    fn resize_dialog(&self, input: &SizeInput, t: Theme, cx: &Context<Self>) -> Div {
        let preview = self.size_preview(input);
        let ok = preview.is_ok();
        let step = |increase| {
            Widgets::new(t, cx).tool(
                if increase { "step-up" } else { "step-down" },
                if increase { Icon::Plus } else { Icon::Minus },
                if increase { "Increase" } else { "Decrease" },
                move |s, _, _| {
                    if let Some(Sheet::Resize(v)) = &mut s.sheet {
                        v.step(increase);
                    }
                },
            )
        };
        dialog(t, "Custom size", 370., cx)
            .child(Widgets::new(t, cx).segments(
                "size-unit",
                [(true, "Width"), (false, "Scale")],
                input.pixels,
                |s, pixels, _| s.size_input(pixels),
            ))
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
                        Widgets::new(t, cx)
                            .button("cancel-size", "Cancel", 91.)
                            .press(|s, _, _| s.sheet = None),
                    )
                    .child(
                        Widgets::new(t, cx)
                            .enabled(ok)
                            .button("apply", "Apply", 87.)
                            .primary()
                            .press(|s, _, _| s.apply_size()),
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
                                .text_size(px(12.)),
                        )
                    })
                    .when(self.scanned && info.is_some(), |v| {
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
                                        cx.reveal_path(&model.local_path(&s.paths.models, small));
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
                    Widgets::new(t, cx)
                        .button("cancel-install", "Stop", 80.)
                        .press(|s, _, cx| s.cancel(cx)),
                )
        } else {
            row()
                .gap(px(7.))
                .child(
                    Widgets::new(t, cx)
                        .button("import-model", "Import PULSE…", 153.)
                        .icon(Icon::Import)
                        .press(|s, _, cx| s.pick(Pick::Models, cx)),
                )
                .child(
                    Widgets::new(t, cx)
                        .button("import-folder", "Add folder…", 141.)
                        .icon(Icon::FolderPlus)
                        .press(|s, _, cx| s.pick(Pick::ModelDir, cx)),
                )
                .child(spacer())
                .when(self.scanned && !missing.is_empty(), |r| {
                    r.child(
                        Widgets::new(t, cx)
                            .button("install-all", "Install all", 123.)
                            .icon(Icon::Download)
                            .press(move |s, _, cx| s.install(missing.clone(), cx)),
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
                Widgets::new(t, cx)
                    .button("clear-recents", "Clear recent images", 174.)
                    .press(|s, _, _| {
                        s.prefs.recent.clear();
                        s.sheet = None;
                    }),
            ),
        )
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
