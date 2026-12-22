use crate::export::{graph, serialize};
use anyhow::{Context, Result, ensure};
use coreml_proto::proto::Model;
use std::sync::atomic::{AtomicBool, Ordering};
use upscayl_inference::Pulse;

pub(super) struct Session<T> {
    pub scale: u32,
    pub overlap: u32,
    graph: Model,
    active: Option<((u32, u32), T)>,
}

impl<T> Session<T> {
    pub fn new(pulse: Pulse) -> Self {
        Self {
            scale: pulse.scale,
            overlap: pulse.overlap().max(32),
            graph: graph(pulse),
            active: None,
        }
    }

    pub fn with_model<R>(
        &mut self,
        size: (u32, u32),
        cancel: &AtomicBool,
        load: impl FnOnce(Vec<u8>) -> Result<T>,
        predict: impl FnOnce(&T) -> Result<R>,
    ) -> Result<R> {
        ensure!(!cancel.load(Ordering::Relaxed), "Upscaling cancelled");
        if self.active.as_ref().is_none_or(|(shape, _)| *shape != size) {
            self.active = None;
            let spec = serialize(&mut self.graph, self.scale, size.0, size.1)?;
            ensure!(!cancel.load(Ordering::Relaxed), "Upscaling cancelled");
            let model = load(spec)?;
            ensure!(!cancel.load(Ordering::Relaxed), "Upscaling cancelled");
            self.active = Some((size, model));
        }
        let (_, model) = self
            .active
            .as_ref()
            .context("Core ML model was not loaded")?;
        let result = predict(model);
        if result.is_err() {
            self.active = None;
        }
        result
    }
}
