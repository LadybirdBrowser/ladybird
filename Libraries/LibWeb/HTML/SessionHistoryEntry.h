/*
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/HashMap.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/RefPtr.h>
#include <AK/Types.h>
#include <AK/Utf16String.h>
#include <AK/Vector.h>
#include <LibFetch/Fetch/Infrastructure/HTTP/Requests.h>
#include <LibURL/URL.h>
#include <LibWeb/DOM/RustFFI.h>
#include <LibWeb/Export.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/DirectiveState.h>
#include <LibWeb/HTML/DocumentState.h>
#include <LibWeb/HTML/StructuredSerializeTypes.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/SessionHistoryEntryDescriptor.h>
#include <LibWebCommon/PixelUnits.h>
#include <LibWebCommon/ReferrerPolicy/ReferrerPolicy.h>

namespace Web::HTML {

// NB: Rust allocates and counts references to a session history entry, see Rust/src/html/session_history_entry.rs.
class WEB_API SessionHistoryEntry final {
    AK_MAKE_NONCOPYABLE(SessionHistoryEntry);
    AK_MAKE_NONMOVABLE(SessionHistoryEntry);

public:
    GC_HOLDS_NO_CELL_EDGES;

    static NonnullRefPtr<SessionHistoryEntry> create(NonnullRefPtr<DirectiveState> const&);

    SessionHistoryEntry() = delete;
    ~SessionHistoryEntry() = delete;

    void ref() const;
    void unref() const;

    enum class Pending {
        Tag,
    };

    [[nodiscard]] Variant<int, Pending> step() const
    {
        if (m_entry.step.has_value())
            return *m_entry.step;
        return Pending::Tag;
    }
    void set_step(int step) { m_entry.step = step; }
    [[nodiscard]] Optional<int> step_value() const { return m_entry.step; }

    [[nodiscard]] URL::URL url() const;
    void set_url(URL::URL const&);

    [[nodiscard]] RefPtr<HTML::DocumentState> document_state() const { return m_entry.document_state; }
    void set_document_state(RefPtr<HTML::DocumentState> document_state) { m_entry.document_state = move(document_state); }

    [[nodiscard]] StorageSerializationRecord classic_history_api_state() const;
    void set_classic_history_api_state(StorageSerializationRecord const&);

    [[nodiscard]] StorageSerializationRecord navigation_api_state() const;
    void set_navigation_api_state(StorageSerializationRecord const&);

    [[nodiscard]] Utf16String const& navigation_api_key() const { return m_entry.navigation_api_key; }
    void set_navigation_api_key(Utf16String navigation_api_key) { m_entry.navigation_api_key = move(navigation_api_key); }

    [[nodiscard]] Utf16String const& navigation_api_id() const { return m_entry.navigation_api_id; }
    void set_navigation_api_id(Utf16String navigation_api_id) { m_entry.navigation_api_id = move(navigation_api_id); }

    [[nodiscard]] ScrollRestorationMode scroll_restoration_mode() const { return m_entry.scroll_restoration_mode; }
    void set_scroll_restoration_mode(ScrollRestorationMode scroll_restoration_mode) { m_entry.scroll_restoration_mode = scroll_restoration_mode; }

    [[nodiscard]] SessionHistoryEntryScrollPositionData scroll_position_data() const { return { .viewport_scroll_position = m_entry.viewport_scroll_position }; }
    void set_scroll_position_data(SessionHistoryEntryScrollPositionData const& scroll_position_data) { m_entry.viewport_scroll_position = scroll_position_data.viewport_scroll_position; }

    [[nodiscard]] NonnullRefPtr<DirectiveState> directive_state() const { return *m_entry.directive_state; }
    void set_directive_state(NonnullRefPtr<DirectiveState> state) { m_entry.directive_state = move(state); }

private:
    DOM::RustFFI::SessionHistoryEntry m_entry;
};

WEB_API SessionHistoryEntryDescriptor create_session_history_entry_descriptor(SessionHistoryEntry const&);

WEB_API SessionHistoryDocumentStateDescriptor create_session_history_document_state_descriptor(DocumentState const&);
WEB_API PendingSessionHistoryEntryDescriptor create_pending_session_history_entry_descriptor(SessionHistoryEntry const&);
WEB_API Optional<SessionHistoryEntryPersistedState> create_session_history_entry_persisted_state(SessionHistoryEntry const&);
WEB_API SessionHistoryEntryIdentity session_history_entry_identity(SessionHistoryEntry const&);

// Document states already reconstructed from the UI process's descriptors, so entries that share a document state
// there share one here too.
struct SessionHistoryEntryReconstructionState {
    RefPtr<SessionHistoryEntry> active_entry;
    HashMap<CrossProcessId, RefPtr<DocumentState>> document_states;
    HashMap<CrossProcessId, NonnullRefPtr<DirectiveState>> directive_states;
};

// Script changes the active entry's scroll restoration mode, navigation API state and navigable target name here first,
// so these leave them as they are for active_entry.
WEB_API void apply_session_history_entry_descriptor_from_ui_process(SessionHistoryEntry&, SessionHistoryEntryDescriptor&, RefPtr<SessionHistoryEntry> const& active_entry);
WEB_API void apply_session_history_document_state_descriptor_from_ui_process(DocumentState&, SessionHistoryDocumentStateDescriptor const&, RefPtr<SessionHistoryEntry> const& active_entry);
WEB_API RefPtr<DocumentState> get_or_create_document_state_from_ui_process(SessionHistoryDocumentStateDescriptor const&, SessionHistoryEntryReconstructionState&);
WEB_API NonnullRefPtr<SessionHistoryEntry> create_session_history_entry_from_ui_process(SessionHistoryEntryDescriptor, SessionHistoryEntryReconstructionState&);

}
