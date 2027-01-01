/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021-2023, Linus Groh <linusg@serenityos.org>
 * Copyright (c) 2021-2025, Luke Wilde <luke@ladybird.org>
 * Copyright (c) 2021-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2024, Matthew Olsson <mattco@serenityos.org>
 * Copyright (c) 2025, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2025, Simon Farre <simon.farre.cx@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Adopting a node into a document.
//! https://dom.spec.whatwg.org/#concept-node-adopt

use core::ptr::NonNull;

use super::attr::for_each_attribute_node;
use super::document_shadow_roots;
use super::document_shadow_roots::ShadowRootList;
use super::element::is_custom;
use super::element_core::ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY;
use super::element_factory::ElementRegistry;
use super::element_steps::run_adopting_steps;
use super::mutation_observers::note_observed_types_of_registered_observers;
use super::node::NodeCell;
use super::node_class::NODE_CLASS_HAS_ADOPTING_STEPS;
use super::node_core::DOCUMENT_MAY_HAVE_BLOCKING_WHEEL_EVENT_LISTENER;
use super::node_core::DOCUMENT_STYLE_HAS_SPELLING_MARKERS;
use super::node_core::NodeType;
use super::node_directory::unique_id_if_named;
use super::node_object_hooks;
use super::node_ref::NodeRef;
use super::range::move_live_ranges;
use super::remove::remove;
use super::rooted_nodes::with_rooted_nodes;
use super::shadow_root;
use super::slots::SHADOW_ROOT_KEEP_CUSTOM_ELEMENT_REGISTRY_NULL;
use super::slots::forget_assigned_slot_change;
use super::top_layer;
use super::traversal::move_node_iterators;
use super::tree::for_each_shadow_including_inclusive_descendant;
use super::tree_version::tree_joined_another_document;
use crate::animations::animatable::move_animations_to_document;
use crate::css::style::environment_changes::note_element_whose_style_may_read_viewport;
use crate::css::style::sheet_input::host_if_made;
use crate::editing::spelling;
use crate::html::custom_element_reactions::enqueue_an_adopted_callback_reaction;
use crate::html::custom_element_registry::CustomElementRegistry;
use crate::html::custom_element_registry::is_a_global_custom_element_registry;
use crate::html::custom_element_registry::keep_custom_element_registry_null;
use crate::html::custom_element_registry::look_up_a_custom_element_registry;
use crate::html::custom_element_registry::set_custom_element_registry;
use crate::html::template::appropriate_template_contents_owner_document;
use crate::layout::layout_changes;
use crate::layout::layout_changes::LayoutChange;
use crate::stage::MainThread;
use crate::stage::MayRunScript;
use crate::stage::TreeChange;

unsafe extern "C" {
    // None of these runs script, or updates style or layout.
    /// Whether the documents have the same relevant settings object.
    fn web_dom_documents_have_same_relevant_settings_object(a: NonNull<NodeCell>, b: NonNull<NodeCell>) -> bool;
}

/// https://dom.spec.whatwg.org/#concept-node-adopt
#[inline]
pub(crate) fn adopt(main_thread: &mut MayRunScript<'_>, node: NodeRef, document: NodeRef) {
    // AD-HOC: The spec also adopts a shadow root on its own: one that replaces a child, and one that is the contents of a
    //         template. But a shadow root stays in the document of its host — so it only moves along with its host.
    if node.is_shadow_root() {
        return;
    }

    // To adopt a node node into a document document:

    // 2. If node’s parent is non-null, then remove node.
    if node.parent().is_some() {
        remove(main_thread, node, false);

        // NB: Script can run as node leaves its parent. Where it has put node into a tree again, node stays there.
        if node.parent().is_some() {
            return;
        }
    }

    // 1. Let oldDocument be node’s node document.
    // NB: This is read here, as script that ran above can have adopted node into another document.
    let old_document = node.document();

    // 3. If document is not oldDocument, then:
    if document != old_document {
        main_thread.change_tree(|tree| adopt_from_other_document(tree, node, old_document, document));
    }
}

/// Step 3 of adopting `node`, which has no parent, into `document`, which is not `old_document`, its node document.
/// https://dom.spec.whatwg.org/#concept-node-adopt
pub(crate) fn adopt_from_other_document(
    tree: &mut TreeChange<'_, '_>,
    node: NodeRef,
    old_document: NodeRef,
    document: NodeRef,
) {
    // NB: A node brings its blocking wheel listeners and the state it inherited from them with it, and this
    //     document was never told that either exists. The old document's answer covers both, and both only ever
    //     make the answer more conservative.
    if old_document.document_core().may_have_blocking_wheel_event_listener() {
        document
            .document_core()
            .add_flags(DOCUMENT_MAY_HAVE_BLOCKING_WHEEL_EVENT_LISTENER);
    }

    // INTEROP: The adopted style sheets of a shadow root are constructed for its document, so other engines empty them
    //          when the shadow root moves to another document. A move between a document and the document of its
    //          template contents keeps them.
    let keeps_adopted_style_sheets = is_template_contents_document_of(tree, document, old_document)
        || is_template_contents_document_of(tree, old_document, document);

    with_rooted_nodes(tree, |tree, shadow_roots_with_sheets_to_move| {
        // A sheet adopted or injected into a shadow root travels with it, and its identity in the style engine
        // belongs to the document it is leaving. Give it up here, while that document is still the
        // one the sheet answers to, and take a new one below.
        // OPTIMIZATION: Few documents have a shadow root, and the old one lists all of its own, also those in subtrees that
        //               are not connected.
        if document_shadow_roots::first(old_document, ShadowRootList::All).is_some() {
            for_each_shadow_including_inclusive_descendant(node, &mut |inclusive_descendant| {
                let Some(shadow_root) = inclusive_descendant.shadow_root_core() else {
                    return;
                };
                // NB: Removing the sheets detaches them, while the shadow root is still in the document they left.
                if !keeps_adopted_style_sheets && shadow_root.adopted_style_sheets().get().is_some() {
                    (node_object_hooks::hooks().clear_adopted_style_sheets)(inclusive_descendant.cell());
                }
                shadow_roots_with_sheets_to_move.push(inclusive_descendant);
                crate::css::style::scope_sheets::shadow_root_sheets_without_owner_node_moved(
                    tree,
                    inclusive_descendant,
                    false,
                );
            });
        }

        // NB: The nodes of the subtree all have the same node document, so this is the same for each of them.
        // SAFETY: The documents are live.
        let preserves_wrappers = unsafe {
            !web_dom_documents_have_same_relevant_settings_object(
                NonNull::from(old_document.cell()),
                NonNull::from(document.cell()),
            )
        };

        let old_host_with_remembered_sizes =
            host_if_made(old_document).filter(|host| host.may_have_last_remembered_sizes());

        // OPTIMIZATION: While changing the owner document, note whether either
        //               of the next two walks has work. Adopting steps can
        //               change the tree, so keep following live links there.
        let mut has_custom_elements = false;
        let mut has_adopting_steps = false;
        // 1. For each inclusiveDescendant in node’s shadow-including inclusive descendants:
        for_each_shadow_including_inclusive_descendant(node, &mut |inclusive_descendant| {
            has_custom_elements |= is_custom(inclusive_descendant);
            has_adopting_steps |= inclusive_descendant.class_id().steps() & NODE_CLASS_HAS_ADOPTING_STEPS != 0;
            // NB: The removing steps leave an element in the top layer whose removal from it is pending. The top layer of
            //     the new document does not contain it.
            if inclusive_descendant.is_element() && top_layer::is_contained_in_top_layer(inclusive_descendant) {
                top_layer::remove_an_element_from_the_top_layer_immediately(tree, inclusive_descendant);
            }
            if let Some(old_host) = old_host_with_remembered_sizes
                && inclusive_descendant.is_element()
                && let Some(element) = unique_id_if_named(tree, inclusive_descendant)
            {
                let change = LayoutChange::ForgetLastRememberedSizeOfDepartedElement(element);
                layout_changes::queue(old_host, change);
            }
            // 1. Set inclusiveDescendant’s node document to document.
            set_document(tree, inclusive_descendant, document, preserves_wrappers);

            // NB: The document notes the record types the registered observers of the node ask for, see
            //     mutation_observers.rs.
            if inclusive_descendant.core().has_registered_observers() {
                note_observed_types_of_registered_observers(inclusive_descendant);
            }

            // 2. If inclusiveDescendant is a shadow root and if any of the following are true:
            //    - inclusiveDescendant’s custom element registry is null and inclusiveDescendant’s keep custom element
            //      registry null is false; or
            //    - inclusiveDescendant’s custom element registry is a global custom element registry,
            //    then set inclusiveDescendant’s custom element registry to document’s effective global custom element
            //    registry.
            if let Some(shadow_root) = inclusive_descendant.shadow_root_core() {
                let current_registry = shadow_root.custom_element_registry().get();
                if (current_registry.is_none()
                    && shadow_root.flags() & SHADOW_ROOT_KEEP_CUSTOM_ELEMENT_REGISTRY_NULL == 0)
                    || is_a_global_custom_element_registry(current_registry)
                {
                    shadow_root
                        .custom_element_registry()
                        .set(ElementRegistry::of_effective_global_registry(document).registry(document));
                }
            }
            // 3. Otherwise, if inclusiveDescendant is an element:
            else if let Some(element) = inclusive_descendant.element_core() {
                // 1. Set the node document of each attribute in inclusiveDescendant’s attribute list to document.
                // NB: An attribute node that has not been created yet takes its document when it is.
                for_each_attribute_node(inclusive_descendant, |attribute| {
                    set_document(tree, attribute, document, preserves_wrappers);
                });

                // 2. If any of the following are true:
                //    - inclusiveDescendant’s custom element registry is null and inclusiveDescendant’s keep custom element
                //      registry null is false; or
                //    - inclusiveDescendant’s custom element registry is a global custom element registry,
                //    then:
                // OPTIMIZATION: After the document change, the global registry flag
                //               already denotes the new document's registry. A child
                //               with no custom element fields also takes that registry
                //               from a flagged parent, or from the document at the root.
                if document.document_core().custom_element_registry_is_global() {
                    if element.flags() & ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY != 0 {
                        return;
                    }
                    if inclusive_descendant.rare_data().is_null()
                        && inclusive_descendant.parent().is_none_or(|parent| {
                            parent.element_core().is_some_and(|parent| {
                                parent.flags() & ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY != 0
                            })
                        })
                    {
                        element.set_flag(ELEMENT_USES_DOCUMENT_GLOBAL_CUSTOM_ELEMENT_REGISTRY, true);
                        return;
                    }
                }
                let current_registry = look_up_a_custom_element_registry(inclusive_descendant);
                if (current_registry.is_none() && !keep_custom_element_registry_null(inclusive_descendant))
                    || is_a_global_custom_element_registry(current_registry)
                {
                    // 1. Let registry be null.
                    let parent = inclusive_descendant.parent();
                    let registry = if current_registry.is_some()
                        || parent.is_none_or(|parent| {
                            parent.node_type() == NodeType::DOCUMENT_FRAGMENT_NODE && !parent.is_shadow_root()
                        }) {
                        // 2. If inclusiveDescendant’s custom element registry is non-null, inclusiveDescendant’s parent is
                        //    null, or inclusiveDescendant’s parent is an exclusive DocumentFragment node, then set registry
                        //    to document’s custom element registry.
                        CustomElementRegistry::of_document(document)
                    } else {
                        // 3. Otherwise, set registry to the result of looking up a custom element registry given
                        //    inclusiveDescendant’s parent.
                        parent.and_then(look_up_a_custom_element_registry)
                    };

                    // 4. Set inclusiveDescendant’s custom element registry to registry’s effective global custom element
                    //    registry.
                    set_custom_element_registry(
                        tree,
                        inclusive_descendant,
                        registry.filter(|registry| is_a_global_custom_element_registry(Some(*registry))),
                    );
                }
            }
        });

        // 2. For each inclusiveDescendant in node’s shadow-including inclusive descendants that is custom, in
        //    shadow-including tree order:
        //    enqueue a custom element callback reaction with inclusiveDescendant, callback name "adoptedCallback", and
        //    « oldDocument, document ».
        if has_custom_elements {
            for_each_shadow_including_inclusive_descendant(node, &mut |inclusive_descendant| {
                if is_custom(inclusive_descendant) {
                    enqueue_an_adopted_callback_reaction(tree, inclusive_descendant, old_document, document);
                }
            });
        }

        // 3. For each inclusiveDescendant in node’s shadow-including inclusive descendants, in shadow-including tree
        //     order:
        //    run the adopting steps with inclusiveDescendant and oldDocument.
        if has_adopting_steps {
            for_each_shadow_including_inclusive_descendant(node, &mut |inclusive_descendant| {
                // OPTIMIZATION: Most classes have no adopting steps.
                if inclusive_descendant.class_id().steps() & NODE_CLASS_HAS_ADOPTING_STEPS == 0 {
                    return;
                }
                run_adopting_steps(tree, inclusive_descendant, old_document);
            });
        }

        // The engine the adopted sheets were attached to belongs to the document they left;
        // attaching them again is what tells this one that they decide here. Do this after the
        // shadow root has given up the identities it had in its old document.
        for index in 0..shadow_roots_with_sheets_to_move.len() {
            let shadow_root = shadow_roots_with_sheets_to_move.get(index);
            crate::css::style::scope_sheets::shadow_root_sheets_without_owner_node_moved(tree, shadow_root, true);
        }
    });

    // AD-HOC: Live ranges are registered with the document their boundary points belong to. The removal in step 2
    //         only clamps ranges anchored in node's own tree, so ranges anchored in a parentless node's tree cross
    //         into this document with their boundaries intact and must be re-registered here.
    move_live_ranges(tree, old_document, document);

    // Spelling markers belong to the document whose spellchecker flagged the text, so they stay behind when the
    // text moves to another document.
    if old_document
        .document_core()
        .has_style_flag(DOCUMENT_STYLE_HAS_SPELLING_MARKERS)
    {
        for_each_shadow_including_inclusive_descendant(node, &mut |descendant| {
            spelling::did_adopt_text(tree, old_document, descendant);
        });
    }
    move_node_iterators(tree, node, old_document, document);
    // NB: A tree whose root is an element follows the version counters of its node document, see tree_version.rs.
    tree_joined_another_document(tree, node);
}

/// Whether `template_contents_document` is the appropriate template contents owner document of `document`, and not
/// `document` itself.
/// https://html.spec.whatwg.org/multipage/scripting.html#appropriate-template-contents-owner-document
fn is_template_contents_document_of(
    main_thread: &mut MainThread<'_>,
    template_contents_document: NodeRef,
    document: NodeRef,
) -> bool {
    template_contents_document
        .document_core()
        .created_for_appropriate_template_contents()
        && !document.document_core().created_for_appropriate_template_contents()
        && appropriate_template_contents_owner_document(main_thread, document) == template_contents_document
}

/// Sets the node document of `node`, which is not a document, to `document`. The wrapper of the node is preserved
/// before that where `preserves_wrapper` says so.
fn set_document(tree: &mut TreeChange<'_, '_>, node: NodeRef, document: NodeRef, preserves_wrapper: bool) {
    let old_document = node.document();
    if old_document == document {
        return;
    }

    // https://dom.spec.whatwg.org/#create-a-node
    // NB: A node keeps the realm it was created in when it moves to a document of another realm.
    if preserves_wrapper {
        (node_object_hooks::hooks().preserve_main_world_wrapper)(node.cell());
    }

    node.core().set_document(tree, document.pointer());

    if node.is_element() {
        // NB: The note is settled against the style engine of the document the element is in, and it has left that one.
        forget_assigned_slot_change(old_document, node);
        note_element_whose_style_may_read_viewport(tree, document, node);
        move_animations_to_document(node, old_document, document);

        // NB: The set of elements with rendered text is the old document's, and the element is not in the new
        //     document's.
        node.core().cpp_flags().remove_from_set_of_elements_with_rendered_text();
    } else if node.is_shadow_root() {
        shadow_root::did_change_document(node, old_document);
    }
}
