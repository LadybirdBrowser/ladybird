/*
 * Copyright (c) 2020-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Luke Wilde <lukew@serenityos.org>
 * Copyright (c) 2023-2024, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2025, Lorenz Ackermann <me@lorenzackermann.xyz>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/AnyOf.h>
#include <AK/CharacterTypes.h>
#include <AK/Debug.h>
#include <AK/FFIHelpers.h>
#include <AK/NeverDestroyed.h>
#include <AK/UnicodeUtils.h>
#include <LibCore/StatsLog.h>
#include <LibGC/Heap.h>
#include <LibGC/RootVector.h>
#include <LibTextCodec/Decoder.h>
#include <LibWeb/CSS/Parser/Parser.h>
#include <LibWeb/CSS/StyleEngineInput.h>
#include <LibWeb/CSS/StyleValues/LengthStyleValue.h>
#include <LibWeb/CSS/StyleValues/PercentageStyleValue.h>
#include <LibWeb/DOM/Attr.h>
#include <LibWeb/DOM/Comment.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/DocumentLoadEventDelayer.h>
#include <LibWeb/DOM/DocumentType.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/DOM/EventDispatcher.h>
#include <LibWeb/DOM/NamedNodeMap.h>
#include <LibWeb/DOM/ProcessingInstruction.h>
#include <LibWeb/DOM/QualifiedName.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/DOM/StyleElementBase.h>
#include <LibWeb/DOM/Text.h>
#include <LibWeb/HTML/CustomElements/CustomElementDefinition.h>
#include <LibWeb/HTML/CustomElements/CustomElementReactions.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/EventLoop/EventLoop.h>
#include <LibWeb/HTML/EventNames.h>
#include <LibWeb/HTML/HTMLFormElement.h>
#include <LibWeb/HTML/HTMLHtmlElement.h>
#include <LibWeb/HTML/HTMLInputElement.h>
#include <LibWeb/HTML/HTMLLinkElement.h>
#include <LibWeb/HTML/HTMLMetaElement.h>
#include <LibWeb/HTML/HTMLOptionElement.h>
#include <LibWeb/HTML/HTMLScriptElement.h>
#include <LibWeb/HTML/HTMLTemplateElement.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/NavigableContainer.h>
#include <LibWeb/HTML/Parser/HTMLEncodingDetection.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Parser/ParserScriptingMode.h>
#include <LibWeb/HTML/Parser/RustUtf16View.h>
#include <LibWeb/HTML/Parser/SpeculativeHTMLParser.h>
#include <LibWeb/HTML/PreloadEntry.h>
#include <LibWeb/HTML/SanitizerConfiguration.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/SimilarOriginWindowAgent.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/HTMLTokenizerRustFFI.h>
#include <LibWeb/HighResolutionTime/TimeOrigin.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/SVG/SVGDecodedImageData.h>
#include <LibWeb/SVG/SVGSVGElement.h>
#include <LibWeb/SVG/SVGScriptElement.h>
#include <LibWeb/ServiceWorker/ServiceWorkerContainer.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWebCommon/HTML/BrowsingContext.h>
#include <LibWebCommon/HTML/PolicyContainers.h>
#include <LibWebCommon/Infra/CharacterTypes.h>
#include <LibWebCommon/Infra/Strings.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(HTMLParser);
GC_DEFINE_ALLOCATOR(HTMLParserEndState);

static DOM::Node& node_from_html_parser_ffi(size_t);
struct NodeAndOffset;
static NodeAndOffset node_and_offset_from_html_parser_ffi(size_t, size_t);
static HTMLParser& parser_from_html_parser_ffi(void*);
static RustFfiHtmlNamespace namespace_to_html_parser_ffi(Optional<Utf16FlyString> const&);
static RustFfiHtmlAttributeNamespace attribute_namespace_to_html_parser_ffi(Optional<Utf16FlyString> const&);
static RustFfiHtmlQuirksMode quirks_mode_to_html_parser_ffi(DOM::QuirksMode);

static Vector<u16> utf16_code_units_for_ffi(Utf16View view)
{
    Vector<u16> code_units;
    code_units.ensure_capacity(view.length_in_code_units());
    for (size_t i = 0; i < view.length_in_code_units(); ++i)
        code_units.unchecked_append(static_cast<u16>(view.code_unit_at(i)));
    return code_units;
}

static Utf16FlyString utf16_fly_string_from_ffi(u16 const* ptr, size_t len)
{
    if (!ptr || len == 0)
        return {};
    return Utf16FlyString::from_utf16({ reinterpret_cast<char16_t const*>(ptr), len });
}

static Utf16String utf16_string_from_span(ReadonlySpan<char16_t> utf16)
{
    if (utf16.is_empty())
        return {};
    return Utf16String::from_utf16(Utf16View { utf16.data(), utf16.size() });
}

enum class IsKnownToBeASCII : u8 {
    No,
    Yes,
};

// OPTIMIZATION: The parser knows whether text it has scanned is ASCII, which saves finding that out again here in
//               order to store the string at one byte per code unit.
template<typename CodeUnit>
static Utf16String utf16_string_from_ascii_code_units(ReadonlySpan<CodeUnit> code_units)
{
    return Utf16String::create_uninitialized_ascii(code_units.size(), [&](Bytes buffer) {
        // OPTIMIZATION: One byte code units are copied as they are, and the others without a bounds check for each one.
        if constexpr (sizeof(CodeUnit) == 1) {
            buffer.overwrite(0, code_units.data(), code_units.size());
        } else {
            auto const* source = code_units.data();
            auto* destination = buffer.data();
            for (size_t i = 0; i < code_units.size(); ++i)
                destination[i] = static_cast<u8>(source[i]);
        }
    });
}

static Utf16String utf16_string_from_span(ReadonlyBytes latin1, IsKnownToBeASCII is_known_to_be_ascii)
{
    if (latin1.is_empty())
        return {};
    if (is_known_to_be_ascii == IsKnownToBeASCII::Yes)
        return utf16_string_from_ascii_code_units(latin1);
    return Utf16String::from_utf16(Utf16View::from_latin1(latin1, false));
}

static Utf16String utf16_string_from_span(ReadonlySpan<char16_t> utf16, IsKnownToBeASCII is_known_to_be_ascii)
{
    if (is_known_to_be_ascii == IsKnownToBeASCII::Yes && !utf16.is_empty())
        return utf16_string_from_ascii_code_units(utf16);
    return utf16_string_from_span(utf16);
}

static constexpr size_t newline_then_spaces_table_size = 64;

using NewlineThenSpacesStrings = Array<Optional<Utf16String>, newline_then_spaces_table_size>;

// A newline followed by spaces, the longest run whose string is shared.
static constexpr auto newline_then_spaces_bytes = [] {
    Array<u8, newline_then_spaces_table_size - 1> bytes {};
    bytes[0] = '\n';
    for (size_t i = 1; i < bytes.size(); ++i)
        bytes[i] = ' ';
    return bytes;
}();

template<typename CharT>
static bool is_newline_then_spaces(ReadonlySpan<CharT> text)
{
    if (text.size() <= 1 || text.size() >= newline_then_spaces_table_size)
        return false;
    // OPTIMIZATION: Text of one byte code units is compared to the run all at once.
    if constexpr (sizeof(CharT) == 1)
        return text == newline_then_spaces_bytes.span().trim(text.size());
    else
        return text[0] == '\n' && all_of(text.slice(1), [](CharT ch) { return ch == ' '; });
}

static NewlineThenSpacesStrings& newline_then_spaces_strings()
{
    static thread_local NeverDestroyed<NewlineThenSpacesStrings> strings;
    return *strings;
}

static Utf16String const& newline_then_spaces_string(NewlineThenSpacesStrings& strings, size_t length)
{
    VERIFY(length > 1 && length < newline_then_spaces_table_size);
    auto& string = strings[length];
    if (!string.has_value())
        string = Utf16String::from_ascii_without_validation(newline_then_spaces_bytes.span().trim(length));
    return *string;
}

// OPTIMIZATION: Markup indents tags with a newline followed by spaces, so many Text nodes hold such a run. Like Blink,
//               share one string for each length of these runs instead of allocating one for every Text node.
// NB: A caller that makes many Text nodes passes the strings, which are costly to find as they are thread-local.
template<typename CharT, typename... IsKnownToBeASCIIOrNothing>
static Utf16String text_node_data_from_span(NewlineThenSpacesStrings& strings, ReadonlySpan<CharT> text, IsKnownToBeASCIIOrNothing... is_known_to_be_ascii)
{
    if (is_newline_then_spaces(text))
        return newline_then_spaces_string(strings, text.size());
    return utf16_string_from_span(text, is_known_to_be_ascii...);
}

static Optional<Utf16FlyString> attribute_namespace_from_html_parser_ffi(RustFfiHtmlAttributeNamespace);

static Utf16String utf16_string_from_standardized_encoding_label(StringView label)
{
    return Utf16String::from_ascii_without_validation(label.bytes());
}

static Utf16String decode_html_parser_input(StringView input, StringView encoding)
{
    auto decoder = TextCodec::decoder_for(encoding);
    VERIFY(decoder.has_value());
    return MUST(TextCodec::decode_to_utf16(input.bytes(), *decoder));
}

extern "C" void ladybird_html_parser_log_parse_error(void*, u8 const*, size_t);
extern "C" void ladybird_html_parser_stop_parsing(void*);
extern "C" bool ladybird_html_parser_parse_errors_enabled();
extern "C" void ladybird_html_parser_visit_node(void*, size_t);
extern "C" size_t ladybird_html_parser_document_node(void*);
extern "C" size_t ladybird_html_parser_document_html_element(void*);
extern "C" void ladybird_html_parser_set_document_quirks_mode(void*, RustFfiHtmlQuirksMode);
extern "C" bool ladybird_html_parser_document_is_iframe_srcdoc_document(void*);
extern "C" size_t ladybird_html_parser_create_document_type(void*, RustFfiHtmlUtf16View, RustFfiHtmlUtf16View, RustFfiHtmlUtf16View);
extern "C" size_t ladybird_html_parser_create_comment(void*, RustFfiHtmlUtf16View);
extern "C" void ladybird_html_parser_insert_text(size_t, size_t, RustFfiHtmlUtf16View, bool);
extern "C" void ladybird_html_parser_add_missing_attribute(void*, size_t, size_t, RustFfiHtmlUtf16View);
extern "C" u8 ladybird_html_parser_sanitizer_action(void*, size_t);
extern "C" size_t ladybird_html_parser_child_at_index(size_t, size_t);
extern "C" u32 ladybird_html_parser_declarative_shadow_root_attributes(size_t);
extern "C" void ladybird_html_parser_remove_node(size_t);
extern "C" void ladybird_html_parser_handle_element_popped(size_t);
extern "C" void ladybird_html_parser_set_script_source_line(void*, size_t, size_t);
extern "C" void ladybird_html_parser_mark_script_already_started(void*, size_t);
extern "C" void ladybird_html_parser_process_meta_element(void*, size_t);
extern "C" size_t ladybird_html_parser_parent_node(size_t);
extern "C" bool ladybird_html_parser_element_cannot_be_inserted(size_t, size_t);
extern "C" size_t ladybird_html_parser_node_index(size_t);
extern "C" size_t ladybird_html_parser_create_element(void*, size_t, RustFfiHtmlNamespace, u16 const*, size_t, size_t, RustFfiHtmlParserAttribute const*, size_t, bool, size_t, bool);
extern "C" void ladybird_html_parser_append_child(size_t, size_t);
extern "C" void ladybird_html_parser_insert_node(size_t, size_t, size_t, bool);
extern "C" void ladybird_html_parser_reinsert_last_node(size_t, size_t, size_t);
extern "C" void ladybird_html_parser_move_all_children(size_t, size_t);
extern "C" size_t ladybird_html_parser_template_content(size_t);
extern "C" size_t ladybird_html_parser_attach_declarative_shadow_root(size_t, RustFfiHtmlShadowRootMode, RustFfiHtmlSlotAssignmentMode, bool, bool, bool, bool);
extern "C" void ladybird_html_parser_set_template_content(size_t, size_t);
extern "C" bool ladybird_html_parser_is_shadow_host(size_t);
extern "C" void ladybird_html_parser_set_script_text_from_parser(size_t);

static RustFfiTokenizerHandle* create_tokenizer(Utf16View input)
{
    if (input.has_latin1_storage())
        return rust_html_tokenizer_create_from_latin1(input.latin1_span());
    return rust_html_tokenizer_create_from_utf16({ reinterpret_cast<u16 const*>(input.utf16_span().data()), input.length_in_code_units() });
}

HTMLParser::HTMLParser(DOM::Document& document, ParserScriptingMode scripting_mode, StringView input, StringView encoding, EncodingConfidence encoding_confidence)
    : HTMLParser(document, scripting_mode, decode_html_parser_input(input, encoding), encoding, encoding_confidence)
{
}

HTMLParser::HTMLParser(DOM::Document& document, ParserScriptingMode scripting_mode, Utf16String input, StringView encoding, EncodingConfidence encoding_confidence)
    : m_source(move(input))
    , m_tokenizer(create_tokenizer(m_source))
    , m_scripting_mode(scripting_mode)
    , m_encoding_confidence(encoding_confidence)
    , m_document(document)
{
    m_rust_parser = rust_html_parser_create();
    m_document->set_parser({}, *this);
    auto standardized_encoding = TextCodec::get_standardized_encoding(encoding);
    VERIFY(standardized_encoding.has_value());
    m_document->set_encoding(utf16_string_from_standardized_encoding_label(standardized_encoding.value()));
}

HTMLParser::HTMLParser(DOM::Document& document, ParserScriptingMode scripting_mode, Utf16View input, Utf16View encoding, EncodingConfidence encoding_confidence)
    : m_source(Utf16String::from_utf16(input))
    , m_tokenizer(create_tokenizer(input))
    , m_scripting_mode(scripting_mode)
    , m_encoding_confidence(encoding_confidence)
    , m_document(document)
{
    m_rust_parser = rust_html_parser_create();
    m_document->set_parser({}, *this);
    auto standardized_encoding = TextCodec::get_standardized_encoding(encoding);
    VERIFY(standardized_encoding.has_value());
    m_document->set_encoding(utf16_string_from_standardized_encoding_label(standardized_encoding.value()));
}

HTMLParser::HTMLParser(DOM::Document& document, ParserScriptingMode scripting_mode, Utf16View input, FragmentParser fragment_parser)
    : m_source(Utf16String::from_utf16(input))
    , m_tokenizer(create_tokenizer(input))
    , m_parsing_fragment(fragment_parser == FragmentParser::Yes)
    , m_scripting_mode(scripting_mode)
    , m_encoding_confidence(EncodingConfidence::Irrelevant)
    , m_document(document)
{
    VERIFY(m_parsing_fragment);
    m_rust_parser = rust_html_parser_create();
}

HTMLParser::HTMLParser(DOM::Document& document, ParserScriptingMode scripting_mode, ScriptCreatedParser script_created, EncodingConfidence encoding_confidence)
    : m_tokenizer(create_tokenizer({}))
    , m_scripting_mode(scripting_mode)
    , m_script_created(script_created == ScriptCreatedParser::Yes)
    , m_encoding_confidence(encoding_confidence)
    , m_document(document)
{
    rust_html_tokenizer_set_input_stream_closed(m_tokenizer, false);
    m_rust_parser = rust_html_parser_create();
    m_document->set_parser({}, *this);
}

HTMLParser::~HTMLParser() = default;

void HTMLParser::finalize()
{
    Base::finalize();
    if (m_rust_parser) {
        rust_html_parser_destroy(m_rust_parser);
        m_rust_parser = nullptr;
    }
    if (m_tokenizer) {
        rust_html_tokenizer_destroy(m_tokenizer);
        m_tokenizer = nullptr;
    }
}

void HTMLParser::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_document);
    visitor.visit(m_form_element);
    visitor.visit(m_context_element);
    visitor.visit(m_root_insertion_target);
    visitor.visit(m_active_speculative_html_parser);
    visitor.visit(m_speculative_html_parser);
    visitor.visit(m_change_encoding_callback);
    visitor.visit(m_ready_for_more_input_callback);
    visitor.visit(m_parsing_complete_callback);

    rust_html_parser_visit_edges(m_rust_parser, &visitor);
}

void HTMLParser::run(StopAtInsertionPoint stop_at_insertion_point)
{
    m_stop_parsing = false;

    // NB: document.close() leaves the explicit "EOF" character to us when a script that we are executing has paused
    //     the parser. Once such a script is done, the outermost invocation tokenizes up to that character and finishes.
    bool finish_script_created_parser = false;

    for (;;) {
        if (m_parser_pause_flag)
            break;

        if (m_script_created && m_script_nesting_level == 0 && m_post_parse_action && rust_html_tokenizer_is_input_stream_closed(m_tokenizer)
            && stop_at_insertion_point == StopAtInsertionPoint::Yes) {
            stop_at_insertion_point = StopAtInsertionPoint::No;
            finish_script_created_parser = true;
        }

        auto result = rust_html_parser_run_document(
            m_rust_parser,
            m_tokenizer,
            this,
            m_scripting_mode != ParserScriptingMode::Disabled,
            m_allow_declarative_shadow_roots == AllowDeclarativeShadowRoots::Yes,
            stop_at_insertion_point == StopAtInsertionPoint::Yes);
        if (result == RustFfiHtmlParserRunResult::Ok)
            break;

        if (result == RustFfiHtmlParserRunResult::ExecuteScript) {
            auto script = rust_html_parser_take_pending_script(m_rust_parser);
            VERIFY(script);
            process_script_end_tag_from_rust_parser(as<HTMLScriptElement>(node_from_html_parser_ffi(script)));
            continue;
        }

        if (result == RustFfiHtmlParserRunResult::ExecuteSvgScript) {
            auto script = rust_html_parser_take_pending_svg_script(m_rust_parser);
            VERIFY(script);
            if (process_svg_script_end_tag_from_rust_parser(as<SVG::SVGScriptElement>(node_from_html_parser_ffi(script))))
                break;
            continue;
        }

        VERIFY_NOT_REACHED();
    }

    rust_html_tokenizer_parser_did_run(m_tokenizer);

    if (finish_script_created_parser && !m_parser_pause_flag)
        invoke_post_parse_action();

    if (m_document->parser().ptr() == this)
        m_document->schedule_text_fragment_search_after_parser_progress({});
}

void HTMLParser::run(URL::URL const& url, StopAtInsertionPoint stop_at_insertion_point)
{
    m_document->set_url(url);
    m_document->set_source(m_source);
    run_until_completion(stop_at_insertion_point);
}

bool HTMLParser::is_insertion_point_defined() const
{
    return rust_html_tokenizer_is_insertion_point_defined(m_tokenizer);
}

void HTMLParser::update_insertion_point()
{
    rust_html_tokenizer_update_insertion_point(m_tokenizer);
}

void HTMLParser::insert_input_at_insertion_point(Utf16View input)
{
    if (input.has_latin1_storage()) {
        rust_html_tokenizer_insert_latin1_input(m_tokenizer, input.latin1_span());
        return;
    }
    rust_html_tokenizer_insert_utf16_input(m_tokenizer, { reinterpret_cast<u16 const*>(input.utf16_span().data()), input.length_in_code_units() });
}

void HTMLParser::append_to_input_stream(Utf16View input)
{
    if (input.is_empty())
        return;
    if (input.has_latin1_storage()) {
        rust_html_tokenizer_append_latin1_input(m_tokenizer, input.latin1_span());
        return;
    }
    rust_html_tokenizer_append_utf16_input(m_tokenizer, { reinterpret_cast<u16 const*>(input.utf16_span().data()), input.length_in_code_units() });
}

void HTMLParser::close_input_stream()
{
    rust_html_tokenizer_set_input_stream_closed(m_tokenizer, true);
}

bool HTMLParser::is_input_stream_closed() const
{
    return rust_html_tokenizer_is_input_stream_closed(m_tokenizer);
}

void HTMLParser::insert_eof()
{
    rust_html_tokenizer_insert_eof(m_tokenizer);
}

void HTMLParser::switch_the_tokenizer_to_the_plaintext_state()
{
    rust_html_tokenizer_switch_to_plaintext_state(m_tokenizer);
}

void HTMLParser::pop_all_open_elements()
{
    rust_html_parser_pop_all_open_elements(m_rust_parser);
}

void HTMLParser::set_sanitizer_configuration(SanitizerConfiguration const& configuration)
{
    m_sanitizer_configuration = configuration;
    rust_html_parser_set_sanitizer(m_rust_parser, true, sanitizer_config_allows_comments(configuration));
}

void HTMLParser::configure_element_created_by_rust_parser(DOM::Element& element)
{
    // AD-HOC: The parser sets up SVG script elements like HTML script elements, matching other engines.
    auto* script_element = as_if<HTMLOrSVGScriptElement>(element);
    if (!script_element)
        return;

    if (!m_parsing_fragment && m_scripting_mode != ParserScriptingMode::Fragment)
        script_element->set_parser_document(Badge<HTMLParser> {}, document());
    if (m_scripting_mode != ParserScriptingMode::Fragment)
        script_element->set_force_async(Badge<HTMLParser> {}, false);
    if (m_parsing_fragment && m_scripting_mode != ParserScriptingMode::Fragment)
        script_element->set_already_started(Badge<HTMLParser> {}, true);
}

GC::Ref<DOM::Element> HTMLParser::create_element_for_rust_parser(Utf16FlyString const& local_name, ReadonlySpan<RustFfiHtmlParserAttribute> attributes, Optional<Utf16FlyString> const& namespace_, DOM::Node& intended_parent, bool had_duplicate_attribute, GC::Ptr<HTMLFormElement> form_element, bool parsing_template_contents)
{
    auto element = create_element_for(local_name, attributes, namespace_, intended_parent);
    configure_element_created_by_rust_parser(element);

    // AD-HOC: See AD-HOC comment on Element.m_had_duplicate_attribute_during_tokenization about why this is done.
    if (had_duplicate_attribute)
        element->set_had_duplicate_attribute_during_tokenization({});

    // 22. If element is a form-associated element and not a form-associated custom element, the form element pointer
    //     is not null, the parser is not parsing template contents, the parser's fragment context element is null,
    //     element is either not listed or doesn't have a form attribute, the intendedParent is in the same tree as
    //     the element pointed to by the form element pointer, and the parser's insertion target redirection map[the
    //     element pointed to by the form element pointer] does not exist, then associate element with the form
    //     element pointed to by the form element pointer and set element's parser inserted flag.
    // NB: The Rust tree builder passes a null form element if the insertion target redirection map has an entry for
    //     the element pointed to by the form element pointer.
    if (form_element && !parsing_template_contents && !m_context_element) {
        auto* html_element = as_if<HTML::HTMLElement>(*element);
        if (html_element && html_element->is_form_associated_element() && !html_element->is_form_associated_custom_element()) {
            if ((!html_element->is_listed() || !html_element->has_attribute(HTML::AttributeNames::form))
                && &intended_parent.root() == &form_element->root()) {
                DOM::RustFFI::rust_html_associate_with_parser_form(html_element, form_element.ptr());
            }
        }
    }

    return element;
}

bool HTMLParser::process_script_end_tag_from_rust_parser(HTMLScriptElement& script)
{
    // If the active speculative HTML parser is null and the JavaScript execution context stack is empty, then perform a microtask checkpoint.
    // The active speculative HTML parser is null here; start/stop are paired around the spin_until below.
    if (javascript_execution_context_stack_is_empty())
        perform_a_microtask_checkpoint();

    // Let the old insertion point have the same value as the current insertion point.
    rust_html_tokenizer_store_insertion_point(m_tokenizer);

    // Let the insertion point be just before the next input character.
    rust_html_tokenizer_update_insertion_point(m_tokenizer);

    // Increment the parser's script nesting level by one.
    increment_script_nesting_level();

    // https://w3c.github.io/trusted-types/dist/spec/#setting-slot-values-from-parser
    // Set script’s script text value to its child text content.
    script.set_script_text_from_parser();

    // If the active speculative HTML parser is null, then prepare the script element script.
    // This might cause some script to execute, which might cause new characters to be inserted into the tokenizer,
    // and might cause the tokenizer to output more tokens, resulting in a reentrant invocation of the parser.
    // The active speculative HTML parser is null here (see above).
    script.prepare_script(Badge<HTMLParser> {});

    // Decrement the parser's script nesting level by one.
    decrement_script_nesting_level();

    // If the parser's script nesting level is zero, then set the parser pause flag to false.
    if (script_nesting_level() == 0)
        m_parser_pause_flag = false;

    // Let the insertion point have the value of the old insertion point.
    rust_html_tokenizer_restore_insertion_point(m_tokenizer);

    // At this stage, if the pending parsing-blocking script is not null, then:
    if (!m_parsing_fragment && document().pending_parsing_blocking_script()) {
        // -> If the script nesting level is not zero:
        if (script_nesting_level() != 0) {
            // Set the parser pause flag to true,
            m_parser_pause_flag = true;
            // and abort the processing of any nested invocations of the tokenizer, yielding control back to the caller.
            // (Tokenization will resume when the caller returns to the "outer" tree construction stage.)
            return true;
        }

        // -> Otherwise:
        // The spec's "While the pending parsing-blocking script is not null" loop and the contained "spin the event
        // loop" step are implemented asynchronously: pause the parser, schedule a resume check, and yield back to
        // the caller. The remaining steps (4-13) run from resume_after_parser_blocking_script when the script is
        // ready.

        // 3. Start the speculative HTML parser for this instance of the HTML parser.
        start_the_speculative_html_parser();

        m_parser_pause_flag = true;
        schedule_resume_check();
    }

    return m_parser_pause_flag;
}

void HTMLParser::set_script_source_line_from_rust_parser(DOM::Element& element, size_t source_line_number)
{
    if (auto* script_element = as_if<HTMLOrSVGScriptElement>(element))
        script_element->set_source_line_number({}, source_line_number);
}

void HTMLParser::mark_script_already_started_from_rust_parser(HTMLScriptElement& script)
{
    script.set_already_started(Badge<HTMLParser> {}, true);
}

// https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inhead
// -> A start tag whose tag name is "meta"
void HTMLParser::process_meta_element_from_rust_parser(HTMLMetaElement& element)
{
    // If the active speculative HTML parser is null:
    if (m_active_speculative_html_parser)
        return;

    // NB: Both steps below require tentative confidence.
    if (m_encoding_confidence != EncodingConfidence::Tentative)
        return;

    // 1. If the element has a charset attribute, and getting an encoding from its value results in an encoding, and the
    //    confidence is currently tentative, then change the encoding to the resulting encoding.
    if (auto charset = element.get_attribute(AttributeNames::charset); charset.has_value()) {
        if (auto encoding = TextCodec::get_standardized_encoding(charset->utf16_view()); encoding.has_value()) {
            change_the_encoding(*encoding);
            return;
        }
    }

    // 2. Otherwise, if the element has an http-equiv attribute whose value is an ASCII case-insensitive match for
    //    "Content-Type", and the element has a content attribute, and applying the algorithm for extracting a character
    //    encoding from a meta element to that attribute's value returns an encoding, and the confidence is currently
    //    tentative, then change the encoding to the extracted encoding.
    auto http_equiv = element.get_attribute_ns({}, AttributeNames::http_equiv);
    if (!http_equiv.has_value() || !http_equiv->equals_ignoring_ascii_case(u"content-type"sv))
        return;

    auto content = element.get_attribute(AttributeNames::content);
    if (!content.has_value())
        return;

    auto content_as_utf8 = content->to_utf8_but_should_be_ported_to_utf16().to_byte_string();
    if (auto encoding = extract_character_encoding_from_meta_element(content_as_utf8); encoding.has_value())
        change_the_encoding(*encoding);
}

// https://html.spec.whatwg.org/multipage/parsing.html#change-the-encoding
void HTMLParser::change_the_encoding(StringView new_encoding)
{
    VERIFY(m_encoding_confidence == EncodingConfidence::Tentative);
    VERIFY(m_document->has_encoding());

    auto current_encoding = TextCodec::get_standardized_encoding(m_document->encoding().value());
    VERIFY(current_encoding.has_value());

    // 1. If the encoding that is already being used to interpret the input stream is UTF-16BE/LE, then set the
    //    confidence to certain and return. The new encoding is ignored; if it was anything but the same encoding, then
    //    it would be clearly incorrect.
    if (current_encoding->is_one_of_ignoring_ascii_case("UTF-16BE"sv, "UTF-16LE"sv)) {
        m_encoding_confidence = EncodingConfidence::Certain;
        return;
    }

    // 2. If the new encoding is UTF-16BE/LE, then change it to UTF-8.
    if (new_encoding.is_one_of_ignoring_ascii_case("UTF-16BE"sv, "UTF-16LE"sv))
        new_encoding = "UTF-8"sv;

    // 3. If the new encoding is x-user-defined, then change it to windows-1252.
    if (new_encoding.equals_ignoring_ascii_case("x-user-defined"sv))
        new_encoding = "windows-1252"sv;

    // 4. If the new encoding is identical or equivalent to the encoding that is already being used to interpret the
    //    input stream, then set the confidence to certain and return. This happens when the encoding information found
    //    in the file matches what the encoding sniffing algorithm determined to be the encoding, and in the second pass
    //    through the parser if the first pass found that the encoding sniffing algorithm described in the earlier
    //    section failed to find the right encoding.
    if (current_encoding->equals_ignoring_ascii_case(new_encoding)) {
        m_encoding_confidence = EncodingConfidence::Certain;
        return;
    }

    // 5. If all the bytes up to the last byte converted by the current decoder have the same Unicode interpretations in
    //    both the current encoding and the new encoding, and if the user agent supports changing the converter on the
    //    fly, then the user agent may change to the new converter for the encoding on the fly. Set the document's
    //    character encoding and the encoding used to convert the input stream to the new encoding, set the confidence
    //    to certain, and return.
    if (m_change_encoding_callback && m_change_encoding_callback->function()(new_encoding)) {
        m_document->set_encoding(utf16_string_from_standardized_encoding_label(new_encoding));
        m_encoding_confidence = EncodingConfidence::Certain;
        return;
    }

    // FIXME: 6. Otherwise, restart the navigate algorithm, with historyHandling set to "replace" and other inputs kept the
    //           same, but this time skip the encoding sniffing algorithm and instead just set the encoding to the new encoding
    //           and the confidence to certain. Whenever possible, this should be done without actually contacting the network
    //           layer (the bytes should be re-parsed from memory), even if, e.g., the document is marked as not being
    //           cacheable. If this is not possible and contacting the network layer would involve repeating a request that
    //           uses a method other than `GET`, then instead set the confidence to certain and ignore the new encoding. The
    //           resource will be misinterpreted. User agents may notify the user of the situation, to aid in application
    //           development.
    dbgln_if(HTML_PARSER_DEBUG, "Unable to change HTML parser encoding from '{}' to '{}' without restarting navigation", *current_encoding, new_encoding);
    m_encoding_confidence = EncodingConfidence::Certain;
}

void HTMLParser::stop_parsing_from_rust_parser()
{
    stop_parsing();
}

bool HTMLParser::process_svg_script_end_tag_from_rust_parser(SVG::SVGScriptElement& script)
{
    // Let the old insertion point have the same value as the current insertion point.
    rust_html_tokenizer_store_insertion_point(m_tokenizer);

    // Let the insertion point be just before the next input character.
    rust_html_tokenizer_update_insertion_point(m_tokenizer);

    // Increment the parser's script nesting level by one.
    increment_script_nesting_level();

    // Set the parser pause flag to true.
    m_parser_pause_flag = true;

    // https://w3c.github.io/trusted-types/dist/spec/#setting-slot-values-from-parser
    // Set script’s script text value to its child text content.
    script.set_script_text_from_parser();

    // If the active speculative HTML parser is null and the user agent supports SVG, then Process the SVG script element according to the SVG rules. [SVG]
    // The active speculative HTML parser is null here.
    // NB: SVG defines the SVG script element as equivalent to the HTML script element, so it is prepared as one.
    script.prepare_script(Badge<HTMLParser> {});

    // Decrement the parser's script nesting level by one.
    decrement_script_nesting_level();

    // If the parser's script nesting level is zero, then set the parser pause flag to false.
    if (script_nesting_level() == 0)
        m_parser_pause_flag = false;

    // Let the insertion point have the value of the old insertion point.
    rust_html_tokenizer_restore_insertion_point(m_tokenizer);

    // If the SVG script registered itself as a pending parsing-blocking script (external fetch in flight),
    // pause the parser and schedule a resume check. The parser will resume from
    // resume_after_parser_blocking_script when the fetch completes.
    if (!m_parsing_fragment && document().pending_parsing_blocking_script()) {
        // AD-HOC: Start the speculative HTML parser while the script blocks the parser, as for an HTML script.
        if (script_nesting_level() == 0)
            start_the_speculative_html_parser();
        m_parser_pause_flag = true;
        schedule_resume_check();
    }

    return m_parser_pause_flag;
}

void HTMLParser::run_until_completion(StopAtInsertionPoint stop_at_insertion_point)
{
    m_post_parse_action = [this] { the_end(*m_document, this); };
    run(stop_at_insertion_point);
    if (!m_parser_pause_flag)
        invoke_post_parse_action();
}

// https://html.spec.whatwg.org/multipage/parsing.html#the-end
HTMLParser::ParserlessCompletionToken HTMLParser::parserless_completion_token(DOM::Document const& document)
{
    return { document.parser_generation() };
}

void HTMLParser::the_end(GC::Ref<DOM::Document> document, ParserlessCompletionToken token)
{
    the_end(document, nullptr, token.parser_generation);
}

void HTMLParser::the_end(GC::Ref<DOM::Document> document, GC::Ptr<HTMLParser> parser)
{
    the_end(document, parser, document->parser_generation());
}

// Fires load at each svg element in the document's shadow-including tree, each one after the svg elements inside it,
// until a listener replaces the document's parser.
static void fire_load_event_at_svg_elements(DOM::Document& document, u64 parser_generation)
{
    // A shadow root comes first among its host's children, and is followed by the host's own children.
    auto first_child = [](DOM::Node& node) -> DOM::Node* {
        if (auto* element = as_if<DOM::Element>(node); element && element->shadow_root())
            return element->shadow_root().ptr();
        return node.first_child();
    };
    auto next_sibling = [](DOM::Node& node) -> DOM::Node* {
        if (auto* shadow_root = as_if<DOM::ShadowRoot>(node))
            return shadow_root->host()->first_child();
        return node.next_sibling();
    };
    auto parent = [](DOM::Node& node) -> DOM::Node* {
        if (auto* shadow_root = as_if<DOM::ShadowRoot>(node))
            return shadow_root->host();
        return node.parent();
    };

    GC::RootVector<GC::Ref<SVG::SVGSVGElement>> svg_elements;
    DOM::Node* node = &document;
    while (auto* child = first_child(*node))
        node = child;
    while (node != &document) {
        if (auto* svg_element = as_if<SVG::SVGSVGElement>(*node))
            svg_elements.append(*svg_element);
        if (auto* sibling = next_sibling(*node)) {
            node = sibling;
            while (auto* child = first_child(*node))
                node = child;
        } else {
            node = parent(*node);
        }
    }
    for (auto& svg_element : svg_elements) {
        if (document.parser_generation() != parser_generation)
            return;
        // A load listener can take an svg element out of the document, or the document out of its browsing context.
        if (&svg_element->document() != &document || !svg_element->is_connected() || !document.browsing_context())
            continue;
        svg_element->dispatch_event(DOM::Event::create(EventNames::load,
            HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(svg_element))));
    }
}

static bool parser_was_replaced(DOM::Document const& document, GC::Ptr<HTMLParser> parser, u64 parser_generation)
{
    return document.parser_generation() != parser_generation || document.parser() != parser;
}

void HTMLParser::the_end(GC::Ref<DOM::Document> document, GC::Ptr<HTMLParser> parser, u64 parser_generation)
{
    // Once the user agent stops parsing the document, the user agent must run the following steps:

    // NOTE: This is a static method because the spec sometimes wants us to "act as if the user agent had stopped
    //       parsing document" which means running these steps without an HTML Parser. That makes it awkward to call,
    //       but it's preferable to duplicating so much code.

    if (parser)
        VERIFY(document == parser->m_document);

    // The entirety of "the end" should be a no-op for HTML fragment parsers. Fragment parsing does not complete its
    // context document, dispatch document or Window events, or process the context document's script queues. Moreover,
    // the unconditional "spin the event loop" invocations perform a microtask checkpoint, causing things to happen out
    // of order. For example, YouTube sets the innerHTML of a <template> element in the constructor of the ytd-app custom
    // element _before_ setting up class attributes. Since custom elements use microtasks to run callbacks, this causes
    // custom element callbacks that rely on attributes setup by the constructor to run before the attributes are set up,
    // causing unhandled exceptions.
    // We can avoid these issues and also avoid doing unnecessary work by simply skipping "the end" for HTML fragment
    // parsers.
    // See the message of the commit that added this for more details.
    if (parser && parser->m_parsing_fragment) {
        // 8. Repeatedly pop the current node off the stack of open elements until it is empty.
        // NB: This still runs for fragments, so that the elements left open at the end of the input get the steps that
        //     run when they're popped, such as a media element's blocked-on-parser flag being unset.
        parser->pop_all_open_elements();
        return;
    }

    // INTEROP: Blink and WebKit keep a parser object associated with media documents, so parser identity prevents stale
    //          completion after document.open(). Ladybird's media documents are parserless, so also compare a generation
    //          that changes whenever a replacement parser is associated with the Document.
    if (parser_was_replaced(document, parser, parser_generation))
        return;

    // 1. If the active speculative HTML parser is not null, then stop the speculative HTML parser and return.
    if (parser && parser->m_active_speculative_html_parser) {
        parser->stop_the_speculative_html_parser();
        return;
    }

    // 2. Set the insertion point to undefined.
    // NB: A script that the parser is executing can get here through document.close(). Processing its end tag then
    //     lets the insertion point have the value of the old insertion point, which would define it again for a
    //     parser that has stopped, so the old insertion points are discarded as well.
    if (parser)
        rust_html_tokenizer_discard_insertion_points(parser->m_tokenizer);

    // NB: The normal parser fetches nothing more.
    discard_speculative_preloads(*document);

    // 3. Update the current document readiness to "interactive".
    document->update_readiness(HTML::DocumentReadyState::Interactive);

    // INTEROP: Step 3 can run a readystatechange event handler which calls document.open(), so recheck after it returns.
    if (parser_was_replaced(document, parser, parser_generation))
        return;

    // 4. Pop all the nodes off the stack of open elements.
    if (parser)
        parser->pop_all_open_elements();

    // AD-HOC: Skip remaining steps when there's no browsing context.
    // This happens when parsing HTML via DOMParser or similar mechanisms.
    // Note: This diverges from the spec, which expects more steps to follow.
    if (!document->browsing_context()) {
        // Parsed via DOMParser, no need to wait for load events.
        document->update_readiness(HTML::DocumentReadyState::Complete);
        return;
    }

    // Steps 5-11 are handled by the HTMLParserEndState state machine.
    auto state = HTMLParserEndState::create(document, parser, parser_generation);
    document->set_html_parser_end_state(state);
    state->schedule_progress_check();
}

static constexpr int THE_END_TIMEOUT_MS = 15000;

// Perform a microtask checkpoint matching spin_until's pre-check semantics: pending microtasks (e.g. image load-event
// delayer creation from update_the_image_data step 8) must be drained before checking parser progress. The empty-queue
// fast path avoids the save/clear/restore of the execution context stack and notify_about_rejected_promises when there
// is nothing to drain.
extern "C" {
// Defined in Bindings/Rust/src/html/microtask_queue.rs.
void web_html_set_aside_the_javascript_execution_context_stack();
void web_html_restore_the_javascript_execution_context_stack();
}

static void perform_pre_progress_microtask_checkpoint()
{
    auto& event_loop = main_thread_event_loop();
    if (event_loop.microtask_queue_empty())
        return;
    web_html_set_aside_the_javascript_execution_context_stack();
    perform_a_microtask_checkpoint();
    web_html_restore_the_javascript_execution_context_stack();
}

GC::Ref<HTMLParserEndState> HTMLParserEndState::create(GC::Ref<DOM::Document> document, GC::Ptr<HTMLParser> parser, u64 parser_generation)
{
    return GC::Heap::the().allocate<HTMLParserEndState>(document, parser, parser_generation);
}

HTMLParserEndState::HTMLParserEndState(GC::Ref<DOM::Document> document, GC::Ptr<HTMLParser> parser, u64 parser_generation)
    : m_document(document)
    , m_parser(parser)
    , m_parser_generation(parser_generation)
    , m_timeout(Platform::Timer::create_single_shot(GC::Heap::the(), AK::Duration::from_milliseconds(THE_END_TIMEOUT_MS), GC::create_function(GC::Heap::the(), GC::captures(*this), [](HTMLParserEndState& self) {
        if (self.m_phase != Phase::Completed && self.m_phase != Phase::Cancelled)
            dbgln("HTMLParserEndState: timed out in phase {}", to_underlying(self.m_phase));
    })))
{
    m_timeout->start();
}

void HTMLParserEndState::visit_edges(Cell::Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_document);
    visitor.visit(m_parser);
    visitor.visit(m_timeout);
    visitor.visit(m_fragment_target_awaiting_style_sheets);
}

void HTMLParserEndState::cancel()
{
    m_phase = Phase::Cancelled;
    m_timeout->stop();
}

void HTMLParserEndState::schedule_progress_check()
{
    if (m_phase == Phase::Completed || m_phase == Phase::Cancelled)
        return;
    if (m_check_pending)
        return;
    m_check_pending = true;
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(*this), [](HTMLParserEndState& self) {
        auto scope_guard = SVG::ScopedSVGImageDocument::create_if_needed(self.m_document, SVG::ScopedSVGImageDocument::FrameRequests::Suppress);
        perform_pre_progress_microtask_checkpoint();
        self.check_progress();
        self.m_check_pending = false;
    }));
}

static bool navigable_container_is_rendered(DOM::Document& document)
{
    auto navigable = document.navigable();
    if (!navigable || !navigable->container())
        return true;
    auto& container = *navigable->container();
    return container.document().update_style_for_element(DOM::AbstractElement { container }, DOM::Document::StyleUpdateMode::StopAtDisplayNone);
}

void HTMLParserEndState::check_progress()
{
    if (m_phase == Phase::Cancelled)
        return;

    // AD-HOC: Bail out if the document is no longer fully active (e.g. navigated away from).
    if (!m_document->is_fully_active()) {
        complete();
        return;
    }

    if (m_fragment_target_awaiting_style_sheets && !m_document->has_a_style_sheet_that_is_blocking_scripts()) {
        auto target = exchange(m_fragment_target_awaiting_style_sheets, nullptr);
        auto indicated_part = m_document->determine_the_indicated_part();
        if (indicated_part.has<DOM::Element*>() && indicated_part.get<DOM::Element*>() == target.ptr()) {
            m_document->scroll_to_the_fragment();
            if (m_phase == Phase::Cancelled)
                return;
        }
    }

    switch (m_phase) {
    case Phase::WaitingForDeferredScripts:
        // 5. While the list of scripts that will execute when the document has finished parsing is not empty:
        while (!m_document->scripts_to_execute_when_parsing_has_finished().is_empty()) {
            auto& first_script = as<HTMLOrSVGScriptElement>(*m_document->scripts_to_execute_when_parsing_has_finished().first());

            // 1. Spin the event loop until the first script in the list of scripts that will execute when the document has finished parsing
            //    has its "ready to be parser-executed" flag set and the parser's Document has no style sheet that is blocking scripts.
            if (!first_script.is_ready_to_be_parser_executed() || m_document->has_a_style_sheet_that_is_blocking_scripts())
                return;

            // 2. Execute the first script in the list of scripts that will execute when the document has finished parsing.
            first_script.execute_script();

            // INTEROP: The script may have called document.open(), cancelling this parser's completion and clearing
            //          its list of deferred scripts. Blink, WebKit, and Gecko detach or terminate the old parser here.
            if (m_phase == Phase::Cancelled)
                return;

            // 3. Remove the first script element from the list of scripts that will execute when the document has finished parsing (i.e. shift out the first entry in the list).
            (void)m_document->scripts_to_execute_when_parsing_has_finished().take_first();
        }

        advance_to_dom_content_loaded_phase();
        return;

    case Phase::WaitingForDOMContentLoaded:
        // NB: The task queued by advance_to_dom_content_loaded_phase() advances the state machine once it has run.
        return;

    case Phase::WaitingForASAPScripts:
        // 7. Spin the event loop until the set of scripts that will execute as soon as possible and the list of scripts
        //    that will execute in order as soon as possible are empty.
        if (!m_document->scripts_to_execute_as_soon_as_possible().is_empty()
            || !m_document->scripts_to_execute_in_order_as_soon_as_possible().is_empty())
            return;

        m_phase = Phase::WaitingForLoadEventDelay;

        // AD-HOC: Update layout on entering this phase so the fetches that layout starts do not wait for other delays.
        if (navigable_container_is_rendered(*m_document))
            m_document->update_layout(DOM::UpdateLayoutReason::DocumentReadinessComplete);
        [[fallthrough]];

    case Phase::WaitingForLoadEventDelay:
        // 8. Spin the event loop until there is nothing that delays the load event in the Document.
        if (m_document->anything_is_delaying_the_load_event())
            return;

        m_phase = Phase::Completed;
        [[fallthrough]];

    case Phase::Completed:
        complete();
        return;
    case Phase::Cancelled:
        return;
    }
}

static void log_document_stats_event(DOM::Document const& document, StringView name)
{
    auto* log = Core::StatsLog::the();
    if (!log || document.is_decoded_svg() || !document.is_active())
        return;
    auto navigable = document.navigable();
    if (!navigable || !navigable->is_top_level_traversable())
        return;
    JsonObject data;
    data.set("page_id"sv, document.page().client().id().value());
    data.set("navigable_id"sv, MUST(String::formatted("{}", navigable->id())));
    data.set("document_id"sv, MUST(String::formatted("{}", document.id())));
    data.set("url"sv, document.url().serialize());
    log->event(name, move(data));
}

void HTMLParserEndState::advance_to_dom_content_loaded_phase()
{
    // AD-HOC: We need to scroll to the fragment on page load somewhere.
    // But a script that ran in step 5 above may have scrolled the page already,
    // so only do this if there is an actual fragment to avoid resetting the scroll position unexpectedly.
    // Spec bug: https://github.com/whatwg/html/issues/10914
    // https://wicg.github.io/scroll-to-text-fragment/#restricting-scroll-on-load
    // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
    if (!m_document->policy_container()->force_load_at_top) {
        if (m_document->pending_text_directives().has_value() && !m_document->pending_text_directives()->is_empty()) {
            m_document->scroll_to_the_fragment(m_document->pending_text_directive_scroll_allowed());
        } else {
            auto indicated_part = m_document->determine_the_indicated_part();
            if (indicated_part.has<DOM::Element*>() && indicated_part.get<DOM::Element*>()) {
                if (m_document->has_a_style_sheet_that_is_blocking_scripts())
                    m_fragment_target_awaiting_style_sheets = indicated_part.get<DOM::Element*>();
                else
                    m_document->scroll_to_the_fragment();
            }
        }
    }

    m_phase = Phase::WaitingForDOMContentLoaded;

    // 6. Queue a global task on the DOM manipulation task source given the Document's relevant global object to run the following substeps:
    queue_global_task(HTML::Task::Source::DOMManipulation, relevant_settings_object(*m_document), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_document), [](auto& state, auto& document) {
        if (state->m_phase != Phase::WaitingForDOMContentLoaded)
            return;
        // 1. Set the Document's load timing info's DOM content loaded event start time to the current high resolution time given the Document's relevant global object.
        document->load_timing_info().dom_content_loaded_event_start_time = HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document));

        if (Core::StatsLog::the())
            log_document_stats_event(*document, "DOMContentLoaded"sv);

        // 2. Fire an event named DOMContentLoaded at the Document object, with its bubbles attribute initialized to true.
        auto content_loaded_event = DOM::Event::create(
            HTML::EventNames::DOMContentLoaded,
            HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document)));
        content_loaded_event->set_bubbles(true);
        document->dispatch_event(content_loaded_event);

        // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
        // If the document has no parser, or its parser has stopped parsing, then:
        if (document->pending_text_directives().has_value() && !document->pending_text_directives()->is_empty()) {
            auto const scrolling_blocked_in_new_document = document->policy_container()->force_load_at_top;
            if (!scrolling_blocked_in_new_document)
                document->scroll_to_the_fragment(document->pending_text_directive_scroll_allowed());

            // AD-HOC: Retain unmatched directives through the rest of the loading lifecycle. A
            //         load handler or load-delaying resource can make additional searchable content
            //         available, and the load-completion pass below performs the final search.
        }

        // 3. Set the Document's load timing info's DOM content loaded event end time to the current high resolution time given the Document's relevant global object.
        document->load_timing_info().dom_content_loaded_event_end_time = HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(*document));

        // NB: Run Job delays the service worker jobs that the document scheduled before this.
        if (document->has_service_worker_jobs_waiting_for_dom_content_loaded())
            document->page().client().page_did_dispatch_dom_content_loaded_for_service_worker_jobs(HTML::relevant_settings_object(*document).id);

        // 4. Enable the client message queue of the ServiceWorkerContainer object whose associated service worker client
        //    is the Document object's relevant settings object.
        // AD-HOC: Not for an initial about:blank document, whose window and client a navigation can reuse. The
        //         document that replaces it enables the queue.
        //         https://github.com/w3c/ServiceWorker/issues/1091
        if (!document->is_initial_about_blank())
            ServiceWorker::enable_client_message_queue(HTML::relevant_settings_object(*document));

        // 5. Invoke WebDriver BiDi DOM content loaded with the Document's browsing context, and a new WebDriver BiDi navigation status whose id is the Document object's during-loading navigation ID for WebDriver BiDi, status is "pending", and url is the Document object's URL.
        // NB: The browsing context's active document's node navigable is the navigable the steps report on.
        // NB: The initial about:blank document of a navigable is not loaded by a navigation.
        if (WebDriver::BiDi::is_active() && !document->is_initial_about_blank()) {
            if (auto navigable = document->navigable())
                WebDriver::BiDi::navigation_event(*navigable, "browsingContext.domContentLoaded"sv, document->during_loading_navigation_id_for_webdriver_bidi(), document->url());
        }

        // NB: Only advance the state machine after this task has run, so that anything the DOMContentLoaded event
        //     handlers did (e.g. starting loads that delay the load event) is visible to the remaining phases. This
        //     matches steps 7 and 8, whose "spin the event loop" continuations resume in a new task queued after the
        //     DOMContentLoaded task, per https://html.spec.whatwg.org/multipage/webappapis.html#spin-the-event-loop.
        if (state->m_phase == Phase::WaitingForDOMContentLoaded) {
            state->m_phase = Phase::WaitingForASAPScripts;
            state->schedule_progress_check();
        }
    }));
}

void HTMLParserEndState::complete()
{
    m_phase = Phase::Completed;

    // 9. Queue a global task on the DOM manipulation task source given the Document's relevant global object to run the following steps:
    queue_global_task(HTML::Task::Source::DOMManipulation, relevant_settings_object(*m_document), GC::create_function(GC::Heap::the(), GC::captures(GC::Ref(*this), m_document, m_parser, m_parser_generation), [](auto& state, auto& document, auto& parser, auto& parser_generation) {
        if (state->m_phase != Phase::Completed)
            return;
        // document.open() can replace the parser after this completion task
        // was queued but before it gets a chance to run. Do not let the old
        // parser mark the replacement document ready for post-load tasks.
        if (parser_was_replaced(document, parser, parser_generation))
            return;
        // NB: Step 8 can stop spinning and queue this task before an already-queued task reopens a descendant document.
        //     Recheck its condition here and resume waiting using the same parser end state.
        // INTEROP: Blink and WebKit recheck descendant completeness at their final load-completion gate. Gecko's
        //          document loader likewise remains busy while a child loader is waiting to complete.
        // NB: A task that ran since step 8 can have given an element an image that starting layout fetches, and that
        //     fetch has to delay the load event too.
        // AD-HOC: Update layout first so font loads selected by text shaping can delay the load event.
        // INTEROP: Gecko also flushes layout before firing the load event — so lazily-started font loads hold it back.
        if (document->is_fully_active() && navigable_container_is_rendered(*document))
            document->update_layout(DOM::UpdateLayoutReason::DocumentReadinessComplete);
        if (document->is_fully_active() && document->anything_is_delaying_the_load_event()) {
            state->m_phase = Phase::WaitingForLoadEventDelay;
            state->schedule_progress_check();
            return;
        }

        state->m_timeout->stop();
        document->set_html_parser_end_state(nullptr);

        // Becoming ready reports this document's state to a container in another process, so delay the load event
        // first, until the load event handlers below have started any resources of their own.
        DOM::DocumentLoadEventDelayer load_event_delayer(*document);

        // 11. The Document is now ready for post-load tasks.
        // NB: The spec sets this synchronously after queueing this task, and relies on "spin the event loop"
        //     continuations being queued tasks to keep an ancestor document's load event behind this document's own
        //     load event and its container's load event. Our parser end state machine checks its progress from
        //     deferred invocations, which run ahead of queued tasks, so flip readiness inside this task instead;
        //     an ancestor then cannot complete until this task (and everything it queues) is already in the queue.
        //     WebKit and Blink time their equivalent flag the same way.
        document->set_ready_for_post_load_tasks(true);

        // 1. Update the current document readiness to "complete".
        document->update_readiness(HTML::DocumentReadyState::Complete);

        // INTEROP: Step 1 can run a readystatechange event handler which calls document.open(), so recheck after it returns.
        if (parser_was_replaced(document, parser, parser_generation))
            return;

        // AD-HOC: We need to wait until the document ready state is complete before detaching the parser, otherwise the DOM complete time will not be set correctly.
        if (parser)
            document->detach_parser();

        // 2. If the Document object's browsing context is null, then abort these steps.
        if (!document->browsing_context())
            return;

        // AD-HOC: Give the document a styled, laid-out state before load listeners run. Style and
        //         layout otherwise wait for the next rendering update, and a load handler that
        //         changes style would fold its change into the document's very first style pass,
        //         where a transition it expects to start has no before-change style to start from.
        if (navigable_container_is_rendered(*document))
            document->update_layout(DOM::UpdateLayoutReason::DocumentReadinessComplete);

        // 3. Let window be the Document's relevant global object.
        auto& window = relevant_window(*document);

        // AD-HOC: https://svgwg.org/svg2-draft/interact.html#LoadEvent
        //         "Note that due to it's relationship with Window the load event on 'svg' elements is only dispatched
        //         when all resources in the document have been completely loaded."
        //         The HTML spec has no step for it, so fire it here, at each svg element the document has, the
        //         innermost first, right before the window's, whose timing starts after them.
        fire_load_event_at_svg_elements(*document, parser_generation);
        if (document->parser_generation() != parser_generation)
            return;

        // 4. Set the Document's load timing info's load event start time to the current high resolution time given window.
        document->load_timing_info().load_event_start_time = HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(window));

        if (Core::StatsLog::the())
            log_document_stats_event(*document, "load"sv);

        // 5. Fire an event named load at window, with legacy target override flag set.
        DOM::EventDispatcher::dispatch(window, DOM::Event::create(HTML::EventNames::load, HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(window))), true);

        // INTEROP: A load event handler can call document.open(), which associates a replacement parser after the old
        //          parser was detached above. Do not let this completion continue into the replacement document.
        if (document->parser_generation() != parser_generation)
            return;

        // AD-HOC: Perform the final lifecycle-driven text-fragment search after all
        //         load-event-delaying resources have settled and the load event has run. This also
        //         observes content added by a load handler and corrects layout shifts in the absence of
        //         CSS scroll anchoring.
        // https://drafts.csswg.org/css-scroll-anchoring/
        if (document->pending_text_directives().has_value() && !document->pending_text_directives()->is_empty()) {
            auto const scrolling_blocked_in_new_document = document->policy_container()->force_load_at_top;
            if (!scrolling_blocked_in_new_document)
                document->scroll_to_the_fragment(document->pending_text_directive_scroll_allowed());

            auto const text_fragment_was_found = !document->text_fragment_ranges().is_empty();

            // https://wicg.github.io/scroll-to-text-fragment/#invoking-text-directives
            // 1. If pending text directives is not null, then:
            // 1. Set pending text directives to null.
            document->clear_pending_text_directives();

            if (!scrolling_blocked_in_new_document
                && (!text_fragment_was_found || !document->pending_text_directive_scroll_allowed())) {
                // https://wicg.github.io/scroll-to-text-fragment/#scroll-on-navigation
                // If a UA chooses not to scroll automatically, it must scroll a fallback element-id
                // into view, if provided, regardless of whether a text fragment was matched.
                document->scroll_to_the_fragment();
            }
        }

        if (!document->policy_container()->force_load_at_top)
            document->scroll_to_the_element_fragment_again_if_nothing_scrolled_since();

        // 6. Invoke WebDriver BiDi load complete with the Document's browsing context, and a new WebDriver BiDi navigation status whose id is the Document object's during-loading navigation ID for WebDriver BiDi, status is "complete", and url is the Document object's URL.
        // NB: The initial about:blank document of a navigable is not loaded by a navigation.
        if (WebDriver::BiDi::is_active() && !document->is_initial_about_blank()) {
            if (auto navigable = document->navigable())
                WebDriver::BiDi::navigation_event(*navigable, "browsingContext.load"sv, document->during_loading_navigation_id_for_webdriver_bidi(), document->url());
        }

        // 7. Set the Document object's during-loading navigation ID for WebDriver BiDi to null.
        document->set_during_loading_navigation_id_for_webdriver_bidi({});

        // 8. Set the Document's load timing info's load event end time to the current high resolution time given window.
        document->load_timing_info().load_event_end_time = HighResolutionTime::current_high_resolution_time(HTML::relevant_settings_object(window));

        // 9. Assert: Document's page showing is false.
        VERIFY(!document->page_showing());

        // 10. Set the Document's page showing to true.
        document->set_page_showing(true);

        // 11. Fire a page transition event named pageshow at window with false.
        window.fire_a_page_transition_event(HTML::EventNames::pageshow, false);

        // INTEROP: Step 11 can run a pageshow event handler which calls document.open(). As with the load event above,
        //          do not let this completion continue into the replacement document contents.
        if (document->parser_generation() != parser_generation)
            return;

        // 12. Completely finish loading the Document.
        document->completely_finish_loading();

        // 13. Queue the navigation timing entry for the Document.
        document->queue_navigation_timing_entry();

        // 10. If the Document's print when loaded flag is set, then run the printing steps.
        // NB: This runs inside the task queued above, like step 11; see there.
        if (document->print_when_loaded())
            document->run_the_printing_steps();
    }));

    // NB: Step 11 (the Document is now ready for post-load tasks) runs inside the task queued above; see there.
}

// https://html.spec.whatwg.org/multipage/parsing.html#create-an-element-for-the-token
GC::Ref<DOM::Element> HTMLParser::create_element_for(Utf16FlyString const& local_name, ReadonlySpan<RustFfiHtmlParserAttribute> attributes, Optional<Utf16FlyString> const& namespace_, DOM::Node& intended_parent)
{
    // 1. If the active speculative HTML parser is not null, then return the result of creating a speculative mock element given namespace, token's tag name, and token's attributes.
    // The active speculative HTML parser runs synchronously to completion, so it is null whenever the real parser
    // invokes this algorithm. It emits speculative fetch candidates directly instead of producing mock elements.

    // 2. Otherwise, if the parser's parser sanitizer configuration is null, optionally create a speculative mock
    //    element given namespace, token's tag name, and token's attributes.
    // We deliberately skip step 2, the active speculative parser already issues these fetches, so doing it again here
    // would be redundant.

    // 3. Let document be intendedParent's node document.
    GC::Ref<DOM::Document> document = intended_parent.document();

    // 4. Let localName be token's tag name.

    auto attribute_value = [&](Utf16FlyString const& name) -> Optional<Utf16View> {
        for (auto const& attribute : attributes) {
            if (attribute.local_name == name.raw_identity())
                return utf16_view_from_ffi(attribute.value);
        }
        return {};
    };

    // 5. Let sanitizerConfig be the parser's parser sanitizer configuration.
    auto const* sanitizer_config = sanitizer_configuration();

    // 6. Let sanitizerAction be "Keep".
    auto sanitizer_action = SanitizerAction::Keep;

    // 7. If sanitizerConfig is not null, then set sanitizerAction to the result of getting the sanitizer action for an
    //    element name given localName, namespace, and sanitizerConfig.
    if (sanitizer_config)
        sanitizer_action = sanitizer_action_for_element_name(local_name, namespace_, *sanitizer_config);

    // 8. Let is be the value of the "is" attribute in token, if such an attribute exists; otherwise null.
    Optional<Utf16FlyString> is_value;
    if (auto is_attribute = attribute_value(AttributeNames::is); is_attribute.has_value())
        is_value = Utf16FlyString::from_utf16(*is_attribute);

    // 9. If is is non-null, sanitizerConfig is non-null, and the result of checking if a sanitizer config allows an
    //    attribute given "is", null, is, localName, namespace, and sanitizerConfig is false, then set is to null.
    if (is_value.has_value() && sanitizer_config
        && !sanitizer_config_allows_attribute(AttributeNames::is, {}, is_value->view(), local_name, namespace_, *sanitizer_config)) {
        is_value = {};
    }

    // 10. Let registry be the result of looking up a custom element registry given intendedParent.
    auto registry = look_up_a_custom_element_registry(intended_parent);

    // 11. Let creationRegistry be registry if sanitizerAction is "Keep"; otherwise null.
    // NOTE: Elements that the sanitizer will remove or replace with their children are created with a null custom
    //       element registry, so creating an element finds no custom element definition and no custom element
    //       constructor runs for them. Removed elements keep the null registry, so their descendants, which look up
    //       their registry from them, don't run constructors either. Replaced elements have their registry set to
    //       registry after creation so that their children inherit it. Likewise, an is attribute that the sanitizer
    //       will remove does not create a customized built-in element.
    GC::Ptr<CustomElementRegistry> creation_registry = sanitizer_action == SanitizerAction::Keep ? registry : nullptr;

    // 12. Let definition be null if sanitizerAction is not "Keep"; otherwise the result of looking up a custom element
    //     definition given registry, namespace, localName, and is.
    GC::Ptr<CustomElementDefinition> definition;
    if (sanitizer_action == SanitizerAction::Keep)
        definition = look_up_a_custom_element_definition(registry, namespace_, local_name, is_value);

    // 13. Let willExecuteScript be true if definition is non-null and the parser's fragment context element is null;
    //     otherwise false.
    bool will_execute_script = definition && !m_parsing_fragment;

    // 14. Let parserDocument be the parser's Document.
    GC::Ref<DOM::Document> parser_document = this->document();

    // 15. If willExecuteScript is true:
    if (will_execute_script) {
        // 1. Increment document's throw-on-dynamic-markup-insertion counter.
        document->increment_throw_on_dynamic_markup_insertion_counter({});

        // 2. If parserDocument is not document, then increment parserDocument's throw-on-dynamic-markup-insertion
        //    counter.
        if (parser_document != document)
            parser_document->increment_throw_on_dynamic_markup_insertion_counter({});

        // 3. If the JavaScript execution context stack is empty, then perform a microtask checkpoint.
        if (javascript_execution_context_stack_is_empty())
            perform_a_microtask_checkpoint();

        // 4. Push a new element queue onto document's relevant agent's custom element reactions stack.
        relevant_similar_origin_window_agent(document).custom_element_reactions_stack.element_queue_stack.append({});
    }

    // 16. Let element be the result of creating an element given document, localName, namespace, prefix, is,
    //     willExecuteScript, and creationRegistry.
    // NB: This helper currently implements only the default null prefix.
    auto element = DOM::create_element(*document, local_name, namespace_, {}, is_value, will_execute_script, creation_registry).release_value_but_fixme_should_propagate_errors();

    // AD-HOC: Let <link> elements know which document they were originally parsed for.
    //         This is used for the render-blocking logic.
    if (!m_parsing_fragment && local_name == HTML::TagNames::link && namespace_ == Namespace::HTML) {
        auto& link_element = as<HTMLLinkElement>(*element);
        link_element.set_parser_document(Badge<HTMLParser> {}, document);
        link_element.set_was_enabled_when_created_by_parser(Badge<HTMLParser> {}, !attribute_value(HTML::AttributeNames::disabled).has_value());
    }

    // AD-HOC: Let style elements know which document they were originally parsed for.
    //         This is used for the render-blocking logic.
    if (auto* style_element = as_if<DOM::StyleElementBase>(*element))
        style_element->set_parser_document({}, document);

    // 17. If sanitizerAction is "Replace with children", then set element's custom element registry to registry.
    if (sanitizer_action == SanitizerAction::ReplaceWithChildren)
        element->set_custom_element_registry(registry);

    // 18. For each attribute of token's attributes:
    element->ensure_attribute_capacity(attributes.size());
    for (auto const& attribute : attributes) {
        auto attribute_local_name = Utf16FlyString::from_raw(attribute.local_name);
        auto attribute_namespace = attribute_namespace_from_html_parser_ffi(attribute.namespace_);
        auto value = Utf16String::from_utf16(utf16_view_from_ffi(attribute.value));

        // 1. If sanitizerConfig is not null:
        if (sanitizer_config) {
            // 1. Let attrLocalName be attribute's local name if attribute is a namespaced attribute; otherwise
            //    attribute's name.
            // 2. Let attrNamespace be attribute's namespace if attribute is a namespaced attribute; otherwise null.
            // 3. If the result of checking if a sanitizer config allows an attribute given attrLocalName,
            //    attrNamespace, attribute's value, localName, namespace, and sanitizerConfig is false, then continue.
            if (!sanitizer_config_allows_attribute(attribute_local_name, attribute_namespace, value.utf16_view(), local_name, namespace_, *sanitizer_config))
                continue;
        }

        Optional<Utf16FlyString> prefix;
        if (attribute.prefix.length != 0)
            prefix = Utf16FlyString::from_utf16(utf16_view_from_ffi(attribute.prefix));
        DOM::QualifiedName qualified_name { move(attribute_local_name), move(prefix), move(attribute_namespace) };
        // 2. Append attribute to element.
        element->append_attribute(move(qualified_name), move(value));
    }

    // AD-HOC: The muted attribute on media elements is only set if the muted content attribute is present when the element is first created.
    if (element->is_html_media_element() && namespace_ == Namespace::HTML) {
        // https://html.spec.whatwg.org/multipage/media.html#user-interface:attr-media-muted
        // When a media element is created, if the element has a muted content attribute specified, then the muted IDL
        // attribute should be set to true; otherwise, the user agents may set the value to the user's preferred value.
        if (element->has_attribute(HTML::AttributeNames::muted)) {
            auto& media_element = as<HTMLMediaElement>(*element);
            media_element.set_muted(true);
        }
    }

    // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
    // When a media element is created by an HTML parser or XML parser, the user agent must set the element's
    // blocked-on-parser flag to true.
    if (auto* media_element = as_if<HTMLMediaElement>(*element))
        media_element->set_blocked_on_parser();

    // 19. If willExecuteScript is true:
    if (will_execute_script) {
        // 1. Let queue be the result of popping from document's relevant agent's custom element reactions stack.
        //    (This will be the same element queue as was pushed above.)
        auto queue = relevant_similar_origin_window_agent(document).custom_element_reactions_stack.element_queue_stack.take_last();

        // 2. Invoke custom element reactions in queue.
        invoke_custom_element_reactions(queue);

        // 3. If parserDocument is not document, then decrement parserDocument's throw-on-dynamic-markup-insertion
        //    counter.
        if (parser_document != document)
            parser_document->decrement_throw_on_dynamic_markup_insertion_counter({});

        // 4. Decrement document's throw-on-dynamic-markup-insertion counter.
        document->decrement_throw_on_dynamic_markup_insertion_counter({});
    }

    // FIXME: 20. If element has an xmlns attribute in the XMLNS namespace whose value is not exactly the same as the element's namespace, that is a parse error.
    //            Similarly, if element has an xmlns:xlink attribute in the XMLNS namespace whose value is not the XLink Namespace, that is a parse error.

    if (auto* html_element = as_if<HTML::HTMLElement>(*element)) {
        if (html_element->is_form_associated_element() && !html_element->is_form_associated_custom_element()) {
            // 21. If element is a resettable element and not a form-associated custom element, then invoke its reset algorithm.
            //     (This initializes the element's value and checkedness based on the element's attributes.)
            // NB: libweb_rust invokes the reset algorithm, which the class of the element defines in either language, see
            //     Rust/src/html/form_controls.rs.
            if (html_element->is_resettable())
                DOM::RustFFI::rust_html_run_reset_algorithm(html_element);
        }
    }

    // NB: Step 21 (parser form association) is performed by create_element_for_rust_parser().

    // 23. Return element.
    return element;
}

void HTMLParser::schedule_resume_check()
{
    if (m_resume_check_pending)
        return;
    if (!m_parser_pause_flag)
        return;
    m_resume_check_pending = true;
    Platform::EventLoopPlugin::the().deferred_invoke(GC::create_function(GC::Heap::the(), GC::captures(*this), [](HTMLParser& self) {
        self.m_resume_check_pending = false;
        perform_pre_progress_microtask_checkpoint();
        self.resume_after_parser_blocking_script();
    }));
}

// https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-incdata
// Async equivalent of "spin the event loop until ... ready to be parser-executed" from the per-iteration block of the
// "text" insertion mode (steps 4-13). Driven by schedule_resume_check.
void HTMLParser::resume_after_parser_blocking_script()
{
    if (!m_parser_pause_flag)
        return;
    if (m_aborted || m_stop_parsing)
        return;

    // The spec reaches the steps below only from the "text" insertion mode's script end-tag handling, at script-nesting
    // level zero: While the level is nonzero (parser is being re-entered from a running script) that handling instead
    // sets the parser pause flag and yields — leaving the pending script to the outer tree-construction stage. This
    // async continuation is a deferred invocation, and a nested event-loop spin under a running script (sync XHR send)
    // pumps those. So it can fire while a script is still executing; e.g. the one that wrote the pending script with
    // document.write(). Yield the same way: Leave the parser paused, and let whatever ran the script (script end-tag
    // handling, or tail of this method) re-schedule the check once the nesting level is back to zero. Gecko does the
    // same in nsHtml5TreeOpExecutor::RunFlushLoop, which defers through ContinueParsingDocumentAfterCurrentScript while
    // IsScriptExecuting; Blink/WebKit instead assert !IsExecutingScript() in HTMLDocumentParser::NotifyScriptLoaded and
    // in HTMLScriptRunner's executeScriptsWaitingForLoad, since their sync XHR blocks without running tasks.
    if (script_nesting_level() != 0)
        return;

    auto pending = document().pending_parsing_blocking_script();
    if (!pending)
        return;

    // 5. If the parser's Document has a style sheet that is blocking scripts or the script's ready to be
    //    parser-executed is false: spin the event loop until the parser's Document has no style sheet that is blocking
    //    scripts and the script's ready to be parser-executed becomes true.
    // The async equivalent: return without taking the script; schedule_resume_check re-fires this method when the
    // relevant state changes.
    if (m_document->has_a_style_sheet_that_is_blocking_scripts())
        return;
    if (!pending->is_ready_to_be_parser_executed())
        return;

    // 3. Start the speculative HTML parser for this instance of the HTML parser.
    // (Done at the pause point in the corresponding insertion-mode handler, so that speculation runs during the wait.)

    // 4. Block the tokenizer for this instance of the HTML parser, such that the event loop will not run tasks that
    //    invoke the tokenizer.
    // (No-op: pausing is expressed by returning from run() and m_parser_pause_flag, not a tokenizer-level block flag.)

    // 6. If this parser has been aborted in the meantime, return.
    if (m_aborted)
        return;

    // 7. Stop the speculative HTML parser for this instance of the HTML parser.
    stop_the_speculative_html_parser();

    // 8. Unblock the tokenizer for this instance of the HTML parser, such that tasks that invoke the tokenizer can
    //    again be run. (No-op, see step 4.)

    // 9. Let the insertion point be just before the next input character.
    rust_html_tokenizer_update_insertion_point(m_tokenizer);

    // 10. Increment the parser's script nesting level by one (it should be zero before this step, so this sets it to
    //     one).
    VERIFY(script_nesting_level() == 0);
    increment_script_nesting_level();

    // Step 8 unblocked the tokenizer above. Our async "spin the event loop" implementation uses the parser pause flag
    // to yield while waiting for the pending script, so clear it before executing the script. This allows
    // document.write() calls made by the script to synchronously re-enter the parser up to the insertion point.
    m_parser_pause_flag = false;

    // 1. Let the script be the pending parsing-blocking script.
    // 2. Set the pending parsing-blocking script to null.
    // 11. Execute the script element the script.
    document().take_pending_parsing_blocking_script({}).execute_script();

    // 12. Decrement the parser's script nesting level by one.
    decrement_script_nesting_level();

    // If the parser's script nesting level is zero (which it always should be at this point), then set the parser pause
    // flag to false.
    VERIFY(script_nesting_level() == 0);
    m_parser_pause_flag = false;

    // 13. Let the insertion point be undefined again.
    rust_html_tokenizer_undefine_insertion_point(m_tokenizer);

    // The spec's loop would handle the next pending parsing-blocking script before continuing normal tokenization.
    // In this async implementation, pause again and resume when that next script is ready.
    if (document().has_pending_parsing_blocking_script()) {
        m_parser_pause_flag = true;
        schedule_resume_check();
        return;
    }

    // The spec's "While the pending parsing-blocking script is not null" iteration is realized by run() pausing again
    // on the next </script> end tag if the executed script set up a new pending blocking script (e.g. via
    // document.write).
    run();

    // AD-HOC: The spec converts input bytes as the tokenizer consumes them, so a declaration can still re-encode
    //         anything unconsumed. IncrementalDocumentParser pushes decoded characters instead and withholds bytes
    //         whose encoding is still in question while the tokenizer is stopped; this hands them over, and can pause
    //         us again.
    if (!m_parser_pause_flag && m_ready_for_more_input_callback)
        m_ready_for_more_input_callback->function()();

    if (m_parser_pause_flag)
        return;

    invoke_post_parse_action();
}

void HTMLParser::invoke_post_parse_action()
{
    // AD-HOC: A resume from a parser-blocking script also lands here, with the input byte stream still open when more
    //         bytes are on the way. The input retained for a late encoding declaration is only safe to drop once it
    //         closes.
    if (rust_html_tokenizer_is_input_stream_closed(m_tokenizer)) {
        if (auto callback = exchange(m_parsing_complete_callback, nullptr))
            callback->function()();
    }
    if (auto action = exchange(m_post_parse_action, nullptr))
        action();
}

void HTMLParser::increment_script_nesting_level()
{
    ++m_script_nesting_level;
}

void HTMLParser::decrement_script_nesting_level()
{
    VERIFY(m_script_nesting_level);
    --m_script_nesting_level;
}

DOM::Document& HTMLParser::document()
{
    return *m_document;
}

// The whitespace the tree builder drops before the html element.
static constexpr bool is_fragment_whitespace(u32 code_unit)
{
    return code_unit == ' ' || code_unit == '\t' || code_unit == '\n' || code_unit == '\f';
}

static void insert_node_for_parser(DOM::Node& parent, DOM::Node& node, DOM::Node* child);

namespace {

// OPTIMIZATION: Markup repeats some attribute values and texts that are too long for a short string, such as a type, a
//               class or a title that is both the text of a label and the value of an input. Some such strings made
//               from Latin-1 input are kept, and one that holds the same code units is shared instead of allocating
//               another.
class RecentLongStrings {
public:
    template<typename CodeUnit, typename MakeString>
    Utf16String find_or_make(ReadonlySpan<CodeUnit> code_units, MakeString&& make_string)
    {
        if constexpr (sizeof(CodeUnit) == 1) {
            if (code_units.size() > AK::Detail::MAX_SHORT_STRING_BYTE_COUNT) {
                // OPTIMIZATION: The code units of each string are kept beside it, so that a string of another length
                //               is passed over with one compare, and one of the same length is compared without
                //               looking at how the string is stored.
                // OPTIMIZATION: Strings that differ often have the same length and the same start, as the titles and
                //               the identifiers of the items of a list do, so the last code units of each string are
                //               kept beside it as one word, and a string that differs there is passed over without a
                //               look at the rest.
                // OPTIMIZATION: Each string has one slot, picked by a hash of its length and its last code units. So a
                //               string that markup gives once, such as an identifier, takes the place of the string in
                //               its own slot alone, and the strings that markup repeats mostly stay in theirs.
                auto last_code_units = last_code_units_of(code_units);
                auto index = slot_index(last_code_units, code_units.size());
                if (m_last_code_units[index] == last_code_units && m_code_units[index] == code_units)
                    return m_strings[index];
                auto string = make_string();
                m_strings[index] = string;
                auto view = m_strings[index].utf16_view();
                m_code_units[index] = view.has_latin1_storage() ? view.latin1_span() : ReadonlyBytes {};
                // NB: A string that is not stored at one byte per code unit has no code units here, and is never found.
                m_last_code_units[index] = last_code_units;
                return string;
            }
        }
        return make_string();
    }

private:
    static constexpr size_t slot_count_bits = 4;
    static constexpr size_t slot_count = 1 << slot_count_bits;

    // NB: The strings looked up here are longer than a short string, which is at least a word.
    static u64 last_code_units_of(ReadonlyBytes code_units)
    {
        static_assert(AK::Detail::MAX_SHORT_STRING_BYTE_COUNT + 1 >= sizeof(u64));
        u64 last_code_units;
        __builtin_memcpy(&last_code_units, code_units.data() + code_units.size() - sizeof(u64), sizeof(u64));
        return last_code_units;
    }

    static size_t slot_index(u64 last_code_units, size_t length)
    {
        // NB: The top bits of the product depend on every bit of the word.
        return ((last_code_units ^ length) * 0x9E3779B97F4A7C15ull) >> (64 - slot_count_bits);
    }

    Array<Utf16String, slot_count> m_strings;
    Array<u64, slot_count> m_last_code_units {};
    // NB: These point into the strings, which keep them alive. A slot that holds no string yet, or one that is not
    //     stored at one byte per code unit, has no code units, which no string looked up here has.
    Array<ReadonlyBytes, slot_count> m_code_units {};
};

// What the scanner of the fragment fast path made of some markup: the operations that build its nodes. The markup
// has to stay where it is for as long as this is around, since the operations refer to ranges of it.
class ScannedFragment {
    AK_MAKE_NONCOPYABLE(ScannedFragment);

public:
    // Scans input, which gives nothing if it has anything in it that needs the general parser.
    static Optional<ScannedFragment> scan(Utf16View input)
    {
        auto scan = rust_html_fragment_scan(utf16_view_to_ffi(input));
        if (!scan.tape)
            return {};
        return ScannedFragment { input, scan };
    }

    ScannedFragment(ScannedFragment&& other)
        : m_input(other.m_input)
        , m_scan(exchange(other.m_scan, {}))
    {
    }

    ~ScannedFragment()
    {
        if (m_scan.tape)
            rust_html_fragment_tape_release(m_scan.tape);
    }

    // Builds the nodes for parsing in context, and appends the ones without a parent to top_level_nodes.
    void build_into_detached_nodes(DOM::Element& context, GC::RootVector<GC::Ref<DOM::Node>>& top_level_nodes) const
    {
        auto& document = context.document();
        auto registry = look_up_a_custom_element_registry(context);
        // OPTIMIZATION: What the registry gives each element is found once.
        auto new_element_registry = DOM::new_element_registry(document, registry);
        // OPTIMIZATION: Elements with the same attributes share one attribute list, which the document keeps for them.
        auto* shared_element_data_cache = document.shared_element_data_cache_for_parser();
        GC::RootVector<GC::Ref<DOM::Node>, 32> parents;
        // OPTIMIZATION: Each parent is an element made here, which takes any child and is not connected, and each node is
        //               new and has no parent or children yet, so the node is linked without checking those, and
        //               without the steps of linking it that can do nothing for a tree no one has seen. Inserting the
        //               top-level nodes runs the insertion steps for every node.
        auto append = [&](GC::Ref<DOM::Node> node) {
            if (parents.is_empty())
                top_level_nodes.append(node);
            else
                DOM::RustFFI::rust_dom_append_new_child_for_parser(parents.last().ptr(), node.ptr());
        };

        auto& whitespace_strings = newline_then_spaces_strings();
        RecentLongStrings recent_long_strings;

        // OPTIMIZATION: Markup repeats a few tag names, so the element interface for each one is found once. The scanner
        //               numbers the tag names of the fragment, and an element is made from the interface with the
        //               number of its tag name.
        ReadonlySpan<size_t> tag_names { m_scan.tag_names, m_scan.tag_name_count };
        Vector<Optional<DOM::HTMLElementInterface>, 8> tag_interfaces;
        tag_interfaces.ensure_capacity(tag_names.size());
        for (auto raw_name : tag_names) {
            auto local_name = Utf16FlyString::from_raw(raw_name);
            // NB: The scanner takes no custom element names, which all hold a hyphen. One that it took regardless would
            //     get its definition looked up.
            Optional<DOM::HTMLElementInterface> interface;
            if (!local_name.view().contains('-'))
                interface = DOM::html_element_interface_for(local_name);
            tag_interfaces.unchecked_append(move(interface));
        }
        auto create_element = [&](u8 tag_slot) -> GC::Ref<DOM::Element> {
            auto const& interface = tag_interfaces[tag_slot];
            if (!interface.has_value())
                return MUST(DOM::create_element(document, Utf16FlyString::from_raw(tag_names[tag_slot]), Namespace::HTML, {}, {}, false, registry));
            return DOM::create_uncustomized_html_element(document, *interface, new_element_registry);
        };
        // OPTIMIZATION: Markup repeats a few attribute names too, so the qualified name of each one is found once.
        struct KnownAttributeName {
            size_t known_name;
            u32 name_start;
            u32 name_length;
            DOM::QualifiedName qualified_name;
        };
        Vector<KnownAttributeName, 8> known_attribute_names;
        Vector<DOM::QualifiedName, 4> unknown_attribute_names;
        // NB: The parts of the name given back live until unknown_attribute_names is cleared.
        auto qualified_attribute_name = [&](RustFfiHtmlFragmentAttribute const& attribute) -> DOM::QualifiedName::Impl* {
            for (auto const& known : known_attribute_names) {
                if (attribute.known_name != 0 ? known.known_name == attribute.known_name : (known.known_name == 0 && names_are_equal(known.name_start, known.name_length, attribute.name_start, attribute.name_length)))
                    return const_cast<DOM::QualifiedName::Impl*>(known.qualified_name.identity());
            }
            DOM::QualifiedName qualified_name { attribute_name(attribute), {}, {} };
            auto* parts = const_cast<DOM::QualifiedName::Impl*>(qualified_name.identity());
            // NB: Markup with more names than this is rare, and its other names are found for each attribute.
            if (known_attribute_names.size() < 16)
                known_attribute_names.append({ attribute.known_name, attribute.name_start, attribute.name_length, move(qualified_name) });
            else
                unknown_attribute_names.append(move(qualified_name));
            return parts;
        };
        Vector<DOM::QualifiedName::Impl*, 8> attribute_names;
        Vector<size_t, 8> attribute_values;

        ReadonlySpan<RustFfiHtmlFragmentOperation> operations { m_scan.operations, m_scan.operation_count };
        ReadonlySpan<RustFfiHtmlFragmentAttribute> attributes { m_scan.attributes, m_scan.attribute_count };
        for (auto const& operation : operations) {
            switch (operation.kind) {
            case RustFfiHtmlFragmentOperationKind::OpenElement:
            case RustFfiHtmlFragmentOperationKind::AppendVoidElement: {
                auto element = create_element(operation.tag_slot);
                if (operation.length > 0) {
                    // OPTIMIZATION: An input element leaves the steps for its checked and value attributes to the reset
                    //               algorithm, which runs below. The scanner only takes the Text and Checkbox states.
                    auto* input_element = as_if<HTMLInputElement>(*element);
                    if (input_element)
                        input_element->set_parser_is_appending_attributes(HTMLInputElement::ParserIsAppendingAttributes::Yes);
                    attribute_names.clear_with_capacity();
                    attribute_values.clear_with_capacity();
                    for (auto const& attribute : attributes.slice(operation.start, operation.length)) {
                        auto is_ascii = attribute.value_is_ascii ? IsKnownToBeASCII::Yes : IsKnownToBeASCII::No;
                        auto value = with_code_units(attribute.value_start, attribute.value_length, [&](auto code_units) {
                            return recent_long_strings.find_or_make(code_units, [&] { return utf16_string_from_span(code_units, is_ascii); });
                        });
                        attribute_names.append(qualified_attribute_name(attribute));
                        attribute_values.append(move(value).into_raw());
                    }
                    // OPTIMIZATION: The element is new and has no parent yet, and no script runs until it is inserted,
                    //               so the steps for the change that can do nothing for it are left out. All of its
                    //               attributes are appended in one call, which makes its list with room for them at
                    //               once. The names are held here for the call.
                    DOM::RustFFI::rust_dom_append_attributes_to_new_element(element.ptr(), attribute_names.data(), attribute_values.data(), attribute_values.size(), shared_element_data_cache);
                    unknown_attribute_names.clear_with_capacity();
                    if (input_element)
                        input_element->set_parser_is_appending_attributes(HTMLInputElement::ParserIsAppendingAttributes::No);
                }
                auto& html_element = as<HTMLElement>(*element);
                // OPTIMIZATION: The element is new, not connected and not styled, so the reset skips the steps that
                //               can do nothing for it.
                if (html_element.is_form_associated_element() && html_element.is_resettable())
                    DOM::RustFFI::rust_html_run_reset_algorithm_of_new_element(&html_element);
                append(element);
                if (operation.kind == RustFfiHtmlFragmentOperationKind::OpenElement)
                    parents.append(element);
                break;
            }
            case RustFfiHtmlFragmentOperationKind::CloseElement:
                parents.take_last();
                break;
            case RustFfiHtmlFragmentOperationKind::AppendText: {
                auto data = [&]() -> Utf16String {
                    // NB: The scanner marks a run of a newline followed by spaces, so the text is not compared with one
                    //     here.
                    if (operation.is_newline_then_spaces && operation.length > 1 && operation.length < newline_then_spaces_table_size)
                        return newline_then_spaces_string(whitespace_strings, operation.length);
                    auto is_ascii = operation.is_ascii ? IsKnownToBeASCII::Yes : IsKnownToBeASCII::No;
                    return with_code_units(operation.start, operation.length, [&](auto code_units) {
                        return recent_long_strings.find_or_make(code_units, [&] { return utf16_string_from_span(code_units, is_ascii); });
                    });
                }();
                // OPTIMIZATION: Text in an element is made and appended to it in one call.
                if (parents.is_empty())
                    top_level_nodes.append(DOM::Text::create(document, move(data)));
                else
                    DOM::RustFFI::rust_dom_append_new_text_for_parser(parents.last().ptr(), move(data).into_raw());
                break;
            }
            }
        }
    }

private:
    ScannedFragment(Utf16View input, RustFfiHtmlFragmentScan scan)
        : m_input(input)
        , m_scan(scan)
    {
    }

    template<typename Callback>
    Utf16String with_code_units(size_t start, size_t length, Callback&& callback) const
    {
        if (m_input.has_latin1_storage())
            return callback(m_input.latin1_span().slice(start, length));
        return callback(m_input.utf16_span().slice(start, length));
    }

    bool names_are_equal(size_t first_start, size_t first_length, size_t second_start, size_t second_length) const
    {
        if (first_length != second_length)
            return false;
        if (m_input.has_latin1_storage())
            return m_input.latin1_span().slice(first_start, first_length) == m_input.latin1_span().slice(second_start, second_length);
        return m_input.utf16_span().slice(first_start, first_length) == m_input.utf16_span().slice(second_start, second_length);
    }

    Utf16FlyString attribute_name(RustFfiHtmlFragmentAttribute const& attribute) const
    {
        if (attribute.known_name)
            return Utf16FlyString::from_raw(attribute.known_name);
        // NB: The scanner only takes names of lowercase ASCII letters, digits and hyphens.
        if (m_input.has_latin1_storage()) {
            auto name = m_input.latin1_span().slice(attribute.name_start, attribute.name_length);
            return Utf16FlyString::from_utf8_without_validation({ name.data(), name.size() });
        }
        auto name = m_input.utf16_span().slice(attribute.name_start, attribute.name_length);
        return Utf16FlyString::from_utf16({ name.data(), name.size() });
    }

    Utf16View m_input;
    RustFfiHtmlFragmentScan m_scan;
};

}

static bool can_parse_fragment_fast_in_context(DOM::Element const& context)
{
    if (context.namespace_uri() != Namespace::HTML || context.document().is_xml_document())
        return false;
    if (!context.local_name().is_one_of(TagNames::body, TagNames::div, TagNames::span, TagNames::ul, TagNames::ol,
            TagNames::li, TagNames::footer, TagNames::button, TagNames::label, TagNames::p))
        return false;
    return !context.first_ancestor_of_type<HTMLFormElement>();
}

bool HTMLParser::try_parse_html_fragment_fast_into_detached_nodes(DOM::Element& context, Utf16View input, GC::RootVector<GC::Ref<DOM::Node>>& top_level_nodes)
{
    // OPTIMIZATION: Scan the markup for a restricted in-body grammar before allocating or exposing any DOM nodes. The
    //               scan writes down the nodes to make, which are then constructed directly from ranges of the input,
    //               bypassing tokenization and tree building. All unsupported syntax falls back without side effects,
    //               including custom elements and foreign content.
    //               Like Blink and WebKit, only link the nodes below each top-level node without running the insertion
    //               steps. The caller inserts the top-level nodes, which runs the insertion steps for every node once.
    //               Nothing can observe the skipped steps: the nodes are new, so no script, observer, live range or
    //               collection can reach them, and the children changed steps of a new element have nothing to update.
    VERIFY(top_level_nodes.is_empty());
    if (!can_parse_fragment_fast_in_context(context))
        return false;
    auto fragment = ScannedFragment::scan(input);
    if (!fragment.has_value())
        return false;
    fragment->build_into_detached_nodes(context, top_level_nodes);
    return true;
}

bool HTMLParser::try_parse_document_fast(DOM::Document& document, Utf16View input)
{
    // OPTIMIZATION: Markup without a doctype whose content is in the fragment fast path's subset of in-body markup,
    //               such as a template given to DOMParser, gets the same document as from the tree builder: the
    //               document is in quirks mode, leading whitespace is dropped, and an html element holds an empty head
    //               and a body with the content. Like innerHTML's fast path, the nodes below each top-level node of the
    //               content are linked without the insertion steps, which inserting that node into the body then runs
    //               for its whole subtree. No parser is created, so the input is not copied into a tokenizer that
    //               would keep it for as long as the document keeps its parser.
    //               Nothing can observe the difference, since no script runs while the document is parsed.
    if (document.has_children() || document.parser_cannot_change_the_mode() || document.is_xml_document())
        return false;

    // NB: The tree builder drops whitespace before the html element, and leaves carriage returns to the scanner,
    //     which rejects them.
    size_t content_start = 0;
    while (content_start < input.length_in_code_units() && is_fragment_whitespace(input.code_unit_at(content_start)))
        ++content_start;
    auto content = input.substring_view(content_start);

    auto scanned_content = ScannedFragment::scan(content);
    if (!scanned_content.has_value())
        return false;

    // NB: These are what creating the parser for a decoded string and running it would have set.
    document.set_encoding("UTF-8"_utf16);
    document.set_source(Utf16String::from_utf16(input));
    document.set_quirks_mode(DOM::QuirksMode::Yes);

    auto registry = look_up_a_custom_element_registry(document);
    auto create_html_element = [&](Utf16FlyString const& local_name) {
        return MUST(DOM::create_element(document, local_name, Namespace::HTML, {}, {}, false, registry));
    };
    auto html = create_html_element(TagNames::html);
    insert_node_for_parser(document, html, nullptr);
    insert_node_for_parser(html, create_html_element(TagNames::head), nullptr);
    auto body = create_html_element(TagNames::body);
    insert_node_for_parser(html, body, nullptr);
    VERIFY(can_parse_fragment_fast_in_context(body));

    GC::RootVector<GC::Ref<DOM::Node>> body_children;
    scanned_content->build_into_detached_nodes(*body, body_children);
    for (auto child : body_children)
        insert_node_for_parser(body, child, nullptr);

    the_end(document, parserless_completion_token(document));
    return true;
}

GC::Ptr<DOM::DocumentFragment> HTMLParser::try_parse_html_fragment_fast(DOM::Element& context, Utf16View input)
{
    GC::RootVector<GC::Ref<DOM::Node>> top_level_nodes;
    if (!try_parse_html_fragment_fast_into_detached_nodes(context, input, top_level_nodes))
        return nullptr;
    auto fragment = DOM::DocumentFragment::create(context.document());
    for (auto node : top_level_nodes)
        fragment->parser_append_child(node);
    return fragment;
}

// https://html.spec.whatwg.org/multipage/parsing.html#parsing-html-fragments
WebIDL::ExceptionOr<GC::Ref<DOM::DocumentFragment>> HTMLParser::parse_html_fragment(Variant<GC::Ref<DOM::Element>, GC::Ref<DOM::DocumentFragment>> target, Utf16View input, AllowDeclarativeShadowRoots allow_declarative_shadow_roots, ParserScriptingMode scripting_mode, FragmentFastPath fast_path, SanitizerConfiguration const* configuration)
{
    // 1. Assert: scriptingMode is either Inert or Fragment.
    VERIFY(scripting_mode == HTML::ParserScriptingMode::Inert || scripting_mode == HTML::ParserScriptingMode::Fragment);

    // 2. Let context be target if target is an Element; otherwise target's host.
    DOM::Element* context = target.has<GC::Ref<DOM::Element>>()
        ? target.get<GC::Ref<DOM::Element>>().ptr()
        : target.get<GC::Ref<DOM::DocumentFragment>>()->host();

    // 3. Assert: context is non-null.
    VERIFY(context);

    // OPTIMIZATION: A validated subset of in-body fragments can be constructed directly from input spans.
    // NB: The fast path does not sanitize, so it is never used with a sanitizer configuration.
    if (fast_path == FragmentFastPath::Allow && !configuration && target.has<GC::Ref<DOM::Element>>()) {
        if (auto fragment = try_parse_html_fragment_fast(*context, input))
            return GC::Ref { *fragment };
    }

    // 4. Let document be a Document node whose type is "html".
    // 5. Let contextDocument be context's node document.
    auto& context_document = context->document();

    // OPTIMIZATION: Without a sanitizer configuration, the parser uses the context document directly, see below.
    //               When sanitizing, the nodes are created in a new document instead, so that elements that the
    //               sanitizer removes are never created in the context document, where their creation could have
    //               side effects.
    GC::Ref<DOM::Document> document = context_document;
    if (configuration) {
        document = DOM::Document::create_for_fragment_parsing(context_document.page(), context_document.relevant_global_event_target());
        document->set_document_type(DOM::Document::Type::HTML);

        // 6. If contextDocument is in quirks mode, then set document's mode to "quirks".
        // 7. Otherwise, if contextDocument is in limited-quirks mode, then set document's mode to "limited-quirks".
        document->set_quirks_mode(context_document.mode());
    }

    // 8. If contextDocument's scripting is disabled, then set scriptingMode to Disabled.
    if (context_document.is_scripting_disabled())
        scripting_mode = HTML::ParserScriptingMode::Disabled;

    // 9. Create a new HTML parser whose parser sanitizer configuration is configuration, allow declarative shadow
    //    roots is allowDeclarativeShadowRoots, scripting mode is scriptingMode, and fragment context element is
    //    context, and associate it with document.
    // NB: The parser sanitizer configuration is set below, once the Rust parser state has been initialized.
    // OPTIMIZATION: Without a sanitizer configuration, use the context document directly while keeping the parser
    //               detached from its document parser state. The detached root below supplies the temporary
    //               tree-builder state, while all output nodes are created for their final document. This avoids
    //               initializing a complete Document for every fragment.
    auto parser = GC::Heap::the().allocate<HTMLParser>(*document, scripting_mode, input, FragmentParser::Yes);
    parser->set_allow_declarative_shadow_roots(allow_declarative_shadow_roots);
    parser->m_context_element = context;

    // 10. Set the state of the HTML parser's tokenization stage as follows, switching on context:
    // NB: The Rust parser does this when it begins the fragment, see below.

    auto target_node = target.visit([](auto node) -> GC::Ref<DOM::Node> { return node; });

    // 11. Let root be the result of creating an element given document, "html", the HTML namespace, null, null, false,
    //     and the result of looking up a custom element registry given target.
    auto root_registry = look_up_a_custom_element_registry(target_node);
    auto root = MUST(DOM::create_element(*document, HTML::TagNames::html, Namespace::HTML, {}, {}, false, root_registry));

    // 12. Append root to document.
    // OPTIMIZATION: Keep the root detached. It is only a sentinel for the tree builder, whose root insertions are
    //               redirected to the output fragment.

    // 13. Set up the HTML parser's stack of open elements so that it contains just the single element root.
    // 14. Let fragment be the result of creating a document fragment given document if configuration is non-null;
    //     otherwise target's node document.
    auto fragment = DOM::DocumentFragment::create(configuration ? *document : target_node->document());

    // 15. Set the parser's insertion target redirection map[root] to (fragment, null).
    // NB: m_root_insertion_target represents the root entry of the insertion target redirection map.
    parser->m_root_insertion_target = fragment;

    // 16. If context is a template element, then push "in template" onto the stack of template insertion modes so that
    //     it is the new current template insertion mode.
    // 17. Create a start tag token whose name is the local name of context and whose attributes are the attributes of context.
    //     Let this start tag token be the start tag token of context; e.g. for the purposes of determining if it is an
    //     HTML integration point.
    // 18. Reset the parser's insertion mode appropriately.
    // NB: The parser will reference its fragment context element as part of that algorithm.

    // 19. Set the HTML parser's form element pointer to the nearest node to context that is a form element
    //     (going straight up the ancestor chain, and including the element itself, if it is a form element), if any.
    //     (If there is no such form element, the form element pointer keeps its initial value, null.)
    parser->m_form_element = as_if<HTMLFormElement>(context);
    if (!parser->m_form_element)
        parser->m_form_element = context->first_ancestor_of_type<HTMLFormElement>();

    auto context_namespace = context->namespace_uri();
    auto context_namespace_ffi = namespace_to_html_parser_ffi(context_namespace);
    Vector<u16> context_namespace_uri;
    if (context_namespace_ffi == RustFfiHtmlNamespace::Other && context_namespace.has_value()) {
        context_namespace_uri = utf16_code_units_for_ffi(context_namespace->view());
    }
    Vector<RustFfiHtmlParserContextAttribute> context_attributes;
    Vector<Vector<u16>> attribute_prefixes;
    Vector<Vector<u16>> attribute_values;
    if (auto attributes = context->attributes()) {
        context_attributes.ensure_capacity(attributes->length());
        attribute_prefixes.ensure_capacity(attributes->length());
        attribute_values.ensure_capacity(attributes->length());
        for (size_t i = 0; i < attributes->length(); ++i) {
            auto attribute = attributes->item(i);
            auto attribute_value = attribute->value();
            attribute_values.unchecked_append(utf16_code_units_for_ffi(attribute_value));
            auto const& value = attribute_values.last();
            Vector<u16> const* prefix = nullptr;
            if (attribute->prefix().has_value()) {
                attribute_prefixes.unchecked_append(utf16_code_units_for_ffi(attribute->prefix()->view()));
                prefix = &attribute_prefixes.last();
            }
            context_attributes.unchecked_append(RustFfiHtmlParserContextAttribute {
                attribute->local_name().raw_identity(),
                prefix ? prefix->data() : nullptr,
                prefix ? prefix->size() : 0,
                attribute_namespace_to_html_parser_ffi(attribute->namespace_uri()),
                value.data(),
                value.size(),
            });
        }
    }
    rust_html_parser_begin_fragment(
        parser->m_rust_parser,
        parser->m_tokenizer,
        scripting_mode == HTML::ParserScriptingMode::Disabled,
        reinterpret_cast<size_t>(root.ptr()),
        reinterpret_cast<size_t>(fragment.ptr()),
        reinterpret_cast<size_t>(context),
        context_namespace_ffi,
        context_namespace_uri.data(),
        context_namespace_uri.size(),
        context->local_name().raw_identity(),
        context_attributes.data(),
        context_attributes.size(),
        quirks_mode_to_html_parser_ffi(context_document.mode()),
        allow_declarative_shadow_roots == AllowDeclarativeShadowRoots::Yes,
        parser->m_form_element ? reinterpret_cast<size_t>(parser->m_form_element.ptr()) : 0);

    // NB: The parser sanitizer configuration is set after the Rust parser state has been initialized for the fragment.
    if (configuration)
        parser->set_sanitizer_configuration(*configuration);

    // 20. Place the input into the input stream for the HTML parser just created. The encoding confidence is irrelevant.
    // NB: The input was supplied when constructing the parser above.
    // 21. Start the HTML parser and let it run until it has consumed all the characters just inserted into the input stream.
    parser->run_until_completion();

    // 22. Adopt fragment into target's node document.
    // NB: Without a sanitizer configuration, the fragment is already in the target's node document.
    if (configuration)
        target_node->document().adopt_node_steps(fragment);

    // 23. Return fragment.
    return fragment;
}

GC::Ref<HTMLParser> HTMLParser::create_for_scripting(DOM::Document& document)
{
    auto scripting_mode = document.is_scripting_enabled() ? ParserScriptingMode::Normal : ParserScriptingMode::Disabled;
    return GC::Heap::the().allocate<HTMLParser>(document, scripting_mode, ScriptCreatedParser::Yes, EncodingConfidence::Irrelevant);
}

GC::Ref<HTMLParser> HTMLParser::create_with_open_input_stream(DOM::Document& document, EncodingConfidence encoding_confidence)
{
    auto scripting_mode = document.is_scripting_enabled() ? ParserScriptingMode::Normal : ParserScriptingMode::Disabled;
    return GC::Heap::the().allocate<HTMLParser>(document, scripting_mode, ScriptCreatedParser::No, encoding_confidence);
}

GC::Ref<HTMLParser> HTMLParser::create_with_uncertain_encoding(DOM::Document& document, ReadonlyBytes input, Optional<MimeSniff::MimeType> maybe_mime_type)
{
    auto scripting_mode = document.is_scripting_enabled() ? ParserScriptingMode::Normal : ParserScriptingMode::Disabled;

    if (document.has_encoding())
        return GC::Heap::the().allocate<HTMLParser>(document, scripting_mode, input, document.encoding().value().to_byte_string(), EncodingConfidence::Certain);

    auto [encoding, confidence] = run_encoding_sniffing_algorithm(document, input, maybe_mime_type);
    dbgln_if(HTML_PARSER_DEBUG, "The encoding sniffing algorithm returned encoding '{}'", encoding);
    return GC::Heap::the().allocate<HTMLParser>(document, scripting_mode, input, encoding, confidence);
}

GC::Ref<HTMLParser> HTMLParser::create_from_byte_string(DOM::Document& document, StringView input, ParserScriptingMode scripting_mode, StringView encoding)
{
    return GC::Heap::the().allocate<HTMLParser>(document, scripting_mode, input, encoding, EncodingConfidence::Certain);
}

GC::Ref<HTMLParser> HTMLParser::create_for_decoded_string(DOM::Document& document, Utf16View input, ParserScriptingMode scripting_mode, Utf16View encoding)
{
    return GC::Heap::the().allocate<HTMLParser>(document, scripting_mode, input, encoding, EncodingConfidence::Irrelevant);
}

// https://html.spec.whatwg.org/multipage/parsing.html#html-fragment-serialisation-algorithm
// NB: libweb_rust runs the algorithm, see Rust/src/dom/html_serialization.rs.
Utf16String HTMLParser::serialize_html_fragment(DOM::Node const& node, SerializableShadowRoots serializable_shadow_roots, ReadonlySpan<GC::Ref<DOM::ShadowRoot>> shadow_roots, DOM::FragmentSerializationMode fragment_serialization_mode)
{
    static_assert(sizeof(GC::Ref<DOM::ShadowRoot>) == sizeof(DOM::Node*));
    auto markup = DOM::RustFFI::rust_dom_html_fragment_serialization(&node, serializable_shadow_roots == SerializableShadowRoots::Yes,
        const_cast<DOM::Node const**>(reinterpret_cast<DOM::Node const* const*>(shadow_roots.data())), shadow_roots.size(), fragment_serialization_mode == DOM::FragmentSerializationMode::Outer);
    return Utf16String::adopt_raw(markup);
}

template<typename Callback>
static decltype(auto) with_view_code_units(Utf16View string, Callback callback)
{
    if (string.has_latin1_storage())
        return callback(string.latin1_span().data(), nullptr, string.length_in_code_units());
    return callback(nullptr, reinterpret_cast<u16 const*>(string.utf16_span().data()), string.length_in_code_units());
}

// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-dimension-values
// NB: libweb_rust runs the algorithm, see Rust/src/html/microsyntaxes.rs.
RefPtr<CSS::StyleValue const> parse_dimension_value(Utf16View input, double& unclamped_value)
{
    bool is_percentage = false;
    double value = 0;
    auto parsed = with_view_code_units(input, [&](u8 const* latin1, u16 const* utf16, size_t length) {
        return DOM::RustFFI::rust_html_parse_dimension_value(latin1, utf16, length, &is_percentage, &value, &unclamped_value);
    });
    if (!parsed)
        return nullptr;
    if (is_percentage)
        return CSS::PercentageStyleValue::create(CSS::Percentage(value));
    return CSS::LengthStyleValue::create(CSS::Length::make_px(value));
}

// https://html.spec.whatwg.org/multipage/common-microsyntaxes.html#rules-for-parsing-a-legacy-colour-value
// NB: libweb_rust runs the algorithm, see Rust/src/html/microsyntaxes.rs.
Optional<Color> parse_legacy_color_value(Utf16View string)
{
    u32 argb = 0;
    auto parsed = with_view_code_units(string, [&](u8 const* latin1, u16 const* utf16, size_t length) {
        return DOM::RustFFI::rust_html_parse_legacy_color_value(latin1, utf16, length, &argb);
    });
    if (!parsed)
        return {};
    return Color::from_bgra(argb);
}

// https://html.spec.whatwg.org/multipage/parsing.html#start-the-speculative-html-parser
void HTMLParser::start_the_speculative_html_parser()
{
    // 1. Optionally, return.
    // NOTE: We do not opt out.

    // 2. If parser's active speculative HTML parser is not null, then stop the speculative HTML parser for parser.
    if (m_active_speculative_html_parser)
        stop_the_speculative_html_parser();

    // 3. Let speculativeParser be a new speculative HTML parser, with the same state as parser.
    // OPTIMIZATION: The spec says user agents can restart speculative parsing more efficiently, as long as the end
    //               result is equivalent. So, while this parser hasn't got past where the last speculative parser
    //               stopped, the new one goes on from there rather than scanning the input up to there again. That
    //               keeps a document with many parser-blocking scripts from being scanned once for each of them.
    if (!m_speculative_html_parser)
        m_speculative_html_parser = SpeculativeHTMLParser::create(*m_document, m_scripting_mode);
    auto speculative_parser = m_speculative_html_parser;
    speculative_parser->take_unscanned_input(m_tokenizer, m_document->base_url());

    // 4. Let speculativeDoc be a new isomorphic representation of parser's Document, where all elements are instead
    //    speculative mock elements. Let speculativeParser parse into speculativeDoc.
    // NOTE: The Rust preload scanner emits speculative fetch candidates directly, so we do not materialize a
    // speculativeDoc tree or speculative mock elements.

    // 5. Set parser's active speculative HTML parser to speculativeParser.
    m_active_speculative_html_parser = speculative_parser;

    // 6. In parallel, run speculativeParser until it is stopped or until it reaches the end of its input stream.
    speculative_parser->run();
}

// https://html.spec.whatwg.org/multipage/parsing.html#stop-the-speculative-html-parser
void HTMLParser::stop_the_speculative_html_parser()
{
    // 1. Let speculativeParser be parser's active speculative HTML parser.
    auto speculative_parser = m_active_speculative_html_parser;

    // 2. If speculativeParser is null, then return.
    if (!speculative_parser)
        return;

    // 3. Throw away any pending content in speculativeParser's input stream, and discard any future content that would
    //    have been added to it.
    speculative_parser->stop();

    // 4. Set parser's active speculative HTML parser to null.
    m_active_speculative_html_parser = nullptr;
}

// https://html.spec.whatwg.org/multipage/parsing.html#abort-a-parser
void HTMLParser::abort(UpdateReadiness update_readiness)
{
    // 1. Assert: the parser's aborted is false.
    VERIFY(!m_aborted);

    // 2. Set the parser's aborted to true.
    m_aborted = true;

    // 3. Throw away any pending content in the input stream, and discard any future content that would have been added to it.
    rust_html_tokenizer_abort(m_tokenizer);

    // 4. Stop the speculative HTML parser for this HTML parser.
    stop_the_speculative_html_parser();
    discard_speculative_preloads(*m_document);

    // FIXME: 5. Flush pending text.

    // FIXME: 6. If the parser's fragment context element is non-null (fragment case):
    //           1. For each script element script of the stack of open elements, set script's already started to true,
    //              its parser document to null, and its intended document to null.
    //           2. If the parser's Document's pending parsing-blocking script is non-null, then unblock rendering on
    //              it, and set the parser's Document's pending parsing-blocking script to null.
    //           3. For each script of the parser's Document's list of scripts that will execute when the document has
    //              finished parsing, unblock rendering on script.

    // 7. If updateReadiness is true, then update the current document readiness to "interactive".
    if (update_readiness == UpdateReadiness::Yes)
        m_document->update_readiness(DocumentReadyState::Interactive);

    // 8. Repeatedly pop the current node off the stack of open elements until it is empty.
    pop_all_open_elements();

    // 9. If updateReadiness is true, then update the current document readiness to "complete".
    if (update_readiness == UpdateReadiness::Yes)
        m_document->update_readiness(DocumentReadyState::Complete);

    // NB: Run Job delays the service worker jobs of a document until it has dispatched DOMContentLoaded, which the
    //     document of an aborted parser does not do.
    if (m_document->has_service_worker_jobs_waiting_for_dom_content_loaded())
        m_document->page().client().page_did_dispatch_dom_content_loaded_for_service_worker_jobs(HTML::relevant_settings_object(*m_document).id);
}

extern "C" void ladybird_html_parser_log_parse_error(void* parser, u8 const* message_ptr, size_t message_len)
{
    (void)parser_from_html_parser_ffi(parser);
    dbgln_if(HTML_PARSER_DEBUG, "Rust parser parse error: {}", ffi_string_view(message_ptr, message_len));
}

extern "C" void ladybird_html_parser_stop_parsing(void* parser)
{
    parser_from_html_parser_ffi(parser).stop_parsing_from_rust_parser();
}

extern "C" bool ladybird_html_parser_parse_errors_enabled()
{
    return HTML_PARSER_DEBUG;
}

extern "C" void ladybird_html_parser_visit_node(void* visitor, size_t node)
{
    if (node == 0)
        return;
    static_cast<GC::Cell::Visitor*>(visitor)->visit(node_from_html_parser_ffi(node));
}

static Optional<Utf16FlyString> namespace_from_html_parser_ffi(RustFfiHtmlNamespace namespace_, u16 const* namespace_uri_ptr, size_t namespace_uri_len)
{
    switch (namespace_) {
    case RustFfiHtmlNamespace::Html:
        return Namespace::HTML;
    case RustFfiHtmlNamespace::MathMl:
        return Namespace::MathML;
    case RustFfiHtmlNamespace::Svg:
        return Namespace::SVG;
    case RustFfiHtmlNamespace::Other:
        if (namespace_uri_len == 0)
            return {};
        return utf16_fly_string_from_ffi(namespace_uri_ptr, namespace_uri_len);
    }
    VERIFY_NOT_REACHED();
}

static Optional<Utf16FlyString> attribute_namespace_from_html_parser_ffi(RustFfiHtmlAttributeNamespace namespace_)
{
    switch (namespace_) {
    case RustFfiHtmlAttributeNamespace::None:
        return {};
    case RustFfiHtmlAttributeNamespace::XLink:
        return Namespace::XLink;
    case RustFfiHtmlAttributeNamespace::Xml:
        return Namespace::XML;
    case RustFfiHtmlAttributeNamespace::Xmlns:
        return Namespace::XMLNS;
    case RustFfiHtmlAttributeNamespace::Other:
        // Only fragment context attributes use this sentinel; parser-created attributes do not cross this path with
        // arbitrary namespace URIs.
        VERIFY_NOT_REACHED();
    }
    VERIFY_NOT_REACHED();
}

static RustFfiHtmlAttributeNamespace attribute_namespace_to_html_parser_ffi(Optional<Utf16FlyString> const& namespace_)
{
    if (namespace_ == Namespace::XLink)
        return RustFfiHtmlAttributeNamespace::XLink;
    if (namespace_ == Namespace::XML)
        return RustFfiHtmlAttributeNamespace::Xml;
    if (namespace_ == Namespace::XMLNS)
        return RustFfiHtmlAttributeNamespace::Xmlns;
    if (namespace_.has_value())
        return RustFfiHtmlAttributeNamespace::Other;
    return RustFfiHtmlAttributeNamespace::None;
}

static RustFfiHtmlNamespace namespace_to_html_parser_ffi(Optional<Utf16FlyString> const& namespace_)
{
    if (!namespace_.has_value())
        return RustFfiHtmlNamespace::Other;
    if (namespace_ == Namespace::HTML)
        return RustFfiHtmlNamespace::Html;
    if (namespace_ == Namespace::MathML)
        return RustFfiHtmlNamespace::MathMl;
    if (namespace_ == Namespace::SVG)
        return RustFfiHtmlNamespace::Svg;
    return RustFfiHtmlNamespace::Other;
}

static DOM::QuirksMode quirks_mode_from_html_parser_ffi(RustFfiHtmlQuirksMode mode)
{
    switch (mode) {
    case RustFfiHtmlQuirksMode::No:
        return DOM::QuirksMode::No;
    case RustFfiHtmlQuirksMode::Limited:
        return DOM::QuirksMode::Limited;
    case RustFfiHtmlQuirksMode::Yes:
        return DOM::QuirksMode::Yes;
    }
    VERIFY_NOT_REACHED();
}

static RustFfiHtmlQuirksMode quirks_mode_to_html_parser_ffi(DOM::QuirksMode mode)
{
    switch (mode) {
    case DOM::QuirksMode::No:
        return RustFfiHtmlQuirksMode::No;
    case DOM::QuirksMode::Limited:
        return RustFfiHtmlQuirksMode::Limited;
    case DOM::QuirksMode::Yes:
        return RustFfiHtmlQuirksMode::Yes;
    }
    VERIFY_NOT_REACHED();
}

static HTMLParser& parser_from_html_parser_ffi(void* parser)
{
    VERIFY(parser);
    return *reinterpret_cast<HTMLParser*>(parser);
}

static DOM::Node& node_from_html_parser_ffi(size_t node)
{
    VERIFY(node);
    return *reinterpret_cast<DOM::Node*>(node);
}

struct NodeAndOffset {
    GC::Ref<DOM::Node> node;
    size_t offset;

    static constexpr auto append_child_offset = NumericLimits<decltype(offset)>::max();

    bool should_append() const
    {
        return offset == append_child_offset;
    }

    DOM::Node* child_at_offset() const
    {
        if (should_append())
            return nullptr;

        VERIFY(offset <= node->child_count());
        return node->child_at_index(offset);
    }

    DOM::Node* previous_child() const
    {
        if (should_append())
            return node->last_child();
        if (offset == 0)
            return nullptr;
        return node->child_at_index(offset - 1);
    }
};

static void insert_node_for_parser(DOM::Node& parent, DOM::Node& node, DOM::Node* child)
{
    HTMLOrSVGScriptElement::ParserChildrenChangeScope script_children_change { parent };
    if (!parent.is_tracked_by_style_engine()) {
        parent.parser_insert_before(node, child);
        return;
    }
    if (child) {
        parent.insert_before(node, child, false);
    } else {
        MUST(parent.append_child(node));
    }
}

static NodeAndOffset node_and_offset_from_html_parser_ffi(size_t node, size_t offset)
{
    auto& dom_node = node_from_html_parser_ffi(node);
    VERIFY(offset == NodeAndOffset::append_child_offset || offset <= dom_node.child_count());
    return { dom_node, offset };
}

extern "C" size_t ladybird_html_parser_document_node(void* parser)
{
    return reinterpret_cast<size_t>(&parser_from_html_parser_ffi(parser).document());
}

extern "C" size_t ladybird_html_parser_document_html_element(void* parser)
{
    auto* html_element = parser_from_html_parser_ffi(parser).document().document_element();
    if (!html_element || !is<HTMLHtmlElement>(*html_element))
        return 0;
    return reinterpret_cast<size_t>(html_element);
}

extern "C" void ladybird_html_parser_set_document_quirks_mode(void* parser, RustFfiHtmlQuirksMode mode)
{
    auto& document = parser_from_html_parser_ffi(parser).document();
    if (!document.parser_cannot_change_the_mode())
        document.set_quirks_mode(quirks_mode_from_html_parser_ffi(mode));
    CSS::prepare_non_author_stylesheets(document);
}

extern "C" bool ladybird_html_parser_document_is_iframe_srcdoc_document(void* parser)
{
    // NB: Only an iframe's srcdoc resource is loaded from about:srcdoc, so a document with that URL is the iframe
    //     srcdoc document made from it.
    // FIXME: The document stays an iframe srcdoc document for good, but document.open() gives it the URL of the
    //        document that opened it, after which it is no longer recognized here.
    return url_matches_about_srcdoc(parser_from_html_parser_ffi(parser).document().url());
}

extern "C" size_t ladybird_html_parser_create_document_type(void* parser, RustFfiHtmlUtf16View name, RustFfiHtmlUtf16View public_id, RustFfiHtmlUtf16View system_id)
{
    auto& html_parser = parser_from_html_parser_ffi(parser);
    auto document_type = DOM::DocumentType::create(html_parser.document());
    document_type->set_name(Utf16FlyString::from_utf16(utf16_view_from_ffi(name)));
    document_type->set_public_id(utf16_view_from_ffi(public_id));
    document_type->set_system_id(utf16_view_from_ffi(system_id));
    return reinterpret_cast<size_t>(document_type.ptr());
}

extern "C" size_t ladybird_html_parser_create_comment(void* parser, RustFfiHtmlUtf16View data)
{
    auto& html_parser = parser_from_html_parser_ffi(parser);
    auto comment = DOM::Comment::create(html_parser.document(), Utf16String::from_utf16(utf16_view_from_ffi(data)));
    return reinterpret_cast<size_t>(comment.ptr());
}

// https://html.spec.whatwg.org/multipage/parsing.html#insert-a-character
template<typename CharT>
static void insert_text_for_rust_parser(size_t parent, size_t offset, ReadonlySpan<CharT> text, bool is_ascii)
{
    auto insertion_location = node_and_offset_from_html_parser_ffi(parent, offset);
    auto& parent_node = *insertion_location.node;

    // 3. If targetParent is a Document node, then return.
    // NOTE: The DOM will not let Document nodes have Text node children, so they are dropped on the floor.
    if (parent_node.is_document())
        return;

    auto data = text_node_data_from_span(newline_then_spaces_strings(), text, is_ascii ? IsKnownToBeASCII::Yes : IsKnownToBeASCII::No);
    if (auto* previous_text = as_if<DOM::Text>(insertion_location.previous_child())) {
        HTMLOrSVGScriptElement::ParserChildrenChangeScope script_children_change { parent_node };
        (void)previous_text->append_data(data);
        return;
    }

    auto text_node = DOM::Text::create(parent_node.document(), data);
    insert_node_for_parser(parent_node, *text_node, insertion_location.child_at_offset());
}

extern "C" void ladybird_html_parser_insert_text(size_t parent, size_t offset, RustFfiHtmlUtf16View text, bool is_ascii)
{
    if (text.latin1)
        insert_text_for_rust_parser(parent, offset, ReadonlyBytes { text.latin1, text.length }, is_ascii);
    else
        insert_text_for_rust_parser(parent, offset, ReadonlySpan<char16_t> { reinterpret_cast<char16_t const*>(text.utf16), text.length }, is_ascii);
}

// https://html.spec.whatwg.org/multipage/parsing.html#parsing-main-inbody
// NB: The steps for each attribute of an "html" or "body" start tag token in the "in body" insertion mode.
extern "C" void ladybird_html_parser_add_missing_attribute(void* parser, size_t element, size_t local_name_raw, RustFfiHtmlUtf16View value_view)
{
    auto& dom_element = as<DOM::Element>(node_from_html_parser_ffi(element));
    auto local_name = Utf16FlyString::from_raw(local_name_raw);
    auto value = Utf16String::from_utf16(utf16_view_from_ffi(value_view));

    // 1. If the parser's parser sanitizer configuration is not null and the result of checking if a sanitizer config
    //    allows an attribute given attribute's name, null, attribute's value, element's local name, element's
    //    namespace, and the parser's parser sanitizer configuration is false, then continue.
    if (auto const* sanitizer_config = parser_from_html_parser_ffi(parser).sanitizer_configuration();
        sanitizer_config && !sanitizer_config_allows_attribute(local_name, {}, value.utf16_view(), dom_element.local_name(), dom_element.namespace_uri(), *sanitizer_config)) {
        return;
    }

    // 2. If element does not have an attribute whose name is attribute's name, then add attribute's name and its
    //    corresponding value to element.
    if (dom_element.has_attribute(local_name))
        return;
    dom_element.append_attribute(DOM::QualifiedName { move(local_name), {}, {} }, move(value));
}

// https://html.spec.whatwg.org/multipage/dynamic-markup-insertion.html#get-the-sanitizer-action-for-an-element-name
// NB: Returns the sanitizer action for element's local name and namespace, given the parser's parser sanitizer
//     configuration, which must not be null.
extern "C" u8 ladybird_html_parser_sanitizer_action(void* parser, size_t element)
{
    auto const* sanitizer_config = parser_from_html_parser_ffi(parser).sanitizer_configuration();
    VERIFY(sanitizer_config);
    auto& dom_element = as<DOM::Element>(node_from_html_parser_ffi(element));
    return to_underlying(sanitizer_action_for_element_name(dom_element.local_name(), dom_element.namespace_uri(), *sanitizer_config));
}

extern "C" size_t ladybird_html_parser_child_at_index(size_t parent, size_t index)
{
    auto& parent_node = node_from_html_parser_ffi(parent);
    if (index >= parent_node.child_count())
        return 0;
    return reinterpret_cast<size_t>(parent_node.child_at_index(index));
}

// NB: Returns the shadowroot* attribute states of a template element, encoded as bit flags for the Rust tree builder.
extern "C" u32 ladybird_html_parser_declarative_shadow_root_attributes(size_t element)
{
    auto& template_element = as<HTMLTemplateElement>(node_from_html_parser_ffi(element));
    u32 result = 0;
    auto mode = template_element.get_attribute(HTML::AttributeNames::shadowrootmode);
    if (mode.has_value()) {
        if (mode->equals_ignoring_ascii_case("open"sv))
            result |= 1;
        else if (mode->equals_ignoring_ascii_case("closed"sv))
            result |= 2;
    }
    if (template_element.has_attribute(HTML::AttributeNames::shadowrootdelegatesfocus))
        result |= 1 << 2;
    if (template_element.has_attribute(HTML::AttributeNames::shadowrootserializable))
        result |= 1 << 3;
    if (auto slot_assignment = template_element.get_attribute(HTML::AttributeNames::shadowrootslotassignment); slot_assignment.has_value() && slot_assignment->equals_ignoring_ascii_case("manual"sv))
        result |= 1 << 4;
    if (template_element.has_attribute(HTML::AttributeNames::shadowrootclonable))
        result |= 1 << 5;
    if (template_element.has_attribute(HTML::AttributeNames::shadowrootcustomelementregistry))
        result |= 1 << 6;
    return result;
}

extern "C" void ladybird_html_parser_remove_node(size_t node)
{
    node_from_html_parser_ffi(node).remove(true);
}

extern "C" void ladybird_html_parser_handle_element_popped(size_t element)
{
    // https://html.spec.whatwg.org/multipage/semantics.html#update-a-style-block
    // When a style element is popped off the stack of open elements of an HTML parser or XML parser,
    // the user agent must run the update a style block algorithm.
    if (auto* style_element = as_if<DOM::StyleElementBase>(node_from_html_parser_ffi(element)))
        style_element->did_pop_off_parser_stack_of_open_elements();

    // https://html.spec.whatwg.org/multipage/form-elements.html#the-option-element
    // When an option element is popped off the stack of open elements of an HTML parser or XML parser,
    // the user agent must run maybe clone an option into selectedcontent given the option element.
    // AD-HOC: The Rust tree builder flushes buffered text before invoking this hook, so the option's content is
    // up-to-date before cloning.
    if (auto* option_element = as_if<HTML::HTMLOptionElement>(node_from_html_parser_ffi(element)))
        DOM::RustFFI::rust_html_option_maybe_clone_into_selectedcontent(option_element);

    // https://html.spec.whatwg.org/multipage/media.html#blocked-on-parser
    // When a media element is popped off the stack of open elements of an HTML parser or XML parser, the user agent
    // must honor user preferences for automatic text track selection, populate the list of pending text tracks, and set
    // the element's blocked-on-parser flag to false.
    if (auto* media_element = as_if<HTMLMediaElement>(node_from_html_parser_ffi(element)))
        media_element->did_pop_off_parser_stack_of_open_elements();
}

extern "C" void ladybird_html_parser_set_script_source_line(void* parser, size_t element, size_t source_line_number)
{
    parser_from_html_parser_ffi(parser).set_script_source_line_from_rust_parser(as<DOM::Element>(node_from_html_parser_ffi(element)), source_line_number);
}

extern "C" void ladybird_html_parser_mark_script_already_started(void* parser, size_t element)
{
    if (auto* script = as_if<HTMLScriptElement>(node_from_html_parser_ffi(element)))
        parser_from_html_parser_ffi(parser).mark_script_already_started_from_rust_parser(*script);
}

extern "C" void ladybird_html_parser_process_meta_element(void* parser, size_t element)
{
    parser_from_html_parser_ffi(parser).process_meta_element_from_rust_parser(as<HTMLMetaElement>(node_from_html_parser_ffi(element)));
}

extern "C" size_t ladybird_html_parser_parent_node(size_t node)
{
    auto* parent = node_from_html_parser_ffi(node).parent();
    return reinterpret_cast<size_t>(parent);
}

// https://html.spec.whatwg.org/multipage/parsing.html#insert-an-element-at-the-adjusted-insertion-location
// NB: The conditions of step 2.
extern "C" bool ladybird_html_parser_element_cannot_be_inserted(size_t target_parent, size_t element)
{
    auto& target_parent_node = node_from_html_parser_ffi(target_parent);
    auto& element_node = node_from_html_parser_ffi(element);

    // - element's parent is non-null;
    if (element_node.parent())
        return true;

    // - element is a host-including inclusive ancestor of targetParent; or
    if (element_node.is_host_including_inclusive_ancestor_of(target_parent_node))
        return true;

    // - targetParent is a Document node that already has an element child,
    if (is<DOM::Document>(target_parent_node) && target_parent_node.has_child_of_type<DOM::Element>())
        return true;

    return false;
}

extern "C" size_t ladybird_html_parser_node_index(size_t node)
{
    return node_from_html_parser_ffi(node).index();
}

extern "C" size_t ladybird_html_parser_create_element(void* parser, size_t intended_parent, RustFfiHtmlNamespace namespace_, u16 const* namespace_uri_ptr, size_t namespace_uri_len, size_t local_name_raw, RustFfiHtmlParserAttribute const* attributes, size_t attribute_count, bool had_duplicate_attribute, size_t form_element, bool parsing_template_contents)
{
    auto& html_parser = parser_from_html_parser_ffi(parser);
    auto local_name = Utf16FlyString::from_raw(local_name_raw);
    auto& intended_parent_node = node_from_html_parser_ffi(intended_parent);
    GC::Ptr<HTMLFormElement> form_element_ptr;
    if (form_element)
        form_element_ptr = as<HTMLFormElement>(node_from_html_parser_ffi(form_element));
    auto element = html_parser.create_element_for_rust_parser(local_name, { attributes, attribute_count }, namespace_from_html_parser_ffi(namespace_, namespace_uri_ptr, namespace_uri_len), intended_parent_node, had_duplicate_attribute, form_element_ptr, parsing_template_contents);

    return reinterpret_cast<size_t>(element.ptr());
}

extern "C" void ladybird_html_parser_append_child(size_t parent, size_t child)
{
    insert_node_for_parser(node_from_html_parser_ffi(parent), node_from_html_parser_ffi(child), nullptr);
}

extern "C" void ladybird_html_parser_insert_node(size_t parent, size_t offset, size_t child, bool queue_custom_element_reactions)
{
    auto insertion_location = node_and_offset_from_html_parser_ffi(parent, offset);
    auto& parent_node = *insertion_location.node;
    auto& child_node = node_from_html_parser_ffi(child);
    auto* child_element = as_if<DOM::Element>(child_node);
    if (queue_custom_element_reactions && child_element)
        relevant_similar_origin_window_agent(*child_element).custom_element_reactions_stack.element_queue_stack.append({});

    insert_node_for_parser(parent_node, child_node, insertion_location.child_at_offset());

    if (queue_custom_element_reactions && child_element) {
        auto queue = relevant_similar_origin_window_agent(*child_element).custom_element_reactions_stack.element_queue_stack.take_last();
        invoke_custom_element_reactions(queue);
    }
}

// https://html.spec.whatwg.org/multipage/parsing.html#adoptionAgency
// NB: Steps 20 and 21 of the outer loop, given the (target, refNode) pair computed by step 18.
//     This callback implements the unsanitized case, in which lastNode is non-null.
extern "C" void ladybird_html_parser_reinsert_last_node(size_t parent, size_t offset, size_t last_node)
{
    auto insertion_location = node_and_offset_from_html_parser_ffi(parent, offset);
    auto& target = *insertion_location.node;
    GC::Ptr<DOM::Node> ref_node = insertion_location.child_at_offset();
    auto& last_node_to_insert = node_from_html_parser_ffi(last_node);

    // 20. If lastNode is non-null and lastNode's parent is non-null, then remove lastNode.
    if (last_node_to_insert.parent())
        last_node_to_insert.remove();

    // 21. If all of the following are true:
    //     - lastNode is non-null;
    //     - lastNode's parent is null;
    //     - lastNode is not a host-including inclusive ancestor of target;
    //     - target is not a Document node, or it does not have an element child; and
    //     - refNode is null or its parent is target,
    if (!last_node_to_insert.parent()
        && !last_node_to_insert.is_host_including_inclusive_ancestor_of(target)
        && (!is<DOM::Document>(target) || !target.first_child_of_type<DOM::Element>())
        && (!ref_node || ref_node->parent() == &target)) {
        // then:
        // 1. Assert: ensure pre-insert validity given lastNode, target, refNode, and « » does not throw.
        ASSERT(!target.ensure_pre_insertion_validity(last_node_to_insert, ref_node).is_error());

        // 2. Insert lastNode into target before refNode.
        insert_node_for_parser(target, last_node_to_insert, ref_node.ptr());
    }
}

extern "C" void ladybird_html_parser_move_all_children(size_t from, size_t to)
{
    auto& from_node = node_from_html_parser_ffi(from);
    auto& to_node = node_from_html_parser_ffi(to);
    for (auto& child : from_node.children_as_vector())
        MUST(to_node.append_child(from_node.remove_child(*child).release_value()));
}

extern "C" size_t ladybird_html_parser_template_content(size_t element)
{
    return reinterpret_cast<size_t>(template_contents(as<HTMLTemplateElement>(node_from_html_parser_ffi(element))).ptr());
}

extern "C" size_t ladybird_html_parser_attach_declarative_shadow_root(size_t host, RustFfiHtmlShadowRootMode mode, RustFfiHtmlSlotAssignmentMode slot_assignment, bool clonable, bool serializable, bool delegates_focus, bool keep_custom_element_registry_null)
{
    auto& host_element = as<DOM::Element>(node_from_html_parser_ffi(host));
    if (host_element.is_shadow_host())
        return 0;

    GC::Ptr<CustomElementRegistry> registry;
    if (!keep_custom_element_registry_null)
        registry = host_element.document().custom_element_registry();

    auto result = host_element.attach_a_shadow_root(
        mode == RustFfiHtmlShadowRootMode::Open ? Web::DOM::ShadowRootMode::Open : Web::DOM::ShadowRootMode::Closed,
        clonable,
        serializable,
        delegates_focus,
        slot_assignment == RustFfiHtmlSlotAssignmentMode::Manual ? Web::DOM::SlotAssignmentMode::Manual : Web::DOM::SlotAssignmentMode::Named,
        registry);
    if (result.is_error())
        return 0;

    auto shadow_root = host_element.shadow_root();
    VERIFY(shadow_root);
    shadow_root->set_declarative(true);
    shadow_root->set_available_to_element_internals(true);
    if (keep_custom_element_registry_null)
        shadow_root->set_keep_custom_element_registry_null(true);
    return reinterpret_cast<size_t>(shadow_root.ptr());
}

extern "C" void ladybird_html_parser_set_template_content(size_t element, size_t content)
{
    auto& template_element = as<HTMLTemplateElement>(node_from_html_parser_ffi(element));
    DOM::RustFFI::rust_html_set_template_contents(&template_element, &as<DOM::DocumentFragment>(node_from_html_parser_ffi(content)));
}

extern "C" bool ladybird_html_parser_is_shadow_host(size_t node)
{
    auto* element = as_if<DOM::Element>(&node_from_html_parser_ffi(node));
    return element && element->is_shadow_host();
}

// https://w3c.github.io/trusted-types/dist/spec/#setting-slot-values-from-parser
extern "C" void ladybird_html_parser_set_script_text_from_parser(size_t element)
{
    // Set script's script text value to its child text content.
    as<HTMLScriptElement>(node_from_html_parser_ffi(element)).set_script_text_from_parser();
}

}
