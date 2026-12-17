/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Assertions.h>
#include <AK/Math.h>
#include <AK/Platform.h>
#include <Compositor/VSyncScheduler.h>
#include <LibCore/Timer.h>

#if defined(AK_OS_MACOS)
#    include <AK/Atomic.h>
#    include <AK/AtomicRefCounted.h>
#    include <AK/NonnullRefPtr.h>
#    include <AK/RefPtr.h>
#    include <CoreGraphics/CoreGraphics.h>
#    include <CoreVideo/CoreVideo.h>
#    include <LibCore/EventLoop.h>
#    include <dispatch/dispatch.h>
#    include <mach/mach_time.h>
#elif defined(AK_OS_WINDOWS)
#    include <AK/Atomic.h>
#    include <AK/AtomicRefCounted.h>
#    include <AK/NonnullRefPtr.h>
#    include <AK/RefPtr.h>
#    include <LibCore/EventLoop.h>
#    include <LibThreading/Thread.h>

#    include <AK/Windows.h>
#    include <dcomp.h>
#    include <dxgi.h>
#    include <wrl/client.h>
#endif

namespace Compositor {

class TimerVSyncScheduler final : public VSyncScheduler {
public:
    AK_ALLOC_WITH_KMALLOC;

    explicit TimerVSyncScheduler(Function<void(MonotonicTime)>&& tick_callback)
        : m_tick_callback(move(tick_callback))
        , m_timer(Core::Timer::create_single_shot(AK::Duration::from_milliseconds(0), [this] {
            fire();
        }))
    {
    }

    virtual ~TimerVSyncScheduler() override
    {
        m_timer->on_timeout = {};
        m_timer->stop();
    }

    virtual void schedule(double refresh_rate) override
    {
        VERIFY(refresh_rate == refresh_rate);
        VERIFY(refresh_rate > 0);
        VERIFY(refresh_rate < AK::Infinity<double>);

        auto refresh_rate_changed = m_refresh_rate != refresh_rate;
        m_refresh_rate = refresh_rate;
        if (m_next_tick_time.has_value() && !refresh_rate_changed)
            return;

        auto now = MonotonicTime::now();
        if (!m_refresh_time.has_value() || refresh_rate_changed)
            m_refresh_time = now;

        // NB: Ticks stay on the refreshes of the display, so that request and update latency does not shift later ticks.
        m_next_tick_time = refresh_at_or_before(now) + frame_interval();
        arm_timer();
    }

    virtual Optional<MonotonicTime> most_recent_tick_time(MonotonicTime now, double refresh_rate) override
    {
        if (!m_refresh_time.has_value() || m_refresh_rate != refresh_rate)
            return {};
        return refresh_at_or_before(now);
    }

    virtual void did_refresh_display(MonotonicTime refresh_time, AK::Duration refresh_interval) override
    {
        // NB: The window can have moved to a display with another refresh rate since.
        auto difference = (refresh_interval - frame_interval()).to_nanoseconds();
        if (AK::abs(difference) > frame_interval().to_nanoseconds() / 100)
            return;

        m_refresh_time = refresh_time;
        if (!m_next_tick_time.has_value())
            return;

        // The tick moves to the refresh nearest to it, so that no refresh goes without a tick or gets two.
        m_next_tick_time = refresh_at_or_before(*m_next_tick_time + AK::Duration::from_nanoseconds(frame_interval().to_nanoseconds() / 2));
        arm_timer();
    }

private:
    void fire()
    {
        auto frame_time = refresh_at_or_before(max(MonotonicTime::now(), *m_next_tick_time));
        m_next_tick_time.clear();
        m_tick_callback(frame_time);
    }

    AK::Duration frame_interval() const
    {
        return AK::Duration::from_nanoseconds(static_cast<i64>((1'000'000'000.0 / m_refresh_rate) + 0.5));
    }

    MonotonicTime refresh_at_or_before(MonotonicTime time) const
    {
        auto interval = frame_interval().to_nanoseconds();
        auto nanoseconds_since_refresh = (time - *m_refresh_time).to_nanoseconds() % interval;
        if (nanoseconds_since_refresh < 0)
            nanoseconds_since_refresh += interval;
        return time - AK::Duration::from_nanoseconds(nanoseconds_since_refresh);
    }

    void arm_timer()
    {
        m_timer->restart(max(*m_next_tick_time - MonotonicTime::now(), AK::Duration::zero()));
    }

    Function<void(MonotonicTime)> m_tick_callback;
    double m_refresh_rate { 60.0 };
    RefPtr<Core::Timer> m_timer;
    // When the display started one of its refreshes, as far as is known. The others are whole intervals away from it.
    Optional<MonotonicTime> m_refresh_time;
    Optional<MonotonicTime> m_next_tick_time;
};

#if defined(AK_OS_MACOS)

static constexpr int display_link_idle_stop_delay_ms = 250;

// When a frame starts decides how long it has and which input it shows. Below is one 8.3 ms refresh of a 120 Hz
// display. The times were measured on one machine and differ between displays; the code does not depend on them.
//
//     time, ms                0         2         4         6         8
//     vsync                   V0                                        V1
//     frames are taken         ^                                         ^
//     input arrives               *
//     display link callback                             *
//     frame from callback                               [---- 3.5 ms ----]
//     frame from input             [-------------- 7.6 ms ---------------]
//
// The window server takes finished frames just after each vsync. A frame that is not there by then is shown a refresh
// later. If the frame after it is on time, the late one is never shown: the screen repeats a picture, then skips one.
//
// A frame that starts with the display link's callback has less than half a refresh to get there, and frames that
// take about that long make it only some of the time. The input it shows has been waiting since shortly after the
// vsync. A frame that starts when that input arrives shows it at the same vsync, and has about twice the time.
//
// So while input keeps arriving, as it does during a scroll, a frame waits for the input of its refresh before it
// starts, but for no longer than half a refresh. Input that arrives later than that goes into the next frame, which
// starts without waiting. Without input, a frame starts as early in the refresh as it may.
static constexpr i64 refreshes_without_input_until_frames_stop_waiting_for_it = 3;

struct Refresh {
    MonotonicTime vsync;
    i64 period_in_nanoseconds { 0 };

    // The window server takes the frames for a vsync during the first fraction of a millisecond after it. A frame
    // that reaches it right then is shown at one refresh or the next, and which one differs from frame to frame, so
    // no frame starts until that is over.
    MonotonicTime earliest_frame_start() const { return vsync + AK::Duration::from_nanoseconds(period_in_nanoseconds / 8); }
    MonotonicTime latest_frame_start_that_waits_for_input() const { return vsync + AK::Duration::from_nanoseconds(period_in_nanoseconds / 2); }
};

static Refresh refresh_one_period_ahead_of_display_link_output(CVTimeStamp const& output_time)
{
    // NB: Without an output time to go by, frames start with the display link's callbacks.
    if (!(output_time.flags & kCVTimeStampHostTimeValid) || output_time.videoRefreshPeriod <= 0 || output_time.videoTimeScale <= 0)
        return { MonotonicTime::now() };

    static mach_timebase_info_data_t const timebase = [] {
        mach_timebase_info_data_t timebase;
        mach_timebase_info(&timebase);
        return timebase;
    }();
    auto host_ticks_until_output = static_cast<i64>(output_time.hostTime) - static_cast<i64>(mach_absolute_time());
    auto nanoseconds_until_output = host_ticks_until_output * timebase.numer / timebase.denom;
    auto period_in_nanoseconds = 1'000'000'000 * output_time.videoRefreshPeriod / output_time.videoTimeScale;
    return { MonotonicTime::now() + AK::Duration::from_nanoseconds(nanoseconds_until_output - period_in_nanoseconds), period_in_nanoseconds };
}

static CVReturn display_link_callback(CVDisplayLinkRef, CVTimeStamp const*, CVTimeStamp const*, CVOptionFlags, CVOptionFlags*, void* context);

class DisplayLinkState final : public AtomicRefCounted<DisplayLinkState> {
public:
    static RefPtr<DisplayLinkState> create(u64 display_id, Core::EventLoop& event_loop, Function<void(MonotonicTime)>&& tick_callback)
    {
        CVDisplayLinkRef display_link = nullptr;

#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wdeprecated-declarations"
        auto result = CVDisplayLinkCreateWithCGDisplay(static_cast<CGDirectDisplayID>(display_id), &display_link);
#    pragma clang diagnostic pop

        if (result != kCVReturnSuccess || !display_link)
            return nullptr;

        auto state = adopt_ref(*new DisplayLinkState(event_loop, display_link));

#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wdeprecated-declarations"
        result = CVDisplayLinkSetOutputCallback(display_link, display_link_callback, state.ptr());
#    pragma clang diagnostic pop

        if (result != kCVReturnSuccess)
            return nullptr;

        state->tick_callback = move(tick_callback);
        return state;
    }

    ~DisplayLinkState()
    {
        stop_display_link();
    }

    bool request_tick();
    void did_reach_display_link_callback(CVTimeStamp const& output_time);
    void run_on_event_loop_at(MonotonicTime, Function<void()>);
    void did_reach_earliest_frame_start_of(Refresh const&);
    void did_receive_input_that_next_frame_shows();
    void start_frame(MonotonicTime frame_time);
    void stop_display_link();
    void schedule_display_link_stop_if_idle();
    void stop_display_link_if_idle();
    bool consume_tick_request();
    bool is_valid() const;
    bool is_running() const;

    Core::EventLoop& event_loop;
    Function<void(MonotonicTime)> tick_callback;
    Atomic<bool> invalidated { false };
    Atomic<bool> tick_requested { false };
    Atomic<bool> display_link_starts_from_idle { false };
    Atomic<i64> most_recent_tick_time_nanoseconds { 0 };
    CVDisplayLinkRef display_link { nullptr };
    NonnullRefPtr<Core::Timer> idle_stop_timer;
    Optional<Refresh> refresh_whose_frame_has_not_started;
    Optional<MonotonicTime> time_input_last_arrived;
    bool input_arrived_since_last_frame_started { false };

private:
    DisplayLinkState(Core::EventLoop& event_loop, CVDisplayLinkRef display_link)
        : event_loop(event_loop)
        , display_link(display_link)
        , idle_stop_timer(Core::Timer::create_single_shot(AK::Duration::from_milliseconds(display_link_idle_stop_delay_ms), [this] {
            stop_display_link_if_idle();
        }))
    {
    }
};

bool DisplayLinkState::request_tick()
{
    if (invalidated.load() || !display_link)
        return false;

    tick_requested.store(true);
    idle_stop_timer->stop();

#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wdeprecated-declarations"
    auto is_running = CVDisplayLinkIsRunning(display_link);
#    pragma clang diagnostic pop

    if (is_running)
        return true;

    display_link_starts_from_idle.store(true);
#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wdeprecated-declarations"
    auto result = CVDisplayLinkStart(display_link);
#    pragma clang diagnostic pop

    if (result == kCVReturnSuccess)
        return true;

    display_link_starts_from_idle.store(false);
    if (result == kCVReturnDisplayLinkAlreadyRunning)
        return true;

    tick_requested.store(false);
    return false;
}

void DisplayLinkState::did_reach_display_link_callback(CVTimeStamp const& output_time)
{
    auto refresh = refresh_one_period_ahead_of_display_link_output(output_time);

    // The frame asked for while the display link was idle follows no recent frame that it could come too late after,
    // so it starts right away. If it is quick, it is on screen a refresh sooner.
    if (display_link_starts_from_idle.exchange(false)) {
        auto vsync_before = refresh.vsync - AK::Duration::from_nanoseconds(refresh.period_in_nanoseconds);
        run_on_event_loop_at(MonotonicTime::now(), [this, vsync_before] { start_frame(vsync_before); });
    }
    run_on_event_loop_at(refresh.earliest_frame_start(), [this, refresh] { did_reach_earliest_frame_start_of(refresh); });
}

struct CallbackForEventLoop {
    AK_ALLOC_WITH_KMALLOC;

    NonnullRefPtr<DisplayLinkState> state;
    Function<void()> callback;
    dispatch_source_t timer { nullptr };
};

void DisplayLinkState::run_on_event_loop_at(MonotonicTime time, Function<void()> callback)
{
    auto run_on_event_loop = [](void* context) {
        auto callback_for_event_loop = adopt_own(*static_cast<CallbackForEventLoop*>(context));
        if (auto timer = callback_for_event_loop->timer) {
            dispatch_source_cancel(timer);
            dispatch_release(timer);
        }
        // NB: The event loop's thread drops the last reference to the state, which holds a timer of that loop.
        auto& event_loop = callback_for_event_loop->state->event_loop;
        event_loop.deferred_invoke([state = move(callback_for_event_loop->state), callback = move(callback_for_event_loop->callback)] {
            if (state->is_valid())
                callback();
        });
    };

    auto* callback_for_event_loop = new CallbackForEventLoop { *this, move(callback) };
    auto nanoseconds_until_time = (time - MonotonicTime::now()).to_nanoseconds();
    // NB: A timer of its own for each callback, as one may be due after the display link's next callback. The timer
    //     is strict because a frame that starts late has less time to reach the window server.
    auto timer = nanoseconds_until_time > 0
        ? dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, DISPATCH_TIMER_STRICT, dispatch_get_global_queue(QOS_CLASS_USER_INTERACTIVE, 0))
        : nullptr;
    if (!timer) {
        run_on_event_loop(callback_for_event_loop);
        return;
    }

    callback_for_event_loop->timer = timer;
    dispatch_set_context(timer, callback_for_event_loop);
    dispatch_source_set_event_handler_f(timer, run_on_event_loop);
    dispatch_source_set_timer(timer, dispatch_time(DISPATCH_TIME_NOW, nanoseconds_until_time), DISPATCH_TIME_FOREVER, 0);
    dispatch_resume(timer);
}

void DisplayLinkState::did_reach_earliest_frame_start_of(Refresh const& refresh)
{
    most_recent_tick_time_nanoseconds.store(refresh.vsync.nanoseconds());
    refresh_whose_frame_has_not_started = refresh;
    if (!tick_requested.load())
        return;

    auto input_keeps_arriving = time_input_last_arrived.has_value()
        && (refresh.vsync - *time_input_last_arrived).to_nanoseconds() < refreshes_without_input_until_frames_stop_waiting_for_it * refresh.period_in_nanoseconds;
    if (!input_keeps_arriving || input_arrived_since_last_frame_started) {
        start_frame(refresh.vsync);
        return;
    }

    run_on_event_loop_at(refresh.latest_frame_start_that_waits_for_input(), [this, vsync = refresh.vsync] {
        if (refresh_whose_frame_has_not_started.has_value() && refresh_whose_frame_has_not_started->vsync == vsync)
            start_frame(vsync);
    });
}

void DisplayLinkState::did_receive_input_that_next_frame_shows()
{
    auto now = MonotonicTime::now();
    time_input_last_arrived = now;
    input_arrived_since_last_frame_started = true;
    if (!refresh_whose_frame_has_not_started.has_value() || now >= refresh_whose_frame_has_not_started->latest_frame_start_that_waits_for_input())
        return;

    // NB: The Compositor is still taking the input, and a frame must not start inside of that.
    event_loop.deferred_invoke([state = NonnullRefPtr { *this }] {
        if (auto refresh = state->refresh_whose_frame_has_not_started; refresh.has_value())
            state->start_frame(refresh->vsync);
    });
}

void DisplayLinkState::start_frame(MonotonicTime frame_time)
{
    refresh_whose_frame_has_not_started.clear();
    input_arrived_since_last_frame_started = false;
    if (!consume_tick_request())
        return;

    tick_callback(frame_time);
    schedule_display_link_stop_if_idle();
}

void DisplayLinkState::stop_display_link()
{
    invalidated.store(true);
    tick_requested.store(false);
    idle_stop_timer->on_timeout = {};
    idle_stop_timer->stop();

    if (!display_link)
        return;

#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wdeprecated-declarations"
    CVDisplayLinkStop(display_link);
#    pragma clang diagnostic pop
    CVDisplayLinkRelease(display_link);
    display_link = nullptr;
}

void DisplayLinkState::schedule_display_link_stop_if_idle()
{
    if (invalidated.load() || tick_requested.load() || !display_link)
        return;

    idle_stop_timer->restart(AK::Duration::from_milliseconds(display_link_idle_stop_delay_ms));
}

void DisplayLinkState::stop_display_link_if_idle()
{
    if (invalidated.load() || tick_requested.load() || !display_link)
        return;

#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wdeprecated-declarations"
    CVDisplayLinkStop(display_link);
#    pragma clang diagnostic pop
}

bool DisplayLinkState::consume_tick_request()
{
    if (invalidated.load())
        return false;

    if (!tick_requested.exchange(false))
        return false;

    return true;
}

bool DisplayLinkState::is_valid() const
{
    return !invalidated.load();
}

bool DisplayLinkState::is_running() const
{
    if (invalidated.load() || !display_link)
        return false;

#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wdeprecated-declarations"
    auto running = CVDisplayLinkIsRunning(display_link);
#    pragma clang diagnostic pop
    return running;
}

class CVDisplayLinkVSyncScheduler final : public VSyncScheduler {
public:
    AK_ALLOC_WITH_KMALLOC;

    static OwnPtr<CVDisplayLinkVSyncScheduler> try_create(u64 display_id, Function<void(MonotonicTime)>&& tick_callback)
    {
        auto state = DisplayLinkState::create(display_id, Core::EventLoop::current(), move(tick_callback));
        if (!state)
            return nullptr;
        return adopt_own(*new CVDisplayLinkVSyncScheduler(state.release_nonnull()));
    }

    explicit CVDisplayLinkVSyncScheduler(NonnullRefPtr<DisplayLinkState> state)
        : m_state(move(state))
    {
    }

    virtual ~CVDisplayLinkVSyncScheduler() override
    {
        m_state->stop_display_link();
    }

    virtual void schedule(double) override
    {
        m_state->request_tick();
    }

    virtual void did_receive_input_that_next_frame_shows() override
    {
        m_state->did_receive_input_that_next_frame_shows();
    }

    virtual Optional<MonotonicTime> most_recent_tick_time(MonotonicTime now, double refresh_rate) override
    {
        if (!m_state->is_running())
            return {};

        auto tick_time_nanoseconds = m_state->most_recent_tick_time_nanoseconds.load();
        if (tick_time_nanoseconds == 0 || tick_time_nanoseconds > now.nanoseconds())
            return {};

        auto age_nanoseconds = now.nanoseconds() - tick_time_nanoseconds;
        auto frame_interval_nanoseconds = static_cast<i64>((1'000'000'000.0 / refresh_rate) + 0.5);
        if (age_nanoseconds >= frame_interval_nanoseconds)
            return {};
        return now - AK::Duration::from_nanoseconds(age_nanoseconds);
    }

private:
    NonnullRefPtr<DisplayLinkState> m_state;
};

static CVReturn display_link_callback(CVDisplayLinkRef, CVTimeStamp const*, CVTimeStamp const* output_time, CVOptionFlags, CVOptionFlags*, void* context)
{
    static_cast<DisplayLinkState*>(context)->did_reach_display_link_callback(*output_time);
    return kCVReturnSuccess;
}

OwnPtr<VSyncScheduler> create_vsync_scheduler(Optional<u64> display_id, Function<void(MonotonicTime)>&& tick_callback)
{
    if (display_id.has_value()) {
        if (auto scheduler = CVDisplayLinkVSyncScheduler::try_create(*display_id, move(tick_callback)); scheduler)
            return scheduler;
    }

    return make<TimerVSyncScheduler>(move(tick_callback));
}

#elif defined(AK_OS_WINDOWS)

static constexpr auto vsync_thread_idle_stop_delay = AK::Duration::from_milliseconds(250);
static constexpr auto shortest_vsync_wait = AK::Duration::from_milliseconds(1);

static i64 frame_interval_nanoseconds(double refresh_rate)
{
    return static_cast<i64>((1'000'000'000.0 / refresh_rate) + 0.5);
}

class CompositorClock {
public:
    static CompositorClock const* the()
    {
        static CompositorClock const clock;
        return clock.m_wait ? &clock : nullptr;
    }

    Optional<AK::Duration> frame_interval() const
    {
        COMPOSITION_FRAME_ID frame_id = 0;
        COMPOSITION_FRAME_STATS statistics {};
        if (FAILED(m_get_frame_id(COMPOSITION_FRAME_ID_CONFIRMED, &frame_id))
            || FAILED(m_get_statistics(frame_id, &statistics, 0, nullptr, nullptr))
            || statistics.framePeriod == 0)
            return {};

        static i64 const ticks_per_second = [] {
            LARGE_INTEGER frequency;
            QueryPerformanceFrequency(&frequency);
            return frequency.QuadPart;
        }();
        return AK::Duration::from_nanoseconds(static_cast<i64>(statistics.framePeriod) * 1'000'000'000 / ticks_per_second);
    }

    void wait_for_frame_start(HANDLE stop_event, AK::Duration timeout) const
    {
        m_wait(1, &stop_event, static_cast<DWORD>(timeout.to_milliseconds()));
    }

private:
    CompositorClock()
    {
        auto* dcomp = LoadLibraryExW(L"dcomp.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
        if (!dcomp)
            return;
#    pragma clang diagnostic push
#    pragma clang diagnostic ignored "-Wcast-function-type-mismatch"
        m_get_frame_id = reinterpret_cast<decltype(m_get_frame_id)>(GetProcAddress(dcomp, "DCompositionGetFrameId"));
        m_get_statistics = reinterpret_cast<decltype(m_get_statistics)>(GetProcAddress(dcomp, "DCompositionGetStatistics"));
        if (m_get_frame_id && m_get_statistics)
            m_wait = reinterpret_cast<decltype(m_wait)>(GetProcAddress(dcomp, "DCompositionWaitForCompositorClock"));
#    pragma clang diagnostic pop
    }

    decltype(&DCompositionGetFrameId) m_get_frame_id { nullptr };
    decltype(&DCompositionGetStatistics) m_get_statistics { nullptr };
    decltype(&DCompositionWaitForCompositorClock) m_wait { nullptr };
};

class VSyncThreadState final : public AtomicRefCounted<VSyncThreadState> {
public:
    AK_ALLOC_WITH_KMALLOC;

    static RefPtr<VSyncThreadState> create(HMONITOR monitor, Function<void(MonotonicTime)>&& tick_callback)
    {
        auto state = adopt_ref(*new VSyncThreadState(monitor, Core::EventLoop::current_weak()));
        state->m_stop_event = CreateEventW(nullptr, TRUE, FALSE, nullptr);
        state->m_wake_event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
        state->m_timer = CreateWaitableTimerExW(nullptr, nullptr, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS);
        if (!state->m_timer)
            state->m_timer = CreateWaitableTimerExW(nullptr, nullptr, 0, TIMER_ALL_ACCESS);
        if (!state->m_stop_event || !state->m_wake_event || !state->m_timer)
            return nullptr;

        state->m_tick_callback = move(tick_callback);
        return state;
    }

    ~VSyncThreadState()
    {
        if (m_stop_event)
            CloseHandle(m_stop_event);
        if (m_wake_event)
            CloseHandle(m_wake_event);
        if (m_timer)
            CloseHandle(m_timer);
    }

    void request_tick(double refresh_rate)
    {
        m_frame_interval_nanoseconds.store(frame_interval_nanoseconds(refresh_rate));
        m_last_request_nanoseconds.store(MonotonicTime::now().nanoseconds());
        if (!m_tick_requested.exchange(true) && m_parked.load())
            SetEvent(m_wake_event);
    }

    void stop()
    {
        m_invalidated.store(true);
        m_tick_requested.store(false);
        SetEvent(m_stop_event);
    }

    Optional<MonotonicTime> most_recent_tick_time(MonotonicTime now, double refresh_rate) const
    {
        auto tick_time_nanoseconds = m_most_recent_tick_time_nanoseconds.load();
        if (tick_time_nanoseconds == 0 || tick_time_nanoseconds > now.nanoseconds())
            return {};

        auto age_nanoseconds = now.nanoseconds() - tick_time_nanoseconds;
        if (age_nanoseconds >= frame_interval_nanoseconds(refresh_rate))
            return {};
        return now - AK::Duration::from_nanoseconds(age_nanoseconds);
    }

    intptr_t run()
    {
        int consecutive_early_returns = 0;
        Optional<MonotonicTime> fallback_tick_time;
        Optional<MonotonicTime> last_vertical_blank;
        while (!m_invalidated.load()) {
            if (!park_while_idle())
                break;

            auto wait_began = MonotonicTime::now();
            auto reached_vertical_blank = wait_for_vertical_blank_of_monitor();
            auto frame_time = MonotonicTime::now();
            auto is_a_refresh_after_last_vertical_blank = last_vertical_blank.has_value()
                && (frame_time - *last_vertical_blank).to_nanoseconds() > m_frame_interval_nanoseconds.load() / 2;
            auto returned_early = frame_time - wait_began < shortest_vsync_wait && !is_a_refresh_after_last_vertical_blank;
            consecutive_early_returns = returned_early ? consecutive_early_returns + 1 : 0;
            if (!reached_vertical_blank || consecutive_early_returns > 1) {
                auto interval = AK::Duration::from_nanoseconds(m_frame_interval_nanoseconds.load());
                if (fallback_tick_time.has_value() && *fallback_tick_time + interval > wait_began)
                    fallback_tick_time = *fallback_tick_time + interval;
                else if (wait_began + interval > frame_time)
                    fallback_tick_time = wait_began + interval;
                else
                    fallback_tick_time = frame_time;
                if (!sleep_until(*fallback_tick_time))
                    break;
                frame_time = *fallback_tick_time;
                last_vertical_blank = {};
            } else {
                fallback_tick_time = {};
                last_vertical_blank = frame_time;
                wait_for_compositor_frame_start_if_display_is_slower();
            }

            tick(frame_time);
        }
        return 0;
    }

private:
    VSyncThreadState(HMONITOR monitor, NonnullRefPtr<Core::WeakEventLoopReference> event_loop)
        : m_event_loop(move(event_loop))
        , m_monitor(monitor)
    {
    }

    bool park_while_idle()
    {
        for (;;) {
            if (m_tick_requested.load())
                return true;
            if (MonotonicTime::now().nanoseconds() - m_last_request_nanoseconds.load() < vsync_thread_idle_stop_delay.to_nanoseconds())
                return true;

            m_parked.store(true);
            if (m_tick_requested.load()) {
                m_parked.store(false);
                return true;
            }
            HANDLE handles[] = { m_stop_event, m_wake_event };
            auto result = WaitForMultipleObjects(2, handles, FALSE, INFINITE);
            m_parked.store(false);
            if (result != WAIT_OBJECT_0 + 1)
                return false;
        }
    }

    bool wait_for_vertical_blank_of_monitor()
    {
        if (!m_dxgi_factory || !m_dxgi_factory->IsCurrent())
            find_output_of_monitor();
        if (m_output_of_monitor && SUCCEEDED(m_output_of_monitor->WaitForVBlank()))
            return true;
        if (!m_reported_vertical_blank_wait_failure) {
            m_reported_vertical_blank_wait_failure = true;
            dbgln("Compositor: Unable to wait for the vertical blank of monitor {:p}, so its vsync follows the refresh interval while that lasts", m_monitor);
        }
        return false;
    }

    void wait_for_compositor_frame_start_if_display_is_slower()
    {
        auto const* compositor_clock = CompositorClock::the();
        if (!compositor_clock)
            return;
        auto compositor_frame_interval = compositor_clock->frame_interval();
        if (!compositor_frame_interval.has_value())
            return;
        auto display_is_slower = compositor_frame_interval->to_nanoseconds() < m_frame_interval_nanoseconds.load() / 100 * 95;
        if (display_is_slower)
            compositor_clock->wait_for_frame_start(m_stop_event, AK::Duration::from_nanoseconds(m_frame_interval_nanoseconds.load()));
    }

    void find_output_of_monitor()
    {
        m_output_of_monitor.Reset();
        m_dxgi_factory.Reset();
        if (FAILED(CreateDXGIFactory1(IID_PPV_ARGS(&m_dxgi_factory))))
            return;

        Microsoft::WRL::ComPtr<IDXGIAdapter1> adapter;
        for (UINT adapter_index = 0; SUCCEEDED(m_dxgi_factory->EnumAdapters1(adapter_index, &adapter)); ++adapter_index) {
            Microsoft::WRL::ComPtr<IDXGIOutput> output;
            for (UINT output_index = 0; SUCCEEDED(adapter->EnumOutputs(output_index, &output)); ++output_index) {
                DXGI_OUTPUT_DESC description {};
                if (SUCCEEDED(output->GetDesc(&description)) && description.Monitor == m_monitor) {
                    m_output_of_monitor = move(output);
                    return;
                }
            }
        }
    }

    bool sleep_until(MonotonicTime deadline)
    {
        auto remaining = deadline - MonotonicTime::now();
        if (remaining.is_negative() || remaining.is_zero())
            return !m_invalidated.load();

        LARGE_INTEGER due_time {};
        due_time.QuadPart = -AK::max<i64>((remaining.to_nanoseconds() + 99) / 100, 1);
        if (!SetWaitableTimer(m_timer, &due_time, 0, nullptr, nullptr, FALSE))
            return WaitForSingleObject(m_stop_event, static_cast<DWORD>(remaining.to_milliseconds())) != WAIT_OBJECT_0;

        HANDLE handles[] = { m_stop_event, m_timer };
        return WaitForMultipleObjects(2, handles, FALSE, INFINITE) == WAIT_OBJECT_0 + 1;
    }

    void tick(MonotonicTime frame_time)
    {
        m_most_recent_tick_time_nanoseconds.store(frame_time.nanoseconds());
        if (m_invalidated.load() || !m_tick_requested.exchange(false))
            return;

        m_event_loop->deferred_invoke([state = NonnullRefPtr { *this }, frame_time] {
            if (!state->m_invalidated.load())
                state->m_tick_callback(frame_time);
        });
    }

    NonnullRefPtr<Core::WeakEventLoopReference> m_event_loop;
    Function<void(MonotonicTime)> m_tick_callback;
    Atomic<bool> m_invalidated { false };
    Atomic<bool> m_tick_requested { false };
    Atomic<bool> m_parked { false };
    Atomic<i64> m_last_request_nanoseconds { 0 };
    Atomic<i64> m_frame_interval_nanoseconds { frame_interval_nanoseconds(60.0) };
    Atomic<i64> m_most_recent_tick_time_nanoseconds { 0 };
    HANDLE m_stop_event { nullptr };
    HANDLE m_wake_event { nullptr };
    HANDLE m_timer { nullptr };

    HMONITOR m_monitor { nullptr };
    bool m_reported_vertical_blank_wait_failure { false };
    Microsoft::WRL::ComPtr<IDXGIFactory1> m_dxgi_factory;
    Microsoft::WRL::ComPtr<IDXGIOutput> m_output_of_monitor;
};

class WindowsVSyncScheduler final : public VSyncScheduler {
public:
    AK_ALLOC_WITH_KMALLOC;

    static OwnPtr<WindowsVSyncScheduler> try_create(HMONITOR monitor, Function<void(MonotonicTime)>&& tick_callback)
    {
        auto state = VSyncThreadState::create(monitor, move(tick_callback));
        if (!state)
            return nullptr;

        auto thread = Threading::Thread::construct("VSync"sv, [state = NonnullRefPtr { *state }] {
            return state->run();
        });
        thread->start();
        thread->detach();
        return adopt_own(*new WindowsVSyncScheduler(state.release_nonnull()));
    }

    explicit WindowsVSyncScheduler(NonnullRefPtr<VSyncThreadState> state)
        : m_state(move(state))
    {
    }

    virtual ~WindowsVSyncScheduler() override
    {
        m_state->stop();
    }

    virtual void schedule(double refresh_rate) override
    {
        m_state->request_tick(refresh_rate);
    }

    virtual Optional<MonotonicTime> most_recent_tick_time(MonotonicTime now, double refresh_rate) override
    {
        return m_state->most_recent_tick_time(now, refresh_rate);
    }

private:
    NonnullRefPtr<VSyncThreadState> m_state;
};

OwnPtr<VSyncScheduler> create_vsync_scheduler(Optional<u64> display_id, Function<void(MonotonicTime)>&& tick_callback)
{
    if (display_id.has_value()) {
        auto monitor = reinterpret_cast<HMONITOR>(static_cast<FlatPtr>(*display_id));
        if (auto scheduler = WindowsVSyncScheduler::try_create(monitor, move(tick_callback)); scheduler)
            return scheduler;
    }

    return make<TimerVSyncScheduler>(move(tick_callback));
}

#else

OwnPtr<VSyncScheduler> create_vsync_scheduler(Optional<u64>, Function<void(MonotonicTime)>&& tick_callback)
{
    return make<TimerVSyncScheduler>(move(tick_callback));
}

#endif

}
