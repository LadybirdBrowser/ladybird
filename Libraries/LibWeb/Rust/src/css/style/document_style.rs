/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a document keeps for its style whether or not it has a style engine yet.

use super::engine_calls::with_engine;
use super::environment_changes::supported_color_schemes_changed;
use super::host_atoms;
use super::reaction_application::{DisplayListInvalidation, request_document_repaint};
use super::scope_sheets::{FfiScopeSheets, for_each_sheet};
use super::sheet_input::{MediaEnvironmentReaders, flush_deferred_style_change_event, host_of, with_media_environment};
use super::style_computer::{commit_transition_stabilization_epoch, record_first_pass_transition_baselines};
use super::style_update::StyleUpdateStatistics;
use super::tree::StyleNodeID;
use crate::animations::animated_style_updates::animations_of;
use crate::animations::animation_frame::commit_provisional_animation_events;
use crate::animations::rendering_trace::note_rendering_trace_event;
use crate::bindings_hooks::microtask_hooks;
use crate::css::computed_value_types::InheritedUIValues;
use crate::css::css_enums::keyword;
use crate::css::custom_properties::CustomPropertyRegistry;
use crate::css::custom_property_registration::CustomPropertyRegistration;
use crate::css::inline_style_blocks::InlineStyleBlocks;
use crate::css::parser::query_parser::SteadyViewport;
use crate::css::style::presentational_hints::publish_presentational_hints;
use crate::css::style_sheet::style_sheet_matches_dark_color_scheme;
use crate::dom::content_blocker::ContentBlockerState;
use crate::dom::cssom_view::document_element;
use crate::dom::document_shadow_roots::shadow_roots;
use crate::dom::entry_node::EntryNode;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_core::{DocumentReadyState, PageDarkness};
use crate::dom::node_directory::{node_from_unique_id, unique_id};
use crate::dom::node_ref::NodeRef;
use crate::dom::page_snapshot::saved_document::DocumentHead;
use crate::fast_hash::{FastMap, FastSet};
use crate::html::body::LinkColors;
use crate::html::navigable_container::is_top_level_document;
use crate::html::offset_parent::flat_tree_parent_element;
use crate::layout::host_reads::read_arena;
use crate::layout::viewport_propagation::root_background_source;
use crate::painting::force_dark::canvas_is_already_dark;
use crate::painting::page_darkness::visible_page_background_is_dark;
use crate::painting::paint_read::PaintRead;
use crate::painting::record::paint::background_resolution::canvas_background_color;
use crate::painting::style_queries::system_color;
use crate::render_state::BegunRead;
use crate::stage::MainThread;
use crate::stage::MainThreadToken;
use crate::stage::MayRunScript;
use ak::Utf16FlyString;
use libgfx_rust::Color;
use libsnapshot_rust::{SnapshotInParts, Writer};
use smallvec::SmallVec;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Arc;

/// Runs `steps`, which must run no script.
pub(super) fn without_script<R>(
    main_thread: &mut MayRunScript<'_>,
    steps: impl FnOnce(&mut MayRunScript<'_>) -> R,
) -> R {
    let hooks = microtask_hooks(main_thread);
    (hooks.forbid_script)();
    let result = steps(main_thread);
    (hooks.allow_script)();
    result
}

/// Elements by their unique IDs, which do not keep them alive.
pub(super) type WeakElementIds = RefCell<FastSet<i64>>;

#[derive(SnapshotInParts)]
pub(crate) struct DocumentStyle {
    /// https://drafts.css-houdini.org/css-properties-values-api/#dom-window-registeredpropertyset-slot
    #[snapshot(refused = "CSS.registerProperty()")]
    pub(crate) registered_property_set: RefCell<FastMap<Utf16FlyString, CustomPropertyRegistration>>,
    #[snapshot(made_again = "from the style sheets")]
    pub(crate) registered_properties_from_css_property_rules:
        RefCell<FastMap<Utf16FlyString, CustomPropertyRegistration>>,
    #[snapshot(made_again = "tells the states of one page from each other")]
    pub(crate) custom_property_registration_generation: Cell<u64>,
    #[snapshot(made_again = "from the style sheets")]
    pub(crate) custom_property_registry: RefCell<Arc<CustomPropertyRegistry>>,
    #[snapshot(made_again = "as style runs again")]
    pub(crate) custom_property_registry_is_current: Cell<bool>,
    #[snapshot(made_again = "as style runs again")]
    pub(crate) custom_property_environments_need_republishing: Cell<bool>,

    /// https://html.spec.whatwg.org/multipage/semantics.html#meta-color-scheme
    #[snapshot(made_again = "from the meta elements")]
    supported_color_schemes: RefCell<Option<Vec<Utf16FlyString>>>,
    #[snapshot(made_again = "from the meta elements")]
    supported_color_schemes_are_only: Cell<bool>,
    #[snapshot(in_part = DocumentHead::script_has_matched_dark_color_scheme)]
    script_matched_dark_color_scheme: Cell<bool>,
    #[snapshot(made_again = "tells the states of one page from each other")]
    dark_color_scheme_query_generation: Cell<u64>,
    #[snapshot(made_again = "from the style sheets")]
    style_sheets_match_dark_color_scheme: Cell<Option<bool>>,

    /// How far the viewport may move before a media rule of the document answers otherwise.
    #[snapshot(made_again = "as style runs again")]
    pub(super) steady_viewport_for_media_rules: Cell<SteadyViewport>,
    /// The same for its MediaQueryLists and the media attributes of its elements.
    #[snapshot(made_again = "as style runs again")]
    pub(super) steady_viewport_for_media_query_lists: Cell<SteadyViewport>,
    /// The elements to restyle as the viewport changes that the engine does not know to read it.
    #[snapshot(made_again = "as style runs again")]
    pub(super) elements_with_viewport_dependent_style: WeakElementIds,

    /// The colors that the link, alink and vlink attributes of the document's body elements give its links.
    #[snapshot(refused = "a body element that gives the links a color")]
    pub(crate) link_colors: Cell<LinkColors>,

    #[snapshot(made_again = "as style runs again")]
    pub(crate) inline_style_blocks: RefCell<InlineStyleBlocks>,
    #[snapshot(made_again = "as style runs again")]
    elements_with_dirty_style_attributes: WeakElementIds,
    #[snapshot(made_again = "as style runs again")]
    elements_with_dirty_svg_presentation_attribute_style: WeakElementIds,
    /// The elements whose style attributes a style update left out, as nothing of the engine read them.
    #[snapshot(made_again = "as style runs again")]
    elements_with_unreported_style_attributes: WeakElementIds,

    #[snapshot(made_again = "as style runs again")]
    style_stabilization_epoch_depth: Cell<u64>,
    #[snapshot(made_again = "as style runs again")]
    style_stabilization_pass_count: Cell<u64>,
    /// https://drafts.csswg.org/css-transitions-2/#current-transition-generation
    #[snapshot(made_again = "tells the states of one page from each other")]
    transition_generation: Cell<u64>,
    /// Moves on whenever the timelines an element declares by name, or the timeline names it scopes, may have changed.
    #[snapshot(made_again = "tells the states of one page from each other")]
    timeline_declarations_generation: Cell<u64>,
    #[snapshot(made_again = "as style runs again")]
    style_stabilization_has_style_reactions: Cell<bool>,
    #[snapshot(made_again = "as style runs again")]
    animated_custom_property_changes_in_stabilization_epoch: RefCell<FastMap<u32, u64>>,
    #[snapshot(made_again = "as style runs again")]
    animated_custom_property_moves_in_stabilization_epoch: Cell<u64>,
    #[snapshot(made_again = "as style runs again")]
    size_container_moves_in_stabilization_epoch: RefCell<FastMap<StyleNodeID, u64>>,

    #[snapshot(made_again = "counts for tests and tools")]
    pub(super) style_update_statistics: Cell<StyleUpdateStatistics>,
    #[snapshot(made_again = "from the lists of the browser")]
    pub(crate) content_blocker: ContentBlockerState,
}

impl Default for DocumentStyle {
    fn default() -> Self {
        Self {
            registered_property_set: RefCell::default(),
            registered_properties_from_css_property_rules: RefCell::default(),
            custom_property_registration_generation: Cell::default(),
            custom_property_registry: RefCell::new(Arc::new(CustomPropertyRegistry::empty())),
            custom_property_registry_is_current: Cell::default(),
            custom_property_environments_need_republishing: Cell::default(),
            supported_color_schemes: RefCell::default(),
            supported_color_schemes_are_only: Cell::default(),
            script_matched_dark_color_scheme: Cell::default(),
            dark_color_scheme_query_generation: Cell::default(),
            style_sheets_match_dark_color_scheme: Cell::default(),
            steady_viewport_for_media_rules: Cell::new(SteadyViewport::NOWHERE),
            steady_viewport_for_media_query_lists: Cell::new(SteadyViewport::NOWHERE),
            elements_with_viewport_dependent_style: RefCell::default(),
            link_colors: Cell::default(),
            inline_style_blocks: RefCell::new(InlineStyleBlocks::new()),
            elements_with_dirty_style_attributes: RefCell::default(),
            elements_with_dirty_svg_presentation_attribute_style: RefCell::default(),
            elements_with_unreported_style_attributes: RefCell::default(),
            style_stabilization_epoch_depth: Cell::default(),
            style_stabilization_pass_count: Cell::default(),
            transition_generation: Cell::default(),
            timeline_declarations_generation: Cell::default(),
            style_stabilization_has_style_reactions: Cell::default(),
            animated_custom_property_changes_in_stabilization_epoch: RefCell::default(),
            animated_custom_property_moves_in_stabilization_epoch: Cell::default(),
            size_container_moves_in_stabilization_epoch: RefCell::default(),
            style_update_statistics: Cell::default(),
            content_blocker: ContentBlockerState::default(),
        }
    }
}

/// The field of a document's core that owns its DocumentStyle, allocated the first time it is needed.
#[repr(transparent)]
pub struct DocumentStyleField(Cell<*mut c_void>);

impl DocumentStyleField {
    pub(crate) const fn null() -> Self {
        Self(Cell::new(std::ptr::null_mut()))
    }

    pub(crate) fn get(&self) -> Option<&DocumentStyle> {
        // SAFETY: The field points at a state that only this module allocates, and that lives as long as the document
        //         whose core holds the field.
        unsafe { self.0.get().cast::<DocumentStyle>().as_ref() }
    }

    pub(crate) fn ensure(&self) -> &DocumentStyle {
        if self.0.get().is_null() {
            self.0.set(Box::into_raw(Box::<DocumentStyle>::default()).cast());
        }
        self.get().expect("the state was allocated")
    }

    /// Frees the state, as the document is destroyed.
    ///
    /// # Safety
    ///
    /// Nothing may read the state after this.
    pub(crate) unsafe fn release(&self) {
        let state = self.0.replace(std::ptr::null_mut());
        if !state.is_null() {
            // SAFETY: The state was allocated as a Box, and nothing reads it anymore.
            drop(unsafe { Box::from_raw(state.cast::<DocumentStyle>()) });
        }
    }
}

impl SnapshotInParts for DocumentStyleField {
    fn refuse_what_files_lack(&self, writer: &mut Writer<'_>) {
        if let Some(style) = self.get() {
            style.refuse_what_files_lack(writer);
        }
    }
}

pub(super) fn style_of(document: &NodeRef) -> &DocumentStyle {
    document.document_core().style().ensure()
}

// NB: The codes are those of PreferredColorScheme.
pub(crate) const DARK: u8 = 1;
pub(crate) const LIGHT: u8 = 2;

/// Sets the color schemes `document` supports, if it says which, and restyles what depends on them where they changed.
pub(crate) fn set_supported_color_schemes(document: NodeRef, schemes: Option<Vec<Utf16FlyString>>, only: bool) {
    let style = style_of(&document);
    if *style.supported_color_schemes.borrow() == schemes && style.supported_color_schemes_are_only.get() == only {
        return;
    }
    *style.supported_color_schemes.borrow_mut() = schemes;
    style.supported_color_schemes_are_only.set(only);
    supported_color_schemes_changed(document);
}

pub(crate) fn has_supported_color_schemes(document: NodeRef) -> bool {
    style_of(&document).supported_color_schemes.borrow().is_some()
}

/// Whether the color schemes `document` supports hold the one with the name whose raw identity is `scheme`.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_supports_color_scheme(document: EntryNode<'_>, scheme: usize) -> bool {
    let (_, document) = document.enter();
    style_of(&document)
        .supported_color_schemes
        .borrow()
        .iter()
        .flatten()
        .any(|supported| supported.raw_identity() == scheme)
}

/// What `answer` reads of the style of the box of the html element of `document`, if that has one.
fn read_html_element_ui<R>(
    document: NodeRef,
    read: &BegunRead,
    answer: impl FnOnce(&InheritedUIValues) -> R,
) -> Option<R> {
    let html_element =
        document_element(document).filter(|element| element.class_id() == NodeClassId::HTMLHtmlElement)?;
    let host = document.document_core().style_engine_host()?;
    let row = host.row_identities(read).bound_row(html_element.style_node_id()?)?;
    host.read_rows(read, false, |rows| {
        Some(answer(rows.node_style_if_live(row)?.inherited_ui()))
    })
}

fn lists_color_scheme(schemes: &[Utf16FlyString], code: u8) -> bool {
    let name = if code == DARK { "dark" } else { "light" };
    schemes
        .iter()
        .any(|scheme| scheme.as_units().eq_ignore_ascii_case(name))
}

/// The color scheme of the canvas of `document`, whose page prefers `preferred`.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_canvas_color_scheme(document: EntryNode<'_>, read: &BegunRead, preferred: u8) -> u8 {
    let (_, document) = document.enter();
    canvas_color_scheme(document, read, preferred)
}

/// The color of the canvas of `document`, whose page prefers the color scheme `preferred`, with its background on top.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_canvas_background_color(
    document: EntryNode<'_>,
    read: &BegunRead,
    preferred: u8,
) -> u32 {
    let (_, document) = document.enter();
    let canvas_color = canvas_color(document, read, preferred);
    let Some(host) = document.document_core().style_engine_host() else {
        return canvas_color.0;
    };
    let background_color = read_arena(host, read, (), |arena, ()| {
        canvas_background_color(&arena.paintable_rows(), root_background_source(arena))
    });
    canvas_color.blend(background_color).0
}

fn canvas_color(document: NodeRef, read: &BegunRead, preferred: u8) -> Color {
    system_color(keyword::CANVAS, canvas_color_scheme(document, read, preferred) == DARK)
}

pub(crate) fn canvas_color_scheme(document: NodeRef, read: &BegunRead, preferred: u8) -> u8 {
    let supported = style_of(&document).supported_color_schemes.borrow();
    match read_html_element_ui(document, read, |ui| {
        (ui.color_scheme, ui.color_schemes.as_slice().is_empty())
    }) {
        Some((DARK, _)) => DARK,
        Some((_, true)) if lists_color_scheme(supported.as_deref().unwrap_or_default(), preferred) => preferred,
        // The canvas of a page that hasn't got to say what it supports is not to flash in another scheme.
        None if supported.is_none()
            && document.document_core().readiness() == DocumentReadyState::Loading
            && is_top_level_document(document) =>
        {
            preferred
        }
        _ => LIGHT,
    }
}

/// Whether force dark leaves the colors of `document`, whose page prefers the color scheme `preferred`, as they are.
///
/// A page listing 'dark' already offers a dark theme of its own; a page saying 'only' wants its colors kept as written
/// either way — CSS Color Adjust puts UA overrides like force-dark behind exactly that keyword.
#[unsafe(no_mangle)]
pub extern "C" fn style_engine_opts_out_of_force_dark(
    document: EntryNode<'_>,
    read: &BegunRead,
    preferred: u8,
) -> bool {
    let (_, document) = document.enter();
    let style = style_of(&document);
    // Decided the way canvas_color_scheme() decides it: The root element's own list wins outright, and the meta tag
    // only gets to weigh in when the root says nothing.
    let of_root = read_html_element_ui(document, read, |ui| {
        let schemes = ui.color_schemes.as_slice();
        let lists_dark = || {
            schemes
                .iter()
                .any(|scheme| scheme.to_fly_string().as_units().eq_ignore_ascii_case("dark"))
        };
        (ui.color_scheme_only, (!schemes.is_empty()).then(lists_dark))
    });
    let lists_dark = match of_root {
        Some((true, _)) => return true,
        Some((false, Some(lists_dark))) => lists_dark,
        _ if style.supported_color_schemes_are_only.get() => return true,
        _ => lists_color_scheme(
            style.supported_color_schemes.borrow().as_deref().unwrap_or_default(),
            DARK,
        ),
    };
    (lists_dark || has_matching_dark_color_scheme_query(document)) && page_is_dark(document, read, preferred)
}

/// Whether `document` is dark as it is, which stands until something that decides it changes.
fn page_is_dark(document: NodeRef, read: &BegunRead, preferred: u8) -> bool {
    let known = &document.document_core().page_darkness;
    if known.get() == PageDarkness::Unknown {
        let canvas_color = canvas_color(document, read, preferred);
        let is_dark = match document.document_core().style_engine_host() {
            Some(host) => read_arena(host, read, canvas_color, |arena, canvas_color| {
                visible_page_background_is_dark(arena, canvas_color)
            }),
            None => canvas_is_already_dark(canvas_color),
        };
        known.set(if is_dark {
            PageDarkness::Dark
        } else {
            PageDarkness::Light
        });
    }
    known.get() == PageDarkness::Dark
}

/// The PreferredColorScheme codes of the color schemes `document` supports, each once and in order, where it has a list
/// of them.
pub(super) fn supported_color_scheme_codes(document: NodeRef) -> Option<SmallVec<[u8; 2]>> {
    let schemes = style_of(&document).supported_color_schemes.borrow();
    let mut codes = SmallVec::new();
    for scheme in schemes.as_ref()? {
        let name = scheme.as_units();
        let code = if name.eq_ignore_ascii_case("light") {
            LIGHT
        } else if name.eq_ignore_ascii_case("dark") {
            DARK
        } else {
            continue;
        };
        if !codes.contains(&code) {
            codes.push(code);
        }
    }
    Some(codes)
}

fn has_matching_dark_color_scheme_query(document: NodeRef) -> bool {
    let style = style_of(&document);
    if script_has_matched_dark_color_scheme(document) {
        return true;
    }
    let generation = document.document_core().style_sheet_set_generation();
    if style.dark_color_scheme_query_generation.get() == generation
        && let Some(matched) = style.style_sheets_match_dark_color_scheme.get()
    {
        return matched;
    }

    let mut matched = false;
    with_media_environment(document, MediaEnvironmentReaders::MediaRules, &mut |environment| {
        let mut check_sheets_of = |scope: NodeRef| {
            for_each_sheet(scope, FfiScopeSheets::Active, &mut |sheet| {
                matched = matched || style_sheet_matches_dark_color_scheme(sheet, environment);
            });
        };
        check_sheets_of(document);
        for shadow_root in shadow_roots(document) {
            if !shadow_root.is_user_agent_internal_shadow_root() && shadow_root.is_connected() {
                check_sheets_of(shadow_root);
            }
        }
    });
    style.dark_color_scheme_query_generation.set(generation);
    style.style_sheets_match_dark_color_scheme.set(Some(matched));
    matched
}

/// Whether script has asked for a dark color scheme that the page matched.
pub(crate) fn script_has_matched_dark_color_scheme(document: NodeRef) -> bool {
    style_of(&document).script_matched_dark_color_scheme.get()
}

pub(crate) fn set_script_has_matched_dark_color_scheme(document: NodeRef, has_matched: bool) {
    style_of(&document).script_matched_dark_color_scheme.set(has_matched);
}

/// Forgets whether a style sheet of `document` matched a dark color scheme, and answers whether that was known.
pub(super) fn forget_matching_dark_color_scheme_query(document: NodeRef) -> bool {
    style_of(&document)
        .style_sheets_match_dark_color_scheme
        .take()
        .is_some()
}

pub(super) fn note_matching_dark_color_scheme_query(main_thread: &mut MainThread<'_>, document: NodeRef) {
    // A script can discard its MediaQueryList as soon as it has picked a theme.
    if !style_of(&document).script_matched_dark_color_scheme.replace(true) {
        request_document_repaint(main_thread, document, DisplayListInvalidation::PaintCommands);
    }
}

pub(super) fn insert_element(main_thread: &mut MainThread<'_>, elements: &WeakElementIds, element: NodeRef) {
    let id = unique_id(main_thread, element);
    insert_element_id(main_thread, elements, id);
}

fn insert_element_id(main_thread: &mut MainThread<'_>, elements: &WeakElementIds, id: i64) {
    let mut elements = elements.borrow_mut();
    if elements.len() == elements.capacity() {
        elements.retain(|id| node_from_unique_id(main_thread, *id).is_some());
    }
    elements.insert(id);
}

pub(super) fn holds_live_element(main_thread: &mut MainThread<'_>, elements: &WeakElementIds) -> bool {
    elements
        .borrow()
        .iter()
        .any(|id| node_from_unique_id(main_thread, *id).is_some())
}

pub(crate) fn mark_style_attribute_dirty(main_thread: &mut MainThread<'_>, element: NodeRef) {
    if element.is_connected() {
        let document = element.document();
        insert_element(
            main_thread,
            &style_of(&document).elements_with_dirty_style_attributes,
            element,
        );
    }
}

/// Notes that the presentation attributes of the SVG element `element` changed what they declare.
pub(crate) fn presentation_attribute_style_changed(main_thread: &mut MayRunScript<'_>, element: NodeRef) {
    let document = element.document();
    flush_deferred_style_change_event(main_thread, document);
    if element.is_connected() {
        insert_element(
            main_thread,
            &style_of(&document).elements_with_dirty_svg_presentation_attribute_style,
            element,
        );
    }
}

/// Visits the live elements among `ids` that are still connected in `document`.
pub(super) fn visit_connected_elements<'host, T: MainThreadToken<'host>>(
    main_thread: &mut T,
    document: NodeRef,
    ids: FastSet<i64>,
    visit: &mut dyn FnMut(&mut T, NodeRef),
) {
    for id in ids {
        if let Some(element) = node_from_unique_id(main_thread.main_thread(), id)
            && element.is_connected()
            && element.document() == document
        {
            visit(main_thread, element);
        }
    }
}

fn style_attribute_is_known_unread(document: NodeRef) -> bool {
    let host = host_of(document);
    let style = ak::fly_string!("style");
    // SAFETY: The name is live for the call.
    let name = unsafe { host_atoms::intern_attribute_name(host, style.raw_identity(), 0) };
    host_atoms::attribute_is_known_unread(host, name)
}

fn flush_dirty_svg_presentation_attribute_styles(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let elements = style_of(&document)
        .elements_with_dirty_svg_presentation_attribute_style
        .take();
    visit_connected_elements(main_thread, document, elements, &mut |main_thread, element| {
        flush_deferred_style_change_event(main_thread, document);
        publish_presentational_hints(main_thread, element);
    });
}

pub(crate) fn synchronize_dirty_style_attributes(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    flush_dirty_svg_presentation_attribute_styles(main_thread, document);
    // OPTIMIZATION: A style update synchronizes the style attribute of an element whose declarations script changed only
    //               for the selectors and attr()s of the style engine. Where none reads the attribute, it is
    //               synchronized as the DOM reads it, which tells the engine then, and the elements left out are
    //               synchronized at the first style update that something of the engine reads it at.
    let style = style_of(&document);
    if style.elements_with_dirty_style_attributes.borrow().is_empty()
        && style.elements_with_unreported_style_attributes.borrow().is_empty()
    {
        return;
    }
    let mut elements = style.elements_with_dirty_style_attributes.take();
    if style_attribute_is_known_unread(document) {
        for id in elements {
            insert_element_id(main_thread, &style.elements_with_unreported_style_attributes, id);
        }
        return;
    }
    elements.extend(style.elements_with_unreported_style_attributes.take());
    visit_connected_elements(main_thread, document, elements, &mut |main_thread, element| {
        crate::dom::attributes::synchronize_style_attribute(main_thread, element);
    });
}

pub(crate) fn has_dirty_style_attributes(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    let style = style_of(&document);
    holds_live_element(main_thread, &style.elements_with_dirty_style_attributes)
        || holds_live_element(main_thread, &style.elements_with_dirty_svg_presentation_attribute_style)
}

/// Whether a style update would synchronize any dirty style or SVG presentation attributes.
pub(super) fn has_dirty_style_attributes_to_report(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    let style = style_of(&document);
    holds_live_element(main_thread, &style.elements_with_dirty_svg_presentation_attribute_style)
        || (holds_live_element(main_thread, &style.elements_with_dirty_style_attributes)
            && !style_attribute_is_known_unread(document))
}

/// Whether a style update would report the style attributes it left out while nothing read them.
pub(super) fn has_unreported_style_attributes_to_report(main_thread: &mut MainThread<'_>, document: NodeRef) -> bool {
    holds_live_element(
        main_thread,
        &style_of(&document).elements_with_unreported_style_attributes,
    ) && !style_attribute_is_known_unread(document)
}

const ORDINARY_STABILIZATION_ROUND_LIMIT: u64 = 8;

pub(crate) fn is_in_style_stabilization_epoch(document: NodeRef) -> bool {
    document
        .document_core()
        .style()
        .get()
        .is_some_and(|style| style.style_stabilization_epoch_depth.get() > 0)
}

pub(crate) fn is_in_style_stabilization_feedback_epoch(document: NodeRef) -> bool {
    is_in_style_stabilization_epoch(document) && style_of(&document).style_stabilization_pass_count.get() > 1
}

pub(crate) fn style_stabilization_has_style_reactions(document: NodeRef) -> bool {
    is_in_style_stabilization_epoch(document) && style_of(&document).style_stabilization_has_style_reactions.get()
}

pub(super) fn note_style_stabilization_has_style_reactions(document: NodeRef) {
    assert!(is_in_style_stabilization_epoch(document));
    style_of(&document).style_stabilization_has_style_reactions.set(true);
}

pub(crate) fn timeline_declarations_generation(document: NodeRef) -> u64 {
    style_of(&document).timeline_declarations_generation.get()
}

pub(crate) fn note_timeline_declarations_changed(document: NodeRef) {
    let generation = &style_of(&document).timeline_declarations_generation;
    generation.set(generation.get() + 1);
}

/// https://drafts.csswg.org/css-transitions-2/#current-transition-generation
pub(super) fn transition_generation(document: NodeRef) -> u64 {
    style_of(&document).transition_generation.get()
}

pub(crate) fn begin_style_stabilization_epoch(main_thread: &mut MainThread<'_>, document: NodeRef) {
    let style = style_of(&document);
    let depth = style.style_stabilization_epoch_depth.get();
    style.style_stabilization_epoch_depth.set(depth + 1);
    if depth != 0 {
        return;
    }

    // Scripts and microtasks are held back until the epoch ends.
    let hooks = microtask_hooks(main_thread);
    (hooks.forbid_script)();
    (hooks.defer_checkpoints)();
    // SAFETY: The document is live, and the borrow ends here.
    unsafe { &mut *animations_of(document) }.begin_style_stabilization_epoch();
    style.transition_generation.set(style.transition_generation.get() + 1);
    style.style_stabilization_pass_count.set(0);
    style.style_stabilization_has_style_reactions.set(false);
    style
        .animated_custom_property_changes_in_stabilization_epoch
        .borrow_mut()
        .clear();
    style.animated_custom_property_moves_in_stabilization_epoch.set(0);
    style.size_container_moves_in_stabilization_epoch.borrow_mut().clear();
    note_rendering_trace_event("style stabilization epoch");
}

pub(crate) fn end_style_stabilization_epoch(main_thread: &mut MayRunScript<'_>, document: NodeRef) {
    let style = style_of(&document);
    let depth = style.style_stabilization_epoch_depth.get();
    assert!(depth > 0);
    if depth == 1 {
        // Transition actions are committed while the epoch is still active so cancellation events join the provisional
        // event queue and are published by the same observation barrier below.
        commit_transition_stabilization_epoch(main_thread, document, host_of(document));
    }
    style.style_stabilization_epoch_depth.set(depth - 1);
    if depth == 1 {
        commit_provisional_animation_events(document);
        let hooks = microtask_hooks(main_thread);
        (hooks.resume_checkpoints)();
        (hooks.allow_script)();
    }
}

/// The passes after the ordinary rounds within which an epoch settles.
// Size-query and style-reaction dependencies are acyclic, so a coherent pass settles at least one more connected
// element, or moves the animated custom properties of one that reads another of them, which an element does a limited
// number of times in an epoch. Include inner StyleEngine transactions in the same exact bound as layout feedback so
// neither feedback path can spin independently of the epoch.
fn exact_stabilization_round_limit(document: NodeRef, read: &BegunRead) -> u64 {
    let connected_elements = with_engine(read, host_of(document), |engine| engine.connected_element_count());
    u64::from(connected_elements)
        + style_of(&document)
            .animated_custom_property_moves_in_stabilization_epoch
            .get()
        + 1
}

pub(super) fn record_style_stabilization_pass(document: NodeRef, read: &BegunRead) {
    assert!(is_in_style_stabilization_epoch(document));
    let style = style_of(&document);
    note_rendering_trace_event("provisional style pass");
    let pass_count = style.style_stabilization_pass_count.get() + 1;
    style.style_stabilization_pass_count.set(pass_count);
    if pass_count == 2 {
        note_rendering_trace_event("style stabilization feedback epoch");
        record_first_pass_transition_baselines(host_of(document));
    }

    if pass_count == ORDINARY_STABILIZATION_ROUND_LIMIT + 1 {
        note_rendering_trace_event("style stabilization round guard");
    }
    // The exact bound is never reached within the ordinary rounds, so they need not ask the engine for it.
    if pass_count <= ORDINARY_STABILIZATION_ROUND_LIMIT {
        return;
    }
    note_rendering_trace_event("exact stabilization pass");
    assert!(pass_count <= ORDINARY_STABILIZATION_ROUND_LIMIT + exact_stabilization_round_limit(document, read));
}

pub(super) fn is_at_style_stabilization_bound(document: NodeRef, read: &BegunRead) -> bool {
    // NB: A style update runs at most this many passes.
    const PASSES_OF_A_STYLE_UPDATE: u64 = 9;
    style_of(&document).style_stabilization_pass_count.get() + PASSES_OF_A_STYLE_UPDATE
        >= ORDINARY_STABILIZATION_ROUND_LIMIT + exact_stabilization_round_limit(document, read)
}

/// How many times the animated custom properties of the element moved in this style stabilization epoch, counting this
/// one.
pub(super) fn note_animated_custom_properties_moved_in_stabilization_epoch(document: NodeRef, style_node: u32) -> u64 {
    let style = style_of(&document);
    let moves = &style.animated_custom_property_moves_in_stabilization_epoch;
    moves.set(moves.get() + 1);
    let mut changes = style
        .animated_custom_property_changes_in_stabilization_epoch
        .borrow_mut();
    let changes = changes.entry(style_node).or_default();
    *changes += 1;
    *changes
}

/// Whether the dependents of a size container whose box moved are computed again, as they are for its first few moves in
/// a style stabilization epoch.
pub(crate) fn note_size_container_moved_in_stabilization_epoch(element: NodeRef, style_node: StyleNodeID) -> bool {
    // Inline-size containment keeps a container's content out of its intrinsic inline size, but the content can still
    // move its inline size through its block size: a grid item with a preferred aspect ratio stretched in its row has
    // its column sized from the row again, and the row grows to fit the content. Content sized in container-relative
    // units then grows with the container, and the container with it, without ever settling. Such a container's
    // dependents keep the style they computed against its box from the moves before.
    const MOVES_OF_A_SIZE_CONTAINER_IN_AN_EPOCH: u64 = 8;

    let document = element.document();
    if !is_in_style_stabilization_epoch(document) {
        return true;
    }
    let mut moves = style_of(&document)
        .size_container_moves_in_stabilization_epoch
        .borrow_mut();
    let moves_of_container = moves.entry(style_node).or_default();
    *moves_of_container += 1;
    let moves_of_container = *moves_of_container;
    if moves_of_container <= MOVES_OF_A_SIZE_CONTAINER_IN_AN_EPOCH {
        return true;
    }

    // NB: Nested containers settle from the outermost one inward, and each one that settles can move all of those inside
    //     of it. So a container gets one more move for each container around it that moved.
    let containers_around_that_moved = std::iter::successors(flat_tree_parent_element(element), |&ancestor| {
        flat_tree_parent_element(ancestor)
    })
    .filter(|ancestor| {
        ancestor
            .style_node_id()
            .is_some_and(|style_node| moves.contains_key(&style_node))
    })
    .count() as u64;
    let move_limit = MOVES_OF_A_SIZE_CONTAINER_IN_AN_EPOCH + containers_around_that_moved;
    if moves_of_container == move_limit + 1 {
        note_rendering_trace_event("size container move guard");
    }
    moves_of_container <= move_limit
}
