/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A self-check runs before the renderer draws, and the device reports later loss.

use crate::surfaces::shared_texture::SharedTextures;
use compositor_renderer::device::{AdapterChoice, GpuDevice, OpenDevice};
use compositor_renderer::wgpu;
use std::ffi::c_void;
use std::sync::mpsc;

#[cfg(target_os = "macos")]
const SOFTWARE_ADAPTER_NEEDS: &str = "Metal has no software adapter";
#[cfg(windows)]
const SOFTWARE_ADAPTER_NEEDS: &str = "Painting without a GPU needs Direct3D 12 and WARP, its software adapter";
#[cfg(not(any(target_os = "macos", windows)))]
const SOFTWARE_ADAPTER_NEEDS: &str =
    "Painting without a GPU needs the Vulkan loader and a Vulkan driver that runs on the CPU, such as lavapipe of Mesa";

/// The software adapter is used if the preferred device does not open or its self-check fails.
pub fn create(
    preferred_device_identity: &[u8],
    use_software_adapter: bool,
    shares_textures: bool,
) -> Option<(GpuDevice, Option<SharedTextures>)> {
    let default_device_identity = default_device_identity();
    let preferred_device_identity = match &default_device_identity {
        Some(identity) if preferred_device_identity.is_empty() => identity,
        _ => preferred_device_identity,
    };
    let is_preferred = |adapter: &wgpu::Adapter| {
        !preferred_device_identity.is_empty() && device_identity(adapter).as_deref() == Some(preferred_device_identity)
    };
    if !use_software_adapter {
        let open: Option<OpenDevice<'_>> = if shares_textures {
            Some(&open_device_that_shares_textures)
        } else {
            None
        };
        let fails = std::env::var("LADYBIRD_WGPU_GPU_FAILS").unwrap_or_default();
        let device = match fails.as_str() {
            "open" => Err("Unable to open the device, as LADYBIRD_WGPU_GPU_FAILS=open".to_string()),
            _ => GpuDevice::create(AdapterChoice::Default(&is_preferred), open),
        }
        .and_then(|device| match fails.as_str() {
            "check" => Err("The self-check failed, as LADYBIRD_WGPU_GPU_FAILS=check".to_string()),
            _ => checked(device),
        });
        match device {
            Ok(device) => {
                // The presentation may be unable to import images from a GPU that runs on the CPU.
                let on_cpu = device.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
                let shared_textures = (shares_textures && !on_cpu)
                    .then(|| SharedTextures::new(&device, is_preferred(&device.adapter)))
                    .flatten();
                return Some((device, shared_textures));
            }
            Err(error) => ak::warnln!(
                "Compositor: The wgpu device on the GPU does not work, so the Compositor paints on the software adapter \
                 with frames in shared memory: {error}"
            ),
        }
    }
    match GpuDevice::create(AdapterChoice::Software, None).and_then(checked) {
        Ok(device) => Some((device, None)),
        Err(error) => {
            ak::warnln!(
                "Compositor: The software wgpu adapter does not work, so Skia paints: {error}. {SOFTWARE_ADAPTER_NEEDS}"
            );
            None
        }
    }
}

/// Gives the device once it passes the self-check, and has the process exit when it is lost after that. Logs the
/// device. A device lost in the check fails the check.
fn checked(device: GpuDevice) -> Result<GpuDevice, String> {
    let wgpu::AdapterInfo {
        name,
        device_type,
        backend,
        driver,
        driver_info,
        ..
    } = device.adapter.get_info();
    device
        .self_check()
        .map_err(|error| format!("The self-check on {name} failed: {error}"))?;
    device.exit_when_lost();
    // Metal names no driver.
    let driver = format!("{driver} {driver_info}");
    let driver = match driver.trim() {
        "" => String::new(),
        driver => format!(", {driver}"),
    };
    ak::warnln!("Compositor: Opened a wgpu device on {name} ({device_type:?}, {backend}{driver})");
    Ok(device)
}

pub struct WorkDoneCalls {
    sender: mpsc::Sender<WorkDoneCall>,
    receiver: mpsc::Receiver<WorkDoneCall>,
}

struct WorkDoneCall {
    callback: unsafe extern "C" fn(*mut c_void),
    argument: *mut c_void,
}

// SAFETY: wgpu runs the callback of `on_submitted_work_done()` on the thread that polls the device or submits work, the
//         main thread of the Compositor, and the callback only sends the call to the receiver, which the main thread
//         reads. The argument is not touched on the way.
unsafe impl Send for WorkDoneCall {}

impl Default for WorkDoneCalls {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self { sender, receiver }
    }
}

impl WorkDoneCalls {
    /// Calls `callback` with `argument` from a later `poll()`, once the GPU is done with the work submitted so far.
    /// # Safety
    /// `callback` must take `argument` on the main thread.
    pub unsafe fn call_when_done(
        &self,
        queue: &wgpu::Queue,
        callback: unsafe extern "C" fn(*mut c_void),
        argument: *mut c_void,
    ) {
        let sender = self.sender.clone();
        let call = WorkDoneCall { callback, argument };
        queue.on_submitted_work_done(move || {
            // The receiver lives as long as the device.
            let _ = sender.send(call);
        });
    }

    pub fn poll(&self, device: &wgpu::Device) {
        if let Err(error) = device.poll(wgpu::PollType::Poll) {
            ak::warnln!("Compositor: Polling the wgpu device failed: {error}");
        }
        while let Ok(call) = self.receiver.try_recv() {
            // SAFETY: C++ gave the callback with an argument it takes on the main thread, which this is.
            unsafe { (call.callback)(call.argument) };
        }
    }
}

/// The Vulkan extensions allow foreign-queue ownership transfers and semaphore sync-file exports where the adapter supports them.
#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "android"))]
fn open_device_that_shares_textures(
    adapter: &wgpu::Adapter,
    descriptor: &wgpu::DeviceDescriptor<'_>,
) -> Option<Result<(wgpu::Device, wgpu::Queue), String>> {
    // SAFETY: Reading the extensions of the adapter leaves it as it was.
    let hal_adapter = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let capabilities = hal_adapter.physical_device_capabilities();
    let mut extensions = Vec::new();
    if capabilities.supports_extension(ash::ext::queue_family_foreign::NAME) {
        extensions.push(ash::ext::queue_family_foreign::NAME);
    }
    if capabilities.properties().api_version >= ash::vk::API_VERSION_1_1
        && capabilities.supports_extension(ash::khr::external_semaphore_fd::NAME)
    {
        extensions.push(ash::khr::external_semaphore_fd::NAME);
    }
    if extensions.is_empty() {
        return None;
    }
    let add_extensions: Box<wgpu::hal::vulkan::CreateDeviceCallback<'_>> = Box::new(move |arguments| {
        arguments.extensions.extend(extensions);
    });
    // SAFETY: The callback only adds extensions that the adapter has, which change nothing that wgpu uses.
    let opened = unsafe {
        hal_adapter.open_with_callback(
            descriptor.required_features,
            &descriptor.required_limits,
            &descriptor.memory_hints,
            Some(add_extensions),
        )
    };
    drop(hal_adapter);
    let opened = match opened {
        Ok(opened) => opened,
        Err(error) => return Some(Err(error.to_string())),
    };
    // SAFETY: The device was opened on this adapter, with the features and limits of the descriptor.
    Some(unsafe { adapter.create_device_from_hal(opened, descriptor) }.map_err(|error| error.to_string()))
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd", target_os = "android")))]
fn open_device_that_shares_textures(
    _: &wgpu::Adapter,
    _: &wgpu::DeviceDescriptor<'_>,
) -> Option<Result<(wgpu::Device, wgpu::Queue), String>> {
    None
}

pub fn log_self_check_in_sandbox(device: &GpuDevice) {
    match device.self_check() {
        Ok(texel) => ak::warnln!("Compositor: The wgpu self-check in the sandbox passed, read back {texel:02x?}"),
        Err(error) => ak::warnln!("Compositor: The wgpu self-check in the sandbox failed: {error}"),
    }
}

/// What `Gfx::gpu_device_identity_of()` gives for the Vulkan device of the adapter: its device UUID, then its driver UUID.
#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "android"))]
fn device_identity(adapter: &wgpu::Adapter) -> Option<Vec<u8>> {
    // SAFETY: Reading the properties of the physical device leaves the adapter as it was.
    let adapter = unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }?;
    let instance = adapter.shared_instance();
    if instance.instance_api_version() < ash::vk::API_VERSION_1_1 {
        return None;
    }
    let mut id_properties = ash::vk::PhysicalDeviceIDProperties::default();
    let mut properties = ash::vk::PhysicalDeviceProperties2::default().push_next(&mut id_properties);
    // SAFETY: The physical device belongs to the instance, whose version has vkGetPhysicalDeviceProperties2().
    unsafe {
        instance
            .raw_instance()
            .get_physical_device_properties2(adapter.raw_physical_device(), &mut properties);
    }
    Some([id_properties.device_uuid, id_properties.driver_uuid].concat())
}

#[cfg(target_os = "macos")]
fn device_identity(adapter: &wgpu::Adapter) -> Option<Vec<u8>> {
    use objc2_metal::MTLDevice;
    // SAFETY: Reading the registry ID of the device leaves the adapter as it was.
    let adapter = unsafe { adapter.as_hal::<wgpu::hal::api::Metal>() }?;
    Some(adapter.raw_device().registryID().to_ne_bytes().to_vec())
}

/// The DXGI adapter's LUID, packed into 64 bits as `Gfx::Direct3DContext::adapter_luid()` packs it.
#[cfg(windows)]
fn device_identity(adapter: &wgpu::Adapter) -> Option<Vec<u8>> {
    // SAFETY: Reading the description of the adapter leaves it as it was.
    let adapter = unsafe { adapter.as_hal::<wgpu::hal::api::Dx12>() }?;
    // SAFETY: The adapter lives as long as the guard.
    let luid = unsafe { adapter.raw_adapter().GetDesc1() }.ok()?.AdapterLuid;
    let luid = (u64::from(luid.HighPart.cast_unsigned()) << 32) | u64::from(luid.LowPart);
    Some(luid.to_ne_bytes().to_vec())
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "android",
    target_os = "macos",
    windows
)))]
fn device_identity(_: &wgpu::Adapter) -> Option<Vec<u8>> {
    None
}

/// The default device of the system, which is preferred where the presentation names none.
#[cfg(target_os = "macos")]
fn default_device_identity() -> Option<Vec<u8>> {
    use objc2_metal::MTLDevice;
    objc2_metal::MTLCreateSystemDefaultDevice().map(|device| device.registryID().to_ne_bytes().to_vec())
}

#[cfg(not(target_os = "macos"))]
fn default_device_identity() -> Option<Vec<u8>> {
    None
}
