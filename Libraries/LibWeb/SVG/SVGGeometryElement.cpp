/*
 * Copyright (c) 2020, Matthew Olsson <mattco@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/CSS/RustDeclarationBlock.h>
#include <LibWeb/CSS/StyleComputer.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Layout/LayoutRustBridge.h>
#include <LibWeb/SVG/SVGGeometryElement.h>

namespace Web::SVG {

// The style of an element outside the document, where no rule reaches it: the style engine cascades its own
// presentation attributes and inline style over the initial values, or none where the engine computes none.
static CSS::InstalledStyle declared_only_style(Layout::BegunRead const& read, CSS::StyleComputer& style_computer, DOM::Document const& document, SVGGeometryElement& element)
{
    auto hints = CSS::StyleComputer::collect_presentational_hint_properties({ element });
    Vector<CSS::Parser::ValueParserFFI::FfiDeclaredProperty> declarations;
    declarations.ensure_capacity(hints.size());
    for (auto const& hint : hints) {
        declarations.unchecked_append({
            .property_id = to_underlying(hint.property_id),
            .important = false,
            .value = hint.value.data(),
            .name = {},
        });
    }
    return CSS::InstalledStyle::adopt(CSS::StyleEngineFFI::style_engine_declared_only_record(
        style_computer.style_engine().host(),
        &read, document.style_node_id().value(),
        CSS::StyleEngineFFI::style_engine_element_box_type_adjustment_facts(&element),
        CSS::StyleEngineFFI::FfiElementDeclarationKind::SvgPresentationAttribute,
        declarations.data(),
        declarations.size(),
        element.inline_style_declarations()));
}

}

namespace Web::Layout::RustFFI {

void web_svg_geometry_element_measure(DOM::Node* node, void* context, void (*measure)(void*, FfiSvgGeometryElementShape const*))
{
    auto& element = as<SVG::SVGGeometryElement>(*node);
    auto& document = element.document();

    // NB: Update layout so that the viewport size is resolved correctly
    ForcedReadScope read { document };
    document.update_layout(DOM::UpdateLayoutReason::SVGPathLength);

    auto viewport_size = element.viewport_size_for_percentage_resolution(read);

    auto measure_with_style = [&](CSS::ComputedValues const& computed_values) {
        // NB: The groups are laid out as a style record's are, so the shape reads them as the element's style.
        Array<void const*, to_underlying(CSS::StyleGroupIndex::Count)> payloads;
        for (size_t index = 0; index < payloads.size(); ++index)
            payloads[index] = computed_values.style_group_payload(static_cast<CSS::StyleGroupIndex>(index));
        CSS::StyleRecordGroupsOverPayloads groups { payloads, computed_values.inherited_set_values(), computed_values.reset_bits() };
        FfiSvgGeometryElementShape shape {
            .element = element,
            .style = &groups,
            .viewport_size = { viewport_size.width(), viewport_size.height() },
        };
        measure(context, &shape);
    };

    // NB: Update style for the element so that the correct computed values are used to generate the path - this is done
    //     separately from the layout update above since it may have been skipped if the element was display: none.
    document.update_style_for_element(element);

    if (auto computed_values = element.computed_style()) {
        measure_with_style(*computed_values);
        return;
    }

    // NB: An element with no style is either in a subtree that is not rendered, which the style engine answers
    //     without installing anything, or outside the document, where no rule reaches it. The engine of the window's
    //     document computes the latter, as an element's own document may never have been styled, like the one
    //     holding a template's contents, whose elements have no style even where they are connected.
    auto const computes_in_own_document = element.style_node_id() != CSS::StyleNodeID {} && !document.created_for_appropriate_template_contents();
    auto& style_document = computes_in_own_document ? document : HTML::relevant_window(element).associated_document();
    // NB: The engine of the window's document owns that document from its first style update, which may not have run.
    if (!computes_in_own_document)
        style_document.update_style();
    auto& style_computer = style_document.style_computer();
    // The style comes from the engine of the document that computes it, as that document's read.
    ForcedReadScope style_read { style_document };
    auto style = computes_in_own_document
        ? CSS::InstalledStyle { style_computer.style_engine().answer_record_demand(style_read, element.style_node_id(), CSS::StyleEngine::RecordDemand::ElementRead).record.host_record }
        : SVG::declared_only_style(style_read, style_computer, style_document, element);
    if (!style)
        return;
    auto view = style_computer.computed_style_record_view(style);
    measure_with_style(*view);
}

void web_svg_geometry_element_set_needs_layout_update(DOM::Node* node)
{
    node->set_needs_layout_update(DOM::SetNeedsLayoutReason::StyleChange);
}

}
