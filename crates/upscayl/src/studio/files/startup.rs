use super::*;
use async_channel::Receiver;

pub(crate) struct Launch {
    paths: Vec<PathBuf>,
    first: Option<Receiver<First>>,
}

struct First {
    path: PathBuf,
    image: Receiver<Result<Preview>>,
    cancel: Arc<AtomicBool>,
}

impl Launch {
    pub(crate) fn new(paths: Vec<PathBuf>) -> Self {
        let first = match paths.as_slice() {
            [path] => Self::start(path.clone()),
            _ => None,
        };
        Self { paths, first }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    fn start(path: PathBuf) -> Option<Receiver<First>> {
        let (send, receive) = async_channel::bounded(1);
        std::thread::Builder::new()
            .name("Open first image".into())
            .spawn(move || {
                if !path.is_file() {
                    return;
                }
                let Ok((mut paths, false)) = io::scan(&[path], false) else {
                    return;
                };
                let Some(path) = paths.pop() else {
                    return;
                };
                let cancel = Arc::new(AtomicBool::new(false));
                let (tx, image) = async_channel::bounded(1);
                let first = First {
                    path: path.clone(),
                    image,
                    cancel: cancel.clone(),
                };
                if send.try_send(first).is_ok() {
                    let _ = tx.try_send(preview(&request(path), &cancel));
                }
            })
            .ok()?;
        Some(receive)
    }

    pub(in crate::studio) fn open(self, studio: &mut Studio, cx: &mut Context<Studio>) {
        let Some(first) = self.first.and_then(|rx| rx.try_recv().ok()) else {
            studio.import(self.paths, false, cx);
            return;
        };
        let First {
            path,
            image,
            cancel,
        } = first;
        let entry = Entry::new(path.clone());
        if entry.is_import(&studio.paths) {
            studio.import_count += 1;
        } else {
            studio.prefs.remember(&path);
        }
        studio.entries.push(entry);
        studio.revisions += 1;
        let request = request(path);
        if let Ok(result) = image.try_recv() {
            studio.apply_preview(request, result, cx);
        } else {
            studio.previews.active[0] = Some(Active {
                target: Target::Source,
                cancel,
            });
            cx.spawn(async move |this, cx| {
                let result = image
                    .recv()
                    .await
                    .context("Image reader stopped")
                    .and_then(|v| v);
                let _ = this.update(cx, |s, cx| {
                    if let Some(active) = s.previews.active[0].take()
                        && !active.cancel.load(Ordering::Relaxed)
                    {
                        s.apply_preview(request, result, cx);
                    }
                    s.pump_previews(cx);
                });
            })
            .detach();
        }
        studio.changed(cx);
    }
}

fn request(path: PathBuf) -> Request {
    Request {
        path,
        index: 0,
        target: Target::Source,
        needs_thumb: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn only_single_supported_files_are_started_early() {
        let dir = tempdir().unwrap();
        let folder = dir.path().to_owned();
        let path = folder.join("photo.jpg");
        std::fs::write(&path, include_bytes!("../../../assets/alpine-lake.jpg")).unwrap();
        assert!(Launch::new(vec![]).first.is_none());
        assert!(
            Launch::new(vec![path.clone(), path.clone()])
                .first
                .is_none()
        );
        assert!(
            Launch::start(folder.clone())
                .unwrap()
                .recv_blocking()
                .is_err()
        );
        let unsupported = folder.join("readme.txt");
        std::fs::write(&unsupported, "text").unwrap();
        assert!(Launch::start(unsupported).unwrap().recv_blocking().is_err());
        let first = Launch::start(path.clone())
            .unwrap()
            .recv_blocking()
            .unwrap();
        assert_eq!(first.path, path.canonicalize().unwrap());
        let loaded = first.image.recv_blocking().unwrap().unwrap();
        assert_eq!(loaded.size, (480, 320));
        assert!(loaded.thumb.is_some());
        assert!(!loaded.transparent);
    }

    #[test]
    fn decode_errors_are_delivered_with_the_selected_path() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("missing-data.jpg");
        std::fs::write(&path, b"").unwrap();
        let first = Launch::start(path.clone())
            .unwrap()
            .recv_blocking()
            .unwrap();
        assert_eq!(first.path, path.canonicalize().unwrap());
        assert!(first.image.recv_blocking().unwrap().is_err());
    }
}
