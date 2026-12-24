/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://drafts.fxtf.org/geometry/#dompoint

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace};
use libweb_rust::dom::direct_getters::Field;

use super::dom_point_read_only::{DOMPointInit, DOMPointReadOnly, deserialize_point, serialize_point};
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::element::CppElement;

#[derive(Trace)]
#[repr(C)]
pub(crate) struct DOMPoint {
    point: DOMPointReadOnly,
    // The svg element this point is the current translate point object of, if it is one.
    // https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentTranslate
    current_translate_of: GcRefCell<Option<CppElement>>,
}

impl Wrappable for DOMPoint {}

impl Inherits<DOMPointReadOnly> for DOMPoint {
    const PARENT_IS_AT_START: bool = core::mem::offset_of!(Self, point) == 0;

    fn parent(&self) -> &DOMPointReadOnly {
        &self.point
    }
}

const _: () = assert!(<DOMPoint as Inherits<DOMPointReadOnly>>::PARENT_IS_AT_START);

impl DOMPoint {
    pub(crate) const X_GETTER: Field = DOMPointReadOnly::X_GETTER;
    pub(crate) const Y_GETTER: Field = DOMPointReadOnly::Y_GETTER;
    pub(crate) const Z_GETTER: Field = DOMPointReadOnly::Z_GETTER;
    pub(crate) const W_GETTER: Field = DOMPointReadOnly::W_GETTER;

    pub(crate) fn new(x: f64, y: f64, z: f64, w: f64) -> Self {
        Self {
            point: DOMPointReadOnly::new(x, y, z, w),
            current_translate_of: GcRefCell::new(None),
        }
    }

    /// https://drafts.fxtf.org/geometry/#dom-dompoint-dompoint
    pub(crate) fn construct(cx: &BrandedCallContext<'_>, x: f64, y: f64, z: f64, w: f64) -> WebIdlResult<Self> {
        Ok(Self {
            point: DOMPointReadOnly::construct(cx, x, y, z, w)?,
            current_translate_of: GcRefCell::new(None),
        })
    }

    /// https://drafts.fxtf.org/geometry/#dom-dompoint-frompoint
    pub(crate) fn from_point(cx: &BrandedCallContext<'_>, other: DOMPointInit) -> WebIdlResult<Ref<Self>> {
        // The fromPoint(other) static method on DOMPoint must create a DOMPoint from the dictionary other.
        Ok(allocate(cx.vm(), |_| Self::from_dictionary(&other)))
    }

    /// https://drafts.fxtf.org/geometry/#create-a-dompoint-from-the-dictionary
    pub(crate) fn from_dictionary(other: &DOMPointInit) -> Self {
        Self {
            point: DOMPointReadOnly::from_dictionary(other),
            current_translate_of: GcRefCell::new(None),
        }
    }

    /// A new current translate point object of the svg element `svg`, at the origin.
    /// https://svgwg.org/svg2-draft/struct.html#__svg__SVGSVGElement__currentTranslate
    pub(crate) fn new_current_translate(svg: CppElement) -> Self {
        Self {
            point: DOMPointReadOnly::new(0.0, 0.0, 0.0, 1.0),
            current_translate_of: GcRefCell::new(Some(svg)),
        }
    }

    /// Whether this is the current translate point object of an svg element, which is not a detached object.
    pub(crate) fn is_current_translate(&self) -> bool {
        self.current_translate_of.borrow().is_some()
    }

    // A current translate point object must be read only when its svg element is not the outermost svg element, and
    // writable otherwise.
    fn ensure_writable(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<()> {
        if let Some(svg) = self.current_translate_of.borrow().as_ref()
            && !libweb_rust::svg_current_translate_is_writable(cx, svg.cell())
        {
            return Err(Exception::Dom(
                "NoModificationAllowedError",
                Utf16String::from_ascii(b"The current translate of an svg element that is not outermost is read only"),
            ));
        }
        Ok(())
    }

    // Whenever the current translate point object is modified, the user agent must update the rendering.
    fn note_current_translate_modified(&self, cx: &BrandedCallContext<'_>) {
        if let Some(svg) = self.current_translate_of.borrow().as_ref() {
            let [x, y, ..] = self.point.coordinates();
            libweb_rust::svg_set_current_translate(cx, svg.cell(), x as f32, y as f32);
        }
    }

    /// Sets the x and y coordinates, for an SVGPointList that synchronizes its points with a reflected attribute.
    pub(crate) fn set_x_and_y(&self, x: f64, y: f64) {
        self.point.set_x_coordinate(x);
        self.point.set_y_coordinate(y);
    }

    /// https://drafts.fxtf.org/geometry/#dom-dompointreadonly-x
    pub(crate) fn set_x(&self, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
        self.ensure_writable(cx)?;
        // For the DOMPoint interface, setting the x attribute must set the x coordinate to the new value.
        self.point.set_x_coordinate(value);
        self.note_current_translate_modified(cx);
        Ok(())
    }

    /// https://drafts.fxtf.org/geometry/#dom-dompointreadonly-y
    pub(crate) fn set_y(&self, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
        self.ensure_writable(cx)?;
        // For the DOMPoint interface, setting the y attribute must set the y coordinate to the new value.
        self.point.set_y_coordinate(value);
        self.note_current_translate_modified(cx);
        Ok(())
    }

    /// https://drafts.fxtf.org/geometry/#dom-dompointreadonly-z
    pub(crate) fn set_z(&self, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
        self.ensure_writable(cx)?;
        // For the DOMPoint interface, setting the z attribute must set the z coordinate to the new value.
        self.point.set_z_coordinate(value);
        Ok(())
    }

    /// https://drafts.fxtf.org/geometry/#dom-dompointreadonly-w
    pub(crate) fn set_w(&self, cx: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
        self.ensure_writable(cx)?;
        // For the DOMPoint interface, setting the w attribute must set the w perspective to the new value.
        self.point.set_w_perspective(value);
        Ok(())
    }
}

impl Serializable for DOMPoint {
    /// https://drafts.fxtf.org/geometry/#structured-serialization
    fn serialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        _for_storage: bool,
    ) -> WebIdlResult<()> {
        serialize_point(&self.point, serialized);
        Ok(())
    }

    /// https://drafts.fxtf.org/geometry/#structured-serialization
    fn deserialization_steps(_: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        Ok(Self {
            point: deserialize_point(serialized)?,
            current_translate_of: GcRefCell::new(None),
        })
    }
}
