/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/HTML/DirectiveState.h>

template<>
inline constexpr bool AllocatedWithCustomAllocator<Web::HTML::DirectiveState> = true;

namespace Web::HTML {

static_assert(sizeof(DirectiveState) == 32);

NonnullRefPtr<DirectiveState> DirectiveState::create(Optional<CrossProcessId> cross_process_id, Optional<String> value)
{
    auto directive_state = adopt_ref(*reinterpret_cast<DirectiveState*>(const_cast<DOM::RustFFI::DirectiveState*>(DOM::RustFFI::rust_html_directive_state_create())));
    directive_state->m_state.cross_process_id = cross_process_id;
    directive_state->set_value(value);
    return directive_state;
}

void DirectiveState::ref() const
{
    DOM::RustFFI::rust_html_directive_state_ref(&m_state);
}

void DirectiveState::unref() const
{
    DOM::RustFFI::rust_html_directive_state_unref(&m_state);
}

Optional<String> DirectiveState::value() const
{
    ReadonlyBytes value;
    if (!DOM::RustFFI::rust_html_directive_state_value(&m_state, &value))
        return {};
    return String::from_utf8_without_validation(value);
}

void DirectiveState::set_value(Optional<String> const& value)
{
    auto bytes = value.map([](String const& value) { return value.bytes(); });
    DOM::RustFFI::rust_html_directive_state_set_value(&m_state, bytes.has_value() ? &bytes.value() : nullptr);
}

}
