/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/JsonArray.h>
#include <AK/RefCounted.h>
#include <AK/Weakable.h>
#include <LibGC/Function.h>
#include <LibGC/Heap.h>
#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/DocumentObserver.h>
#include <LibWeb/DOM/Element.h>
#include <LibWeb/HTML/LocalNavigable.h>
#include <LibWeb/HTML/PaintConfig.h>
#include <LibWeb/HTML/Scripting/TemporaryExecutionContext.h>
#include <LibWeb/HTML/Window.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/BiDi/BiDi.h>
#include <LibWeb/WebDriver/BiDi/BrowsingContext.h>
#include <LibWeb/WebDriver/BiDi/RemoteValue.h>
#include <LibWebCommon/Page/Screenshot.h>
#include <LibWebCommon/WebDriver/Screenshot.h>

namespace Web::WebDriver::BiDi {

extern "C" {
// Defined in Bindings/Rust/src/html/animation_frame_callbacks.rs.
u32 web_html_window_add_animation_frame_steps(HTML::Window&, GC::Function<void(double)>&, bool after_callbacks);
void web_html_window_remove_animation_frame_steps(HTML::Window&, u32 handle);
}

static Error invalid_argument(StringView message)
{
    return Error::from_code(ErrorCode::InvalidArgument, message);
}

struct Rect {
    double x { 0 };
    double y { 0 };
    double width { 0 };
    double height { 0 };
};

// https://w3c.github.io/webdriver-bidi/#normalize-rect
static Rect normalize_rect(Rect rect)
{
    // 1. Let x be rect's x coordinate.
    // 2. Let y be rect's y coordinate.
    // 3. Let width be rect's width dimension.
    // 4. Let height be rect's height dimension.
    // 5. If width is less than 0, set x to x + width and then set width to -width.
    if (rect.width < 0) {
        rect.x += rect.width;
        rect.width = -rect.width;
    }

    // 6. If height is less than 0, set y to y + height and then set height to -height.
    if (rect.height < 0) {
        rect.y += rect.height;
        rect.height = -rect.height;
    }

    // 7. Return a new DOMRectReadOnly with x coordinate x, y coordinate y, width dimension width and height dimension
    //    height.
    return rect;
}

// https://w3c.github.io/webdriver-bidi/#rectangle-intersection
static Rect rectangle_intersection(Rect rect1, Rect rect2)
{
    // 1. Let rect1 be normalize rect with rect1.
    rect1 = normalize_rect(rect1);

    // 2. Let rect2 be normalize rect with rect2.
    rect2 = normalize_rect(rect2);

    // 3. Let x1_0 be rect1's x coordinate.
    // 4. Let x2_0 be rect2's x coordinate.
    // 5. Let x1_1 be rect1's x coordinate plus rect1's width dimension.
    // 6. Let x2_1 be rect2's x coordinate plus rect2's width dimension.
    // 7. Let x_0 be the maximum element of «x1_0, x2_0».
    auto x_0 = max(rect1.x, rect2.x);

    // 8. Let x_1 be the minimum element of «x1_1, x2_1».
    auto x_1 = min(rect1.x + rect1.width, rect2.x + rect2.width);

    // 9. Let y1_0 be rect1's y coordinate.
    // 10. Let y2_0 be rect2's y coordinate.
    // 11. Let y1_1 be rect1's y coordinate plus rect1's height dimension.
    // 12. Let y2_1 be rect2's y coordinate plus rect2's height dimension.
    // 13. Let y_0 be the maximum element of «y1_0, y2_0».
    auto y_0 = max(rect1.y, rect2.y);

    // 14. Let y_1 be the minimum element of «y1_1, y2_1».
    auto y_1 = min(rect1.y + rect1.height, rect2.y + rect2.height);

    // 15. If x_1 is less than x_0, let width be 0. Otherwise let width be x_1 - x_0.
    auto width = x_1 < x_0 ? 0 : x_1 - x_0;

    // 16. If y_1 is less than y_0, let height be 0. Otherwise let height be y_1 - y_0.
    auto height = y_1 < y_0 ? 0 : y_1 - y_0;

    // 17. Return a new DOMRectReadOnly with x coordinate x_0, y coordinate y_0, width dimension width and height
    //     dimension height.
    return { x_0, y_0, width, height };
}

// https://w3c.github.io/webdriver-bidi/#round-a-number
static double round_a_number(double number)
{
    // 1. If number is not finite or number is an integral Number, return number.
    if (!isfinite(number) || trunc(number) == number)
        return number;

    // 2. If number < 0.5𝔽 and number > +0𝔽, return +0𝔽.
    if (number < 0.5 && number > 0)
        return 0;

    // 3. If number < -0𝔽 and n ≥ -0.5𝔽, return -0𝔽.
    if (number < 0 && number >= -0.5)
        return -0.0;

    // 4. Return the integral Number closest to number, preferring the Number closer to +∞ in the case of a tie.
    return floor(number + 0.5);
}

// https://w3c.github.io/webdriver-bidi/#get-the-origin-rectangle
static Rect get_the_origin_rectangle(DOM::Document& document, StringView origin)
{
    // 1. If origin is "viewport":
    if (origin == "viewport"sv) {
        // 1. Let viewport be document's visual viewport.
        auto viewport = DOM::RustFFI::rust_dom_visual_viewport_metrics(&document);

        // 2. Let viewport rect be a DOMRectReadOnly with x coordinate viewport page left, y coordinate viewport page top,
        //    width dimension viewport width, and height dimension viewport height.
        // 3. Return success with data viewport rect.
        return { viewport.page_left, viewport.page_top, viewport.width, viewport.height };
    }

    // 2. Assert: origin is "document".
    VERIFY(origin == "document"sv);

    // 3. Let document element be the document element for document.
    auto document_element = document.document_element();
    if (!document_element)
        return {};

    // 4. Let document rect be a DOMRectReadOnly with x coordinate 0, y coordinate 0, width dimension document element
    //    scroll height, and height dimension document element scroll width.
    // NB: This swaps the scroll width and height of the document element, which the rectangle is the size of.
    // 5. Return success with data document rect.
    return { 0, 0, DOM::RustFFI::rust_dom_element_layout_metric(document_element, DOM::RustFFI::LayoutMetric::ScrollWidth), DOM::RustFFI::rust_dom_element_layout_metric(document_element, DOM::RustFFI::LayoutMetric::ScrollHeight) };
}

// https://w3c.github.io/webdriver-bidi/#command-browsingContext-captureScreenshot
void capture_screenshot(HTML::Navigable& navigable, JsonObject const& params, Compositing::ScreenshotRequestId request_id, OnCommandComplete on_complete)
{
    // 1. Let navigable id be the value of the context field of command parameters if present, or null otherwise.
    // 2. Let navigable be the result of trying to get a navigable with navigable id.
    auto* local_navigable = as_if<HTML::LocalNavigable>(navigable);
    if (!local_navigable || !local_navigable->active_document() || !local_navigable->active_window())
        return on_complete->function()(Error::from_code(ErrorCode::NoSuchFrame, "Browsing context not found"sv));

    // NB: The parameters are checked before the screenshot is captured.
    // 6. Let origin be the value of the context field of command parameters if present, or "viewport" otherwise.
    // NB: This means the origin field.
    auto origin = "viewport"_string;
    if (auto value = params.get("origin"sv); value.has_value()) {
        if (!value->is_string() || !value->as_string().is_one_of("viewport"sv, "document"sv))
            return on_complete->function()(invalid_argument("Parameter 'origin' must be \"viewport\" or \"document\""sv));
        origin = value->as_string();
    }

    Optional<String> format_type;
    Optional<double> format_quality;
    if (auto value = params.get("format"sv); value.has_value()) {
        // browsingContext.ImageFormat = { type: text, ? quality: 0.0..1.0 }
        if (!value->is_object() || !value->as_object().get_string("type"sv).has_value())
            return on_complete->function()(invalid_argument("Parameter 'format' must be an image format"sv));
        format_type = *value->as_object().get_string("type"sv);
        if (auto quality = value->as_object().get("quality"sv); quality.has_value()) {
            auto number = quality->get_number_with_precision_loss<double>();
            if (!number.has_value() || *number < 0 || *number > 1)
                return on_complete->function()(invalid_argument("The quality of the image format must be between 0 and 1"sv));
            format_quality = number;
        }
    }

    Optional<JsonObject> clip;
    if (auto value = params.get("clip"sv); value.has_value()) {
        if (!value->is_object())
            return on_complete->function()(invalid_argument("Parameter 'clip' must be a clip rectangle"sv));
        auto const& clip_object = value->as_object();
        auto type = clip_object.get_string("type"sv);
        if (type == "box"sv) {
            // browsingContext.BoxClipRectangle = { type: "box", x: float, y: float, width: float, height: float }
            for (auto field : { "x"sv, "y"sv, "width"sv, "height"sv }) {
                auto field_value = clip_object.get(field);
                if (!field_value.has_value() || !field_value->is_number())
                    return on_complete->function()(invalid_argument("A box clip rectangle must have numbers for x, y, width and height"sv));
            }
        } else if (type == "element"sv) {
            // browsingContext.ElementClipRectangle = { type: "element", element: script.SharedReference }
            auto element = clip_object.get("element"sv);
            if (!element.has_value() || !element->is_object() || !element->as_object().get_string("sharedId"sv).has_value())
                return on_complete->function()(invalid_argument("An element clip rectangle must have a shared reference"sv));
            if (auto handle = element->as_object().get("handle"sv); handle.has_value() && !handle->is_string())
                return on_complete->function()(invalid_argument("The handle of a shared reference must be a string"sv));
        } else {
            return on_complete->function()(invalid_argument("Parameter 'clip' must be a clip rectangle"sv));
        }
        clip = clip_object;
    }

    Optional<u64> max_width;
    Optional<u64> max_height;
    if (auto value = params.get("imageSize"sv); value.has_value()) {
        // browsingContext.ImageSize = { ? maxWidth: (js-uint .ge 1), ? maxHeight: (js-uint .ge 1) }
        if (!value->is_object())
            return on_complete->function()(invalid_argument("Parameter 'imageSize' must be an image size"sv));
        if (auto width = value->as_object().get("maxWidth"sv); width.has_value()) {
            max_width = as_js_uint(*width);
            if (!max_width.has_value() || *max_width < 1)
                return on_complete->function()(invalid_argument("The maxWidth of the image size must be an integer greater than 0"sv));
        }
        if (auto height = value->as_object().get("maxHeight"sv); height.has_value()) {
            max_height = as_js_uint(*height);
            if (!max_height.has_value() || *max_height < 1)
                return on_complete->function()(invalid_argument("The maxHeight of the image size must be an integer greater than 0"sv));
        }
    }

    // 3. If the implementation is unable to capture a screenshot of navigable for any reason then return error with
    //    error code unsupported operation.

    // 4. Let document be navigable's active document.
    GC::Ref document = *local_navigable->active_document();
    auto window = local_navigable->active_window();
    if (document->hidden() || !document->is_fully_active())
        return on_complete->function()(Error::from_code(ErrorCode::UnsupportedOperation, "Unable to capture a screenshot of an inactive or hidden navigable"sv));

    // NB: Visibility and activity changes complete a pending capture without waiting for its callback to be collected.
    struct State : RefCounted<State>
        , Weakable<State> {
        GC_HOLDS_NO_CELL_EDGES;

        AK_ALLOC_WITH_KMALLOC;

        GC::Root<GC::Function<void(Response)>> on_complete;
        GC::Root<DOM::DocumentObserver> observer;
        Optional<WebIDL::UnsignedLong> callback_id;

        void stop_waiting_for_frame()
        {
            if (!observer)
                return;
            if (auto window = observer->document()->window(); window && callback_id.has_value())
                web_html_window_remove_animation_frame_steps(*window, *callback_id);
            callback_id.clear();
            observer->set_document_became_inactive(nullptr);
            observer->set_document_visibility_state_observer(nullptr);
            observer = {};
        }

        void finish(Response response)
        {
            auto callback = move(on_complete);
            stop_waiting_for_frame();
            if (callback)
                callback->function()(move(response));
        }

        void complete(Response response)
        {
            // NB: Removing the callback may release the last other reference to this state.
            auto protect = NonnullRefPtr { *this };
            finish(move(response));
        }

        void fail()
        {
            complete(Error::from_code(ErrorCode::UnsupportedOperation, "Unable to capture a screenshot of the navigable"sv));
        }

        ~State()
        {
            finish(Error::from_code(ErrorCode::UnsupportedOperation, "Unable to capture a screenshot of the navigable"sv));
        }
    };
    auto state = adopt_ref(*new State);
    state->on_complete = move(on_complete);
    state->observer = DOM::DocumentObserver::create(document);
    state->observer->set_document_became_inactive(GC::create_function(GC::Heap::the(), GC::captures(state->make_weak_ptr()), [](auto& weak_state) {
        if (weak_state)
            weak_state->fail();
    }));
    state->observer->set_document_visibility_state_observer(GC::create_function(GC::Heap::the(), GC::captures(state->make_weak_ptr()), [](auto& weak_state, HTML::VisibilityState visibility) {
        if (visibility == HTML::VisibilityState::Hidden && weak_state)
            weak_state->fail();
    }));

    // 5. Immediately after the next invocation of the run the animation frame callbacks algorithm for document:
    state->callback_id = web_html_window_add_animation_frame_steps(*window, *GC::create_function(GC::Heap::the(), GC::captures(state, document, GC::Ref { *local_navigable }, move(origin), move(clip), max_width, max_height, move(format_type), format_quality, request_id), [](auto& state, auto& document, auto& navigable, auto& origin, auto& clip, auto& max_width, auto& max_height, auto& format_type, auto& format_quality, auto& request_id, double) {
        if (!state->on_complete)
            return;
        state->stop_waiting_for_frame();
        if (document->hidden() || !document->is_fully_active() || navigable->active_document() != document)
            return state->fail();
        auto& settings = document->relevant_settings_object();
        HTML::TemporaryExecutionContext execution_context { settings };

        // NB: A viewport change can leave layout stale when the animation frame callback runs.
        document->update_layout(DOM::UpdateLayoutReason::ProcessScreenshot);
        // NB: What is outside the viewport may have skipped its contents, which the screenshot shows.
        if (origin == "document"sv) {
            DOM::RustFFI::rust_dom_show_contents_of_auto_content_visibility(document.ptr());
            document->update_layout(DOM::UpdateLayoutReason::ProcessScreenshot);
        }

        // 7. Let origin rect be the result of trying to get the origin rectangle given origin and document.
        auto origin_rect = get_the_origin_rectangle(document, origin);

        // 8. Let clip rect be origin rect.
        auto clip_rect = origin_rect;

        // 9. If command parameters contains "clip":
        if (clip.has_value()) {
            // 1. Let clip be command parameters["clip"].
            // 2. Run the steps under the first matching condition:
            // -> clip matches the browsingContext.ElementClipRectangle production:
            if (clip->get_string("type"sv) == "element"sv) {
                // 1. Let environment settings be the environment settings object whose relevant global object's
                //    associated Document is document.
                // 2. Let realm be environment settings' realm execution context's Realm component.
                // 3. Let element be the result of trying to deserialize remote reference with clip["element"], realm, and
                //    session.
                auto element_node = deserialize_shared_reference(*clip->get_object("element"sv), settings);
                if (element_node.is_error())
                    return state->complete(element_node.release_error());

                // 4. If element doesn't implement Element return error with error code no such element.
                auto* element = as_if<DOM::Element>(*element_node.value());
                if (!element)
                    return state->complete(Error::from_code(ErrorCode::NoSuchElement, "The clip is not an element"sv));

                // 5. If element's node document is not document, return error with error code no such element.
                if (&element->document() != document.ptr())
                    return state->complete(Error::from_code(ErrorCode::NoSuchElement, "The clip element is not in the document"sv));

                // 6. Let viewport rect be get the origin rectangle given "viewport" and document.
                auto viewport_rect = get_the_origin_rectangle(document, "viewport"sv);

                // 7. Let element rect be get the bounding box for element.
                CSSPixelRect element_rect;
                DOM::RustFFI::rust_dom_element_bounding_client_rect(element, &element_rect);

                // 8. Let clip rect be a DOMRectReadOnly with x coordinate element rect["x"] + viewport rect["x"], y
                //    coordinate element rect["y"] + viewport rect["y"], width element rect["width"], and height element
                //    rect["height"].
                clip_rect = {
                    element_rect.x().to_double() + viewport_rect.x,
                    element_rect.y().to_double() + viewport_rect.y,
                    element_rect.width().to_double(),
                    element_rect.height().to_double(),
                };
            }
            // -> clip matches the browsingContext.BoxClipRectangle production:
            else {
                // 1. Let clip x be clip["x"] plus origin rect's x coordinate.
                // 2. Let clip y be clip["y"] plus origin rect's y coordinate.
                // 3. Let clip rect be a DOMRectReadOnly with x coordinate clip x, y coordinate clip y, width clip["width"],
                //    and height clip["height"].
                clip_rect = {
                    clip->get_double_with_precision_loss("x"sv).value() + origin_rect.x,
                    clip->get_double_with_precision_loss("y"sv).value() + origin_rect.y,
                    clip->get_double_with_precision_loss("width"sv).value(),
                    clip->get_double_with_precision_loss("height"sv).value(),
                };
            }
        }

        // NB: All coordinates are now measured from the origin of the document.

        // 10. Let rect be the rectangle intersection of origin rect and clip rect.
        auto rect = rectangle_intersection(origin_rect, clip_rect);

        // 11. If rect's width dimension is 0 or rect's height dimension is 0, return error with error code unable to
        //     capture screen.
        if (rect.width == 0 || rect.height == 0)
            return state->complete(Error::from_code(ErrorCode::UnableToCaptureScreen, "The screenshot area is empty"sv));

        // 12. Let image size be the value of the imageSize field of command parameters if present, or null otherwise.
        // 13. Let canvas be render document to a canvas with document, rect and image size.
        // https://w3c.github.io/webdriver-bidi/#render-document-to-a-canvas
        // 1. Let ratio be determine the device pixel ratio given document's default view.
        auto ratio = document->window()->device_pixel_ratio();

        // 2. Let framebuffer width be rect's width dimension multiplied by ratio, so it matches the width of rect in
        //    device pixels.
        auto framebuffer_width = rect.width * ratio;

        // 3. Let framebuffer height be rect's height dimension multiplied by ratio, so it matches the height of rect in
        //    device pixels.
        auto framebuffer_height = rect.height * ratio;

        // NB: A framebuffer larger than the compositor takes is a screenshot the implementation is unable to capture.
        if (!(framebuffer_width <= maximum_screenshot_dimension) || !(framebuffer_height <= maximum_screenshot_dimension))
            return state->complete(Error::from_code(ErrorCode::UnsupportedOperation, "The screenshot is too large"sv));

        // 4. Let scale be 1.
        double scale = 1;

        // 5. If image size is not null:
        //     1. Let max width be the maxWidth field of image size if present, or null otherwise.
        //     2. Let max height be the maxHeight field of image size if present, or null otherwise.
        //     3. If max width is not null and max width divided by framebuffer width is less than scale, set scale to
        //        max width divided by framebuffer width.
        if (max_width.has_value() && static_cast<double>(*max_width) / framebuffer_width < scale)
            scale = static_cast<double>(*max_width) / framebuffer_width;

        //     4. If max height is not null and max height divided by framebuffer height is less than scale, set scale to
        //        max height divided by framebuffer height.
        if (max_height.has_value() && static_cast<double>(*max_height) / framebuffer_height < scale)
            scale = static_cast<double>(*max_height) / framebuffer_height;

        double paint_width = 0;
        double paint_height = 0;

        // 6. If scale is less than 1:
        if (scale < 1) {
            // 1. Let scale width be round a number given framebuffer width multiplied by scale.
            // 2. Let scale height be round a number given framebuffer height multiplied by scale.
            // 3. Let paint width be the maximum of 1 and scale width.
            // 4. Let paint height be the maximum of 1 and scale height.
            paint_width = max(1.0, round_a_number(framebuffer_width * scale));
            paint_height = max(1.0, round_a_number(framebuffer_height * scale));
        }
        // 7. Otherwise:
        else {
            // 1. Let paint width be framebuffer width.
            // 2. Let paint height be framebuffer height.
            paint_width = framebuffer_width;
            paint_height = framebuffer_height;
        }

        // 11. Let source x be rect's x coordinate multiplied by ratio, and let source y be rect's y coordinate multiplied
        //     by ratio.
        // NB: The compositor paints the document from the viewport's origin, so the source rectangle is measured from
        //     there.
        // FIXME: Paint the parts of the document above and to the left of the viewport that the "document" origin
        //        includes, which are left blank.
        auto viewport_rect = get_the_origin_rectangle(document, "viewport"sv);
        auto source_x = (rect.x - viewport_rect.x) * ratio;
        auto source_y = (rect.y - viewport_rect.y) * ratio;
        if (!(fabs(source_x) <= NumericLimits<i32>::max() / 2) || !(fabs(source_y) <= NumericLimits<i32>::max() / 2))
            return state->complete(Error::from_code(ErrorCode::UnsupportedOperation, "The screenshot is too large"sv));

        // 12. Let source rectangle be the rectangle whose corners are the four points (source x, source y), (source x +
        //     framebuffer width, source y), (source x + framebuffer width, source y + framebuffer height), and (source x,
        //     source y + framebuffer height).
        Gfx::IntRect source_rectangle {
            static_cast<int>(round(source_x)),
            static_cast<int>(round(source_y)),
            max(1, static_cast<int>(round(framebuffer_width))),
            max(1, static_cast<int>(round(framebuffer_height))),
        };

        // 13. Let destination rectangle be the rectangle whose corners are the four points (0, 0), (paint width, 0),
        //     (paint width, paint height), and (0, paint height).
        Gfx::IntSize destination_size { max(1, static_cast<int>(paint_width)), max(1, static_cast<int>(paint_height)) };

        // 14. Complete implementation specific steps equivalent to painting the region of document's framebuffer
        //     specified by source rectangle on the region of canvas context's output bitmap specified by destination
        //     rectangle.
        // NB: The Browser paints the canvas from the framebuffer that the compositor hands it.
        auto viewport_device_rect = document->page().enclosing_device_rect(navigable->viewport_rect()).template to_type<int>();
        if (viewport_device_rect.is_empty())
            return state->complete(Error::from_code(ErrorCode::UnableToCaptureScreen, "The viewport is empty"sv));

        // NB: The compositor paints only the source rectangle, with its top left corner at the framebuffer's.
        auto framebuffer_size = source_rectangle.size();
        if (framebuffer_size.width() > maximum_screenshot_dimension || framebuffer_size.height() > maximum_screenshot_dimension)
            return state->complete(Error::from_code(ErrorCode::UnsupportedOperation, "The screenshot is too large"sv));

        HTML::PaintConfig paint_config { .canvas_fill_rect = source_rectangle };
        auto on_screenshot = [state, destination_size, format_type = move(format_type), format_quality](auto result) mutable {
            if (result == Compositor::ScreenshotResult::Failed)
                return state->complete(Error::from_code(ErrorCode::UnsupportedOperation, "The compositor did not take the screenshot"sv));

            // 14. Let format be the format field of command parameters.
            // 15. Let encoding result be the result of trying to encode a canvas as Base64 with canvas and format.
            // 16. Let body be a map matching the browsingContext.CaptureScreenshotResult production, with the data field
            //     set to encoding result.
            // 17. Return success with data body.
            // NB: The Browser encodes the canvas in the format named here.
            state->complete(serialize_framebuffer_rendering(destination_size, format_type, format_quality));
        };
        navigable->render_screenshot(request_id, framebuffer_size, paint_config, move(on_screenshot), source_rectangle.location());
    }),
        true);
    document->page().client().request_frame();
}

}
