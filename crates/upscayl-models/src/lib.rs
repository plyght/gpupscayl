use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    borrow::Cow,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tempfile::NamedTempFile;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Model {
    Photo,
    Detail,
    Anime,
    Illustration,
    #[default]
    Clean,
    Fast,
    Custom(PathBuf),
}

pub const MODELS: [Model; 6] = [
    Model::Clean,
    Model::Fast,
    Model::Photo,
    Model::Detail,
    Model::Anime,
    Model::Illustration,
];

pub fn variants() -> impl Iterator<Item = (Model, bool)> {
    MODELS
        .into_iter()
        .flat_map(|m| [(m.clone(), false), (m, true)])
        .filter(|(m, small)| !small || m.artifact(true).is_some_and(|f| f.scale == 2))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub filename: &'static str,
    pub bytes: u64,
    pub scale: u32,
    source: Source,
    digest: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    LocalSr(&'static str),
    Pulse(&'static str),
}

impl Model {
    pub fn title(&self) -> Cow<'_, str> {
        match self {
            Self::Photo => "Photo S".into(),
            Self::Detail => "Photo M".into(),
            Self::Anime => "Anime S".into(),
            Self::Illustration => "Illustration S".into(),
            Self::Clean => "PULSE Clean".into(),
            Self::Fast => "PULSE Fast".into(),
            Self::Custom(path) => path.file_stem().unwrap_or_default().to_string_lossy(),
        }
    }

    pub fn id(&self) -> &'static str {
        match self {
            Self::Photo => "photo",
            Self::Detail => "detail",
            Self::Anime => "anime",
            Self::Illustration => "illustration",
            Self::Clean => "clean",
            Self::Fast => "fast",
            Self::Custom(_) => "custom",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            Self::Photo => "Everyday photos and web images",
            Self::Detail => "Compressed JPEGs and fine textures",
            Self::Anime => "Animation and cartoons",
            Self::Illustration => "Prints, line art and flat colors",
            Self::Clean => "Clean photos and sharp edges",
            Self::Fast => "Quick enlargements and batches",
            Self::Custom(_) => "Local PULSE weights",
        }
    }

    pub fn website(&self) -> Option<&'static str> {
        match self {
            Self::Clean | Self::Fast => Some("https://huggingface.co/Phips/PULSE"),
            Self::Custom(_) => None,
            _ => Some("https://github.com/HerRei/localsr-models"),
        }
    }

    pub fn artifact(&self, small: bool) -> Option<Artifact> {
        use Source::*;
        let (filename, source, scale, bytes, digest) = match self {
            Self::Photo => (
                "4xLocalSRPhoto_PULSE-64x8.safetensors",
                LocalSr("v1"),
                4,
                2479984,
                "73e4b540753cbe8ba2897cef2c6c3e8e51436835fa6c67217a997c3e1b13ea17",
            ),
            Self::Detail => (
                "4xLocalSRPhoto_PULSE-96x12.safetensors",
                LocalSr("v1"),
                4,
                8142848,
                "5446207377284658a3c306dd5eac0aa2662f4f9344ee10f59ea3ab4ec67c18c1",
            ),
            Self::Anime => (
                "4xLocalSRAnime_PULSE-64x8.safetensors",
                LocalSr("v2"),
                4,
                2480144,
                "ed1e2362b26ac17daa45fcf38b4dbe6681140692eace712e0a0e32debc62212a",
            ),
            Self::Illustration => (
                "4xLocalSRIllustration_PULSE-64x8.safetensors",
                LocalSr("v2"),
                4,
                2480120,
                "841e1355950dee94b32d2bd1eb1d43e424f95f14ab4ce368987a6114b2d3630a",
            ),
            Self::Clean if small => (
                "2x_pulse.safetensors",
                Pulse("pulse"),
                2,
                1354856,
                "3fd891ff8113ac7caf43de985a2759d915d3a6626d50e1db04bc55865e5b5e13",
            ),
            Self::Clean => (
                "4x_pulse.safetensors",
                Pulse("pulse"),
                4,
                1417208,
                "15ac6f2b958b016ad26f1a55700b6530ceeeb08feea920fdf6385029176f2980",
            ),
            Self::Fast if small => (
                "2x_pulse_fast.safetensors",
                Pulse("pulse_fast"),
                2,
                608920,
                "2957d4af0069001509ad3222a3dfbad97290b120a40916221d3cc6547097c4b4",
            ),
            Self::Fast => (
                "4x_pulse_fast.safetensors",
                Pulse("pulse_fast"),
                4,
                650536,
                "fa9e477807eb65c7340aeadbee374213853eb3c2fe06210898bae910e6f654a8",
            ),
            Self::Custom(_) => return None,
        };
        Some(Artifact {
            filename,
            source,
            scale,
            bytes,
            digest,
        })
    }

    pub fn path(&self, root: &Path, small: bool) -> PathBuf {
        match self {
            Self::Custom(path) => path.clone(),
            _ => root.join(self.artifact(small).unwrap().filename),
        }
    }

    pub fn available(&self, root: &Path, small: bool) -> bool {
        let path = self.path(root, small);
        self.artifact(small)
            .map_or_else(|| path.is_file(), |file| file.verify(&path).is_ok())
    }

    pub fn prepare(
        &self,
        root: &Path,
        small: bool,
        download: bool,
        cancel: &AtomicBool,
        mut progress: impl FnMut(f32),
    ) -> Result<PathBuf> {
        let path = self.path(root, small);
        if let Some(file) = self.artifact(small) {
            if let Err(error) = file.verify(&path) {
                if !download && path.exists() {
                    return Err(error).with_context(|| {
                        format!(
                            "Cannot verify {}. Remove the damaged file and install {} again",
                            path.display(),
                            self.title()
                        )
                    });
                }
                ensure!(
                    download,
                    "Install {} first or place {} in {}",
                    self.title(),
                    file.filename,
                    root.display()
                );
                file.download(root, cancel, &mut progress)
                    .with_context(|| {
                        format!(
                            "Could not install {}. For offline use, place {} in {}",
                            self.title(),
                            file.filename,
                            root.display()
                        )
                    })?;
            }
        } else {
            ensure!(
                path.is_file(),
                "Model file is missing at {}",
                path.display()
            );
        }
        Ok(path)
    }
}

impl Artifact {
    pub fn url(&self) -> String {
        match self.source {
            Source::LocalSr(tag) => format!(
                "https://github.com/HerRei/localsr-models/releases/download/{tag}/{}",
                self.filename
            ),
            Source::Pulse(model) => format!(
                "https://huggingface.co/Phips/PULSE/resolve/88198f08a21166c9b934cdca4760eaf1a250cb9d/models/{model}/{}x_pretrain.safetensors",
                self.scale
            ),
        }
    }

    pub fn size_label(&self) -> String {
        if self.bytes < 1_000_000 {
            format!("{} KB", self.bytes.div_ceil(1000))
        } else {
            format!("{:.1} MB", self.bytes as f64 / 1_000_000.)
        }
    }

    fn verify(&self, path: &Path) -> Result<()> {
        ensure!(path.is_file(), "Model file is missing");
        let mut file = fs::File::open(path)?;
        ensure!(
            file.metadata()?.len() == self.bytes,
            "Unexpected model size"
        );
        let mut digest = Sha256::new();
        std::io::copy(&mut file, &mut digest)?;
        ensure!(
            format!("{:x}", digest.finalize()) == self.digest,
            "Model integrity check failed"
        );
        Ok(())
    }

    fn download(
        &self,
        root: &Path,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<()> {
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        fs::create_dir_all(root)?;
        let agent = ureq::Agent::config_builder()
            .tls_config(
                TlsConfig::builder()
                    .provider(TlsProvider::NativeTls)
                    .root_certs(RootCerts::PlatformVerifier)
                    .build(),
            )
            .timeout_connect(Some(Duration::from_secs(12)))
            .timeout_global(Some(Duration::from_secs(120)))
            .https_only(true)
            .build()
            .new_agent();
        let mut response = agent.get(self.url()).call()?;
        self.receive(root, response.body_mut().as_reader(), cancel, progress)
    }

    fn receive(
        &self,
        root: &Path,
        mut reader: impl Read,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(f32),
    ) -> Result<()> {
        let mut temp = NamedTempFile::new_in(root)?;
        let mut buffer = [0; 64 * 1024];
        let mut total = 0;
        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("Cancelled");
            }
            let n = reader.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            ensure!(
                total <= self.bytes,
                "Server returned more bytes than expected"
            );
            temp.write_all(&buffer[..n])?;
            progress(total as f32 / self.bytes as f32);
        }
        temp.flush()?;
        self.verify(temp.path())?;
        ensure!(!cancel.load(Ordering::Relaxed), "Cancelled");
        temp.persist(root.join(self.filename))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_pinned_files_and_distinct_ids() {
        let mut ids = std::collections::HashSet::new();
        let mut files = std::collections::HashSet::new();
        for model in MODELS {
            assert!(ids.insert(model.id()));
            for small in [true, false] {
                let file = model.artifact(small).unwrap();
                assert!(file.url().starts_with("https://"));
                assert_eq!(file.digest.len(), 64);
                assert!(file.digest.bytes().all(|c| c.is_ascii_hexdigit()));
                assert!(file.bytes < 9_000_000);
                assert_eq!(Path::new(file.filename).components().count(), 1);
                files.insert(file.filename);
            }
        }
        assert_eq!(files.len(), 8);
        assert_eq!(variants().count(), files.len());
        for (m, small) in variants() {
            assert!(files.remove(m.artifact(small).unwrap().filename));
        }
    }

    #[test]
    fn invalid_and_cancelled_downloads_leave_files_intact() {
        let dir = tempfile::tempdir().unwrap();
        let file = Model::Fast.artifact(true).unwrap();
        let target = dir.path().join(file.filename);
        fs::write(&target, b"original").unwrap();
        for (limit, interrupted) in [
            (3, false),
            (file.bytes, false),
            (file.bytes + 1, false),
            (file.bytes, true),
        ] {
            let cancel = AtomicBool::new(interrupted);
            assert!(
                file.receive(
                    dir.path(),
                    std::io::repeat(0).take(limit),
                    &cancel,
                    &mut |_| {}
                )
                .is_err()
            );
            assert_eq!(fs::read(&target).unwrap(), b"original");
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn offline_mode_never_fetches_missing_weights() {
        let dir = tempfile::tempdir().unwrap();
        let result =
            Model::Photo.prepare(dir.path(), false, false, &AtomicBool::new(false), |_| {});
        assert!(result.is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn an_invalid_cached_file_is_never_used_or_replaced_offline() {
        let dir = tempfile::tempdir().unwrap();
        let model = Model::Fast;
        let path = model.path(dir.path(), true);
        let bytes = vec![0; model.artifact(true).unwrap().bytes as usize];
        fs::write(&path, &bytes).unwrap();
        assert!(!model.available(dir.path(), true));
        let error = model
            .prepare(dir.path(), true, false, &AtomicBool::new(false), |_| {})
            .unwrap_err();
        assert!(error.to_string().contains("Cannot verify"));
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}
