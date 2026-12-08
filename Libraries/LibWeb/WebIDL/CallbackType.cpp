/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibGC/CompressedPointer.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/WebIDL/CallbackType.h>

namespace Web::WebIDL {

// NB: The Rust bindings keep the callback context of a callback in a compressed pointer at this offset of its cell,
//     which Bindings/Rust/src/bindings/callback.rs asserts.
static constexpr size_t callback_context_offset = 12;

HTML::EnvironmentSettingsObject& CallbackType::callback_context() const
{
    auto compressed = *reinterpret_cast<u32 const*>(reinterpret_cast<u8 const*>(this) + callback_context_offset);
    return *reinterpret_cast<HTML::EnvironmentSettingsObject*>(GC::decompress_nonnull(compressed));
}

}
