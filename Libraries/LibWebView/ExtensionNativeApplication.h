/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ByteBuffer.h>
#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/Noncopyable.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/NonnullRefPtr.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/StringView.h>
#include <AK/kmalloc.h>
#include <LibCore/Forward.h>

namespace WebView {

class ExtensionNativeApplication {
    AK_MAKE_NONCOPYABLE(ExtensionNativeApplication);
    AK_MAKE_NONMOVABLE(ExtensionNativeApplication);

public:
    AK_ALLOC_WITH_KMALLOC;

    static constexpr size_t max_received_message_size = 1 * MiB;
    static constexpr StringView start_error = "Failed to start native messaging host."sv;
    static constexpr StringView communication_error = "Error when communicating with the native messaging host."sv;

    static ErrorOr<NonnullOwnPtr<ExtensionNativeApplication>> launch(ByteString const& executable_path, ByteString const& manifest_path, String const& extension_id);
    static size_t running_count(StringView extension_id);
    static void end_all_for_exit();
    ~ExtensionNativeApplication();

    Function<void(String message_json)> on_message;
    Function<void(Optional<StringView> error)> on_close;

    bool post_message(StringView message_json);

private:
    class Input;
    class Child;

    ExtensionNativeApplication(NonnullRefPtr<Child>, NonnullOwnPtr<Core::File> output);

    void read_available_output();
    bool take_message();
    void close(Optional<StringView> error);

    NonnullRefPtr<Child> m_child;
    NonnullOwnPtr<Core::File> m_output;
    RefPtr<Core::Notifier> m_notifier;
    ByteBuffer m_unread_output;
};

}
