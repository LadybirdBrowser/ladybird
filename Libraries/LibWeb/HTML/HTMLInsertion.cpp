/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/Bindings/Sanitizer.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/HTMLInsertion.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/SanitizerConfiguration.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/TrustedTypes/TrustedHTMLParserOptions.h>
#include <LibWeb/TrustedTypes/TrustedTypePolicy.h>
#include <LibWeb/XML/XMLParser.h>

namespace Web::HTML {

extern "C" {
// Called by Bindings/Rust/src/html/html_insertion.rs.
DOM::DocumentFragment* web_html_insertion_parse_html_fragment(DOM::Node* target, size_t markup, bool allow_declarative_shadow_roots, ParserScriptingMode, void const* configuration);
}

// NB: ParserScriptingMode in Bindings/Rust/src/html/html_insertion.rs has the values of these modes.
static_assert(to_underlying(ParserScriptingMode::Inert) == 2);
static_assert(to_underlying(ParserScriptingMode::Fragment) == 3);

static GC::Ref<DOM::Node> target_node(HTMLInsertionTarget const& target)
{
    return target.visit([](auto node) -> GC::Ref<DOM::Node> { return node; });
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#fragment-parsing-algorithm-steps
WebIDL::ExceptionOr<GC::Ref<DOM::DocumentFragment>> fragment_parsing_algorithm_steps(HTMLInsertionTarget target, Utf16View markup, SanitizerOptions const& options, FragmentParserMode mode)
{
    // 1. If mode is Legacy and target's node document is an XML document, then return the result of invoking the XML
    //    fragment parsing algorithm given target and markup.
    // NOTE: Sanitization is not supported for XML documents.
    if (mode == FragmentParserMode::Legacy && target_node(target)->document().is_xml_document())
        return XMLParser::parse_fragment(target, markup);

    // 2. Let safe be true if mode is Safe; otherwise false.
    auto safety = mode == FragmentParserMode::Safe ? SanitizerSafety::Safe : SanitizerSafety::Unsafe;

    // 3. Let sanitizerConfig be the result of getting a sanitizer config from options given options and safe.
    auto sanitizer_config = TRY(get_a_sanitizer_config_from_options(options, safety));

    // 4. Let scriptingMode be Inert.
    auto scripting_mode = ParserScriptingMode::Inert;

    // 5. Let runScripts be options's runScripts if options is a TrustedHTMLParserOptions; otherwise
    //    options["runScripts"] with default false.
    bool run_scripts = options.visit(
        [](GC::Ref<TrustedTypes::TrustedHTMLParserOptions> trusted_options) { return trusted_options->run_scripts(); },
        [](auto const*) { return false; });

    // 6. If runScripts is true:
    if (run_scripts) {
        // 1. Assert: mode is not Safe.
        VERIFY(mode != FragmentParserMode::Safe);

        // 2. Set scriptingMode to Fragment.
        scripting_mode = ParserScriptingMode::Fragment;
    }

    // 7. Let allowDeclarativeShadowRoots be false if mode is Legacy; otherwise true.
    auto allow_declarative_shadow_roots = mode == FragmentParserMode::Legacy ? HTMLParser::AllowDeclarativeShadowRoots::No : HTMLParser::AllowDeclarativeShadowRoots::Yes;

    // 8. Return the result of the HTML fragment parsing algorithm given target, markup, allowDeclarativeShadowRoots,
    //    scriptingMode, and sanitizerConfig.
    // NOTE: Scripts in the returned fragment will only execute once they are inserted into a document, and only if
    //       scriptingMode is Fragment.
    return HTMLParser::parse_html_fragment(target, markup, allow_declarative_shadow_roots, scripting_mode, FragmentFastPath::Allow, sanitizer_config.has_value() ? &*sanitizer_config : nullptr);
}

WebIDL::ExceptionOr<LegacySinkCompliantInput> get_trusted_type_compliant_input_for_legacy_sink(DOM::Node& node, Variant<GC::Ref<TrustedTypes::TrustedHTML>, Utf16String> const& value, TrustedTypes::InjectionSink sink, LegacySinkRunScripts run_scripts)
{
    // Let (compliantString, compliantOptions) be the result of invoking the get trusted type compliant input algorithm
    // with this's relevant global object, the given value, a new SetHTMLUnsafeOptions dictionary, sink, this's node
    // document's type, and false.
    TrustedTypes::LegacySinkParserOptions options;
    options.run_scripts = run_scripts == LegacySinkRunScripts::Yes;
    auto document_type = node.document().is_xml_document() ? TrustedTypes::DocumentType::XML : TrustedTypes::DocumentType::HTML;
    auto compliant_input = TRY(TrustedTypes::get_trusted_type_compliant_input(
        relevant_settings_object(node),
        value,
        TrustedTypes::CompliantParserOptions<TrustedTypes::LegacySinkParserOptions> { move(options) },
        sink,
        document_type,
        TrustedTypes::OptionsFromAuthor::No));

    GC::Ptr<TrustedTypes::TrustedHTMLParserOptions> trusted_options;
    if (auto const* trusted = compliant_input.options.template get_pointer<GC::Ref<TrustedTypes::TrustedHTMLParserOptions>>())
        trusted_options = *trusted;
    return LegacySinkCompliantInput { move(compliant_input.html), trusted_options };
}

// NB: target is an Element or a DocumentFragment, and configuration a reference to a Rust sanitizer configuration that
//     this takes, or null.
DOM::DocumentFragment* web_html_insertion_parse_html_fragment(DOM::Node* target, size_t markup, bool allow_declarative_shadow_roots, ParserScriptingMode scripting_mode, void const* configuration)
{
    HTMLInsertionTarget insertion_target = [&] -> HTMLInsertionTarget {
        if (auto* element = as_if<DOM::Element>(*target))
            return GC::Ref { *element };
        return GC::Ref { as<DOM::DocumentFragment>(*target) };
    }();
    Optional<SanitizerConfiguration> sanitizer_config;
    if (configuration)
        sanitizer_config = SanitizerConfiguration { configuration };
    auto html = Utf16String::from_raw(markup);
    auto fragment = MUST(HTMLParser::parse_html_fragment(insertion_target, html.utf16_view(), allow_declarative_shadow_roots ? HTMLParser::AllowDeclarativeShadowRoots::Yes : HTMLParser::AllowDeclarativeShadowRoots::No, scripting_mode, FragmentFastPath::Allow, sanitizer_config.has_value() ? &*sanitizer_config : nullptr));
    return fragment.ptr();
}

}
