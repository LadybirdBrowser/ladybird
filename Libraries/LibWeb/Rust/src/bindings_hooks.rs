/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What the Rust bindings do for this crate. The bindings depend on this crate, so this crate calls them through a
//! table of functions that they register.

use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::OnceLock;

use ak::Utf16String;
use liburl_rust::Url;

use crate::animations::host_effects::AnimationHooks;
use crate::css::style::font_computer::FontComputerHooks;
use crate::css::style::sheet_imports::StyleSheetImport;
use crate::css::style_sheet::NativeStyleSheet;
use crate::dom::dispatch::EventHooks;
use crate::dom::document_highlights::HighlightRegistryOps;
use crate::dom::hooks::{HookException, InlineType};
use crate::dom::intersection_observation::IntersectionObserverHooks;
use crate::dom::mutation_observers::MutationObserverHooks;
use crate::dom::node::NodeCell;
use crate::dom::node_object_hooks::NodeObjectHooks;
use crate::dom::promise::PromiseHooks;
use crate::dom::qualified_name::QualifiedNameImpl;
use crate::dom::range::RangeCell;
use crate::dom::scroll_hooks::ScrollHooks;
use crate::html::close_watcher::CloseWatcherScriptOps;
use crate::html::custom_element_registry::CustomElementHooks;
use crate::html::document_lifecycle::DocumentLifecycleHooks;
use crate::html::file_input::FileListOps;
use crate::html::form_submission::EntryListOps;
use crate::html::image_hooks::ImageHooks;
use crate::html::key_input_hooks::{ClipboardHooks, PointersHooks};
use crate::html::link::LinkedResourceSteps;
use crate::html::media_data::MediaElementOps;
use crate::html::navigable_container::EmbeddedContentHooks;
use crate::html::navigation_hooks::NavigationHooks;
use crate::html::rendering_update::RenderingUpdateHooks;
use crate::html::script::{InlineScriptPosition, ScriptElementFetchOptions};
use crate::html::window_hooks::WindowHooks;
use crate::page::PageHooks;
use crate::stage::{MainThread, ScriptHook};
use crate::svg::use_element::ResourceDocumentHooks;

/// See [`SecurityHooks::trusted_types_compliant_attribute_value`].
pub type CompliantAttributeValue =
    fn(element: &NodeCell, name: &QualifiedNameImpl, value: Utf16String) -> Result<Utf16String, HookException>;

/// What the bindings do to keep content from running script that its policies do not allow.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct SecurityHooks {
    /// Whether the Should element's inline behavior be blocked by Content Security Policy? algorithm returns "Blocked"
    /// when executed upon the element, the type, and the source. Runs no script, and leaves the tree as it is.
    /// https://w3c.github.io/webappsec-csp/#should-block-inline
    pub inline_behavior_is_blocked: fn(element: &NodeCell, InlineType, source: &Utf16String) -> bool,
    /// The Trusted Type compliant string for the text, which is to run as the script of the element, or none where the
    /// steps threw. The sink is "HTMLScriptElement text" where `sink_is_html` says so, and otherwise "SVGScriptElement
    /// text". Can run script.
    /// https://w3c.github.io/trusted-types/dist/spec/#prepare-script-text
    pub trusted_type_compliant_script_text:
        fn(element: &NodeCell, script_text: &Utf16String, sink_is_html: bool) -> Option<Utf16String>,
    /// The Trusted Types-compliant value of the attribute with the name of the element, given the value. Can run script.
    /// https://w3c.github.io/trusted-types/dist/spec/#validate-attribute-mutation
    pub trusted_types_compliant_attribute_value: ScriptHook<CompliantAttributeValue>,
    /// Discards the pending exception, which there must be. Runs no script.
    pub discard_pending_exception: fn(),
}

/// What the bindings do for the security of content. One of the hooks can run script, so nothing borrowed from the tree
/// may be held across a call.
pub(crate) fn security_hooks(_main_thread: &mut MainThread<'_>) -> &'static SecurityHooks {
    &bindings_hooks().security
}

/// What the bindings do for the script elements.
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct ScriptHooks {
    /// Whether the running script is of a wrapper world other than the main one. Runs no script.
    pub running_script_is_of_other_world: fn() -> bool,
    /// Creates an import map parse result, a cell, given the text and the base URL in the relevant realm of the element.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#create-an-import-map-parse-result
    pub create_an_import_map_parse_result:
        fn(element: &NodeCell, input: &Utf16String, base_url: &Url) -> NonNull<c_void>,
    /// Registers an import map given the relevant global object of the element. Can run script.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#register-an-import-map
    ///
    /// # Safety
    ///
    /// `result` must be a live cell that create_an_import_map_parse_result() answered.
    pub register_an_import_map: ScriptHook<unsafe fn(element: &NodeCell, result: NonNull<c_void>)>,
    /// Fetches a classic script given the CORS setting of the options and the name of an encoding, and marks the
    /// element as ready given the result.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-classic-script
    pub fetch_a_classic_script:
        ScriptHook<fn(element: &NodeCell, url: &Url, options: ScriptElementFetchOptions, encoding: &Utf16String)>,
    /// Fetches an external module script graph, whose integrity metadata it resolves first where the options have none,
    /// and queues a task that marks the element as ready given the result.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-a-module-script-tree
    pub fetch_an_external_module_script_graph:
        ScriptHook<fn(element: &NodeCell, url: Url, options: ScriptElementFetchOptions)>,
    /// Fetches an inline module script graph given the document base URL of the element, and queues a task that marks
    /// the element as ready given the result.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#fetch-an-inline-module-script-graph
    pub fetch_an_inline_module_script_graph: ScriptHook<
        fn(
            element: &NodeCell,
            source_text: Utf16String,
            position: InlineScriptPosition,
            options: ScriptElementFetchOptions,
        ),
    >,
    /// Creates a classic script, an HTML::Script, given the document base URL of the element.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#creating-a-classic-script
    pub create_a_classic_script: fn(
        element: &NodeCell,
        source_text: Utf16String,
        position: InlineScriptPosition,
        options: ScriptElementFetchOptions,
    ) -> NonNull<c_void>,
    /// Runs a classic script. Runs script.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#run-a-classic-script
    ///
    /// # Safety
    ///
    /// `script` must be a live HTML::ClassicScript.
    pub run_a_classic_script: ScriptHook<unsafe fn(script: NonNull<c_void>)>,
    /// Runs a module script. Runs script.
    /// https://html.spec.whatwg.org/multipage/webappapis.html#run-a-module-script
    ///
    /// # Safety
    ///
    /// `script` must be a live HTML::ModuleScript.
    pub run_a_module_script: ScriptHook<unsafe fn(script: NonNull<c_void>)>,
}

/// What the bindings do for the script elements. Some of the hooks can run script, so nothing borrowed from the tree
/// may be held across a call.
pub(crate) fn script_hooks(_main_thread: &mut MainThread<'_>) -> &'static ScriptHooks {
    &bindings_hooks().scripts
}

/// How the bindings perform a microtask checkpoint, which can run script.
/// https://html.spec.whatwg.org/multipage/webappapis.html#perform-a-microtask-checkpoint
///
/// Only a ScriptHook can run script, or update style or layout.
pub struct MicrotaskHooks {
    pub perform_a_checkpoint: ScriptHook<fn()>,
    /// Performs a microtask checkpoint if the JavaScript execution context stack is empty.
    pub perform_a_checkpoint_if_no_script_runs: ScriptHook<fn()>,
    /// Performs a microtask checkpoint with the JavaScript execution context stack set aside, as spinning the event
    /// loop does.
    pub perform_a_checkpoint_outside_of_script: ScriptHook<fn()>,
    /// Has checkpoints wait until as many calls of `resume_checkpoints` follow.
    pub defer_checkpoints: fn(),
    pub resume_checkpoints: fn(),
    /// Has checkpoints wait, and a script or a callback that starts assert, until as many calls of `allow_script`
    /// follow.
    pub forbid_script: fn(),
    pub allow_script: fn(),
}

/// How the bindings perform a microtask checkpoint. The hooks can run script, so nothing borrowed from the tree may be
/// held across a call.
pub(crate) fn microtask_hooks(_main_thread: &mut MainThread<'_>) -> &'static MicrotaskHooks {
    &bindings_hooks().microtasks
}

/// Only a ScriptHook can run script, or update style or layout.
pub struct BindingsHooks {
    pub animations: AnimationHooks,
    pub clipboard: ClipboardHooks,
    pub close_watchers: CloseWatcherScriptOps,
    /// Makes a live range from (`start_node`, `start_offset`) to (`end_node`, `end_offset`).
    pub create_range:
        fn(start_node: &NodeCell, start_offset: u32, end_node: &NodeCell, end_offset: u32) -> NonNull<RangeCell>,
    pub custom_elements: CustomElementHooks,
    /// Discards the fetches that the speculative HTML parser of the document started.
    pub discard_speculative_preloads: fn(document: &NodeCell),
    pub document_lifecycle: DocumentLifecycleHooks,
    pub embedded_content: EmbeddedContentHooks,
    pub events: EventHooks,
    /// Fetches the style sheet that the import, which holds the document, imports into the style sheet, and answers
    /// whether there is one to import.
    pub fetch_a_style_sheet_import:
        fn(import: &StyleSheetImport, document: &NodeCell, parent_style_sheet: &NativeStyleSheet) -> bool,
    pub file_lists: FileListOps,
    pub font_computers: FontComputerHooks,
    pub form_submission: EntryListOps,
    pub highlight_registries: HighlightRegistryOps,
    pub images: ImageHooks,
    pub intersection_observers: IntersectionObserverHooks,
    /// Makes the NamedNodeMap of the element, which has none, and which keeps it. Answers the start of its cell.
    pub make_attribute_map: fn(element: &NodeCell) -> NonNull<c_void>,
    pub media_elements: MediaElementOps,
    pub microtasks: MicrotaskHooks,
    pub mutation_observers: MutationObserverHooks,
    pub navigation: NavigationHooks,
    pub node_objects: NodeObjectHooks,
    pub page: PageHooks,
    pub pointers: PointersHooks,
    pub promises: PromiseHooks,
    /// Runs the steps for the link element. Can start fetches, and run script.
    pub run_linked_resource_steps: ScriptHook<fn(link: &NodeCell, LinkedResourceSteps)>,
    pub rendering_update: RenderingUpdateHooks,
    pub resource_documents: ResourceDocumentHooks,
    pub scripts: ScriptHooks,
    pub scrolling: ScrollHooks,
    pub security: SecurityHooks,
    /// Lets go of the responses that the requests of the document share while it loads, as its load has ended.
    pub stop_sharing_responses: fn(document: &NodeCell),
    pub windows: WindowHooks,
}

static HOOKS: OnceLock<BindingsHooks> = OnceLock::new();

#[inline]
pub(crate) fn bindings_hooks() -> &'static BindingsHooks {
    HOOKS
        .get()
        .expect("the bindings register their hooks before any node exists")
}

/// Registers what the bindings do, which each agent does as it starts. All of them register the same hooks, of which
/// the first stay.
pub fn register_bindings_hooks(hooks: BindingsHooks) {
    HOOKS.get_or_init(|| hooks);
}
