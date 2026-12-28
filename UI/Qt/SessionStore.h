/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Error.h>
#include <AK/Function.h>
#include <AK/HashMap.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Optional.h>
#include <AK/RefCounted.h>
#include <AK/RefPtr.h>
#include <AK/String.h>
#include <AK/Time.h>
#include <AK/Vector.h>
#include <LibCore/Timer.h>
#include <LibDatabase/Database.h>
#include <LibURL/URL.h>
#include <LibWebView/SessionHistory.h>
#include <UI/Qt/SessionHistorySnapshotStorage.h>

namespace Ladybird {

using SessionWindowId = i64;
using SessionTabId = i64;
using SessionCloseSequence = i64;

// A window's normal (not maximized) geometry, plus whether it's maximized.
struct SessionWindowGeometry {
    i32 x { 0 };
    i32 y { 0 };
    i32 width { 0 };
    i32 height { 0 };
    bool maximized { false };

    bool operator==(SessionWindowGeometry const&) const = default;
};

// Keep the Hub's in-memory values for as long as a closed tab or window is available for reopening.
// A failed write can leave several copies of the same close in the session store.
class SavedSessionValues final : public RefCounted<SavedSessionValues> {
public:
    SavedSessionValues(u64 source, Function<void(u64, Optional<u64>)> release)
        : m_source(source)
        , m_release(move(release))
    {
    }

    ~SavedSessionValues()
    {
        if (m_release)
            m_release(m_source, {});
    }

    void restore(u64 destination)
    {
        if (auto release = move(m_release))
            release(m_source, destination);
    }

    // A successful create_view request already transferred the tab's values in the Hub.
    void did_restore() { m_release = nullptr; }

    u64 source() const { return m_source; }

private:
    u64 m_source;
    Function<void(u64, Optional<u64>)> m_release;
};

struct ClosedSessionTab {
    URL::URL active_url;
    Optional<WebView::SessionHistorySnapshot> history;
    bool pinned { false };
    // The tab's row. A whole window can take all of its rows over together.
    Optional<SessionTabId> tab_id;
    size_t current_used_step_index { 0 };
    RefPtr<SavedSessionValues> extension_values {};
};

struct ClosedSessionUnit {
    enum class Origin : i64 {
        CloseAction = 0,
        StartupRecovery = 1,
    };

    SessionWindowId id { 0 };
    Vector<ClosedSessionTab> tabs;
    i64 active_tab_index { 0 };
    bool was_window { false };
    Optional<SessionWindowId> source_window_id;
    Optional<i64> source_tab_index;
    Origin origin { Origin::CloseAction };
    Optional<SessionWindowGeometry> geometry;
    RefPtr<SavedSessionValues> extension_values {};
};

// A closed tab or window as a list of them shows it: the page its active tab was on, and when it closed.
struct RecentlyClosedSessionUnit {
    SessionWindowId id { 0 };
    URL::URL active_url;
    size_t tab_count { 0 };
    bool was_window { false };
    // Left open by the last run, which ended without closing it, rather than closed by the user.
    bool from_startup_recovery { false };
    UnixDateTime closed_at;
    // Where the tab was, if it was closed alone.
    Optional<SessionWindowId> source_window_id;
    Optional<i64> source_tab_index;
    bool pinned { false };
    String title {};
    Optional<u64> source_view_id;
    struct Tab {
        URL::URL url;
        String title;
        bool active;
        bool pinned;
        Optional<u64> source_view_id;
    };
    Vector<Tab> tabs {};
    bool maximized { false };
};

// What startup recovery does with the windows the last run left open.
enum class SessionLaunchPolicy : u8 {
    // Every leftover window becomes a closed unit on the Reopen Closed Window stack.
    None,
    // Each leftover window's pinned tabs come back in a window of their own, and the rest becomes a closed unit.
    PinnedOnly,
    // Every leftover window comes back whole.
    Everything,
};

struct RestoredSessionTab {
    SessionTabId tab_id { 0 };
    URL::URL url;
    bool pinned { false };
};

// A window that startup recovery kept open for the frontend to show, with its tabs in order.
struct RestoredSessionWindow {
    SessionWindowId window_id { 0 };
    Vector<RestoredSessionTab> tabs;
    i64 active_tab_index { 0 };
    Optional<SessionWindowGeometry> geometry;
};

// Persists live windows and tabs plus a bounded recently-closed stack. State updates coalesce; lifecycle mutations
// write through. At startup, recovery hands the windows the last run left open to the frontend, or to the closed stack,
// as its launch policy says.
class SessionStore {
    AK_MAKE_NONCOPYABLE(SessionStore);
    AK_MAKE_NONMOVABLE(SessionStore);

public:
    AK_ALLOC_WITH_KMALLOC;

    enum class IsActive {
        No,
        Yes,
    };

    struct ReopenedTab {
        SessionWindowId unit_id { 0 };
        SessionTabId tab_id { 0 };
        URL::URL active_url;
        size_t current_used_step_index { 0 };
    };

    // Register the prepared views in one transaction. A single tab goes into an existing
    // window at the given index. A whole window requires an empty destination.
    struct WindowRestore {
        SessionWindowId window_id;
        size_t tab_count;
        Optional<size_t> insertion_index {};
    };

    struct TabOpened {
        Optional<SessionWindowId> window_id;
        URL::URL initial_url;
        Optional<i64> insertion_index;
        IsActive is_active { IsActive::No };
    };

    struct TabStateUpdate {
        SessionTabId tab_id { 0 };
        Optional<WebView::SessionHistorySnapshot> history;
        URL::URL url;
    };

    enum class KeepForReopening : u8 {
        No,
        Yes,
    };

    // Information retained in memory for this run. Different tabs on the same URL can have different titles.
    struct TabCloseData {
        String title;
        RefPtr<SavedSessionValues> extension_values;

        Optional<u64> source_view_id() const
        {
            if (extension_values)
                return extension_values->source();
            return {};
        }
    };

    struct TabClosed {
        SessionTabId tab_id { 0 };
        UnixDateTime closed_at;
        KeepForReopening keep_for_reopening { KeepForReopening::Yes };
        TabCloseData data {};
    };

    struct TabMoved {
        SessionTabId tab_id { 0 };
        SessionWindowId new_window_id { 0 };
        i64 ordinal { 0 };
    };

    struct TabOrderChanged {
        SessionWindowId window_id { 0 };
        Vector<SessionTabId> ordered_tabs;
    };

    struct WindowClosing {
        SessionWindowId window_id { 0 };
        i64 active_tab_index { 0 };
        UnixDateTime closed_at;
        HashMap<SessionTabId, TabCloseData> tab_data {};
        RefPtr<SavedSessionValues> extension_values {};
    };

    static ErrorOr<Database::MigrationOutcome> migrate_schema(Database::Database&, Database::MigrationMode = Database::MigrationMode::Apply);

    static ErrorOr<NonnullOwnPtr<SessionStore>> create(Database::Database&, SessionLaunchPolicy = SessionLaunchPolicy::None);
    static NonnullOwnPtr<SessionStore> create();

    ~SessionStore();

    ErrorOr<SessionWindowId> window_opened();
    ErrorOr<void> window_closing(WindowClosing);
    void window_detached(SessionWindowId);
    void window_activated(SessionWindowId);
    void window_geometry_changed(SessionWindowId, SessionWindowGeometry);
    ErrorOr<SessionTabId> tab_opened(TabOpened, Optional<ReopenedTab> = {});
    void update_tab_state(TabStateUpdate);
    ErrorOr<void> tab_closed(TabClosed);
    void tab_detached(SessionTabId);
    void tab_moved(TabMoved);
    void tab_order_changed(TabOrderChanged);

    // A pin moves the tab into or out of the pinned tabs at the start of its window, so it's written at once, together
    // with the window's tab order: Launch restore depends on both. And a write that fails leaves the window's metadata
    // dirty, for the next flush to retry.
    ErrorOr<void> tab_pinned_changed(SessionTabId, bool pinned);
    void active_tab_changed(SessionTabId);
    void application_quitting();
    void application_quit_aborted();

    // How many runs in a row, ending with the one before this, ended without mark_clean_exit().
    u32 consecutive_unclean_exits() const { return m_consecutive_unclean_exits; }
    bool follows_restart() const { return m_follows_restart; }

    enum class AfterExit : u8 {
        KeepEverything,
        KeepPinnedTabs,
        Restart,
    };
    // Records that this run is ending normally. Only a normal teardown calls it, so a crash never records one.
    void mark_clean_exit(AfterExit = AfterExit::KeepEverything);

    bool is_persistent() const { return m_persisted_storage.has_value(); }

    bool has_closed_units() const;
    ErrorOr<Optional<ClosedSessionUnit>> take_most_recently_closed();
    // The closed units, most recently closed first.
    enum class ClosedUnitsFor {
        Browser,
        ExtensionList,
        ExtensionRestore,
    };
    Vector<RecentlyClosedSessionUnit> recently_closed_units(size_t limit, ClosedUnitsFor = ClosedUnitsFor::Browser) const;
    ErrorOr<Optional<ClosedSessionUnit>> take_closed_unit(SessionWindowId, Optional<WindowRestore> = {});
    ErrorOr<bool> forget_closed_unit(Optional<SessionWindowId> source_window_id, SessionWindowId unit_id, bool is_window);
    ErrorOr<void> remove_entries_accessed_since(UnixDateTime);

    // The windows startup recovery kept open, in activation order with the frontmost last. It's handed over once.
    Vector<RestoredSessionWindow> take_launch_plan();

    // A tab's history: the store's own copy if it holds a newer one than the tab's rows, and otherwise the rows'.
    Optional<WebView::SessionHistorySnapshot> load_tab_history(SessionTabId);

    void flush_dirty_state();

    // Fired when a flush completes a previously failed close or an entry is forgotten.
    Function<void()> on_closed_units_changed;

private:
    // Monotonic within one serialized writer.
    class IdAllocator {
    public:
        explicit IdAllocator(i64 last_used = 0)
            : m_last_used(last_used)
        {
        }

        // The statement must yield one row whose first column is the INTEGER maximum id in use, or
        // NULL when no rows exist.
        static ErrorOr<IdAllocator> create_from_maximum(Database::Database&, Database::StatementID);

        ErrorOr<i64> allocate();

    private:
        i64 m_last_used { 0 };
    };

    struct IdAllocators {
        IdAllocator session_ids;
        IdAllocator tab_ids;
        IdAllocator close_sequences;
        IdAllocator activation_sequences;
    };

    struct Statements {
        Database::StatementID insert_session;
        Database::StatementID insert_tab;
        Database::StatementID insert_tab_if_missing;
        Database::StatementID update_tab_row;
        Database::StatementID update_tab_placement;
        Database::StatementID update_tab_parent;
        Database::StatementID update_session_closed;
        Database::StatementID update_session_metadata;
        Database::StatementID update_session_geometry;
        Database::StatementID delete_session;
        Database::StatementID select_session_active_tab_index;
        Database::StatementID clear_session_restore_at_launch;
        Database::StatementID update_session_active_tab_index;
        Database::StatementID delete_tab;
        Database::StatementID prune_closed;
        Database::StatementID select_max_session_id;
        Database::StatementID select_max_tab_id;
        Database::StatementID select_max_close_sequence;
        Database::StatementID select_max_activation_sequence;
        Database::StatementID select_closed_sessions;
        Database::StatementID select_session_tabs;
        Database::StatementID select_open_sessions;
        Database::StatementID select_restore_at_launch_session;
        Database::StatementID clear_restore_at_launch;
        Database::StatementID clear_startup_recovery_origin;
        Database::StatementID reopen_closed_session;
        Database::StatementID recover_open_session;
        Database::StatementID delete_empty_open_sessions;
        Database::StatementID delete_closed_units_left_closed;
        Database::StatementID delete_unpinned_tabs;
        Database::StatementID delete_empty_sessions;
        Database::StatementID select_lifecycle;
        Database::StatementID write_lifecycle;
        SessionHistorySnapshotStatements snapshot_statements;
    };

    enum class UnitKind : i64 {
        OpenWindow = 0,
        ClosedTab = 1,
        ClosedWindow = 2,
    };

    struct OpenTab {
        SessionWindowId window_id { 0 };
        URL::URL url;
        size_t current_used_step_index { 0 };
        // The pending flush payload in persisted mode, dropped once flushed; the storage itself in
        // transient mode.
        Optional<WebView::SessionHistorySnapshot> history;
        bool dirty { false };
        bool pinned { false };
    };

    struct OpenWindow {
        Vector<SessionTabId> tabs;
        SessionTabId active_tab { 0 };
        bool metadata_dirty { false };
        i64 activation_sequence { 0 };
        Optional<SessionWindowGeometry> geometry;
    };

    struct ClosedTab {
        URL::URL active_url;
        i64 tab_id { 0 };
        size_t current_used_step_index { 0 };
        // Transient mode captures the snapshot at demotion; persisted mode loads it on reopen.
        Optional<WebView::SessionHistorySnapshot> history;
        bool pinned { false };
        TabCloseData data {};
    };

    struct ClosedUnit {
        bool is_available_to_extensions() const;

        i64 session_id { 0 };
        UnitKind kind { UnitKind::ClosedTab };
        UnixDateTime closed_time;
        SessionCloseSequence close_sequence { 0 };
        i64 active_tab_index { 0 };
        Optional<SessionWindowId> source_window_id;
        Optional<i64> source_tab_index;
        ClosedSessionUnit::Origin origin { ClosedSessionUnit::Origin::CloseAction };
        Vector<ClosedTab> tabs;
        Optional<SessionWindowGeometry> geometry;
        RefPtr<SavedSessionValues> extension_values {};
    };

    enum class SnapshotDisposition {
        Preserve,
        Replace,
        Clear,
    };

    struct TabWrite {
        SessionTabId id { 0 };
        SessionWindowId window_id { 0 };
        i64 tab_ordinal { 0 };
        URL::URL url;
        i64 current_used_step_index { 0 };
        SnapshotDisposition snapshot_disposition { SnapshotDisposition::Preserve };
        WebView::SessionHistorySnapshot const* snapshot { nullptr };
        bool pinned { false };
    };

    // Always the complete live-plus-pending order, so persisted units stay contiguous while failed
    // closes await their retry.
    struct WindowMetadataWrite {
        SessionWindowId id { 0 };
        Vector<SessionTabId> tabs_in_order;
        HashTable<SessionTabId> pinned_tabs;
        i64 active_tab_index { 0 };
        i64 activation_sequence { 0 };
        Optional<SessionWindowGeometry> geometry;
    };

    struct OpenTabWrite {
        TabWrite tab;
        WindowMetadataWrite window;
        Optional<SessionWindowId> reopened_from_unit;
    };

    struct ClosedUnitWrite {
        SessionWindowId id { 0 };
        UnitKind kind { UnitKind::ClosedTab };
        UnixDateTime closed_at;
        SessionCloseSequence close_sequence { 0 };
        Optional<SessionWindowId> source_window_id;
        Optional<i64> source_tab_index;
        ClosedSessionUnit::Origin origin { ClosedSessionUnit::Origin::CloseAction };
        i64 active_tab_index { 0 };
        bool restore_at_launch { false };
    };

    struct ClosedTabWrite {
        ClosedUnitWrite unit;
        TabWrite tab;
        Optional<WindowMetadataWrite> remaining_window;
        u32 retention_limit { 0 };
    };

    struct ClosedWindowWrite {
        ClosedUnitWrite unit;
        Vector<TabWrite> members;
        u32 retention_limit { 0 };
    };

    struct DiscardTabWrite {
        SessionTabId id { 0 };
        Optional<WindowMetadataWrite> remaining_window;
    };

    struct ClearClosedUnitsWrite {
        Vector<SessionWindowId> closed_units;
        Vector<DiscardTabWrite> pending_tabs;
        Vector<SessionWindowId> pending_windows;
    };

    // Retain the exact targets until the clear transaction commits. Reapplying a timestamp cutoff
    // would also delete units closed after the user initiated the clear.
    struct PendingClearClosedUnits {
        Vector<SessionWindowId> closed_units;
        Vector<SessionTabId> pending_tabs;
        Vector<SessionWindowId> pending_windows;
    };

    struct RecoveryWrite {
        UnixDateTime recovered_at;
        u32 closed_tab_limit { 0 };
        u32 closed_window_limit { 0 };
        SessionLaunchPolicy policy { SessionLaunchPolicy::None };
    };

    struct RecoveredTab {
        SessionTabId id { 0 };
        i64 ordinal { 0 };
        URL::URL url;
        size_t current_used_step_index { 0 };
        bool pinned { false };
    };

    struct RecoveredWindow {
        SessionWindowId id { 0 };
        Vector<RecoveredTab> tabs;
        i64 active_tab_index { 0 };
        i64 activation_sequence { 0 };
        Optional<SessionWindowGeometry> geometry;
    };

    struct RecoveryResult {
        u32 consecutive_unclean_exits { 0 };
        bool follows_restart { false };
        Vector<RecoveredWindow> windows;
    };

    // Applies mutations atomically while preserving persisted row invariants.
    struct PersistedStorage {
        static ErrorOr<Database::MigrationOutcome> migrate_schema(Database::Database&, Database::MigrationMode);
        static ErrorOr<PersistedStorage> create(Database::Database&);

        ErrorOr<void> insert_open_window(SessionWindowId);
        // Whether the closed unit a reopened tab came from is gone, with no tabs left in it.
        ErrorOr<bool> open_tab(OpenTabWrite const&);
        ErrorOr<void> flush_tab(TabWrite const&);
        ErrorOr<void> write_windows_metadata(Vector<WindowMetadataWrite> const&);
        ErrorOr<void> close_tab(ClosedTabWrite const&);
        ErrorOr<void> close_window(ClosedWindowWrite const&);
        ErrorOr<void> discard_tab(DiscardTabWrite const&);
        ErrorOr<void> clear_closed_units(ClearClosedUnitsWrite const&);
        ErrorOr<RecoveryResult> recover_open_windows(RecoveryWrite const&, IdAllocator& session_id_allocator, IdAllocator& close_sequence_allocator);
        ErrorOr<void> clear_restore_at_launch();
        ErrorOr<void> clear_startup_recovery_origin();
        ErrorOr<void> delete_session_rows(SessionWindowId);
        ErrorOr<void> prune_closed_units(UnitKind, u32 max_units);
        ErrorOr<void> write_lifecycle(bool clean_exit, u32 consecutive_unclean_exits, bool restart = false);
        ErrorOr<void> forget_all_but_pinned_tabs();

        ErrorOr<IdAllocators> create_id_allocators();
        ErrorOr<WebView::SessionHistorySnapshot> load_tab_snapshot(SessionTabId, size_t current_used_step_index);
        ErrorOr<Vector<ClosedUnit>> load_closed_units();
        ErrorOr<Vector<ClosedSessionTab>> take_closed_unit(SessionWindowId, Optional<WindowMetadataWrite> const& destination, Optional<size_t> insertion_index);
        ErrorOr<bool> compact_closed_unit(SessionWindowId);

        NonnullRefPtr<Database::Database> database;
        Statements statements;

    private:
        struct RunStart {
            u32 consecutive_unclean_exits { 0 };
            bool follows_restart { false };
        };
        ErrorOr<RunStart> record_run_start();
        ErrorOr<void> apply_tab_row_write(TabWrite const&);
        ErrorOr<void> apply_window_metadata(WindowMetadataWrite const&);
        ErrorOr<void> insert_closed_unit_row(ClosedUnitWrite const&);
        ErrorOr<void> delete_tab_rows(SessionTabId);
        ErrorOr<Vector<RecoveredTab>> read_recovered_tabs(SessionWindowId);
        ErrorOr<void> reparent_tabs(SessionWindowId, Vector<RecoveredTab> const&);
        ErrorOr<void> write_session_metadata(SessionWindowId, i64 active_tab_index, i64 activation_sequence);
        ErrorOr<void> write_session_geometry(SessionWindowId, SessionWindowGeometry const&);
        ErrorOr<void> demote_to_startup_recovery_unit(SessionWindowId, UnixDateTime recovered_at, IdAllocator& close_sequence_allocator);
        ErrorOr<void> reopen_session(SessionWindowId);
    };

    // A close whose database write failed; the frontend tab or window is already gone, so the
    // demotion retries from these copies instead of holding the unit open.
    struct PendingTabClose {
        SessionTabId tab_id { 0 };
        i64 unit_id { 0 };
        OpenTab tab;
        UnixDateTime closed_at;
        SessionCloseSequence close_sequence { 0 };
        Optional<i64> source_tab_index;
        bool discard { false };
        TabCloseData data {};
    };

    struct PendingWindowClose {
        SessionWindowId window_id { 0 };
        Vector<PendingTabClose> members;
        i64 active_tab_index { 0 };
        UnixDateTime closed_at;
        SessionCloseSequence close_sequence { 0 };
        bool discard { false };
        bool restore_at_launch { false };
        i64 activation_sequence { 0 };
        Optional<SessionWindowGeometry> geometry;
        RefPtr<SavedSessionValues> extension_values {};
    };

    // Owns in-memory membership, ordering, and dirty state.
    class TransientStorage {
    public:
        void open_window(SessionWindowId);
        Optional<size_t> open_tab(SessionWindowId, SessionTabId, OpenTab, Optional<size_t> insertion_index = {});
        OpenTab const* find_tab(SessionTabId) const;
        OpenWindow const* find_window(SessionWindowId) const;
        Optional<size_t> tab_index(SessionTabId) const;
        size_t window_count() const { return m_windows.size(); }

        void set_tab_state(SessionTabId, Optional<WebView::SessionHistorySnapshot>, URL::URL, bool dirty);
        bool set_tab_pinned(SessionTabId, bool pinned);
        void mark_tab_flushed(SessionTabId, size_t current_used_step_index);
        void set_active_tab(SessionTabId);
        void set_activation_sequence(SessionWindowId, i64);
        void set_geometry(SessionWindowId, SessionWindowGeometry);
        void set_tab_order(SessionWindowId, Vector<SessionTabId> const&);
        Optional<SessionWindowId> move_tab(SessionTabId, SessionWindowId, size_t ordinal);
        void remove_tab(SessionTabId);
        void remove_window(SessionWindowId);
        void mark_window_metadata_clean(SessionWindowId);

        template<typename Callback>
        void for_each_window(Callback callback) const
        {
            for (auto const& it : m_windows)
                callback(it.key, it.value);
        }

        template<typename Callback>
        void for_each_tab(Callback callback) const
        {
            for (auto const& it : m_tabs)
                callback(it.key, it.value);
        }

        bool has_closed_units() const { return !m_closed_units.is_empty(); }
        void set_closed_units(Vector<ClosedUnit>);
        void append_closed_unit(ClosedUnit);
        Vector<ClosedUnit> const& closed_units() const { return m_closed_units; }
        Optional<ClosedUnit> take_closed_unit(SessionWindowId);
        void prune_closed_units(UnitKind, u32 max_units);
        Vector<SessionWindowId> remove_closed_units_since(UnixDateTime);

        Optional<SessionWindowId> default_window;

    private:
        HashMap<SessionWindowId, OpenWindow> m_windows;
        HashMap<SessionTabId, OpenTab> m_tabs;

        // Oldest first by close sequence; reopen consumes from the back.
        Vector<ClosedUnit> m_closed_units;
    };

    explicit SessionStore(Optional<PersistedStorage>);

    ErrorOr<void> run_startup_recovery(UnixDateTime recovered_at, SessionLaunchPolicy);
    ErrorOr<void> flush_tab(SessionTabId, OpenTab const&);
    ErrorOr<void> drain_window_metadata();
    WindowMetadataWrite window_metadata_write(SessionWindowId, OpenWindow const&) const;
    Optional<WindowMetadataWrite> remaining_window_write(SessionWindowId, SessionTabId closing_tab) const;
    TabWrite tab_write_for(SessionTabId, OpenTab const&, i64 tab_ordinal) const;
    bool window_has_pending_tab_closes(SessionWindowId) const;
    ErrorOr<void> discard_pending_closes();
    ErrorOr<void> finish_tab_close(PendingTabClose const&);
    ErrorOr<void> finish_window_close(PendingWindowClose const&);
    ErrorOr<void> retry_pending_clear_closed_units();
    void append_closed_tab_unit(PendingTabClose const&);
    void append_closed_window_unit(PendingWindowClose const&);
    ErrorOr<SessionWindowId> default_window();
    static bool is_tab_worth_keeping(URL::URL const&);
    static u32 max_closed_units(UnitKind);

    Optional<PersistedStorage> m_persisted_storage;
    TransientStorage m_transient_storage;
    RefPtr<Core::Timer> m_flush_timer;
    Vector<PendingTabClose> m_pending_tab_closes;
    Vector<PendingWindowClose> m_pending_window_closes;
    Optional<PendingClearClosedUnits> m_pending_clear_closed_units;
    // Taken units whose rows wait for the tabs that reopen them, by when they closed.
    HashMap<SessionWindowId, UnixDateTime> m_units_being_reopened;
    Vector<WindowMetadataWrite> m_retired_window_metadata;
    bool m_quitting { false };
    u32 m_consecutive_unclean_exits { 0 };
    bool m_follows_restart { false };
    Vector<RestoredSessionWindow> m_launch_plan;

    IdAllocator m_session_id_allocator;
    IdAllocator m_tab_id_allocator;
    IdAllocator m_close_sequence_allocator;
    IdAllocator m_activation_sequence_allocator;
};

}
