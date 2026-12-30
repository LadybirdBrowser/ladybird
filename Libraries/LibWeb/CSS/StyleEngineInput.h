/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibWeb/CSS/PseudoClass.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Layout::RustFFI {

struct DocumentHost;

}

namespace Web::Animations::RustFFI {

struct KeyframeSet;

}

namespace Web::CSS {

class RustRule;
class StyleEngine;

// Settle a style-change boundary deferred by a geometry read before mutating a rule's declaration
// block. Constructed sheets can have copies in multiple document engines.

// Translates DOM and CSSOM mutations into StyleEngine's typed semantic inputs.
//
// These are recording calls, not evaluation: each one appends to the batch that crosses into the
// engine at the next style flush. They are deliberately cheap and total -- an element with no style
// node identity records nothing at all, which is what keeps disconnected and never-styled content
// free.
//
// Called once the document's tree starts being tracked, before anything in it connects. Allocates
// the document's style node identity, which is the parent every top-level child names.
WEB_API void record_document_tree_tracked(DOM::Document&);

// The host of the style engine an element's facts are recorded into, once the element has taken its style node
// identity, or null.
Layout::RustFFI::DocumentHost const* style_engine_host_for_identified(DOM::Element&);
// Called where what an element gives the natural size of its replaced content moves.
WEB_API void record_element_replaced_content_input(DOM::Element&);

// Called before each style flush. The user-agent and user origins have no sheet list to announce
// themselves from, so the engine is told about them from here.
WEB_API void record_non_author_stylesheets(DOM::Document&);
WEB_API bool non_author_stylesheets_are_recorded(DOM::Document const&);

// Called once a document knows its mode, ahead of its first style flush: records its user-agent and user sheets, and
// has the render owner take their rules in beside the caller.
WEB_API void prepare_non_author_stylesheets(DOM::Document&);

WEB_API void record_element_attribute_changed(DOM::Element&, Utf16FlyString const& name, Optional<Utf16FlyString> const& namespace_uri, Optional<Utf16String> const& old_value, Optional<Utf16String> const& new_value);

// Called when the inline style of the element has changed. What that changes is which declaration wins on this element,
// never which elements match, so it reaches the element and nothing else.
WEB_API void record_element_inline_style_changed(DOM::Element&, bool had_declarations, bool has_declarations);

}
