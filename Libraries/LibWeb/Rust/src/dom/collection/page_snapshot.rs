/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The collections that methods and named properties have returned to script. What an attribute of a node returns is not
//! in files as a collection, see objects_of_attributes().

use libsnapshot_rust::{Loader, Refusal, Snapshot, StandsFor, Writer};

use super::*;
use crate::dom::page_snapshot::reference_to_node::ReferenceToNode;
use crate::stage::OnMainThread;

#[derive(Snapshot)]
pub enum SavedCollection {
    #[snapshot("static")]
    Static(Vec<ReferenceToNode>),
    #[snapshot("live")]
    Live(LiveCollection),
}

#[derive(Snapshot)]
pub struct LiveCollection {
    #[snapshot("root")]
    root: ReferenceToNode,
    #[snapshot("filter")]
    filter: CollectionFilter,
    #[snapshot("name")]
    name: Option<Utf16FlyString>,
    #[snapshot("other name")]
    other_name: Option<Utf16FlyString>,
    #[snapshot("class names")]
    class_names: Vec<Utf16FlyString>,
    #[snapshot("class names match in any case")]
    in_quirks_mode: bool,
}

impl LiveCollection {
    /// Whether it is one of a method or of a named property, and has the names that its filter compares with.
    fn is_complete(&self) -> bool {
        match self.filter {
            CollectionFilter::All | CollectionFilter::ClassNames | CollectionFilter::Namespace => true,
            CollectionFilter::QualifiedNameInHtmlDocument => self.name.is_some() && self.other_name.is_some(),
            CollectionFilter::NamespaceAndLocalName => self.other_name.is_some(),
            CollectionFilter::AllNamedElements
            | CollectionFilter::ElementsByName
            | CollectionFilter::LocalName
            | CollectionFilter::NamedElementsOfDocument
            | CollectionFilter::NamedElementsOfWindow
            | CollectionFilter::QualifiedName => self.name.is_some(),
            _ => false,
        }
    }
}

impl StandsFor<Collection> for SavedCollection {
    fn of(collection: &Collection, writer: &mut Writer<'_>) -> Self {
        let Collection {
            core,
            names,
            named_elements: _,
        } = collection;
        if core.is_static() {
            let nodes = core.list().expect("a static collection knows its nodes").iter();
            // SAFETY: A static collection keeps its nodes alive.
            let nodes = nodes.filter_map(|node| unsafe { NodeRef::from_member(node) });
            return Self::Static(nodes.map(ReferenceToNode).collect());
        }
        let collection = LiveCollection {
            root: ReferenceToNode(core.root()),
            filter: core.filter,
            name: names.name.clone(),
            other_name: names.other_name.clone(),
            class_names: names.class_names.to_vec(),
            in_quirks_mode: core.flags & COLLECTION_IN_QUIRKS_MODE != 0,
        };
        if core.scope != CollectionScope::Descendants || !collection.is_complete() {
            writer.refuse("a collection that an attribute of a node returns");
        }
        Self::Live(collection)
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<Collection, Refusal> {
        let collection = match self {
            // SAFETY: The loader has live nodes, runs on the main thread, and collects no garbage.
            Self::Static(nodes) => {
                return Ok(unsafe { Collection::new_static(nodes.iter().map(|node| node.0.cell())) });
            }
            Self::Live(collection) => collection,
        };
        if !collection.is_complete() {
            return Err(Refusal::damaged("a collection lacks a name that it compares with"));
        }
        let flag = |flag, is_set| if is_set { flag } else { 0 };
        let flags = flag(COLLECTION_IN_QUIRKS_MODE, collection.in_quirks_mode)
            | flag(
                COLLECTION_OF_NODES,
                collection.filter == CollectionFilter::ElementsByName,
            );
        let names = CollectionNames {
            name: collection.name,
            other_name: collection.other_name,
            class_names: collection.class_names.into_boxed_slice(),
        };
        let (root, scope) = (collection.root.0.cell(), CollectionScope::Descendants);
        // SAFETY: As above.
        Ok(unsafe { Collection::new(root, scope, collection.filter, flags, names) })
    }
}

/// What the root of a collection finds it by when it is asked for the same one again.
enum KeyOfRoot {
    TagName((Utf16FlyString, bool)),
    NamedElements((CollectionFilter, Utf16FlyString)),
}

impl KeyOfRoot {
    fn of(collection: &Collection) -> Option<Self> {
        let filter = collection.core.filter;
        let name = collection.names.name.clone();
        let tag_name = match filter {
            CollectionFilter::All => ak::fly_string!("*"),
            CollectionFilter::QualifiedName | CollectionFilter::QualifiedNameInHtmlDocument => name?,
            CollectionFilter::NamedElementsOfDocument | CollectionFilter::NamedElementsOfWindow => {
                return Some(Self::NamedElements((filter, name?)));
            }
            _ => return None,
        };
        let is_for_html_document = collection.core.root().document_core().is_html_document();
        Some(Self::TagName((tag_name, is_for_html_document)))
    }
}

impl Collection {
    fn cell(&self) -> NonNull<CollectionCell> {
        // SAFETY: The cell of a collection holds it there.
        unsafe { NonNull::from(self).byte_sub(COLLECTION_OFFSET).cast() }
    }

    /// Whether it is a NodeList and not an HTMLCollection.
    pub fn is_of_nodes(&self) -> bool {
        self.core.flags & COLLECTION_OF_NODES != 0
    }

    /// Whether script gets this collection when it asks for one like it.
    pub fn is_returned_again(&self, _: impl OnMainThread) -> bool {
        let Some(key) = KeyOfRoot::of(self) else { return false };
        let extras = rare_extras(self.core.root());
        let returned = extras.and_then(|extras| match &key {
            KeyOfRoot::TagName(key) => extras.collections_by_tag_name.get()?.get(key),
            KeyOfRoot::NamedElements(key) => extras.rarer()?.collections_of_named_elements.get()?.get(key),
        });
        returned == Some(self.cell())
    }

    /// Has script get this collection when it asks for one like it. It has to be in its cell.
    pub fn return_again(&self, cx: impl OnMainThread) {
        let extras = ensure_rare_extras(&mut MainThread::of(cx), self.core.root());
        match KeyOfRoot::of(self) {
            Some(KeyOfRoot::TagName(key)) => {
                let collections = extras.collections_by_tag_name.get_or_init(Box::default);
                collections.insert(key, self.cell());
            }
            Some(KeyOfRoot::NamedElements(key)) => {
                let collections = &extras.ensure_rarer().collections_of_named_elements;
                collections.get_or_init(Box::default).insert(key, self.cell());
            }
            None => {}
        }
    }
}
