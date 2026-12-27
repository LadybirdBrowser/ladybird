/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGTransform, https://svgwg.org/svg2-draft/coords.html#InterfaceSVGTransform

use core::cell::Cell;

use ak::Utf16String;
use ak::math;
use libgfx_rust::trigonometry;
use libjs_rust::api::{GcRefCell, Trace, Vm};
use libweb_rust::{
    TRANSFORM_MATRIX, TRANSFORM_ROTATE, TRANSFORM_SCALE, TRANSFORM_SKEW_X, TRANSFORM_SKEW_Y, TRANSFORM_TRANSLATE,
};

use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::bindings::{Exception, WebIdlResult};
use crate::geometry::dictionaries::{DOMMatrix2DInit, validate_and_fixup_2d};
use crate::geometry::dom_matrix::DOMMatrix;
use crate::geometry::dom_matrix_read_only::DOMMatrixReadOnly;
use crate::geometry::matrix::{ColumnMajor, Matrix4, to_radians};
use crate::svg::svg_list::reserialize_reflected_attribute;
use crate::svg::svg_transform_list::SVGTransformList;

const SVG_TRANSFORM_UNKNOWN: u16 = 0;
const SVG_TRANSFORM_MATRIX: u16 = 1;
const SVG_TRANSFORM_TRANSLATE: u16 = 2;
const SVG_TRANSFORM_SCALE: u16 = 3;
const SVG_TRANSFORM_ROTATE: u16 = 4;
const SVG_TRANSFORM_SKEWX: u16 = 5;
const SVG_TRANSFORM_SKEWY: u16 = 6;

/// A <transform-function> value: its type, the angle argument of a rotate(), skewX() or skewY() function, and its
/// matrix as the elements m11, m12, m13, m14, m21, ..., m44, in that order.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct TransformValue {
    transform_type: u16,
    angle: f32,
    elements: [f64; 16],
    is_2d: bool,
}

impl Default for TransformValue {
    /// matrix(1, 0, 0, 1, 0, 0)
    fn default() -> Self {
        Self::from_2d_matrix(SVG_TRANSFORM_MATRIX, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0)
    }
}

impl TransformValue {
    // NB: The elements are m11, m12, m13, m14, m21, ..., m44, and a 2D matrix is matrix(m11, m12, m21, m22, m41, m42).
    #[expect(clippy::too_many_arguments, reason = "the six elements of a 2D matrix")]
    fn from_2d_matrix(transform_type: u16, angle: f32, a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Self {
        Self {
            transform_type,
            angle,
            elements: [a, b, 0.0, 0.0, c, d, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, e, f, 0.0, 1.0],
            is_2d: true,
        }
    }

    /// The value of a transform function of a parsed ‘transform’ attribute, one of the TRANSFORM_* kinds and its
    /// arguments.
    pub(crate) fn from_transform((kind, values): (u8, [f32; 6])) -> Self {
        // NB: The matrix is computed in double precision, so that it matches the transform function value as closely as
        //     possible.
        let [v0, v1, v2, v3, v4, v5] = values.map(f64::from);
        match kind {
            TRANSFORM_TRANSLATE => Self::from_2d_matrix(SVG_TRANSFORM_TRANSLATE, 0.0, 1.0, 0.0, 0.0, 1.0, v0, v1),
            TRANSFORM_SCALE => Self::from_2d_matrix(SVG_TRANSFORM_SCALE, 0.0, v0, 0.0, 0.0, v1, 0.0, 0.0),
            TRANSFORM_ROTATE => {
                // NB: This is translate(cx, cy) rotate(angle) translate(-cx, -cy).
                let radians = to_radians(v0);
                let (sine, cosine) = trigonometry::sincos_f64(radians);
                let (cx, cy) = (v1, v2);
                Self::from_2d_matrix(
                    SVG_TRANSFORM_ROTATE,
                    values[0],
                    cosine,
                    sine,
                    -sine,
                    cosine,
                    cx - (cosine * cx) + (sine * cy),
                    cy - (sine * cx) - (cosine * cy),
                )
            }
            TRANSFORM_SKEW_X => Self::from_2d_matrix(
                SVG_TRANSFORM_SKEWX,
                values[0],
                1.0,
                0.0,
                math::tan(to_radians(v0)),
                1.0,
                0.0,
                0.0,
            ),
            TRANSFORM_SKEW_Y => Self::from_2d_matrix(
                SVG_TRANSFORM_SKEWY,
                values[0],
                1.0,
                math::tan(to_radians(v0)),
                0.0,
                1.0,
                0.0,
                0.0,
            ),
            TRANSFORM_MATRIX => Self::from_2d_matrix(SVG_TRANSFORM_MATRIX, 0.0, v0, v1, v2, v3, v4, v5),
            _ => unreachable!("a transform function is one of six kinds"),
        }
    }

    /// A matrix(…) value if the matrix is 2D, and otherwise a matrix3d(…) value, whose type is SVG_TRANSFORM_UNKNOWN.
    fn from_matrix(elements: [f64; 16], is_2d: bool) -> Self {
        Self {
            transform_type: if is_2d {
                SVG_TRANSFORM_MATRIX
            } else {
                SVG_TRANSFORM_UNKNOWN
            },
            angle: 0.0,
            elements,
            is_2d,
        }
    }
}

// https://svgwg.org/svg2-draft/coords.html#InterfaceSVGTransform
#[derive(Trace)]
pub(crate) struct SVGTransform {
    #[gc(untraced)]
    value: Cell<TransformValue>,
    // https://svgwg.org/svg2-draft/coords.html#TransformMatrixObject
    matrix: GcRefCell<Option<Ref<DOMMatrix>>>,
    // The list this transform is an element of, if it reflects an element of a presentation attribute value.
    list: GcRefCell<Option<Ref<SVGTransformList>>>,
    read_only: Cell<bool>,
}

impl Wrappable for SVGTransform {}

impl SVGTransform {
    /// A new, detached SVGTransform with the value.
    pub(crate) fn create(vm: &Vm, value: TransformValue) -> Ref<Self> {
        allocate(vm, |_| Self {
            value: Cell::new(value),
            matrix: GcRefCell::new(None),
            list: GcRefCell::new(None),
            read_only: Cell::new(false),
        })
    }

    pub(crate) fn is_detached(&self) -> bool {
        self.list.borrow().is_none()
    }

    pub(crate) fn transform_value(&self) -> TransformValue {
        // An SVGTransform object's matrix object is always kept synchronized with its value.
        // FIXME: Have the matrix object update the value when it is modified, so that a presentation attribute that the
        //        transform reflects is reserialized at that point. For now, the value catches up when it is next read.
        // FIXME: It should not be possible to modify the matrix object of a read only SVGTransform. Until it is
        //        prevented, changes to it are not adopted into the value, so that a read only SVGTransform cannot be
        //        modified.
        let matrix = *self.matrix.borrow();
        if let Some(matrix) = matrix
            && !self.read_only.get()
        {
            let elements = matrix.parent().matrix().to_column_major();
            let is_2d = matrix.parent().is_2d();
            let value = self.value.get();
            if elements != value.elements || is_2d != value.is_2d {
                self.value.set(TransformValue::from_matrix(elements, is_2d));
            }
        }
        self.value.get()
    }

    fn set_transform_value(&self, value: TransformValue) {
        self.value.set(value);
        if let Some(matrix) = *self.matrix.borrow() {
            matrix.parent().set_matrix(Matrix4::from_column_major(value.elements));
            matrix.parent().set_is_2d(value.is_2d);
        }
    }

    /// Sets the value when the list this transform belongs to is synchronized with its reflected attribute.
    pub(crate) fn set_value_from_reflected_attribute(&self, value: TransformValue) {
        // 3. Set item's value to v.
        // 4. If item is an SVGTransform object, then set the components of its matrix object to match the new transform
        //    function value.
        self.set_transform_value(value);
    }

    // https://svgwg.org/svg2-draft/types.html#TermAttach
    pub(crate) fn attach(&self, vm: &Vm, list: Ref<SVGTransformList>, read_only: bool) {
        // Associate the SVGTransform with the element that the list interface object is associated with. Set the
        // SVGTransform to reflect an element of a presentation attribute value.
        // NB: Items of a list that is read only are read only too.
        *self.list.borrow_mut(vm) = Some(list);
        self.read_only.set(read_only);
    }

    // https://svgwg.org/svg2-draft/types.html#TermDetach
    pub(crate) fn detach(&self, vm: &Vm) {
        // Set the SVGTransform to no longer be associated with any element. If the SVGTransform is read only, set it to
        // be no longer read only.
        *self.list.borrow_mut(vm) = None;
        self.read_only.set(false);
    }

    /// The matrix object of the transform, which is created when it is first asked for.
    pub(crate) fn matrix_object(&self, vm: &Vm) -> Ref<DOMMatrix> {
        if let Some(matrix) = *self.matrix.borrow() {
            return matrix;
        }
        let value = self.value.get();
        let matrix = allocate(vm, |_| {
            DOMMatrix::from_read_only(DOMMatrixReadOnly::new(
                Matrix4::from_column_major(value.elements),
                value.is_2d,
            ))
        });
        *self.matrix.borrow_mut(vm) = Some(matrix);
        matrix
    }

    fn ensure_not_read_only(&self) -> WebIdlResult<()> {
        if self.read_only.get() {
            return Err(Exception::Dom(
                "NoModificationAllowedError",
                Utf16String::from_ascii(b"Cannot modify a read-only SVGTransform"),
            ));
        }
        Ok(())
    }

    fn reserialize_list(&self, vm: &Vm) {
        let list = *self.list.borrow();
        if let Some(list) = list {
            reserialize_reflected_attribute(&list, vm);
        }
    }

    fn set_value_and_reserialize(&self, vm: &Vm, value: TransformValue) -> WebIdlResult<()> {
        // 1. If the SVGTransform object is read only, then throw a NoModificationAllowedError.
        self.ensure_not_read_only()?;

        // 2. Set the SVGTransform object's value to a new transform function value.
        // 3. Set the components of the SVGTransform object's matrix object to match the new transform function value.
        self.set_transform_value(value);

        // 4. If the SVGTransform object reflects an element of a presentation attribute value, then reserialize the
        //    reflected attribute.
        self.reserialize_list(vm);
        Ok(())
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__type
    pub(crate) fn r#type(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<u16> {
        // 1. If the SVGTransform's value is a matrix(…), translate(…), scale(…), rotate(…), skewX(…) or skewY(…)
        //    function, then return the corresponding constant value from the transform type table above.
        // 2. Otherwise, return SVG_TRANSFORM_UNKNOWN.
        Ok(self.transform_value().transform_type)
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__matrix
    pub(crate) fn matrix(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<Ref<DOMMatrix>> {
        // The matrix IDL attribute represents the transform as a 4x4 homogeneous matrix, and on getting returns the
        // SVGTransform's matrix object. When the matrix object is first created, its values are set to match the
        // SVGTransform's transform function value, and is set to reflects the SVGTransform.
        Ok(self.matrix_object(cx.vm()))
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__angle
    pub(crate) fn angle(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<f32> {
        // 1. If the SVGTransform object's value is a rotate(…), skewX(…) or skewY(…) function, return its angle
        //    argument in degrees.
        let value = self.transform_value();
        if matches!(
            value.transform_type,
            SVG_TRANSFORM_ROTATE | SVG_TRANSFORM_SKEWX | SVG_TRANSFORM_SKEWY
        ) {
            return Ok(value.angle);
        }

        // 2. Otherwise, return 0.
        Ok(0.0)
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__setMatrix
    pub(crate) fn set_matrix_steps(&self, vm: &Vm, matrix: &DOMMatrix2DInit) -> WebIdlResult<()> {
        // 1. If the SVGTransform object is read only, then throw a NoModificationAllowedError.
        self.ensure_not_read_only()?;

        // 2. Let newMatrix be the result of DOMMatrixReadOnly.fromMatrix(matrix), including the validate and fix-up
        //    steps for missing values. If that method throws an error, then re-throw that error and abort these steps.
        // NB: A DOMMatrix2DInit always results in a 2D matrix.
        let new_matrix = validate_and_fixup_2d(matrix)?;

        // 3. If newMatrix.is2D() would return true, then set the SVGTransform object's value to a matrix(…) value that
        //    represents the same matrix as newMatrix.
        // 4. In either case, matrix object gets synchronized to the SVGTransform object's value.
        self.set_transform_value(TransformValue::from_2d_matrix(
            SVG_TRANSFORM_MATRIX,
            0.0,
            new_matrix.m11,
            new_matrix.m12,
            new_matrix.m21,
            new_matrix.m22,
            new_matrix.m41,
            new_matrix.m42,
        ));

        // 5. If the SVGTransform object reflects a presentation attribute value of an element, then reserialize the
        //    reflected attribute.
        self.reserialize_list(vm);
        Ok(())
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__setMatrix
    pub(crate) fn set_matrix(&self, cx: &BrandedCallContext<'_>, matrix: DOMMatrix2DInit) -> WebIdlResult<()> {
        self.set_matrix_steps(cx.vm(), &matrix)
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__setTranslate
    pub(crate) fn set_translate(&self, cx: &BrandedCallContext<'_>, tx: f32, ty: f32) -> WebIdlResult<()> {
        // setTranslate(tx, ty): the new transform function value is translate(tx, ty)
        let value = TransformValue::from_transform((TRANSFORM_TRANSLATE, [tx, ty, 0.0, 0.0, 0.0, 0.0]));
        self.set_value_and_reserialize(cx.vm(), value)
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__setScale
    pub(crate) fn set_scale(&self, cx: &BrandedCallContext<'_>, sx: f32, sy: f32) -> WebIdlResult<()> {
        // setScale(sx, sy): the new transform function value is scale(sx, sy)
        let value = TransformValue::from_transform((TRANSFORM_SCALE, [sx, sy, 0.0, 0.0, 0.0, 0.0]));
        self.set_value_and_reserialize(cx.vm(), value)
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__setRotate
    pub(crate) fn set_rotate(&self, cx: &BrandedCallContext<'_>, angle: f32, cx_: f32, cy: f32) -> WebIdlResult<()> {
        // setRotate(angle, cx, cy): the new transform function value is rotate(angle, cx, cy)
        let value = TransformValue::from_transform((TRANSFORM_ROTATE, [angle, cx_, cy, 0.0, 0.0, 0.0]));
        self.set_value_and_reserialize(cx.vm(), value)
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__setSkewX
    pub(crate) fn set_skew_x(&self, cx: &BrandedCallContext<'_>, angle: f32) -> WebIdlResult<()> {
        // setSkewX(angle): the new transform function value is skewX(angle)
        let value = TransformValue::from_transform((TRANSFORM_SKEW_X, [angle, 0.0, 0.0, 0.0, 0.0, 0.0]));
        self.set_value_and_reserialize(cx.vm(), value)
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransform__setSkewY
    pub(crate) fn set_skew_y(&self, cx: &BrandedCallContext<'_>, angle: f32) -> WebIdlResult<()> {
        // setSkewY(angle): the new transform function value is skewY(angle)
        let value = TransformValue::from_transform((TRANSFORM_SKEW_Y, [angle, 0.0, 0.0, 0.0, 0.0, 0.0]));
        self.set_value_and_reserialize(cx.vm(), value)
    }
}

/// A new, detached SVGTransform whose value is matrix(1, 0, 0, 1, 0, 0), as createSVGTransform() creates.
pub(crate) fn create_detached(vm: &Vm) -> Ref<SVGTransform> {
    SVGTransform::create(vm, TransformValue::default())
}

/// The new value of a transform after consolidating a list into one: the matrix of the transforms, which is post-
/// multiplied from an identity matrix in order.
pub(crate) fn value_from_matrix(matrix: &DOMMatrixReadOnly) -> TransformValue {
    TransformValue::from_matrix(matrix.matrix().to_column_major(), matrix.is_2d())
}
