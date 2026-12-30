/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/NonnullRefPtr.h>
#include <AK/Vector.h>
#include <LibGC/Cell.h>
#include <LibGC/Function.h>
#include <LibGC/Root.h>
#include <LibWeb/Forward.h>
#include <LibWeb/HTML/ApplyHistoryStep.h>
#include <LibWebCommon/HTML/CrossProcessId.h>
#include <LibWebCommon/HTML/UserNavigationInvolvement.h>

namespace Web::HTML {

class CheckUnloadingCanceledState : public GC::Cell {
    GC_CELL(CheckUnloadingCanceledState, GC::Cell);
    GC_DECLARE_ALLOCATOR(CheckUnloadingCanceledState);

public:
    using Result = CheckIfUnloadingIsCanceledResult;
    static constexpr int TIMEOUT_MS = 15000;

    CheckUnloadingCanceledState(
        GC::Ref<Page>,
        CrossProcessId check_id,
        UnloadPromptShown unload_prompt_shown,
        GC::Ref<GC::Function<void(Result, UnloadPromptShown)>> callback);

    virtual void visit_edges(Visitor&) override;

    void run_traversal_steps(LocalTraversableNavigable&, NonnullRefPtr<SessionHistoryEntry> target_entry, UserNavigationInvolvement, bool needs_beforeunload);
    void fire_beforeunload(Vector<GC::Root<LocalNavigable>> const&);

private:
    void did_complete_task();
    void finish(Result);

    Result m_final_status { Result::Continue };
    UnloadPromptShown m_unload_prompt_shown { UnloadPromptShown::No };
    bool m_completed { false };
    GC::Ref<Page> m_page;
    CrossProcessId m_check_id;
    size_t m_remaining_tasks { 0 };
    GC::Ref<GC::Function<void(Result, UnloadPromptShown)>> m_callback;
    GC::Ref<Platform::Timer> m_timeout;
};

}
