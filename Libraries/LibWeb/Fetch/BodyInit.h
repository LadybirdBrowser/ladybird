/*
 * Copyright (c) 2022-2023, Linus Groh <linusg@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Forward.h>
#include <AK/Utf16String.h>
#include <AK/Variant.h>
#include <LibCore/ImmutableBytes.h>
#include <LibJS/Forward.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Fetch {

// https://fetch.spec.whatwg.org/#bodyinit
// NB: LibWeb takes a BufferSource as a copy of the bytes it holds, see body_init_from_abi().
using XMLHttpRequestBodyInit = Variant<GC::Ref<FileAPI::Blob>, GC::Ref<XHR::FormData>, GC::Ref<DOMURL::URLSearchParams>, Utf16String>;
using BodyInit = FlattenVariant<Variant<GC::Ref<Streams::ReadableStream>>, XMLHttpRequestBodyInit>;

using BodyInitOrReadableBytes = FlattenVariant<BodyInit, Variant<ReadonlyBytes, Core::ImmutableBytes>>;
WEB_API Infrastructure::BodyWithType safely_extract_body(HTML::EnvironmentSettingsObject&, BodyInitOrReadableBytes const&);
WEB_API WebIDL::ExceptionOr<Infrastructure::BodyWithType> extract_body(HTML::EnvironmentSettingsObject&, BodyInitOrReadableBytes const&, bool keepalive = false);

// NB: A BodyInit or readable bytes as Bindings/Rust/src/fetch/body_init.rs lends it.
struct BodyInitABI {
    enum class Kind : u8 {
        Blob,
        Bytes,
        FormData,
        URLSearchParams,
        String,
        ReadableStream,
        BufferSource,
    };

    Kind kind;
    void* cell;
    ReadonlyBytes bytes;
    FlatPtr string;
};

BodyInitOrReadableBytes body_init_from_abi(BodyInitABI const&);

}
