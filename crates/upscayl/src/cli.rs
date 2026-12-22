use anyhow::{Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use std::{path::PathBuf, sync::atomic::AtomicBool};
use upscayl_core::{
    Batch, Engine, Event, Options, Scale,
    files::{self, Format},
};
use upscayl_models::{MODELS, Model};

mod benchmark;

#[derive(Parser)]
#[command(
    name = "upscayl",
    version,
    about = "Open images in Upscayl or upscale them locally from a terminal."
)]
pub struct Cli {
    #[arg(
        long,
        global = true,
        value_name = "FOLDER",
        help = "Override the local model cache"
    )]
    pub models_dir: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Option<Command>,
    #[arg(value_name = "IMAGE_OR_FOLDER")]
    pub paths: Vec<PathBuf>,
}

#[derive(Subcommand)]
pub enum Command {
    #[command(about = "List processing engines and GPU adapter IDs")]
    Devices,
    #[command(about = "List models or install verified weights")]
    Models {
        #[arg(long, value_name = "MODEL", help = "Download one model or all")]
        download: Option<String>,
    },
    #[command(about = "Process files or folders without opening a window")]
    Upscale(Upscale),
    #[command(about = "Time local models on the bundled photo without keeping any exports")]
    Benchmark(benchmark::Benchmark),
    #[command(about = "Measure launch, sample processing and interactive frame times")]
    ProfileUi(crate::studio::performance::Profile),
}

#[derive(Args)]
pub struct Upscale {
    #[arg(required = true, value_name = "IMAGE_OR_FOLDER")]
    inputs: Vec<PathBuf>,
    #[arg(
        short,
        long,
        value_name = "FOLDER",
        help = "Save beside each source if omitted"
    )]
    output: Option<PathBuf>,
    #[arg(
        short,
        long,
        default_value = Model::default().id(),
        help = "photo, detail, anime, illustration, clean, fast, or a PULSE .safetensors path"
    )]
    model: String,
    #[arg(short, long, default_value_t=4, value_parser=clap::value_parser!(u32).range(1..=16))]
    scale: u32,
    #[arg(long, conflicts_with_all=["width"],help="Run two passes at the selected scale")]
    double: bool,
    #[arg(
        long,
        conflicts_with = "scale",
        help = "Resize to this width while preserving proportions"
    )]
    width: Option<u32>,
    #[arg(short, long, default_value="png",value_parser=["png","jpg","jpeg","webp"])]
    format: String,
    #[arg(short, long, default_value_t=95, value_parser=clap::value_parser!(u8).range(1..=100))]
    quality: u8,
    #[arg(long, help = "Keep EXIF and ICC data")]
    copy_metadata: bool,
    #[arg(long, help = "Replace previous exports with the same name")]
    overwrite: bool,
    #[arg(short, long, help = "Include subfolders")]
    recursive: bool,
    #[arg(long, help = "Average eight orientations for each pass")]
    tta: bool,
    #[arg(
        long,
        default_value_t = 0,
        help = "Maximum tile edge in pixels, 0 for automatic"
    )]
    tile: u32,
    #[command(flatten)]
    processor: Processor,
    #[arg(long, help = "Download the selected weights if missing")]
    download: bool,
}

#[derive(Args)]
struct Processor {
    #[arg(long,default_value="auto",value_parser=["auto","cpu","gpu","coreml"])]
    engine: String,
    #[arg(long, value_name = "ID", help = "Select a GPU from upscayl devices")]
    adapter: Option<String>,
}

impl Processor {
    fn engine(&self) -> Engine {
        match self.engine.as_str() {
            "cpu" => Engine::Cpu,
            "gpu" => Engine::Gpu,
            "coreml" => Engine::CoreMl,
            _ if self.adapter.is_some() => Engine::Gpu,
            _ => Engine::Auto,
        }
    }
}

fn model_by_id(id: String) -> Result<Model> {
    match MODELS.into_iter().find(|m| m.id() == id) {
        Some(model) => Ok(model),
        None if id.ends_with(".safetensors") => Ok(Model::Custom(id.into())),
        _ => bail!("Unknown model. Run upscayl models for the list."),
    }
}

impl Command {
    pub fn run(self, paths: crate::prefs::Paths, launched: std::time::Instant) -> Result<()> {
        let cancel = AtomicBool::new(false);
        let models_dir = paths.models.clone();
        match self {
            Self::ProfileUi(profile) => return profile.run(paths, launched),
            Self::Devices => {
                println!("cpu          CPU");
                if Engine::HAS_COREML {
                    println!("coreml       Core ML");
                }
                for adapter in upscayl_core::adapters() {
                    let kind = if adapter.hardware { "GPU" } else { "Software" };
                    println!("{:12} {kind}  {}", adapter.id, adapter.name);
                }
            }
            Self::Models { download } => {
                if let Some(id) = download.as_deref() {
                    ensure!(
                        id == "all" || MODELS.iter().any(|m| m.id() == id),
                        "Unknown model. Run upscayl models for the list."
                    );
                }
                println!("Model folder  {}", models_dir.display());
                for (model, small) in upscayl_models::variants() {
                    let file = model.artifact(small).unwrap();
                    if download
                        .as_deref()
                        .is_some_and(|id| id == "all" || id == model.id())
                    {
                        let path = model.prepare(&models_dir, small, true, &cancel, |_| {})?;
                        upscayl_core::validate_model(&path)?;
                    }
                    let status = if model.available(&models_dir, small) {
                        "installed"
                    } else {
                        "available"
                    };
                    println!(
                        "{:14} {:16} {}× {:>8}  {status}",
                        model.id(),
                        model.title(),
                        file.scale,
                        file.size_label()
                    );
                }
            }
            Self::Benchmark(args) => args.run(models_dir)?,
            Self::Upscale(args) => {
                let model = model_by_id(args.model)?;
                let inputs = files::inputs(&args.inputs, args.recursive)?;
                let job = Batch {
                    inputs,
                    output_dir: args.output,
                    options: Options {
                        model,
                        scale: Scale {
                            factor: args.scale,
                            double: args.double,
                            width: args.width,
                        },
                        format: match args.format.as_str() {
                            "png" => Format::Png,
                            "webp" => Format::Webp,
                            _ => Format::Jpeg,
                        },
                        quality: args.quality,
                        copy_metadata: args.copy_metadata,
                        overwrite: args.overwrite,
                        engine: args.processor.engine(),
                        adapter: args.processor.adapter,
                        tile_size: args.tile,
                        tta: args.tta,
                    },
                    models_dir,
                    download: args.download,
                };
                let mut failures = 0;
                job.run(&cancel, |event| match event {
                    Event::Started(index) => eprintln!(
                        "[{}/{}] {}",
                        index + 1,
                        job.inputs.len(),
                        job.inputs[index].display()
                    ),
                    Event::Notice(message) => eprintln!("{message}"),
                    Event::Progress(..) => {}
                    Event::Saved(export) => println!(
                        "{}  {} × {}  {}  {:.2} s",
                        export.path.display(),
                        export.dimensions.0,
                        export.dimensions.1,
                        export.engine.label(),
                        export.elapsed.as_secs_f32()
                    ),
                    Event::Failed(message) => {
                        failures += 1;
                        eprintln!("{message}");
                    }
                })?;
                ensure!(
                    failures == 0,
                    "Failed to export {failures} of {} images",
                    job.inputs.len()
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn device_listing_and_selection_are_available_in_the_cli() {
        let list = Cli::try_parse_from(["upscayl", "devices"]).unwrap();
        assert!(matches!(list.command, Some(Command::Devices)));
        let cli =
            Cli::try_parse_from(["upscayl", "upscale", "in.jpg", "--adapter", "chosen"]).unwrap();
        let Some(Command::Upscale(args)) = cli.command else {
            panic!("Expected an upscale command");
        };
        assert_eq!(args.processor.adapter.as_deref(), Some("chosen"));
        assert_eq!(args.processor.engine(), Engine::Gpu);
        assert_eq!(args.model, Model::default().id());
    }

    #[test]
    fn distinguishes_window_paths_and_batch_jobs() {
        Cli::command().debug_assert();
        let window = Cli::try_parse_from(["upscayl", "a.jpg", "b.png"]).unwrap();
        assert_eq!(window.paths.len(), 2);
        assert!(window.command.is_none());
        let args = Cli::try_parse_from(["upscayl", "upscale", "a.png", "--width", "2048"]).unwrap();
        assert!(matches!(args.command, Some(Command::Upscale(_))));
        assert!(
            Cli::try_parse_from(["upscayl", "upscale", "a.png", "--double", "--width", "2048"])
                .is_err()
        );
    }
}
