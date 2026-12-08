/*
 * Copyright (c) 2024, Aliaksandr Kalenik <kalenik.aliaksandr@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Function.h>
#include <LibGC/Ptr.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::DOM {

class Document;
class ShadowRoot;

// NB: The adopted style sheets of a document or a shadow root are an observable array, which the Rust bindings
//     implement in Bindings/Rust/src/dom/adopted_style_sheets.rs. C++ keeps it as the foreign cell it is.
struct AdoptedStyleSheetsAccess {
    static GC::Ref<GC::ForeignCell> adopted_style_sheets(Document&);
    static GC::Ref<GC::ForeignCell> adopted_style_sheets(ShadowRoot&);
};

WEB_API GC::Ref<GC::ForeignCell> create_adopted_style_sheets_list(Node& document_or_shadow_root);
WEB_API void for_each_adopted_style_sheet(GC::ForeignCell&, Function<void(CSS::StyleSheetState&)> const&);
WEB_API void clear_adopted_style_sheets(GC::ForeignCell&);

}
