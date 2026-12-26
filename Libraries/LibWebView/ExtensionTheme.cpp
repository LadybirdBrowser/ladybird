/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/HashMap.h>
#include <AK/JsonArray.h>
#include <AK/JsonObject.h>
#include <AK/NeverDestroyed.h>
#include <AK/Weakable.h>
#include <LibGfx/Bitmap.h>
#include <LibURL/Parser.h>
#include <LibWebCommon/Fetch/Infrastructure/DataURL.h>
#include <LibWebView/Application.h>
#include <LibWebView/BrowsingSession.h>
#include <LibWebView/Extension.h>
#include <LibWebView/ExtensionImageDecoder.h>
#include <LibWebView/ExtensionRegistry.h>
#include <LibWebView/ExtensionTabs.h>
#include <LibWebView/ExtensionTheme.h>
#include <LibWebView/WebContentPage.h>

namespace WebView::ExtensionTheme {

// Load one at a time. An update, reset or unload drops the pending images with the old theme.
class Backgrounds final : public Weakable<Backgrounds> {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit Backgrounds(JsonObject const& images)
    {
        // The frame is the topmost layer. Leave its slot empty if the theme has only additional backgrounds.
        auto frame = images.get_string("theme_frame"sv);
        m_urls.append(frame.has_value() ? *frame : images.get_string("headerURL"sv).value_or({}));
        if (auto additional = images.get_array("additional_backgrounds"sv); additional.has_value()) {
            for (auto const& url : additional->values()) {
                if (m_urls.size() == 16)
                    break;
                m_urls.append(url.is_string() ? url.as_string() : String {});
            }
        }
    }

    void load_next(Extension const&);
    Vector<Gfx::ShareableBitmap> images() const { return m_images.size() == m_urls.size() ? m_images : Vector<Gfx::ShareableBitmap> {}; }

private:
    void decode(Extension const&, ReadonlyBytes);
    void did_decode(Extension const&, RefPtr<Gfx::Bitmap const>);

    Vector<String> m_urls;
    Vector<Gfx::ShareableBitmap> m_images;
    // Bound the memory retained by a theme, including one with many layers.
    size_t m_pixels_remaining { 4 * 1024 * 1024 };
};

// Keep the extension's spelling for getCurrent() and onUpdated. The UI gets parsed colors and decoded images.
struct Theme {
    u64 load_serial;
    String details;
    String colors;
    String properties;
    OwnPtr<Backgrounds> backgrounds;
};

static NeverDestroyed<Optional<Theme>> s_global;
static NeverDestroyed<HashMap<u64, Theme>> s_overrides;
static NeverDestroyed<ApplyTheme> s_apply_theme;

void set_ui(ApplyTheme apply_theme)
{
    *s_apply_theme = move(apply_theme);
}

static Theme const* current(Optional<u64> window_id)
{
    if (window_id.has_value()) {
        if (auto theme = s_overrides->get(*window_id); theme.has_value())
            return &*theme;
    }
    return s_global->has_value() ? &s_global->value() : nullptr;
}

Vector<Gfx::ShareableBitmap> images_for(u64 window_id)
{
    auto theme = current(window_id);
    if (!theme || !theme->backgrounds)
        return {};
    return theme->backgrounds->images();
}

static void apply(u64 window_id)
{
    if (!*s_apply_theme)
        return;
    if (auto key = ExtensionTabs::window_key_of(window_id); key.has_value()) {
        auto theme = current(window_id);
        (*s_apply_theme)(*key, theme ? theme->colors : String {}, theme ? theme->properties : String {}, images_for(window_id));
    }
}

void Backgrounds::load_next(Extension const& extension)
{
    if (m_images.size() == m_urls.size()) {
        for (auto id : ExtensionTabs::window_ids(IsPrivate::No)) {
            if (auto theme = current(id); theme && theme->backgrounds.ptr() == this)
                apply(id);
        }
        return;
    }

    static constexpr size_t maximum_file_size = 4 * MiB;
    auto& source = m_urls[m_images.size()];
    if (m_pixels_remaining == 0 || source.is_empty() || source.bytes().size() > maximum_file_size)
        return did_decode(extension, {});
    auto url = URL::Parser::basic_parse(source);
    if (!url.has_value())
        return did_decode(extension, {});
    if (url->scheme() == "data"sv) {
        auto data = Web::Fetch::Infrastructure::process_data_url(*url);
        if (data.is_error() || !data.value().mime_type.essence().is_one_of("image/png"sv, "image/jpeg"sv))
            return did_decode(extension, {});
        return decode(extension, data.value().body.bytes());
    }
    if (url->scheme() != extension.base_url().scheme() || !url->origin().is_same_origin(extension.base_url().origin()))
        return did_decode(extension, {});
    auto on_read = [weak_this = make_weak_ptr(), extension = NonnullRefPtr { extension }](Optional<ExtensionResource> resource) {
        if (!weak_this)
            return;
        if (!resource.has_value() || resource->data.is_empty() || resource->data.size() > maximum_file_size)
            return weak_this->did_decode(extension, {});
        weak_this->decode(extension, resource->data);
    };
    extension.read_resource_in_background(url->serialize_path(), ExtensionResourceAccess::All, {}, move(on_read), maximum_file_size);
}

void Backgrounds::decode(Extension const& extension, ReadonlyBytes data)
{
    decode_extension_image(data, {}, [weak_this = make_weak_ptr(), extension = NonnullRefPtr { extension }](RefPtr<Gfx::Bitmap const> bitmap) {
        if (weak_this)
            weak_this->did_decode(extension, move(bitmap));
    });
}

void Backgrounds::did_decode(Extension const& extension, RefPtr<Gfx::Bitmap const> bitmap)
{
    Gfx::ShareableBitmap image;
    if (bitmap) {
        auto pixels = static_cast<u64>(bitmap->width()) * bitmap->height();
        if (pixels <= m_pixels_remaining) {
            image = bitmap->to_shareable_bitmap();
            if (image.is_valid())
                m_pixels_remaining -= pixels;
        }
    }
    // A missing image must not change the alignment and tiling of subsequent layers.
    m_images.append(move(image));
    load_next(extension);
}

void window_created(u64 window_id)
{
    if (s_global->has_value())
        apply(window_id);
}

void window_removed(u64 window_id)
{
    s_overrides->remove(window_id);
}

static void changed(Optional<u64> window_id, Theme const* theme)
{
    auto is_private = IsPrivate::No;
    if (window_id.has_value()) {
        auto privacy = ExtensionTabs::window_privacy(*window_id);
        if (!privacy.has_value())
            return;
        is_private = *privacy;
        apply(*window_id);
    } else if (*s_apply_theme) {
        for (auto id : ExtensionTabs::window_ids(IsPrivate::No))
            apply(id);
    }

    // A reset reports an empty theme even when the window now shows a global theme.
    auto const& details = theme ? theme->details : "{}"_string;
    auto arguments = window_id.has_value()
        ? MUST(String::formatted("[{{\"theme\":{},\"windowId\":{}}}]", details, *window_id))
        : MUST(String::formatted("[{{\"theme\":{}}}]", details));
    for (auto const& extension : Application::extension_registry().extensions()) {
        if (!extension->is_loaded() || !extension->may_run_in(is_private))
            continue;
        WebContentPage::for_each_extension_document(*extension, [&](WebContentPage& page, Web::HTML::CrossProcessId document_id) { page.async_deliver_extension_event(document_id, {}, 0, "theme.onUpdated"_string, arguments); }, WebContentPage::IncludeDocumentsToCommit::Yes);
    }
}

void clear_themes_of(Extension const& extension)
{
    auto serial = extension.load_serial();
    auto clear_global = s_global->has_value() && s_global->value().load_serial == serial;
    if (clear_global)
        s_global->clear();
    for (auto id : s_overrides->keys()) {
        if (s_overrides->get(id)->load_serial == serial) {
            s_overrides->remove(id);
            changed(id, nullptr);
        }
    }
    if (clear_global)
        changed({}, nullptr);
}

// windows.WINDOW_ID_CURRENT
static constexpr i64 window_id_current = -2;

// A tab can call the API before the UI tells us its window. Only requests relative to
// that tab have to wait. Without a window ID, update and reset affect the global theme.
bool needs_current_window(StringView function, StringView arguments_json)
{
    auto parsed = JsonValue::from_string(arguments_json);
    if (parsed.is_error() || !parsed.value().is_array() || parsed.value().as_array().is_empty())
        return false;
    auto const& id = parsed.value().as_array().at(0);
    return id.get_i64() == window_id_current || (id.is_null() && function == "getCurrent"sv);
}

ErrorOr<Optional<String>, String> handle_request(Extension const& extension, Optional<u64> current_window, StringView function, StringView arguments_json)
{
    auto read = function == "getCurrent"sv;
    auto update = function == "update"sv;
    if (!read && !extension.has_api_permission("theme"sv))
        return "The extension does not have the theme permission"_string;
    auto parsed = JsonValue::from_string(arguments_json);
    if (parsed.is_error() || !parsed.value().is_array())
        return "Invalid arguments"_string;
    auto const& args = parsed.value().as_array();
    if (args.size() != (update ? 3u : 1u) || (!args.at(0).is_null() && !args.at(0).get_i64().has_value()))
        return "Invalid arguments"_string;

    auto requested_id = args.at(0).get_i64();
    Optional<u64> window_id;
    if (requested_id.has_value()) {
        if (*requested_id == window_id_current)
            window_id = current_window;
        else if (*requested_id > 0)
            window_id = *requested_id;
        auto privacy = window_id.has_value() ? ExtensionTabs::window_privacy(*window_id) : Optional<IsPrivate> {};
        if (!privacy.has_value() || !extension.may_run_in(*privacy))
            return MUST(String::formatted("Invalid window ID: {}", *requested_id));
    }

    if (read) {
        auto theme = current(window_id.has_value() ? window_id : current_window);
        return Optional<String> { theme ? theme->details : R"({"colors":null,"images":null,"properties":null})"_string };
    }

    if (update) {
        if (!args.at(1).is_object() || !args.at(2).is_object())
            return "Invalid arguments"_string;
        auto const& details = args.at(1).as_object();
        auto properties = details.get_object("properties"sv);
        Theme theme { extension.load_serial(), details.serialized(), args.at(2).serialized(), properties.has_value() ? properties->serialized() : String {}, {} };
        if (auto images = details.get_object("images"sv); images.has_value())
            theme.backgrounds = make<Backgrounds>(*images);
        if (window_id.has_value()) {
            s_overrides->set(*window_id, move(theme));
        } else {
            *s_global = move(theme);
            s_overrides->clear();
        }
        auto* updated = current(window_id);
        changed(window_id, updated);
        if (updated->backgrounds)
            updated->backgrounds->load_next(extension);
    } else if (function == "reset"sv) {
        // An extension can replace the current theme, but cannot reset a theme installed by another extension.
        auto theme = current(window_id);
        if (!theme || theme->load_serial != extension.load_serial())
            return Optional<String> {};
        if (window_id.has_value()) {
            s_overrides->remove(*window_id);
        } else {
            s_global->clear();
            // Another extension may have styled an individual window since our global update.
            s_overrides->remove_all_matching([&](auto, Theme const& override_theme) {
                return override_theme.load_serial == extension.load_serial();
            });
        }
        changed(window_id, nullptr);
    }
    return Optional<String> {};
}

}
