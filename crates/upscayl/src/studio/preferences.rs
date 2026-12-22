use super::*;
use std::sync::Mutex;

#[derive(Clone)]
struct Write {
    path: Arc<PathBuf>,
    sequence: u64,
    committed: Arc<Mutex<u64>>,
    prefs: Arc<Preferences>,
}

impl Write {
    fn commit(&self) -> anyhow::Result<()> {
        let mut committed = self.committed.lock().unwrap_or_else(|e| e.into_inner());
        if *committed < self.sequence {
            self.prefs.save(&self.path)?;
            *committed = self.sequence;
        }
        Ok(())
    }
}

pub(super) struct Saves {
    latest: Write,
    task: Option<gpui::Task<()>>,
    failed: bool,
}

impl Saves {
    pub fn new(path: PathBuf, prefs: Preferences) -> Self {
        Self {
            latest: Write {
                path: Arc::new(path),
                sequence: 0,
                committed: Arc::default(),
                prefs: Arc::new(prefs),
            },
            task: None,
            failed: false,
        }
    }

    pub fn queue(&mut self, prefs: &Preferences, cx: &mut Context<Studio>) {
        if !self.failed && *self.latest.prefs == *prefs {
            return;
        }
        self.latest.prefs = Arc::new(prefs.clone());
        self.latest.sequence += 1;
        self.failed = false;
        let request = self.latest.clone();
        let delay = cx.background_executor().timer(Duration::from_millis(120));
        self.task = Some(cx.spawn(async move |editor, cx| {
            delay.await;
            let version = request.sequence;
            let result = cx
                .background_executor()
                .spawn(async move { request.commit() })
                .await;
            if let Err(error) = result {
                let _ = editor.update(cx, |s, cx| {
                    if s.saves.latest.sequence == version {
                        s.saves.failed = true;
                        s.toast(format!("Could not save preferences. {error}"), cx);
                    }
                });
            }
        }));
    }

    pub fn flush(&self) {
        if let Err(e) = self.latest.commit() {
            eprintln!("Could not save preferences. {e:#}");
        }
    }
}

impl Drop for Saves {
    fn drop(&mut self) {
        self.flush();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obsolete_writes_cannot_replace_newer_values() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("settings.json");
        let mut queue = Saves::new(file.clone(), Preferences::default());
        queue.flush();
        assert!(!file.exists());
        queue.latest.sequence = 1;
        let old = queue.latest.clone();
        queue.latest.sequence = 2;
        Arc::make_mut(&mut queue.latest.prefs).lens_size = 403;
        queue.flush();
        old.commit().unwrap();
        assert_eq!(Preferences::load(&file).unwrap().lens_size, 403);
        Arc::make_mut(&mut queue.latest.prefs).lens_size = 138;
        queue.latest.sequence = 3;
        drop(queue);
        assert_eq!(Preferences::load(&file).unwrap().lens_size, 138);
    }
}
