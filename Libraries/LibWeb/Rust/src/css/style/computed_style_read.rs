/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The computed style of an element, or of one of its pseudo-elements, as the CSSOM and the CSS Typed OM read it.
//! https://drafts.csswg.org/cssom/#resolved-values

use super::bridge::{
    FfiDemandedPseudoElement, FfiPseudoElementRecordDemand, FfiStyleRecordView, host_record_identity,
    retain_host_record, style_engine_record_custom_property_environment,
    style_engine_view_display_is_none_ignoring_animations,
};
use super::computed::{IN_DISPLAY_NONE_SUBTREE, ViewLonghands};
use super::engine_calls::{
    style_engine_answer_pseudo_element_record_demand, style_engine_element_custom_property_data,
    style_engine_pseudo_element_custom_property_data,
};
use super::pipeline::{Record, are_displayed};
use super::publication::pseudo_kind;
use super::reaction_application::FfiStyleUpdateMode;
use crate::animations::timeline_source::row_of;
use crate::css::computed_color;
use crate::css::computed_value_types::ComputedStyleValueHandle;
use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{keyword, positioning};
use crate::css::css_pixels::{MAX_INTEGER_VALUE, MIN_INTEGER_VALUE};
use crate::css::custom_properties::{CustomPropertyRegistry, CustomPropertyStore, retain_custom_property_registry};
use crate::css::property_metadata::{
    FIRST_LONGHAND_PROPERTY_ID, LAST_LONGHAND_PROPERTY_ID, longhand_is_logical_alias, longhands_for_shorthand,
    property_id, property_is_shorthand, property_name,
};
use crate::css::resolved_value::{
    BoxlessStyle, custom_property_resolved_value, resolved_value_of_box, resolved_value_of_style,
};
use crate::css::selector::PseudoElementType;
use crate::css::serialize::{shorthand_value, shorthand_value_of_longhands};
use crate::css::style_compute::map_logical_alias_to_physical;
use crate::css::style_value::{RetainedStyleValueData, StyleValueData};
use crate::css::style_value_arc::StyleValueArc;
use crate::dom::bindings::{self, OnMainThread};
use crate::dom::cssom_view::{forced_read, host_of};
use crate::dom::element::as_element;
use crate::dom::entry_node::EntryNode;
use crate::dom::hooks::{self, GeometryRead};
use crate::dom::node::NodeCell;
use crate::dom::node_class::NodeClassId;
use crate::dom::node_ref::NodeRef;
use crate::dom::pseudo_element::{installed_style_record, referenced_element};
use crate::dom::strings::BorrowedString;
use crate::fast_hash::FastSet;
use crate::layout::node_data::{GENERATED_FOR_LAST_SYNTHETIC, NodeSlotId};
use crate::stage::MainThread;
use ak::{Utf16FlyString, Utf16String};
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Arc;

/// The pseudo-element that names none, for the host.
const NO_PSEUDO_ELEMENT: u8 = u8::MAX;

unsafe extern "C" {
    /// Brings the style of `element`, or of its pseudo-element `pseudo_element`, up to date for a read of it.
    /// Answers whether it has a style then.
    fn web_css_update_style_for_element(element: &NodeCell, pseudo_element: u8, mode: FfiStyleUpdateMode) -> bool;
    /// Has each of the `count` elements hold the style the engine answers for its synthetic pseudo-element
    /// `pseudo_element`, in order.
    fn web_css_install_pseudo_element_styles_for_cssom(
        elements: *const *const NodeCell,
        count: usize,
        pseudo_element: u8,
    );
    fn web_css_layout_is_up_to_date(document: &NodeCell) -> bool;
    fn web_css_prepare_to_take_frame_in(element: &NodeCell);
    fn web_css_prepare_to_disconnect(node: &NodeCell);
    fn web_css_update_view_transition_pseudo_element_styles(document: &NodeCell);
    /// Whether the style of the element or pseudo-element, or one it inherits from, depends on the size of a query
    /// container that layout or a style update has yet to settle.
    fn web_css_container_query_style_awaits_layout(element: &NodeCell, pseudo_element: u8) -> bool;
    fn web_css_custom_property_registry(document: &NodeCell) -> *const c_void;
    /// Moves whenever the style of anything in `document` may have.
    fn web_css_style_change_generation(document: &NodeCell) -> u64;
}

/// Lets the event loop take the layout in flight of the document of `node` in, where it has to before something else
/// does.
pub(crate) fn prepare_to_take_frame_in(node: NodeRef) {
    // SAFETY: The node is live.
    unsafe { web_css_prepare_to_take_frame_in(node.cell()) };
}

/// Lets the event loop observe the intersections of the layout in flight of the document of `node` before `node` leaves the
/// tree, or its children do.
pub(crate) fn prepare_to_disconnect(node: NodeRef) {
    // SAFETY: The node is live.
    unsafe { web_css_prepare_to_disconnect(node.cell()) };
}

/// The computed value of the longhand `property` in the style of `record`, a logical one as the physical one it maps to,
/// with its animations applied.
pub(crate) fn computed_style_value(record: &Record, property: u16) -> Option<StyleValueArc> {
    let style = record.computed_values();
    let property = if longhand_is_logical_alias(property) {
        map_logical_alias_to_physical(property, style.writing_mode(), style.direction())
    } else {
        property
    };
    if !(FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID).contains(&property) {
        return None;
    }

    let surround = style.surround();
    let anchor_inset = match property {
        property_id::TOP => handle_value(&surround.top_anchor_inset),
        property_id::RIGHT => handle_value(&surround.right_anchor_inset),
        property_id::BOTTOM => handle_value(&surround.bottom_anchor_inset),
        property_id::LEFT => handle_value(&surround.left_anchor_inset),
        _ => None,
    };
    if anchor_inset.is_some() {
        return anchor_inset;
    }

    let (base, overlay) = match record.sample_of_animations() {
        Some(sample) => (&*sample.base, Some(&*sample.animated_overlay)),
        None => (record, None),
    };
    let longhands = ViewLonghands::of_record(base);
    longhands
        .overlay_value(overlay, property)
        .or_else(|| longhands.handle(property))
        .map(|value| value.clone().into_arc())
}

fn handle_value(handle: &ComputedStyleValueHandle) -> Option<StyleValueArc> {
    // SAFETY: A handle that is not null points at the counted value its group keeps.
    handle.data().map(|value| unsafe {
        StyleValueArc::increment_strong_count(value);
        StyleValueArc::from_raw(value)
    })
}

fn is_keyword(value: &StyleValueData, expected: u16) -> bool {
    matches!(value, StyleValueData::Keyword { keyword } if *keyword == expected)
}

/// The computed style value `value` of an element with the effective zoom `zoom`, with its lengths unscaled.
/// https://drafts.csswg.org/css-viewport/#zoom-om
fn unscaled_by_zoom(property: u16, value: StyleValueArc, zoom: f32) -> RetainedStyleValueData {
    if zoom != 1.0 && property != property_id::ZOOM {
        let unscaled = crate::css::absolutize::rust_style_value_unscaled_by_zoom(&value, f64::from(zoom));
        if !unscaled.is_null() {
            // SAFETY: The call hands over one strong reference.
            return RetainedStyleValueData::from_arc(unsafe { StyleValueArc::from_raw(unscaled) });
        }
    }
    RetainedStyleValueData::from_arc(value)
}

/// Whether the record is one of an element that display: none, but for what its animations make of it, keeps out of the
/// box tree.
fn display_is_none_ignoring_animations(record: &Record) -> bool {
    // SAFETY: The record outlives the view.
    unsafe { style_engine_view_display_is_none_ignoring_animations(&FfiStyleRecordView::of_record(record)) }
}

fn is_in_display_none_subtree(record: &Record) -> bool {
    FfiStyleRecordView::of_record(record).dependency_flags & IN_DISPLAY_NONE_SUBTREE != 0
}

/// Whether the node, or a node its style descends from, is display: none both beneath its animations and with them. One
/// that a transition of display still displays hides nothing.
pub(crate) fn has_inclusive_ancestor_hidden_by_display_none(main_thread: &MainThread<'_>, node: NodeRef) -> bool {
    // NB: A slottable is below the slot it is assigned to, which is not among its ancestors in the DOM.
    let mut ancestor = Some(node);
    while let Some(node) = ancestor {
        let Some(element) = node.read(main_thread).as_element() else {
            ancestor = node.parent_or_shadow_host();
            continue;
        };
        if element
            .installed_style()
            .is_some_and(|record| display_is_none_ignoring_animations(record) && !are_displayed(&record.payloads))
        {
            return true;
        }
        // NB: A child of a shadow host that no slot takes is not in the flat tree, so it generates no box, as if it
        //     were below a display:none element.
        if node.parent().is_some_and(|parent| parent.shadow_root().is_some()) && node.assigned_slot().is_none() {
            return true;
        }
        ancestor = element
            .element_to_inherit_style_from()
            .map(|parent| parent.node().into());
    }
    false
}

/// Updates the style of `element`, and answers whether it has one, which it does not beneath a display: none element.
pub(crate) fn update_style_stopping_at_display_none(_: &mut MainThread<'_>, element: NodeRef) -> bool {
    // SAFETY: The element is live.
    unsafe {
        web_css_update_style_for_element(element.cell(), NO_PSEUDO_ELEMENT, FfiStyleUpdateMode::StopAtDisplayNone)
    }
}

/// Whether the style of `element`, or one it inherits from, depends on a query container size that is not settled yet.
pub(crate) fn container_query_style_awaits_layout(_: &MainThread<'_>, element: NodeRef) -> bool {
    // SAFETY: The element is live.
    unsafe { web_css_container_query_style_awaits_layout(element.cell(), NO_PSEUDO_ELEMENT) }
}

/// See [`has_inclusive_ancestor_hidden_by_display_none`].
#[unsafe(no_mangle)]
pub extern "C" fn rust_css_has_inclusive_ancestor_hidden_by_display_none(node: EntryNode<'_>) -> bool {
    let (main_thread, node) = node.enter();
    has_inclusive_ancestor_hidden_by_display_none(&main_thread, node)
}

/// What a read knows of the box of the element it brings the style up to date of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BoxOfRead {
    NotLookedUp,
    Absent,
    Present,
}

impl From<Option<NodeSlotId>> for BoxOfRead {
    fn from(row: Option<NodeSlotId>) -> Self {
        if row.is_some() { Self::Present } else { Self::Absent }
    }
}

/// An element, or one of its pseudo-elements.
#[derive(Clone, Copy)]
struct AbstractElement {
    element: NodeRef,
    pseudo_element: Option<u8>,
}

impl AbstractElement {
    fn pseudo_element_for_host(self) -> u8 {
        self.pseudo_element.unwrap_or(NO_PSEUDO_ELEMENT)
    }

    /// Whether the pseudo-element is one no element of a shadow tree stands for.
    fn is_synthetic_pseudo_element(self) -> bool {
        self.pseudo_element
            .is_some_and(|pseudo_element| pseudo_element < GENERATED_FOR_LAST_SYNTHETIC)
    }

    fn is_before_or_after(self) -> bool {
        matches!(self.pseudo_element, Some(pseudo_kind::BEFORE | pseudo_kind::AFTER))
    }

    fn element_to_inherit_style_from(self, main_thread: &MainThread<'_>) -> Option<Self> {
        if self.pseudo_element.is_some() {
            return Some(Self {
                pseudo_element: None,
                ..self
            });
        }
        let element = as_element(main_thread, self.element).element_to_inherit_style_from()?;
        Some(Self {
            element: element.node().into(),
            pseudo_element: None,
        })
    }

    fn installed_style<'a>(self, main_thread: &'a MainThread<'_>) -> Option<&'a Record> {
        match self.pseudo_element {
            None => as_element(main_thread, self.element).installed_style(),
            // SAFETY: The element is live, and holds the record while nothing installs another, which takes the main
            //         thread mutably.
            Some(pseudo_element) => unsafe { installed_style_record(self.element, pseudo_element) },
        }
    }

    // https://drafts.csswg.org/cssom/#dom-window-getcomputedstyle
    fn exposes_computed_style(self) -> bool {
        // NB: This is a partial enforcement of step 5:
        // If [...] elt is connected, part of the flat tree, and its shadow-including root has a browsing context which
        // either doesn't have a browsing context container, or whose browsing context container is being rendered.
        // FIXME: Check if the element is part of the flat tree.
        // FIXME: Check that the browsing context either doesn't have a browsing context container, or that its
        //        browsing context container is being rendered.
        self.element.is_connected() && self.element.document().document_core().has_browsing_context()
    }

    // NB: Only the style record's presence and its display:none-subtree bit matter here. For a pseudo-element, which may
    //     have no durable style record, this looks at the originating element's style.
    // NB: An element moved below a display:none element holds the record it had where it stood, and its box until layout
    //     next runs.
    fn needs_display_none_style_update(self, main_thread: &MainThread<'_>, box_of_read: BoxOfRead) -> bool {
        let Some(style) = as_element(main_thread, self.element).installed_style() else {
            return true;
        };
        if box_of_read != BoxOfRead::Present && is_in_display_none_subtree(style) {
            return true;
        }
        // SAFETY: The document is live.
        let layout_is_up_to_date = || unsafe { web_css_layout_is_up_to_date(self.element.document().cell()) };
        (box_of_read == BoxOfRead::Absent || !layout_is_up_to_date())
            && has_inclusive_ancestor_hidden_by_display_none(main_thread, self.element)
    }

    fn update_style(self, _: &mut MainThread<'_>, mode: FfiStyleUpdateMode) {
        // SAFETY: The element is live.
        unsafe { web_css_update_style_for_element(self.element.cell(), self.pseudo_element_for_host(), mode) };
    }

    fn update_style_for_read(self, main_thread: &mut MainThread<'_>, box_of_read: BoxOfRead) {
        if self.needs_display_none_style_update(main_thread, box_of_read) {
            self.update_style(main_thread, FfiStyleUpdateMode::Normal);
            return;
        }
        self.update_style(main_thread, FfiStyleUpdateMode::OnlyIfNeeded);
        if self.needs_display_none_style_update(main_thread, box_of_read) {
            self.update_style(main_thread, FfiStyleUpdateMode::Normal);
        }
    }

    fn row(self, main_thread: &MainThread<'_>) -> Option<NodeSlotId> {
        row_of(
            main_thread,
            host_of(main_thread, self.element)?,
            self.element,
            self.pseudo_element,
        )
    }

    fn ensure_pseudo_element_style_for_cssom(self, main_thread: &mut MainThread<'_>) {
        let Some(pseudo_element) = self.pseudo_element.filter(|_| self.is_synthetic_pseudo_element()) else {
            return;
        };
        // A style update keeps current the records of the pseudo-elements an element generates boxes for: its ::before,
        // ::after and ::first-letter, and a list item's ::marker. A read settles any other kind again.
        let is_kept_current = match pseudo_element {
            pseudo_kind::BEFORE | pseudo_kind::AFTER | pseudo_kind::FIRST_LETTER => true,
            pseudo_kind::MARKER => as_element(main_thread, self.element)
                .installed_style()
                .is_some_and(|style| style.computed_values().display().is_list_item()),
            _ => false,
        };
        if is_kept_current && self.installed_style(main_thread).is_some() {
            return;
        }

        // A highlight pseudo-element inherits from its parent element's, which is only kept current near an active
        // highlight, so the chain is computed outermost first.
        let mut elements = vec![self.element];
        if pseudo_kind::is_highlight(pseudo_element) {
            let mut element = as_element(main_thread, self.element);
            while let Some(ancestor) = element.element_to_inherit_style_from() {
                elements.push(ancestor.node().into());
                element = ancestor;
            }
            elements.reverse();
        }
        let elements: Vec<*const NodeCell> = elements
            .iter()
            .map(|element| std::ptr::from_ref(element.cell()))
            .collect();
        // SAFETY: The elements are live, as those the style of a live element inherits from are.
        unsafe {
            web_css_install_pseudo_element_styles_for_cssom(elements.as_ptr(), elements.len(), pseudo_element);
        }
    }

    // NB: An element without a layout node may still generate a box whose layout is not up to date yet, so this only
    //     looks at whether the element's style places it outside the box tree.
    fn generates_no_box(self, main_thread: &MainThread<'_>, style: ComputedValuesView<'_>) -> bool {
        let display = style.display();
        if display.is_none() || display.is_contents() {
            return true;
        }
        // NB: content: none keeps ::before, ::after and ::marker out of the box tree, as normal (which computes to none
        //     for them) does for ::before and ::after.
        if self.is_before_or_after() && style.content_keyword_is_normal() {
            return true;
        }
        if (self.is_before_or_after() || self.pseudo_element == Some(pseudo_kind::MARKER))
            && style.content_keyword_is_none()
        {
            return true;
        }
        self.installed_style(main_thread)
            .is_some_and(is_in_display_none_subtree)
    }

    fn is_flex_or_grid_item(self, main_thread: &MainThread<'_>, style: ComputedValuesView<'_>) -> bool {
        if matches!(style.position(), positioning::ABSOLUTE | positioning::FIXED) {
            return false;
        }
        let mut ancestor = self.element_to_inherit_style_from(main_thread);
        while let Some(parent) = ancestor {
            let Some(parent_style) = parent.installed_style(main_thread) else {
                return false;
            };
            let display = parent_style.computed_values().display();
            if !display.is_contents() {
                return display.is_flex_inside() || display.is_grid_inside();
            }
            ancestor = parent.element_to_inherit_style_from(main_thread);
        }
        false
    }

    // https://svgwg.org/svg2-draft/geometry.html#Sizing
    // The CSS width and height properties are used for sizing some SVG elements. Specifically, they are used to size
    // ‘rect’, ‘svg’, ‘image’ and ‘foreignObject’.
    fn svg_sizing_properties_apply(self, main_thread: &MainThread<'_>) -> bool {
        if !self.element.class_id().is_a(NodeClassId::SVGElement) {
            return true;
        }
        matches!(
            as_element(main_thread, self.element).local_name().raw_identity(),
            ak::fly_string_raw!("rect")
                | ak::fly_string_raw!("svg")
                | ak::fly_string_raw!("image")
                | ak::fly_string_raw!("foreignObject")
        )
    }

    /// Whether reading the resolved value of `property` requires up-to-date layout given the settled computed style.
    fn property_needs_layout_for_resolved_value(self, main_thread: &MainThread<'_>, property: u16) -> bool {
        let Some(record) = self.installed_style(main_thread) else {
            return false;
        };
        let style = record.computed_values();
        if self.generates_no_box(main_thread, style) {
            return false;
        }
        let is_absolutely_positioned = matches!(style.position(), positioning::ABSOLUTE | positioning::FIXED);
        let is_absolute_length = || {
            computed_style_value(record, property).is_some_and(|value| style_value_is_absolute_length_in_range(&value))
        };

        match property {
            property_id::WIDTH | property_id::HEIGHT | property_id::INLINE_SIZE | property_id::BLOCK_SIZE => {
                self.svg_sizing_properties_apply(main_thread)
            }

            property_id::TOP
            | property_id::RIGHT
            | property_id::BOTTOM
            | property_id::LEFT
            | property_id::INSET_BLOCK_START
            | property_id::INSET_BLOCK_END
            | property_id::INSET_INLINE_START
            | property_id::INSET_INLINE_END => {
                if style.position() == positioning::STATIC {
                    return false;
                }
                if is_absolutely_positioned
                    && !computed_style_value(record, property_id::POSITION_TRY_FALLBACKS)
                        .is_some_and(|fallbacks| is_keyword(&fallbacks, keyword::NONE))
                {
                    return true;
                }
                !is_absolute_length()
            }

            property_id::MARGIN_TOP
            | property_id::MARGIN_RIGHT
            | property_id::MARGIN_BOTTOM
            | property_id::MARGIN_LEFT
            | property_id::MARGIN_BLOCK_START
            | property_id::MARGIN_BLOCK_END
            | property_id::MARGIN_INLINE_START
            | property_id::MARGIN_INLINE_END => {
                if !style.display().is_block_outside() || is_absolutely_positioned {
                    return true;
                }
                if let Some(parent) = self.element_to_inherit_style_from(main_thread)
                    && parent.installed_style(main_thread).is_none_or(|parent| {
                        let display = parent.computed_values().display();
                        display.is_flex_inside() || display.is_grid_inside()
                    })
                {
                    return true;
                }
                !is_absolute_length()
            }

            property_id::PADDING_TOP
            | property_id::PADDING_RIGHT
            | property_id::PADDING_BOTTOM
            | property_id::PADDING_LEFT
            | property_id::PADDING_BLOCK_START
            | property_id::PADDING_BLOCK_END
            | property_id::PADDING_INLINE_START
            | property_id::PADDING_INLINE_END => {
                let display = style.display();
                display.is_internal() || display.is_table_inside() || !is_absolute_length()
            }

            property_id::TRANSFORM => !style.transform().transformations.pointer.is_null(),

            property_id::TRANSFORM_ORIGIN | property_id::PERSPECTIVE_ORIGIN => true,

            property_id::GRID_TEMPLATE_COLUMNS | property_id::GRID_TEMPLATE_ROWS => style.display().is_grid_inside(),

            property_id::MAX_BLOCK_SIZE
            | property_id::MAX_HEIGHT
            | property_id::MAX_INLINE_SIZE
            | property_id::MAX_WIDTH
            | property_id::MIN_BLOCK_SIZE
            | property_id::MIN_HEIGHT
            | property_id::MIN_INLINE_SIZE
            | property_id::MIN_WIDTH => computed_style_value(record, property)
                .is_some_and(|value| crate::css::calc::style_value_contains_anchor_function(&value)),

            _ => false,
        }
    }

    /// The custom properties the element or pseudo-element holds.
    fn custom_property_data(self, main_thread: &MainThread<'_>) -> Option<Arc<CustomPropertyStore>> {
        if let Some(pseudo_element) = self.pseudo_element
            && !self.is_synthetic_pseudo_element()
        {
            return Self {
                element: referenced_element(self.element, pseudo_element)?,
                pseudo_element: None,
            }
            .custom_property_data(main_thread);
        }
        let style_node = self.element.style_node_id()?.raw();
        let host = host_of(main_thread, self.element)?;
        let mut store = match self.pseudo_element {
            None => style_engine_element_custom_property_data(host, style_node),
            Some(pseudo_element) => style_engine_pseudo_element_custom_property_data(host, style_node, pseudo_element),
        }
        .cast::<CustomPropertyStore>();
        if store.is_null() {
            // NB: The identity of an environment is the address of its store, which the record holds a reference to.
            let environment = style_engine_record_custom_property_environment(self.installed_style(main_thread)?);
            store = std::ptr::with_exposed_provenance(usize::try_from(environment).expect("an address fits in usize"));
        }
        // SAFETY: The engine, or the record, holds a reference to the store, which lives in an Arc.
        (!store.is_null()).then(|| unsafe {
            Arc::increment_strong_count(store);
            Arc::from_raw(store)
        })
    }

    fn custom_property(self, main_thread: &MainThread<'_>, name: &Utf16FlyString) -> Option<RetainedStyleValueData> {
        let store = self.custom_property_data(main_thread)?;
        Some(store.get(name.raw_identity())?.value.clone())
    }

    /// Brings style, and, when the property needs it, layout, up to date for a read of the property, and returns the row
    /// of the box to read used values from, if there is one. None if the element cannot expose computed style at all.
    fn prepare_computed_style_and_layout_for_property(
        self,
        main_thread: &mut MainThread<'_>,
        property: u16,
        holds_transient_style: impl Fn(&MainThread<'_>) -> bool,
    ) -> Option<Option<NodeSlotId>> {
        if !self.exposes_computed_style() {
            return None;
        }

        // NB: Looking the row up takes a frame in flight in.
        prepare_to_take_frame_in(self.element);
        let mut row = self.row(main_thread);

        // Ensure styles are up to date first so we can decide whether this property's computed value actually depends on
        // layout. Updates of layout and of the style of the document skip display:none subtrees, so the leaf and its
        // inheritance ancestors may still be stale at this point.
        self.update_style_for_read(main_thread, row.into());

        if !holds_transient_style(main_thread) {
            self.ensure_pseudo_element_style_for_cssom(main_thread);
        }

        let mut needs_layout = self.property_needs_layout_for_resolved_value(main_thread, property);
        if needs_layout {
            hooks::prepare_geometry_read(main_thread, self.element, GeometryRead::ComputedStyleProperty);
            row = self.row(main_thread);
            let mode = if self.needs_display_none_style_update(main_thread, row.into()) {
                FfiStyleUpdateMode::Normal
            } else {
                FfiStyleUpdateMode::OnlyIfNeeded
            };
            self.update_style(main_thread, mode);
            self.ensure_pseudo_element_style_for_cssom(main_thread);
        }

        // Container queries and container-relative units need layout to resolve. Avoid forcing layout for every
        // getComputedStyle() call; only elements that actually depend on a query container need the post-layout style.
        // SAFETY: The element is live.
        if unsafe { web_css_container_query_style_awaits_layout(self.element.cell(), self.pseudo_element_for_host()) } {
            hooks::prepare_geometry_read(main_thread, self.element, GeometryRead::ComputedStyleProperty);
            row = self.row(main_thread);
            // NB: The style update of the layout skips display:none subtrees, so a style read below one is answered
            //     again against the container sizes the layout settled.
            if row.is_none() && self.needs_display_none_style_update(main_thread, BoxOfRead::Absent) {
                self.update_style(main_thread, FfiStyleUpdateMode::Normal);
            }
            // A synthetic pseudo which is not rendered is not part of the layout-driven pseudo recomputation above.
            // Refresh its CSSOM-only style against the settled container size.
            self.ensure_pseudo_element_style_for_cssom(main_thread);
            // NB: The settled container sizes may change the style, and with it whether the property needs layout. The
            //     layout just ran, so its row is current.
            needs_layout = self.property_needs_layout_for_resolved_value(main_thread, property);
        }

        // When this property does not depend on layout, do not return a potentially stale box: the boxless resolved
        // value reads directly from the element's settled style.
        if !needs_layout {
            return Some(None);
        }
        let style = self.installed_style(main_thread).map(Record::computed_values);
        let generates_no_box = match style {
            Some(style) => self.generates_no_box(main_thread, style),
            None => self.pseudo_element.is_some(),
        };
        Some(row.filter(|_| !generates_no_box))
    }
}

/// Whether the value is an absolute length that layout units can represent.
fn style_value_is_absolute_length_in_range(value: &StyleValueData) -> bool {
    let StyleValueData::Length { value, unit } = value else {
        return false;
    };
    crate::css::style_compute::absolute_length_to_px(*value, *unit).is_some()
        && (f64::from(MIN_INTEGER_VALUE)..=f64::from(MAX_INTEGER_VALUE)).contains(value)
}

fn custom_property_registry(document: NodeRef) -> Arc<CustomPropertyRegistry> {
    // SAFETY: The document is live, and holds its registry.
    unsafe { retain_custom_property_registry(web_css_custom_property_registry(document.cell())) }
        .expect("a document has a registry")
}

fn insert_names_of_held_values(names: &mut FastSet<Utf16FlyString>, store: Option<&Arc<CustomPropertyStore>>) {
    let Some(store) = store else {
        return;
    };
    let holds_value = |name: &&Utf16FlyString| {
        store
            .get(name.raw_identity())
            .is_some_and(|entry| !matches!(entry.value.data(), StyleValueData::GuaranteedInvalid))
    };
    names.extend(store.held_names().filter(holds_value).cloned());
}

fn fly_string(string: &Utf16String) -> Utf16FlyString {
    Utf16FlyString::from_utf16_string(string)
}

fn standard_property_count() -> usize {
    usize::from(LAST_LONGHAND_PROPERTY_ID - FIRST_LONGHAND_PROPERTY_ID) + 1
}

/// The names of the custom properties of a computed style, in order, and what they are the names for.
struct ComputedCustomPropertyNames {
    names: Vec<Utf16String>,
    store: Option<Arc<CustomPropertyStore>>,
    /// NB: A document makes its registry anew as its registrations change.
    registry: Arc<CustomPropertyRegistry>,
}

/// The style the engine derives for one read of a pseudo-element that holds none.
struct TransientPseudoElementStyle {
    record: Option<Arc<Record>>,
    originating_record: u64,
    style_change_generation: u64,
}

/// The declarations of the CSSStyleProperties that getComputedStyle() returns, which each read of one computes.
#[derive(Default)]
pub struct ComputedStyleDeclarations {
    pseudo_element: Option<u8>,
    name_argument: Option<Utf16FlyString>,
    custom_property_names: RefCell<Option<ComputedCustomPropertyNames>>,
    transient_style: RefCell<Option<TransientPseudoElementStyle>>,
}

impl ComputedStyleDeclarations {
    /// The declarations of a pseudo-element, with the argument that names it among those of its kind.
    fn of_pseudo_element(pseudo_element: u8, name_argument: Option<Utf16FlyString>) -> Self {
        Self {
            pseudo_element: Some(pseudo_element),
            name_argument,
            ..Self::default()
        }
    }

    pub fn external_memory_size(&self) -> usize {
        let names = self.custom_property_names.borrow();
        names.as_ref().map_or(0, |names| size_of_val(names.names.as_slice()))
    }

    fn owner(&self, element: NodeRef) -> AbstractElement {
        AbstractElement {
            element,
            pseudo_element: self.pseudo_element,
        }
    }

    fn with_custom_property_names<R>(
        &self,
        main_thread: &mut MainThread<'_>,
        owner: AbstractElement,
        read: impl FnOnce(&[Utf16String]) -> R,
    ) -> R {
        owner.update_style_for_read(main_thread, BoxOfRead::NotLookedUp);
        let store = owner.custom_property_data(main_thread);
        let registry = custom_property_registry(owner.element.document());
        let mut cached = self.custom_property_names.borrow_mut();
        let is_current = cached.as_ref().is_some_and(|cached| {
            Arc::ptr_eq(&cached.registry, &registry)
                && cached.store.as_ref().map(Arc::as_ptr) == store.as_ref().map(Arc::as_ptr)
        });
        if !is_current {
            let mut names = FastSet::default();
            insert_names_of_held_values(&mut names, store.as_ref());
            names.extend(registry.names_with_initial_values().cloned());
            let mut names: Vec<Utf16String> = names.iter().map(Utf16String::from).collect();
            names.sort_by(|first, second| first.to_utf16().cmp(&second.to_utf16()));
            *cached = Some(ComputedCustomPropertyNames { names, store, registry });
        }
        read(&cached.as_ref().expect("the names were just computed").names)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-length
    pub fn length(&self, cx: impl OnMainThread, element: &NodeCell) -> usize {
        // The length attribute must return the number of CSS declarations in the declarations.
        let (mut main_thread, element) = bindings::main_thread_and_node(cx, element);
        let owner = self.owner(element);
        if !owner.exposes_computed_style() {
            return 0;
        }
        standard_property_count() + self.with_custom_property_names(&mut main_thread, owner, <[_]>::len)
    }

    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-item
    pub fn item(&self, cx: impl OnMainThread, element: &NodeCell, index: usize) -> Utf16String {
        // The item(index) method must return the property name of the CSS declaration at position index.
        // If there is no indexth object in the collection, then the method must return the empty string.
        let (mut main_thread, element) = bindings::main_thread_and_node(cx, element);
        let owner = self.owner(element);
        if !owner.exposes_computed_style() {
            return Utf16String::default();
        }
        let Some(custom_property_index) = index.checked_sub(standard_property_count()) else {
            let property = FIRST_LONGHAND_PROPERTY_ID + u16::try_from(index).expect("the index is that of a longhand");
            return Utf16String::from_utf8(property_name(property));
        };
        self.with_custom_property_names(&mut main_thread, owner, |names| {
            names.get(custom_property_index).cloned().unwrap_or_default()
        })
    }

    /// The resolved value of the property, whose name matters where it is a custom one.
    // https://drafts.csswg.org/cssom/#dom-cssstyledeclaration-getpropertyvalue
    pub fn property_value(
        &self,
        cx: impl OnMainThread,
        element: &NodeCell,
        property: u16,
        name: &Utf16String,
    ) -> Option<RetainedStyleValueData> {
        let (mut main_thread, element) = bindings::main_thread_and_node(cx, element);
        self.resolved_value(&mut main_thread, self.owner(element), property, name)
    }

    fn resolved_value(
        &self,
        main_thread: &mut MainThread<'_>,
        owner: AbstractElement,
        property: u16,
        name: &Utf16String,
    ) -> Option<RetainedStyleValueData> {
        // 1. If property is not a custom property, follow these substeps:
        //    1. Let property be property converted to ASCII lowercase.
        //    2. If property is a shorthand property, then follow these substeps:
        if property_is_shorthand(property) {
            // 1. Let list be a new empty array.
            let mut list = Vec::new();

            // 2. For each longhand property longhand that property maps to, in canonical order, follow these substeps:
            for &longhand in longhands_for_shorthand(property) {
                // 1. If longhand is a case-sensitive match for a property name of a CSS declaration in the
                //    declarations, let declaration be that CSS declaration, or null otherwise.
                // 2. If declaration is null, then return the empty string.
                let mut value = self.resolved_value(main_thread, owner, longhand, name)?;

                // INTEROP: The resolved value of text-decoration-color is a used color, but the text-decoration
                //          shorthand leaves out a computed currentcolor, the initial value, like other engines do.
                if property == property_id::TEXT_DECORATION
                    && longhand == property_id::TEXT_DECORATION_COLOR
                    && let Some(computed) = owner
                        .installed_style(main_thread)
                        .and_then(|record| computed_style_value(record, longhand))
                    && is_keyword(&computed, keyword::CURRENTCOLOR)
                {
                    value = RetainedStyleValueData::from_arc(computed);
                }

                // 3. Append the declaration to list.
                list.push(value);
            }

            // 3. If important flags of all declarations in list are same, then return the serialization of list.
            // NB: No declaration of a computed style is important.
            // 4. Return the empty string.
            return shorthand_value_of_longhands(property, list).map(RetainedStyleValueData::from_arc);
        }

        // 2. If property is a case-sensitive match for a property name of a CSS declaration in the declarations, then
        //    return the result of invoking serialize a CSS value of that declaration.
        // 3. Return the empty string.
        self.direct_property(main_thread, owner, property, name)
    }

    fn holds_valid_transient_style(&self, main_thread: &MainThread<'_>, owner: AbstractElement) -> bool {
        let cached = self.transient_style.borrow();
        let Some(cached) = &*cached else {
            return false;
        };
        as_element(main_thread, owner.element)
            .installed_style()
            .is_some_and(|record| host_record_identity(record) == cached.originating_record)
            && style_change_generation(owner.element) == cached.style_change_generation
    }

    // A pseudo-element without a style record still has the transient style that the style engine derives for one read.
    fn transient_pseudo_element_style(
        &self,
        main_thread: &MainThread<'_>,
        owner: AbstractElement,
    ) -> Option<Arc<Record>> {
        if self.holds_valid_transient_style(main_thread, owner) {
            return self.transient_style.borrow().as_ref()?.record.clone();
        }
        // A pseudo-element without a box has no durable style: a synthetic one without matching rules, one no element in
        // the shadow tree backs, or a named view transition one. The style engine derives the one it would have for this
        // read alone; a read it answers with none has no value.
        let pseudo_element = u32::from(owner.pseudo_element?);
        let host = host_of(main_thread, owner.element)?;
        let name_argument = self.name_argument.as_ref().map_or(0, |name| {
            // SAFETY: The string is live.
            unsafe { super::host_atoms::intern(host, name.raw_identity()) }.0
        });
        let record = FfiDemandedPseudoElement::from_raw(pseudo_element).and_then(|_| {
            let answer = style_engine_answer_pseudo_element_record_demand(
                host,
                host.begun_read_of_script_call(forced_read()),
                owner.element.style_node_id()?.raw(),
                FfiPseudoElementRecordDemand::ReadOnly as u32,
                pseudo_element,
                name_argument,
            );
            // SAFETY: The engine holds the record it answers with until the element's styles are next read or settled.
            unsafe { retain_host_record(answer.record.host_record.cast()) }
        });
        if let Some(originating_record) = as_element(main_thread, owner.element)
            .installed_style()
            .map(host_record_identity)
            .filter(|&identity| identity != 0)
        {
            *self.transient_style.borrow_mut() = Some(TransientPseudoElementStyle {
                record: record.clone(),
                originating_record,
                style_change_generation: style_change_generation(owner.element),
            });
        }
        record
    }

    fn direct_property(
        &self,
        main_thread: &mut MainThread<'_>,
        owner: AbstractElement,
        property: u16,
        name: &Utf16String,
    ) -> Option<RetainedStyleValueData> {
        let row = owner.prepare_computed_style_and_layout_for_property(main_thread, property, |main_thread| {
            self.holds_valid_transient_style(main_thread, owner)
        })?;
        let main_thread = &*main_thread;

        // FIXME: Somehow get custom properties if there's no layout node.
        if property == property_id::CUSTOM {
            return self.resolved_custom_property(main_thread, owner, &fly_string(name));
        }

        let transient_style;
        let record = match owner.installed_style(main_thread) {
            Some(record) => {
                self.transient_style.replace(None);
                record
            }
            None => {
                transient_style = self.transient_pseudo_element_style(main_thread, owner)?;
                &transient_style
            }
        };

        if let Some(row) = row {
            let host = host_of(main_thread, owner.element).expect("a box is one of a document with a host");
            let svg_sizing_properties_apply = owner.svg_sizing_properties_apply(main_thread);
            let value = resolved_value_of_box(host, row, record, svg_sizing_properties_apply, property);
            let zoom = crate::css::resolved_value::node_style(host, row).effective_zoom();
            return Some(unscaled_by_zoom(property, value, zoom));
        }
        let style = record.computed_values();
        let boxless = BoxlessStyle {
            generates_no_box: owner.generates_no_box(main_thread, style),
            is_flex_or_grid_item: owner.is_flex_or_grid_item(main_thread, style),
            is_before_or_after: owner.is_before_or_after(),
        };
        let value = resolved_value_of_style(record, boxless, property);
        Some(unscaled_by_zoom(property, value, style.effective_zoom()))
    }

    fn resolved_custom_property(
        &self,
        main_thread: &MainThread<'_>,
        owner: AbstractElement,
        name: &Utf16FlyString,
    ) -> Option<RetainedStyleValueData> {
        let value = owner
            .custom_property(main_thread, name)
            // Pseudo-elements may have no own custom-property data if the matching rule targeted the originating element
            // rather than the pseudo-element itself (for example `::slotted(...)`).
            // In that case, getComputedStyle(..., "::before") still needs to expose inherited custom properties from the
            // originating element.
            .or_else(|| {
                owner.pseudo_element?;
                owner
                    .element_to_inherit_style_from(main_thread)?
                    .custom_property(main_thread, name)
            })
            .or_else(|| custom_property_registry(owner.element.document()).computed_initial_value(name))?;

        // https://drafts.csswg.org/css-color-4/#resolving-color-values
        // The resolved value of a <color> is its used value, so currentcolor names the element's own color.
        let transient_style;
        let record = match owner.installed_style(main_thread) {
            Some(record) => Some(record),
            None => {
                transient_style = self.transient_pseudo_element_style(main_thread, owner);
                transient_style.as_deref()
            }
        };
        let color_input = record.map_or_else(
            || computed_color::for_style_groups(None, None),
            |record| computed_color::for_style(record.computed_values()),
        );
        Some(custom_property_resolved_value(&value, &color_input))
    }
}

fn style_change_generation(element: NodeRef) -> u64 {
    // SAFETY: The document is live.
    unsafe { web_css_style_change_generation(element.document().cell()) }
}

/// The resolved value of the longhand `property` of `element`.
pub(crate) fn resolved_value(
    main_thread: &mut MainThread<'_>,
    element: NodeRef,
    property: u16,
) -> Option<RetainedStyleValueData> {
    let declarations = ComputedStyleDeclarations::default();
    declarations.resolved_value(
        main_thread,
        declarations.owner(element),
        property,
        &Utf16String::default(),
    )
}

/// The declarations of the CSSStyleProperties that getComputedStyle() returns, or none where its owner node is null.
/// https://drafts.csswg.org/cssom/#dom-window-getcomputedstyle
pub fn computed_style_declarations(
    cx: impl OnMainThread,
    elt: &NodeCell,
    pseudo_elt: Option<&Utf16String>,
) -> Option<ComputedStyleDeclarations> {
    let (_main_thread, elt) = bindings::main_thread_and_node(cx, elt);
    // 1. Let doc be elt’s node document.

    // 2. Let obj be elt.
    let mut obj = Some(ComputedStyleDeclarations::default());

    // 3. If pseudoElt is provided, is not the empty string, and starts with a colon, then:
    if let Some(pseudo_elt) = pseudo_elt.map(Utf16String::to_utf16)
        && pseudo_elt.first() == Some(&u16::from(b':'))
    {
        // 1. Parse pseudoElt as a <pseudo-element-selector>, and let type be the result.
        let r#type = crate::css::selector_parser::parse_pseudo_element_selector(pseudo_elt.as_ref().into(), true);

        obj = match &r#type {
            // 2. If type is failure, or is a ::slotted() or ::part() pseudo-element, let obj be null.
            // NB: A ::-webkit- pseudo-element parses so that selectors naming it stay valid, but it is no pseudo-element
            //     we support, so it is a failure here.
            Err(())
            | Ok((_, PseudoElementType::Slotted | PseudoElementType::Part | PseudoElementType::UnknownWebKit)) => None,
            // 3. Otherwise let obj be the given pseudo-element of elt.
            Ok((selector, pseudo_element)) => Some(ComputedStyleDeclarations::of_pseudo_element(
                *pseudo_element as u8,
                selector
                    .view()
                    .target_name_argument_text()
                    .filter(|name| !name.is_empty())
                    .map(Utf16FlyString::from_utf16),
            )),
        };

        // https://drafts.csswg.org/css-view-transitions-1/#update-pseudo-element-styles
        // This algorithm must be executed to update styles in user-agent origin if its effects can be observed by a web
        // API.
        // NB: View transition pseudo-elements only ever originate from the document element and only
        //     ::view-transition-group() and its descendants can be affected by update_pseudo_element_styles().
        if let Ok((_, pseudo_element)) = r#type
            && pseudo_kind::is_named_view_transition(pseudo_element as u8)
            && crate::dom::cssom_view::document_element(elt.document()) == Some(elt)
        {
            // SAFETY: The document is live.
            unsafe { web_css_update_view_transition_pseudo_element_styles(elt.document().cell()) };
        }
    }

    // FIXME: Implement steps 4 and 5 when we can.
    // 4. Let decls be an empty list of CSS declarations.
    // 5. If obj is not null, and elt is connected, part of the flat tree, and its shadow-including root
    //    has a browsing context which either doesn’t have a browsing context container, or whose browsing
    //    context container is being rendered, set decls to a list of all longhand properties that are
    //    supported CSS properties, in lexicographical order, with the value being the resolved value
    //    computed for obj using the style rules associated with doc. Additionally, append to decls all
    //    the custom properties whose computed value for obj is not the guaranteed-invalid value.
    // AD-HOC: Rather than instantiate with a list of decls, they're generated on demand.
    obj
}

/// The computed style map of an element, https://drafts.css-houdini.org/css-typed-om-1/#computed-stylepropertymapreadonly-objects
pub mod computed_style_map {
    use super::*;

    /// What the map holds of a property.
    pub enum ComputedStyleMapValue {
        Shorthand(RetainedStyleValueData),
        /// The iterations of the value of a longhand or a custom property.
        Iterations(Vec<RetainedStyleValueData>),
    }

    /// The element, unless it has no computed style.
    // A computed style map describes an element's computed style, and a disconnected element has none.
    // `getComputedStyle` refuses one outright rather than reporting a style nothing decided, and the map
    // answers the same way: empty, with every property absent.
    fn element_with_computed_style(
        cx: impl OnMainThread,
        element: &NodeCell,
    ) -> Option<(MainThread<'static>, AbstractElement)> {
        let (mut main_thread, element) = bindings::main_thread_and_node(cx, element);
        if !element.is_connected() {
            return None;
        }
        // From https://drafts.css-houdini.org/css-typed-om-1/#dom-element-computedstylemap we need to include:
        // "the name and computed value of every longhand CSS property supported by the User Agent, every
        // registered custom property, and every non-registered custom property which is not set to its initial
        // value on this"
        // Ensure style is computed on the element before we try to read it.
        let element = AbstractElement {
            element,
            pseudo_element: None,
        };
        element.update_style_for_read(&mut main_thread, BoxOfRead::NotLookedUp);
        Some((main_thread, element))
    }

    /// The serialization of the computed value of a property, or of the custom property `name`, of the element. A
    /// shorthand has no computed value of its own.
    /// https://w3c.github.io/webdriver/#dfn-get-element-css-value
    pub fn serialized_computed_value(
        cx: impl OnMainThread,
        element: &NodeCell,
        property: u16,
        name: &Utf16String,
    ) -> Option<Utf16String> {
        let (main_thread, element) = element_with_computed_style(cx, element)?;
        let serialize = |value: &StyleValueData| {
            Utf16String::from_utf16(&crate::css::serialize::serialize_style_value_to_utf16(value))
        };
        if property == property_id::CUSTOM {
            let value = element.custom_property(&main_thread, &fly_string(name))?;
            return Some(serialize(value.data()));
        }
        if property_is_shorthand(property) {
            return None;
        }
        let record = element.installed_style(&main_thread)?;
        computed_style_value(record, property).map(|value| serialize(&value))
    }

    fn value_for_property(record: &Record, property: u16) -> Option<RetainedStyleValueData> {
        // NB: The computed longhands of all cannot be expressed as a value of all.
        // FIXME: Expose overflow-clip-margin shorthands once their four-sided grammar is interoperable.
        if matches!(
            property,
            property_id::ALL
                | property_id::OVERFLOW_CLIP_MARGIN
                | property_id::OVERFLOW_CLIP_MARGIN_BLOCK
                | property_id::OVERFLOW_CLIP_MARGIN_INLINE
        ) {
            return None;
        }
        if property_is_shorthand(property) {
            let longhand_values = longhands_for_shorthand(property)
                .iter()
                .map(|&longhand| value_for_property(record, longhand))
                .collect::<Option<Vec<_>>>()?;
            let shorthand = shorthand_value(property, longhand_values);
            let serialization = crate::css::serialize::serialize_resolved_style_value_to_utf16(&shorthand);
            return (!serialization.is_empty()).then(|| RetainedStyleValueData::from_arc(shorthand));
        }

        let style = record.computed_values();
        if property == property_id::BACKGROUND_COLOR
            && let Some(color) = handle_value(&style.background().background_color_style_value)
        {
            return Some(RetainedStyleValueData::from_arc(color));
        }
        let value = computed_style_value(record, property)?;
        // INTEROP: Computed style maps expose zero letter-spacing as normal, matching the legacy CSSOM
        //          resolved value.
        if property == property_id::LETTER_SPACING
            && matches!(&*value, StyleValueData::Length { value, .. } if *value == 0.0)
        {
            return Some(RetainedStyleValueData::from_owned(StyleValueData::Keyword {
                keyword: keyword::NORMAL,
            }));
        }
        Some(unscaled_by_zoom(property, value, style.effective_zoom()))
    }

    pub fn get(
        cx: impl OnMainThread,
        element: &NodeCell,
        property: u16,
        name: &Utf16String,
    ) -> Option<ComputedStyleMapValue> {
        let (main_thread, element) = element_with_computed_style(cx, element)?;
        if property == property_id::CUSTOM {
            let name = fly_string(name);
            let registry = custom_property_registry(element.element.document());
            let value = element
                .custom_property(&main_thread, &name)
                .or_else(|| registry.specified_initial_value(&name))?;
            // https://drafts.css-houdini.org/css-typed-om-1/#reify-stylevalue
            // If an internal representation is from a list-valued property, this list defines how to reify a single
            // iteration of the property; multiple iterations are reflected by returning multiple values from
            // StylePropertyMap.getAll().
            if registry.value_is_list(&name, value.data())
                && let Some(iterations) = value.value_list_items()
            {
                return Some(ComputedStyleMapValue::Iterations(iterations));
            }
            return Some(ComputedStyleMapValue::Iterations(vec![value]));
        }

        let value = value_for_property(element.installed_style(&main_thread)?, property)?;
        Some(if property_is_shorthand(property) {
            ComputedStyleMapValue::Shorthand(value)
        } else {
            ComputedStyleMapValue::Iterations(value.subdivide_into_iterations(property))
        })
    }

    pub fn has(cx: impl OnMainThread, element: &NodeCell, property: u16, name: &Utf16String) -> bool {
        let Some((main_thread, element)) = element_with_computed_style(cx, element) else {
            return false;
        };
        if property != property_id::CUSTOM {
            return true;
        }
        let name = fly_string(name);
        element.custom_property(&main_thread, &name).is_some()
            || custom_property_registry(element.element.document()).is_registered(&name)
    }

    fn custom_property_names(main_thread: &MainThread<'_>, element: AbstractElement) -> FastSet<Utf16FlyString> {
        let mut names = FastSet::default();
        insert_names_of_held_values(&mut names, element.custom_property_data(main_thread).as_ref());
        names.extend(custom_property_registry(element.element.document()).names().cloned());
        names
    }

    /// The names of the properties the map holds, in no order.
    // https://drafts.css-houdini.org/css-typed-om-1/#dom-stylepropertymapreadonly-declarations-slot
    pub fn property_names(cx: impl OnMainThread, element: &NodeCell) -> Vec<Utf16String> {
        let Some((main_thread, element)) = element_with_computed_style(cx, element) else {
            return Vec::new();
        };
        (FIRST_LONGHAND_PROPERTY_ID..=LAST_LONGHAND_PROPERTY_ID)
            .map(|property| Utf16String::from_utf8(property_name(property)))
            .chain(
                custom_property_names(&main_thread, element)
                    .iter()
                    .map(Utf16String::from),
            )
            .collect()
    }

    // https://drafts.css-houdini.org/css-typed-om-1/#dom-stylepropertymapreadonly-size
    pub fn size(cx: impl OnMainThread, element: &NodeCell) -> usize {
        element_with_computed_style(cx, element).map_or(0, |(main_thread, element)| {
            standard_property_count() + custom_property_names(&main_thread, element).len()
        })
    }
}

/// The steps an inline style runs around a change of its declarations.
pub mod inline_style {
    use super::*;

    unsafe extern "C" {
        fn web_css_prepare_for_inline_style_change(element: &NodeCell);
        /// Records that the declarations of the inline style of `element` changed, where its style attribute can follow
        /// them later, and answers whether it can.
        fn web_css_defer_inline_style_attribute_update(element: &NodeCell) -> bool;
    }

    /// Whether the text of the inline style of the element is parsed in quirks mode.
    pub fn in_quirks_mode(cx: impl OnMainThread, element: &NodeCell) -> bool {
        bindings::node(cx, element).document().document_core().in_quirks_mode()
    }

    pub fn prepare_to_update_style_attribute(cx: impl OnMainThread, element: &NodeCell) {
        let (_main_thread, element) = bindings::main_thread_and_node(cx, element);
        // OPTIMIZATION: A geometry read can leave paint-only selector facts pending. An inline
        //               declaration is not a replayable fact, so consume the boundary while the old
        //               declaration block is still authoritative.
        super::super::sheet_input::flush_deferred_style_change_event(element.document());
        // SAFETY: The element is live.
        unsafe { web_css_prepare_for_inline_style_change(element.cell()) };
    }

    /// Steps 3 to 6 of https://drafts.csswg.org/cssom/#update-style-attribute-for, for an owner node that is not null.
    pub fn update_style_attribute(
        cx: impl OnMainThread,
        owner_node: &NodeCell,
        serialize: impl FnOnce() -> Utf16String,
        updating: &std::cell::Cell<bool>,
    ) {
        let (mut main_thread, owner_node) = bindings::main_thread_and_node(cx, owner_node);
        // OPTIMIZATION: Keep the parsed declaration block authoritative and serialize it only when
        //               something observes the textual attribute value.
        // SAFETY: The element is live.
        if unsafe { web_css_defer_inline_style_attribute_update(owner_node.cell()) } {
            return;
        }

        // 4. Set declaration block’s updating flag.
        updating.set(true);

        // 5. Set an attribute value for owner node using "style" and the result of serializing declaration block.
        crate::dom::attributes::set_an_attribute_value(
            &mut main_thread,
            owner_node,
            const { BorrowedString::constant("style") },
            serialize(),
            None,
            None,
        );

        // 6. Unset declaration block’s updating flag.
        updating.set(false);
    }
}

#[cfg(test)]
mod ffi_test_stubs {
    use super::*;

    #[unsafe(no_mangle)]
    extern "C" fn web_css_update_style_for_element(_: &NodeCell, _: u8, _: FfiStyleUpdateMode) -> bool {
        true
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_install_pseudo_element_styles_for_cssom(_: *const *const NodeCell, _: usize, _: u8) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_prepare_to_take_frame_in(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_layout_is_up_to_date(_: &NodeCell) -> bool {
        true
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_container_query_style_awaits_layout(_: &NodeCell, _: u8) -> bool {
        false
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_custom_property_registry(_: &NodeCell) -> *const c_void {
        std::ptr::null()
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_style_change_generation(_: &NodeCell) -> u64 {
        0
    }
    #[unsafe(no_mangle)]
    extern "C" fn web_css_update_view_transition_pseudo_element_styles(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_prepare_for_inline_style_change(_: &NodeCell) {}
    #[unsafe(no_mangle)]
    extern "C" fn web_css_defer_inline_style_attribute_update(_: &NodeCell) -> bool {
        true
    }
}
