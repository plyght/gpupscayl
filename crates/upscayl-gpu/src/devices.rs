use std::collections::HashMap;
use wgpu::{AdapterInfo, Backend, Backends, DeviceType, Limits};

pub(super) const MAX_BUFFER: u64 = 64 << 20;
const SOFTWARE: u8 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Adapter {
    pub id: String,
    pub name: String,
    pub hardware: bool,
}

pub fn adapters() -> Vec<Adapter> {
    candidates().into_iter().map(|(info, _)| info).collect()
}

pub(super) struct Candidate {
    pub handle: wgpu::Adapter,
    pub limits: Limits,
}

pub(super) fn candidates() -> Vec<(Adapter, Candidate)> {
    let backends = wgpu::Instance::enabled_backend_features() & (Backends::VULKAN | Backends::DX12);
    if backends.is_empty() {
        return Vec::new();
    }
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let devices = pollster::block_on(instance.enumerate_adapters(backends));
    identify(devices.into_iter().filter_map(|handle| {
        let available = handle.limits();
        let limits = Limits {
            max_buffer_size: MAX_BUFFER,
            max_storage_buffer_binding_size: MAX_BUFFER,
            max_compute_workgroup_storage_size: 2048,
            max_compute_invocations_per_workgroup: 64,
            max_compute_workgroup_size_x: 64,
            max_compute_workgroup_size_y: 8,
            max_compute_workgroup_size_z: 1,
            max_compute_workgroups_per_dimension: 128,
            ..Limits::downlevel_defaults().using_alignment(available.clone())
        };
        if !handle
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::COMPUTE_SHADERS)
            || !limits.check_limits(&available)
        {
            return None;
        }
        Some((handle.get_info(), Candidate { handle, limits }))
    }))
}

fn priority(info: &AdapterInfo) -> u8 {
    let software = [
        "llvmpipe",
        "lavapipe",
        "softpipe",
        "swiftshader",
        "microsoft basic render",
    ];
    for label in [&info.name, &info.driver, &info.driver_info] {
        let lower = label.to_ascii_lowercase();
        if software.iter().any(|s| lower.contains(s)) {
            return SOFTWARE;
        }
    }
    match info.device_type {
        DeviceType::DiscreteGpu => 0,
        DeviceType::IntegratedGpu => 1,
        DeviceType::VirtualGpu => 2,
        _ => SOFTWARE,
    }
}

fn identify<T>(devices: impl Iterator<Item = (AdapterInfo, T)>) -> Vec<(Adapter, T)> {
    let mut devices: Vec<_> = devices
        .map(|(info, value)| {
            let rank = priority(&info);
            let backend = match info.backend {
                Backend::Vulkan => "Vulkan",
                Backend::Dx12 => "DirectX 12",
                other => other.to_str(),
            };
            let mut id = format!("{}-{:04x}-{:04x}", info.backend, info.vendor, info.device);
            if !info.device_pci_bus_id.is_empty() {
                id.push('-');
                id.push_str(&info.device_pci_bus_id.to_ascii_lowercase());
            }
            let device = info.name.trim();
            let name = match device
                .split_once(" (LLVM ")
                .map_or(device, |(name, _)| name)
            {
                "" | "?" => format!("GPU {:04x}:{:04x} ({backend})", info.vendor, info.device),
                name => format!("{name} ({backend})"),
            };
            let adapter = Adapter {
                id,
                name,
                hardware: rank != SOFTWARE,
            };
            ((rank, info.backend as u8), adapter, info.driver, value)
        })
        .collect();
    devices.sort_by(|(a, left, driver_a, _), (b, right, driver_b, _)| {
        a.cmp(b)
            .then_with(|| left.id.cmp(&right.id))
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| driver_a.cmp(driver_b))
    });
    let mut ids = HashMap::<String, usize>::new();
    let mut names = HashMap::<String, usize>::new();
    devices
        .into_iter()
        .map(|(_, mut adapter, _, value)| {
            let index = ids.entry(adapter.id.clone()).or_default();
            *index += 1;
            if *index > 1 {
                adapter.id.push_str(&format!("-{index}"));
            }
            let number = names.entry(adapter.name.clone()).or_default();
            *number += 1;
            if *number > 1 {
                adapter.name.push_str(&format!(" #{number}"));
            }
            (adapter, value)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(name: &str, kind: DeviceType) -> AdapterInfo {
        let mut info = AdapterInfo::new(kind, Backend::Vulkan);
        info.name = name.to_owned();
        info.vendor = 0x10de;
        info.device = 0x2484;
        info
    }

    #[test]
    fn prefers_discrete_then_integrated_then_virtual_and_excludes_software() {
        let mut software = device("Graphics", DeviceType::DiscreteGpu);
        software.driver_info = "Mesa llvmpipe".to_owned();
        let list = identify(
            [
                (software, 4),
                (device("Intel", DeviceType::IntegratedGpu), 1),
                (device("Google SwiftShader", DeviceType::VirtualGpu), 4),
                (device("Graphics", DeviceType::VirtualGpu), 2),
                (
                    device("Microsoft Basic Render Driver", DeviceType::DiscreteGpu),
                    4,
                ),
                (device("Unknown", DeviceType::Other), 4),
                (device("Software", DeviceType::Cpu), 4),
                (device("NVIDIA GeForce", DeviceType::DiscreteGpu), 0),
            ]
            .into_iter(),
        );
        let ranks = list.iter().map(|(_, rank)| *rank).collect::<Vec<_>>();
        assert_eq!(ranks, [0, 1, 2, 4, 4, 4, 4, 4]);
        assert!(
            list.iter()
                .all(|(entry, kind)| entry.hardware == (*kind < 3))
        );
    }

    #[test]
    fn repeated_models_have_distinct_ids_across_buses_and_backends() {
        let mut first = device("NVIDIA GeForce", DeviceType::DiscreteGpu);
        first.device_pci_bus_id = "0000:01:00.0".to_owned();
        let mut second = first.clone();
        second.device_pci_bus_id = "0000:02:00.0".to_owned();
        let mut dx = first.clone();
        dx.backend = Backend::Dx12;
        let devices = [(second, 2), (dx, 3), (first, 1)];
        let list = identify(devices.clone().into_iter());
        assert_eq!(list, identify(devices.into_iter().rev()));
        assert_eq!(list[0].0.id, "vulkan-10de-2484-0000:01:00.0");
        assert_eq!(list[1].0.id, "vulkan-10de-2484-0000:02:00.0");
        assert_eq!(list[2].0.id, "dx12-10de-2484-0000:01:00.0");
        assert!(list[0].0.name.contains("Vulkan"));
        assert!(list[2].0.name.contains("DirectX 12"));
        assert_ne!(list[0].0.name, list[1].0.name);
    }

    #[test]
    fn identical_adapters_without_bus_ids_are_numbered() {
        let info = device("NVIDIA GeForce", DeviceType::DiscreteGpu);
        let list = identify([(info.clone(), 1), (info, 2)].into_iter());
        assert_eq!(list[0].0.id, "vulkan-10de-2484");
        assert_eq!(list[1].0.id, "vulkan-10de-2484-2");
        assert_ne!(list[0].0.name, list[1].0.name);
    }
}
