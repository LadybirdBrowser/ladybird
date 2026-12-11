/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/Layout/LayoutRustFFI.h>

namespace Web::CSS {

class InstalledStyle;

}

namespace Web::Layout {

// Registers the document-side answers every layout pass needs on the arena, once per document.
WEB_API void register_layout_host(NodeArena&, DOM::Document&);

// Publishes what an SVG element's attributes parse to, under its style node. The publication leaves with the
// identity. An element's attributes are layout input that no pass can change, so the document publishes them as
// they are written rather than answering for them while a pass runs.
void publish_svg_attribute_facts(DOM::Element&);
// Publishes the resources an element's style names, and answers whether they differ from those `old_style` names, where
// the element held a style before.
bool publish_svg_style_references(DOM::Element&, CSS::InstalledStyle const& old_style);
void publish_pseudo_element_clip_path_references(DOM::Element&);

bool element_publishes_svg_style_references(DOM::Element const&);
bool clip_path_is_url(CSS::InstalledStyle const&);
bool css_box_references_clip_path(DOM::Element const&, Utf16FlyString const& id);

// Publishes what the element has scrolled to, under its identity. The element's box is replaced whenever its subtree is
// rebuilt, so the offset is held against the identity that outlives it, and every row built for the element reads it
// there.
void publish_element_scroll_offset(DOM::Element const&);

}

// Defined in Bindings/Rust/src/css/image_resources.rs.
extern "C" u64 web_rust_css_image_resources_create_client_set(void* resources, void* owner, void (*handler)(void* owner, u32 entry, void* image_data, u8 const* url, size_t url_length, u8 flags), u64 previous, u64 const* ids, size_t count, size_t paint_timing_count, void** image_data);
extern "C" void web_rust_css_image_resources_drop_client_set(void* resources, u64 id);

extern "C" WEB_API void ladybird_layout_node_shell_destroy(void*);
extern "C" WEB_API void ladybird_layout_image_observers_destroy(void*);
