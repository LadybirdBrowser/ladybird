/*
 * Copyright (c) 2022-2024, Tim Flynn <trflynn89@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/BrowsingContext.h>
#include <LibWeb/HTML/LocalTraversableNavigable.h>
#include <LibWeb/Page/Page.h>
#include <LibWeb/WebDriver/Screenshot.h>
#include <LibWebCommon/Page/Screenshot.h>

namespace Web::WebDriver {

// https://w3c.github.io/webdriver/#dfn-draw-a-bounding-box-from-the-framebuffer
void draw_bounding_box_from_the_framebuffer(HTML::BrowsingContext& browsing_context, Gfx::IntRect rect, Compositing::ScreenshotRequestId request_id, DrawBoundingBoxCallback&& callback)
{
    // 1. If either the visual viewport's width or height is 0 CSS pixels, return error with error code unable to capture screen.
    // NB: Another process hosts the top-level traversable when the browsing context is in an isolated frame.
    auto viewport_rect = browsing_context.active_document()->navigable()->local_root()->viewport_rect();
    if (viewport_rect.is_empty()) {
        callback(Error::from_code(ErrorCode::UnableToCaptureScreen, "Viewport is empty"sv));
        return;
    }

    auto viewport_device_rect = browsing_context.page().enclosing_device_rect(viewport_rect).to_type<int>();
    auto rectangle = rect.to_type<i64>();

    // 2. Let paint width be the visual viewport's width – min(rectangle x coordinate, rectangle x coordinate + rectangle width dimension).
    auto paint_width = viewport_device_rect.width() - min(rectangle.x(), rectangle.x() + rectangle.width());

    // 3. Let paint height be the visual viewport's height – min(rectangle y coordinate, rectangle y coordinate + rectangle height dimension).
    auto paint_height = viewport_device_rect.height() - min(rectangle.y(), rectangle.y() + rectangle.height());

    if (paint_width <= 0 || paint_height <= 0 || paint_width > maximum_screenshot_dimension || paint_height > maximum_screenshot_dimension) {
        callback(Error::from_code(ErrorCode::UnableToCaptureScreen, "Invalid screenshot dimensions"sv));
        return;
    }
    Gfx::IntSize paint_size { static_cast<int>(paint_width), static_cast<int>(paint_height) };

    // 4. Let canvas be a new canvas element, and set its width and height to paint width and paint height, respectively.
    // 5. Let context, a canvas context mode, be the result of invoking the 2D context creation algorithm given canvas as the target.
    // 6. Complete implementation specific steps equivalent to drawing the region of the framebuffer specified by the following coordinates onto context:
    //    - X coordinate: rectangle x coordinate
    //    - Y coordinate: rectangle y coordinate
    //    - Width: paint width
    //    - Height: paint height
    // 7. Return success with canvas.
    // NB: The compositor hands the Browser the part of the framebuffer that the region covers, which the Browser draws
    //     onto the canvas. The rest of the region lies outside the framebuffer, where nothing is drawn.
    Gfx::IntRect paint_rect { rect.location(), paint_size };
    auto captured_rect = paint_rect.intersected({ {}, viewport_device_rect.size() });
    if (captured_rect.is_empty()) {
        callback(Error::from_code(ErrorCode::UnableToCaptureScreen, "Invalid screenshot dimensions"sv));
        return;
    }
    Gfx::IntRect region { paint_rect.location() - captured_rect.location(), paint_size };
    HTML::PaintConfig paint_config { .canvas_fill_rect = captured_rect };
    auto on_screenshot = [region, callback = move(callback)](auto result) mutable {
        if (result == Compositor::ScreenshotResult::Failed) {
            callback(Error::from_code(ErrorCode::UnableToCaptureScreen, "The compositor did not take the screenshot"sv));
            return;
        }
        callback(region);
    };
    browsing_context.active_document()->navigable()->render_screenshot(request_id, captured_rect.size(), paint_config, move(on_screenshot), captured_rect.location());
}

}
