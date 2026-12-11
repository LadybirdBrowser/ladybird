/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The renderer wraps backing stores and decoder planes without owning their native allocations. Vulkan uses separate
//! command buffers to transfer ownership and keeps the GENERAL layout that wgpu tracks. Metal shares IOSurfaces. Direct3D
//! presents shared textures in the COMMON state on the same adapter.

#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "android"))]
pub use vulkan::{
    FrameSignal, SharedTexture, SharedTextures, acquire_video_planes, vulkan_device_of_video_frames, wrap_video_plane,
};

#[cfg(target_os = "macos")]
pub use metal::{FrameSignal, SharedTexture, SharedTextures, metal_device_of, wrap_video_plane};

#[cfg(windows)]
pub use dx12::{FrameSignal, SharedTexture, SharedTextures};

#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "android",
    target_os = "macos",
    windows
)))]
pub use unsupported::{FrameSignal, SharedTexture, SharedTextures};

/// A file that becomes readable once the GPU is done with the submission of a frame. Its owner closes it.
#[cfg(unix)]
pub type WorkDoneFile = std::os::fd::OwnedFd;
#[cfg(not(unix))]
pub type WorkDoneFile = std::convert::Infallible;

/// Gives up the file as a raw file descriptor, which the receiver then closes, or -1 where there is no file.
#[cfg(unix)]
pub fn into_raw_file_descriptor(file: Option<WorkDoneFile>) -> i32 {
    file.map_or(-1, std::os::fd::IntoRawFd::into_raw_fd)
}

#[cfg(not(unix))]
pub fn into_raw_file_descriptor(file: Option<WorkDoneFile>) -> i32 {
    file.map_or(-1, |never| match never {})
}

#[cfg(any(target_os = "linux", target_os = "freebsd", target_os = "android"))]
mod vulkan {
    use super::WorkDoneFile;
    use crate::backing_stores::RendererImage;
    use crate::ffi::FfiRendererVulkanDevice;
    use ash::vk::{self, Handle};
    use compositor_renderer::device::GpuDevice;
    use compositor_renderer::{Renderer, TEXTURE_FORMAT, Texture, wgpu};
    use libgfx_rust::IntSize;
    use std::cell::Cell;
    use std::ffi::CStr;
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::task::{Context, Poll, Waker};

    const SYNC_FILE: vk::ExternalSemaphoreHandleTypeFlags = vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD;

    /// The state of a texture, as wgpu tracks it, whose layout is the general one: read as a resource and as the source
    /// of a copy.
    const GENERAL_LAYOUT_STATE: wgpu::TextureUses = wgpu::TextureUses::RESOURCE.union(wgpu::TextureUses::COPY_SRC);

    const EXTENSIONS_TO_SHARE_IMAGES: [&CStr; 3] = [
        ash::khr::external_memory_fd::NAME,
        ash::ext::external_memory_dma_buf::NAME,
        ash::ext::image_drm_format_modifier::NAME,
    ];

    #[derive(Clone)]
    pub struct SharedTextures {
        device: ash::Device,
        queue_family: u32,
        /// The queue family that the presentation takes the images over from.
        receiving_queue_family: u32,
        presentation_is_on_this_device: bool,
        /// Whether the device has `VK_KHR_external_semaphore_fd`, which a `FrameSignal` needs.
        exports_sync_files: bool,
    }

    pub struct SharedTexture {
        image: vk::Image,
        is_handed_off: bool,
    }

    impl SharedTexture {
        pub fn is_handed_off(&self) -> bool {
            self.is_handed_off
        }

        /// The pixels in memory of the surface are a copy of the image, see rule 6 in gpu_composition.rs.
        pub fn memory_is_texture(&self) -> bool {
            false
        }
    }

    /// The release of a C++ image, which wgpu runs when it destroys the texture over the image.
    struct ReleaseWhenDestroyed(RendererImage);

    // SAFETY: Nothing but the texture holds the image. wgpu destroys textures on the thread that drops the last handle,
    //         polls the device or submits work, which in the Compositor is always the main thread.
    unsafe impl Send for ReleaseWhenDestroyed {}
    // SAFETY: As for Send. The release is only run once, by value.
    unsafe impl Sync for ReleaseWhenDestroyed {}

    impl ReleaseWhenDestroyed {
        fn run(self) {
            drop(self.0);
        }
    }

    impl SharedTextures {
        pub fn new(device: &GpuDevice, presentation_is_on_this_device: bool) -> Option<Self> {
            // SAFETY: Reading what the device enabled leaves it as it was, and the handle of the device stays valid for
            //         as long as wgpu keeps the device, which outlives every texture of it.
            let hal_device = unsafe { device.device.as_hal::<wgpu::hal::api::Vulkan>() }?;
            let enabled = hal_device.enabled_device_extensions();
            let is_enabled = |name: &CStr| enabled.contains(&name);
            if !EXTENSIONS_TO_SHARE_IMAGES.into_iter().all(is_enabled) {
                return None;
            }
            let receiving_queue_family =
                if !presentation_is_on_this_device && is_enabled(ash::ext::queue_family_foreign::NAME) {
                    vk::QUEUE_FAMILY_FOREIGN_EXT
                } else {
                    vk::QUEUE_FAMILY_EXTERNAL
                };
            Some(Self {
                device: hal_device.raw_device().clone(),
                queue_family: hal_device.queue_family_index(),
                receiving_queue_family,
                presentation_is_on_this_device,
                exports_sync_files: is_enabled(ash::khr::external_semaphore_fd::NAME),
            })
        }

        pub fn frame_signal(&self, device: &wgpu::Device) -> Option<FrameSignal> {
            if !self.exports_sync_files {
                return None;
            }
            // SAFETY: Reading the handles leaves the device as it was, and they stay valid for as long as wgpu keeps
            //         the device, which the signal keeps.
            let hal_device = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }?;
            let instance = hal_device.shared_instance();
            if instance.instance_api_version() < vk::API_VERSION_1_1 {
                return None;
            }
            let info = vk::PhysicalDeviceExternalSemaphoreInfo::default().handle_type(SYNC_FILE);
            let mut properties = vk::ExternalSemaphoreProperties::default();
            // SAFETY: The physical device belongs to the instance, whose version has this call.
            unsafe {
                instance
                    .raw_instance()
                    .get_physical_device_external_semaphore_properties(
                        hal_device.raw_physical_device(),
                        &info,
                        &mut properties,
                    );
            }
            if !properties
                .external_semaphore_features
                .contains(vk::ExternalSemaphoreFeatureFlags::EXPORTABLE)
            {
                return None;
            }
            let raw_device = hal_device.raw_device().clone();
            let mut export = vk::ExportSemaphoreCreateInfo::default().handle_types(SYNC_FILE);
            let create_info = vk::SemaphoreCreateInfo::default().push_next(&mut export);
            // SAFETY: The device is live, and a binary semaphore of it can export sync files, as checked above. The
            //         `FrameSignal` destroys the semaphore.
            let semaphore = unsafe { raw_device.create_semaphore(&create_info, None) }.ok()?;
            Some(FrameSignal {
                device: device.clone(),
                semaphore_fd: ash::khr::external_semaphore_fd::Device::new(instance.raw_instance(), &raw_device),
                raw_device,
                semaphore,
                failed: Cell::new(false),
            })
        }

        pub fn makes_gpu_images(&self) -> bool {
            true
        }

        pub fn vulkan_device(&self, device: &GpuDevice) -> Option<FfiRendererVulkanDevice> {
            Some(FfiRendererVulkanDevice {
                presentation_is_on_this_device: self.presentation_is_on_this_device,
                ..vulkan_device_of(device)?
            })
        }

        /// Wraps the image, of the size, as a texture that the renderer draws into. The texture gives the image up once
        /// wgpu destroys it.
        pub fn wrap(
            &self,
            device: &wgpu::Device,
            renderer: &Renderer,
            image: RendererImage,
            size: IntSize,
        ) -> Result<(Texture, SharedTexture), String> {
            let (Ok(width), Ok(height)) = (u32::try_from(size.width), u32::try_from(size.height)) else {
                return Err("The size of the image is negative".to_string());
            };
            let size = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            let raw_image = vk::Image::from_raw(image.image);
            // SAFETY: Reading the handle leaves the device as it was.
            let hal_device = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }
                .ok_or("The device of the renderer is not a Vulkan device")?;
            let release = ReleaseWhenDestroyed(image);
            // SAFETY: C++ made the image on this device as 2D B8G8R8A8_UNORM of the size, with one level and one layer,
            //         to be a color attachment, sampled, and the source and the destination of copies, without other
            //         formats for its views. The memory is bound and stays with the image, which lives until the
            //         callback runs, and wgpu owns neither.
            let hal_texture = unsafe {
                hal_device.texture_from_raw(
                    raw_image,
                    &wgpu::hal::TextureDescriptor {
                        label: Some("Shared store"),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: TEXTURE_FORMAT,
                        usage: wgpu::TextureUses::COLOR_TARGET
                            | wgpu::TextureUses::RESOURCE
                            | wgpu::TextureUses::COPY_SRC
                            | wgpu::TextureUses::COPY_DST,
                        memory_flags: wgpu::hal::MemoryFlags::empty(),
                        view_formats: Vec::new(),
                    },
                    Some(Box::new(move || release.run())),
                    wgpu::hal::vulkan::TextureMemory::External,
                )
            };
            drop(hal_device);
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            // SAFETY: The texture is of this device and fits the descriptor. Nothing used the image yet, so wgpu can take
            //         its contents to be undefined.
            let texture = unsafe {
                device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                    hal_texture,
                    &wgpu::TextureDescriptor {
                        label: Some("Shared store"),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: TEXTURE_FORMAT,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_SRC
                            | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    },
                    wgpu::TextureUses::UNINITIALIZED,
                )
            };
            match std::pin::pin!(scope.pop()).poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(None) => {}
                Poll::Ready(Some(error)) => return Err(error.to_string()),
                Poll::Pending => return Err("wgpu did not answer at once".to_string()),
            }
            Ok((
                renderer.wrap_texture(texture).ok_or("too many live textures")?,
                SharedTexture {
                    image: raw_image,
                    is_handed_off: false,
                },
            ))
        }

        /// Hands the image to the presentation in the GENERAL layout, after the pending frame.
        pub fn hand_off(
            &self,
            device: &wgpu::Device,
            renderer: &mut Renderer,
            texture: &Texture,
            shared: &mut SharedTexture,
        ) -> Vec<wgpu::CommandBuffer> {
            if shared.is_handed_off {
                return Vec::new();
            }
            renderer.transition(texture, GENERAL_LAYOUT_STATE);
            let release = self.transfer(device, shared.image, self.queue_family, self.receiving_queue_family);
            shared.is_handed_off = true;
            vec![release]
        }

        /// The command buffer that takes the image back from the presentation, which must come before any other GPU
        /// work on it in submission order.
        pub fn take_back(&self, device: &wgpu::Device, shared: &mut SharedTexture) -> Option<wgpu::CommandBuffer> {
            if !shared.is_handed_off {
                return None;
            }
            shared.is_handed_off = false;
            Some(self.transfer(device, shared.image, self.receiving_queue_family, self.queue_family))
        }

        fn transfer(&self, device: &wgpu::Device, image: vk::Image, from: u32, to: u32) -> wgpu::CommandBuffer {
            let is_release = from == self.queue_family;
            // A release makes the writes before it available. An acquire makes them visible to what comes after it.
            let (source_stage, source_access, destination_stage, destination_access) = if is_release {
                (
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::AccessFlags::MEMORY_WRITE,
                    vk::PipelineStageFlags::BOTTOM_OF_PIPE,
                    vk::AccessFlags::empty(),
                )
            } else {
                (
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::AccessFlags::empty(),
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::AccessFlags::MEMORY_READ | vk::AccessFlags::MEMORY_WRITE,
                )
            };
            let barrier = vk::ImageMemoryBarrier::default()
                .src_access_mask(source_access)
                .dst_access_mask(destination_access)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(from)
                .dst_queue_family_index(to)
                .image(image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                });
            let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Queue family transfer of a shared store"),
            });
            // SAFETY: The encoder is new and records only this barrier, into a command buffer of this device that wgpu
            //         began and ends. The image is of this device, and the texture over it outlives the submission.
            unsafe {
                encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, _>(|encoder| {
                    let encoder = encoder.expect("a new encoder of a Vulkan device records");
                    self.device.cmd_pipeline_barrier(
                        encoder.raw_handle(),
                        source_stage,
                        destination_stage,
                        vk::DependencyFlags::empty(),
                        &[],
                        &[],
                        &[barrier],
                    );
                });
            }
            encoder.finish()
        }
    }

    fn vulkan_device_of(device: &GpuDevice) -> Option<FfiRendererVulkanDevice> {
        // SAFETY: Reading the handles leaves the adapter, the device and the queue as they were.
        let (adapter, hal_device, queue) = unsafe {
            (
                device.adapter.as_hal::<wgpu::hal::api::Vulkan>()?,
                device.device.as_hal::<wgpu::hal::api::Vulkan>()?,
                device.queue.as_hal::<wgpu::hal::api::Vulkan>()?,
            )
        };
        let instance = adapter.shared_instance();
        Some(FfiRendererVulkanDevice {
            api_version: instance.instance_api_version(),
            instance: instance.raw_instance().handle().as_raw() as usize as *mut std::ffi::c_void,
            physical_device: adapter.raw_physical_device().as_raw() as usize as *mut std::ffi::c_void,
            device: hal_device.raw_device().handle().as_raw() as usize as *mut std::ffi::c_void,
            queue: queue.as_raw().as_raw() as usize as *mut std::ffi::c_void,
            queue_family: hal_device.queue_family_index(),
            presentation_is_on_this_device: false,
        })
    }

    pub fn vulkan_device_of_video_frames(device: &GpuDevice) -> Option<FfiRendererVulkanDevice> {
        if device.adapter.get_info().device_type == wgpu::DeviceType::Cpu {
            return None;
        }
        // SAFETY: Reading what the device enabled leaves it as it was.
        let hal_device = unsafe { device.device.as_hal::<wgpu::hal::api::Vulkan>() }?;
        let enabled = hal_device.enabled_device_extensions();
        if !EXTENSIONS_TO_SHARE_IMAGES
            .into_iter()
            .all(|name| enabled.contains(&name))
        {
            return None;
        }
        drop(hal_device);
        vulkan_device_of(device)
    }

    /// The texture gives the image up once the GPU is done with it, which keeps the decoder frame alive.
    pub fn wrap_video_plane(
        device: &wgpu::Device,
        image: RendererImage,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> Result<wgpu::Texture, String> {
        if !matches!(
            format,
            wgpu::TextureFormat::R8Unorm | wgpu::TextureFormat::Rg8Unorm | wgpu::TextureFormat::Rgba8Unorm
        ) {
            return Err("A plane of a video frame has no image of this format".to_string());
        }
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let raw_image = vk::Image::from_raw(image.image);
        // SAFETY: Reading the handle leaves the device as it was.
        let hal_device = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }
            .ok_or("The device of the renderer is not a Vulkan device")?;
        let release = ReleaseWhenDestroyed(image);
        // SAFETY: C++ made the image on this device as 2D of the format and the size, with one level and one layer, to
        //         be sampled, without other formats for its views. The memory is bound and stays with the image, which
        //         lives until the callback runs, and wgpu owns neither. The callback also keeps the frame until then.
        let hal_texture = unsafe {
            hal_device.texture_from_raw(
                raw_image,
                &wgpu::hal::TextureDescriptor {
                    label: Some("Plane of a video frame"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUses::RESOURCE,
                    memory_flags: wgpu::hal::MemoryFlags::empty(),
                    view_formats: Vec::new(),
                },
                Some(Box::new(move || release.run())),
                wgpu::hal::vulkan::TextureMemory::External,
            )
        };
        drop(hal_device);
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        // SAFETY: The texture is of this device and fits the descriptor. The command buffer of
        //         `acquire_video_planes()`, which goes before any use of the texture, puts the image in the layout of
        //         this state.
        let texture = unsafe {
            device.create_texture_from_hal::<wgpu::hal::api::Vulkan>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some("Plane of a video frame"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::TextureUses::RESOURCE,
            )
        };
        match std::pin::pin!(scope.pop()).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(None) => Ok(texture),
            Poll::Ready(Some(error)) => Err(error.to_string()),
            Poll::Pending => Err("wgpu did not answer at once".to_string()),
        }
    }

    /// The command buffer that acquires the images from the decoder in GENERAL must precede any use in submission order.
    pub fn acquire_video_planes(device: &wgpu::Device, textures: &[wgpu::Texture; 2]) -> Option<wgpu::CommandBuffer> {
        // Each guard of `as_hal()` holds a lock of the device, which a second guard must not take while the first lives.
        let image_of = |texture: &wgpu::Texture| {
            // SAFETY: Reading the handle leaves the device and the texture as they were.
            unsafe {
                texture
                    .as_hal::<wgpu::hal::api::Vulkan>()
                    .map(|texture| texture.raw_handle())
            }
        };
        let images = [image_of(&textures[0])?, image_of(&textures[1])?];
        // SAFETY: As above.
        let hal_device = unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }?;
        let raw_device = hal_device.raw_device().clone();
        let queue_family = hal_device.queue_family_index();
        drop(hal_device);
        let barriers = images.map(|image| {
            vk::ImageMemoryBarrier::default()
                .src_access_mask(vk::AccessFlags::empty())
                .dst_access_mask(vk::AccessFlags::SHADER_READ)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_EXTERNAL)
                .dst_queue_family_index(queue_family)
                .image(image)
                .subresource_range(vk::ImageSubresourceRange {
                    aspect_mask: vk::ImageAspectFlags::COLOR,
                    base_mip_level: 0,
                    level_count: 1,
                    base_array_layer: 0,
                    layer_count: 1,
                })
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Acquire of the planes of a video frame"),
        });
        // SAFETY: The encoder is new and records only these barriers, into a command buffer of this device that wgpu
        //         began and ends. The images are of this device. The caller submits the command buffer with work that
        //         reads the textures, which keeps them until the GPU is done with the submission.
        unsafe {
            encoder.as_hal_mut::<wgpu::hal::api::Vulkan, _, _>(|encoder| {
                let encoder = encoder.expect("a new encoder of a Vulkan device records");
                raw_device.cmd_pipeline_barrier(
                    encoder.raw_handle(),
                    vk::PipelineStageFlags::TOP_OF_PIPE,
                    vk::PipelineStageFlags::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &barriers,
                );
            });
        }
        Some(encoder.finish())
    }

    /// The signal goes out as a sync file, which becomes readable once the GPU is done with that submission.
    pub struct FrameSignal {
        /// Keeps the device of the semaphore alive until the semaphore is destroyed.
        device: wgpu::Device,
        raw_device: ash::Device,
        semaphore_fd: ash::khr::external_semaphore_fd::Device,
        semaphore: vk::Semaphore,
        /// Where a sync file could not be taken out, the semaphore can have a signal, so it is not used again.
        failed: Cell<bool>,
    }

    impl FrameSignal {
        /// Returns None if `submit` submitted nothing or no sync file could be made.
        pub fn submit_with_signal(&self, queue: &wgpu::Queue, submit: impl FnOnce()) -> Option<WorkDoneFile> {
            if self.failed.get() {
                submit();
                return None;
            }
            // SAFETY: Adding a semaphore to the next submission leaves the queue as it was otherwise. The semaphore
            //         is unsignaled, and no other submission signals it.
            let armed = unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() }
                .map(|hal_queue| hal_queue.add_signal_semaphore(self.semaphore, None))
                .is_some();
            submit();
            if !armed {
                return None;
            }
            // SAFETY: As above.
            let hal_queue = unsafe { queue.as_hal::<wgpu::hal::api::Vulkan>() }?;
            // A submission takes the semaphore off the list of the queue, so its presence means nothing was submitted.
            if hal_queue.remove_signal_semaphore(self.semaphore) {
                return None;
            }
            drop(hal_queue);
            let info = vk::SemaphoreGetFdInfoKHR::default()
                .semaphore(self.semaphore)
                .handle_type(SYNC_FILE);
            // SAFETY: The submission above has the signal of the semaphore pending, and the semaphore can export sync
            //         files. The file that this makes is ours.
            let Ok(fd) = (unsafe { self.semaphore_fd.get_semaphore_fd(&info) }) else {
                ak::warnln!(
                    "Compositor: Unable to take a sync file out of the semaphore of frames, so frames are polled"
                );
                self.failed.set(true);
                return None;
            };
            // A sync file of -1 tells that the GPU is done already. The caller then learns it by polling. SAFETY: A
            // sync file that is not -1 is a file descriptor that nothing else owns.
            (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
        }
    }

    impl Drop for FrameSignal {
        fn drop(&mut self) {
            // A semaphore that a submission in flight signals cannot be destroyed.
            let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
            // SAFETY: No submission signals the semaphore any more, and nothing uses it after this.
            unsafe { self.raw_device.destroy_semaphore(self.semaphore, None) };
        }
    }
}

#[cfg(target_os = "macos")]
mod metal {
    use crate::backing_stores::RendererImage;
    use crate::ffi::{FfiRendererMetalDevice, FfiRendererVulkanDevice};
    use compositor_renderer::device::GpuDevice;
    use compositor_renderer::{Renderer, TEXTURE_FORMAT, Texture, wgpu};
    use libgfx_rust::IntSize;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_metal::{MTLPixelFormat, MTLTexture, MTLTextureType};
    use std::task::{Context, Poll, Waker};

    #[derive(Clone)]
    pub struct SharedTextures;

    /// The release of a C++ image, which wgpu runs when it destroys the texture over the image.
    struct ReleaseWhenDestroyed(RendererImage);

    // SAFETY: Nothing but the texture holds the image. wgpu destroys textures on the thread that drops the last handle,
    //         polls the device or submits work, which in the Compositor is always the main thread.
    unsafe impl Send for ReleaseWhenDestroyed {}
    // SAFETY: As for Send. The release is only run once, by value.
    unsafe impl Sync for ReleaseWhenDestroyed {}

    impl ReleaseWhenDestroyed {
        fn run(self) {
            drop(self.0);
        }
    }

    pub struct SharedTexture {
        is_handed_off: bool,
    }

    impl SharedTexture {
        pub fn is_handed_off(&self) -> bool {
            self.is_handed_off
        }

        /// The surface paints into the memory of the IOSurface that the texture is over.
        pub fn memory_is_texture(&self) -> bool {
            true
        }
    }

    impl SharedTextures {
        pub fn new(_: &GpuDevice, _: bool) -> Option<Self> {
            Some(Self)
        }

        pub fn makes_gpu_images(&self) -> bool {
            false
        }

        pub fn vulkan_device(&self, _: &GpuDevice) -> Option<FfiRendererVulkanDevice> {
            None
        }

        pub fn metal_device(&self, device: &GpuDevice) -> Option<FfiRendererMetalDevice> {
            metal_device_of(device)
        }

        pub fn wrap(
            &self,
            device: &wgpu::Device,
            renderer: &Renderer,
            image: RendererImage,
            size: IntSize,
        ) -> Result<(Texture, SharedTexture), String> {
            let (Ok(width), Ok(height)) = (u32::try_from(size.width), u32::try_from(size.height)) else {
                return Err("The size of the image is negative".to_string());
            };
            let raw_texture = image.image as usize as *mut ProtocolObject<dyn MTLTexture>;
            // SAFETY: C++ made the image as an `id<MTLTexture>` that it keeps alive while the image lives. wgpu takes a
            //         reference of its own, so the image can go once this returns.
            let raw_texture = unsafe { Retained::retain(raw_texture) }.ok_or("The image has no Metal texture")?;
            drop(image);
            if raw_texture.width() != width as usize
                || raw_texture.height() != height as usize
                || raw_texture.pixelFormat() != MTLPixelFormat::BGRA8Unorm
                || raw_texture.textureType() != MTLTextureType::Type2D
            {
                return Err("The Metal texture of the store is not 2D BGRA of the size of the store".to_string());
            }
            let size = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            // SAFETY: C++ made the texture on the device of the renderer, to be a render target and to be sampled. It is
            //         2D B8G8R8A8_UNORM of the size, with one level and one layer, as checked above. Metal needs no usage
            //         for copies. The texture keeps the IOSurface that it is over alive.
            let hal_texture = unsafe {
                wgpu::hal::metal::Device::texture_from_raw(
                    raw_texture,
                    TEXTURE_FORMAT,
                    MTLTextureType::Type2D,
                    1,
                    1,
                    wgpu::hal::CopyExtent {
                        width,
                        height,
                        depth: 1,
                    },
                    None,
                )
            };
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            // SAFETY: The texture is of this device and fits the descriptor. Nothing of wgpu used it yet, so wgpu can
            //         take its contents to be undefined.
            let texture = unsafe {
                device.create_texture_from_hal::<wgpu::hal::api::Metal>(
                    hal_texture,
                    &wgpu::TextureDescriptor {
                        label: Some("Shared store"),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: TEXTURE_FORMAT,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_SRC
                            | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    },
                    wgpu::TextureUses::UNINITIALIZED,
                )
            };
            match std::pin::pin!(scope.pop()).poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(None) => {}
                Poll::Ready(Some(error)) => return Err(error.to_string()),
                Poll::Pending => return Err("wgpu did not answer at once".to_string()),
            }
            let texture = renderer.wrap_texture(texture).ok_or("too many live textures")?;
            Ok((texture, SharedTexture { is_handed_off: false }))
        }

        /// Hands the texture to the presentation. Metal needs no command for it: the caller submits the GPU work that
        /// waits, and whoever shows the store waits until the GPU is done with it.
        pub fn hand_off(
            &self,
            _: &wgpu::Device,
            _: &mut Renderer,
            _: &Texture,
            shared: &mut SharedTexture,
        ) -> Vec<wgpu::CommandBuffer> {
            shared.is_handed_off = true;
            Vec::new()
        }

        pub fn take_back(&self, _: &wgpu::Device, shared: &mut SharedTexture) -> Option<wgpu::CommandBuffer> {
            shared.is_handed_off = false;
            None
        }

        /// Frames are not signaled through files on Metal. The device reports completion when polled.
        pub fn frame_signal(&self, _: &wgpu::Device) -> Option<FrameSignal> {
            None
        }
    }

    pub enum FrameSignal {}

    impl FrameSignal {
        pub fn submit_with_signal(&self, _: &wgpu::Queue, _: impl FnOnce()) -> Option<super::WorkDoneFile> {
            match *self {}
        }
    }

    pub fn metal_device_of(device: &GpuDevice) -> Option<FfiRendererMetalDevice> {
        // SAFETY: Reading the handles leaves the device and the queue as they were.
        let (hal_device, queue) = unsafe {
            (
                device.device.as_hal::<wgpu::hal::api::Metal>()?,
                device.queue.as_hal::<wgpu::hal::api::Metal>()?,
            )
        };
        Some(FfiRendererMetalDevice {
            device: Retained::as_ptr(hal_device.raw_device()).cast_mut().cast(),
            queue: std::ptr::from_ref(queue.as_raw()).cast_mut().cast(),
        })
    }

    /// Wraps the Metal texture of the image, over a plane of the IOSurface of a video frame, as a texture that the
    /// renderer reads. The texture gives the image up once wgpu destroys it, after the GPU is done with it.
    pub fn wrap_video_plane(
        device: &wgpu::Device,
        image: RendererImage,
        format: wgpu::TextureFormat,
        width: u32,
        height: u32,
    ) -> Result<wgpu::Texture, String> {
        let raw_texture = image.image as usize as *mut ProtocolObject<dyn MTLTexture>;
        // SAFETY: C++ made the image as an `id<MTLTexture>` that it keeps alive while the image lives. wgpu takes a
        //         reference of its own.
        let raw_texture = unsafe { Retained::retain(raw_texture) }.ok_or("The image has no Metal texture")?;
        let raw_format = match format {
            wgpu::TextureFormat::R8Unorm => MTLPixelFormat::R8Unorm,
            wgpu::TextureFormat::Rg8Unorm => MTLPixelFormat::RG8Unorm,
            wgpu::TextureFormat::Rgba8Unorm => MTLPixelFormat::RGBA8Unorm,
            _ => return Err("A plane of a video frame has no texture of this format".to_string()),
        };
        if raw_texture.width() != width as usize
            || raw_texture.height() != height as usize
            || raw_texture.pixelFormat() != raw_format
            || raw_texture.textureType() != MTLTextureType::Type2D
        {
            return Err("The Metal texture of a plane is not 2D of its size and format".to_string());
        }
        let release = ReleaseWhenDestroyed(image);
        // SAFETY: C++ made the texture on the device of the renderer, to be sampled. It is 2D of the format and the size,
        //         with one level and one layer, as checked above. The texture keeps the IOSurface that it is over alive,
        //         and the callback keeps the frame until wgpu destroys the texture.
        let hal_texture = unsafe {
            wgpu::hal::metal::Device::texture_from_raw(
                raw_texture,
                format,
                MTLTextureType::Type2D,
                1,
                1,
                wgpu::hal::CopyExtent {
                    width,
                    height,
                    depth: 1,
                },
                Some(Box::new(move || release.run())),
            )
        };
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        // SAFETY: The texture is of this device and fits the descriptor. The decoder wrote it before it handed the frame
        //         over, and wgpu only reads it.
        let texture = unsafe {
            device.create_texture_from_hal::<wgpu::hal::api::Metal>(
                hal_texture,
                &wgpu::TextureDescriptor {
                    label: Some("Plane of a video frame"),
                    size: wgpu::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
                wgpu::TextureUses::RESOURCE,
            )
        };
        match std::pin::pin!(scope.pop()).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(None) => Ok(texture),
            Poll::Ready(Some(error)) => Err(error.to_string()),
            Poll::Pending => Err("wgpu did not answer at once".to_string()),
        }
    }
}

#[cfg(windows)]
mod dx12 {
    use crate::backing_stores::RendererImage;
    use crate::ffi::{FfiRendererDirect3DDevice, FfiRendererVulkanDevice};
    use compositor_renderer::device::GpuDevice;
    use compositor_renderer::{Renderer, TEXTURE_FORMAT, Texture, wgpu};
    use libgfx_rust::IntSize;
    use std::ffi::c_void;
    use std::task::{Context, Poll, Waker};
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_DIMENSION_TEXTURE2D, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, ID3D12Resource,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::core::Interface;

    // C++ makes the textures of the stores in B8G8R8A8_UNORM, see BackingStoreFactory.cpp.
    const _: () = assert!(matches!(TEXTURE_FORMAT, wgpu::TextureFormat::Bgra8Unorm));

    #[derive(Clone)]
    pub struct SharedTextures;

    pub struct SharedTexture {
        is_handed_off: bool,
    }

    impl SharedTexture {
        pub fn is_handed_off(&self) -> bool {
            self.is_handed_off
        }

        /// The pixels in memory of the surface are a copy of the texture, see rule 6 in gpu_composition.rs.
        pub fn memory_is_texture(&self) -> bool {
            false
        }
    }

    impl SharedTextures {
        /// Where the device is a Direct3D 12 device. The presentation can open the textures only where it is on the
        /// same adapter, which the core checks against the adapter that the presentation names.
        pub fn new(device: &GpuDevice, _: bool) -> Option<Self> {
            // SAFETY: Asking for the device leaves it as it was.
            unsafe { device.device.as_hal::<wgpu::hal::api::Dx12>() }?;
            Some(Self)
        }

        pub fn makes_gpu_images(&self) -> bool {
            true
        }

        pub fn vulkan_device(&self, _: &GpuDevice) -> Option<FfiRendererVulkanDevice> {
            None
        }

        pub fn direct3d_device(&self, device: &GpuDevice) -> Option<FfiRendererDirect3DDevice> {
            // SAFETY: Reading the handles leaves the adapter, the device and the queue as they were. C++ takes a
            //         reference of its own to each.
            let (adapter, hal_device, queue) = unsafe {
                (
                    device.adapter.as_hal::<wgpu::hal::api::Dx12>()?,
                    device.device.as_hal::<wgpu::hal::api::Dx12>()?,
                    device.queue.as_hal::<wgpu::hal::api::Dx12>()?,
                )
            };
            Some(FfiRendererDirect3DDevice {
                adapter: adapter.raw_adapter().as_raw(),
                device: hal_device.raw_device().as_raw(),
                queue: queue.as_raw().as_raw(),
            })
        }

        pub fn wrap(
            &self,
            device: &wgpu::Device,
            renderer: &Renderer,
            image: RendererImage,
            size: IntSize,
        ) -> Result<(Texture, SharedTexture), String> {
            let (Ok(width), Ok(height)) = (u32::try_from(size.width), u32::try_from(size.height)) else {
                return Err("The size of the image is negative".to_string());
            };
            let raw_resource = image.image as usize as *mut c_void;
            // SAFETY: C++ made the image as an `ID3D12Resource` that it keeps alive while the image lives. The clone
            //         takes a reference of its own, so the image can go once this has it.
            let resource = unsafe { ID3D12Resource::from_raw_borrowed(&raw_resource) }
                .ok_or("The image has no Direct3D 12 texture")?
                .clone();
            drop(image);
            // SAFETY: Reading the description of the texture leaves it as it was.
            let description = unsafe { resource.GetDesc() };
            if description.Format != DXGI_FORMAT_B8G8R8A8_UNORM
                || description.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
                || description.Width != u64::from(width)
                || description.Height != height
                || description.DepthOrArraySize != 1
                || description.MipLevels != 1
                || description.SampleDesc.Count != 1
                || !description.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET)
            {
                return Err(
                    "The Direct3D 12 texture of the store is not a 2D BGRA render target of the size of the store"
                        .to_string(),
                );
            }
            let size = wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            };
            // SAFETY: C++ made the texture on the device of the renderer, see BackingStoreFactory.cpp. As checked
            //         above, it is 2D B8G8R8A8_UNORM of the size, with one level, one layer and one sample, and can be a
            //         render target. It can also be sampled and be the source and the destination of copies. The
            //         texture holds its memory, and wgpu holds a reference to it.
            let hal_texture = unsafe {
                wgpu::hal::dx12::Device::texture_from_raw(
                    resource,
                    TEXTURE_FORMAT,
                    wgpu::TextureDimension::D2,
                    size,
                    1,
                    1,
                )
            };
            let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
            // SAFETY: The texture is of this device and fits the descriptor. C++ made it in the common state, which is
            //         the state of an uninitialized texture on Direct3D 12, and nothing used it yet, so wgpu can take its
            //         contents to be undefined.
            let texture = unsafe {
                device.create_texture_from_hal::<wgpu::hal::api::Dx12>(
                    hal_texture,
                    &wgpu::TextureDescriptor {
                        label: Some("Shared store"),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format: TEXTURE_FORMAT,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::TEXTURE_BINDING
                            | wgpu::TextureUsages::COPY_SRC
                            | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    },
                    wgpu::TextureUses::UNINITIALIZED,
                )
            };
            match std::pin::pin!(scope.pop()).poll(&mut Context::from_waker(Waker::noop())) {
                Poll::Ready(None) => {}
                Poll::Ready(Some(error)) => return Err(error.to_string()),
                Poll::Pending => return Err("wgpu did not answer at once".to_string()),
            }
            let texture = renderer.wrap_texture(texture).ok_or("too many live textures")?;
            Ok((texture, SharedTexture { is_handed_off: false }))
        }

        /// Another device reads a shared texture only in the common state.
        pub fn hand_off(
            &self,
            _: &wgpu::Device,
            renderer: &mut Renderer,
            texture: &Texture,
            shared: &mut SharedTexture,
        ) -> Vec<wgpu::CommandBuffer> {
            if !shared.is_handed_off {
                renderer.transition(texture, wgpu::TextureUses::PRESENT);
                shared.is_handed_off = true;
            }
            Vec::new()
        }

        /// Takes the texture back from the presentation. wgpu knows that it is in the common state, and moves it out of
        /// that state before the next GPU work on it, so this needs no command.
        pub fn take_back(&self, _: &wgpu::Device, shared: &mut SharedTexture) -> Option<wgpu::CommandBuffer> {
            shared.is_handed_off = false;
            None
        }

        /// The C++ completion fence in Direct3DCompletionFence.cpp signals on the queue after each frame's submission.
        pub fn frame_signal(&self, _: &wgpu::Device) -> Option<FrameSignal> {
            None
        }
    }

    pub enum FrameSignal {}

    impl FrameSignal {
        pub fn submit_with_signal(&self, _: &wgpu::Queue, _: impl FnOnce()) -> Option<super::WorkDoneFile> {
            match *self {}
        }
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "freebsd",
    target_os = "android",
    target_os = "macos",
    windows
)))]
mod unsupported {
    use crate::backing_stores::RendererImage;
    use crate::ffi::FfiRendererVulkanDevice;
    use compositor_renderer::device::GpuDevice;
    use compositor_renderer::{Renderer, Texture, wgpu};
    use libgfx_rust::IntSize;

    #[derive(Clone)]
    pub enum SharedTextures {}

    pub enum SharedTexture {}

    impl SharedTexture {
        pub fn is_handed_off(&self) -> bool {
            match *self {}
        }

        pub fn memory_is_texture(&self) -> bool {
            match *self {}
        }
    }

    impl SharedTextures {
        pub fn new(_: &GpuDevice, _: bool) -> Option<Self> {
            None
        }

        pub fn makes_gpu_images(&self) -> bool {
            match *self {}
        }

        pub fn vulkan_device(&self, _: &GpuDevice) -> Option<FfiRendererVulkanDevice> {
            match *self {}
        }

        pub fn wrap(
            &self,
            _: &wgpu::Device,
            _: &Renderer,
            _: RendererImage,
            _: IntSize,
        ) -> Result<(Texture, SharedTexture), String> {
            match *self {}
        }

        pub fn hand_off(
            &self,
            _: &wgpu::Device,
            _: &mut Renderer,
            _: &Texture,
            _: &mut SharedTexture,
        ) -> Vec<wgpu::CommandBuffer> {
            match *self {}
        }

        pub fn take_back(&self, _: &wgpu::Device, _: &mut SharedTexture) -> Option<wgpu::CommandBuffer> {
            match *self {}
        }

        pub fn frame_signal(&self, _: &wgpu::Device) -> Option<FrameSignal> {
            match *self {}
        }
    }

    pub enum FrameSignal {}

    impl FrameSignal {
        pub fn submit_with_signal(&self, _: &wgpu::Queue, _: impl FnOnce()) -> Option<super::WorkDoneFile> {
            match *self {}
        }
    }
}
