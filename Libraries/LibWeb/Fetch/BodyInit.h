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
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>

namespace Web::Fetch {

// https://fetch.spec.whatwg.org/#bodyinit
// NB: LibWeb takes a BufferSource as a copy of the bytes it holds, see body_init_from_abi().
using XMLHttpRequestBodyInit = Variant<GC::Ref<FileAPI::Blob>, GC::Ref<XHR::FormData>, GC::Ref<DOMURL::URLSearchParams>, Utf16String>;
using BodyInit = FlattenVariant<Variant<GC::Ref<Streams::ReadableStream>>, XMLHttpRequestBodyInit>;

using BodyInitOrReadableBytes = FlattenVariant<BodyInit, Variant<ReadonlyBytes, Core::ImmutableBytes>>;

// NB: Extracting the object starts by creating a stream in the realm of the caller, which may be that of another world
//     than the main one, so the caller runs steps 1 to 4 of extracting it and passes the stream they result in.
WEB_API Infrastructure::BodyWithType safely_extract_body(GC::Ref<Streams::ReadableStream>, BodyInitOrReadableBytes const&);
WEB_API WebIDL::ExceptionOr<Infrastructure::BodyWithType> extract_body(GC::Ref<Streams::ReadableStream>, BodyInitOrReadableBytes const&, bool keepalive = false);

// Steps 1 to 4 of extracting the object, for a body that script does not see, in the principal realm of the settings
// object.
WEB_API GC::Ref<Streams::ReadableStream> create_stream_of_body_to_extract(HTML::EnvironmentSettingsObject&, BodyInitOrReadableBytes const&);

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
