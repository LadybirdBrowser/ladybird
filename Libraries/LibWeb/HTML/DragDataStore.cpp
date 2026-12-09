/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/DragDataStore.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintingRustBridge.h>
#include <LibWebCommon/FileAPI/FileGrant.h>

namespace Web::HTML {

struct DragDataStoreItemView {
    FlatPtr type_string;
    FlatPtr data;
    bool is_file;
};

struct NativeFileBytes {
    ByteBuffer* owner;
    u8 const* data;
    size_t length;
};

extern "C" {

// Defined in Bindings/Rust/src/html/drag_data_store.rs.
RustDragDataStore* web_rust_drag_data_store_create();
void web_rust_drag_data_store_unref(RustDragDataStore*);
void web_rust_drag_data_store_set_mode(RustDragDataStore const*, DragDataStore::Mode);
size_t web_rust_drag_data_store_size(RustDragDataStore const*);
DragDataStoreItemView web_rust_drag_data_store_item(RustDragDataStore const*, size_t index);
bool web_rust_drag_data_store_file_data_as_base64(RustDragDataStore const*, size_t index, EnvironmentSettingsObject*, ErrorOr<String>*);
void web_rust_drag_data_store_add_text(RustDragDataStore const*, FlatPtr type_string, FlatPtr data);
void web_rust_drag_data_store_add_file(RustDragDataStore const*, FlatPtr type_string, NativeFileBytes data, FlatPtr name);
void web_rust_drag_data_store_add_granted_file(RustDragDataStore const*, FlatPtr type_string, FileAPI::FileGrant* grant, FlatPtr name);

void web_drag_data_store_delete_byte_buffer(ByteBuffer*);
void web_drag_data_store_encode_file_data(ReadonlyBytes, ErrorOr<String>*);
DragImage* web_drag_data_store_generate_drag_image(DOM::Element&);
void web_drag_data_store_delete_drag_image(DragImage*);
DragImage* web_drag_data_store_generate_default_feedback(DOM::Element&, double drag_origin_x, double drag_origin_y, double* hot_spot_x, double* hot_spot_y);
void web_drag_data_store_set_drag_image_overlay(DOM::Document&, DragImage const*, double hot_spot_x, double hot_spot_y, double x, double y);
}

NonnullRefPtr<DragDataStore> DragDataStore::create()
{
    return adopt_ref(*new DragDataStore(web_rust_drag_data_store_create()));
}

DragDataStore::DragDataStore(RustDragDataStore* store)
    : m_store(store)
{
}

DragDataStore::~DragDataStore()
{
    web_rust_drag_data_store_unref(m_store);
}

size_t DragDataStore::size() const
{
    return web_rust_drag_data_store_size(m_store);
}

void DragDataStore::set_mode(Mode mode)
{
    // These values match Mode in Bindings/Rust/src/html/drag_data_store.rs.
    static_assert(to_underlying(Mode::ReadWrite) == 0);
    static_assert(to_underlying(Mode::ReadOnly) == 1);
    static_assert(to_underlying(Mode::Protected) == 2);
    web_rust_drag_data_store_set_mode(m_store, mode);
}

void DragDataStore::add_text(Utf16FlyString const& type_string, Utf16String const& data)
{
    web_rust_drag_data_store_add_text(m_store, type_string.raw_identity(), data.raw_identity());
}

void DragDataStore::add_file(Utf16FlyString const& type_string, ByteBuffer data, Utf16String const& name)
{
    auto* owner = new ByteBuffer(move(data));
    auto bytes = owner->bytes();
    web_rust_drag_data_store_add_file(m_store, type_string.raw_identity(), { owner, bytes.data(), bytes.size() }, name.raw_identity());
}

void DragDataStore::add_granted_file(Utf16FlyString const& type_string, NonnullRefPtr<FileAPI::FileGrant> grant, Utf16String const& name)
{
    web_rust_drag_data_store_add_granted_file(m_store, type_string.raw_identity(), &grant.leak_ref(), name.raw_identity());
}

DragDataStore::Item DragDataStore::item_at(size_t index) const
{
    auto item = web_rust_drag_data_store_item(m_store, index);
    return {
        Utf16FlyString::adopt_raw(item.type_string),
        Utf16String::adopt_raw(item.data),
        item.is_file,
    };
}

ErrorOr<String> DragDataStore::file_data_as_base64(size_t index, EnvironmentSettingsObject& settings_object) const
{
    ErrorOr<String> result { String {} };
    if (!web_rust_drag_data_store_file_data_as_base64(m_store, index, &settings_object, &result))
        return Error::from_string_literal("The file could not be read, or has changed since it was chosen");
    return result;
}

void web_drag_data_store_delete_byte_buffer(ByteBuffer* owner)
{
    delete owner;
}

static Optional<DragImage> generate_drag_image(DOM::Element& element)
{
    if (auto* image_element = as_if<HTMLImageElement>(element)) {
        CSSPixelSize natural_size { image_element->natural_width(), image_element->natural_height() };
        if (natural_size.is_empty())
            return DragImage {};
        auto device_pixels_per_css_pixel = element.document().page().client().device_pixels_per_css_pixel();
        return DragImage { image_element->default_image_frame(natural_size.to_type<double>().scaled(device_pixels_per_css_pixel).to_rounded<int>()), natural_size };
    }

    if (auto* canvas = as_if<HTMLCanvasElement>(element)) {
        canvas->prepare_for_compositing();
        auto frame = canvas->get_frame_from_surface();
        if (!frame.has_value())
            return {};
        auto size = frame->size().to_type<CSSPixels>();
        return DragImage { move(frame), size };
    }

    auto raster = element.document().rasterize_element(element);
    if (!raster.has_value())
        return {};
    return DragImage { move(raster->frame), raster->size };
}

DragImage* web_drag_data_store_generate_drag_image(DOM::Element& element)
{
    auto image = generate_drag_image(element);
    if (!image.has_value())
        return nullptr;
    return new DragImage { image.release_value() };
}

void web_drag_data_store_delete_drag_image(DragImage* image)
{
    delete image;
}

DragImage* web_drag_data_store_generate_default_feedback(DOM::Element& element, double drag_origin_x, double drag_origin_y, double* hot_spot_x, double* hot_spot_y)
{
#if defined(AK_OS_MACOS)
    static constexpr CSSPixels MAXIMUM_IMAGE_DIMENSION = 400;
#else
    static constexpr CSSPixels MAXIMUM_IMAGE_DIMENSION = 200;
#endif
    Optional<CSSPixelSize> maximum_size;
    if (is<HTMLImageElement>(element))
        maximum_size = CSSPixelSize { MAXIMUM_IMAGE_DIMENSION, MAXIMUM_IMAGE_DIMENSION };
    CSSPixelPoint drag_origin { CSSPixels(drag_origin_x), CSSPixels(drag_origin_y) };
    auto raster = element.document().rasterize_element(element, maximum_size, drag_origin);
    if (!raster.has_value())
        return nullptr;
    *hot_spot_x = raster->point_in_raster.x().to_double();
    *hot_spot_y = raster->point_in_raster.y().to_double();
    return new DragImage { move(raster->frame), raster->size };
}

void web_drag_data_store_set_drag_image_overlay(DOM::Document& document, DragImage const* image, double hot_spot_x, double hot_spot_y, double x, double y)
{
    if (!image) {
        document.set_drag_image_overlay({});
        return;
    }
    if (!image->frame.has_value())
        return;
    CSSPixelPoint position { CSSPixels(x), CSSPixels(y) };
    CSSPixelPoint hot_spot { CSSPixels(hot_spot_x), CSSPixels(hot_spot_y) };
    document.set_drag_image_overlay(Painting::DragImageOverlay { *image->frame, { position - hot_spot, image->size } });
}

void web_drag_data_store_encode_file_data(ReadonlyBytes bytes, ErrorOr<String>* result)
{
    *result = AK::encode_base64(bytes);
}

}
