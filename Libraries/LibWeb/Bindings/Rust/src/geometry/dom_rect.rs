/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! https://drafts.fxtf.org/geometry/#domrect

use ak::Utf16String;
use libjs_rust::api::{GcRefCell, Trace};
use libsnapshot_rust::Snapshot;
use libsnapshot_rust::field::AtRest;
use std::fmt::Write;

use super::dom_rect_read_only::{DOMRectInit, DOMRectReadOnly, deserialize_rect, serialize_rect};
use crate::bindings::interface::{Ref, Wrappable, allocate, inherits};
use crate::bindings::structured_data::{Serializable, SerializationReader, SerializationWriter};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::dom::element::CppElement;

#[derive(Snapshot, Trace)]
#[repr(C)]
pub(crate) struct DOMRect {
    #[snapshot("rectangle")]
    rect: DOMRectReadOnly,
    #[snapshot(refused = "a DOMRect of an SVGAnimatedRect", init = GcRefCell::new(ViewBoxReflection::None))]
    reflection: GcRefCell<ViewBoxReflection>,
}

/// Which member of the SVGAnimatedRect of a ‘viewBox’ attribute a DOMRect is.
/// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedRect
#[derive(Trace)]
enum ViewBoxReflection {
    None,
    BaseValue(CppElement),
    AnimatedValue,
}

impl AtRest for ViewBoxReflection {
    fn is_at_rest(&self) -> bool {
        matches!(self, Self::None)
    }
}

impl Wrappable for DOMRect {}

inherits!(DOMRect, DOMRectReadOnly, rect);

impl DOMRect {
    pub(crate) fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            rect: DOMRectReadOnly::new(x, y, width, height),
            reflection: GcRefCell::new(ViewBoxReflection::None),
        }
    }

    /// The base value of the SVGAnimatedRect that reflects the ‘viewBox’ attribute of `element`.
    pub(crate) fn new_view_box_base_value(element: CppElement) -> Self {
        Self {
            reflection: GcRefCell::new(ViewBoxReflection::BaseValue(element)),
            ..Self::new(0.0, 0.0, 0.0, 0.0)
        }
    }

    /// The animated value of an SVGAnimatedRect, which is read only.
    pub(crate) fn new_view_box_animated_value() -> Self {
        Self {
            reflection: GcRefCell::new(ViewBoxReflection::AnimatedValue),
            ..Self::new(0.0, 0.0, 0.0, 0.0)
        }
    }

    fn ensure_writable(&self) -> WebIdlResult<()> {
        if matches!(*self.reflection.borrow(), ViewBoxReflection::AnimatedValue) {
            return Err(Exception::dom(
                "NoModificationAllowedError",
                "The animated value of a viewBox attribute is read only",
            ));
        }
        Ok(())
    }

    /// Has the attribute that the rectangle is the base value of follow a change to the rectangle.
    fn reserialize_reflected_attribute(&self) {
        let ViewBoxReflection::BaseValue(element) = &*self.reflection.borrow() else {
            return;
        };
        let mut serialization = String::new();
        for (index, value) in self.rect.coordinates_and_dimensions().into_iter().enumerate() {
            if index > 0 {
                serialization.push(' ');
            }
            // NB: The shortest text that parses back into the same single-precision number, never in scientific
            //     notation, keeps a small dimension from turning into zero, which would disable rendering.
            write!(serialization, "{}", value as f32).expect("writing into a string does not fail");
        }
        element.set_attribute_value(&ak::fly_string!("viewBox"), Utf16String::from_utf8(&serialization));
    }

    /// Sets the x coordinate, y coordinate, width dimension and height dimension of the rectangle.
    pub(crate) fn set(&self, x: f64, y: f64, width: f64, height: f64) {
        self.rect.set_x_coordinate(x);
        self.rect.set_y_coordinate(y);
        self.rect.set_width_dimension(width);
        self.rect.set_height_dimension(height);
    }

    /// https://drafts.fxtf.org/geometry/#dom-domrect-domrect
    pub(crate) fn construct(
        cx: &BrandedCallContext<'_>,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    ) -> WebIdlResult<Self> {
        Ok(Self {
            rect: DOMRectReadOnly::construct(cx, x, y, width, height)?,
            reflection: GcRefCell::new(ViewBoxReflection::None),
        })
    }

    /// https://drafts.fxtf.org/geometry/#dom-domrect-fromrect
    pub(crate) fn from_rect(cx: &BrandedCallContext<'_>, other: DOMRectInit) -> WebIdlResult<Ref<Self>> {
        // The fromRect(other) static method on DOMRect must create a DOMRect from the dictionary other.
        Ok(allocate(cx.vm(), |_| Self {
            rect: DOMRectReadOnly::from_dictionary(&other),
            reflection: GcRefCell::new(ViewBoxReflection::None),
        }))
    }

    /// https://drafts.fxtf.org/geometry/#dom-domrect-x
    pub(crate) fn set_x(&self, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
        self.ensure_writable()?;
        // For the DOMRect interface, setting the x attribute must set the x coordinate to the new value.
        self.rect.set_x_coordinate(value);
        self.reserialize_reflected_attribute();
        Ok(())
    }

    /// https://drafts.fxtf.org/geometry/#dom-domrect-y
    pub(crate) fn set_y(&self, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
        self.ensure_writable()?;
        // For the DOMRect interface, setting the y attribute must set the y coordinate to the new value.
        self.rect.set_y_coordinate(value);
        self.reserialize_reflected_attribute();
        Ok(())
    }

    /// https://drafts.fxtf.org/geometry/#dom-domrect-width
    pub(crate) fn set_width(&self, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
        self.ensure_writable()?;
        // For the DOMRect interface, setting the width attribute must set the width dimension to the new value.
        self.rect.set_width_dimension(value);
        self.reserialize_reflected_attribute();
        Ok(())
    }

    /// https://drafts.fxtf.org/geometry/#dom-domrect-height
    pub(crate) fn set_height(&self, _: &BrandedCallContext<'_>, value: f64) -> WebIdlResult<()> {
        self.ensure_writable()?;
        // For the DOMRect interface, setting the height attribute must set the height dimension value to the new
        // value.
        self.rect.set_height_dimension(value);
        self.reserialize_reflected_attribute();
        Ok(())
    }
}

impl Serializable for DOMRect {
    /// https://drafts.fxtf.org/geometry/#structured-serialization
    fn serialization_steps(
        &self,
        _: &BrandedCallContext<'_>,
        serialized: &mut SerializationWriter,
        _for_storage: bool,
    ) -> WebIdlResult<()> {
        serialize_rect(&self.rect, serialized);
        Ok(())
    }

    /// https://drafts.fxtf.org/geometry/#structured-serialization
    fn deserialization_steps(_: &BrandedCallContext<'_>, serialized: &mut SerializationReader) -> WebIdlResult<Self> {
        Ok(Self {
            rect: deserialize_rect(serialized)?,
            reflection: GcRefCell::new(ViewBoxReflection::None),
        })
    }
}
