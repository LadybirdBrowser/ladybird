/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGTransformList, https://svgwg.org/svg2-draft/coords.html#InterfaceSVGTransformList

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::{Trace, Vm};
use libweb_rust::parse_svg_transform;

use crate::bindings::WebIdlResult;
use crate::bindings::interface::{Inherits, Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::element::CppElement;
use crate::geometry::dictionaries::DOMMatrix2DInit;
use crate::geometry::dom_matrix_read_only::DOMMatrixReadOnly;
use crate::geometry::matrix::Matrix4;
use crate::svg::svg_list::{
    SVGList, SVGListInterface, detach_and_remove_all, ensure_not_read_only, reserialize_reflected_attribute,
    svg_list_members, synchronize_items,
};
use crate::svg::svg_transform::{self, SVGTransform, TransformValue};

// https://svgwg.org/svg2-draft/coords.html#InterfaceSVGTransformList
#[derive(Trace)]
pub(crate) struct SVGTransformList {
    list: SVGList<Ref<SVGTransform>>,
}

impl Wrappable for SVGTransformList {}

impl SVGListInterface for SVGTransformList {
    type Item = Ref<SVGTransform>;

    fn list(&self) -> &SVGList<Ref<SVGTransform>> {
        &self.list
    }

    fn attach(this: &Ref<Self>, vm: &Vm, transform: &Ref<SVGTransform>) {
        transform.attach(vm, *this, this.list.is_read_only());
    }

    fn detach(vm: &Vm, transform: &Ref<SVGTransform>) {
        transform.detach(vm);
    }

    fn copy_if_not_detached(_: &Ref<Self>, vm: &Vm, transform: Ref<SVGTransform>) -> Ref<SVGTransform> {
        if transform.is_detached() {
            return transform;
        }
        SVGTransform::create(vm, transform.transform_value())
    }

    fn serialize(&self, vm: &Vm, items: &[Ref<SVGTransform>]) -> Utf16String {
        // a SVGTransform object: The string is the serialization of the SVGTransform object's matrix object.
        let mut serialization = Vec::new();
        for transform in items {
            // AD-HOC: The serialization of a matrix object throws if one of its components is not finite, and the spec
            //         does not say what to do then. We leave out such an item.
            let Some(matrix) = transform.matrix_object(vm).parent().stringify() else {
                continue;
            };
            if !serialization.is_empty() {
                serialization.push(u16::from(b' '));
            }
            serialization.extend_from_slice(&matrix.to_utf16());
        }
        Utf16String::from_utf16(&serialization)
    }
}

impl SVGTransformList {
    svg_list_members!(Ref<SVGTransform>);

    pub(crate) fn create(
        vm: &Vm,
        element: CppElement,
        reflected_attribute: Utf16FlyString,
        read_only: bool,
    ) -> Ref<Self> {
        let list = allocate(vm, |_| Self {
            list: SVGList::new(element, reflected_attribute, read_only),
        });
        Self::synchronize(&list, vm);
        list
    }

    // https://svgwg.org/svg2-draft/types.html#TermSynchronizeList
    pub(crate) fn synchronize(this: &Ref<Self>, vm: &Vm) {
        // NB: The list does not need to be synchronized with a value that it has just reserialized itself.
        if this.list.is_reserializing() {
            return;
        }

        // 1. Let value be the base value of the reflected content attribute (using the attribute's initial value if it
        //    is not present or invalid).
        // NB: The initial value of the transform presentation attributes is none, which is also what an invalid value
        //     is treated as. A value of none has no transform functions.
        let attribute = this.list.attribute_value();
        let values = if this.list.is_read_only() {
            // SAFETY: The bindings synchronize reflected attributes on the main thread.
            let main_thread = unsafe { libweb_rust::dom::bindings::OnMainThreadByContract::new() };
            libweb_rust::svg_animation::sample_transform_list(
                main_thread,
                this.list.element().cell(),
                attribute.as_units(),
            )
        } else {
            parse_svg_transform(attribute.as_units()).unwrap_or_default()
        };
        let value: Vec<TransformValue> = values.into_iter().map(TransformValue::from_transform).collect();
        synchronize_items(
            this,
            vm,
            &value,
            || svg_transform::create_detached(vm),
            |item, transform| item.set_value_from_reflected_attribute(*transform),
        );
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransformList__createSVGTransformFromMatrix
    pub(crate) fn create_svg_transform_from_matrix(
        &self,
        cx: &BrandedCallContext<'_>,
        matrix: DOMMatrix2DInit,
    ) -> WebIdlResult<Ref<SVGTransform>> {
        create_svg_transform_from_matrix(cx.vm(), &matrix)
    }

    // https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransformList__consolidate
    pub(crate) fn consolidate(
        this: &Ref<Self>,
        cx: &BrandedCallContext<'_>,
    ) -> WebIdlResult<Option<Ref<SVGTransform>>> {
        let vm = cx.vm();

        // 1. If the SVGTransformList object is read only, then throw a NoModificationAllowedError.
        ensure_not_read_only(this)?;

        // 2. If the list is empty, return null.
        if this.list.items().is_empty() {
            return Ok(None);
        }

        // 3. Detach and then remove all elements in the list.
        // NB: The matrix is computed from the elements before they are removed.
        // 4. Let transform be a newly created SVGTransform object.
        // 5. Let matrix be the matrix value obtained by beginning with an identity matrix, and then post-multiplying the
        //    value of the matrix object for each SVGTransform in the list, in order.
        let matrix = DOMMatrixReadOnly::new(Matrix4::identity(), true);
        for item in this.list.items().iter() {
            matrix.multiply_self_steps(item.matrix_object(vm).parent());
        }
        detach_and_remove_all(this, vm);

        // 6. Set the components of transform's matrix object to the component values in matrix.
        // 7. If transform's matrix object would return true from its is2d method, then set transform's value to a
        //    matrix(…) value that represents the same matrix as the matrix object.
        // 8. Otherwise, set transform's value to a matrix3d(…) value that represents the same matrix as the matrix
        //    object.
        let transform = SVGTransform::create(vm, svg_transform::value_from_matrix(&matrix));

        // 9. Attach transform to this SVGTransformList.
        Self::attach(this, vm, &transform);

        // 10. Append transform to this list.
        this.list.push(vm, transform);

        // 11. If the list reflects a presentation attribute, then reserialize the reflected attribute.
        reserialize_reflected_attribute(this, vm);

        // 12. Return transform.
        Ok(Some(transform))
    }
}

// https://svgwg.org/svg2-draft/coords.html#__svg__SVGTransformList__createSVGTransformFromMatrix
pub(crate) fn create_svg_transform_from_matrix(vm: &Vm, matrix: &DOMMatrix2DInit) -> WebIdlResult<Ref<SVGTransform>> {
    // 1. Let transform be a newly created SVGTransform object that is detached.
    let transform = svg_transform::create_detached(vm);

    // 2. Follow the steps that would be run if the setMatrix method on transform were called, passing matrix as its
    //    argument.
    transform.set_matrix_steps(vm, matrix)?;

    // 3. Return transform.
    Ok(transform)
}
