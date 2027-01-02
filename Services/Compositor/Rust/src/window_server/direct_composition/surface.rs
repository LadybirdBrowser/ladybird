/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A surface that DirectComposition shows as it is, as the content of visuals: a texture of a Direct3D 11 device, which
//! its composition texture is made of, shared with the Direct3D 12 device that Skia paints with.

use super::device::d3d11_device_holds_released_texture;
use crate::cpp_object::CppObject;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use windows::Win32::Graphics::Direct3D11::{ID3D11Fence, ID3D11Texture2D};
use windows::Win32::Graphics::DirectComposition::{IDCompositionDevice4, IDCompositionTexture};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_ALPHA_MODE, DXGI_ALPHA_MODE_IGNORE, DXGI_ALPHA_MODE_PREMULTIPLIED};
use windows::core::Interface;

/// Shows a whole surface as the content of visuals. A visual that shows only a part of the surface clips the rest.
///
/// All visuals that show a surface at the same time have to share one composition texture: With two of them, the window
/// server allocates the size of the surface each time it changes, and keeps that even once this process has ended.
struct CompositionTexture {
    window_server_id: u64,
    texture: IDCompositionTexture,
    alpha_mode: Cell<DXGI_ALPHA_MODE>,
    count_of_visuals_that_need_blending: Cell<usize>,
}

/// A composition texture as the content of one visual, which holds this for as long as it shows the texture.
pub(super) struct ShownTexture {
    composition_texture: Rc<CompositionTexture>,
    needs_blending: bool,
}

impl ShownTexture {
    fn new(composition_texture: Rc<CompositionTexture>, needs_blending: bool) -> windows::core::Result<Self> {
        if needs_blending {
            let count = &composition_texture.count_of_visuals_that_need_blending;
            count.set(count.get() + 1);
        }
        let shown = Self {
            composition_texture,
            needs_blending,
        };
        shown.composition_texture.update_alpha_mode()?;
        Ok(shown)
    }

    pub(super) fn texture(&self) -> &IDCompositionTexture {
        &self.composition_texture.texture
    }
}

impl Drop for ShownTexture {
    fn drop(&mut self) {
        if self.needs_blending {
            let count = &self.composition_texture.count_of_visuals_that_need_blending;
            count.set(count.get() - 1);
            if let Err(error) = self.composition_texture.update_alpha_mode() {
                ak::warnln!("Compositor: Unable to stop blending a surface: {error}");
            }
        }
    }
}

impl CompositionTexture {
    /// The alpha mode is one for all visuals that show the surface, even those of a window that keeps an earlier frame.
    /// A change takes effect with the next commit.
    fn update_alpha_mode(&self) -> windows::core::Result<()> {
        let alpha_mode = if self.count_of_visuals_that_need_blending.get() > 0 {
            DXGI_ALPHA_MODE_PREMULTIPLIED
        } else {
            DXGI_ALPHA_MODE_IGNORE
        };
        if self.alpha_mode.get() != alpha_mode {
            // SAFETY: The texture is live.
            unsafe { self.texture.SetAlphaMode(alpha_mode) }?;
            self.alpha_mode.set(alpha_mode);
        }
        Ok(())
    }

    /// A composition texture has no fence for as long as any visual has it as its content, even a visual that is no
    /// longer in the tree. Once none does, and that is committed, it has a fence that reaches the value it gives once
    /// the window server has stopped reading it. One that became the content of a visual reads as before until that is
    /// committed.
    fn may_be_read_by_window_server(&self) -> bool {
        let mut value_once_available = 0;
        // SAFETY: The texture is live, and writes the value its fence reaches once it is available.
        let fence = unsafe {
            self.texture
                .GetAvailableFence::<ID3D11Fence>(&raw mut value_once_available)
        };
        let Ok(fence) = fence else {
            return true;
        };
        // SAFETY: The fence is live.
        let completed_value = unsafe { fence.GetCompletedValue() };
        completed_value < value_once_available
    }
}

pub struct SharedTexture {
    // Made on the Direct3D 11 device that the composition textures are checked for.
    texture: ID3D11Texture2D,
    // The `Gfx::D3DSharedTexture` that owns the texture as Skia's device opened it.
    _owner: CppObject,
    composition_textures: RefCell<Vec<Rc<CompositionTexture>>>,
}

impl Drop for SharedTexture {
    fn drop(&mut self) {
        d3d11_device_holds_released_texture();
    }
}

impl SharedTexture {
    /// # Safety
    ///
    /// `texture` must be a live `ID3D11Texture2D` made on the device from `d3d11_device`, or null.
    pub unsafe fn new(texture: *mut c_void, owner: CppObject) -> Option<Self> {
        Some(Self {
            // SAFETY: The caller lends a live texture, of which this takes a reference of its own.
            texture: unsafe { ID3D11Texture2D::from_raw_borrowed(&texture) }?.clone(),
            _owner: owner,
            composition_textures: RefCell::new(Vec::new()),
        })
    }

    /// Shows the surface in a visual, which needs blending unless every pixel it shows is opaque.
    pub(super) fn show_in_visual(
        &self,
        needs_blending: bool,
        window_server_id: u64,
        device: &IDCompositionDevice4,
    ) -> Option<ShownTexture> {
        self.composition_texture(window_server_id, device)
            .and_then(|composition_texture| ShownTexture::new(composition_texture, needs_blending))
            .inspect_err(|error| ak::warnln!("Compositor: Unable to show a surface by a composition texture: {error}"))
            .ok()
    }

    fn composition_texture(
        &self,
        window_server_id: u64,
        device: &IDCompositionDevice4,
    ) -> windows::core::Result<Rc<CompositionTexture>> {
        let mut composition_textures = self.composition_textures.borrow_mut();
        if let Some(composition_texture) = composition_textures
            .iter()
            .find(|composition_texture| composition_texture.window_server_id == window_server_id)
        {
            return Ok(composition_texture.clone());
        }
        composition_textures.retain(|composition_texture| {
            Rc::strong_count(composition_texture) > 1 || composition_texture.may_be_read_by_window_server()
        });
        // A composition texture made of the Direct3D 12 resource itself shows nothing, so it is made of the texture of
        // the Direct3D 11 device.
        // SAFETY: The texture is live, and was made on the device the composition textures are checked for.
        let texture = unsafe {
            let texture = device.CreateCompositionTexture(&self.texture)?;
            texture.SetAlphaMode(DXGI_ALPHA_MODE_PREMULTIPLIED)?;
            texture
        };
        let composition_texture = Rc::new(CompositionTexture {
            window_server_id,
            texture,
            alpha_mode: Cell::new(DXGI_ALPHA_MODE_PREMULTIPLIED),
            count_of_visuals_that_need_blending: Cell::new(0),
        });
        composition_textures.push(composition_texture.clone());
        Ok(composition_texture)
    }

    pub fn may_be_read_by_window_server(&self) -> bool {
        self.composition_textures
            .borrow()
            .iter()
            .any(|composition_texture| composition_texture.may_be_read_by_window_server())
    }
}
