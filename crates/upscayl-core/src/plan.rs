use crate::{
    Engine,
    files::{self, Format},
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use upscayl_models::Model;

pub type Dimensions = (u32, u32);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub model: Model,
    pub scale: Scale,
    pub format: Format,
    pub quality: u8,
    pub copy_metadata: bool,
    pub overwrite: bool,
    pub engine: Engine,
    pub adapter: Option<String>,
    pub tile_size: u32,
    pub tta: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            model: Model::default(),
            scale: Scale::default(),
            format: Format::default(),
            quality: 95,
            copy_metadata: false,
            overwrite: false,
            engine: Engine::default(),
            adapter: None,
            tile_size: 0,
            tta: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Scale {
    pub factor: u32,
    pub double: bool,
    pub width: Option<u32>,
}

impl Default for Scale {
    fn default() -> Self {
        Self {
            factor: 4,
            double: false,
            width: None,
        }
    }
}

impl Scale {
    pub fn validate(self) -> Result<()> {
        ensure!(
            (1..=16).contains(&self.factor),
            "Choose a scale between 1× and 16×"
        );
        ensure!(
            !self.double || (self.width.is_none() && (2..=4).contains(&self.factor)),
            "Double Upscayl uses two passes at 2×, 3× or 4×"
        );
        if let Some(w) = self.width {
            ensure!(
                (1..=65_535).contains(&w),
                "Choose a width between 1 and 65,535 pixels"
            );
        }
        Ok(())
    }

    pub fn small(self) -> bool {
        self.width.is_none() && self.factor <= 2
    }

    pub fn effective(self) -> u32 {
        if self.double {
            self.factor.saturating_mul(self.factor)
        } else {
            self.factor
        }
    }

    pub fn label(self) -> String {
        self.width
            .map(|w| format!("{w}px"))
            .unwrap_or_else(|| format!("{}x", self.effective()))
    }

    pub fn dimensions(self, (w, h): Dimensions) -> Result<Dimensions> {
        self.validate()?;
        files::validate_size(w, h)?;
        let (width, height) = match self.width {
            Some(width) => (
                width,
                ((u64::from(h) * u64::from(width) + u64::from(w) / 2) / u64::from(w)).max(1) as u32,
            ),
            None => (w * self.effective(), h * self.effective()),
        };
        files::validate_size(width, height)?;
        Ok((width, height))
    }
}

impl Options {
    pub fn validate(&self) -> Result<()> {
        self.scale.validate()?;
        ensure!(
            self.engine.supported(),
            "{} is unavailable on this system",
            self.engine.label()
        );
        ensure!(
            self.adapter.is_none() || self.engine == Engine::Gpu,
            "Select the GPU engine to use a specific adapter"
        );
        ensure!(
            (1..=100).contains(&self.quality),
            "Quality must be between 1 and 100"
        );
        ensure!(
            self.tile_size == 0 || (32..=512).contains(&self.tile_size),
            "Choose automatic tiles or a size from 32 to 512 pixels"
        );
        Ok(())
    }

    pub fn dimensions(&self, source: Dimensions) -> Result<Dimensions> {
        let output = self.scale.dimensions(source)?;
        self.format.validate_size(output.0, output.1)?;
        Ok(output)
    }

    pub fn destination(&self, source: &Path, output: Option<&Path>) -> PathBuf {
        let mut stem = source.file_stem().unwrap_or_default().to_owned();
        stem.push(format!(
            "_upscayl_{}_{}.{}",
            self.scale.label(),
            self.model.id(),
            self.format.extension()
        ));
        output
            .or_else(|| source.parent())
            .unwrap_or(Path::new("."))
            .join(stem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_for_a_specific_gpu_cannot_silently_use_the_cpu() {
        let mut options = Options {
            engine: Engine::Cpu,
            adapter: Some("chosen".into()),
            ..Options::default()
        };
        assert!(options.validate().is_err());
        options.engine = Engine::Gpu;
        assert_eq!(options.validate().is_ok(), Engine::HAS_GPU);
        options.adapter = None;
        options.engine = Engine::CoreMl;
        assert_eq!(options.validate().is_ok(), Engine::HAS_COREML);
    }

    #[test]
    fn double_and_custom_dimensions() {
        let mut scale = Scale {
            factor: 3,
            double: true,
            width: None,
        };
        assert_eq!(scale.dimensions((721, 321)).unwrap(), (6489, 2889));
        scale.width = Some(1024);
        assert!(scale.dimensions((90, 80)).is_err());
        scale.double = false;
        assert_eq!(scale.dimensions((721, 321)).unwrap(), (1024, 456));
        scale.width = Some(1);
        assert_eq!(scale.dimensions((1200, 1)).unwrap(), (1, 1));
    }

    #[test]
    fn rejects_oversized_inputs_before_multiplying() {
        let scale = Scale {
            factor: 16,
            ..Scale::default()
        };
        for input in [(0, 10), (u32::MAX, 2), (6000, 6000), (4096, 1)] {
            assert!(scale.dimensions(input).is_err());
        }
        assert!(
            Scale {
                factor: u32::MAX,
                ..scale
            }
            .dimensions((3, 2))
            .is_err()
        );
        let options = Options {
            format: Format::Webp,
            ..Options::default()
        };
        assert!(options.dimensions((4100, 20)).is_err());
    }

    #[test]
    fn uses_the_input_folder_and_keeps_multi_dot_names() {
        let options = Options::default();
        let path = Path::new("pictures/test.v2.jpg");
        assert_eq!(
            options.destination(path, None),
            Path::new("pictures/test.v2_upscayl_4x_clean.png")
        );
        assert_eq!(
            options.destination(path, Some(Path::new("exports"))),
            Path::new("exports/test.v2_upscayl_4x_clean.png")
        );
    }
}
