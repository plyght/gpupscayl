use crate::devices::{MAX_BUFFER, candidates};
use anyhow::{Context, Result, bail, ensure};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use wgpu::{Buffer, BufferUsages, ComputePipeline};

pub(super) struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub name: String,
    error: Arc<OnceLock<String>>,
}

impl Gpu {
    pub fn open(allow_software: bool, selected: Option<&str>) -> Result<Option<Self>> {
        let mut failure = None;
        for (info, candidate) in candidates() {
            if selected.is_some_and(|id| id != info.id) {
                continue;
            }
            if !allow_software && !info.hardware {
                ensure!(
                    selected.is_none(),
                    "{} is a software adapter. Choose a hardware GPU or allow software adapters.",
                    info.name
                );
                continue;
            }
            let request = candidate.handle.request_device(&wgpu::DeviceDescriptor {
                label: Some("Upscayl PULSE"),
                required_limits: candidate.limits,
                ..Default::default()
            });
            let (device, queue) = match pollster::block_on(request) {
                Ok(pair) => pair,
                Err(error) => {
                    failure = Some((info.name, error));
                    continue;
                }
            };
            let error = Arc::new(OnceLock::new());
            let uncaptured = error.clone();
            device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
                let _ = uncaptured.set(e.to_string());
            }));
            let lost = error.clone();
            device.set_device_lost_callback(move |_, reason| {
                let _ = lost.set(format!("GPU lost connection: {reason}"));
            });
            return Ok(Some(Self {
                device,
                queue,
                name: info.name,
                error,
            }));
        }
        if let Some((name, error)) = failure {
            return Err(error).with_context(|| format!("Cannot open {name} for PULSE"));
        }
        if let Some(id) = selected {
            bail!(
                "GPU adapter {id:?} is unavailable. Select an available adapter or use Automatic."
            );
        }
        Ok(None)
    }

    pub fn check(&self) -> Result<()> {
        if let Some(message) = self.error.get() {
            bail!("{}: {message}", self.name);
        }
        Ok(())
    }

    pub fn buffer(&self, label: &str, len: u32, usage: BufferUsages) -> Result<Buffer> {
        let size = u64::from(len) * 4;
        ensure!((4..=MAX_BUFFER).contains(&size), "Invalid GPU buffer size");
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage,
            mapped_at_creation: false,
        });
        self.check()?;
        Ok(buffer)
    }

    pub fn upload<T: bytemuck::Pod>(
        &self,
        label: &str,
        values: &[T],
        usage: BufferUsages,
    ) -> Result<Buffer> {
        let data = bytemuck::cast_slice(values);
        let buffer = self.buffer(
            label,
            (data.len() / 4).try_into()?,
            usage | BufferUsages::COPY_DST,
        )?;
        self.queue.write_buffer(&buffer, 0, data);
        self.check()?;
        Ok(buffer)
    }

    pub fn read(
        &self,
        encoder: wgpu::CommandEncoder,
        staging: &Buffer,
        cancel: &AtomicBool,
    ) -> Result<Vec<f32>> {
        let submission = self.queue.submit([encoder.finish()]);
        self.check()?;
        let (sender, receiver) = mpsc::sync_channel(1);
        staging.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = sender.send(result);
        });
        let start = Instant::now();
        loop {
            self.check()?;
            ensure!(!cancel.load(Ordering::Relaxed), "Upscaling cancelled");
            match self.device.poll(wgpu::PollType::Wait {
                submission_index: Some(submission.clone()),
                timeout: Some(Duration::from_millis(25)),
            }) {
                Ok(_) => break,
                Err(wgpu::PollError::Timeout) if start.elapsed() < Duration::from_secs(60) => {}
                Err(error) => return Err(error).context("Waiting for PULSE on GPU"),
            }
        }
        self.check()?;
        receiver.recv_timeout(Duration::from_secs(1))??;
        let view = staging.get_mapped_range(..)?;
        let result = bytemuck::try_cast_slice(&view)
            .map_err(|_| anyhow::anyhow!("Unaligned PULSE GPU output"))?
            .to_vec();
        drop(view);
        staging.unmap();
        Ok(result)
    }
}

pub(super) struct Dispatch<'a> {
    pipeline: &'a ComputePipeline,
    bindings: wgpu::BindGroup,
    groups: [u32; 3],
}

impl<'a> Dispatch<'a> {
    pub fn new<const N: usize>(
        gpu: &Gpu,
        pipeline: &'a ComputePipeline,
        buffers: [(u32, &Buffer); N],
        groups: [u32; 3],
    ) -> Result<Self> {
        let bindings = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &buffers.map(|(binding, buffer)| wgpu::BindGroupEntry {
                binding,
                resource: buffer.as_entire_binding(),
            }),
        });
        gpu.check()?;
        Ok(Self {
            pipeline,
            bindings,
            groups,
        })
    }

    pub fn encode(&self, pass: &mut wgpu::ComputePass<'_>) {
        pass.set_pipeline(self.pipeline);
        pass.set_bind_group(0, &self.bindings, &[]);
        let [x, y, z] = self.groups;
        pass.dispatch_workgroups(x, y, z);
    }
}
