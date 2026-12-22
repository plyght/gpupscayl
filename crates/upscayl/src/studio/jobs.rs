use super::*;
use gpui::SystemNotification;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use upscayl_core::{Batch, Event, Stage};
use upscayl_models::Model;

pub(super) struct Running {
    cancel: Arc<AtomicBool>,
    pub index: usize,
    pub stage: Stage,
    pub progress: f32,
    total: usize,
    done: usize,
    failed: usize,
    double: bool,
    started: Instant,
    pub installer: Option<String>,
}

impl Running {
    pub fn cancelling(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn text(&self) -> String {
        if self.cancelling() {
            return "Stopping…".to_owned();
        }
        if let Some(name) = &self.installer {
            return format!("Installing {name}");
        }
        match self.stage {
            Stage::Preparing => "Loading model".to_owned(),
            Stage::Downloading => "Downloading model".to_owned(),
            Stage::Reading => "Reading image".to_owned(),
            Stage::Processing(n) if self.double => format!("Pass {n} of 2"),
            Stage::Processing(_) if self.total > 1 => {
                format!("Image {} of {}", self.index + 1, self.total)
            }
            Stage::Processing(_) => "Upscaling".to_owned(),
            Stage::Saving => "Saving".to_owned(),
        }
    }

    pub fn fraction(&self) -> f32 {
        if self.stage == Stage::Downloading {
            self.progress
        } else {
            (self.index as f32 + self.progress) / self.total as f32
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum Message {
    Step(Event),
    End(anyhow::Result<()>),
}

impl Studio {
    pub(super) fn installed(&self, model: &Model, small: bool) -> bool {
        self.installed
            .contains(&model.path(&self.paths.models, small))
    }

    pub(super) fn refresh_models(&mut self, cx: &mut Context<Self>) {
        self.scan_id += 1;
        let id = self.scan_id;
        let root = self.paths.models.clone();
        let custom = self.prefs.custom_models.clone();
        let task = cx.background_executor().spawn(async move {
            upscayl_models::variants()
                .filter(|(model, small)| model.available(&root, *small))
                .map(|(model, small)| model.path(&root, small))
                .chain(custom.into_iter().filter(|p| p.is_file()))
                .collect()
        });
        cx.spawn(async move |this, cx| {
            let installed = task.await;
            let _ = this.update(cx, |s, cx| {
                if id == s.scan_id && (!s.scanned || s.installed != installed) {
                    s.scanned = true;
                    s.installed = installed;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn install(&mut self, files: Vec<(Model, bool)>, cx: &mut Context<Self>) {
        if self.busy() || files.is_empty() {
            return;
        }
        let root = self.paths.models.clone();
        let name = if files.len() == 1 {
            files[0].0.title().into_owned()
        } else {
            format!("{} models", files.len())
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.viewer.clear_detail(cx);
        self.running = Some(Running {
            cancel: cancel.clone(),
            index: 0,
            stage: Stage::Downloading,
            progress: 0.,
            total: files.len(),
            done: 0,
            failed: 0,
            double: false,
            started: Instant::now(),
            installer: Some(name.clone()),
        });
        let (tx, rx) = async_channel::bounded(6);
        let task = cx.background_executor().spawn(async move {
            let total = files
                .iter()
                .filter_map(|(model, small)| model.artifact(*small))
                .map(|f| f.bytes)
                .sum::<u64>();
            let mut finished = 0.;
            for (model, small) in files {
                anyhow::ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
                let size = model.artifact(small).map_or(0., |f| f.bytes as f32);
                let weights = model.prepare(&root, small, true, &cancel, |f| {
                    let _ = tx.try_send((finished + f * size) / (total.max(1) as f32));
                })?;
                upscayl_core::validate_model(&weights)?;
                finished += size;
            }
            Ok::<_, anyhow::Error>(())
        });
        cx.spawn(async move |this, cx| {
            while let Ok(progress) = rx.recv().await {
                if this
                    .update(cx, |s, cx| {
                        if let Some(job) = &mut s.running {
                            job.progress = progress;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                let Some(job) = s.running.take() else {
                    return;
                };
                if s.quitting {
                    cx.quit();
                    return;
                }
                if matches!(s.sheet, Some(Sheet::Quit)) {
                    s.sheet = None;
                }
                s.refresh_models(cx);
                let message = match result {
                    Ok(()) => format!("Installed {name}"),
                    Err(_) if job.cancelling() => "Download stopped".into(),
                    Err(e) => {
                        s.error(format!("{e:#}"), cx);
                        return;
                    }
                };
                s.log(message.clone());
                if s.sheet.is_none() {
                    s.toast(message, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn start(&mut self, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        if self.entries.is_empty() {
            self.pick(
                if self.batch {
                    Pick::Folder
                } else {
                    Pick::Images
                },
                cx,
            );
            return;
        }
        if !self.scanned {
            self.toast("Checking installed models…", cx);
            return;
        }
        if self.entries.len() == 1
            && let Some(size) = self.entries[0].size
            && let Err(e) = self.prefs.options.dimensions(size)
        {
            self.error(format!("{e:#}"), cx);
            return;
        }
        let job = Batch {
            inputs: self.entries.iter().map(|e| e.path.clone()).collect(),
            output_dir: self.output(),
            options: self.prefs.options.clone(),
            models_dir: self.paths.models.clone(),
            download: !self.installed(&self.prefs.options.model, self.prefs.options.scale.small()),
        };
        self.toast = None;
        self.viewer.clear_detail(cx);
        self.sheet = None;
        self.log(format!(
            "Started {} image{} · {} · {} · {}",
            job.inputs.len(),
            if job.inputs.len() == 1 { "" } else { "s" },
            job.options.model.title(),
            job.options.scale.label(),
            job.options.format.extension().to_uppercase()
        ));
        for e in &mut self.entries {
            e.failure = None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.running = Some(Running {
            cancel: cancel.clone(),
            index: 0,
            total: job.inputs.len(),
            stage: Stage::Preparing,
            progress: 0.,
            done: 0,
            failed: 0,
            double: job.options.scale.double,
            started: Instant::now(),
            installer: None,
        });
        let (tx, rx) = async_channel::bounded(32);
        let worker = std::thread::Builder::new()
            .name("upscayl".into())
            .spawn(move || {
                let mut last = None;
                let result = job.run(&cancel, |event| {
                    if let Event::Progress(stage, f) = event {
                        let now = Instant::now();
                        if let Some((prior, time)) = last
                            && prior == stage
                            && now.duration_since(time) < Duration::from_millis(28)
                            && f < 1.
                        {
                            return;
                        }
                        last = Some((stage, now));
                    }
                    if tx.send_blocking(Message::Step(event)).is_err() {
                        cancel.store(true, Ordering::Relaxed);
                    }
                });
                let _ = tx.send_blocking(Message::End(result));
            });
        if let Err(e) = worker {
            self.running = None;
            self.error(format!("Could not start worker. {e}"), cx);
            return;
        }
        cx.spawn(async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                let end = matches!(message, Message::End(_));
                if this
                    .update(cx, |s, cx| {
                        match message {
                            Message::Step(event) => s.event(event, cx),
                            Message::End(result) => s.complete(result, cx),
                        }
                        cx.notify();
                    })
                    .is_err()
                    || end
                {
                    return;
                }
            }
            let _ = this.update(cx, |s, cx| {
                s.complete(
                    Err(anyhow::anyhow!("The image worker stopped unexpectedly")),
                    cx,
                )
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = &self.running {
            running.cancel.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    fn event(&mut self, event: Event, cx: &mut Context<Self>) {
        let Some(job) = &mut self.running else {
            return;
        };
        match event {
            Event::Progress(stage, fraction) => {
                job.stage = stage;
                job.progress = fraction;
            }
            Event::Started(index) => {
                job.index = index;
                job.progress = 0.;
                job.stage = Stage::Reading;
                if index == 0 {
                    let opts = &self.prefs.options;
                    self.installed
                        .insert(opts.model.path(&self.paths.models, opts.scale.small()));
                }
            }
            Event::Notice(message) => self.log(message),
            Event::Saved(result) => {
                job.done += 1;
                let index = job.index;
                self.log(format!(
                    "{} · {} · {:.2} s · {}",
                    result.path.display(),
                    dimensions(result.dimensions),
                    result.elapsed.as_secs_f32(),
                    result.engine.label()
                ));
                self.entries[index].exported = Some(result);
                if self.selected == index {
                    self.viewer.reset();
                    self.viewer.split = 0.5;
                    self.load_result(cx);
                }
            }
            Event::Failed(message) => {
                job.failed += 1;
                let index = job.index;
                self.entries[index].failure = Some(message.clone());
                self.log(format!("{} · {message}", name(&self.entries[index].path)));
            }
        }
    }

    fn complete(&mut self, result: anyhow::Result<()>, cx: &mut Context<Self>) {
        let Some(job) = self.running.take() else {
            return;
        };
        if self.quitting {
            cx.quit();
            return;
        }
        if matches!(self.sheet, Some(Sheet::Quit)) {
            self.sheet = None;
        }
        if matches!(job.stage, Stage::Downloading | Stage::Preparing) {
            self.refresh_models(cx);
        }
        let summary = if job.cancelling() && job.done + job.failed < job.total {
            format!("Stopped · {} of {} saved", job.done, job.total)
        } else if let Err(e) = result {
            self.error(format!("{e:#}"), cx);
            return;
        } else if job.failed > 0 {
            let message = if job.total == 1 {
                self.entries[0]
                    .failure
                    .clone()
                    .unwrap_or_else(|| "Could not export the image".to_owned())
            } else {
                format!(
                    "{} of {} images saved. {} failed. Check Activity in Settings for details.",
                    job.done, job.total, job.failed
                )
            };
            self.error(message, cx);
            return;
        } else if job.total == 1 {
            format!("Saved in {:.1} s", job.started.elapsed().as_secs_f32())
        } else {
            format!(
                "Saved {} images in {:.1} s",
                job.done,
                job.started.elapsed().as_secs_f32()
            )
        };
        self.log(summary.clone());
        if !self.active && self.prefs.notifications && cx.active_window().is_none() {
            cx.show_system_notification(SystemNotification {
                tag: "upscayl-job".into(),
                title: "Upscayl".into(),
                body: summary.clone().into(),
                actions: vec![],
            });
        }
        self.toast(summary, cx);
    }
}
