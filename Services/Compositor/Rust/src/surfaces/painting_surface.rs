/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A surface the Compositor paints into, which the core and the C++ around it share by reference counting: a pointer to
//! a `Gfx::PaintingSurface` is the `PaintingSurface` of an `Rc`. The Skia part of the surface is C++, and the surface
//! owns it. Only the Compositor's main thread may retain, release or read a surface. GPU textures are optional.

use crate::cpp_object::{CppObject, FfiCppObject};
use crate::raster_host::{FfiCanvasState, FfiSurfacePixels};
use crate::surfaces::canvas_state::{Edges, round_to_int};
use crate::surfaces::gpu_composition::{self, GpuSide};
use libgfx_rust::{FloatPoint, FloatSize, IntRect, IntSize};
use std::cell::{Cell, OnceCell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PixelRange {
    Standard,
    Extended,
}

/// The initial scale and translation of a paint, with a clip in target pixels.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TargetState {
    pub scale_x: f32,
    pub scale_y: f32,
    pub translate_x: f32,
    pub translate_y: f32,
    pub device_clip: IntRect,
    pub draws_lcd_text: bool,
}

impl TargetState {
    pub fn new(size: IntSize, draws_lcd_text: bool) -> Self {
        Self {
            scale_x: 1.0,
            scale_y: 1.0,
            translate_x: 0.0,
            translate_y: 0.0,
            device_clip: IntRect::new(0, 0, size.width, size.height),
            draws_lcd_text,
        }
    }

    pub fn transformed(mut self, scale: FloatSize, translation: FloatPoint) -> Self {
        self.translate_x += self.scale_x * translation.x;
        self.translate_y += self.scale_y * translation.y;
        self.scale_x *= scale.width;
        self.scale_y *= scale.height;
        self
    }

    pub fn translated(self, x: f32, y: f32) -> Self {
        self.transformed(
            FloatSize {
                width: 1.0,
                height: 1.0,
            },
            FloatPoint { x, y },
        )
    }

    pub fn clipped(mut self, rect: IntRect) -> Self {
        if self.scale_x == 1.0 && self.scale_y == 1.0 && self.translate_x == 0.0 && self.translate_y == 0.0 {
            self.device_clip = self.device_clip.intersected(rect);
            return self;
        }
        if rect.is_empty() {
            self.device_clip = IntRect::default();
            return self;
        }
        let x = |edge: i32| round_to_int(self.scale_x * edge as f32 + self.translate_x);
        let y = |edge: i32| round_to_int(self.scale_y * edge as f32 + self.translate_y);
        let [left, right] = [x(rect.x), x(rect.x.saturating_add(rect.width))];
        let [top, bottom] = [y(rect.y), y(rect.y.saturating_add(rect.height))];
        self.device_clip = Edges::of(self.device_clip)
            .intersected(Edges {
                left: left.min(right),
                right: left.max(right),
                top: top.min(bottom),
                bottom: top.max(bottom),
            })
            .to_int_rect();
        self
    }

    pub fn in_part(self, part: IntRect) -> Self {
        Self {
            device_clip: self.device_clip.intersected(part).translated(-part.x, -part.y),
            translate_x: self.translate_x - part.x as f32,
            translate_y: self.translate_y - part.y as f32,
            ..self
        }
    }
}

impl From<TargetState> for FfiCanvasState {
    fn from(state: TargetState) -> Self {
        Self {
            scale_x: state.scale_x,
            scale_y: state.scale_y,
            translate_x: state.translate_x,
            translate_y: state.translate_y,
            device_clip: state.device_clip,
            draws_lcd_text: state.draws_lcd_text,
            is_scale_translate: true,
            clip_is_rect: true,
        }
    }
}

#[repr(C)]
pub struct SurfaceDesc {
    pub size: IntSize,
    pub pixel_range: PixelRange,
    pub gpu_backend_context: *const c_void,
    pub draws_lcd_text: bool,
    /// The backing lease keeps the initial pixel address and color bytes live.
    pub pixels: FfiSurfacePixels,
    pub byte_length: usize,
}

struct SharedBuffer {
    lease: CppObject,
    is_in_use: unsafe extern "C" fn(*mut c_void) -> bool,
}

struct Backing {
    lease: CppObject,
    gpu_side: RefCell<GpuSide>,
    // The shared buffer outlives the GPU view of it.
    shared_buffer: OnceCell<SharedBuffer>,
    view_used: Cell<bool>,
}

#[repr(u8)]
pub enum SurfaceAccess {
    Inspect,
    Draw,
    Read,
    Write,
}

pub struct PaintingSurface {
    pub(super) desc: SurfaceDesc,
    backing: Backing,
    target_state: Cell<TargetState>,
}

impl PaintingSurface {
    pub fn target_state(&self) -> TargetState {
        self.target_state.get()
    }

    pub fn with_target_state<T>(&self, state: TargetState, run: impl FnOnce() -> T) -> T {
        let previous = self.target_state.replace(state);
        let _restore = ak::ScopeGuard::new(|| self.target_state.set(previous));
        run()
    }

    pub fn size(&self) -> IntSize {
        self.desc.size
    }

    pub fn pixel_range(&self) -> PixelRange {
        self.desc.pixel_range
    }

    pub fn gpu_side(&self) -> &RefCell<GpuSide> {
        &self.backing.gpu_side
    }

    pub fn shares_backend_with(&self, other: &PaintingSurface) -> bool {
        self.gpu_backend_context() == other.gpu_backend_context()
    }

    /// Null for a surface in memory.
    pub fn gpu_backend_context(&self) -> *const c_void {
        self.desc.gpu_backend_context
    }

    pub fn direct_pixels(&self) -> bool {
        !self.desc.pixels.data.is_null() && !self.backing.view_used.get()
    }

    pub fn has_shared_buffer(&self) -> bool {
        self.backing.shared_buffer.get().is_some()
    }

    pub fn shared_buffer_is_in_use(&self) -> bool {
        self.backing.shared_buffer.get().is_some_and(|bitmap| {
            // SAFETY: The lease keeps the bitmap alive.
            unsafe { (bitmap.is_in_use)(bitmap.lease.as_ptr()) }
        })
    }

    pub fn as_ffi(self: &Rc<Self>) -> *const PaintingSurface {
        Rc::as_ptr(self)
    }

    /// # Safety
    ///
    /// `surface` must be a live surface, which then has one more owner.
    pub unsafe fn retained_from_ffi(surface: *const PaintingSurface) -> Rc<PaintingSurface> {
        assert!(!surface.is_null(), "the C++ side passes a surface");
        // SAFETY: The caller passes the PaintingSurface of a live Rc.
        unsafe {
            Rc::increment_strong_count(surface);
            Rc::from_raw(surface)
        }
    }

    /// # Safety
    ///
    /// `surface` must be a surface whose one reference the caller hands over, or null.
    pub unsafe fn adopted_from_ffi(surface: *const PaintingSurface) -> Option<Rc<PaintingSurface>> {
        if surface.is_null() {
            return None;
        }
        // SAFETY: The caller hands over one reference to the PaintingSurface of a live Rc.
        Some(unsafe { Rc::from_raw(surface) })
    }

    pub fn into_ffi(surface: Rc<PaintingSurface>) -> *const PaintingSurface {
        Rc::into_raw(surface)
    }
}

/// # Safety
///
/// `lease` owns the backing and keeps the descriptor's pixels and color bytes
/// live until it is destroyed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_painting_surface_create(
    desc: SurfaceDesc,
    lease: FfiCppObject,
) -> *const PaintingSurface {
    // SAFETY: The caller transfers the live backing lease with its destructor.
    let lease = unsafe { CppObject::adopt(lease) }.expect("a surface has a backing");
    let target_state = Cell::new(TargetState::new(desc.size, desc.draws_lcd_text));
    PaintingSurface::into_ffi(Rc::new(PaintingSurface {
        desc,
        backing: Backing {
            lease,
            gpu_side: RefCell::default(),
            shared_buffer: OnceCell::new(),
            view_used: Cell::new(false),
        },
        target_state,
    }))
}

/// # Safety
///
/// The caller transfers the live buffer and its destructor. The use check reads only that buffer.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_painting_surface_adopt_shared_buffer(
    surface: &PaintingSurface,
    buffer: FfiCppObject,
    is_in_use: unsafe extern "C" fn(*mut c_void) -> bool,
) {
    // SAFETY: The caller transfers ownership with the destructor.
    let lease = unsafe { CppObject::adopt(buffer) }.expect("a shared buffer has a lease");
    assert!(
        surface
            .backing
            .shared_buffer
            .set(SharedBuffer { lease, is_in_use })
            .is_ok()
    );
}

/// # Safety
///
/// `surface` must be a live surface.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_painting_surface_retain(surface: *const PaintingSurface) {
    assert!(!surface.is_null(), "the C++ side passes a surface");
    // SAFETY: The caller passes the PaintingSurface of a live Rc.
    unsafe { Rc::increment_strong_count(surface) };
}

/// # Safety
///
/// `surface` must be a live surface of which the caller owns a reference.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn compositor_painting_surface_release(surface: *const PaintingSurface) {
    assert!(!surface.is_null(), "the C++ side passes a surface");
    // SAFETY: The caller gives up one of its references to the PaintingSurface of a live Rc.
    unsafe { Rc::decrement_strong_count(surface) };
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_painting_surface_backing(surface: &PaintingSurface, access: SurfaceAccess) -> *mut c_void {
    match access {
        SurfaceAccess::Inspect => return surface.backing.lease.as_ptr(),
        SurfaceAccess::Draw => {}
        SurfaceAccess::Read => gpu_composition::before_memory_access(surface, false),
        SurfaceAccess::Write => gpu_composition::before_memory_access(surface, true),
    }
    surface.backing.view_used.set(true);
    surface.backing.lease.as_ptr()
}

/// Handles the copy when native composition is active.
#[unsafe(no_mangle)]
pub extern "C" fn compositor_painting_surface_copy_on_gpu(target: &PaintingSurface, source: &PaintingSurface) -> bool {
    let Some(composition) = gpu_composition::main_composition() else {
        return false;
    };
    // SAFETY: Every surface is the value of an Rc, and C++ passes live ones.
    let (target, source) = unsafe {
        (
            PaintingSurface::retained_from_ffi(target),
            PaintingSurface::retained_from_ffi(source),
        )
    };
    composition.copy_surface(&target, &source);
    true
}

#[unsafe(no_mangle)]
pub extern "C" fn compositor_painting_surface_description(surface: &PaintingSurface) -> *const SurfaceDesc {
    &raw const surface.desc
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        pub static DESTROYED_SKIA_SURFACES: Cell<usize> = const { Cell::new(0) };
    }

    unsafe extern "C" fn count_destroyed_skia_surface(_: *mut c_void) {
        DESTROYED_SKIA_SURFACES.with(|count| count.set(count.get() + 1));
    }

    pub fn surface_for_testing(size: IntSize, gpu_backend_context: usize) -> Rc<PaintingSurface> {
        // SAFETY: The Skia part is a dangling pointer that only the counting destroy function sees.
        let surface = unsafe {
            compositor_painting_surface_create(
                SurfaceDesc {
                    size,
                    gpu_backend_context: gpu_backend_context as *const c_void,
                    pixel_range: PixelRange::Standard,
                    draws_lcd_text: false,
                    pixels: FfiSurfacePixels::default(),
                    byte_length: 0,
                },
                FfiCppObject {
                    object: std::ptr::dangling_mut::<u8>().cast(),
                    destroy: Some(count_destroyed_skia_surface),
                },
            )
        };
        // SAFETY: The surface was just made with one reference, which this takes over.
        unsafe { PaintingSurface::adopted_from_ffi(surface) }.expect("a new surface")
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    #[test]
    fn skia_part_is_destroyed_with_the_last_reference_from_either_side() {
        let before = DESTROYED_SKIA_SURFACES.with(|count| count.get());
        let surface = surface_for_testing(IntSize { width: 4, height: 3 }, 0);
        let pointer = surface.as_ffi();
        // SAFETY: The surface is live, and the reference taken here is given up below.
        unsafe { compositor_painting_surface_retain(pointer) };
        drop(surface);
        assert_eq!(DESTROYED_SKIA_SURFACES.with(|count| count.get()), before);
        // SAFETY: The reference taken above is given up.
        unsafe { compositor_painting_surface_release(pointer) };
        assert_eq!(DESTROYED_SKIA_SURFACES.with(|count| count.get()), before + 1);
    }

    #[test]
    fn surfaces_share_a_backend_by_its_context() {
        let size = IntSize { width: 1, height: 1 };
        let gpu = surface_for_testing(size, 0x10);
        let same_gpu = surface_for_testing(size, 0x10);
        let cpu = surface_for_testing(size, 0);
        assert!(gpu.shares_backend_with(&same_gpu));
        assert!(!gpu.shares_backend_with(&cpu));
    }
}
