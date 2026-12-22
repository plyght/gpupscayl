use super::{
    menus::{Command, MenuAction},
    sheets::help,
    *,
};
use crate::prefs::Appearance;
use gpui::{
    Bounds, ClipboardItem, Div, FontWeight, TitlebarOptions, WeakEntity, WindowBounds,
    WindowDecorations, WindowHandle, WindowOptions, size,
};
use upscayl_core::Engine;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Tab {
    #[default]
    General,
    Processing,
    Output,
    Keys,
    Activity,
    Adapters,
}

impl Tab {
    const PAGES: [(Self, &'static str, Icon); 5] = [
        (Tab::General, "General", Icon::Settings),
        (Tab::Processing, "Processing", Icon::Cpu),
        (Tab::Output, "Output", Icon::Folder),
        (Tab::Keys, "Shortcuts", Icon::Keyboard),
        (Tab::Activity, "Activity", Icon::ListChecks),
    ];

    fn section(self) -> Self {
        if self == Self::Adapters {
            Self::Processing
        } else {
            self
        }
    }

    fn relative(self, previous: bool) -> Self {
        let count = Self::PAGES.len();
        let current = self.section() as usize;
        Self::PAGES[(current + if previous { count - 1 } else { 1 }) % count].0
    }
}

#[derive(Default)]
pub(super) struct Settings {
    window: Option<WindowHandle<SettingsWindow>>,
    tab: Tab,
    adapters: Option<Vec<upscayl_core::Adapter>>,
    feedback: Option<String>,
    version: u64,
}

struct SettingsWindow {
    editor: WeakEntity<Studio>,
    main: WindowHandle<Studio>,
    focus: FocusHandle,
    #[cfg(target_os = "macos")]
    appearance: Option<Appearance>,
}

impl SettingsWindow {
    fn new(
        editor: gpui::Entity<Studio>,
        main: WindowHandle<Studio>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        let id = window.window_handle().window_id();
        cx.on_release(move |s, cx| {
            let _ = s.editor.update(cx, |studio, _| {
                if studio.settings.window.is_some_and(|w| w.window_id() == id) {
                    studio.settings.window = None;
                    studio.settings.feedback = None;
                }
            });
        })
        .detach();
        Self {
            editor: editor.downgrade(),
            main,
            focus,
            #[cfg(target_os = "macos")]
            appearance: None,
        }
    }

    fn handle_menu(&mut self, action: &MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        use Command::*;
        match action.0 {
            Close => window.remove_window(),
            Hide => cx.hide(),
            HideOthers => cx.hide_other_apps(),
            ShowAll => cx.unhide_other_apps(),
            Minimize => window.minimize_window(),
            Fullscreen => window.toggle_fullscreen(),
            Settings | Keys => {
                let tab = if action.0 == Keys {
                    Tab::Keys
                } else {
                    Tab::General
                };
                let _ = self
                    .editor
                    .update(cx, |studio, cx| studio.select_tab(tab, cx));
            }
            _ => {
                let main = self.main;
                let action = *action;
                cx.defer(move |cx| {
                    let _ = main.update(cx, |studio, window, cx| {
                        window.activate_window();
                        studio.handle_menu(&action, window, cx);
                    });
                });
            }
        }
        cx.stop_propagation();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let primary = key.modifiers.platform || key.modifiers.control;
        let command = match (primary, key.key.as_str()) {
            (_, "tab") if key.modifiers.control => {
                let _ = self.editor.update(cx, |s, cx| {
                    s.select_tab(s.settings.tab.relative(key.modifiers.shift), cx)
                });
                cx.stop_propagation();
                return;
            }
            (_, "escape")
                if self
                    .editor
                    .read_with(cx, |s, _| s.settings.tab == Tab::Adapters)
                    .unwrap_or(false) =>
            {
                let _ = self
                    .editor
                    .update(cx, |s, cx| s.select_tab(Tab::Processing, cx));
                cx.stop_propagation();
                return;
            }
            (true, "w") | (_, "escape") => Command::Close,
            (true, "q") => Command::Quit,
            (true, ",") => Command::Settings,
            (_, "f1" | "?") | (true, "/") => Command::Keys,
            _ => return,
        };
        self.handle_menu(&MenuAction(command), window, cx);
    }

    #[cfg(target_os = "macos")]
    fn style_titlebar(&mut self, preference: Appearance, window: &Window) {
        use objc2_app_kit::{
            NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
        };
        if self.appearance == Some(preference) {
            return;
        }
        if let Ok(native) = native::native_window(window) {
            self.appearance = Some(preference);
            let value = match preference {
                Appearance::System => None,
                Appearance::Dark => {
                    NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua })
                }
                Appearance::Light => NSAppearance::appearanceNamed(unsafe { NSAppearanceNameAqua }),
            };
            native.setAppearance(value.as_deref());
        }
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(editor) = self.editor.upgrade() else {
            window.remove_window();
            return div().id("closed");
        };
        let appearance = editor.read(cx).prefs.appearance;
        #[cfg(target_os = "macos")]
        self.style_titlebar(appearance, window);
        let theme = Theme::new(appearance, window);
        let content = editor.update(cx, |studio, cx| studio.preferences(theme, cx));
        row()
            .id("settings")
            .size_full()
            .overflow_hidden()
            .font_family(if cfg!(target_os = "linux") {
                "Open Sans"
            } else {
                ".SystemUIFont"
            })
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .line_height(px(20.))
            .text_color(theme.ink)
            .bg(theme.panel)
            .track_focus(&self.focus)
            .key_context("Upscayl")
            .on_action(cx.listener(Self::handle_menu))
            .on_key_down(cx.listener(Self::key))
            .child(content)
    }
}

impl Studio {
    pub(super) fn show_settings(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let Some(main) = window.window_handle().downcast::<Studio>() else {
            return;
        };
        let display_id = window.display(cx).map(|display| display.id());
        self.select_tab(tab, cx);
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let Some(editor) = weak.upgrade() else {
                return;
            };
            let existing = editor.read(cx).settings.window;
            if let Some(handle) = existing
                && handle
                    .update(cx, |settings, window, cx| {
                        window.activate_window();
                        window.focus(&settings.focus, cx);
                        cx.notify();
                    })
                    .is_ok()
            {
                return;
            }
            let bounds = Bounds::centered(display_id, size(px(688.), px(442.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(664.), px(360.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Settings".into()),
                    ..Default::default()
                }),
                is_resizable: !cfg!(target_os = "macos"),
                display_id,
                window_decorations: Some(WindowDecorations::Server),
                app_id: Some("org.upscayl.GPUI".into()),
                ..Default::default()
            };
            let result = cx.open_window(options, |window, cx| {
                let settings = cx.new(|cx| SettingsWindow::new(editor.clone(), main, window, cx));
                window.activate_window();
                settings
            });
            editor.update(cx, |studio, cx| match result {
                Ok(handle) => studio.settings.window = Some(handle),
                Err(error) => studio.error(format!("Could not open Settings. {error:#}"), cx),
            });
        });
    }

    fn select_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.settings.tab = tab;
        self.settings.feedback = None;
        if tab == Tab::Processing {
            self.detect_adapters(cx);
        }
        cx.notify();
    }

    fn settings_message(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.settings.version += 1;
        let version = self.settings.version;
        self.settings.feedback = Some(message.into());
        let timeout = cx.background_executor().timer(Duration::from_secs(3));
        cx.spawn(async move |studio, cx| {
            timeout.await;
            let _ = studio.update(cx, |s, cx| {
                if s.settings.version == version {
                    s.settings.feedback = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn general_settings(&self, content: Div, t: Theme, cx: &Context<Self>) -> Div {
        let p = &self.prefs;
        let controls = Widgets::new(t, cx);
        let lens =
            t.track()
                .w(px(242.))
                .children(
                    [(150, "Small"), (216, "Medium"), (316, "Large")].map(|(n, name)| {
                        t.segment(name, p.lens_size == n)
                            .child(name)
                            .on_click(click(cx, move |s, _, _| s.prefs.lens_size = n))
                    }),
                );
        #[cfg(target_os = "macos")]
        let lens = row()
            .w(px(242.))
            .gap(px(12.))
            .child(controls.appkit().slider(
                "lens-size",
                "Lens size",
                96..=420,
                p.lens_size as i32,
                lens,
                |s, v| s.prefs.lens_size = v as u32,
            ))
            .child(t.small(format!("{} px", p.lens_size)).w(px(48.)));
        content
            .gap(px(24.))
            .child(
                row().child("Appearance").child(spacer()).child(
                    controls
                        .segments(
                            "appearance",
                            [
                                (Appearance::System, "System"),
                                (Appearance::Light, "Light"),
                                (Appearance::Dark, "Dark"),
                            ],
                            p.appearance,
                            |s, mode, _| s.prefs.appearance = mode,
                        )
                        .w(px(242.)),
                ),
            )
            .child(controls.toggle(
                "labels",
                "Show comparison labels",
                p.show_labels,
                |s, value| s.prefs.show_labels = value,
            ))
            .child(row().child("Lens size").child(spacer()).child(lens))
            .child(controls.toggle(
                "notifications",
                "Notify when finished in background",
                p.notifications,
                |s, value| s.prefs.notifications = value,
            ))
            .child(
                row().mt(px(10.)).child(
                    Widgets::new(t, cx)
                        .enabled(!self.busy())
                        .button("reset-prefs", "Restore defaults", 154.)
                        .press(|s, _, cx| {
                            if s.busy() {
                                return;
                            }
                            s.prefs = Preferences {
                                recent: std::mem::take(&mut s.prefs.recent),
                                custom_models: std::mem::take(&mut s.prefs.custom_models),
                                ..Preferences::default()
                            };
                            s.viewer.reset();
                            s.settings_message("Defaults restored", cx);
                        }),
                ),
            )
    }

    fn detect_adapters(&mut self, cx: &mut Context<Self>) {
        if !Engine::HAS_GPU {
            return;
        }
        self.settings.adapters = None;
        let job = cx
            .background_executor()
            .spawn(async { upscayl_core::adapters() });
        cx.spawn(async move |this, cx| {
            let adapters = job.await;
            let _ = this.update(cx, |s, cx| {
                s.settings.adapters = Some(adapters);
                cx.notify();
            });
        })
        .detach();
    }

    fn adapter_list(&self, t: Theme, cx: &Context<Self>) -> Div {
        let selected = self.prefs.options.adapter.as_deref();
        let any = t
            .menu_row("gpu-default", selected.is_none())
            .h(px(38.))
            .child("System choice")
            .child(spacer())
            .when(selected.is_none(), |v| v.child(t.glyph(Icon::Check, 15.)))
            .on_click(click(cx, |s, _, _| {
                s.prefs.options.adapter = None;
                s.settings.tab = Tab::Processing;
            }));
        let mut list = column().w_full().gap(px(2.)).child(any);
        match &self.settings.adapters {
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
                            s.settings.tab = Tab::Processing;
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
        list
    }

    fn adapter_field(&self, t: Theme, cx: &Context<Self>) -> Div {
        let value = match (&self.prefs.options.adapter, &self.settings.adapters) {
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
                .on_click(click(cx, |s, _, _| s.settings.tab = Tab::Adapters)),
        )
    }

    fn processing_settings(&self, content: Div, t: Theme, cx: &Context<Self>) -> Div {
        let p = &self.prefs;
        let engines = [Engine::Auto, Engine::CoreMl, Engine::Gpu, Engine::Cpu]
            .into_iter()
            .filter(|e| e.supported());
        let detail = if Engine::HAS_COREML {
            "Automatic tries Core ML first, then the CPU."
        } else if Engine::HAS_GPU {
            "Automatic tries the GPU first, then the CPU."
        } else {
            "Automatic uses the CPU on this device."
        };
        let controls = Widgets::new(t, cx).enabled(!self.busy());
        let engine = controls
            .segments(
                "engine",
                engines.map(|e| (e, e.label())),
                p.options.engine,
                |s, engine, _| {
                    s.prefs.options.engine = engine;
                    if engine != Engine::Gpu {
                        s.prefs.options.adapter = None;
                    }
                },
            )
            .w(px(257.));
        let tiles = controls
            .segments(
                "tile",
                [(0, "Auto"), (64, "64"), (128, "128"), (256, "256")],
                p.options.tile_size,
                |s, value, _| s.prefs.options.tile_size = value,
            )
            .w(px(257.));
        let tta = controls.toggle(
            "tta",
            "Test-time augmentation",
            p.options.tta,
            |s, value| s.prefs.options.tta = value,
        );
        let directory = controls
            .button("open-cache", "Open folder", 136.)
            .icon(Icon::FolderOpen)
            .press(|s, _, cx| match std::fs::create_dir_all(&s.paths.models) {
                Ok(()) => cx.open_with_system(&s.paths.models),
                Err(e) => s.settings_message(e.to_string(), cx),
            });
        let tile_info = "Smaller tiles use less memory.";
        let tta_info = "Averages eight views to reduce artifacts. Takes about 8× longer.";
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
            .child(
                column()
                    .gap(px(7.))
                    .child(row().child("Tile size").child(spacer()).child(tiles))
                    .child(help(t, tile_info)),
            )
            .child(column().gap(px(5.)).child(tta).child(help(t, tta_info)))
            .child(row().child("Model folder").child(spacer()).child(directory))
    }

    fn output_settings(&self, content: Div, t: Theme, cx: &Context<Self>) -> Div {
        let p = &self.prefs;
        let controls = Widgets::new(t, cx).enabled(!self.busy());
        let folder = controls.toggle(
            "remember-output",
            "Remember output folder",
            p.remember_output,
            |s, value| s.prefs.remember_output = value,
        );
        let recursive = controls.toggle(
            "recursive",
            "Include subfolders in batches",
            p.recursive,
            |s, value| s.prefs.recursive = value,
        );
        let metadata = controls.toggle(
            "metadata",
            "Copy image metadata",
            p.options.copy_metadata,
            |s, value| s.prefs.options.copy_metadata = value,
        );
        let overwrite = controls.toggle(
            "overwrite",
            "Replace previous exports",
            p.options.overwrite,
            |s, value| s.prefs.options.overwrite = value,
        );
        let metadata_info = "Includes EXIF and ICC data. EXIF can reveal the photo’s location.";
        let overwrite_info = "Leave off to save a numbered copy when a filename matches.";
        content
            .gap(px(23.))
            .child(folder)
            .child(recursive)
            .child(
                column()
                    .gap(px(5.))
                    .child(metadata)
                    .child(help(t, metadata_info)),
            )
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
            ("Next settings page", "Ctrl+Tab".into()),
            ("Show shortcuts", "F1".into()),
            ("Toggle full screen", "F11".into()),
            ("Close window", format!("{MOD}W")),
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
                            Widgets::new(t, cx)
                                .button("copy-log", "Copy log", 121.)
                                .icon(Icon::Copy)
                                .press(|s, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        s.activity.join("\n"),
                                    ));
                                    s.settings_message("Activity copied", cx);
                                }),
                        )
                        .child(
                            Widgets::new(t, cx)
                                .button("clear-log", "Clear", 82.)
                                .press(|s, _, _| s.activity.clear()),
                        ),
                )
                .children(
                    self.activity
                        .iter()
                        .rev()
                        .map(|line| column().gap(px(7.)).child(help(t, line.clone()))),
                )
        }
    }

    fn preferences(&self, t: Theme, cx: &Context<Self>) -> Div {
        let tab = self.settings.tab;
        let tabs = Tab::PAGES;
        let selected = tab.section();
        let nav = column()
            .w(px(170.))
            .h_full()
            .flex_none()
            .bg(t.paper)
            .px(px(12.))
            .py(px(18.))
            .gap(px(4.))
            .children(tabs.map(|(choice, text, icon)| {
                t.menu_row(text, selected == choice)
                    .h(px(35.))
                    .child(t.glyph(icon, 16.).text_color(if selected == choice {
                        t.accent
                    } else {
                        t.secondary()
                    }))
                    .child(text)
                    .on_click(click(cx, move |s, _, cx| s.select_tab(choice, cx)))
            }));
        let content = column().gap(px(18.)).w_full();
        let page = match tab {
            Tab::General => self.general_settings(content, t, cx),
            Tab::Processing => self.processing_settings(content, t, cx),
            Tab::Output => self.output_settings(content, t, cx),
            Tab::Keys => self.keys_settings(content, t, cx),
            Tab::Activity => self.activity_settings(content, t, cx),
            Tab::Adapters => self.adapter_list(t, cx),
        };
        let blocked = self.busy() && matches!(tab, Tab::Processing | Tab::Output | Tab::Adapters);
        let title = if tab == Tab::Adapters {
            "GPU adapter"
        } else {
            tabs[selected as usize].1
        };
        let heading = row()
            .h(px(35.))
            .flex_none()
            .gap(px(9.))
            .when(tab == Tab::Adapters, |view| {
                view.child(
                    t.menu_row("back", false)
                        .w(px(47.))
                        .px(px(6.))
                        .text_color(t.accent)
                        .child("Back")
                        .on_click(click(cx, |s, _, cx| s.select_tab(Tab::Processing, cx))),
                )
            })
            .child(label(title, 17.).font_weight(FontWeight::SEMIBOLD))
            .child(spacer())
            .when_some(self.settings.feedback.clone(), |v, text| {
                v.child(t.small(text))
            });
        let right = column()
            .flex_1()
            .min_w_0()
            .h_full()
            .py(px(18.))
            .pl(px(26.))
            .pr(px(20.))
            .gap(px(18.))
            .child(heading)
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
        row().size_full().child(nav).child(right)
    }
}

#[cfg(test)]
mod tests {
    use super::Tab;

    #[test]
    fn cycling_settings_follows_the_sidebar_in_either_direction() {
        for (i, (tab, _, _)) in Tab::PAGES.into_iter().enumerate() {
            assert_eq!(tab as usize, i);
            assert_eq!(tab.relative(false).relative(true), tab);
            assert_eq!(tab.relative(true).relative(false), tab);
        }
        assert_eq!(Tab::Activity.relative(false), Tab::General);
        assert_eq!(Tab::Adapters.relative(false), Tab::Output);
        assert_eq!(Tab::Adapters.relative(true), Tab::General);
    }
}
