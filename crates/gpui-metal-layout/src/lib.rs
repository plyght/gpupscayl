mod layout;

use anyhow::{Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub enum Language {
    #[default]
    C,
}

#[derive(Default)]
pub struct ExportConfig {
    pub include: Vec<String>,
}

#[derive(Default)]
pub struct EnumConfig {
    pub prefix_with_name: bool,
}

#[derive(Default)]
pub struct Config {
    pub include_guard: Option<String>,
    pub language: Language,
    pub no_includes: bool,
    pub export: ExportConfig,
    pub enumeration: EnumConfig,
}

#[derive(Default)]
pub struct Builder {
    paths: Vec<PathBuf>,
    config: Config,
}

impl Builder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_src(mut self, path: impl AsRef<Path>) -> Self {
        self.paths.push(path.as_ref().to_owned());
        self
    }

    pub fn with_config(mut self, config: Config) -> Self {
        self.config = config;
        self
    }

    pub fn generate(self) -> Result<Bindings> {
        let files = self
            .paths
            .iter()
            .map(|path| {
                let source = fs::read_to_string(path)
                    .with_context(|| format!("Cannot read {}", path.display()))?;
                syn::parse_file(&source).with_context(|| format!("Cannot parse {}", path.display()))
            })
            .collect::<Result<Vec<_>>>()?;
        layout::generate(&self.config, &files).map(Bindings)
    }
}

pub struct Bindings(String);

impl Bindings {
    pub fn write_to_file(&self, path: impl AsRef<Path>) -> bool {
        let path = path.as_ref();
        if fs::read(path).is_ok_and(|bytes| bytes == self.0.as_bytes()) {
            return false;
        }
        fs::write(path, &self.0)
            .unwrap_or_else(|err| panic!("Cannot write {}: {err}", path.display()));
        true
    }
}

#[cfg(test)]
mod tests;
