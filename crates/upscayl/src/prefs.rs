use anyhow::{Context, Result};
use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;
use upscayl_core::Options;
use upscayl_models::Model;

pub const SAMPLE: &[u8] = include_bytes!("../assets/alpine-lake.jpg");

#[derive(Clone)]
pub struct Paths {
    pub models: PathBuf,
    pub settings: PathBuf,
    pub pictures: PathBuf,
    pub inbox: PathBuf,
}

impl Paths {
    pub fn new(models: Option<PathBuf>) -> Result<Self> {
        let project = ProjectDirs::from("org", "upscayl", "Upscayl GPUI")
            .context("Home folder unavailable")?;
        let user = UserDirs::new().context("Cannot find your pictures folder")?;
        Ok(Self {
            models: models
                .or_else(|| std::env::var_os("UPSCAYL_MODELS_DIR").map(PathBuf::from))
                .unwrap_or_else(|| project.data_local_dir().join("models")),
            settings: project.config_dir().join("settings.json"),
            pictures: user
                .picture_dir()
                .map(Path::to_owned)
                .unwrap_or_else(|| user.home_dir().join("Pictures")),
            inbox: project.data_local_dir().join("imports"),
        })
    }

    pub fn sample(&self) -> Result<PathBuf> {
        fs::create_dir_all(&self.inbox)?;
        let path = self.inbox.join("Alpine Lake.jpg");
        if !path.exists() {
            let mut temp = NamedTempFile::new_in(&self.inbox)?;
            temp.write_all(SAMPLE)?;
            temp.persist_noclobber(&path)?;
        }
        Ok(path)
    }

    pub fn pasted(&self, bytes: &[u8], extension: &str) -> Result<tempfile::TempPath> {
        fs::create_dir_all(&self.inbox)?;
        let mut temp = tempfile::Builder::new()
            .prefix("Clipboard-")
            .suffix(&format!(".{extension}"))
            .tempfile_in(&self.inbox)?;
        temp.write_all(bytes)?;
        Ok(temp.into_temp_path())
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Appearance {
    System,
    #[default]
    Dark,
    Light,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Compare {
    #[default]
    Split,
    Lens,
    SideBySide,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub options: Options,
    pub appearance: Appearance,
    pub compare: Compare,
    pub lens_size: u32,
    pub remember_output: bool,
    pub output: Option<PathBuf>,
    pub recursive: bool,
    pub show_sidebar: bool,
    pub show_labels: bool,
    pub custom_models: Vec<PathBuf>,
    pub notifications: bool,
    pub recent: Vec<PathBuf>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            options: Options::default(),
            appearance: Appearance::default(),
            compare: Compare::default(),
            lens_size: 216,
            remember_output: false,
            output: None,
            recursive: false,
            show_sidebar: true,
            show_labels: true,
            custom_models: vec![],
            notifications: true,
            recent: vec![],
        }
    }
}

impl Preferences {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let mut prefs: Self = serde_json::from_slice(&fs::read(path)?)?;
        if !prefs.options.engine.supported() {
            prefs.options.engine = upscayl_core::Engine::Auto;
            prefs.options.adapter = None;
        }
        prefs.options.validate()?;
        prefs.lens_size = prefs.lens_size.clamp(96, 420);
        prefs.custom_models.truncate(64);
        prefs.recent.truncate(18);
        if !prefs.remember_output {
            prefs.output = None;
        }
        if let Model::Custom(model) = &prefs.options.model
            && !prefs.custom_models.contains(model)
        {
            prefs.options.model = Model::default();
        }
        Ok(prefs)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let dir = path.parent().context("Missing settings folder")?;
        fs::create_dir_all(dir)?;
        let mut temp = NamedTempFile::new_in(dir)?;
        let mut prefs = self.clone();
        if !prefs.remember_output {
            prefs.output = None;
        }
        serde_json::to_writer_pretty(&mut temp, &prefs)?;
        temp.flush()?;
        temp.persist(path)?;
        Ok(())
    }

    pub fn remember(&mut self, path: &Path) {
        self.recent.retain(|p| p != path);
        self.recent.insert(0, path.to_owned());
        self.recent.truncate(18);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pasted_images_are_deleted_on_release() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths {
            models: dir.path().join("models"),
            settings: dir.path().join("prefs.json"),
            pictures: dir.path().join("Pictures"),
            inbox: dir.path().join("imports"),
        };
        let temp = paths.pasted(b"clipboard", "png").unwrap();
        let path = temp.to_path_buf();
        assert_eq!(fs::read(&path).unwrap(), b"clipboard");
        drop(temp);
        assert!(!path.exists());
    }

    #[test]
    fn output_memory_is_opt_in_and_recents_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("prefs.json");
        let mut prefs = Preferences {
            output: Some(dir.path().to_owned()),
            ..Preferences::default()
        };
        for i in 0..40 {
            prefs.remember(Path::new(&format!("{i}.png")));
        }
        prefs.remember(Path::new("35.png"));
        prefs.save(&path).unwrap();
        let saved = Preferences::load(&path).unwrap();
        assert_eq!(saved.output, None);
        assert_eq!(saved.recent.len(), 18);
        assert_eq!(saved.recent[0], Path::new("35.png"));
        prefs.remember_output = true;
        prefs.save(&path).unwrap();
        assert_eq!(Preferences::load(&path).unwrap().output, prefs.output);
    }
}
