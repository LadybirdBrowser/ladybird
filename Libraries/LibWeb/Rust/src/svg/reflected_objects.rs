/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The objects that the reflecting IDL attributes of SVG elements return, such as SVGAnimatedNumber and
//! SVGAnimatedLength, which the bindings make. The attributes are [SameObject], or behave as if they were, so an element
//! keeps each object it made in its rarer extras, see dom/rare_extras.rs, from the first time one is asked for, and
//! the attribute change steps of every element tell the objects that follow their content attribute of each change. The
//! field that keeps them also keeps the DOMTokenLists of html/reflected_token_lists.rs, and the other objects that a node
//! makes the first time it is asked for and keeps from then on, see KeptObject.
//! https://svgwg.org/svg2-draft/types.html#TermReflect

use core::cell::OnceCell;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16StringUnits;
use libgc_api::Trace;
use libsnapshot_rust::{SnapshotInParts, Writer};

use crate::dom::element_core::ELEMENT_EXTRA_HAS_SVG_REFLECTED_OBJECTS;
use crate::dom::node_ref::NodeRef;
use crate::dom::rare_extras::ensure_rare_extras;
use crate::dom::rare_extras::rare_extras;
use crate::dom::strings::units_equal_ascii;
use crate::dom::trace::WrappableMember;
use crate::html::reflected_token_lists::TokenListAttribute;
use crate::stage::MainThread;

/// The steps that an object runs after a change to the content attribute it reflects, given the start of its cell.
pub type SynchronizeSteps = fn(NonNull<c_void>);

/// What an object of a reflecting IDL attribute of an element is kept under.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum ReflectedObjectKey {
    /// A DOMTokenList of a reflected IDL attribute, see html/reflected_token_lists.rs.
    TokenList(TokenListAttribute),
    /// An object of a reflecting IDL attribute of an SVG element: the local name of the attribute without a namespace
    /// that it reflects, and which of the objects of the attribute it is, as an attribute that takes two numbers has
    /// one for each.
    Svg { attribute: &'static str, slot: u8 },
    /// An object that the node makes the first time it is asked for and keeps from then on.
    Kept(KeptObject),
}

impl ReflectedObjectKey {
    /// Whether an attribute makes the object again, which has no state but the node that it is of.
    fn is_of_attribute_that_only_shows_node(self) -> bool {
        matches!(
            self,
            Self::TokenList(_) | Self::Kept(KeptObject::Dataset | KeptObject::Implementation)
        )
    }
}

/// An object that a node makes the first time it is asked for and keeps from then on, such as the one that a
/// [SameObject] attribute of the node returns, which the bindings make.
#[derive(Clone, Copy, PartialEq)]
pub enum KeptObject {
    /// The DOMImplementation of a document.
    /// https://dom.spec.whatwg.org/#dom-document-implementation
    Implementation,
    /// https://html.spec.whatwg.org/multipage/nav-history-apis.html#doc-history
    History,
    /// The FragmentDirective of a document.
    /// https://wicg.github.io/scroll-to-text-fragment/#dom-document-fragmentdirective
    FragmentDirective,
    /// The StyleSheetList of a document or a shadow root.
    /// https://drafts.csswg.org/cssom/#dom-documentorshadowroot-stylesheets
    StyleSheets,
    /// The map of preloaded resources of a document.
    /// https://html.spec.whatwg.org/multipage/links.html#map-of-preloaded-resources
    MapOfPreloadedResources,
    /// The responses that the requests of a document share while it loads.
    SharedResponses,
    /// The CustomStateSet of an element.
    /// https://html.spec.whatwg.org/multipage/custom-elements.html#states-set
    CustomStateSet,
    /// The [[computedStyleMapCache]] internal slot of an element.
    /// https://drafts.css-houdini.org/css-typed-om-1/#dom-element-computedstylemapcache-slot
    ComputedStyleMap,
    /// The cached attr-associated elements objects of an element, by the content attribute they are for.
    /// https://html.spec.whatwg.org/multipage/common-dom-interfaces.html#cached-attr-associated-elements-object
    CachedAttrAssociatedElementsObjects,
    /// The DOMStringMap of an element.
    /// https://html.spec.whatwg.org/multipage/dom.html#dom-dataset
    Dataset,
}

/// An object that a reflecting IDL attribute of an element returned, and the key it is kept under.
/// Only a ScriptHook can run script, or update style or layout.
struct ReflectedObject {
    key: ReflectedObjectKey,
    synchronize: Option<SynchronizeSteps>,
    object: WrappableMember,
}

/// The field of the rarer extras of a node that holds the objects of its reflecting IDL attributes, its DOMTokenLists of
/// reflected IDL attributes and the objects of the reflecting IDL attributes of an SVG element, and the objects it keeps,
/// from the first time one is asked for.
// NB: The kinds share one field so that the rarer extras of every node hold one pointer for them, rather than one for
//     each, as no node keeps many.
#[derive(Default)]
pub(crate) struct ReflectedObjectsField(OnceCell<Box<UnsafeCell<Vec<ReflectedObject>>>>);

impl SnapshotInParts for ReflectedObjectsField {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        for object in self.objects().unwrap_or_default() {
            match object.key {
                // NB: The navigation to the page makes the History again, a loaded document has no use for the others,
                //     and the bindings refuse what is left in them.
                ReflectedObjectKey::Kept(
                    KeptObject::History | KeptObject::MapOfPreloadedResources | KeptObject::SharedResponses,
                ) => {}
                key if key.is_of_attribute_that_only_shows_node() => {}
                _ => writer.refuse("an object that a node keeps"),
            }
        }
    }
}

impl ReflectedObjectsField {
    /// The objects. Only add() adds to them, which holds no reference to them while it adds one.
    fn objects(&self) -> Option<&[ReflectedObject]> {
        // SAFETY: Nothing changes the objects while a reference to them lives, see add().
        self.0.get().map(|objects| unsafe { (*objects.get()).as_slice() })
    }

    /// The objects that saved pages have by the attribute that returns them.
    pub(crate) fn objects_of_attributes(&self) -> impl Iterator<Item = NonNull<c_void>> {
        let objects = self.objects().unwrap_or_default().iter();
        let objects = objects.filter(|object| object.key.is_of_attribute_that_only_shows_node());
        objects.filter_map(|object| object.object.get())
    }

    /// The object kept under `key`, if any.
    pub(crate) fn find(&self, key: ReflectedObjectKey) -> Option<NonNull<c_void>> {
        self.objects()?
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.object.get().expect("an entry holds an object"))
    }

    /// The object of the entry at `index` and its key, if there is one. Unlike a reference to the objects, this can be
    /// asked for again after steps that add an object.
    pub(crate) fn entry(
        &self,
        index: usize,
    ) -> Option<(ReflectedObjectKey, Option<SynchronizeSteps>, NonNull<c_void>)> {
        let entry = self.objects()?.get(index)?;
        Some((entry.key, entry.synchronize, entry.object.get()?))
    }

    /// Keeps `object` under `key`, which `synchronize` runs on after each change to the attribute it reflects.
    pub(crate) fn add(&self, key: ReflectedObjectKey, synchronize: Option<SynchronizeSteps>, object: NonNull<c_void>) {
        let objects = self.0.get_or_init(Box::default);
        // SAFETY: Nothing else references the objects while this adds one, see objects().
        let objects = unsafe { &mut *objects.get() };
        objects.push(ReflectedObject {
            key,
            synchronize,
            object: WrappableMember::null(),
        });
        objects.last().expect("the entry was just added").object.set(object);
    }
}

// SAFETY: Visits the objects in place, in memory that the element owns, which only add() grows while it lives, never
//         a finalizer or sweep callback, and never while a collection runs.
unsafe impl Trace for ReflectedObjectsField {
    #[inline(always)]
    fn trace<'c>(&'c self, visitor: &mut libgc_api::Visitor<'c>) {
        let Some(objects) = self.objects() else {
            return;
        };
        for entry in objects {
            // SAFETY: See above.
            unsafe { visitor.visit_owned_slots(&entry.object) };
        }
    }
}

/// The object that the reflecting IDL attribute of `element` returns that reflects `attribute`, the one that `slot`
/// numbers among those of the attribute, which `create` makes the first time it is asked for, as the start of its
/// cell. `synchronize` runs on the object after each change to the attribute.
pub(crate) fn reflected_object(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    attribute: &'static str,
    slot: u8,
    synchronize: Option<SynchronizeSteps>,
    create: impl FnOnce() -> NonNull<c_void>,
) -> NonNull<c_void> {
    let key = ReflectedObjectKey::Svg { attribute, slot };
    if let Some(object) = rare_extras(element)
        .and_then(|extras| extras.rarer())
        .and_then(|rarer| rarer.reflected_objects.find(key))
    {
        return object;
    }

    // NB: The object is made before the element keeps it, as making it can collect garbage, which traces the objects.
    let object = create();
    ensure_rare_extras(main_thread, element)
        .ensure_rarer()
        .reflected_objects
        .add(key, synchronize, object);
    let core = element.element_core().expect("only an element reflects attributes");
    core.set_extra_flags(core.extra_flags() | ELEMENT_EXTRA_HAS_SVG_REFLECTED_OBJECTS);
    object
}

/// The object of `node` that `which` names, if the node keeps it, as the start of its cell.
pub(crate) fn kept_object_if_any(node: NodeRef, which: KeptObject) -> Option<NonNull<c_void>> {
    rare_extras(node)
        .and_then(|extras| extras.rarer())
        .and_then(|rarer| rarer.reflected_objects.find(ReflectedObjectKey::Kept(which)))
}

/// The object of `node` that `which` names, which `create` makes the first time it is asked for, as the start of its
/// cell.
pub(crate) fn kept_object(
    main_thread: &mut MainThread<'_>,
    node: NodeRef,
    which: KeptObject,
    create: impl FnOnce() -> NonNull<c_void>,
) -> NonNull<c_void> {
    if let Some(object) = kept_object_if_any(node, which) {
        return object;
    }
    // NB: The object is made before the node keeps it, as making it can collect garbage, which traces the objects.
    let object = create();
    ensure_rare_extras(main_thread, node)
        .ensure_rarer()
        .reflected_objects
        .add(ReflectedObjectKey::Kept(which), None, object);
    object
}

/// The attribute change steps of the objects of the reflecting IDL attributes of `element`, for a change to its
/// attribute without a namespace whose local name is `local_name`, which run for an element that has one.
/// https://svgwg.org/svg2-draft/types.html#SynchronizingReflectedValues
pub(crate) fn attribute_changed(element: NodeRef, local_name: Utf16StringUnits<'_>) {
    let objects = || {
        rare_extras(element)
            .and_then(|extras| extras.rarer())
            .map(|rarer| &rarer.reflected_objects)
    };
    // NB: The steps can make objects, which can collect garbage, so each entry is looked up again after the steps of
    //     the one before it.
    let mut index = 0;
    while let Some((key, synchronize, object)) = objects().and_then(|objects| objects.entry(index)) {
        index += 1;
        if let ReflectedObjectKey::Svg { attribute, .. } = key
            && let Some(synchronize) = synchronize
            && units_equal_ascii(local_name, attribute)
        {
            synchronize(object);
        }
    }
}
