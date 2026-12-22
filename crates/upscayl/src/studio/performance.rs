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
    #[arg(long, value_name = "FILE", help = "Write the measurements as JSON")]
    report: Option<PathBuf>,
    #[cfg(target_os = "macos")]
    #[arg(
        long,
        value_name = "FOLDER",
        help = "Save screenshots of this app window"
    )]
    screenshots: Option<PathBuf>,
}

impl Profile {
    pub fn run(self, mut paths: Paths, launched: Instant) -> Result<()> {
        let dir = tempfile::tempdir()?;
        paths.settings = dir.path().join("settings.json");
        paths.pictures = dir.path().to_owned();
        paths.inbox = dir.path().join("imports");
        let session = Session {
            options: self,
            meter: Meter(Rc::new(Recording {
                launched,
                first: Cell::new(None),
                recording: Cell::new(false),
                paint: RefCell::new(vec![]),
            })),
            status: Status::default(),
            dir,
        };
        crate::open(paths, vec![], Some(session))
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
    first: Cell<Option<Duration>>,
    recording: Cell<bool>,
    paint: RefCell<Vec<Duration>>,
}

#[derive(Clone)]
pub(super) struct Meter(Rc<Recording>);

impl Meter {
    pub fn marker(&self) -> impl IntoElement + use<> {
        let start = Instant::now();
        let data = self.0.clone();
        canvas(
            |_, _, _| (),
            move |_, _, _, _| {
                if data.first.get().is_none() {
                    data.first.set(Some(data.launched.elapsed()));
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
    pub fn status(&self) -> Status {
        self.status.clone()
    }

    pub fn start(self, studio: &Entity<Studio>, window: &mut Window, cx: &mut App) {
        let editor = studio.clone();
        editor.update(cx, |s, _| s.meter = Some(self.meter.clone()));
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
        let first = loop {
            next_frame(cx).await?;
            if let Some(first) = meter.first.get() {
                break first;
            }
        };
        let first_callback = meter.launched.elapsed();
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
        wait_for(editor, cx, "model verification", |s| s.scanned).await?;
        ensure!(
            editor.read_with(cx, |s, _| s.installed(&s.prefs.options.model, false)),
            "Install the default model with upscayl models --download clean before profiling"
        );
        #[cfg(target_os = "macos")]
        self.capture(cx, "01-Welcome").await?;
        let start = Instant::now();
        editor.update(cx, |s, cx| {
            s.prefs.notifications = false;
            s.use_sample(cx);
        });
        wait_for(editor, cx, "sample preview", |s| {
            !s.busy() && s.viewer.original.is_some()
        })
        .await?;
        next_frame(cx).await?;
        let sample = start.elapsed();
        let start = Instant::now();
        editor.update(cx, |s, cx| {
            s.prefs.options.format = upscayl_core::files::Format::Jpeg;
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
        let report = json!({
            "platform": std::env::consts::OS, "arch": std::env::consts::ARCH,
            "viewport": [width, height], "scale_factor": density, "reported_refresh_hz": hz,
            "startup": {"first_scene_ms": ms(first), "next_frame_callback_ms": ms(first_callback)},
            "preview_ms": ms(sample), "upscale_and_preview_ms": ms(upscale),
            "engine": engine, "output": dimensions, "interactions": interactions,
        });
        let report = serde_json::to_string_pretty(&report)?;
        if let Some(path) = &self.options.report {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(path, &report)?;
        }
        println!("{report}");
        #[cfg(target_os = "macos")]
        if self.options.screenshots.is_some() {
            editor.update(cx, |s, cx| {
                s.set_compare(Compare::Lens);
                s.prefs.lens_size = 272;
                cx.notify();
            });
            self.capture(cx, "03-Lens").await?;
            editor.update(cx, |s, cx| {
                s.sheet = Some(Sheet::Settings(Tab::General));
                cx.notify();
            });
            self.capture(cx, "04-Settings").await?;
            editor.update(cx, |s, cx| {
                s.sheet = None;
                s.prefs.appearance = crate::prefs::Appearance::Light;
                s.set_compare(Compare::SideBySide);
                cx.notify();
            });
            self.capture(cx, "05-Side-by-side").await?;
        }
        Ok(())
    }

    #[cfg(target_os = "macos")]
    async fn capture(&self, cx: &mut AsyncWindowContext, name: &str) -> Result<()> {
        let Some(folder) = &self.options.screenshots else {
            return Ok(());
        };
        let path = folder.join(format!("{name}.png"));
        for attempt in 1..=3 {
            next_frame(cx).await?;
            cx.background_executor()
                .timer(Duration::from_millis(240 * attempt))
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

async fn next_frame(cx: &mut AsyncWindowContext) -> Result<()> {
    let (tx, rx) = async_channel::bounded(1);
    cx.update(|w, _| {
        w.on_next_frame(move |_, _| {
            let _ = tx.try_send(());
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
