/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The members of FontFace that are implemented in Rust.

use core::ffi::c_void;

use ak::Utf16String;
use libweb_rust::dom::bindings::HookException;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::hook_exception;
use crate::bindings::promise::promise_from_abi;
use crate::bindings::world::{self, BrandedCallContext, StoredPromise};

/// https://drafts.csswg.org/css-font-loading/#enumdef-fontfaceloadstatus
#[derive(Clone, Copy)]
pub(crate) enum FontFaceLoadStatus {
    Unloaded,
    Loading,
    Loaded,
    Error,
}

/// The descriptors of a FontFace that its attributes reflect, as web_css_font_face_descriptor() takes them.
#[derive(Clone, Copy)]
#[repr(u8)]
enum FontFaceDescriptor {
    Family = 0,
    Style = 1,
    Weight = 2,
    Stretch = 3,
    UnicodeRange = 4,
    FeatureSettings = 5,
    VariationSettings = 6,
    Display = 7,
    AscentOverride = 8,
    DescentOverride = 9,
    LineGapOverride = 10,
    SizeAdjust = 11,
}

/// The promises of a FontFace, as web_css_font_face_promise() takes them.
#[derive(Clone, Copy)]
#[repr(u8)]
enum FontFacePromise {
    Load = 0,
    Loaded = 1,
}

unsafe extern "C" {
    fn web_css_font_face_descriptor(font_face: *mut c_void, descriptor: FontFaceDescriptor) -> usize;
    fn web_css_font_face_set_descriptor(
        exception: *mut HookException,
        font_face: *mut c_void,
        descriptor: FontFaceDescriptor,
        value: usize,
    ) -> bool;
    fn web_css_font_face_status(font_face: *mut c_void) -> u8;
    fn web_css_font_face_promise(font_face: *mut c_void, promise: FontFacePromise) -> *mut c_void;
}

fn font_face_of(this: &CppInterface) -> *mut c_void {
    this.cell_ptr().as_ptr()
}

fn descriptor(this: &CppInterface, descriptor: FontFaceDescriptor) -> WebIdlResult<Utf16String> {
    // SAFETY: The FontFace is live, and LibWeb returns an owned string.
    Ok(unsafe { Utf16String::from_raw_owned(web_css_font_face_descriptor(font_face_of(this), descriptor)) })
}

fn set_descriptor(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    descriptor: FontFaceDescriptor,
    value: Utf16String,
) -> WebIdlResult<()> {
    let mut exception = HookException::new();
    // SAFETY: The slot holds no exception, the FontFace is live, and the string is lent for the call.
    let completed = unsafe {
        web_css_font_face_set_descriptor(&raw mut exception, font_face_of(this), descriptor, value.raw_identity())
    };
    if !completed {
        return Err(hook_exception(cx.vm(), &mut exception));
    }
    Ok(())
}

fn promise<'w>(
    this: &CppInterface,
    cx: &BrandedCallContext<'w>,
    promise: FontFacePromise,
) -> WebIdlResult<world::Promise<'w>> {
    // SAFETY: The FontFace is live, and LibWeb returns a live promise.
    let promise = unsafe { promise_from_abi(web_css_font_face_promise(font_face_of(this), promise)) };
    // NB: The promise is the [[FontStatusPromise]] of the font face, which every world reads.
    Ok(StoredPromise::from(promise).load(cx))
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-family
pub(crate) fn family(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::Family)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-family
pub(crate) fn set_family(this: &CppInterface, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::Family, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-style
pub(crate) fn style(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::Style)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-style
pub(crate) fn set_style(this: &CppInterface, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::Style, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-weight
pub(crate) fn weight(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::Weight)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-weight
pub(crate) fn set_weight(this: &CppInterface, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::Weight, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-stretch
pub(crate) fn stretch(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::Stretch)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-stretch
pub(crate) fn set_stretch(this: &CppInterface, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::Stretch, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-unicoderange
pub(crate) fn unicode_range(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::UnicodeRange)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-unicoderange
pub(crate) fn set_unicode_range(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::UnicodeRange, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-featuresettings
pub(crate) fn feature_settings(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::FeatureSettings)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-featuresettings
pub(crate) fn set_feature_settings(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::FeatureSettings, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-variationsettings
pub(crate) fn variation_settings(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::VariationSettings)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-variationsettings
pub(crate) fn set_variation_settings(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::VariationSettings, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-display
pub(crate) fn display(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::Display)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-display
pub(crate) fn set_display(this: &CppInterface, cx: &BrandedCallContext<'_>, value: Utf16String) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::Display, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-ascentoverride
pub(crate) fn ascent_override(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::AscentOverride)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-ascentoverride
pub(crate) fn set_ascent_override(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::AscentOverride, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-descentoverride
pub(crate) fn descent_override(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::DescentOverride)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-descentoverride
pub(crate) fn set_descent_override(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::DescentOverride, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-linegapoverride
pub(crate) fn line_gap_override(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::LineGapOverride)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-linegapoverride
pub(crate) fn set_line_gap_override(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::LineGapOverride, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-sizeadjust
pub(crate) fn size_adjust(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
    descriptor(this, FontFaceDescriptor::SizeAdjust)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-sizeadjust
pub(crate) fn set_size_adjust(
    this: &CppInterface,
    cx: &BrandedCallContext<'_>,
    value: Utf16String,
) -> WebIdlResult<()> {
    set_descriptor(this, cx, FontFaceDescriptor::SizeAdjust, value)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-status
pub(crate) fn status(this: &CppInterface, _: &BrandedCallContext<'_>) -> WebIdlResult<FontFaceLoadStatus> {
    // SAFETY: The FontFace is live.
    Ok(match unsafe { web_css_font_face_status(font_face_of(this)) } {
        0 => FontFaceLoadStatus::Unloaded,
        1 => FontFaceLoadStatus::Loading,
        2 => FontFaceLoadStatus::Loaded,
        _ => FontFaceLoadStatus::Error,
    })
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-load
pub(crate) fn load<'w>(this: &CppInterface, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
    promise(this, cx, FontFacePromise::Load)
}

/// https://drafts.csswg.org/css-font-loading/#dom-fontface-loaded
pub(crate) fn loaded<'w>(this: &CppInterface, cx: &mut BrandedCallContext<'w>) -> WebIdlResult<world::Promise<'w>> {
    promise(this, cx, FontFacePromise::Loaded)
}
