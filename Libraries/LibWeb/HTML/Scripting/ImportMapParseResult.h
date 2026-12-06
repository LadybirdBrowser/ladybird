/*
 * Copyright (c) 2024, Jamie Mansfield <jmansfield@cadixdev.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <LibGC/Cell.h>
#include <LibURL/URL.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Scripting/ImportMap.h>

namespace Web::HTML {

// https://html.spec.whatwg.org/multipage/webappapis.html#import-map-parse-result
class ImportMapParseResult : public GC::Cell {
    GC_CELL(ImportMapParseResult, GC::Cell);
    GC_DECLARE_ALLOCATOR(ImportMapParseResult);

public:
    virtual ~ImportMapParseResult() override;

    static GC::Ref<ImportMapParseResult> parse(EnvironmentSettingsObject&, Utf16String const& input, URL::URL const& base_url);

    [[nodiscard]] Optional<ImportMap> const& import_map() const { return m_import_map; }
    void set_import_map(ImportMap const& value) { m_import_map = value; }

    void register_import_map(Window& global);

protected:
    ImportMapParseResult();

    virtual void visit_edges(Visitor&) override;

private:
    // https://html.spec.whatwg.org/multipage/webappapis.html#impr-import-map
    Optional<ImportMap> m_import_map;

    // https://html.spec.whatwg.org/multipage/webappapis.html#impr-error-to-rethrow
    // NB: The Rust bindings create, keep and report it, in Libraries/LibWeb/Bindings/Rust/src/html/import_map.rs.
    GC::Ptr<GC::Cell> m_error_to_rethrow;
};

}
