/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16View.h>
#include <LibCore/EventLoop.h>
#include <LibGC/Root.h>
#include <LibWeb/CSS/Parser/ErrorReporter.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/Parser/RustSyntaxParsing.h>
#include <LibWeb/CSS/Parser/SourcePosition.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/Platform/ThreadPoolWork.h>
#include <LibWeb/StyleValueRustFFI.h>
#include <LibWeb/ValueParserRustFFI.h>

namespace Web::CSS::Parser {

using namespace ValueParserFFI;

static Utf16View utf16_value(u16 const* values, size_t value_count, size_t offset, size_t length)
{
    VERIFY(offset <= value_count);
    VERIFY(length <= value_count - offset);
    return { reinterpret_cast<char16_t const*>(values + offset), length };
}

static SourcePosition source_position(size_t line, size_t column)
{
    VERIFY(line <= NumericLimits<u32>::max());
    VERIFY(column <= NumericLimits<u32>::max());
    return { static_cast<u32>(line), static_cast<u32>(column) };
}

static void report_diagnostics(ParsedStyleSheet const* parse)
{
    rust_css_syntax_visit_diagnostics(parse, [](u16 const* values, size_t value_count, FfiSyntaxDiagnostic const* diagnostic_pointer) {
        auto const& diagnostic = *diagnostic_pointer;
        VERIFY(to_underlying(diagnostic.code) <= to_underlying(FfiSyntaxDiagnosticCode::InvalidRuleContext));
        auto required_value = [&](size_t offset, size_t length) {
            VERIFY(offset != NumericLimits<size_t>::max());
            return utf16_value(values, value_count, offset, length);
        };
        auto report_invalid_rule = [&](String description) {
            ErrorReporter::the().report(InvalidRuleError {
                .rule_name = Utf16FlyString::from_utf16(required_value(diagnostic.primary_offset, diagnostic.primary_length)),
                .prelude = Utf16String::from_utf16(required_value(diagnostic.prelude_offset, diagnostic.prelude_length)),
                .description = move(description),
            });
        };
        switch (diagnostic.code) {
        case FfiSyntaxDiagnosticCode::BadString:
        case FfiSyntaxDiagnosticCode::BadUrl: {
            auto start = source_position(diagnostic.start_line, diagnostic.start_column);
            auto end = source_position(diagnostic.end_line, diagnostic.end_column);
            ErrorReporter::the().report(SyntaxDiagnosticError {
                .code = diagnostic.code == FfiSyntaxDiagnosticCode::BadString ? SyntaxDiagnosticCode::BadString : SyntaxDiagnosticCode::BadUrl,
                .start_line = start.line,
                .start_column = start.column,
                .end_line = end.line,
                .end_column = end.column,
            });
            break;
        }
        case FfiSyntaxDiagnosticCode::UnknownRule:
            ErrorReporter::the().report(UnknownRuleError {
                .rule_name = Utf16FlyString::from_utf16(required_value(diagnostic.primary_offset, diagnostic.primary_length)),
            });
            break;
        case FfiSyntaxDiagnosticCode::StyleSelectorsInvalid:
            report_invalid_rule("Selectors invalid."_string);
            break;
        case FfiSyntaxDiagnosticCode::StyleEmptySelector:
            report_invalid_rule("Empty selector."_string);
            break;
        case FfiSyntaxDiagnosticCode::LayerInvalidName:
            report_invalid_rule("Not a valid layer name."_string);
            break;
        case FfiSyntaxDiagnosticCode::LayerContainsInvalidName:
            report_invalid_rule("Contains invalid layer name."_string);
            break;
        case FfiSyntaxDiagnosticCode::KeyframesMustBeBlock:
            report_invalid_rule("Must be a block, not a statement."_string);
            break;
        case FfiSyntaxDiagnosticCode::KeyframesInvalidName:
            report_invalid_rule("Invalid keyframes name."_string);
            break;
        case FfiSyntaxDiagnosticCode::PositionTryInvalidName:
            report_invalid_rule("Invalid position-try name."_string);
            break;
        case FfiSyntaxDiagnosticCode::NamespaceMustBeStatement:
            report_invalid_rule("Must be a statement, not a block."_string);
            break;
        case FfiSyntaxDiagnosticCode::NamespaceInvalidPrelude:
            report_invalid_rule("Invalid namespace prelude."_string);
            break;
        case FfiSyntaxDiagnosticCode::MediaExpectedBlock:
            report_invalid_rule("Expected a block."_string);
            break;
        case FfiSyntaxDiagnosticCode::SupportsMustBeBlock:
        case FfiSyntaxDiagnosticCode::ContainerMustBeBlock:
        case FfiSyntaxDiagnosticCode::CounterStyleMustBeBlock:
        case FfiSyntaxDiagnosticCode::FontFaceMustBeBlock:
        case FfiSyntaxDiagnosticCode::FontFeatureValuesMustBeBlock:
        case FfiSyntaxDiagnosticCode::FontPaletteValuesMustBeBlock:
        case FfiSyntaxDiagnosticCode::FunctionMustBeBlock:
        case FfiSyntaxDiagnosticCode::PageMustBeBlock:
        case FfiSyntaxDiagnosticCode::MarginMustBeBlock:
        case FfiSyntaxDiagnosticCode::PositionTryMustBeBlock:
        case FfiSyntaxDiagnosticCode::StartingStyleMustBeBlock:
            report_invalid_rule("Must be a block, not a statement."_string);
            break;
        case FfiSyntaxDiagnosticCode::SupportsClauseInvalid:
            report_invalid_rule("Supports clause invalid."_string);
            break;
        case FfiSyntaxDiagnosticCode::ContainerConditionsInvalid:
            report_invalid_rule("Invalid container condition list."_string);
            break;
        case FfiSyntaxDiagnosticCode::CounterStyleMissingName:
            report_invalid_rule("Missing counter style name."_string);
            break;
        case FfiSyntaxDiagnosticCode::FontPaletteValuesInvalidName:
            report_invalid_rule("Expected a single <dashed-ident> as the palette name."_string);
            break;
        case FfiSyntaxDiagnosticCode::FontFacePreludeNotAllowed:
        case FfiSyntaxDiagnosticCode::MarginPreludeNotAllowed:
        case FfiSyntaxDiagnosticCode::StartingStylePreludeNotAllowed:
            report_invalid_rule("Prelude is not allowed."_string);
            break;
        case FfiSyntaxDiagnosticCode::InvalidRuleLocation:
            ErrorReporter::the().report(InvalidRuleLocationError {
                .outer_rule_name = Utf16FlyString::from_utf16(required_value(diagnostic.primary_offset, diagnostic.primary_length)),
                .inner_rule_name = Utf16FlyString::from_utf16(required_value(diagnostic.secondary_offset, diagnostic.secondary_length)),
            });
            break;
        case FfiSyntaxDiagnosticCode::ImportInvalid:
        case FfiSyntaxDiagnosticCode::KeyframeSelectorsInvalid:
        case FfiSyntaxDiagnosticCode::FontFeatureValuesPreludeInvalid:
        case FfiSyntaxDiagnosticCode::FunctionPreludeInvalid:
        case FfiSyntaxDiagnosticCode::PagePreludeInvalid:
        case FfiSyntaxDiagnosticCode::PropertyPreludeInvalid:
        case FfiSyntaxDiagnosticCode::ScopeInvalid:
        case FfiSyntaxDiagnosticCode::MisplacedImport:
        case FfiSyntaxDiagnosticCode::MisplacedNamespace:
        case FfiSyntaxDiagnosticCode::InvalidRuleContext:
            break;
        }
    });
}

static void report_declaration_error(u16 const* values, size_t value_count, FfiSyntaxDeclaration const* declaration_pointer)
{
    auto const& declaration = *declaration_pointer;
    auto name_view = utf16_value(values, value_count, declaration.name_offset, declaration.name_length);
    auto value_view = utf16_value(values, value_count, declaration.value_source_offset, declaration.value_source_length);
    switch (declaration.rejection) {
    case FfiDeclarationRejection::None:
    case FfiDeclarationRejection::IgnoredVendorPrefix:
        break;
    case FfiDeclarationRejection::UnknownProperty:
        ErrorReporter::the().report(UnknownPropertyError { .property_name = Utf16FlyString::from_utf16(name_view) });
        break;
    case FfiDeclarationRejection::InvalidValue:
        VERIFY(declaration.property_id != NumericLimits<u16>::max());
        ErrorReporter::the().report(InvalidPropertyError {
            .property_name = string_from_property_id(static_cast<PropertyID>(declaration.property_id)),
            .value_string = Utf16String::from_utf16(value_view),
            .description = "Failed to parse."_string,
        });
        break;
    }
}

static void report_parse_errors(ParsedStyleSheet const* parse)
{
    report_diagnostics(parse);
    rust_css_syntax_visit_declaration_errors(parse, report_declaration_error);
}

Parser::ParseContextStorage::ParseContextStorage(Parser& parser)
{
    if (parser.m_document) {
        document_url = parser.m_document->serialized_url();
        auto viewport_rect = parser.m_document->viewport_rect();
        viewport_size = { .width = viewport_rect.width().to_double(), .height = viewport_rect.height().to_double() };
    }

    context = {
        .in_quirks_mode = parser.m_document && parser.m_document->in_quirks_mode(),
        .is_svg_presentation_attribute = false,
        .is_substituted_value = false,
        .contains_attr_tainted_values = false,
        // NB: The user agent style sheets are parsed as LibWeb is built, and never here.
        .is_ua_style_sheet = false,
        .is_content_blocker = parser.m_parsing_mode == ParsingMode::ContentBlocker,
        .value_contexts = {},
        .declared_namespaces = parser.m_declared_namespaces.handle(),
        .document_url = document_url.bytes(),
        .viewport_size = viewport_size.has_value() ? &*viewport_size : nullptr,
        .random_function_index = &parser.m_random_function_index,
    };
}

RustStyleSheetParse Parser::parse_stylesheet(Utf16View source)
{
    ParseContextStorage context { *this };
    return RustStyleSheetParse { rust_parse_css_stylesheet_syntax(ffi_utf16_view(source), &context.context) };
}

void Parser::parse_stylesheet_off_thread(ParsingParams const& params, Utf16String source, Function<void(RustStyleSheetParse)> on_complete)
{
    auto parser = adopt_own(*new Parser(params));
    auto context = make<ParseContextStorage>(*parser);
    // NB: A short string keeps its code units inside the string object, so the worker reads them from a string that
    //     stays where it is rather than from this frame's copy, which is moved away below.
    auto source_storage = make<Utf16String>(move(source));
    auto input = ffi_utf16_view(*source_storage);
    // NB: The document URL can change while the worker parses.
    ByteString document_url { context->document_url };
    context->context.document_url = document_url.bytes();
    auto const* parse_context = &context->context;

    // NB: Retain all borrowed input storage and GC roots on the main thread. The worker only
    //     accesses the immutable source and context snapshots, plus this private parser's counter.
    auto parse = [input, parse_context] {
        return RustStyleSheetParse { rust_parse_css_stylesheet_syntax(input, parse_context) };
    };
    Platform::run_on_thread_pool<RustStyleSheetParse>(move(parse),
        [source = move(source_storage), parser = move(parser), context = move(context), document_url = move(document_url), document = GC::Root<DOM::Document const>::create(params.document.ptr()), on_complete = move(on_complete)](RustStyleSheetParse result) mutable {
            on_complete(move(result));
        });
}

RustRuleList RustStyleSheetParse::native_rules() const
{
    report_parse_errors(m_parse);
    return RustRuleList { rust_css_syntax_native_rules(handle()) };
}

Optional<RustRule> Parser::parse_as_css_rule(Utf16View source)
{
    ParseContextStorage context { *this };
    RustStyleSheetParse parse { rust_parse_css_rule_syntax(ffi_utf16_view(source), rule_context_bytes(), false, &context.context) };
    report_diagnostics(parse.handle());
    if (rust_css_syntax_root_count(parse.handle()) != 1)
        return {};
    rust_css_syntax_visit_declaration_errors(parse.handle(), report_declaration_error);
    auto rules = RustRuleList { rust_css_syntax_native_rules(parse.handle()) };
    if (rules.size() != 1)
        return {};
    return rules.at(0);
}

}

namespace Web {

void DOM::RustFFI::web_css_report_parse_errors(CSS::Parser::ValueParserFFI::ParsedStyleSheet const* parse)
{
    CSS::Parser::report_parse_errors(parse);
}

}
