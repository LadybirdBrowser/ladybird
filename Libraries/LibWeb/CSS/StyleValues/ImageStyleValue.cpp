/*
 * Copyright (c) 2018-2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, Tobias Christiansen <tobyase@serenityos.org>
 * Copyright (c) 2021-2025, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2022-2023, MacDue <macdue@dueutil.tech>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Diagnostics.h>
#include <LibGC/Weak.h>
#include <LibWeb/CSS/Fetch.h>
#include <LibWeb/CSS/StyleSheetState.h>
#include <LibWeb/CSS/StyleValues/ImageStyleValue.h>
#include <LibWeb/CSS/StyleValues/URLStyleValue.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOMURL/DOMURL.h>
#include <LibWeb/HTML/DecodedImageData.h>
#include <LibWeb/HTML/PotentialCORSRequest.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/SharedResourceRequest.h>

namespace Web::CSS {

StyleValueFFI::StyleValueData const* ImageStyleValue::make_image_url_data(URL const& url, Optional<::URL::URL> const& style_resource_base_url)
{
    // Rust copies the borrowed URL text and takes ownership of each modifier string.
    auto modifiers = retain_url_modifiers_for_rust(url);
    Utf16View url_string = url.url();
    auto resource_base_url = style_resource_base_url.has_value() ? style_resource_base_url->to_string() : String {};
    auto resource_base_url_bytes = resource_base_url.bytes();
    return StyleValueFFI::rust_style_value_create_image(
        { url_string.has_latin1_storage() ? url_string.latin1_span().data() : nullptr,
            url_string.has_latin1_storage() ? nullptr : reinterpret_cast<u16 const*>(url_string.utf16_span().data()), url_string.length_in_code_units() },
        to_underlying(url.type()), modifiers.data(), modifiers.size(),
        { resource_base_url_bytes.data(), nullptr, resource_base_url_bytes.size() }, style_resource_base_url.has_value());
}

URL ImageStyleValue::url_value() const
{
    auto const& data = *m_value->image._0;
    return url_from_rust_data(data.url, data.url_type, data.url_modifiers);
}

extern "C" {
void* web_rust_css_image_resources_create(DOM::Document&);
u64 web_rust_css_image_resources_resource_for_new_user(GC::ForeignCell&, u64 id);
u64 web_rust_css_image_resources_resource_for_new_user_with_key(GC::ForeignCell&, u8 const* url, size_t url_length, u8 cross_origin, bool has_integrity, u16 const* integrity, size_t integrity_length, u8 referrer_policy);
u64 web_rust_css_image_resources_add(GC::ForeignCell&, u8 const* url, size_t url_length, u8 cross_origin, bool has_integrity, u16 const* integrity, size_t integrity_length, u8 referrer_policy, HTML::SharedResourceRequest*);
struct CssImageRegistration {
    u32 resource_index;
    u32 client_index;
    HTML::DecodedImageData* image_data;
};
CssImageRegistration web_rust_css_image_resources_register_client(GC::ForeignCell&, u64 id, ImageStyleValue::Client*);
void web_rust_css_image_resources_unregister_client(GC::ForeignCell&, u32 resource_index, u32 client_index);
u8 const* web_rust_css_image_resources_url(GC::ForeignCell&, u32 resource_index, size_t* length);
void web_css_image_style_value_client_did_update(ImageStyleValue::Client*, HTML::DecodedImageData*);
}

void web_css_image_style_value_client_did_update(ImageStyleValue::Client* client, HTML::DecodedImageData* image_data)
{
    client->resource_did_update(image_data);
}

static HashMap<StyleValueFFI::StyleValueData const*, ImageStyleValue const*>& facades_by_rust_style_value_data()
{
    // NB: A facade is not thread safe, so each thread has its own. Two agents that see the same data get a facade each.
    using Facades = HashMap<StyleValueFFI::StyleValueData const*, ImageStyleValue const*>;
    // NB: Free what this thread kept when it exits.
#ifdef AK_COMPILER_CLANG
    AK_IGNORE_DIAGNOSTIC("-Wexit-time-destructors", static thread_local Facades facades)
#else
    static thread_local Facades facades;
#endif
    return facades;
}

ValueComparingNonnullRefPtr<ImageStyleValue const> ImageStyleValue::adopt_rust_style_value_data(StyleValueFFI::StyleValueData const* data)
{
    if (auto facade = facades_by_rust_style_value_data().get(data); facade.has_value()) {
        // The transferred reference duplicates the one the shared facade already holds.
        StyleValueFFI::rust_style_value_release(data);
        return **facade;
    }
    return adopt_ref(*new (nothrow) ImageStyleValue(data));
}

ValueComparingNonnullRefPtr<ImageStyleValue const> ImageStyleValue::create(URL const& url)
{
    return adopt_ref(*new (nothrow) ImageStyleValue(url));
}

ValueComparingNonnullRefPtr<ImageStyleValue const> ImageStyleValue::create(URL const& url, Optional<::URL::URL> style_resource_base_url)
{
    return adopt_ref(*new (nothrow) ImageStyleValue(url, move(style_resource_base_url)));
}

ValueComparingNonnullRefPtr<ImageStyleValue const> ImageStyleValue::create(::URL::URL const& url)
{
    return adopt_ref(*new (nothrow) ImageStyleValue(URL { url.to_string() }));
}

ImageStyleValue::ImageStyleValue(URL const& url, Optional<::URL::URL> style_resource_base_url)
    : AbstractImageStyleValue(Type::Image, make_image_url_data(url, style_resource_base_url))
    , m_style_resource_base_url(move(style_resource_base_url))
{
    facades_by_rust_style_value_data().set(m_value.data(), this);
}

ImageStyleValue::ImageStyleValue(StyleValueFFI::StyleValueData const* data)
    : AbstractImageStyleValue(Type::Image, data)
{
    auto const& context = data->image._0->resource_context;
    if (context.has_base_url)
        m_style_resource_base_url = DOMURL::parse(url_text_from_rust_data(context.base_url));
    if (context.has_parent_style_sheet_origin_clean)
        m_parent_style_sheet_origin_clean = context.parent_style_sheet_origin_clean;
    m_should_absolutize_url_for_computed_value = context.should_absolutize_url_for_computed_value;
    facades_by_rust_style_value_data().set(m_value.data(), this);
}

ImageStyleValue::~ImageStyleValue()
{
    auto& facades = facades_by_rust_style_value_data();
    if (auto it = facades.find(m_value.data()); it != facades.end() && it->value == this)
        facades.remove(it);
}

GC::Ptr<HTML::SharedResourceRequest> ImageStyleValue::fetch_image(DOM::Document& document) const
{
    auto resolved_url = this->resolved_url(document);
    if (!resolved_url.has_value())
        return {};
    // NB: Match the resource key while preserving URL modifiers and the stylesheet's referrer context.
    auto original_url = url_value();
    URL request_url { resolved_url->to_string(), original_url.type(), original_url.request_url_modifiers() };

    RuleOrDeclaration rule_or_declaration {
        .environment_settings_object = document.relevant_settings_object(),
        .value = RuleOrDeclaration::Rule {},
        .style_resource_base_url = m_style_resource_base_url,
        .parent_style_sheet_origin_clean = m_parent_style_sheet_origin_clean,
    };

    return fetch_an_external_image_for_a_stylesheet(request_url, rule_or_declaration, document);
}

void ImageStyleValue::load_any_resources(DOM::Document& document)
{
    // NB: Prefetching for inactive documents would load images merely from parsing or cloning declarations. If these
    //     declarations are later rendered in an active document, register_client() will fetch their images then.
    if (!document.is_fully_active())
        return;

    if (resource_for_new_user(document))
        return;
    fetch_image(document);
}

// Calls `callback` with the parts of the key of the CSS image resource of the document that the value names, and
// answers what it answers, or 0 where the value names no resource.
template<typename Callback>
u64 ImageStyleValue::with_resource_key(DOM::Document const& document, Callback callback) const
{
    auto resolved_url = this->resolved_url(document);
    if (!resolved_url.has_value())
        return 0;
    auto url = resolved_url->serialize().bytes();

    // OPTIMIZATION: Most url() values have no request modifiers, so don't rebuild the URL value for those.
    if (m_value->image._0->url_modifiers.length == 0)
        return callback(url, 0, OptionalNone {}, 0);

    // NB: The modifier steps run in sequence, so a later modifier of a kind overrides an earlier one.
    u8 cross_origin = 0;
    Optional<Vector<u16>> integrity;
    u8 referrer_policy = 0;
    auto url_value = this->url_value();
    for (auto const& modifier : url_value.request_url_modifiers()) {
        switch (modifier.type()) {
        case RequestURLModifier::Type::CrossOrigin:
            cross_origin = to_underlying(modifier.value().get<CrossOriginModifierValue>()) + 1;
            break;
        case RequestURLModifier::Type::Integrity: {
            auto units = modifier.value().get<Utf16FlyString>().view();
            Vector<u16> integrity_units;
            integrity_units.ensure_capacity(units.length_in_code_units());
            for (size_t i = 0; i < units.length_in_code_units(); ++i)
                integrity_units.unchecked_append(units.code_unit_at(i));
            integrity = move(integrity_units);
            break;
        }
        case RequestURLModifier::Type::ReferrerPolicy:
            referrer_policy = to_underlying(modifier.value().get<ReferrerPolicyModifierValue>()) + 1;
            break;
        }
    }
    return callback(url, cross_origin, integrity, referrer_policy);
}

// The CSS image resource of the document that the value names, which a new client may take, or 0 where there is none
// to take.
u64 ImageStyleValue::resource_for_new_user(DOM::Document& document) const
{
    auto& resources = document.css_image_resources();
    if (m_resource_document.ptr().ptr() == &document && m_resource_id) {
        if (auto id = web_rust_css_image_resources_resource_for_new_user(resources, m_resource_id))
            return id;
    }
    auto id = with_resource_key(document, [&](ReadonlyBytes url, u8 cross_origin, Optional<Vector<u16>> const& integrity, u8 referrer_policy) {
        return web_rust_css_image_resources_resource_for_new_user_with_key(resources, url.data(), url.size(), cross_origin, integrity.has_value(), integrity.has_value() ? integrity->data() : nullptr, integrity.has_value() ? integrity->size() : 0, referrer_policy);
    });
    if (id) {
        m_resource_document = document;
        m_resource_id = id;
    }
    return id;
}

void ImageStyleValue::set_style_sheet(StyleSheetState* style_sheet)
{
    m_style_resource_base_url.clear();
    m_resolved_url.clear();
    m_parent_style_sheet_origin_clean.clear();
    m_should_absolutize_url_for_computed_value = false;

    if (style_sheet)
        update_style_sheet_resource_context(*style_sheet);
}

void ImageStyleValue::update_style_sheet_resource_context(StyleSheetState const& style_sheet)
{
    m_style_resource_base_url = style_sheet.style_resource_base_url();
    m_resolved_url.clear();
    m_parent_style_sheet_origin_clean = style_sheet.is_origin_clean();
    m_should_absolutize_url_for_computed_value = true;
}

void ImageStyleValue::register_client(Client& client) const
{
    auto document = client.document();
    if (!document)
        return;

    auto id = resource_for_new_user(*document);
    if (!id) {
        auto& resources = document->css_image_resources();
        id = with_resource_key(*document, [&](ReadonlyBytes url, u8 cross_origin, Optional<Vector<u16>> const& integrity, u8 referrer_policy) -> u64 {
            auto resource_request = fetch_image(*document);

            // NB: This can only fail if the URL is invalid or ResourceLoader is not initialized, neither of which should be
            //     the case here.
            VERIFY(resource_request);

            return web_rust_css_image_resources_add(resources, url.data(), url.size(), cross_origin, integrity.has_value(), integrity.has_value() ? integrity->data() : nullptr, integrity.has_value() ? integrity->size() : 0, referrer_policy, resource_request.ptr());
        });
        if (!id)
            return;
        m_resource_document = *document;
        m_resource_id = id;
    }

    auto registration = web_rust_css_image_resources_register_client(document->css_image_resources(), id, &client);
    client.m_resource_index = registration.resource_index;
    client.m_client_index = registration.client_index;
    client.m_image_data = registration.image_data;
}

void ImageStyleValue::unregister_client(Client& client) const
{
    client.m_image_data = nullptr;
    auto resource_index = exchange(client.m_resource_index, Client::no_resource);
    if (resource_index == Client::no_resource)
        return;

    // The document holds the resources. A client only loses its document when the document is collected, which
    // collects the resources along with any registrations that are left.
    auto document = client.document();
    if (!document)
        return;

    web_rust_css_image_resources_unregister_client(document->css_image_resources(), resource_index, client.m_client_index);
}

Optional<::URL::URL> ImageStyleValue::resolved_url(DOM::Document const& document) const
{
    if (m_resolved_url.has_value())
        return m_resolved_url;

    auto url = url_text_from_rust_data(m_value->image._0->url);
    if (url.is_empty())
        return {};

    // https://drafts.csswg.org/css-values-4/#local-urls
    // NB: A fragment-only image reference follows the document URL rather than a stylesheet or base element.
    if (url.starts_with(u'#'))
        return DOMURL::parse(url, document.url());
    auto resolved_url = DOMURL::parse(url, style_resource_base_url(document));
    // A value without a base URL of its own follows the document's base URL as that changes.
    if (m_style_resource_base_url.has_value())
        m_resolved_url = resolved_url;
    return resolved_url;
}

::URL::URL ImageStyleValue::style_resource_base_url(DOM::Document const& document) const
{
    return m_style_resource_base_url.value_or_lazy_evaluated([&] {
        return document.relevant_settings_object().api_base_url();
    });
}

ImageStyleValue::Client::Client(DOM::Document& document, ImageStyleValue const& image_style_value)
    : m_image_style_value(image_style_value)
    , m_document(document)
{
    m_image_style_value->register_client(*this);
}

ImageStyleValue::Client::~Client()
{
}

void ImageStyleValue::Client::image_style_value_finalize()
{
    m_image_style_value->unregister_client(*this);
}

void ImageStyleValue::Client::resource_did_update(HTML::DecodedImageData* image_data)
{
    m_image_data = image_data;
    image_style_value_did_update(const_cast<ImageStyleValue&>(*m_image_style_value));
}

String ImageStyleValue::Client::resource_url() const
{
    VERIFY(is_registered_with_resource());
    if (!m_document)
        return {};
    size_t length = 0;
    auto const* url = web_rust_css_image_resources_url(m_document->css_image_resources(), m_resource_index, &length);
    return MUST(String::from_utf8({ url, length }));
}

}
