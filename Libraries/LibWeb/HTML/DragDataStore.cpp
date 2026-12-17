/*
 * Copyright (c) 2024, Tim Flynn <trflynn89@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <LibWeb/Bindings/Wrappable.h>
#include <LibWeb/Compositor/CompositorHost.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/CanvasRenderingContext2D.h>
#include <LibWeb/HTML/DragDataStore.h>
#include <LibWeb/HTML/HTMLCanvasElement.h>
#include <LibWeb/HTML/HTMLImageElement.h>
#include <LibWeb/HTML/ImageBitmapRenderingContext.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/Painting/PaintingRustBridge.h>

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
void web_rust_drag_data_store_file_data_as_base64(RustDragDataStore const*, size_t index, ErrorOr<String>*);
void web_rust_drag_data_store_add_text(RustDragDataStore const*, FlatPtr type_string, FlatPtr data);
void web_rust_drag_data_store_add_file(RustDragDataStore const*, FlatPtr type_string, NativeFileBytes data, FlatPtr name);

void web_drag_data_store_delete_byte_buffer(ByteBuffer*);
void web_drag_data_store_encode_file_data(ReadonlyBytes, ErrorOr<String>*);
DragImage* web_drag_data_store_generate_drag_image(DOM::Element&);
void web_drag_data_store_delete_drag_image(DragImage*);
DragImage* web_drag_data_store_generate_default_feedback(DOM::Element&, double drag_origin_x, double drag_origin_y, double* hot_spot_x, double* hot_spot_y);
void web_drag_data_store_show_drag_image(DOM::Document&, DragImage const*, double hot_spot_x, double hot_spot_y, double x, double y, u64 input_event_id);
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

DragDataStore::Item DragDataStore::item_at(size_t index) const
{
    auto item = web_rust_drag_data_store_item(m_store, index);
    return {
        Utf16FlyString::adopt_raw(item.type_string),
        Utf16String::adopt_raw(item.data),
        item.is_file,
    };
}

ErrorOr<String> DragDataStore::file_data_as_base64(size_t index) const
{
    ErrorOr<String> result { String {} };
    web_rust_drag_data_store_file_data_as_base64(m_store, index, &result);
    return result;
}

void web_drag_data_store_delete_byte_buffer(ByteBuffer* owner)
{
    delete owner;
}

static Optional<DragImage> generate_drag_image(DOM::Element& element)
{
    auto& page = element.document().page();
    if (!page.has_compositor_host())
        return {};
    auto& compositor_host = page.compositor_host();

    if (auto* image_element = as_if<HTMLImageElement>(element)) {
        CSSPixelSize natural_size { image_element->natural_width(), image_element->natural_height() };
        if (natural_size.is_empty())
            return DragImage {};
        auto device_size = natural_size.to_type<double>().scaled(page.client().device_pixels_per_css_pixel()).to_rounded<int>();
        auto frame = shown_image_of(*image_element)->default_frame(device_size);
        return DragImage { frame.has_value() ? Painting::snapshot_image_frame(compositor_host, *frame, device_size) : nullptr, natural_size };
    }

    if (auto* canvas = as_if<HTMLCanvasElement>(element)) {
        // NB: A 2D canvas without a box presents nothing on its own.
        if (auto context = canvas->canvas_rendering_context_2d())
            context->prepare_for_compositing();
        else
            canvas->prepare_for_compositing();
        compositor_host.flush_canvas_2d_stream();
        auto size = canvas->bitmap_size_for_canvas();
        if (size.is_empty())
            return {};
        // NB: The output bitmap of an ImageBitmapRenderingContext is drawn as the image of the canvas.
        if (auto* context = canvas->canvas_bitmap_renderer_context(); context && !context->is_blank())
            return DragImage { Painting::snapshot_image_frame(compositor_host, *context->frame(), size), size.to_type<CSSPixels>() };
        return DragImage { Painting::snapshot_canvas(compositor_host, canvas->canvas_id(), size), size.to_type<CSSPixels>() };
    }

    auto snapshot = element.document().snapshot_element(element);
    if (!snapshot.has_value())
        return {};
    return DragImage { move(snapshot->snapshot), snapshot->size };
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
    auto snapshot = element.document().snapshot_element(element, maximum_size, drag_origin);
    if (!snapshot.has_value())
        return nullptr;
    *hot_spot_x = snapshot->point_in_raster.x().to_double();
    *hot_spot_y = snapshot->point_in_raster.y().to_double();
    return new DragImage { move(snapshot->snapshot), snapshot->size };
}

void web_drag_data_store_show_drag_image(DOM::Document& document, DragImage const* image, double hot_spot_x, double hot_spot_y, double x, double y, u64 input_event_id)
{
    if (!image) {
        document.hide_drag_image();
        return;
    }
    if (!image->snapshot)
        return;
    document.show_drag_image(*image->snapshot, image->size, { CSSPixels(hot_spot_x), CSSPixels(hot_spot_y) }, { CSSPixels(x), CSSPixels(y) }, input_event_id);
}

void web_drag_data_store_encode_file_data(ReadonlyBytes bytes, ErrorOr<String>* result)
{
    *result = AK::encode_base64(bytes);
}

}
