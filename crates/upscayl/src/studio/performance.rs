#[cfg(target_os = "macos")]
mod mac;
mod motion;

use super::*;
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{AsyncWindowContext, Entity, canvas};
use serde_json::{Value, json};
use std::{
    cell::{Cell, RefCell},
    fs,
    rc::Rc,
    time::Instant,
};

#[derive(clap::Args)]
pub(crate) struct Profile {
    #[arg(long, default_value_t=180, value_parser=clap::value_parser!(u32).range(12..=10000), help="Frames to sample for each interaction")]
    frames: u32,
    #[arg(
        long,
        conflicts_with = "frames",
        help = "Exit after the first frame without loading a model"
    )]
    startup_only: bool,
    #[arg(
        long,
        value_name = "FILE",
        requires = "startup_only",
        help = "Open an image at launch and time its first preview scene"
    )]
    input: Option<PathBuf>,
    #[arg(long, value_name = "FILE", help = "Write the measurements as JSON")]
    report: Option<PathBuf>,
    #[arg(
        long,
        conflicts_with = "startup_only",
        help = "Require a 120 Hz display and sustained 120 Hz frame callbacks for all four gestures"
    )]
    check_120hz: bool,
    #[arg(
        long,
        help = "Request a 1320 by 848 point window, subject to display limits"
    )]
    wide: bool,
    #[cfg(target_os = "macos")]
    #[arg(
        long,
        value_name = "FOLDER",
        conflicts_with = "startup_only",
        help = "Save screenshots of this app window"
    )]
    screenshots: Option<PathBuf>,
}

impl Profile {
    pub fn run(self, mut paths: Paths, launched: Instant) -> Result<()> {
        let dir = tempfile::tempdir()?;
        let inputs = self.input.iter().cloned().collect();
        paths.settings = dir.path().join("settings.json");
        paths.pictures = dir.path().to_owned();
        paths.inbox = dir.path().join("imports");
        let session = Session {
            options: self,
            meter: Meter(Rc::new(Recording {
                launched,
                first: Cell::new(None),
                photo: Cell::new(None),
                startup: RefCell::default(),
                recording: Cell::new(false),
                paint: RefCell::new(vec![]),
                toolbar_renders: Cell::new(0),
            })),
            status: Status::default(),
            dir,
        };
        crate::open(paths, inputs, Some(session))
    }
}

#[derive(Default, Clone)]
pub(crate) struct Status(Rc<RefCell<Option<Result<()>>>>);

impl Status {
    pub fn finish(self) -> Result<()> {
        self.0
            .take()
            .context("The window closed before the profile finished")?
    }
}

struct Recording {
    launched: Instant,
    startup: RefCell<serde_json::Map<String, Value>>,
    first: Cell<Option<Duration>>,
    photo: Cell<Option<Duration>>,
    recording: Cell<bool>,
    paint: RefCell<Vec<Duration>>,
    toolbar_renders: Cell<usize>,
}

#[derive(Clone)]
pub(crate) struct Meter(Rc<Recording>);

impl Meter {
    pub(super) fn toolbar_rendered(&self) {
        if self.0.recording.get() {
            self.0.toolbar_renders.set(self.0.toolbar_renders.get() + 1);
        }
    }

    pub fn mark(&self, name: &str) {
        self.0
            .startup
            .borrow_mut()
            .insert(name.to_string(), json!(ms(self.0.launched.elapsed())));
    }

    pub fn marker(&self, has_preview: bool) -> impl IntoElement + use<> {
        let start = Instant::now();
        let data = self.0.clone();
        canvas(
            |_, _, _| (),
            move |_, _, _, _| {
                if data.first.get().is_none() || has_preview && data.photo.get().is_none() {
                    let elapsed = data.launched.elapsed();
                    if data.first.get().is_none() {
                        data.first.set(Some(elapsed));
                    }
                    if has_preview {
                        data.photo.set(Some(elapsed));
                    }
                }
                if data.recording.get() {
                    data.paint.borrow_mut().push(start.elapsed());
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size(px(1.))
    }
}

pub(crate) struct Session {
    options: Profile,
    meter: Meter,
    status: Status,
    dir: tempfile::TempDir,
}

impl Session {
    pub fn wide(&self) -> bool {
        self.options.wide
    }

    pub fn timer(&self) -> Meter {
        self.meter.clone()
    }

    pub fn status(&self) -> Status {
        self.status.clone()
    }

    pub fn start(self, studio: &Entity<Studio>, window: &mut Window, cx: &mut App) {
        let editor = studio.clone();
        let clock = self.timer();
        window.on_next_frame(move |_, _| clock.mark("first_display_signal_ms"));
        window
            .spawn(cx, async move |cx| {
                let output = self.measure(&editor, cx).await;
                if let Err(error) = &output {
                    eprintln!("UI profile failed. {error:#}");
                }
                self.status.0.replace(Some(output));
                drop(self.dir);
                let _ = cx.update(|_, app| app.quit());
            })
            .detach();
    }

    async fn measure(&self, editor: &Entity<Studio>, cx: &mut AsyncWindowContext) -> Result<()> {
        let meter = &self.meter.0;
        let (first, callback) = loop {
            let event = next_frame(cx).await?;
            if let Some(first) = meter.first.get() {
                break (first, event);
            }
        };
        let resumed = meter.launched.elapsed();
        let first_callback = callback.saturating_duration_since(meter.launched);
        let mut timings = meter.startup.take();
        if self.options.wide && !self.options.startup_only {
            cx.update(|w, _| {
                let requested = gpui::size(px(1320.), px(848.));
                if w.viewport_size() != requested {
                    w.resize(requested);
                }
            })?;
            for _ in 0..3 {
                next_frame(cx).await?;
            }
        }
        timings.insert("first_scene_ms".into(), json!(ms(first)));
        timings.insert("next_frame_callback_ms".into(), json!(ms(first_callback)));
        timings.insert("frame_resumed_ms".into(), json!(ms(resumed)));
        if self.options.input.is_some() {
            wait_for(editor, cx, "launch image", |_| meter.photo.get().is_some()).await?;
            let photo = meter.photo.get().context("Missing launch image")?;
            timings.insert("photo_scene_ms".into(), json!(ms(photo)));
            timings.insert("photo_in_first_scene".into(), json!(photo == first));
        }
        let (hz, width, height, density) = cx.update(|w, app| {
            let bounds = w.viewport_size();
            let hz = w.refresh_interval(app).map(|d| 1. / d.as_secs_f64());
            (
                hz,
                f32::from(bounds.width),
                f32::from(bounds.height),
                w.scale_factor(),
            )
        })?;
        eprintln!(
            "First scene built in {:.2} ms, next display callback at {:.2} ms, reported refresh {hz:?} Hz",
            ms(first),
            ms(first_callback)
        );
        let mut report = json!({
            "platform": std::env::consts::OS, "arch": std::env::consts::ARCH,
            "viewport": [width, height], "scale_factor": density, "reported_refresh_hz": hz,
            "startup": timings,
        });
        if self.options.startup_only {
            return self.report(&report);
        }
        wait_for(editor, cx, "model verification", |s| s.scanned).await?;
        ensure!(
            editor.read_with(cx, |s, _| s.installed(&s.prefs.options.model, false)),
            "Install the default model with upscayl models --download clean before profiling"
        );
        #[cfg(target_os = "macos")]
        self.capture(cx, "01-Welcome").await?;
        #[cfg(target_os = "macos")]
        {
            for on in [true, false] {
                interact(cx, "double", mac::Interaction::Toggle(on)).await?;
                ensure!(
                    editor.read_with(cx, |s, _| s.prefs.options.scale.double == on),
                    "NSSwitch did not update Double Upscayl"
                );
            }
        }
        editor.update(cx, |s, _| s.prefs.notifications = false);
        let start = Instant::now();
        #[cfg(target_os = "macos")]
        mac::interact(cx, "try", mac::Interaction::Press)?;
        #[cfg(not(target_os = "macos"))]
        editor.update(cx, |s, cx| s.use_sample(cx));
        wait_for(editor, cx, "sample preview", |s| {
            !s.busy() && s.viewer.original.is_some()
        })
        .await?;
        next_frame(cx).await?;
        let sample = start.elapsed();
        #[cfg(target_os = "macos")]
        {
            for (index, title, expected) in [(3, "Fit", Some(1.)), (0, "100%", None)] {
                interact(cx, "zoom", mac::Interaction::Zoom(index, title)).await?;
                ensure!(
                    editor.read_with(cx, |s, _| s.viewer.zoom == expected),
                    "NSPopUpButton did not set the image zoom"
                );
            }
            interact(cx, "format", mac::Interaction::Select(1)).await?;
            interact(cx, "quality", mac::Interaction::Slide(94)).await?;
            ensure!(
                editor.read_with(cx, |s, _| s.prefs.options.format
                    == upscayl_core::files::Format::Jpeg
                    && s.prefs.options.quality == 94),
                "AppKit did not update JPEG export settings"
            );
        }
        let start = Instant::now();
        #[cfg(target_os = "macos")]
        mac::interact(cx, "upscale", mac::Interaction::Press)?;
        #[cfg(not(target_os = "macos"))]
        editor.update(cx, |s, cx| {
            s.prefs.options.format = upscayl_core::files::Format::Jpeg;
            s.prefs.options.quality = 94;
            s.start(cx);
        });
        wait_for(editor, cx, "upscaled image", |s| {
            !s.busy() && s.viewer.result.is_some() && s.export().is_some()
        })
        .await?;
        next_frame(cx).await?;
        let upscale = start.elapsed();
        let (engine, dimensions) = editor
            .update(cx, |s, cx| {
                s.toast = None;
                s.set_compare(Compare::Split);
                s.viewer.split = 0.46;
                cx.notify();
                s.export().map(|e| (e.engine.label(), e.dimensions))
            })
            .context("Missing sample export")?;
        eprintln!(
            "Photo preview {:.2} ms, {engine} export and preview {:.2} ms",
            ms(sample),
            ms(upscale)
        );
        #[cfg(target_os = "macos")]
        self.capture(cx, "02-Comparison").await?;
        let mut interactions = serde_json::Map::new();
        for gesture in motion::Gesture::ALL {
            let label = gesture.name();
            let values = gesture.run(editor, cx, self.options.frames, meter).await?;
            eprintln!("{label} {values}");
            interactions.insert(label.into(), values);
        }
        report["preview_ms"] = json!(ms(sample));
        report["upscale_and_preview_ms"] = json!(ms(upscale));
        report["engine"] = json!(engine);
        report["output"] = json!(dimensions);
        let capable = hz.is_some_and(|value| value >= 119.5);
        let sustained = capable
            && interactions
                .values()
                .all(|sample| sample["meets_120hz_timing"] == true);
        report["display_supports_120hz"] = json!(hz.map(|_| capable));
        report["sustained_120hz_callbacks"] = json!(sustained);
        report["interactions"] = Value::Object(interactions);
        self.report(&report)?;
        #[cfg(target_os = "macos")]
        if self.options.screenshots.is_some() {
            cx.update(|w, app| {
                editor.update(app, |s, cx| {
                    let size = w.viewport_size();
                    s.zoom_point(gpui::point(size.width / 2., size.height / 2.), 1.25, w, cx);
                });
            })?;
            interact(cx, "zoom", mac::Interaction::Zoom(0, "125%")).await?;
            ensure!(
                editor.read_with(cx, |s, _| s.viewer.zoom.is_none()),
                "The zoom menu did not restore Fit after a gesture"
            );
            eprintln!("Verified AppKit zoom title after a gesture");
            let comparison = cx.update(|w, _| {
                if w.viewport_size().width < px(1147.) {
                    "comparison-compact"
                } else {
                    "comparison"
                }
            })?;
            interact(cx, "display", mac::Interaction::Select(1)).await?;
            interact(cx, comparison, mac::Interaction::Select(1)).await?;
            ensure!(
                editor.read_with(cx, |s, _| s.viewer.view == View::Compare
                    && s.prefs.compare == Compare::Lens),
                "AppKit did not select the comparison lens"
            );
            editor.update(cx, |s, cx| {
                s.prefs.lens_size = 272;
                cx.notify();
            });
            self.capture(cx, "03-Lens").await?;
            self.settings(editor, cx).await?;
            interact(cx, comparison, mac::Interaction::Select(2)).await?;
            ensure!(
                editor.read_with(cx, |s, _| s.sheet.is_none()
                    && s.prefs.appearance == crate::prefs::Appearance::Light
                    && s.viewer.view == View::Compare
                    && s.prefs.compare == Compare::SideBySide),
                "AppKit did not apply light side-by-side mode"
            );
            self.capture(cx, "05-Side-by-side").await?;
            editor.update(cx, |s, cx| {
                s.sheet = Some(Sheet::Models);
                cx.notify();
            });
            self.capture(cx, "06-Models").await?;
            interact(cx, "close-sheet", mac::Interaction::Press).await?;
            ensure!(
                editor.read_with(cx, |s, _| s.sheet.is_none()),
                "AppKit did not close the model list"
            );
            cx.update(|w, _| w.resize(gpui::size(px(900.), px(632.))))?;
            for _ in 0..60 {
                next_frame(cx).await?;
                if cx.update(|w, _| w.viewport_size().width <= px(900.))? {
                    break;
                }
            }
            interact(cx, "comparison-compact", mac::Interaction::Select(0)).await?;
            ensure!(
                editor.read_with(cx, |s, _| s.prefs.compare == Compare::Split
                    && s.viewer.view == View::Compare),
                "AppKit did not switch comparison mode after resizing"
            );
            self.capture(cx, "07-Compact").await?;
        }
        if self.options.check_120hz {
            ensure!(
                capable,
                "The window did not report a display capable of 120 Hz"
            );
            ensure!(
                sustained,
                "One or more gestures missed the 120 Hz timing target"
            );
        }
        Ok(())
    }

    fn report(&self, report: &Value) -> Result<()> {
        let report = serde_json::to_string_pretty(report)?;
        if let Some(path) = &self.options.report {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, &report)?;
        }
        println!("{report}");
        Ok(())
    }

    #[cfg(target_os = "macos")]
    async fn settings(&self, editor: &Entity<Studio>, cx: &mut AsyncWindowContext) -> Result<()> {
        let main_id = cx.update(|window, _| mac::window_id(window))??;
        mac::interact(cx, "preferences", mac::Interaction::Press)?;
        let (mut settings, id) = mac::settings_window(cx, main_id).await?;
        ensure!(
            editor.read_with(cx, |s, _| s.sheet.is_none()),
            "Settings must open separately from the editor"
        );
        eprintln!("Verified separate Settings NSWindow {id}, editor {main_id}");

        cx.update(|window, _| window.activate_window())?;
        next_frame(cx).await?;
        mac::shortcut(cx, "cmd-,")?;
        let (reused, number) = mac::settings_window(cx, main_id).await?;
        ensure!(
            reused.window_handle() == settings.window_handle() && number == id,
            "Opening Settings twice replaced its window"
        );
        eprintln!("Verified Settings window reuse");
        interact(&mut settings, "lens-size", mac::Interaction::Slide(264)).await?;
        ensure!(
            editor.read_with(cx, |s, _| s.prefs.lens_size == 264),
            "NSSlider did not update the main window's lens size"
        );
        self.capture(&mut settings, "04-Settings").await?;
        interact(&mut settings, "appearance", mac::Interaction::Select(1)).await?;
        ensure!(
            editor.read_with(cx, |s, _| s.prefs.appearance
                == crate::prefs::Appearance::Light),
            "Settings did not update the main window's appearance"
        );
        mac::shortcut(&mut settings, "ctrl-tab")?;
        interact(&mut settings, "tile", mac::Interaction::Select(2)).await?;
        ensure!(
            editor.read_with(cx, |s, _| s.prefs.options.tile_size == 128),
            "Tile selection did not reach the editor"
        );
        self.capture(&mut settings, "08-Processing").await?;
        mac::shortcut(&mut settings, "ctrl-tab")?;
        interact(&mut settings, "metadata", mac::Interaction::Toggle(true)).await?;
        ensure!(
            editor.read_with(cx, |s, _| s.prefs.options.copy_metadata),
            "The metadata switch did not reach the editor"
        );
        interact(&mut settings, "metadata", mac::Interaction::Toggle(false)).await?;
        self.capture(&mut settings, "09-Output").await?;
        mac::close_settings(&mut settings)?;
        mac::wait_for_close(cx, main_id, id).await?;
        eprintln!("Verified Settings native close");

        next_frame(cx).await?;
        mac::shortcut(cx, "cmd-,")?;
        let (mut reopened, new_id) = mac::settings_window(cx, main_id).await?;
        for _ in 0..2 {
            next_frame(&mut reopened).await?;
        }
        mac::verify_settings(&mut reopened, 264, 1)?;
        mac::shortcut(&mut reopened, "cmd-w")?;
        mac::wait_for_close(cx, main_id, new_id).await?;
        eprintln!("Verified Settings Cmd-W");
        Ok(())
    }

    #[cfg(target_os = "macos")]
    async fn capture(&self, cx: &mut AsyncWindowContext, name: &str) -> Result<()> {
        let Some(folder) = &self.options.screenshots else {
            return Ok(());
        };
        let path = folder.join(format!("{name}.png"));
        for attempt in 1..=3 {
            for _ in 0..5 {
                next_frame(cx).await?;
            }
            cx.background_executor()
                .timer(Duration::from_millis(580 * attempt))
                .await;
            let result = cx.update(|w, _| mac::capture(w, &path))?.await;
            match result {
                Ok(()) => {
                    eprintln!("Captured {}", path.display());
                    return Ok(());
                }
                Err(e) if attempt < 3 => eprintln!("Capture attempt {attempt} failed. {e:#}"),
                Err(e) => return Err(e).context("Capturing the Upscayl window"),
            }
        }
        unreachable!()
    }
}

#[cfg(target_os = "macos")]
async fn interact(cx: &mut AsyncWindowContext, id: &str, action: mac::Interaction) -> Result<()> {
    for _ in 0..2 {
        next_frame(cx).await?;
    }
    mac::interact(cx, id, action)?;
    for _ in 0..2 {
        next_frame(cx).await?;
    }
    Ok(())
}

async fn wait_for(
    editor: &Entity<Studio>,
    cx: &mut AsyncWindowContext,
    action: &str,
    ready: impl Fn(&Studio) -> bool,
) -> Result<()> {
    let started = Instant::now();
    loop {
        if editor.read_with(cx, |s, _| -> Result<bool> {
            if let Some(Sheet::Error(error)) = &s.sheet {
                bail!("{error}");
            }
            if let Some(error) = &s.viewer.error {
                bail!("{error}");
            }
            Ok(ready(s))
        })? {
            return Ok(());
        }
        ensure!(
            started.elapsed() < Duration::from_secs(120),
            "Timed out waiting for {action}"
        );
        cx.background_executor()
            .timer(Duration::from_millis(4))
            .await;
    }
}

async fn next_frame(cx: &mut AsyncWindowContext) -> Result<Instant> {
    let (tx, rx) = async_channel::bounded(1);
    cx.update(|w, _| {
        w.on_next_frame(move |_, _| {
            let _ = tx.try_send(Instant::now());
        })
    })?;
    rx.recv().await.context("Window closed between frames")
}

fn ms(value: Duration) -> f64 {
    (value.as_secs_f64() * 1_000_000.).round() / 1000.
}

fn stats(mut values: Vec<Duration>) -> Result<Value> {
    ensure!(!values.is_empty(), "No frames were produced");
    let total: Duration = values.iter().sum();
    let n = values.len();
    values.sort_unstable();
    let percentile = |p: usize| ms(values[(p * n).div_ceil(100) - 1]);
    Ok(json!({
        "count": n, "mean_ms": ms(total / n as u32),
        "p50_ms": percentile(50), "p95_ms": percentile(95), "p99_ms": percentile(99),
        "max_ms": percentile(100),
        "over_120hz_budget": values.iter().filter(|d| d.as_secs_f64() > 1. / 120.).count(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_unrounded_frame_times_and_nearest_rank() {
        assert!(stats(vec![]).is_err());
        let mut times = vec![Duration::from_micros(8333); 19];
        times.insert(2, Duration::from_micros(8334));
        let sample = stats(times).unwrap();
        assert_eq!(sample["p95_ms"], 8.333);
        assert_eq!(sample["p99_ms"], 8.334);
        assert_eq!(sample["over_120hz_budget"], 1);
    }
}
