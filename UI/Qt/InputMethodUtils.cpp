/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Math.h>
#include <UI/Qt/InputMethodUtils.h>
#include <UI/Qt/StringUtils.h>

#include <QRectF>

namespace Ladybird {

static Optional<QRectF> input_method_rect_for_caret(Optional<Web::DevicePixelRect> const& caret_rect, double device_pixel_ratio)
{
    if (!caret_rect.has_value())
        return {};

    return QRectF {
        caret_rect->x().value() / device_pixel_ratio,
        caret_rect->y().value() / device_pixel_ratio,
        max(caret_rect->width().value() / device_pixel_ratio, 1.0),
        max(caret_rect->height().value() / device_pixel_ratio, 1.0),
    };
}

static Qt::InputMethodHints input_method_hints_for_input_mode(Web::HTML::InputMode input_mode)
{
    switch (input_mode) {
    case Web::HTML::InputMode::Telephone:
        return Qt::ImhDialableCharactersOnly;
    case Web::HTML::InputMode::URL:
        return Qt::ImhUrlCharactersOnly;
    case Web::HTML::InputMode::Email:
        return Qt::ImhEmailCharactersOnly;
    case Web::HTML::InputMode::Numeric:
        return Qt::ImhDigitsOnly;
    case Web::HTML::InputMode::Decimal:
        return Qt::ImhFormattedNumbersOnly;
    case Web::HTML::InputMode::None:
    case Web::HTML::InputMode::Text:
    case Web::HTML::InputMode::Search:
        return Qt::ImhNone;
    }
    VERIFY_NOT_REACHED();
}

QVariant input_method_query_for_state(WebView::ViewImplementation::InputMethodState const& state, Qt::InputMethodQuery query, double device_pixel_ratio)
{
    switch (query) {
    case Qt::ImEnabled:
        return state.is_enabled;
    case Qt::ImCursorRectangle:
    case Qt::ImAnchorRectangle:
        if (auto rect = input_method_rect_for_caret(state.caret_rect, device_pixel_ratio); rect.has_value())
            return *rect;
        return {};
    case Qt::ImAbsolutePosition:
        return state.cursor_position;
    case Qt::ImCursorPosition:
        return static_cast<int>(state.text_before_cursor.length_in_code_units());
    case Qt::ImAnchorPosition: {
        auto before = static_cast<int>(state.text_before_cursor.length_in_code_units());
        auto after = static_cast<int>(state.text_after_cursor.length_in_code_units());
        return before + clamp(state.anchor_position - state.cursor_position, -before, after);
    }
    case Qt::ImTextBeforeCursor:
        return qstring_from_utf16_string(state.text_before_cursor);
    case Qt::ImTextAfterCursor:
        return qstring_from_utf16_string(state.text_after_cursor);
    case Qt::ImSurroundingText:
        return qstring_from_utf16_string(state.text_before_cursor) + qstring_from_utf16_string(state.text_after_cursor);
    case Qt::ImReadOnly:
        return !state.is_enabled;
    case Qt::ImHints: {
        auto hints = input_method_hints_for_input_mode(state.input_mode);
        if (state.is_sensitive)
            hints |= Qt::ImhHiddenText | Qt::ImhSensitiveData | Qt::ImhNoPredictiveText | Qt::ImhNoAutoUppercase;
        if (hints == Qt::ImhNone)
            return {};
        return static_cast<int>(hints);
    }
    default:
        return {};
    }
}

}
