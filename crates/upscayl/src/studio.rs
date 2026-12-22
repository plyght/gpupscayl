mod browser;
mod controls;
mod detail;
mod files;
mod jobs;
pub(crate) mod menus;
#[cfg(target_os = "macos")]
pub(crate) mod native;
mod panels;
pub(crate) mod performance;
mod preferences;
mod settings;
mod sheets;
mod viewer;
mod widgets;

use crate::{
    prefs::{Compare, Paths, Preferences},
    theme::*,
};
use browser::{Browser, Pick};
pub(crate) use files::startup::Launch;
use gpui::{
    App, ClickEvent, Context, ExternalPaths, FocusHandle, Focusable, KeyDownEvent, MouseButton,
    RenderImage, Window, div, prelude::*, px,
};
use jobs::Running;
use settings::{Settings, Tab};
use sheets::Sheet;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use upscayl_core::{Dimensions, Export};
use viewer::{View, Viewer};
use widgets::Widgets;

type Picture = Arc<RenderImage>;

pub(crate) fn prepare(with_sample: bool, profiling: bool) {
    if with_sample || cfg!(target_os = "macos") {
        let _ = std::thread::Builder::new()
            .name("Prepare window".into())
            .spawn(move || {
                #[cfg(target_os = "macos")]
                native::prepare_metal(profiling);
                #[cfg(not(target_os = "macos"))]
                let _ = profiling;
                if with_sample {
                    viewer::welcome_image();
                }
            });
    }
}

fn retire(photo: Picture, cx: &mut Context<Studio>) {
    cx.defer(move |cx| cx.drop_image(photo, None));
}

struct Entry {
    path: PathBuf,
    paste: Option<tempfile::TempPath>,
    size: Option<Dimensions>,
    bytes: u64,
    thumbnail: Option<Picture>,
    exported: Option<Export>,
    failure: Option<String>,
}

impl Entry {
    fn is_import(&self, paths: &Paths) -> bool {
        self.paste.is_some() || self.path.starts_with(&paths.inbox)
    }

    fn new(path: PathBuf) -> Self {
        Self {
            path,
            paste: None,
            size: None,
            bytes: 0,
            thumbnail: None,
            exported: None,
            failure: None,
        }
    }
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn dimensions((w, h): Dimensions) -> String {
    format!("{w} × {h}")
}

fn bytes(n: u64) -> String {
    match n {
        0..=999 => format!("{n} B"),
        1000..=999_999 => format!("{} KB", n.div_ceil(1000)),
        _ => format!("{:.1} MB", n as f64 / 1_000_000.),
    }
}

const MOD: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};

pub struct Studio {
    focus: FocusHandle,
    panels: panels::Panels,
    meter: Option<performance::Meter>,
    paths: Paths,
    installed: std::collections::HashSet<PathBuf>,
    scan_id: u64,
    scanned: bool,
    prefs: Preferences,
    saves: preferences::Saves,
    batch: bool,
    entries: Vec<Entry>,
    import_count: usize,
    previews: files::Previews,
    selected: usize,
    loading: bool,
    revisions: u64,
    viewer: Viewer,
    sheet: Option<Sheet>,
    picker: Option<Browser>,
    running: Option<Running>,
    settings: Settings,
    toast: Option<String>,
    toast_id: usize,
    activity: Vec<String>,
    active: bool,
    quitting: bool,
    last_dir: Option<PathBuf>,
    pending: Vec<PathBuf>,
}

impl Studio {
    pub fn new(
        paths: Paths,
        launch: Launch,
        requests: async_channel::Receiver<Vec<PathBuf>>,
        meter: Option<performance::Meter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = Preferences::load(&paths.settings);
        let error = settings
            .as_ref()
            .err()
            .map(|e| format!("Could not load preferences. {e:#}"));
        let prefs = settings.unwrap_or_default();
        let mut this = Self {
            focus: cx.focus_handle(),
            panels: panels::Panels::new(cx),
            saves: preferences::Saves::new(paths.settings.clone(), prefs.clone()),
            meter,
            paths,
            installed: Default::default(),
            scan_id: 0,
            scanned: false,
            prefs,
            batch: false,
            entries: vec![],
            import_count: 0,
            previews: files::Previews::default(),
            selected: 0,
            loading: false,
            revisions: 0,
            viewer: Viewer::default(),
            sheet: error.map(Sheet::Error),
            picker: None,
            running: None,
            settings: Settings::default(),
            toast: None,
            toast_id: 0,
            activity: vec![],
            active: true,
            quitting: false,
            last_dir: None,
            pending: Vec::new(),
        };
        cx.observe_self(|s, cx| {
            s.panels.refresh(cx);
            if !s.pending.is_empty()
                && !s.busy()
                && s.sheet.is_none()
                && s.picker.is_none()
                && !s.quitting
            {
                let files = std::mem::take(&mut s.pending);
                s.import(files, s.batch || !s.entries.is_empty(), cx);
            }
        })
        .detach();
        cx.on_app_quit(|s, _| {
            s.saves.flush();
            std::future::ready(())
        })
        .detach();
        cx.spawn(async move |entity, cx| {
            while let Ok(files) = requests.recv().await {
                if entity
                    .update(cx, |s, cx| {
                        s.pending.extend(files);
                        cx.activate(true);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_activation(window, |s, window, cx| {
            let active = window.is_window_active();
            if active && !s.active {
                s.refresh_models(cx);
            }
            s.active = active;
        })
        .detach();
        this.refresh_models(cx);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |s, cx| {
                if s.running.is_none() {
                    return true;
                }
                s.sheet = Some(Sheet::Quit);
                cx.notify();
                false
            })
            .unwrap_or(true)
        });
        launch.open(&mut this, cx);
        this
    }

    fn current(&self) -> Option<&Entry> {
        self.entries.get(self.selected)
    }

    fn export(&self) -> Option<&Export> {
        self.current()?.exported.as_ref()
    }

    fn has_imports(&self) -> bool {
        self.import_count != 0
    }

    fn output(&self) -> Option<PathBuf> {
        self.prefs.output.clone().or_else(|| {
            self.has_imports()
                .then(|| self.paths.pictures.join("Upscayl"))
        })
    }

    fn busy(&self) -> bool {
        self.running.is_some() || self.loading
    }

    fn log(&mut self, line: String) {
        if self.activity.len() >= 160 {
            self.activity.remove(0);
        }
        self.activity.push(line);
    }

    fn error(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let message = message.into();
        self.log(message.clone());
        self.sheet = Some(Sheet::Error(message));
        cx.notify();
    }

    fn toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.toast = Some(message.into());
        self.toast_id += 1;
        let id = self.toast_id;
        let timer = cx.background_executor().timer(Duration::from_millis(3300));
        cx.spawn(async move |s, cx| {
            timer.await;
            let _ = s.update(cx, |s, cx| {
                if s.toast_id == id {
                    s.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.meter.is_none() {
            self.saves.queue(&self.prefs, cx);
        }
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running.is_some() {
            self.sheet = Some(Sheet::Quit);
            cx.notify();
        } else {
            window.remove_window();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let primary = key.modifiers.platform || key.modifiers.control;
        let shift = key.modifiers.shift;
        let k = key.key.as_str();
        if primary && matches!(k, "q" | "w") {
            self.close(window, cx);
        } else if self.picker.is_some() {
            self.picker_key(event, cx);
        } else if self.sheet.is_some() {
            self.sheet_key(event, window, cx);
        } else {
            match (primary, shift, k) {
                (true, true, "o") => self.pick(Pick::Folder, cx),
                (true, _, "o") => self.pick(Pick::Images, cx),
                (true, _, "v") => self.paste(cx),
                (true, _, "c") => self.copy_result(cx),
                (true, _, "s") => self.pick(Pick::Output, cx),
                (true, _, "b") => self.prefs.show_sidebar = !self.prefs.show_sidebar,
                (true, _, ",") => self.show_settings(Tab::General, window, cx),
                (true, _, "r") => self.sheet = Some(Sheet::Recent),
                (_, _, "f11") => window.toggle_fullscreen(),
                (_, _, "?" | "f1") | (_, true, "/") | (true, _, "/") => {
                    self.show_settings(Tab::Keys, window, cx)
                }
                (_, _, "enter" | "return") if !self.busy() => self.start(cx),
                (_, _, "escape") if self.running.is_some() => self.cancel(cx),
                (_, _, "escape") => {
                    self.viewer.reset();
                    self.toast = None;
                }
                (_, _, "left") => self.navigate(-1, cx),
                (_, _, "right") => self.navigate(1, cx),
                (_, _, "delete" | "backspace") => self.remove(cx),
                (_, _, "+" | "=" | "add") => self.viewer.zoom_by(1.25),
                (_, _, "-" | "subtract") => self.viewer.zoom_by(0.8),
                (_, _, "0") => self.viewer.reset(),
                (_, _, "1") => self.viewer.actual(),
                (false, _, "space") if self.export().is_some() => self.viewer.swap(),
                (false, _, "s") if self.export().is_some() => self.set_compare(Compare::Split),
                (false, _, "l") if self.export().is_some() => self.set_compare(Compare::Lens),
                (false, _, "d") if self.export().is_some() => self.set_compare(Compare::SideBySide),
                _ => return,
            }
        }
        self.changed(cx);
        cx.stop_propagation();
    }

    fn set_compare(&mut self, mode: Compare) {
        self.prefs.compare = mode;
        self.viewer.view = View::Compare;
        self.viewer.reset();
    }

    fn drop_files(&mut self, paths: &ExternalPaths, _: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_none() && self.sheet.is_none() {
            self.import(paths.paths().to_vec(), self.batch, cx);
        }
    }
}

fn click(
    cx: &Context<Studio>,
    f: impl Fn(&mut Studio, &mut Window, &mut Context<Studio>) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |s, _, window, cx| {
        cx.stop_propagation();
        f(s, window, cx);
        s.changed(cx);
    })
}

impl Focusable for Studio {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Studio {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let marker = self
            .meter
            .as_ref()
            .map(|m| m.marker(self.viewer.original.is_some()));
        self.panels.track_viewport(cx);
        let t = Theme::new(self.prefs.appearance, window);
        let layout = self.layout(window);
        self.prepare_detail(layout, window.scale_factor(), cx);
        let panel = self.prefs.show_sidebar;
        let has_overlay = self.picker.is_some() || self.sheet.is_some();
        let mut shell = row()
            .id("studio")
            .size_full()
            .relative()
            .items_start()
            .overflow_hidden()
            .font_family(if cfg!(target_os = "linux") {
                "Open Sans"
            } else {
                ".SystemUIFont"
            })
            .text_size(px(13.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .line_height(px(19.))
            .text_color(t.ink)
            .bg(t.paper)
            .track_focus(&self.focus)
            .key_context("Upscayl")
            .on_action(cx.listener(Self::handle_menu))
            .on_key_down(cx.listener(Self::key))
            .on_drop(cx.listener(Self::drop_files))
            .when(!self.busy() && !has_overlay, |v| {
                v.drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(t.accent.opacity(0.16)))
            })
            .on_mouse_move(cx.listener(Self::move_pointer))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    s.finish_drag(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|s, _, _, cx| {
                    s.finish_drag(cx);
                }),
            )
            .when(panel, |v| v.child(self.panels.sidebar(layout.sidebar)))
            .child(
                column()
                    .h_full()
                    .flex_1()
                    .min_w_0()
                    .child(self.panels.toolbar())
                    .child(self.workspace(layout, t, cx)),
            );
        if let Some(message) = &self.toast
            && !has_overlay
        {
            shell = shell.child(
                div()
                    .absolute()
                    .bottom(px(62.))
                    .left(px(layout.sidebar))
                    .right(px(EDGE))
                    .flex()
                    .justify_center()
                    .child(
                        row()
                            .px(px(14.))
                            .py(px(8.))
                            .gap(px(8.))
                            .rounded_full()
                            .bg(t.panel)
                            .shadow_lg()
                            .border_1()
                            .border_color(t.ink(0.13))
                            .max_w(px(540.))
                            .child(label(message.clone(), 13.)),
                    ),
            );
        }
        if let Some(sheet) = &self.sheet {
            shell = shell.child(self.sheet_view(sheet, t, window, cx));
        }
        if let Some(picker) = &self.picker {
            shell = shell.child(self.picker_view(picker, t, window, cx));
        }
        self.with_resize_edges(shell, window).children(marker)
    }
}
