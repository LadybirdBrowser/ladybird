/*
 * Copyright (c) 2021-2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! HTMLCollection, https://dom.spec.whatwg.org/#interface-htmlcollection

use ak::Utf16String;
use libjs_rust::api::{Trace, Vm};
use libsnapshot_rust::{Loader, Refusal, SnapshotField, StandsFor, Wire, Writer};
use libweb_rust::dom::bindings::{
    self as dom_bindings, COLLECTION_OFFSET, Collection, CollectionCore, CollectionFilter, CollectionNames,
    CollectionScope,
};
use libweb_rust::dom::collection::page_snapshot::SavedCollection;
use libweb_rust::dom::direct_getters::{Field, FieldKind};
use libweb_rust::dom::node::NodeCell;

use crate::bindings::WebIdlResult;
use crate::bindings::conversions::CppInterface;
use crate::bindings::dom_node::wrap_node;
use crate::bindings::interface::{Ref, Wrappable, Wrapped, allocate};
use crate::bindings::world::{BrandedCallContext, on_main_thread};
use crate::dom::node::node_of;
use crate::html::html_form_controls_collection::HTMLFormControlsCollection;
use crate::html::html_options_collection::HTMLOptionsCollection;
use crate::snapshot::{PageLoader, PageWriter, Stage};

// https://dom.spec.whatwg.org/#interface-htmlcollection
#[derive(Trace)]
#[repr(C)]
pub(crate) struct HTMLCollection {
    collection: Collection,
}

const _: () = assert!(Wrapped::<HTMLCollection>::IMPLEMENTATION_OFFSET_IN_CELL == COLLECTION_OFFSET);

impl Wrappable for HTMLCollection {}

impl SnapshotField for HTMLCollection {
    fn wire() -> Wire {
        <(SavedCollection, bool)>::wire()
    }

    fn write(&self, writer: &mut Writer<'_>) {
        let is_returned_again = self
            .collection
            .is_returned_again(on_main_thread(PageWriter::of(writer).vm));
        (SavedCollection::of(&self.collection, writer), is_returned_again).write(writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let (collection, is_returned_again) = <(SavedCollection, bool)>::read(loader)?;
        let collection = collection.into_field(loader)?;
        if collection.is_of_nodes() {
            return Err(Refusal::damaged("an HTMLCollection is one of all nodes"));
        }
        let page = PageLoader::of(loader);
        let this = page.object_being_read::<Self>();
        if is_returned_again {
            page.in_stage(Stage::Elements, move |page| {
                this.collection.return_again(on_main_thread(page.vm));
                Ok(())
            });
        }
        Ok(Self { collection })
    }
}

impl HTMLCollection {
    pub(crate) fn is_supported_property_name(&self, cx: &BrandedCallContext<'_>, name: &Utf16String) -> bool {
        // SAFETY: The node is not used.
        unsafe { dom_bindings::collection_named_item(cx, &self.collection, name) }.is_some()
    }

    pub(crate) const LENGTH_GETTER: Field = Field::new(
        CollectionCore::LENGTH_OFFSET - COLLECTION_OFFSET,
        FieldKind::IndexedLength,
    );

    pub(crate) fn new(collection: Collection) -> Self {
        Self { collection }
    }

    /// An HTMLCollection rooted at `root`, whose filter matches descendants of it.
    pub(crate) fn create(vm: &Vm, root: &NodeCell, filter: CollectionFilter, names: CollectionNames) -> Ref<Self> {
        allocate(vm, |_| {
            // SAFETY: The root is live, and this runs on the main thread.
            Self::new(unsafe { Collection::new(root, CollectionScope::Descendants, filter, 0, names) })
        })
    }

    pub(crate) fn collection(&self) -> &Collection {
        &self.collection
    }

    // https://dom.spec.whatwg.org/#ref-for-dfn-supported-property-names
    pub(crate) fn supported_property_names(&self, cx: &BrandedCallContext<'_>) -> Vec<Utf16String> {
        dom_bindings::collection_supported_property_names(cx, &self.collection)
            .into_iter()
            .map(Utf16String::from)
            .collect()
    }

    // https://dom.spec.whatwg.org/#dom-htmlcollection-length
    pub(crate) fn length(&self, cx: &BrandedCallContext<'_>) -> WebIdlResult<u32> {
        // The length getter steps are to return the number of nodes represented by the collection.
        Ok(dom_bindings::collection_length(cx, &self.collection))
    }

    // https://dom.spec.whatwg.org/#dom-htmlcollection-item
    pub(crate) fn item(&self, cx: &BrandedCallContext<'_>, index: u32) -> WebIdlResult<Option<CppInterface>> {
        // The item(index) method steps are to return the indexth element in the collection. If there is no indexth
        // element in the collection, then the method must return null.
        // SAFETY: The node is wrapped before anything calls into C++, and its wrapper is a wrapper of an Element.
        Ok(unsafe {
            dom_bindings::collection_item(cx, &self.collection, index)
                .map(|element| CppInterface::from_wrapper(wrap_node(cx, node_of(element))))
        })
    }

    // https://dom.spec.whatwg.org/#dom-htmlcollection-nameditem-key
    pub(crate) fn named_item(
        &self,
        cx: &BrandedCallContext<'_>,
        key: Utf16String,
    ) -> WebIdlResult<Option<CppInterface>> {
        // SAFETY: The node is wrapped before anything calls into C++, and its wrapper is a wrapper of an Element.
        Ok(unsafe {
            dom_bindings::collection_named_item(cx, &self.collection, &key)
                .map(|element| CppInterface::from_wrapper(wrap_node(cx, node_of(element))))
        })
    }
}

/// An object that implements HTMLCollection: an HTMLCollection, or an object of an interface that inherits from it.
#[allow(clippy::enum_variant_names, reason = "the variants have the interfaces’ names")]
#[derive(Clone, Trace)]
pub(crate) enum AnyHTMLCollection {
    HTMLCollection(Ref<HTMLCollection>),
    HTMLFormControlsCollection(Ref<HTMLFormControlsCollection>),
    HTMLOptionsCollection(Ref<HTMLOptionsCollection>),
}
