/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Format.h>
#include <AK/StringBuilder.h>
#include <LibCore/AnonymousBuffer.h>
#include <LibCore/ArgsParser.h>
#include <LibCore/ElapsedTimer.h>
#include <LibCore/EventLoop.h>
#include <LibCore/File.h>
#include <LibGC/Cell.h>
#include <LibGC/Heap.h>
#include <LibGfx/Color.h>
#include <LibGfx/Palette.h>
#include <LibMain/Main.h>
#include <LibWeb/Bindings/MainThreadVM.h>
#include <LibWeb/DOM/CharacterData.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentFragment.h>
#include <LibWeb/DOM/DocumentType.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/DOM/ElementFactory.h>
#include <LibWeb/DOM/QualifiedName.h>
#include <LibWeb/DOM/ShadowRoot.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/HTMLTemplateElement.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/HTML/Parser/HTMLParser.h>
#include <LibWeb/HTML/Parser/ParserScriptingMode.h>
#include <LibWeb/Namespace.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Platform/EventLoopPlugin.h>
#include <LibWeb/Platform/FontPlugin.h>
#include <LibWebCommon/CSS/PreferredColorScheme.h>
#include <LibWebCommon/CSS/PreferredContrast.h>
#include <LibWebCommon/CSS/PreferredMotion.h>
#include <LibWebCommon/HTML/CrossProcessId.h>

class DumpHTMLTreePageClient final : public Web::PageClient {
    GC_CELL(DumpHTMLTreePageClient, Web::PageClient);
    GC_DECLARE_ALLOCATOR(DumpHTMLTreePageClient);

public:
    static GC::Ref<DumpHTMLTreePageClient> create()
    {
        return GC::Heap::the().allocate<DumpHTMLTreePageClient>();
    }

    virtual ~DumpHTMLTreePageClient() override = default;

    void set_page(GC::Ref<Web::Page> page) { m_page = page; }

    virtual Web::PageId id() const override { return Web::PageId { 0 }; }
    // This page never talks to a UI process, so its ids only need to be unique within it.
    virtual Web::HTML::CrossProcessId allocate_cross_process_id() override { return m_cross_process_id_allocator.allocate(); }
    virtual Web::Page& page() override { return *m_page; }
    virtual Web::Page const& page() const override { return *m_page; }
    virtual bool is_connection_open() const override { return true; }
    virtual Gfx::Palette palette() const override { return Gfx::Palette(*m_palette_impl); }
    virtual Web::DevicePixelRect screen_rect() const override { return {}; }
    virtual double zoom_level() const override { return 1.0; }
    virtual double device_pixel_ratio() const override { return 1.0; }
    virtual double device_pixels_per_css_pixel() const override { return 1.0; }
    virtual Web::CSS::PreferredColorScheme preferred_color_scheme() const override { return Web::CSS::PreferredColorScheme::Auto; }
    virtual Web::CSS::PreferredContrast preferred_contrast() const override { return Web::CSS::PreferredContrast::Auto; }
    virtual Web::CSS::PreferredMotion preferred_motion() const override { return Web::CSS::PreferredMotion::Auto; }
    virtual size_t screen_count() const override { return 1; }
    virtual Queue<Web::QueuedInputEvent>& input_event_queue() override { return m_input_event_queue; }
    virtual void report_finished_handling_input_event([[maybe_unused]] Web::PageId page_id, [[maybe_unused]] u64 event_id, [[maybe_unused]] Web::EventResult event_was_handled) override { }
    virtual void request_frame() override { }
    virtual void request_file(Web::FileRequest) override { }
    virtual bool is_headless() const override { return true; }

private:
    DumpHTMLTreePageClient()
    {
        auto buffer = MUST(Core::AnonymousBuffer::create_with_size(sizeof(Gfx::SystemTheme)));
        auto* theme = buffer.data<Gfx::SystemTheme>();
        theme->color[to_underlying(Gfx::ColorRole::Window)] = Color(Color::White).value();
        m_palette_impl = Gfx::PaletteImpl::create_with_anonymous_buffer(buffer);
    }

    virtual void visit_edges(GC::Cell::Visitor& visitor) override
    {
        Base::visit_edges(visitor);
        visitor.visit(m_page);
    }

    GC::Ptr<Web::Page> m_page;
    RefPtr<Gfx::PaletteImpl> m_palette_impl;
    Queue<Web::QueuedInputEvent> m_input_event_queue;
    Web::HTML::CrossProcessIdAllocator m_cross_process_id_allocator { .namespace_id = Web::HTML::CrossProcessId::in_process_namespace_id };
};

GC_DEFINE_ALLOCATOR(DumpHTMLTreePageClient);

static String escape_for_dump(String const& string)
{
    StringBuilder builder;
    for (auto code_point : string.code_points()) {
        switch (code_point) {
        case '\n':
            builder.append("\\n"sv);
            break;
        case '\r':
            builder.append("\\r"sv);
            break;
        case '\t':
            builder.append("\\t"sv);
            break;
        case '"':
            builder.append("\\\""sv);
            break;
        case '\\':
            builder.append("\\\\"sv);
            break;
        default:
            if (code_point < 0x20 || code_point == 0x7f) {
                builder.append("\\u{"sv);
                builder.appendff("{:04X}", code_point);
                builder.append('}');
            } else {
                builder.append_code_point(code_point);
            }
            break;
        }
    }
    return MUST(builder.to_string());
}

static String escape_for_dump(Utf16String const& string)
{
    return escape_for_dump(string.to_utf8());
}

static String namespace_label(Optional<Utf16FlyString> const& namespace_uri)
{
    if (!namespace_uri.has_value())
        return "none"_string;
    if (namespace_uri == Web::Namespace::HTML)
        return "html"_string;
    if (namespace_uri == Web::Namespace::MathML)
        return "mathml"_string;
    if (namespace_uri == Web::Namespace::SVG)
        return "svg"_string;
    if (namespace_uri == Web::Namespace::XLink)
        return "xlink"_string;
    if (namespace_uri == Web::Namespace::XML)
        return "xml"_string;
    if (namespace_uri == Web::Namespace::XMLNS)
        return "xmlns"_string;
    return namespace_uri->to_utf16_string().to_utf8();
}

static StringView quirks_mode_label(Web::DOM::Document const& document)
{
    if (document.in_quirks_mode())
        return "quirks"sv;
    if (document.in_limited_quirks_mode())
        return "limited-quirks"sv;
    return "no-quirks"sv;
}

static void dump_line_prefix(size_t indent)
{
    out("|");
    for (size_t i = 0; i < indent; ++i)
        out("  ");
    out(" ");
}

static void dump_tree(Web::DOM::Node const&, size_t indent = 0);

static void dump_children(Web::DOM::Node const& node, size_t indent)
{
    for (auto const* child = node.first_child(); child; child = child->next_sibling())
        dump_tree(*child, indent);
}

static void dump_attribute(Web::DOM::QualifiedName const& name, Utf16String const& value, size_t indent)
{
    dump_line_prefix(indent);
    out("@{}", name.as_string());
    if (name.namespace_().has_value())
        out(" namespace=\"{}\"", namespace_label(name.namespace_()));
    outln(" value=\"{}\"", escape_for_dump(value));
}

static void dump_element(Web::DOM::Element const& element, size_t indent)
{
    dump_line_prefix(indent);
    out("<{}", element.local_name());
    if (element.prefix().has_value())
        out(" prefix=\"{}\"", element.prefix().value());
    outln(" namespace=\"{}\">", namespace_label(element.namespace_uri()));

    element.for_each_attribute([&](Web::DOM::QualifiedName const& name, Utf16String const& value) {
        dump_attribute(name, value, indent + 1);
    });

    if (auto shadow_root = element.shadow_root(); shadow_root && !is_user_agent_internal(*shadow_root)) {
        auto flags = shadow_root_core(*shadow_root).flags;
        dump_line_prefix(indent + 1);
        out("#shadow-root mode=\"{}\"", is_closed(*shadow_root) ? "closed"sv : "open"sv);
        if (flags & Web::DOM::RustFFI::SHADOW_ROOT_DECLARATIVE)
            out(" declarative");
        if (flags & Web::DOM::RustFFI::SHADOW_ROOT_CLONABLE)
            out(" clonable");
        if (flags & Web::DOM::RustFFI::SHADOW_ROOT_SERIALIZABLE)
            out(" serializable");
        if (flags & Web::DOM::RustFFI::SHADOW_ROOT_DELEGATES_FOCUS)
            out(" delegates-focus");
        outln();
        dump_children(*shadow_root, indent + 2);
    }

    if (is<Web::HTML::HTMLTemplateElement>(element)) {
        auto const& template_element = as<Web::HTML::HTMLTemplateElement>(element);
        dump_line_prefix(indent + 1);
        outln("#template-content");
        dump_children(Web::HTML::template_contents(template_element), indent + 2);
    }

    dump_children(element, indent + 1);
}

static void dump_tree(Web::DOM::Node const& node, size_t indent)
{
    switch (node.type()) {
    case Web::DOM::NodeType::DOCUMENT_NODE: {
        auto const& document = as<Web::DOM::Document>(node);
        outln("#document mode=\"{}\" url=\"{}\"", quirks_mode_label(document), document.url().serialize());
        dump_children(document, indent);
        break;
    }
    case Web::DOM::NodeType::DOCUMENT_TYPE_NODE: {
        auto const& doctype = as<Web::DOM::DocumentType>(node);
        dump_line_prefix(indent);
        out("<!DOCTYPE");
        if (auto name = doctype.node_name(); !name.is_empty())
            out(" {}", name);
        if (auto public_id = Web::DOM::document_type_public_id(doctype); !public_id.is_empty())
            out(" public_id=\"{}\"", escape_for_dump(public_id));
        if (auto system_id = Web::DOM::document_type_system_id(doctype); !system_id.is_empty())
            out(" system_id=\"{}\"", escape_for_dump(system_id));
        outln(">");
        break;
    }
    case Web::DOM::NodeType::DOCUMENT_FRAGMENT_NODE:
        dump_line_prefix(indent);
        outln(node.is_shadow_root() ? "#shadow-root"sv : "#document-fragment"sv);
        dump_children(node, indent + 1);
        break;
    case Web::DOM::NodeType::ELEMENT_NODE:
        dump_element(as<Web::DOM::Element>(node), indent);
        break;
    case Web::DOM::NodeType::TEXT_NODE:
        dump_line_prefix(indent);
        outln("#text \"{}\"", escape_for_dump(Web::DOM::data_of(as<Web::DOM::CharacterData>(node))));
        break;
    case Web::DOM::NodeType::COMMENT_NODE:
        dump_line_prefix(indent);
        outln("#comment \"{}\"", escape_for_dump(Web::DOM::data_of(as<Web::DOM::CharacterData>(node))));
        break;
    case Web::DOM::NodeType::CDATA_SECTION_NODE:
        dump_line_prefix(indent);
        outln("#cdata-section \"{}\"", escape_for_dump(Web::DOM::data_of(as<Web::DOM::CharacterData>(node))));
        break;
    case Web::DOM::NodeType::PROCESSING_INSTRUCTION_NODE:
        dump_line_prefix(indent);
        outln("#processing-instruction \"{}\"", escape_for_dump(Web::DOM::data_of(as<Web::DOM::CharacterData>(node))));
        break;
    case Web::DOM::NodeType::INVALID:
    case Web::DOM::NodeType::ATTRIBUTE_NODE:
    case Web::DOM::NodeType::ENTITY_REFERENCE_NODE:
    case Web::DOM::NodeType::ENTITY_NODE:
    case Web::DOM::NodeType::NOTATION_NODE:
        dump_line_prefix(indent);
        outln("#unsupported-node type={}", to_underlying(node.type()));
        break;
    }
}

static GC::Ref<Web::DOM::Document> parse_html(Web::Page& page, Web::DOM::Document const& origin_document, StringView input)
{
    auto document = Web::DOM::Document::create(page, origin_document.relevant_global_event_target(), URL::about_blank());
    document->set_document_type(Web::DOM::Document::Type::HTML);
    document->set_content_type("text/html"_utf16_fly_string);
    document->set_origin(origin_document.origin());
    document->set_ready_to_run_scripts();
    document->set_allow_declarative_shadow_roots(Web::HTML::HTMLParser::AllowDeclarativeShadowRoots::Yes);
    document->set_custom_element_registry(Web::HTML::CustomElementRegistry::create_global(*document));

    auto parser = Web::HTML::HTMLParser::create_from_byte_string(document, input, Web::HTML::ParserScriptingMode::Disabled, "UTF-8"sv);
    parser->run_and_record_source();
    return document;
}

static GC::Ref<Web::DOM::DocumentFragment> parse_html_fragment(Web::DOM::Element& context, Utf16View input, Web::HTML::FragmentFastPath fast_path)
{
    return MUST(Web::HTML::HTMLParser::parse_html_fragment(GC::Ref { context }, input,
        Web::HTML::HTMLParser::AllowDeclarativeShadowRoots::No, Web::HTML::ParserScriptingMode::Inert, fast_path));
}

ErrorOr<int> ladybird_main(Main::Arguments arguments)
{
    StringView file_path;
    StringView fragment_context;
    bool silent = false;
    bool skip_fragment_fast_path = false;
    int iterations = 1;

    Core::ArgsParser args_parser;
    args_parser.set_general_help(
        "Parse HTML and dump the resulting DOM tree in a canonical format. "
        "Use --silent for perf work on the parser itself.");
    args_parser.add_positional_argument(file_path, "Path to HTML file (or - for stdin)", "file", Core::ArgsParser::Required::No);
    args_parser.add_option(silent, "Don't print anything (for benchmarking)", "silent", 'q');
    args_parser.add_option(fragment_context, "Parse the input as a fragment in an element with this tag name", "fragment", 'f', "tag");
    args_parser.add_option(skip_fragment_fast_path, "Parse fragments with the tree builder only", "skip-fragment-fast-path");
    args_parser.add_option(iterations, "Run the parser N times, reporting timing unless --silent is used", "iterations", 'n', "count");
    args_parser.parse(arguments);

    if (iterations < 1) {
        warnln("--iterations must be at least 1");
        return 1;
    }

    if (silent)
        AK::set_debug_enabled(false);

    ByteBuffer input_data;
    if (file_path.is_empty() || file_path == "-"sv) {
        auto stdin_file = TRY(Core::File::standard_input());
        input_data = TRY(stdin_file->read_until_eof());
    } else {
        auto file = TRY(Core::File::open(file_path, Core::File::OpenMode::Read));
        input_data = TRY(file->read_until_eof());
    }

    StringView input { input_data };

    [[maybe_unused]] auto& event_loop = Core::EventLoop::initialize_for_current_thread();
    Web::Platform::EventLoopPlugin::install(*new Web::Platform::EventLoopPlugin);
    Web::Platform::FontPlugin::install(false);
    Web::Bindings::initialize_agent(Web::HTML::AgentType::SimilarOriginWindow);

    auto page_client = DumpHTMLTreePageClient::create();
    auto page = Web::Page::create(page_client);
    page->set_is_scripting_enabled(false);
    page_client->set_page(page);
    page->set_top_level_traversable(Web::HTML::LocalTraversableNavigable::create_a_new_top_level_traversable(page, nullptr, {}));
    auto& origin_document = *page->local_traversable()->active_document();

    auto timer = Core::ElapsedTimer::start_new();

    if (fragment_context.is_empty()) {
        for (int i = 0; i < iterations; i++) {
            auto document = parse_html(page, origin_document, input);
            if (!silent && i == 0)
                dump_tree(document);
        }
    } else {
        auto document = parse_html(page, origin_document, "<!DOCTYPE html>"sv);
        auto context = MUST(Web::DOM::create_element(document, Utf16FlyString::from_utf8(fragment_context), Web::Namespace::HTML));
        auto fragment_input = Utf16String::from_utf8_with_replacement_character(input);
        auto fast_path = skip_fragment_fast_path ? Web::HTML::FragmentFastPath::Skip : Web::HTML::FragmentFastPath::Allow;
        for (int i = 0; i < iterations; i++) {
            auto fragment = parse_html_fragment(context, fragment_input, fast_path);
            if (!silent && i == 0)
                dump_tree(fragment);
        }
    }

    if (iterations > 1 && !silent) {
        auto elapsed_us = timer.elapsed_time().to_microseconds();
        warnln("input={}B iterations={} total={}ms ({:.4f}ms/iter)",
            input_data.size(),
            iterations,
            elapsed_us / 1000,
            static_cast<double>(elapsed_us) / 1000 / iterations);
    }

    return 0;
}
