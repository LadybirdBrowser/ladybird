/*
 * Copyright (c) 2021-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/OwnPtr.h>
#include <AK/Utf16String.h>
#include <LibGC/Cell.h>
#include <LibURL/URL.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/Scripting/ScriptRegistry.h>

namespace Web::HTML {

struct ScriptFetchOptions;

// https://html.spec.whatwg.org/multipage/webappapis.html#concept-script
class WEB_API Script : public GC::Cell {
    GC_CELL(Script, GC::Cell);
    GC_DECLARE_ALLOCATOR(Script);

public:
    virtual ~Script() override;

    template<typename T>
    bool fast_is() const = delete;

    Optional<URL::URL> const& base_url() const { return m_base_url; }
    ByteString const& filename() const { return m_filename; }
    Utf16String const& display_filename() const { return m_display_filename; }

    EnvironmentSettingsObject& settings_object();

    ScriptFetchOptions const& fetch_options() const;
    void set_fetch_options(ScriptFetchOptions);

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-error-to-rethrow
    [[nodiscard]] bool has_error_to_rethrow() const;
    void reject_promise_with_error_to_rethrow(WebIDL::Promise const&) const;
    [[nodiscard]] Utf16String error_to_rethrow_description() const;

    // NB: The script's record, parse error and error to rethrow, which the Rust bindings create, keep and trace, in
    //     Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs. Only they read or set it.
    GC::Ptr<GC::Cell> javascript_state() const { return m_javascript_state; }
    void set_javascript_state(GC::Cell& javascript_state) { m_javascript_state = javascript_state; }

protected:
    Script(Optional<URL::URL> base_url, ByteString filename, EnvironmentSettingsObject&);
    Script(Optional<URL::URL> base_url, ByteString filename, Utf16String display_filename, EnvironmentSettingsObject&);

    virtual void visit_edges(Visitor&) override;

private:
    virtual bool is_classic_script() const { return false; }
    virtual bool is_module_script() const { return false; }

    Optional<URL::URL> m_base_url;
    ByteString m_filename;
    Utf16String m_display_filename;

    // https://html.spec.whatwg.org/multipage/webappapis.html#settings-object
    // An environment settings object, containing various settings that are shared with other scripts in the same context.
    GC::Ref<EnvironmentSettingsObject> m_settings;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-script-fetch-options
    // NB: This is null while the script has the default script fetch options.
    OwnPtr<ScriptFetchOptions> m_fetch_options;

    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-record
    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-parse-error
    // https://html.spec.whatwg.org/multipage/webappapis.html#concept-script-error-to-rethrow
    GC::Ptr<GC::Cell> m_javascript_state;
};

}
