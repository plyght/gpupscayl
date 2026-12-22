use super::{Processor, model_by_id};
use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use std::{fs, path::PathBuf, sync::atomic::AtomicBool, time::Duration};
use upscayl_core::{Batch, Event, Export, Options, Scale, files};
use upscayl_models::MODELS;

#[derive(Args)]
pub struct Benchmark {
    #[arg(
        short,
        long,
        help = "Test one model ID or .safetensors file. Defaults to all installed models for this scale"
    )]
    model: Option<String>,
    #[arg(short, long, default_value_t = 4, value_parser=clap::value_parser!(u32).range(2..=4), help = "Output scale, 2 to 4")]
    scale: u32,
    #[arg(long, default_value_t = 2, value_parser=clap::value_parser!(u32).range(1..=10), help = "Number of repeat exports after the first run")]
    runs: u32,
    #[command(flatten)]
    processor: Processor,
    #[arg(long, requires = "model", help = "Download the named model if missing")]
    download: bool,
}

impl Benchmark {
    pub(super) fn run(self, models_dir: PathBuf) -> Result<()> {
        let scale = Scale {
            factor: self.scale,
            ..Scale::default()
        };
        let models = if let Some(id) = self.model {
            vec![model_by_id(id)?]
        } else {
            MODELS
                .into_iter()
                .filter(|m| m.path(&models_dir, scale.small()).is_file())
                .collect()
        };
        ensure!(
            !models.is_empty(),
            "No installed models for this scale. Try upscayl benchmark --model clean --download"
        );
        let dir = tempfile::tempdir()?;
        let input = dir.path().join("sample.jpg");
        fs::write(&input, crate::prefs::SAMPLE)?;
        let source = files::inspect(&input)?;
        let target = scale.dimensions(source)?;
        println!(
            "{} × {} → {} × {} PNG   First export and repeat mean (n = {})",
            source.0, source.1, target.0, target.1, self.runs
        );
        let mut job = Batch {
            inputs: vec![input; self.runs as usize + 1],
            output_dir: Some(dir.path().to_owned()),
            options: Options {
                engine: self.processor.engine(),
                adapter: self.processor.adapter,
                scale,
                ..Options::default()
            },
            models_dir,
            download: self.download,
        };
        for model in models {
            let name = model.title().into_owned();
            job.options.model = model;
            let results = measure(&job).with_context(|| format!("Could not benchmark {name}"))?;
            let first = &results[0];
            let times = &results[1..];
            ensure!(
                results
                    .iter()
                    .all(|item| item.engine == first.engine && item.dimensions == target),
                "{name} changed engine or output size between runs. Choose an explicit engine to retry."
            );
            let mean = times.iter().map(|item| item.elapsed).sum::<Duration>() / self.runs;
            let megapixels = f64::from(target.0) * f64::from(target.1) / 1e6;
            println!(
                "{name:16}  {:<8}  first {:>7.3} s   mean {:>7.3} s   {:>6.2} MP/s",
                first.engine.label(),
                first.elapsed.as_secs_f64(),
                mean.as_secs_f64(),
                megapixels / mean.as_secs_f64()
            );
            for export in results {
                fs::remove_file(export.path)?;
            }
        }
        Ok(())
    }
}

fn measure(job: &Batch) -> Result<Vec<Export>> {
    let cancel = AtomicBool::new(false);
    let mut results = Vec::new();
    let mut failure = None;
    let status = job.run(&cancel, |event| match event {
        Event::Saved(export) => results.push(export),
        Event::Notice(message) => eprintln!("{message}"),
        Event::Failed(message) => {
            failure = Some(message);
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        _ => {}
    });
    if let Some(message) = failure {
        bail!("{message}");
    }
    status?;
    ensure!(results.len() == job.inputs.len(), "Incomplete benchmark");
    Ok(results)
}

#[cfg(test)]
mod tests {
    use crate::cli::Cli;
    use clap::Parser;

    #[test]
    fn avoids_unrequested_downloads_and_limits_repeat_counts() {
        let dir = tempfile::tempdir().unwrap();
        let args = Cli::try_parse_from(["upscayl", "benchmark"]).unwrap();
        let err = args
            .command
            .unwrap()
            .run(
                crate::prefs::Paths::new(Some(dir.path().to_owned())).unwrap(),
                std::time::Instant::now(),
            )
            .unwrap_err();
        assert!(err.to_string().contains("No installed models"));
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        assert!(Cli::try_parse_from(["upscayl", "benchmark", "--download"]).is_err());
        for bad in ["0", "11"] {
            assert!(Cli::try_parse_from(["upscayl", "benchmark", "--runs", bad]).is_err());
        }
        assert!(
            Cli::try_parse_from([
                "upscayl",
                "benchmark",
                "--model",
                "fast",
                "--download",
                "--engine",
                "coreml"
            ])
            .is_ok()
        );
    }
}
