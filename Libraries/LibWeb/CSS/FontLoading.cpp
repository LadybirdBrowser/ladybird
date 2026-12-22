/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGfx/Font/Typeface.h>
#include <LibWeb/CSS/FontLoading.h>
#include <LibWeb/Platform/ThreadPoolWork.h>

namespace Web::CSS {

// OPTIMIZATION: Decompressing a WOFF2 font of up to 128 KiB takes about a millisecond. That is less than the main
//               thread may take to pick up the result of a decompression on the thread pool, as that waits for whatever
//               task is running then.
static constexpr size_t maximum_size_of_woff2_font_to_decompress_on_main_thread = 128 * KiB;

bool requires_off_thread_vector_font_preparation(ByteBuffer const& data)
{
    return data.bytes().starts_with("wOF2"sv.bytes()) && data.size() > maximum_size_of_woff2_font_to_decompress_on_main_thread;
}

// https://drafts.csswg.org/css-fonts-4/#fetch-a-font
// 2. ISSUE: Load a font from stream according to its type.
// NB: The type is the one the data has, whatever the response's Content-Type says.
ErrorOr<NonnullRefPtr<Gfx::Typeface const>> try_load_vector_font(ByteBuffer const& data)
{
    return Gfx::Typeface::try_load_from_temporary_memory(data);
}

void prepare_vector_font_data_off_thread(ByteBuffer data, Function<void(ErrorOr<Core::AnonymousBuffer>)>&& on_complete)
{
    auto convert = [data = move(data)] {
        return Gfx::Typeface::unpack_font_file(data);
    };
    Platform::run_on_thread_pool<ErrorOr<Core::AnonymousBuffer>>(move(convert), move(on_complete));
}

}
