use crate::{
    Dimensions, Engine, Options, Scale,
    files::{self, SaveOptions},
    inference::{Inference, Update},
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Debug)]
pub struct Batch {
    pub inputs: Vec<PathBuf>,
    pub output_dir: Option<PathBuf>,
    pub options: Options,
    pub models_dir: PathBuf,
    pub download: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Preparing,
    Downloading,
    Reading,
    Processing(u8),
    Saving,
}

#[derive(Clone, Debug)]
pub struct Export {
    pub path: PathBuf,
    pub dimensions: Dimensions,
    pub elapsed: Duration,
    pub engine: Engine,
    pub bytes: u64,
}

#[derive(Debug)]
pub enum Event {
    Started(usize),
    Progress(Stage, f32),
    Notice(String),
    Saved(Export),
    Failed(String),
}

impl Batch {
    pub fn run(&self, cancel: &AtomicBool, mut emit: impl FnMut(Event)) -> Result<()> {
        ensure!(!self.inputs.is_empty(), "Open at least one image");
        self.options.validate()?;
        check_cancel(cancel)?;
        emit(Event::Progress(Stage::Preparing, 0.));
        let weights = self.options.model.prepare(
            &self.models_dir,
            self.options.scale.small(),
            self.download,
            cancel,
            |f| {
                emit(Event::Progress(Stage::Downloading, f));
            },
        )?;
        let network = upscayl_inference::Pulse::load(&weights)?;
        let (native, overlap) = (network.scale, network.overlap());
        let engine = self.options.engine.preferred();
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        let coreml = (engine == Engine::CoreMl).then(|| upscayl_coreml::CoreMlPulse::new(network));
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        drop(network);
        let mut inference = Inference {
            options: &self.options,
            weights: &weights,
            native,
            overlap,
            cancel,
            engine,
            cpu: None,
            #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
            coreml,
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            gpu: None,
        };
        let mut protected: HashSet<PathBuf> = self
            .inputs
            .iter()
            .filter_map(|p| p.canonicalize().ok())
            .collect();
        for (index, source) in self.inputs.iter().enumerate() {
            check_cancel(cancel)?;
            emit(Event::Started(index));
            let destination = self.options.destination(source, self.output_dir.as_deref());
            let overwrite = self.options.overwrite
                && destination
                    .canonicalize()
                    .is_ok_and(|path| !protected.contains(&path));
            match self.process(source, &destination, overwrite, &mut inference, &mut emit) {
                Ok(export) => {
                    protected.insert(
                        export
                            .path
                            .canonicalize()
                            .unwrap_or_else(|_| export.path.clone()),
                    );
                    emit(Event::Saved(export));
                }
                Err(error) => {
                    check_cancel(cancel)?;
                    emit(Event::Failed(format!("{error:#}")));
                }
            }
        }
        Ok(())
    }

    fn process(
        &self,
        source: &Path,
        destination: &Path,
        overwrite: bool,
        inference: &mut Inference<'_>,
        emit: &mut dyn FnMut(Event),
    ) -> Result<Export> {
        let start = Instant::now();
        emit(Event::Progress(Stage::Reading, 0.));
        let size = files::inspect(source)?;
        let target = self.options.dimensions(size)?;
        let mut image = files::decode(source)?;
        ensure!(
            size == (image.width(), image.height()),
            "Source changed while reading"
        );
        let passes = if self.options.scale.double { 2 } else { 1 };
        for pass in 0..passes {
            check_cancel(inference.cancel)?;
            let dimensions = if pass + 1 == passes {
                target
            } else {
                Scale {
                    double: false,
                    ..self.options.scale
                }
                .dimensions(size)?
            };
            let progress =
                |f: f32| 0.02 + 0.93 * (f32::from(pass) + f.clamp(0., 1.)) / f32::from(passes);
            emit(Event::Progress(Stage::Processing(pass + 1), progress(0.)));
            image = inference.pass(image, dimensions, |update| match update {
                Update::Progress(f) => {
                    emit(Event::Progress(Stage::Processing(pass + 1), progress(f)))
                }
                #[cfg(any(
                    target_os = "linux",
                    target_os = "windows",
                    all(target_os = "macos", target_arch = "aarch64")
                ))]
                Update::Notice(reason) => emit(Event::Notice(reason)),
            })?;
        }
        check_cancel(inference.cancel)?;
        emit(Event::Progress(Stage::Saving, 0.96));
        let path = files::save_cancellable(
            &image,
            source,
            destination,
            SaveOptions {
                format: self.options.format,
                quality: self.options.quality,
                metadata: self.options.copy_metadata,
                overwrite,
            },
            inference.cancel,
        )
        .with_context(|| format!("Cannot save {}", destination.display()))?;
        Ok(Export {
            bytes: path.metadata().map(|info| info.len()).unwrap_or_default(),
            path,
            dimensions: target,
            elapsed: start.elapsed(),
            engine: inference.engine,
        })
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_does_not_contact_the_model_host() {
        let empty = tempfile::tempdir().unwrap();
        let batch = Batch {
            inputs: vec![empty.path().join("input.png")],
            output_dir: None,
            options: Options::default(),
            models_dir: empty.path().to_owned(),
            download: true,
        };
        let mut events = vec![];
        let error = batch
            .run(&AtomicBool::new(true), |e| events.push(e))
            .unwrap_err();
        assert_eq!(error.to_string(), "Cancelled");
        assert!(events.is_empty());
        assert_eq!(empty.path().read_dir().unwrap().count(), 0);
    }
}
