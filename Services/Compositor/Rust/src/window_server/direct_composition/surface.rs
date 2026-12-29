/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A surface that DirectComposition shows as it is, as the content of a visual: a texture of a Direct3D 11 device, which
//! the composition textures that show parts of it are made of, shared with the Direct3D 12 device that Skia paints with.

use super::device::d3d11_device_holds_released_texture;
use crate::cpp_object::CppObject;
use libgfx_rust::IntRect;
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_U;
use windows::Win32::Graphics::Direct3D11::{ID3D11Fence, ID3D11Texture2D};
use windows::Win32::Graphics::DirectComposition::{IDCompositionDevice4, IDCompositionTexture};
use windows::Win32::Graphics::Dxgi::Common::DXGI_ALPHA_MODE;
use windows::core::Interface;

/// Shows a part of a surface as the content of visuals. The part is one of the texture and not of the visual, so each
/// part that is shown has a composition texture of its own, which keeps it for good.
pub(super) struct CompositionTexture {
    window_server_id: u64,
    texture: IDCompositionTexture,
    alpha_mode: DXGI_ALPHA_MODE,
    source_rect: IntRect,
}

impl CompositionTexture {
    pub(super) fn texture(&self) -> &IDCompositionTexture {
        &self.texture
    }

    pub(super) fn source_rect(&self) -> IntRect {
        self.source_rect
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

    /// The composition texture that the window server shows `source_rect` of the surface by. Whoever makes it the content
    /// of a visual holds it for as long as it is.
    pub(super) fn composition_texture_showing(
        &self,
        source_rect: IntRect,
        alpha_mode: DXGI_ALPHA_MODE,
        window_server_id: u64,
        device: &IDCompositionDevice4,
    ) -> Option<Rc<CompositionTexture>> {
        let mut composition_textures = self.composition_textures.borrow_mut();
        if let Some(composition_texture) = composition_textures.iter().find(|composition_texture| {
            composition_texture.window_server_id == window_server_id
                && composition_texture.alpha_mode == alpha_mode
                && composition_texture.source_rect == source_rect
        }) {
            return Some(composition_texture.clone());
        }
        composition_textures.retain(|composition_texture| {
            Rc::strong_count(composition_texture) > 1 || composition_texture.may_be_read_by_window_server()
        });
        let texture = match self.create_composition_texture(source_rect, alpha_mode, device) {
            Ok(texture) => texture,
            Err(error) => {
                ak::warnln!("Compositor: Unable to create a composition texture of a surface: {error}");
                return None;
            }
        };
        let composition_texture = Rc::new(CompositionTexture {
            window_server_id,
            texture,
            alpha_mode,
            source_rect,
        });
        composition_textures.push(composition_texture.clone());
        Some(composition_texture)
    }

    fn create_composition_texture(
        &self,
        source_rect: IntRect,
        alpha_mode: DXGI_ALPHA_MODE,
        device: &IDCompositionDevice4,
    ) -> windows::core::Result<IDCompositionTexture> {
        let rect = D2D_RECT_U {
            left: u32::try_from(source_rect.x).unwrap_or(0),
            top: u32::try_from(source_rect.y).unwrap_or(0),
            right: u32::try_from(source_rect.right()).unwrap_or(0),
            bottom: u32::try_from(source_rect.bottom()).unwrap_or(0),
        };
        // A composition texture made of the Direct3D 12 resource itself shows nothing, so it is made of the texture of
        // the Direct3D 11 device.
        // SAFETY: The texture is live, and was made on the device the composition textures are checked for. The rect is
        // read during the call.
        unsafe {
            let texture = device.CreateCompositionTexture(&self.texture)?;
            texture.SetAlphaMode(alpha_mode)?;
            texture.SetSourceRect(&raw const rect)?;
            Ok(texture)
        }
    }

    pub fn may_be_read_by_window_server(&self) -> bool {
        self.composition_textures
            .borrow()
            .iter()
            .any(|composition_texture| composition_texture.may_be_read_by_window_server())
    }
}
