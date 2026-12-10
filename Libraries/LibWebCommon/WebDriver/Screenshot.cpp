/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Base64.h>
#include <AK/JsonObject.h>
#include <AK/MemoryStream.h>
#include <LibGfx/Bitmap.h>
#include <LibGfx/ImageFormats/JPEGWriter.h>
#include <LibGfx/ImageFormats/PNGWriter.h>
#include <LibWebCommon/Page/Screenshot.h>
#include <LibWebCommon/WebDriver/Screenshot.h>

namespace Web::WebDriver {

static constexpr auto take_screenshot_command = "take_screenshot"sv;
static constexpr auto take_element_screenshot_command = "take_element_screenshot"sv;
static constexpr auto capture_screenshot_command = "browsingContext.captureScreenshot"sv;

bool is_screenshot_command(StringView name)
{
    return name.is_one_of(take_screenshot_command, take_element_screenshot_command, capture_screenshot_command);
}

static Error unable_to_capture_screen(StringView message)
{
    return Error::from_code(ErrorCode::UnableToCaptureScreen, message);
}

JsonValue serialize_framebuffer_region(Gfx::IntRect region)
{
    JsonObject object;
    object.set("x"sv, region.x());
    object.set("y"sv, region.y());
    object.set("width"sv, region.width());
    object.set("height"sv, region.height());
    return object;
}

JsonValue serialize_framebuffer_rendering(Gfx::IntSize canvas_size, Optional<String> const& format_type, Optional<double> format_quality)
{
    JsonObject object;
    object.set("width"sv, canvas_size.width());
    object.set("height"sv, canvas_size.height());
    if (format_type.has_value())
        object.set("type"sv, *format_type);
    if (format_quality.has_value())
        object.set("quality"sv, *format_quality);
    return object;
}

static Optional<Gfx::IntSize> canvas_size(JsonObject const& object)
{
    auto width = object.get_integer<int>("width"sv);
    auto height = object.get_integer<int>("height"sv);
    if (!width.has_value() || !height.has_value())
        return {};
    if (*width <= 0 || *height <= 0 || *width > maximum_screenshot_dimension || *height > maximum_screenshot_dimension)
        return {};
    return Gfx::IntSize { *width, *height };
}

// https://w3c.github.io/webdriver/#dfn-draw-a-bounding-box-from-the-framebuffer
// NB: WebContent takes steps 1 to 3, and names the region of the framebuffer that step 6 draws.
static ErrorOr<NonnullRefPtr<Gfx::Bitmap>, Error> draw_a_bounding_box_from_the_framebuffer(Gfx::Bitmap const& framebuffer, JsonObject const& region)
{
    auto x = region.get_integer<int>("x"sv);
    auto y = region.get_integer<int>("y"sv);
    auto paint_size = canvas_size(region);
    if (!x.has_value() || !y.has_value() || !paint_size.has_value())
        return unable_to_capture_screen("Invalid screenshot dimensions"sv);
    // The region's corners are within the largest screenshot's dimensions of the framebuffer's, so they can be reached
    // pixel by pixel without overflowing.
    auto is_within_reach = [](int coordinate) {
        return coordinate >= -maximum_screenshot_dimension && coordinate <= maximum_screenshot_dimension;
    };
    if (!is_within_reach(*x) || !is_within_reach(*y))
        return unable_to_capture_screen("Invalid screenshot dimensions"sv);

    // 4. Let canvas be a new canvas element, and set its width and height to paint width and paint height, respectively.
    // 5. Let context, a canvas context mode, be the result of invoking the 2D context creation algorithm given canvas as
    //    the target.
    // 6. Complete implementation specific steps equivalent to drawing the region of the framebuffer specified by the
    //    following coordinates onto context:
    //    - X coordinate: rectangle x coordinate
    //    - Y coordinate: rectangle y coordinate
    //    - Width: paint width
    //    - Height: paint height
    // NB: The canvas is a bitmap of the region, which can start outside the framebuffer, where nothing is drawn.
    auto canvas = framebuffer.cropped({ *x, *y, paint_size->width(), paint_size->height() }, Gfx::Color::Transparent);
    if (canvas.is_error())
        return unable_to_capture_screen("Unable to allocate the screenshot"sv);

    // 7. Return success with canvas.
    return canvas.release_value();
}

// https://w3c.github.io/webdriver/#dfn-encoding-a-canvas-as-base64
static Response encoding_a_canvas_as_base64(Gfx::Bitmap const& canvas)
{
    // 1. If the canvas element’s bitmap’s origin-clean flag is set to false, return error with error code unable to
    //    capture screen.
    // NB: The canvas holds nothing but the framebuffer, so its bitmap is origin-clean.

    // 2. If the canvas element’s bitmap has no pixels (i.e. either its horizontal dimension or vertical dimension is
    //    zero) then return error with error code unable to capture screen.
    if (canvas.size().is_empty())
        return unable_to_capture_screen("Captured screenshot is empty"sv);

    // 3. Let file be a serialization of the canvas element’s bitmap as a file, using "image/png" as an argument.
    Gfx::PNGWriterOptions png_options;
    png_options.compression = Gfx::PNGCompression::Fast;
    auto file = Gfx::PNGWriter::encode(canvas, png_options);
    if (file.is_error())
        return unable_to_capture_screen("Failed to serialize canvas"sv);

    // 4. Let data url be a data: URL representing file. [RFC2397]
    // 5. Let index be the index of "," in data url.
    // 6. Let encoded string be a substring of data url using (index + 1) as the start argument.
    // NB: That substring is file's base64 encoding.
    auto encoded_string = encode_base64(file.value());
    if (encoded_string.is_error())
        return unable_to_capture_screen("Failed to serialize canvas"sv);

    // 7. Return success with data encoded string.
    return JsonValue { encoded_string.release_value() };
}

// https://w3c.github.io/webdriver-bidi/#render-document-to-a-canvas
// NB: WebContent takes the other steps, and names the size of the canvas.
static ErrorOr<NonnullRefPtr<Gfx::Bitmap>, Error> render_document_to_a_canvas(Gfx::Bitmap const& framebuffer, Gfx::IntSize canvas_size)
{
    // 14. Complete implementation specific steps equivalent to painting the region of document's framebuffer specified by
    //     source rectangle on the region of canvas context's output bitmap specified by destination rectangle.
    // NB: The source rectangle is the framebuffer, and its pixels are scaled by picking the nearest one.
    if (framebuffer.size() == canvas_size)
        return NonnullRefPtr { const_cast<Gfx::Bitmap&>(framebuffer) };

    auto canvas_or_error = Gfx::Bitmap::create(framebuffer.format(), framebuffer.alpha_type(), canvas_size);
    if (canvas_or_error.is_error())
        return unable_to_capture_screen("Unable to scale the screenshot"sv);
    auto canvas = canvas_or_error.release_value();
    for (int y = 0; y < canvas_size.height(); y++) {
        auto source_y = min(framebuffer.height() - 1, static_cast<int>((static_cast<double>(y) + 0.5) * framebuffer.height() / canvas_size.height()));
        for (int x = 0; x < canvas_size.width(); x++) {
            auto source_x = min(framebuffer.width() - 1, static_cast<int>((static_cast<double>(x) + 0.5) * framebuffer.width() / canvas_size.width()));
            canvas->set_pixel(x, y, framebuffer.get_pixel(source_x, source_y));
        }
    }
    return canvas;
}

// https://w3c.github.io/webdriver-bidi/#encode-a-canvas-as-base64
static Response encode_a_canvas_as_base64(Gfx::Bitmap const& canvas, Optional<String> const& type, Optional<double> quality)
{
    // 1. If format is not null, let type be the type field of format, and let quality be the quality field of format.
    // 2. Otherwise, let type be "image/png" and let quality be undefined.
    // 3. Let file be a serialization of the bitmap as a file for canvas with type and quality.
    // https://html.spec.whatwg.org/multipage/canvas.html#a-serialisation-of-the-bitmap-as-a-file
    // NB: A type that is not supported serializes the bitmap as image/png.
    ByteBuffer file;
    if (type.has_value() && *type == "image/jpeg"sv) {
        AllocatingMemoryStream stream;
        Gfx::JPEGEncoderOptions options;
        if (quality.has_value())
            options.quality = static_cast<u8>(clamp(*quality, 0.0, 1.0) * 100);
        if (Gfx::JPEGWriter::encode(stream, canvas, options).is_error())
            return unable_to_capture_screen("Failed to serialize the screenshot"sv);
        auto data = stream.read_until_eof();
        if (data.is_error())
            return unable_to_capture_screen("Failed to serialize the screenshot"sv);
        file = data.release_value();
    } else {
        auto encoded = Gfx::PNGWriter::encode(canvas);
        if (encoded.is_error())
            return unable_to_capture_screen("Failed to serialize the screenshot"sv);
        file = encoded.release_value();
    }

    // 4. Let encoded string be the forgiving-base64 encode of file.
    auto encoded_string = encode_base64(file);
    if (encoded_string.is_error())
        return unable_to_capture_screen("Failed to serialize the screenshot"sv);

    // 5. Return success with data encoded string.
    return JsonValue { encoded_string.release_value() };
}

Response complete_screenshot_command(StringView name, Gfx::Bitmap const& framebuffer, JsonValue const& content_response)
{
    if (!content_response.is_object())
        return unable_to_capture_screen("Invalid screenshot dimensions"sv);
    auto const& object = content_response.as_object();

    if (name == capture_screenshot_command) {
        auto size = canvas_size(object);
        if (!size.has_value())
            return unable_to_capture_screen("Invalid screenshot dimensions"sv);
        auto canvas = render_document_to_a_canvas(framebuffer, *size);
        if (canvas.is_error())
            return canvas.release_error();

        // https://w3c.github.io/webdriver-bidi/#command-browsingContext-captureScreenshot
        // 14. Let format be the format field of command parameters.
        Optional<String> type;
        if (auto value = object.get_string("type"sv); value.has_value())
            type = *value;
        auto quality = object.get_double_with_precision_loss("quality"sv);

        // 15. Let encoding result be the result of trying to encode a canvas as Base64 with canvas and format.
        auto encoding_result = encode_a_canvas_as_base64(*canvas.value(), type, quality);
        if (encoding_result.is_error())
            return encoding_result;

        // 16. Let body be a map matching the browsingContext.CaptureScreenshotResult production, with the data field set
        //     to encoding result.
        JsonObject body;
        body.set("data"sv, encoding_result.release_value());

        // 17. Return success with data body.
        return JsonValue { move(body) };
    }

    VERIFY(name.is_one_of(take_screenshot_command, take_element_screenshot_command));
    auto canvas = draw_a_bounding_box_from_the_framebuffer(framebuffer, object);
    if (canvas.is_error())
        return canvas.release_error();
    return encoding_a_canvas_as_base64(*canvas.value());
}

}
