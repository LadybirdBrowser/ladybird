/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/NeverDestroyed.h>
#include <LibGC/Heap.h>
#include <LibGC/Root.h>
#include <LibURL/ExtensionScheme.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebExtensions/ExtensionAPI.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::WebExtensions {

extern String const& extension_api_surface_script_source;

// The API of one document: the handler that the surface script gave, and the IDs of the requests that it sent.
class ExtensionContext final : public GC::Cell {
    GC_CELL(ExtensionContext, GC::Cell);
    GC_DECLARE_ALLOCATOR(ExtensionContext);

public:
    explicit ExtensionContext(DOM::Document& document)
        : m_document(document)
    {
    }

    DOM::Document& document() const { return m_document; }
    GC::Ptr<WebIDL::CallbackType> handler() const { return m_handler; }
    void set_handler(GC::Ref<WebIDL::CallbackType> handler) { m_handler = handler; }

    u64 send_request(String namespace_name, String function_name, String arguments_json)
    {
        auto request_id = m_next_request_id++;
        m_document->page().client().page_did_send_extension_api_request(m_document->id(), request_id, move(namespace_name), move(function_name), move(arguments_json));
        return request_id;
    }

private:
    virtual void visit_edges(Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_document);
        visitor.visit(m_handler);
    }

    GC::Ref<DOM::Document> m_document;
    GC::Ptr<WebIDL::CallbackType> m_handler;
    u64 m_next_request_id { 1 };
};

GC_DEFINE_ALLOCATOR(ExtensionContext);

struct HostedExtension {
    String uuid;
    String bootstrap_json;
};

static Optional<HostedExtension>& hosted_extension()
{
    static NeverDestroyed<Optional<HostedExtension>> extension;
    return *extension;
}

// NB: The contexts live until their document goes away, or until a document that takes over its Window replaces it.
static HashMap<HTML::CrossProcessId, GC::Root<ExtensionContext>>& contexts()
{
    static NeverDestroyed<HashMap<HTML::CrossProcessId, GC::Root<ExtensionContext>>> contexts;
    return *contexts;
}

extern "C" {
// Defined in Bindings/Rust/src/web_extensions/extension_api.rs.
void web_extensions_run_surface_script(HTML::ClassicScript&, ExtensionContext&, FlatPtr bootstrap_json);
void web_extensions_call_handler(WebIDL::CallbackType&, FlatPtr kind, double id, FlatPtr text, FlatPtr json);

// Called by Bindings/Rust/src/web_extensions/extension_api.rs.
double web_extensions_send_request(ExtensionContext&, FlatPtr namespace_name, FlatPtr function_name, FlatPtr arguments_json);
void web_extensions_set_handler(ExtensionContext&, WebIDL::CallbackType&);
}

double web_extensions_send_request(ExtensionContext& context, FlatPtr namespace_name, FlatPtr function_name, FlatPtr arguments_json)
{
    auto string = [](FlatPtr raw) { return Utf16String::adopt_raw(raw).to_utf8(); };
    return static_cast<double>(context.send_request(string(namespace_name), string(function_name), string(arguments_json)));
}

void web_extensions_set_handler(ExtensionContext& context, WebIDL::CallbackType& handler)
{
    context.set_handler(handler);
}

void set_hosted_extension(String uuid, String bootstrap_json)
{
    hosted_extension() = HostedExtension { move(uuid), move(bootstrap_json) };
}

void document_was_created(DOM::Document& document)
{
    auto const& extension = hosted_extension();
    if (!extension.has_value())
        return;
    // Only the documents of the extension's own origin are its pages. A web page that one of them embeds is not.
    auto const& origin = document.origin();
    if (origin.is_opaque() || origin.scheme() != URL::extension_scheme() || origin.host().serialize() != extension->uuid)
        return;
    auto window = document.window();
    if (!window || &window->associated_document() != &document)
        return;

    // NB: A document that takes over the Window of the initial about:blank document replaces that document's context,
    //     as the surface script replaces its API objects.
    contexts().remove_all_matching([&](auto const&, auto const& context) { return context->document().window() == window; });

    auto context = document.heap().allocate<ExtensionContext>(document);
    contexts().set(document.id(), GC::make_root(context));

    auto& settings = document.relevant_settings_object();
    HTML::TemporaryExecutionContext execution_context { settings };
    auto script = HTML::ClassicScript::create("ladybird-extension-api.js", Utf16String::from_utf8(extension_api_surface_script_source), settings, settings.api_base_url());
    web_extensions_run_surface_script(script, context, Utf16String::from_utf8(extension->bootstrap_json).into_raw());
}

void document_is_going_away(DOM::Document& document)
{
    if (contexts().is_empty())
        return;
    contexts().remove_all_matching([&](auto const&, auto const& context) { return &context->document() == &document; });
}

void deliver_response(HTML::CrossProcessId document_id, u64 request_id, Optional<String> error, Optional<String> result_json)
{
    auto context = contexts().get(document_id);
    if (!context.has_value())
        return;
    auto handler = (*context)->handler();
    if (!handler)
        return;
    auto raw = [](Optional<String> const& string) -> FlatPtr { return string.has_value() ? Utf16String::from_utf8(*string).into_raw() : 0; };
    web_extensions_call_handler(*handler, "response"_utf16.into_raw(), static_cast<double>(request_id), raw(error), raw(result_json));
}

}
