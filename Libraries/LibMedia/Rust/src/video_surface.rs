/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::gfx::IntSize;
use crate::subsampling::Subsampling;
use ak::error::ErrorOr;
use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder};

#[cfg(target_os = "macos")]
pub use io_surface::{
    IOSurfaceHandle, VideoSurfacePixelFormat, validate_video_surface, video_surface_pixel_format,
    video_surface_pixel_formats_holding,
};
#[cfg(target_os = "linux")]
pub use linux_dma_buf::{LinuxDmaBufFormat, LinuxDmaBufHandle, LinuxDmaBufPlane};

// A frame's pixels in memory that a GPU can sample without a copy. Hardware decoders allocate these and recycle a
// bounded set of them, so each carries the identity its recycling is recognized by.
pub struct VideoSurface {
    #[cfg(target_os = "macos")]
    io_surface: IOSurfaceHandle,

    #[cfg(target_os = "linux")]
    dma_buf: LinuxDmaBufHandle,

    #[cfg(windows)]
    shared_texture_handle: libipc_rust::wire::File,
    #[cfg(windows)]
    size: IntSize,
    #[cfg(windows)]
    bit_depth: u8,

    id: u64,
}

impl VideoSurface {
    // Tells the surface apart from every other its sender has handed out, including from an earlier decoder process.
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn size(&self) -> IntSize {
        #[cfg(target_os = "macos")]
        return IntSize::new(
            self.io_surface.plane_width(0) as i32,
            self.io_surface.plane_height(0) as i32,
        );
        #[cfg(target_os = "linux")]
        return self.dma_buf.size;
        #[cfg(windows)]
        return self.size;
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        IntSize::default()
    }

    pub fn subsampling(&self) -> Subsampling {
        #[cfg(target_os = "macos")]
        if let Some(format) = video_surface_pixel_format(self.io_surface.pixel_format()) {
            return format.subsampling;
        }
        // Every other surface a decoder hands out is NV12 or P010.
        Subsampling::yuv420()
    }

    pub fn has_alpha(&self) -> bool {
        #[cfg(target_os = "macos")]
        if let Some(format) = video_surface_pixel_format(self.io_surface.pixel_format()) {
            return format.has_alpha;
        }
        false
    }

    // Names the kind of surface and how its pixels lay out, for people diagnosing playback.
    pub fn describe_format(&self) -> String {
        #[cfg(target_os = "macos")]
        {
            let pixel_format = self.io_surface.pixel_format();
            let four_character_code = pixel_format.to_be_bytes();
            if !four_character_code
                .iter()
                .all(|character| (0x20..=0x7e).contains(character))
            {
                return format!("IOSurface {pixel_format:#010x}");
            }
            let four_character_code: String = four_character_code
                .iter()
                .map(|&character| char::from(character))
                .collect();
            format!("IOSurface {four_character_code}")
        }
        #[cfg(target_os = "linux")]
        return format!("dma-buf {}", self.dma_buf.format());
        #[cfg(windows)]
        return if self.bit_depth > 8 {
            "Direct3D 12 P010".to_string()
        } else {
            "Direct3D 12 NV12".to_string()
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
        "Surface".to_string()
    }
}

#[cfg(target_os = "macos")]
impl VideoSurface {
    pub fn create(io_surface: IOSurfaceHandle) -> ErrorOr<Self> {
        let id = u64::from(io_surface.id());
        Ok(Self { io_surface, id })
    }

    pub fn create_from_mach_port(port: &libipc_rust::mach::MachPort) -> ErrorOr<Self> {
        let io_surface = IOSurfaceHandle::from_mach_port(port)?;
        validate_video_surface(&io_surface)?;
        Self::create(io_surface)
    }

    pub fn create_mach_port(&self) -> libipc_rust::mach::MachPort {
        self.io_surface.create_mach_port()
    }

    pub fn io_surface(&self) -> &IOSurfaceHandle {
        &self.io_surface
    }
}

#[cfg(target_os = "linux")]
impl VideoSurface {
    // The decoder assigns the ID, since the memory behind an image can be exported as any number of file
    // descriptors. The size is the image's, which can exceed the frames decoded into it.
    pub fn create_from_dma_buf(id: u64, dma_buf: LinuxDmaBufHandle) -> ErrorOr<Self> {
        Ok(Self { dma_buf, id })
    }

    pub fn dma_buf(&self) -> &LinuxDmaBufHandle {
        &self.dma_buf
    }
}

#[cfg(windows)]
impl VideoSurface {
    // An NV12 or P010 Direct3D 12 texture, shared through an NT handle. The decoder assigns the ID, since one texture
    // can be shared through any number of handles. The size is the texture's, which can exceed the frames decoded into
    // it.
    pub fn create_from_shared_texture(
        id: u64,
        shared_handle: libipc_rust::wire::File,
        size: IntSize,
        bit_depth: u8,
    ) -> ErrorOr<Self> {
        if size.is_empty() || !(8..=10).contains(&bit_depth) {
            return Err(ak::error::Error::from_string_literal(
                "A shared video texture must be non-empty and hold 8 or 10 bits per sample",
            ));
        }
        Ok(Self {
            shared_texture_handle: shared_handle,
            size,
            bit_depth,
            id,
        })
    }

    pub fn shared_texture_handle(&self) -> &libipc_rust::wire::File {
        &self.shared_texture_handle
    }

    pub fn bit_depth(&self) -> u8 {
        self.bit_depth
    }
}

impl Encode for VideoSurface {
    #[cfg(target_os = "macos")]
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.append_attachment(libipc_rust::Attachment::from_mach_port(
            self.create_mach_port(),
            libipc_rust::mach::MACH_MSG_TYPE_MOVE_SEND,
        ));
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.id())?;
        encoder.encode(self.dma_buf())
    }

    #[cfg(windows)]
    fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
        encoder.encode(&self.id())?;
        encoder.encode(&self.size())?;
        encoder.encode(&self.bit_depth())?;
        encoder.encode(self.shared_texture_handle())
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    fn encode(&self, _: &mut Encoder) -> Result<(), EncodeError> {
        Err(EncodeError::InvalidValue(
            "This platform has no video surfaces to encode",
        ))
    }
}

impl Decode for VideoSurface {
    #[cfg(target_os = "macos")]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let (port, message_right) = decoder.take_attachment()?.into_mach_port();
        if message_right != libipc_rust::mach::MACH_MSG_TYPE_MOVE_SEND {
            return Err(DecodeError::InvalidValue(
                "VideoSurface attachment is not a moved send right",
            ));
        }
        Self::create_from_mach_port(&port).map_err(|error| DecodeError::InvalidValue(error.string_literal()))
    }

    #[cfg(target_os = "linux")]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let id = decoder.decode::<u64>()?;
        let dma_buf = decoder.decode::<LinuxDmaBufHandle>()?;
        Self::create_from_dma_buf(id, dma_buf).map_err(|error| DecodeError::InvalidValue(error.string_literal()))
    }

    #[cfg(windows)]
    fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        let id = decoder.decode::<u64>()?;
        let size = decoder.decode::<IntSize>()?;
        let bit_depth = decoder.decode::<u8>()?;
        let shared_handle = decoder.decode::<libipc_rust::wire::File>()?;
        Self::create_from_shared_texture(id, shared_handle, size, bit_depth)
            .map_err(|error| DecodeError::InvalidValue(error.string_literal()))
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    fn decode(_: &mut Decoder<'_>) -> Result<Self, DecodeError> {
        Err(DecodeError::InvalidValue(
            "This platform has no video surfaces to decode",
        ))
    }
}

#[cfg(target_os = "macos")]
mod io_surface {
    use crate::color::coding_independent_code_points::VideoFullRangeFlag;
    use crate::core_foundation::{CFRelease, CFRetain};
    use crate::gfx::Size;
    use crate::limits::MAX_VIDEO_FRAME_DIMENSION;
    use crate::subsampling::Subsampling;
    use ak::error::{Error, ErrorOr};
    use libipc_rust::mach::{MachPort, PortName, PortRight};
    use std::ffi::c_void;
    use std::ptr::NonNull;

    type IOSurfaceRef = *mut c_void;

    #[link(name = "IOSurface", kind = "framework")]
    unsafe extern "C" {
        fn IOSurfaceLookupFromMachPort(port: PortName) -> IOSurfaceRef;
        fn IOSurfaceCreateMachPort(surface: IOSurfaceRef) -> PortName;
        fn IOSurfaceGetID(surface: IOSurfaceRef) -> u32;
        fn IOSurfaceGetPixelFormat(surface: IOSurfaceRef) -> u32;
        fn IOSurfaceGetPlaneCount(surface: IOSurfaceRef) -> usize;
        fn IOSurfaceGetAllocSize(surface: IOSurfaceRef) -> usize;
        fn IOSurfaceGetWidthOfPlane(surface: IOSurfaceRef, plane: usize) -> usize;
        fn IOSurfaceGetHeightOfPlane(surface: IOSurfaceRef, plane: usize) -> usize;
        fn IOSurfaceGetBytesPerRowOfPlane(surface: IOSurfaceRef, plane: usize) -> usize;
        fn IOSurfaceGetBaseAddress(surface: IOSurfaceRef) -> *mut c_void;
        fn IOSurfaceGetBaseAddressOfPlane(surface: IOSurfaceRef, plane: usize) -> *mut c_void;
    }

    // An IOSurface of which this holds one reference.
    pub struct IOSurfaceHandle {
        reference: NonNull<c_void>,
    }

    // SAFETY: An IOSurface may be retained, released and queried from any thread.
    unsafe impl Send for IOSurfaceHandle {}
    // SAFETY: An IOSurface may be queried from several threads at once.
    unsafe impl Sync for IOSurfaceHandle {}

    impl IOSurfaceHandle {
        pub fn from_mach_port(port: &MachPort) -> ErrorOr<Self> {
            // NOTE: This call does not destroy the port
            // SAFETY: The lookup only reads the port, and returns null when the port does not refer to a surface.
            let reference = unsafe { IOSurfaceLookupFromMachPort(port.name()) };
            let Some(reference) = NonNull::new(reference) else {
                return Err(Error::from_string_literal("Port is not an IOSurface send right"));
            };
            Ok(Self { reference })
        }

        // Adopts a surface owned by someone else, such as one a decoder hands back, by retaining it.
        // The pointer must be a live IOSurfaceRef.
        #[allow(clippy::missing_safety_doc)]
        pub unsafe fn from_ref(io_surface_ref: *mut c_void) -> Self {
            let reference = NonNull::new(io_surface_ref).expect("an IOSurface to adopt");
            // SAFETY: The caller passes a live IOSurface.
            unsafe { CFRetain(reference.as_ptr()) };
            Self { reference }
        }

        pub fn create_mach_port(&self) -> MachPort {
            // SAFETY: The surface is live for as long as this holds its reference.
            let port = unsafe { IOSurfaceCreateMachPort(self.reference.as_ptr()) };
            MachPort::adopt(port, PortRight::Send)
        }

        pub fn id(&self) -> u32 {
            // SAFETY: The surface is live for as long as this holds its reference.
            unsafe { IOSurfaceGetID(self.reference.as_ptr()) }
        }

        // The four character code the surface was allocated with, such as '420v' for biplanar 8-bit YCbCr.
        pub fn pixel_format(&self) -> u32 {
            // SAFETY: The surface is live for as long as this holds its reference.
            unsafe { IOSurfaceGetPixelFormat(self.reference.as_ptr()) }
        }

        pub fn plane_count(&self) -> usize {
            // SAFETY: The surface is live for as long as this holds its reference.
            unsafe { IOSurfaceGetPlaneCount(self.reference.as_ptr()) }
        }

        pub fn alloc_size(&self) -> usize {
            // SAFETY: The surface is live for as long as this holds its reference.
            unsafe { IOSurfaceGetAllocSize(self.reference.as_ptr()) }
        }

        pub fn plane_width(&self, plane: usize) -> usize {
            // SAFETY: The surface is live for as long as this holds its reference.
            unsafe { IOSurfaceGetWidthOfPlane(self.reference.as_ptr(), plane) }
        }

        pub fn plane_height(&self, plane: usize) -> usize {
            // SAFETY: The surface is live for as long as this holds its reference.
            unsafe { IOSurfaceGetHeightOfPlane(self.reference.as_ptr(), plane) }
        }

        pub fn bytes_per_row_of_plane(&self, plane: usize) -> usize {
            // SAFETY: The surface is live for as long as this holds its reference.
            unsafe { IOSurfaceGetBytesPerRowOfPlane(self.reference.as_ptr(), plane) }
        }

        pub fn data(&self) -> *mut c_void {
            // SAFETY: The surface is live for as long as this holds its reference.
            unsafe { IOSurfaceGetBaseAddress(self.reference.as_ptr()) }
        }

        pub fn data_of_plane(&self, plane: usize) -> *mut c_void {
            // SAFETY: The surface is live for as long as this holds its reference.
            unsafe { IOSurfaceGetBaseAddressOfPlane(self.reference.as_ptr(), plane) }
        }

        pub fn core_foundation_pointer(&self) -> *mut c_void {
            self.reference.as_ptr()
        }
    }

    impl Drop for IOSurfaceHandle {
        fn drop(&mut self) {
            // SAFETY: This gives up the one reference that it holds.
            unsafe { CFRelease(self.reference.as_ptr()) };
        }
    }

    const fn four_character_code(code: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*code)
    }

    // The formats a platform decoder hands back hold luma alone in the first plane and the two chroma components
    // interleaved in the second. An RGB picture is held in the same layout, with green as luma, then blue and red.
    // A format with alpha holds it in a third plane the size of the first.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct VideoSurfacePixelFormat {
        pub pixel_format: u32,
        pub bit_depth: u8,
        pub subsampling: Subsampling,
        pub range: VideoFullRangeFlag,
        pub has_alpha: bool,
    }

    impl VideoSurfacePixelFormat {
        const fn new(
            code: &[u8; 4],
            bit_depth: u8,
            subsampling: Subsampling,
            range: VideoFullRangeFlag,
            has_alpha: bool,
        ) -> Self {
            Self {
                pixel_format: four_character_code(code),
                bit_depth,
                subsampling,
                range,
                has_alpha,
            }
        }

        pub const fn plane_count(&self) -> usize {
            if self.has_alpha { 3 } else { 2 }
        }
    }

    const VIDEO_SURFACE_PIXEL_FORMATS: [VideoSurfacePixelFormat; 13] = [
        VideoSurfacePixelFormat::new(b"420v", 8, Subsampling::yuv420(), VideoFullRangeFlag::Studio, false),
        VideoSurfacePixelFormat::new(b"420f", 8, Subsampling::yuv420(), VideoFullRangeFlag::Full, false),
        VideoSurfacePixelFormat::new(b"x420", 10, Subsampling::yuv420(), VideoFullRangeFlag::Studio, false),
        VideoSurfacePixelFormat::new(b"xf20", 10, Subsampling::yuv420(), VideoFullRangeFlag::Full, false),
        VideoSurfacePixelFormat::new(b"422v", 8, Subsampling::yuv422(), VideoFullRangeFlag::Studio, false),
        VideoSurfacePixelFormat::new(b"422f", 8, Subsampling::yuv422(), VideoFullRangeFlag::Full, false),
        VideoSurfacePixelFormat::new(b"x422", 10, Subsampling::yuv422(), VideoFullRangeFlag::Studio, false),
        VideoSurfacePixelFormat::new(b"xf22", 10, Subsampling::yuv422(), VideoFullRangeFlag::Full, false),
        VideoSurfacePixelFormat::new(b"444v", 8, Subsampling::yuv444(), VideoFullRangeFlag::Studio, false),
        VideoSurfacePixelFormat::new(b"444f", 8, Subsampling::yuv444(), VideoFullRangeFlag::Full, false),
        VideoSurfacePixelFormat::new(b"x444", 10, Subsampling::yuv444(), VideoFullRangeFlag::Studio, false),
        VideoSurfacePixelFormat::new(b"xf44", 10, Subsampling::yuv444(), VideoFullRangeFlag::Full, false),
        VideoSurfacePixelFormat::new(b"v0a8", 8, Subsampling::yuv420(), VideoFullRangeFlag::Studio, true),
    ];

    // The formats that hold a picture of the given bit depth and subsampling, one per range. Empty if there are none.
    pub fn video_surface_pixel_formats_holding(
        bit_depth: u8,
        subsampling: Subsampling,
        has_alpha: bool,
    ) -> Vec<VideoSurfacePixelFormat> {
        // A picture deeper than any format is held in the deepest one.
        let format_bit_depth = if bit_depth > 8 { 10 } else { 8 };
        let mut formats = Vec::with_capacity(2);
        for format in &VIDEO_SURFACE_PIXEL_FORMATS {
            if format.bit_depth == format_bit_depth
                && format.subsampling == subsampling
                && format.has_alpha == has_alpha
            {
                formats.push(*format);
            }
        }
        formats
    }

    pub fn video_surface_pixel_format(pixel_format: u32) -> Option<VideoSurfacePixelFormat> {
        VIDEO_SURFACE_PIXEL_FORMATS
            .iter()
            .find(|format| format.pixel_format == pixel_format)
            .copied()
    }

    pub fn validate_video_surface(io_surface: &IOSurfaceHandle) -> ErrorOr<()> {
        let format = video_surface_pixel_format(io_surface.pixel_format());
        let Some(format) = format.filter(|format| io_surface.plane_count() == format.plane_count()) else {
            return Err(Error::from_string_literal("Video surface is not in a supported format"));
        };

        let width = io_surface.plane_width(0);
        let height = io_surface.plane_height(0);
        if width == 0
            || height == 0
            || width > MAX_VIDEO_FRAME_DIMENSION as usize
            || height > MAX_VIDEO_FRAME_DIMENSION as usize
        {
            return Err(Error::from_string_literal("Video surface has an unsupported size"));
        }

        let bytes_per_sample: usize = if format.bit_depth > 8 { 2 } else { 1 };
        let chroma_size = format
            .subsampling
            .subsampled_size(Size::new(width as u32, height as u32));
        let chroma_width = chroma_size.width() as usize;
        let chroma_height = chroma_size.height() as usize;
        struct PlaneExtent {
            width: usize,
            height: usize,
            row_byte_count: usize,
        }
        let required_extents = [
            PlaneExtent {
                width,
                height,
                row_byte_count: width.wrapping_mul(bytes_per_sample),
            },
            PlaneExtent {
                width: chroma_width,
                height: chroma_height,
                row_byte_count: chroma_width.wrapping_mul(2).wrapping_mul(bytes_per_sample),
            },
            PlaneExtent {
                width,
                height,
                row_byte_count: width.wrapping_mul(bytes_per_sample),
            },
        ];

        let base = io_surface.data() as usize;
        for (plane, required) in required_extents.iter().enumerate().take(format.plane_count()) {
            let plane_height = io_surface.plane_height(plane);
            let stride = io_surface.bytes_per_row_of_plane(plane);
            if io_surface.plane_width(plane) < required.width
                || plane_height < required.height
                || stride < required.row_byte_count
            {
                return Err(Error::from_string_literal(
                    "Video surface plane is smaller than its format requires",
                ));
            }

            let plane_base = io_surface.data_of_plane(plane) as usize;
            if plane_base < base {
                return Err(Error::from_string_literal(
                    "Video surface plane starts outside the surface",
                ));
            }
            let plane_byte_count = stride.checked_mul(plane_height);
            let plane_end = plane_byte_count
                .and_then(|plane_byte_count| plane_base.wrapping_sub(base).checked_add(plane_byte_count));
            if plane_end.is_none_or(|plane_end| plane_end > io_surface.alloc_size()) {
                return Err(Error::from_string_literal(
                    "Video surface plane extends past the surface",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux_dma_buf {
    use crate::gfx::IntSize;
    use libipc_rust::wire::{Decode, DecodeError, Decoder, Encode, EncodeError, Encoder, File};
    use std::fmt;

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct LinuxDmaBufPlane {
        pub object_index: u32,
        pub offset: u32,
        pub pitch: u32,
    }

    // How an image's pixels lay out in its dma-buf objects: a DRM fourcc, and a modifier for its tiling or compression.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct LinuxDmaBufFormat {
        pub drm_format: u32,
        pub modifier: u64,
    }

    // An image in one or more dma-buf objects. The format and modifier say how many planes it has and how each lays out
    // its pixels, and each plane lies in one of the objects.
    #[derive(Debug, Default)]
    pub struct LinuxDmaBufHandle {
        pub size: IntSize,
        pub drm_format: u32,
        pub modifier: u64,
        pub objects: Vec<File>,
        pub planes: Vec<LinuxDmaBufPlane>,
    }

    impl LinuxDmaBufHandle {
        pub const MAXIMUM_PLANE_COUNT: usize = 4;

        pub fn format(&self) -> LinuxDmaBufFormat {
            LinuxDmaBufFormat {
                drm_format: self.drm_format,
                modifier: self.modifier,
            }
        }
    }

    const DRM_FORMAT_MOD_LINEAR: u64 = 0;
    const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

    fn modifier_vendor_name(modifier: u64) -> Option<&'static str> {
        match (modifier >> 56) & 0xff {
            0x01 => Some("Intel"),
            0x02 => Some("AMD"),
            0x03 => Some("NVIDIA"),
            0x04 => Some("Samsung"),
            0x05 => Some("Qualcomm"),
            0x06 => Some("Vivante"),
            0x07 => Some("Broadcom"),
            0x08 => Some("Arm"),
            0x09 => Some("Allwinner"),
            0x0a => Some("Amlogic"),
            0x0b => Some("MediaTek"),
            0x0c => Some("Apple"),
            _ => None,
        }
    }

    // The fourcc is given by its characters, and the modifier by its vendor's name and the rest of its value.
    impl fmt::Display for LinuxDmaBufFormat {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            let fourcc = self.drm_format.to_le_bytes();
            let fourcc_is_printable = fourcc.iter().all(|character| (0x20..=0x7e).contains(character));
            if fourcc_is_printable {
                let fourcc: String = fourcc.iter().map(|&character| char::from(character)).collect();
                formatter.write_str(fourcc.trim_end_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']))?;
            } else {
                write!(formatter, "{:#08x}", self.drm_format)?;
            }
            formatter.write_str(", ")?;

            if self.modifier == DRM_FORMAT_MOD_LINEAR {
                return formatter.write_str("linear");
            }
            if self.modifier == DRM_FORMAT_MOD_INVALID {
                return formatter.write_str("invalid modifier");
            }
            if let Some(vendor) = modifier_vendor_name(self.modifier) {
                return write!(formatter, "{} {:#x}", vendor, self.modifier & 0x00ff_ffff_ffff_ffff);
            }
            write!(formatter, "{:#016x}", self.modifier)
        }
    }

    impl Encode for LinuxDmaBufHandle {
        fn encode(&self, encoder: &mut Encoder) -> Result<(), EncodeError> {
            encoder.encode(&self.size)?;
            encoder.encode(&self.drm_format)?;
            encoder.encode(&self.modifier)?;
            encoder.encode(&self.planes.len())?;
            for plane in &self.planes {
                encoder.encode(&plane.object_index)?;
                encoder.encode(&plane.offset)?;
                encoder.encode(&plane.pitch)?;
            }
            encoder.encode(&self.objects.len())?;
            for object in &self.objects {
                encoder.encode(object)?;
            }
            Ok(())
        }
    }

    impl Decode for LinuxDmaBufHandle {
        fn decode(decoder: &mut Decoder<'_>) -> Result<Self, DecodeError> {
            let mut dma_buf = LinuxDmaBufHandle {
                size: decoder.decode::<IntSize>()?,
                drm_format: decoder.decode::<u32>()?,
                modifier: decoder.decode::<u64>()?,
                ..Default::default()
            };

            let plane_count = decoder.decode::<usize>()?;
            if plane_count == 0 || plane_count > Self::MAXIMUM_PLANE_COUNT {
                return Err(DecodeError::InvalidValue(
                    "dma-buf image has an unusable number of planes",
                ));
            }
            for _ in 0..plane_count {
                let plane = LinuxDmaBufPlane {
                    object_index: decoder.decode::<u32>()?,
                    offset: decoder.decode::<u32>()?,
                    pitch: decoder.decode::<u32>()?,
                };
                dma_buf.planes.push(plane);
            }

            let object_count = decoder.decode::<usize>()?;
            if object_count == 0 || object_count > Self::MAXIMUM_PLANE_COUNT {
                return Err(DecodeError::InvalidValue(
                    "dma-buf image has an unusable number of objects",
                ));
            }
            for _ in 0..object_count {
                dma_buf.objects.push(decoder.decode::<File>()?);
            }

            for plane in &dma_buf.planes {
                if plane.object_index as usize >= dma_buf.objects.len() {
                    return Err(DecodeError::InvalidValue(
                        "dma-buf image plane refers to an object it does not have",
                    ));
                }
            }
            Ok(dma_buf)
        }
    }
}
