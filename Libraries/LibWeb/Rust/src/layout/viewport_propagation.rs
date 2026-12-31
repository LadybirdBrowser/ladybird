/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Propagation of the root element's and its body's style to the viewport: the principal
//! writing mode, the viewport's overflow and its overscroll behavior. The inputs are the
//! elements' own published style records rather than their boxes, since the previous pass
//! rewrote the boxes' values and a `display: none` body has style but no box. The boxes' final
//! styles are derived before the layout pass borrows their payloads.

use crate::css::computed_value_views::ComputedValuesView;
use crate::css::css_enums::{overflow, overscroll_behavior};
use crate::css::style::RetainedState;
use crate::css::style::bridge::{element_adjustment_fact, element_construction_fact};
use crate::css::style::tree::StyleNodeID;
use crate::layout::LayoutNodeArena;
use crate::layout::node_data::NodeSlotId;
use crate::painting::record::change_ticks::RowPaintChange;

/// What the propagation reads of the document element and its first HTML body child element.
#[derive(Clone, Copy)]
pub(crate) struct ViewportPropagationFacts {
    /// Invalid when there is no document element or it has no box.
    pub root_layout_node: NodeSlotId,
    pub root_is_html_html_element: bool,
    pub root_overflow_x: u8,
    pub root_overflow_y: u8,
    pub root_overscroll_behavior_x: u8,
    pub root_overscroll_behavior_y: u8,
    pub root_writing_mode: u8,
    pub root_direction: u8,
    /// Any of size, inline-size, layout, style or paint containment.
    pub root_has_containment: bool,
    /// The root element has an HTML body child element with computed style.
    pub has_styled_body: bool,
    /// Invalid when the body has no box.
    pub body_layout_node: NodeSlotId,
    pub body_display_is_none: bool,
    pub body_overflow_x: u8,
    pub body_overflow_y: u8,
    pub body_writing_mode: u8,
    pub body_direction: u8,
    pub body_has_containment: bool,
}

/// The published style record the style engine holds for an element.
fn published_style(engine: &RetainedState, node: StyleNodeID) -> Option<ComputedValuesView<'_>> {
    engine.element_published_style(node)
}

fn has_any_containment(style: ComputedValuesView<'_>) -> bool {
    let values = style.box_values();
    // https://drafts.csswg.org/css-conditional-5/#valdef-container-type-size
    // Applies style containment and size containment to the principal box, and establishes an independent formatting
    // context.
    // https://drafts.csswg.org/css-conditional-5/#valdef-container-type-inline-size
    // Applies style containment and inline-size containment to the principal box, and establishes an independent
    // formatting context.
    let has_style_containment = values.style_containment || values.is_size_container || values.is_inline_size_container;
    // https://drafts.csswg.org/css-contain-2/#containment-types
    // Size, layout and paint containment have no effect on a non-atomic inline-level box, but style containment does.
    let display = style.display();
    if display.is_inline_outside() && display.is_flow_inside() {
        return has_style_containment;
    }
    has_style_containment
        || values.size_containment
        || values.inline_size_containment
        || values.layout_containment
        || values.paint_containment
}

/// The document element, which is the first DOM child of the style node the viewport box was
/// built for.
fn document_element(arena: &LayoutNodeArena) -> Option<StyleNodeID> {
    arena.first_dom_child(arena.document_style_node()?)
}

/// The first child of the document element that is an HTML body element.
fn first_html_body_child(engine: &RetainedState, root_element: StyleNodeID) -> Option<StyleNodeID> {
    engine
        .dom_children(root_element)
        .find(|&child| engine.element_adjustment_facts(child) & element_adjustment_fact::IS_HTML_BODY_ELEMENT != 0)
}

pub(crate) fn element_is_viewport_propagation_source(arena: &LayoutNodeArena, element: StyleNodeID) -> bool {
    let Some(root_element) = document_element(arena) else {
        return false;
    };
    root_element == element
        || arena.with_style_store(|engine| {
            engine.element_adjustment_facts(element) & element_adjustment_fact::IS_HTML_BODY_ELEMENT != 0
                && engine.element_construction_facts(root_element) & element_construction_fact::IS_HTML_HTML_ELEMENT
                    != 0
                && first_html_body_child(engine, root_element) == Some(element)
        })
}

/// The inputs of the propagation: the document element and its first HTML body child element, as
/// their own published style records have them.
pub(crate) fn viewport_propagation_facts(arena: &LayoutNodeArena) -> ViewportPropagationFacts {
    let mut facts = ViewportPropagationFacts {
        root_layout_node: NodeSlotId::INVALID,
        root_is_html_html_element: false,
        root_overflow_x: 0,
        root_overflow_y: 0,
        root_overscroll_behavior_x: overscroll_behavior::AUTO,
        root_overscroll_behavior_y: overscroll_behavior::AUTO,
        root_writing_mode: 0,
        root_direction: 0,
        root_has_containment: false,
        has_styled_body: false,
        body_layout_node: NodeSlotId::INVALID,
        body_display_is_none: false,
        body_overflow_x: 0,
        body_overflow_y: 0,
        body_writing_mode: 0,
        body_direction: 0,
        body_has_containment: false,
    };
    let Some(root_element) = document_element(arena) else {
        return facts;
    };
    let root_row = arena.bound_row(root_element);
    if root_row.is_invalid() {
        return facts;
    }
    arena.with_style_store(|engine| {
        let root_style = published_style(engine, root_element)
            .expect("the document element's box was built from its published style");
        facts.root_layout_node = root_row;
        facts.root_is_html_html_element =
            engine.element_construction_facts(root_element) & element_construction_fact::IS_HTML_HTML_ELEMENT != 0;
        facts.root_overflow_x = root_style.overflow_x();
        facts.root_overflow_y = root_style.overflow_y();
        facts.root_overscroll_behavior_x = root_style.misc_interaction().overscroll_behavior_x;
        facts.root_overscroll_behavior_y = root_style.misc_interaction().overscroll_behavior_y;
        facts.root_writing_mode = root_style.writing_mode();
        facts.root_direction = root_style.direction();
        facts.root_has_containment = has_any_containment(root_style);

        let Some(body_element) = first_html_body_child(engine, root_element) else {
            return;
        };
        let Some(body_style) = published_style(engine, body_element) else {
            return;
        };
        facts.has_styled_body = true;
        facts.body_layout_node = arena.bound_row(body_element);
        facts.body_display_is_none = body_style.display().is_none();
        facts.body_overflow_x = body_style.overflow_x();
        facts.body_overflow_y = body_style.overflow_y();
        facts.body_writing_mode = body_style.writing_mode();
        facts.body_direction = body_style.direction();
        facts.body_has_containment = has_any_containment(body_style);
    });
    facts
}

// https://drafts.csswg.org/css-backgrounds-3/#body-background
/// The boxes the canvas background is painted from: the document element's and the document's
/// body's, whose background the canvas takes over when the root's is transparent and has no image.
pub(crate) fn root_background_source(arena: &LayoutNodeArena) -> crate::painting::host::RootBackgroundSource {
    let mut source = crate::painting::host::RootBackgroundSource::default();
    let Some(root_element) = document_element(arena) else {
        return source;
    };
    source.root_layout_node = arena.bound_row(root_element);
    arena.with_style_store(|engine| {
        // The document's body is the first child of its <html> document element that is a <body>
        // or a <frameset>.
        if engine.element_construction_facts(root_element) & element_construction_fact::IS_HTML_HTML_ELEMENT == 0 {
            return;
        }
        let Some((body, is_body)) = engine.dom_children(root_element).find_map(|child| {
            let facts = engine.element_adjustment_facts(child);
            let is_body = facts & element_adjustment_fact::IS_HTML_BODY_ELEMENT != 0;
            (is_body || facts & element_adjustment_fact::IS_HTML_FRAMESET_ELEMENT != 0).then_some((child, is_body))
        }) else {
            return;
        };
        source.body_layout_node = arena.bound_row(body);

        // https://drafts.csswg.org/css-contain-2/#contain-property
        // Additionally, when any containments are active on either the HTML <html> or <body> elements, propagation of
        // properties from the <body> element to the initial containing block, the viewport, or the canvas background,
        // is disabled.
        if source.root_layout_node.is_invalid() {
            return;
        }
        let Some(root_style) = published_style(engine, root_element) else {
            return;
        };
        if libgfx_rust::Color(root_style.background_color()).alpha() != 0
            || has_any_containment(root_style)
            || crate::painting::style_queries::background_layers_have_image(root_style)
        {
            return;
        }
        // Containment concerns the first <body> even if a <frameset> preceded it.
        let (body, row) = if is_body {
            (body, source.body_layout_node)
        } else {
            let Some(body) = first_html_body_child(engine, root_element) else {
                return;
            };
            (body, arena.bound_row(body))
        };
        source.use_body_background_properties =
            !row.is_invalid() && published_style(engine, body).is_some_and(|style| !has_any_containment(style));
    });
    source
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PropagatedViewportStyles {
    pub(crate) writing_mode: u8,
    pub(crate) direction: u8,
    pub(crate) viewport_overflow: (u8, u8),
    pub(crate) viewport_overscroll_behavior: (u8, u8),
    pub(crate) root_overflow: (u8, u8),
    /// Present when the body has a box that takes part in overflow propagation.
    pub(crate) body_overflow: Option<(u8, u8)>,
}

// https://drafts.csswg.org/css-overflow-3/#overflow-propagation
// If 'visible' is applied to the viewport, it must be interpreted as 'auto'. If 'clip' is applied
// to the viewport, it must be interpreted as 'hidden'.
fn overflow_as_applied_to_viewport(value: u8) -> u8 {
    match value {
        overflow::VISIBLE => overflow::AUTO,
        overflow::CLIP => overflow::HIDDEN,
        other => other,
    }
}

/// `None` when the document element has no box; the viewport then only gets `overflow: auto`.
pub(crate) fn decide_viewport_propagation(facts: &ViewportPropagationFacts) -> Option<PropagatedViewportStyles> {
    if facts.root_layout_node.is_invalid() {
        return None;
    }
    let body_is_styled = facts.has_styled_body;
    let body_is_rendered = body_is_styled && !facts.body_display_is_none;

    // https://drafts.csswg.org/css-writing-modes-4/#principal-flow
    // The principal writing mode of the document is determined by the used writing-mode,
    // direction, and text-orientation values of the root element. As a special case for handling
    // HTML documents, if the root element has a body child element whose display value is not
    // none, the used value of the writing-mode and direction properties on the root element are
    // taken from the computed writing-mode and direction of the first such child element instead
    // of from the root element's own values.
    // NOTE: Using containment disables this special handling of the HTML body element.
    let mut writing_mode = facts.root_writing_mode;
    let mut direction = facts.root_direction;
    let propagation_is_disabled_by_containment =
        facts.root_has_containment || (body_is_styled && facts.body_has_containment);
    if facts.root_is_html_html_element && !propagation_is_disabled_by_containment && body_is_rendered {
        writing_mode = facts.body_writing_mode;
        direction = facts.body_direction;
    }

    // https://drafts.csswg.org/css-contain-2/#contain-property
    // Additionally, when any containments are active on either the HTML <html> or <body>
    // elements, propagation of properties from the <body> element to the initial containing
    // block, the viewport, or the canvas background, is disabled. Notably, this affects:
    // - 'overflow' and its longhands (see CSS Overflow 3 § 3.3 Overflow Viewport Propagation)
    let body_can_propagate_overflow = body_is_rendered && !facts.body_layout_node.is_invalid();
    let body_propagation_is_disabled_by_containment = (facts.root_is_html_html_element && facts.root_has_containment)
        || (body_is_styled && facts.body_has_containment);

    // https://drafts.csswg.org/css-overflow-3/#overflow-propagation
    // UAs must apply the overflow-* values set on the root element to the viewport when the
    // root element's display value is not none. However, when the root element is an [HTML]
    // html element (including XML syntax for HTML) whose overflow value is visible (in both
    // axes), and that element has as a child a body element whose display value is also not
    // none, user agents must instead apply the overflow-* values of the first such child element
    // to the viewport.
    let root_overflow = (facts.root_overflow_x, facts.root_overflow_y);
    let body_overflow = (facts.body_overflow_x, facts.body_overflow_y);
    let body_is_overflow_origin = facts.root_is_html_html_element
        && !body_propagation_is_disabled_by_containment
        && root_overflow == (overflow::VISIBLE, overflow::VISIBLE)
        && body_can_propagate_overflow;
    let origin_overflow = if body_is_overflow_origin {
        body_overflow
    } else {
        root_overflow
    };

    // The element from which the value is propagated must then have a used overflow value of
    // visible.
    // FIXME: Apply this to the used values, not the computed ones.
    let visible = (overflow::VISIBLE, overflow::VISIBLE);
    Some(PropagatedViewportStyles {
        writing_mode,
        direction,
        viewport_overflow: (
            overflow_as_applied_to_viewport(origin_overflow.0),
            overflow_as_applied_to_viewport(origin_overflow.1),
        ),
        // https://drafts.csswg.org/css-overscroll-1/#scroll-chaining-and-boundary-default-actions
        // The viewport participates in scroll chaining as the document's scrollingElement, both
        // regarding placement in the scroll chain as well as adhering to the chaining rules
        // applied to it.
        // NOTE: The rules are those of the root element. Unlike overflow, the body never supplies them.
        viewport_overscroll_behavior: (facts.root_overscroll_behavior_x, facts.root_overscroll_behavior_y),
        root_overflow: if body_is_overflow_origin {
            root_overflow
        } else {
            visible
        },
        body_overflow: body_can_propagate_overflow.then_some(if body_is_overflow_origin {
            visible
        } else {
            body_overflow
        }),
    })
}

/// Applies the propagation in the order the boxes were always rewritten in: the root's writing
/// mode and direction, the viewport's, then the viewport's overflow and overscroll behavior, and
/// the root's and the body's overflow.
/// Every box receives its final values exactly once, so a steady-state pass leaves every style
/// record untouched instead of oscillating values within the pass.
///
/// `viewport` and the boxes named by the facts must be live, and the call must precede the
/// layout pass's style borrows.
pub(crate) fn propagate_root_styles_to_viewport(
    host_calls: crate::layout::tree_mutation::HostCalls<'_>,
    arena: &mut LayoutNodeArena,
    viewport: NodeSlotId,
    facts: &ViewportPropagationFacts,
) {
    assert!(!viewport.is_invalid());
    let apply_overflow = |arena: &mut LayoutNodeArena, node: NodeSlotId, (x, y): (u8, u8)| {
        let (x, y) = if node == viewport && arena.suppresses_viewport_scrolling {
            (overflow::HIDDEN, overflow::HIDDEN)
        } else {
            (x, y)
        };
        arena.update_layout_style(host_calls, node, |style, _| style.set_overflow(x, y));
    };
    let apply_writing_mode_and_direction =
        |arena: &mut LayoutNodeArena, node: NodeSlotId, writing_mode: u8, direction: u8| {
            arena.update_layout_style(host_calls, node, |style, _| {
                style.set_writing_mode_and_direction(writing_mode, direction);
            });
        };
    let apply_viewport_overscroll_behavior = |arena: &mut LayoutNodeArena, (x, y): (u8, u8)| {
        let mut changed = false;
        arena.update_layout_style(host_calls, viewport, |style, _| {
            style.set_overscroll_behavior(x, y);
            changed = !style.is_unchanged();
        });
        // The viewport's scroll node records what the viewport does at its boundary, and a new style for the
        // viewport box does not get it recorded again by itself.
        if changed {
            arena.note_paint_change(viewport, RowPaintChange::SCROLL_METADATA);
        }
    };

    let Some(styles) = decide_viewport_propagation(facts) else {
        apply_overflow(arena, viewport, (overflow::AUTO, overflow::AUTO));
        apply_viewport_overscroll_behavior(arena, (overscroll_behavior::AUTO, overscroll_behavior::AUTO));
        return;
    };
    let root = facts.root_layout_node;
    apply_writing_mode_and_direction(arena, root, styles.writing_mode, styles.direction);
    // https://drafts.csswg.org/css-writing-modes-4/#icb
    // The principal writing mode is propagated to the initial containing block and to the
    // viewport, thereby affecting the layout of the root element and the scrolling direction of
    // the viewport.
    apply_writing_mode_and_direction(arena, viewport, styles.writing_mode, styles.direction);
    apply_overflow(arena, viewport, styles.viewport_overflow);
    apply_viewport_overscroll_behavior(arena, styles.viewport_overscroll_behavior);
    apply_overflow(arena, root, styles.root_overflow);
    if let Some(body_overflow) = styles.body_overflow {
        apply_overflow(arena, facts.body_layout_node, body_overflow);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::css_enums::{direction, writing_mode};

    fn html_document_facts() -> ViewportPropagationFacts {
        ViewportPropagationFacts {
            root_layout_node: NodeSlotId::new(1, 1),
            root_is_html_html_element: true,
            root_overflow_x: overflow::VISIBLE,
            root_overflow_y: overflow::VISIBLE,
            root_overscroll_behavior_x: overscroll_behavior::AUTO,
            root_overscroll_behavior_y: overscroll_behavior::AUTO,
            root_writing_mode: writing_mode::HORIZONTAL_TB,
            root_direction: direction::LTR,
            root_has_containment: false,
            has_styled_body: true,
            body_layout_node: NodeSlotId::new(2, 1),
            body_display_is_none: false,
            body_overflow_x: overflow::SCROLL,
            body_overflow_y: overflow::HIDDEN,
            body_writing_mode: writing_mode::VERTICAL_RL,
            body_direction: direction::RTL,
            body_has_containment: false,
        }
    }

    const VISIBLE: (u8, u8) = (overflow::VISIBLE, overflow::VISIBLE);

    #[test]
    fn a_visible_html_root_hands_propagation_to_its_body() {
        let styles = decide_viewport_propagation(&html_document_facts()).unwrap();
        assert_eq!(styles.writing_mode, writing_mode::VERTICAL_RL);
        assert_eq!(styles.direction, direction::RTL);
        assert_eq!(styles.viewport_overflow, (overflow::SCROLL, overflow::HIDDEN));
        assert_eq!(styles.root_overflow, VISIBLE);
        assert_eq!(styles.body_overflow, Some(VISIBLE));
    }

    #[test]
    fn a_root_with_its_own_overflow_stays_the_origin_and_maps_the_viewport_keywords() {
        let mut facts = html_document_facts();
        facts.root_overflow_x = overflow::CLIP;
        let styles = decide_viewport_propagation(&facts).unwrap();
        assert_eq!(styles.viewport_overflow, (overflow::HIDDEN, overflow::AUTO));
        assert_eq!(styles.root_overflow, VISIBLE);
        assert_eq!(styles.body_overflow, Some((overflow::SCROLL, overflow::HIDDEN)));
        assert_eq!(styles.writing_mode, writing_mode::VERTICAL_RL);
    }

    #[test]
    fn a_body_without_a_box_still_supplies_the_writing_mode_but_no_overflow() {
        let mut facts = html_document_facts();
        facts.body_layout_node = NodeSlotId::INVALID;
        let styles = decide_viewport_propagation(&facts).unwrap();
        assert_eq!(styles.writing_mode, writing_mode::VERTICAL_RL);
        assert_eq!(styles.viewport_overflow, (overflow::AUTO, overflow::AUTO));
        assert_eq!(styles.root_overflow, VISIBLE);
        assert_eq!(styles.body_overflow, None);
    }

    #[test]
    fn a_display_none_body_takes_no_part_in_either_propagation() {
        let mut facts = html_document_facts();
        facts.body_layout_node = NodeSlotId::INVALID;
        facts.body_display_is_none = true;
        let styles = decide_viewport_propagation(&facts).unwrap();
        assert_eq!(styles.writing_mode, writing_mode::HORIZONTAL_TB);
        assert_eq!(styles.direction, direction::LTR);
        assert_eq!(styles.viewport_overflow, (overflow::AUTO, overflow::AUTO));
        assert_eq!(styles.body_overflow, None);
    }

    #[test]
    fn containment_on_either_element_disables_both_body_special_cases() {
        for containment_is_on_root in [true, false] {
            let mut facts = html_document_facts();
            facts.root_has_containment = containment_is_on_root;
            facts.body_has_containment = !containment_is_on_root;
            let styles = decide_viewport_propagation(&facts).unwrap();
            assert_eq!(styles.writing_mode, writing_mode::HORIZONTAL_TB);
            assert_eq!(styles.viewport_overflow, (overflow::AUTO, overflow::AUTO));
            assert_eq!(styles.root_overflow, VISIBLE);
            assert_eq!(styles.body_overflow, Some((overflow::SCROLL, overflow::HIDDEN)));
        }
    }

    #[test]
    fn a_root_that_is_not_an_html_element_ignores_its_body_child() {
        let mut facts = html_document_facts();
        facts.root_is_html_html_element = false;
        let styles = decide_viewport_propagation(&facts).unwrap();
        assert_eq!(styles.writing_mode, writing_mode::HORIZONTAL_TB);
        assert_eq!(styles.viewport_overflow, (overflow::AUTO, overflow::AUTO));
        assert_eq!(styles.root_overflow, VISIBLE);
        assert_eq!(styles.body_overflow, Some((overflow::SCROLL, overflow::HIDDEN)));
    }

    #[test]
    fn the_viewport_takes_the_overscroll_behavior_of_the_root_whichever_element_supplies_its_overflow() {
        let mut facts = html_document_facts();
        facts.root_overscroll_behavior_x = overscroll_behavior::CONTAIN;
        facts.root_overscroll_behavior_y = overscroll_behavior::NONE;
        let the_roots = (overscroll_behavior::CONTAIN, overscroll_behavior::NONE);

        let styles_with_overflow_from_the_body = decide_viewport_propagation(&facts).unwrap();
        assert_eq!(styles_with_overflow_from_the_body.body_overflow, Some(VISIBLE));
        assert_eq!(
            styles_with_overflow_from_the_body.viewport_overscroll_behavior,
            the_roots
        );

        facts.root_overflow_y = overflow::SCROLL;
        let styles_with_overflow_from_the_root = decide_viewport_propagation(&facts).unwrap();
        assert_eq!(
            styles_with_overflow_from_the_root.body_overflow,
            Some((overflow::SCROLL, overflow::HIDDEN))
        );
        assert_eq!(
            styles_with_overflow_from_the_root.viewport_overscroll_behavior,
            the_roots
        );
    }

    #[test]
    fn a_missing_root_box_leaves_only_the_viewport_default() {
        let mut facts = html_document_facts();
        facts.root_layout_node = NodeSlotId::INVALID;
        assert_eq!(decide_viewport_propagation(&facts), None);
    }
}
