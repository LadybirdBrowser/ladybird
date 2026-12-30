/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Layout::RustFFI {

struct DocumentHost;

}

namespace Web::Animations::RustFFI {

struct KeyframeSet;

}

namespace Web::CSS {

class StyleEngine;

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

}
