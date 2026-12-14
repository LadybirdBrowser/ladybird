/*
 * Copyright (c) 2023, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2024-2025, stasoid <stasoid@yahoo.com>
 * Copyright (c) 2025, ayeteadoe <ayeteadoe@gmail.com>
 * Copyright (c) 2025, Ryszard Goc <ryszardgoc@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/Assertions.h>
#include <AK/Atomic.h>
#include <AK/AtomicRefCounted.h>
#include <AK/Diagnostics.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/MutexProtected.h>
#include <AK/NeverDestroyed.h>
#include <AK/NonnullOwnPtr.h>
#include <AK/Time.h>
#include <AK/Windows.h>
#include <AK/kmalloc.h>
#include <LibCore/AccessBroker.h>
#include <LibCore/EventLoop.h>
#include <LibCore/EventLoopClock.h>
#include <LibCore/EventLoopImplementationWindows.h>
#include <LibCore/Notifier.h>
#include <LibCore/Process.h>
#include <LibCore/System.h>
#include <LibCore/ThreadEventQueue.h>
#include <LibCore/TimeoutSet.h>
#include <LibCore/Timer.h>
#include <mswsock.h>
#include <signal.h>

struct OwnHandle {
    HANDLE handle = NULL;

    explicit OwnHandle(HANDLE h = NULL)
        : handle(h)
    {
    }

    OwnHandle(OwnHandle&& h)
    {
        handle = h.handle;
        h.handle = NULL;
    }

    // This operation can only be done when handle is NULL
    OwnHandle& operator=(OwnHandle&& other)
    {
        VERIFY(!handle);
        if (this == &other)
            return *this;
        handle = other.handle;
        other.handle = NULL;
        return *this;
    }

    ~OwnHandle()
    {
        if (handle)
            CloseHandle(handle);
    }

    bool operator==(OwnHandle const& h) const { return handle == h.handle; }
    bool operator==(HANDLE h) const { return handle == h; }
};

template<>
struct Traits<OwnHandle> : DefaultTraits<OwnHandle> {
    static unsigned hash(OwnHandle const& h) { return Traits<HANDLE>::hash(h.handle); }
};
template<>
constexpr bool IsHashCompatible<HANDLE, OwnHandle> = true;

namespace Core {

enum class CompletionType : u8 {
    Wake,
    Timer,
    Socket,
    PipeNotifier,
    WaitableNotifier,
    Signal,
};

struct CompletionPacket {
    AK_ALLOC_WITH_KMALLOC;

    CompletionType type;
};

static CompletionPacket s_signal_packet { CompletionType::Signal };
static Atomic<HANDLE> s_signal_iocp { nullptr };
static Array<Atomic<u32>, NSIG> s_pending_signal_counts;

struct SignalHandlers {
    AK_ALLOC_WITH_KMALLOC;

    HashMap<int, HashMap<int, Function<void(int)>>> handlers_by_signal;
    int next_handler_id { 0 };
};

static SignalHandlers& signal_handlers()
{
    static NeverDestroyed<SignalHandlers> s_signal_handlers;
    return *s_signal_handlers;
}

static void handle_signal(int signal_number)
{
    // The CRT resets the handler before calling it.
    (void)signal(signal_number, handle_signal);
    s_pending_signal_counts[signal_number].fetch_add(1, AK::MemoryOrder::memory_order_release);
    if (auto* iocp = s_signal_iocp.load(AK::MemoryOrder::memory_order_acquire))
        PostQueuedCompletionStatus(iocp, 0, reinterpret_cast<ULONG_PTR>(&s_signal_packet), nullptr);
}

static void dispatch_pending_signals()
{
    for (int signal_number = 1; signal_number < NSIG; ++signal_number) {
        auto pending_count = s_pending_signal_counts[signal_number].exchange(0, AK::MemoryOrder::memory_order_acq_rel);
        for (u32 i = 0; i < pending_count; ++i) {
            auto handlers = signal_handlers().handlers_by_signal.get(signal_number);
            if (!handlers.has_value())
                break;
            // A handler may register or unregister handlers, so each one is looked up again before it is called.
            auto handler_ids = handlers->keys();
            for (auto handler_id : handler_ids) {
                auto current_handlers = signal_handlers().handlers_by_signal.get(signal_number);
                if (!current_handlers.has_value())
                    break;
                if (auto handler = current_handlers->get(handler_id); handler.has_value())
                    (*handler)(signal_number);
            }
        }
    }
}

static CompletionPacket s_wake_packet { CompletionType::Wake };

// What a thread wakes the event loop of another through: a packet posted to the completion port that the loop waits
// on. It has a handle of its own to the port and outlives the state of the thread it wakes, so a wake that comes once
// that thread is gone posts to a port that nothing waits on anymore, and not to a handle that was closed.
struct ThreadWaker final : public AtomicRefCounted<ThreadWaker> {
    AK_ALLOC_WITH_KMALLOC;

    explicit ThreadWaker(HANDLE completion_port)
    {
        VERIFY(DuplicateHandle(GetCurrentProcess(), completion_port, GetCurrentProcess(), &port.handle, 0, FALSE, DUPLICATE_SAME_ACCESS));
    }

    void wake()
    {
        // A wake that the loop has yet to take wakes it for this one as well.
        if (is_pending.exchange(true, AK::MemoryOrder::memory_order_acq_rel))
            return;
        if (PostQueuedCompletionStatus(port.handle, 0, reinterpret_cast<ULONG_PTR>(&s_wake_packet), nullptr))
            return;
        is_pending.store(false, AK::MemoryOrder::memory_order_release);
        dbgln("Failed to wake an event loop: {}", Error::from_windows_error());
    }

    OwnHandle port;
    Atomic<bool> is_pending { false };
};

// All timers of a thread share one waitable timer, armed for the earliest deadline. Own bookkeeping (rather than a
// kernel timer object per Core timer) is used because the kernel delivers simultaneously signaled wait completion
// packets in LIFO order, while timers that are due together must fire in registration order.
struct EventLoopMasterTimer final : CompletionPacket {

    ~EventLoopMasterTimer()
    {
        CancelWaitableTimer(timer.handle);
        if (wait_packet_associated) {
            NTSTATUS status = g_system.NtCancelWaitCompletionPacket(wait_packet.handle, TRUE);
            VERIFY(NT_SUCCESS(status));
        }
    }

    OwnHandle timer;
    OwnHandle wait_packet;
    bool wait_packet_associated { false };
};

class EventLoopTimer final : public EventLoopTimeout {
public:
    AK_ALLOC_WITH_KMALLOC;

    EventLoopTimer() = default;

    void reload(MonotonicTime const& now) { m_fire_time = now + interval; }

    virtual void fire(TimeoutSet& timeout_set, MonotonicTime current_time) override
    {
        auto strong_owner = owner.strong_ref();

        if (!strong_owner)
            return;

        if (should_reload)
            schedule_next_repetition(timeout_set, interval, current_time);

        ThreadEventQueue::current().post_timer_event(strong_owner, generation);
    }

    AK::Duration interval;
    bool should_reload { false };
    WeakPtr<EventReceiver> owner;
    u64 generation { 0 };
};

// The Ancillary Function Driver's poll request, which select() and WSAPoll() are built on, is not in the Windows SDK.
// https://github.com/piscisaureus/wepoll/blob/master/src/afd.h
static constexpr DWORD IOCTL_AFD_POLL = 0x00012024;

static constexpr ULONG AFD_POLL_RECEIVE = 0x0001;
static constexpr ULONG AFD_POLL_SEND = 0x0004;
static constexpr ULONG AFD_POLL_DISCONNECT = 0x0008;
static constexpr ULONG AFD_POLL_ABORT = 0x0010;
static constexpr ULONG AFD_POLL_LOCAL_CLOSE = 0x0020;
static constexpr ULONG AFD_POLL_ACCEPT = 0x0080;
static constexpr ULONG AFD_POLL_CONNECT_FAIL = 0x0100;

struct AFD_POLL_HANDLE_INFO {
    HANDLE Handle;
    ULONG Events;
    NTSTATUS Status;
};

struct AFD_POLL_INFO {
    LARGE_INTEGER Timeout;
    ULONG NumberOfHandles;
    ULONG Exclusive;
    AFD_POLL_HANDLE_INFO Handles[];
};

struct EventLoopSocket {
    AK_ALLOC_WITH_KMALLOC;

    SOCKET socket { INVALID_SOCKET };
    // The socket that AFD polls, which differs from the socket itself when a layered service provider is installed.
    SOCKET base_socket { INVALID_SOCKET };
    Vector<Notifier*, 2> notifiers;
    // The socket was closed under its notifiers, so it is no longer polled.
    bool is_closed { false };
};

struct PolledSocket {
    SOCKET base_socket;
    // Null once the socket's last notifier is unregistered while it is polled.
    EventLoopSocket* socket;
};

struct EventLoopPipeNotifier final : CompletionPacket {
    Notifier* notifier;
    OwnHandle wait_packet;
    OwnHandle wait_event;
    HANDLE pipe_handle { nullptr };
    OVERLAPPED pipe_read {};
    bool pipe_read_is_pending { false };
};

struct EventLoopWaitableNotifier final : CompletionPacket {
    Notifier* notifier;
    HANDLE object { nullptr };
    OwnHandle wait_packet;
    bool wait_packet_associated { false };
};

struct EventLoopProcess {
    AK_ALLOC_WITH_KMALLOC;

    OwnHandle process;
    pid_t pid;
    ULONG_PTR completion_key;
    Function<void(pid_t, Optional<int> exit_code)> exit_handler;
    // Queued to the completion port of the thread that registered the process, once the process has exited.
    OwnHandle wait_packet;
};

static ULONG_PTR allocate_process_completion_key()
{
    static Atomic<ULONG_PTR> s_next_key { 1 };
    return s_next_key.fetch_add(2, AK::MemoryOrder::memory_order_relaxed);
}

static bool is_process_completion_key(ULONG_PTR key)
{
    return key & 1;
}

struct ThreadData {
    AK_ALLOC_WITH_KMALLOC;

    static ThreadData* the();

    ThreadData()
        : master_timer(make<EventLoopMasterTimer>())
    {
        // Consider a way for different event loops to have a different number of threads
        iocp.handle = CreateIoCompletionPort(INVALID_HANDLE_VALUE, NULL, 0, 1);
        VERIFY(iocp.handle);
        waker = adopt_ref(*new ThreadWaker(iocp.handle));

        master_timer->type = CompletionType::Timer;
        // A high-resolution timer avoids rounding short deadlines up to the default ~16ms timer tick.
        master_timer->timer.handle = CreateWaitableTimerExW(NULL, NULL, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS);
        if (!master_timer->timer.handle)
            master_timer->timer.handle = CreateWaitableTimerExW(NULL, NULL, 0, TIMER_ALL_ACCESS);
        VERIFY(master_timer->timer.handle);
        NTSTATUS status = g_system.NtCreateWaitCompletionPacket(&master_timer->wait_packet.handle, GENERIC_READ | GENERIC_WRITE, NULL);
        VERIFY(NT_SUCCESS(status));
    }

    OwnHandle iocp;
    // Every event loop of this thread is woken through this.
    RefPtr<ThreadWaker> waker;

    // A handle to AFD that sockets are polled through, opened when the first socket is watched. Its polls complete to
    // the completion port with socket_poll_packet as their key.
    OwnHandle afd;
    CompletionPacket socket_poll_packet { CompletionType::Socket };

    // All sockets are polled at once, and only while the loop waits, as with poll(). AFD completes only the oldest of
    // the polls pending on a socket, so a poll left pending between waits would starve any other wait on the socket.
    OVERLAPPED socket_poll {};
    // An AFD_POLL_INFO with a handle for each polled socket. AFD writes the ready sockets back to it, in order.
    Vector<u8> socket_poll_buffer;
    Vector<PolledSocket, 8> polled_sockets;
    bool socket_poll_is_pending { false };

    HashMap<SOCKET, NonnullOwnPtr<EventLoopSocket>> sockets;
    // These are only used to register and unregister. The event loop doesn't access these.
    HashMap<Notifier*, EventLoopSocket*> socket_notifiers;
    HashMap<Notifier*, NonnullOwnPtr<EventLoopPipeNotifier>> pipe_notifiers;

    // Pipe notifiers whose activation has been posted. Each reads its pipe again only on the next pump, once its
    // activation has been handled, so that it activates again only if there is still something to read, as a poll()
    // would report.
    Vector<EventLoopPipeNotifier*, 8> pipe_notifiers_to_rearm;

    HashMap<Notifier*, NonnullOwnPtr<EventLoopWaitableNotifier>> waitable_notifiers;
    Vector<EventLoopWaitableNotifier*, 8> waitable_notifiers_to_rearm;

    // Owns the timer allocations; ids stay valid until unregister_timer even after a one-shot timer fires.
    HashMap<intptr_t, NonnullOwnPtr<EventLoopTimer>> timers;
    TimeoutSet timeouts;
    u64 timeouts_clock_controller_id { 0 };
    // The deadline the master timer is currently armed for, to skip redundant SetWaitableTimer calls.
    Optional<MonotonicTime> armed_deadline;
    NonnullOwnPtr<EventLoopMasterTimer> master_timer;
};

static thread_local ThreadData* s_thread_data;
static thread_local bool s_thread_data_was_destroyed;

struct ThreadDataOwner {
    ~ThreadDataOwner()
    {
        ThreadEventQueue::destroy_current();
        s_thread_data_was_destroyed = true;
        delete exchange(s_thread_data, nullptr);
    }
};

static thread_local ThreadDataOwner s_thread_data_owner;

ThreadData* ThreadData::the()
{
    if (!s_thread_data && !s_thread_data_was_destroyed) {
        (void)s_thread_data_owner;
        s_thread_data = new ThreadData;
    }
    return s_thread_data;
}

static MutexProtected<HashMap<pid_t, NonnullOwnPtr<EventLoopProcess>>> s_processes;

// Timers armed on one clock can't expire on another, so a test must not take control of the clock, or give it back,
// while the thread has timers.
static void verify_clock_of_timeouts(ThreadData& thread_data)
{
    auto controller_id = EventLoopClock::controller_id();
    if (thread_data.timeouts_clock_controller_id == controller_id)
        return;
    VERIFY(thread_data.timeouts.is_empty());
    thread_data.timeouts_clock_controller_id = controller_id;
}

// Arms (or disarms) the thread's shared waitable timer for the earliest pending deadline.
static void arm_master_timer(ThreadData& thread_data)
{
    auto& master_timer = *thread_data.master_timer;

    auto earliest = thread_data.timeouts.next_timer_expiration();

    if (!earliest.has_value() || EventLoopClock::is_controlled()) {
        if (thread_data.armed_deadline.has_value()) {
            CancelWaitableTimer(master_timer.timer.handle);
            thread_data.armed_deadline = {};
        }
        return;
    }

    if (thread_data.armed_deadline == earliest)
        return;

    LARGE_INTEGER due_time = {};
    // Measured in 0.1μs intervals; negative means relative to now. Round up so the timer doesn't fire
    // before the deadline (and wake the loop with nothing due), and clamp to at least one interval so
    // an already-passed deadline stays a relative time.
    due_time.QuadPart = -AK::max<i64>(((*earliest - MonotonicTime::now()).to_nanoseconds() + 99) / 100, 1);
    BOOL succeeded = SetWaitableTimer(master_timer.timer.handle, &due_time, 0, NULL, NULL, FALSE);
    VERIFY(succeeded);
    thread_data.armed_deadline = earliest;

    if (!master_timer.wait_packet_associated) {
        NTSTATUS status = g_system.NtAssociateWaitCompletionPacket(master_timer.wait_packet.handle, thread_data.iocp.handle, master_timer.timer.handle, &master_timer, NULL, 0, 0, NULL);
        VERIFY(NT_SUCCESS(status));
        master_timer.wait_packet_associated = true;
    }
}

EventLoopImplementationWindows::EventLoopImplementationWindows()
    : m_waker(*ThreadData::the()->waker)
{
}

EventLoopImplementationWindows::~EventLoopImplementationWindows()
{
}

int EventLoopImplementationWindows::exec()
{
    for (;;) {
        if (auto exit_code = exit_code_if_requested(); exit_code.has_value())
            return exit_code.release_value();
        pump(PumpMode::WaitForEvents);
    }
    VERIFY_NOT_REACHED();
}

static constexpr bool debug_event_loop = false;

static void handle_process_exit(OVERLAPPED_ENTRY const& entry)
{
    // The packet of a process carries the ID of the process where an operation would carry its OVERLAPPED. The ID of a
    // process that was unregistered may name another by now, so the exit is only taken with the key it was registered
    // under.
    auto const process_id = static_cast<pid_t>(reinterpret_cast<intptr_t>(entry.lpOverlapped));
    auto owned_process = s_processes.with_locked([&](auto& processes) -> Optional<NonnullOwnPtr<EventLoopProcess>> {
        auto process = processes.get(process_id);
        if (!process.has_value() || process.value()->completion_key != entry.lpCompletionKey)
            return {};
        return processes.take(process_id);
    });
    if (!owned_process.has_value())
        return;

    // Run the handler from the event queue rather than inline: it may unregister notifiers whose completion packets
    // were dequeued into this very batch and are not yet re-associated, which would fail the packet cancellation (and
    // leave dangling pointers in the batch).
    deferred_invoke([process = owned_process.release_value(), process_id] {
        Optional<int> exit_code;
        if (DWORD code = 0; GetExitCodeProcess(process->process.handle, &code))
            exit_code = static_cast<int>(code);
        process->exit_handler(process_id, exit_code);
    });
}

static ULONG socket_poll_events(EventLoopSocket const& socket)
{
    // As with poll(), hang-ups and errors are always reported. A socket that is closed while it is polled completes its
    // poll.
    ULONG events = AFD_POLL_ABORT | AFD_POLL_CONNECT_FAIL | AFD_POLL_LOCAL_CLOSE;
    for (auto* notifier : socket.notifiers) {
        if (has_flag(notifier->type(), NotificationType::Read))
            events |= AFD_POLL_RECEIVE | AFD_POLL_ACCEPT | AFD_POLL_DISCONNECT;
        if (has_flag(notifier->type(), NotificationType::Write))
            events |= AFD_POLL_SEND;
    }
    return events;
}

static NotificationType afd_poll_events_to_notification_type(ULONG events)
{
    // This follows EventLoopImplementationUnix's translation of poll() events.
    auto type = NotificationType::None;
    if (events & (AFD_POLL_RECEIVE | AFD_POLL_ACCEPT | AFD_POLL_DISCONNECT))
        type |= NotificationType::Read;
    if (events & AFD_POLL_SEND)
        type |= NotificationType::Write;
    if (events & AFD_POLL_ABORT)
        type |= NotificationType::Read | NotificationType::Write | NotificationType::HangUp;
    if (events & AFD_POLL_CONNECT_FAIL)
        type |= NotificationType::Read | NotificationType::Write | NotificationType::Error;
    return type;
}

static void open_afd(ThreadData& thread_data)
{
    auto poller = System::open_socket_poller();
    if (poller.is_error()) {
        // A process in a sandbox may be kept from opening anything by name, the device included, though it is still
        // handed sockets to watch. It has the process that launched it open the device.
        auto* broker = AccessBroker::the();
        VERIFY(broker);
        poller = broker->open_socket_poller();
    }
    thread_data.afd.handle = MUST(poller).release();
    VERIFY(CreateIoCompletionPort(thread_data.afd.handle, thread_data.iocp.handle, reinterpret_cast<ULONG_PTR>(&thread_data.socket_poll_packet), 0));
}

static AFD_POLL_INFO& socket_poll_info(ThreadData& thread_data)
{
    return *reinterpret_cast<AFD_POLL_INFO*>(thread_data.socket_poll_buffer.data());
}

static bool socket_is_closed(SOCKET socket)
{
    int type = 0;
    int type_size = sizeof(type);
    return getsockopt(socket, SOL_SOCKET, SO_TYPE, reinterpret_cast<char*>(&type), &type_size) == SOCKET_ERROR
        && WSAGetLastError() == WSAENOTSOCK;
}

// Polls all sockets with notifiers for the events those notifiers are waiting for, until finish_socket_poll().
static void start_socket_poll(ThreadData& thread_data, bool should_wait)
{
    VERIFY(!thread_data.socket_poll_is_pending);
    for (;;) {
        thread_data.polled_sockets.clear_with_capacity();
        for (auto& [handle, socket] : thread_data.sockets) {
            if (!socket->is_closed)
                thread_data.polled_sockets.append({ socket->base_socket, socket.ptr() });
        }
        if (thread_data.polled_sockets.is_empty())
            return;

        auto buffer_size = sizeof(AFD_POLL_INFO) + (thread_data.polled_sockets.size() * sizeof(AFD_POLL_HANDLE_INFO));
        thread_data.socket_poll_buffer.resize(buffer_size);
        auto& poll_info = socket_poll_info(thread_data);
        poll_info.Timeout.QuadPart = should_wait ? NumericLimits<i64>::max() : 0;
        poll_info.NumberOfHandles = thread_data.polled_sockets.size();
        poll_info.Exclusive = FALSE;
        for (size_t i = 0; i < thread_data.polled_sockets.size(); i++) {
            auto& polled_socket = thread_data.polled_sockets[i];
            poll_info.Handles[i] = {
                .Handle = reinterpret_cast<HANDLE>(polled_socket.base_socket),
                .Events = socket_poll_events(*polled_socket.socket),
                .Status = 0,
            };
        }

        thread_data.socket_poll = {};
        // A poll whose events have already occurred completes at once, but its completion is still queued.
        if (DeviceIoControl(thread_data.afd.handle, IOCTL_AFD_POLL, &poll_info, buffer_size, &poll_info, buffer_size, NULL, &thread_data.socket_poll)
            || GetLastError() == ERROR_IO_PENDING) {
            thread_data.socket_poll_is_pending = true;
            return;
        }

        // The whole poll fails if any of its sockets was closed under its notifiers. Like poll() with POLLNVAL, those
        // never activate their notifiers, so they are left out of the poll.
        bool found_closed_socket = false;
        for (auto& polled_socket : thread_data.polled_sockets) {
            if (socket_is_closed(polled_socket.base_socket)) {
                polled_socket.socket->is_closed = true;
                found_closed_socket = true;
            }
        }
        if (!found_closed_socket) {
            dbgln("Failed to poll sockets: {}", Error::from_windows_error());
            return;
        }
    }
}

static void handle_socket_poll_completion(ThreadData& thread_data, ThreadEventQueue& event_queue)
{
    thread_data.socket_poll_is_pending = false;

    // A cancelled poll reports no events.
    auto status = static_cast<NTSTATUS>(thread_data.socket_poll.Internal);
    if (!NT_SUCCESS(status))
        return;

    auto& poll_info = socket_poll_info(thread_data);
    size_t polled_socket_index = 0;
    for (ULONG i = 0; i < poll_info.NumberOfHandles; i++) {
        auto& result = poll_info.Handles[i];
        while (polled_socket_index < thread_data.polled_sockets.size() && thread_data.polled_sockets[polled_socket_index].base_socket != reinterpret_cast<SOCKET>(result.Handle))
            polled_socket_index++;
        if (polled_socket_index == thread_data.polled_sockets.size())
            break;

        auto* socket = thread_data.polled_sockets[polled_socket_index].socket;
        if (!socket)
            continue;
        auto type = afd_poll_events_to_notification_type(result.Events);
        for (auto* notifier : socket->notifiers) {
            if ((type & notifier->type()) != NotificationType::None)
                event_queue.post_event(notifier, Core::Event::Type::NotifierActivation);
        }
    }
}

static void wait_for_waitable_object(ThreadData& thread_data, EventLoopWaitableNotifier& notifier_data)
{
    VERIFY(!notifier_data.wait_packet_associated);
    NTSTATUS status = g_system.NtAssociateWaitCompletionPacket(notifier_data.wait_packet.handle, thread_data.iocp.handle, notifier_data.object, &notifier_data, NULL, 0, 0, NULL);
    VERIFY(NT_SUCCESS(status));
    notifier_data.wait_packet_associated = true;
}

static void read_pipe_until_readable(EventLoopPipeNotifier& notifier_data)
{
    static u8 s_zero_byte_buffer;
    notifier_data.pipe_read = {};
    notifier_data.pipe_read.hEvent = notifier_data.wait_event.handle;
    notifier_data.pipe_read_is_pending = false;
    if (ReadFile(notifier_data.pipe_handle, &s_zero_byte_buffer, 0, nullptr, &notifier_data.pipe_read))
        return;
    if (GetLastError() == ERROR_IO_PENDING) {
        notifier_data.pipe_read_is_pending = true;
        return;
    }
    // A read that fails at once, as one does at the end of the pipe, does not set the event, but the reader must still
    // be activated to see it.
    SetEvent(notifier_data.wait_event.handle);
}

static void cancel_pipe_read(EventLoopPipeNotifier& notifier_data)
{
    if (!notifier_data.pipe_read_is_pending || HasOverlappedIoCompleted(&notifier_data.pipe_read))
        return;
    CancelIoEx(notifier_data.pipe_handle, &notifier_data.pipe_read);
    // The read must have stopped writing to pipe_read before it can be freed.
    while (!HasOverlappedIoCompleted(&notifier_data.pipe_read))
        WaitForSingleObject(notifier_data.wait_event.handle, INFINITE);
}

static void fire_due_timers(ThreadData& thread_data)
{
    // TimeoutSet fires due timers in registration order for equal deadlines. (This cannot rely on
    // kernel wakeup order: simultaneously signaled wait completion packets are delivered in LIFO
    // order.)
    auto now = EventLoopClock::now();
    thread_data.timeouts.fire_expired(now);
    // Zero-interval reloads are rescheduled relative to defer them to the next pump.
    thread_data.timeouts.absolutize_relative_timeouts(now);

    arm_master_timer(thread_data);
}

// Returns whether handling the completion may have run code or queued an event, which only a socket poll does not and
// a timer does not while the clock is controlled.
static bool handle_completion(ThreadData& thread_data, OVERLAPPED_ENTRY const& entry, ThreadEventQueue& event_queue)
{
    if (is_process_completion_key(entry.lpCompletionKey)) {
        handle_process_exit(entry);
        return true;
    }
    auto* packet = reinterpret_cast<CompletionPacket*>(entry.lpCompletionKey);

    if (packet->type == CompletionType::Signal) {
        dispatch_pending_signals();
        return true;
    }
    if (packet->type == CompletionType::Wake) {
        // NB: The events are processed once every packet that was taken has been handled. So, what a thread queued
        //     before it found a wake still pending here is seen by this pump, and one that wakes the loop from here on
        //     posts a packet of its own.
        thread_data.waker->is_pending.store(false, AK::MemoryOrder::memory_order_release);
        return true;
    }
    if (packet->type == CompletionType::Timer) {
        auto* master_timer = static_cast<EventLoopMasterTimer*>(packet);
        master_timer->wait_packet_associated = false;
        thread_data.armed_deadline = {};
        // The pump fires the timers of a controlled clock as it moves the clock.
        if (EventLoopClock::is_controlled())
            return false;
        fire_due_timers(thread_data);
        return true;
    }
    if (packet->type == CompletionType::Socket) {
        handle_socket_poll_completion(thread_data, event_queue);
        return false;
    }
    if (packet->type == CompletionType::PipeNotifier) {
        auto* notifier_data = static_cast<EventLoopPipeNotifier*>(packet);
        event_queue.post_event(notifier_data->notifier, Core::Event::Type::NotifierActivation);
        NTSTATUS status = g_system.NtAssociateWaitCompletionPacket(notifier_data->wait_packet.handle, thread_data.iocp.handle, notifier_data->wait_event.handle, notifier_data, NULL, 0, 0, NULL);
        VERIFY(NT_SUCCESS(status));
        thread_data.pipe_notifiers_to_rearm.append(notifier_data);
        return true;
    }
    if (packet->type == CompletionType::WaitableNotifier) {
        auto* notifier_data = static_cast<EventLoopWaitableNotifier*>(packet);
        notifier_data->wait_packet_associated = false;
        event_queue.post_event(notifier_data->notifier, Core::Event::Type::NotifierActivation);
        thread_data.waitable_notifiers_to_rearm.append(notifier_data);
        return true;
    }
    VERIFY_NOT_REACHED();
}

// NOTE: The number of entries to dequeue is to be optimized. Ideally we always dequeue all outstanding packets,
// but we don't want to increase the cost of each pump unnecessarily. If more than one entry is never dequeued
// at once, we could switch to using GetQueuedCompletionStatus which directly returns the values.
static constexpr ULONG completion_entry_count = 32;

// Cancels the socket poll if it is still pending, and waits for it to complete so that its results can be reported
// and its buffer reused. Completions dequeued meanwhile are handled as usual.
static bool finish_socket_poll(ThreadData& thread_data, ThreadEventQueue& event_queue)
{
    if (!thread_data.socket_poll_is_pending)
        return false;
    CancelIoEx(thread_data.afd.handle, &thread_data.socket_poll);
    bool may_have_run_code = false;
    while (thread_data.socket_poll_is_pending) {
        OVERLAPPED_ENTRY entries[completion_entry_count];
        ULONG entries_removed = 0;
        VERIFY(GetQueuedCompletionStatusEx(thread_data.iocp.handle, entries, completion_entry_count, &entries_removed, INFINITE, FALSE));
        for (ULONG i = 0; i < entries_removed; i++) {
            if (handle_completion(thread_data, entries[i], event_queue))
                may_have_run_code = true;
        }
    }
    return may_have_run_code;
}

size_t EventLoopImplementationWindows::pump(PumpMode pump_mode)
{
    auto& event_queue = ThreadEventQueue::current();
    auto* thread_data = ThreadData::the();

    for (auto* notifier_data : thread_data->pipe_notifiers_to_rearm)
        read_pipe_until_readable(*notifier_data);
    thread_data->pipe_notifiers_to_rearm.clear();

    for (auto* notifier_data : thread_data->waitable_notifiers_to_rearm)
        wait_for_waitable_object(*thread_data, *notifier_data);
    thread_data->waitable_notifiers_to_rearm.clear();

    OVERLAPPED_ENTRY entries[completion_entry_count];
    ULONG entries_removed = 0;

    verify_clock_of_timeouts(*thread_data);

    bool has_pending_events = event_queue.has_pending_events();
    DWORD timeout = 0;
    Optional<MonotonicTime> controlled_clock_wake_time;
    if (!has_pending_events && pump_mode == PumpMode::WaitForEvents) {
        timeout = INFINITE;
        // A controlled clock is moved to the next timer's deadline if the loop has nothing else to do.
        if (EventLoopClock::is_controlled())
            controlled_clock_wake_time = thread_data->timeouts.next_timer_expiration();
        if (controlled_clock_wake_time.has_value())
            timeout = 0;
    }

    start_socket_poll(*thread_data, timeout != 0);

    BOOL success = GetQueuedCompletionStatusEx(thread_data->iocp.handle, entries, completion_entry_count, &entries_removed, timeout, FALSE);
    dbgln_if(debug_event_loop, "Event loop dequed {} events", entries_removed);

    bool may_have_run_code = false;
    if (success) {
        for (ULONG i = 0; i < entries_removed; i++) {
            if (handle_completion(*thread_data, entries[i], event_queue))
                may_have_run_code = true;
        }
    } else {
        DWORD error = GetLastError();
        switch (error) {
        case WAIT_TIMEOUT:
            break;
        default:
            dbgln("GetQueuedCompletionStatusEx failed with unexpected error: {}", Error::from_windows_error(error));
            VERIFY_NOT_REACHED();
        }
    }

    if (finish_socket_poll(*thread_data, event_queue))
        may_have_run_code = true;

    if (EventLoopClock::is_controlled()) {
        if (controlled_clock_wake_time.has_value() && !may_have_run_code && !event_queue.has_pending_events())
            EventLoopClock::sleep_until(*controlled_clock_wake_time);
        fire_due_timers(*thread_data);
    }

    return event_queue.process();
}

void EventLoopImplementationWindows::quit(int code)
{
    request_exit(code);
}

void EventLoopImplementationWindows::wake()
{
    m_waker->wake();
}

static SOCKET base_socket(SOCKET socket)
{
    SOCKET base = INVALID_SOCKET;
    DWORD bytes = 0;
    if (WSAIoctl(socket, SIO_BASE_HANDLE, NULL, 0, &base, sizeof(base), &bytes, NULL, NULL) == SOCKET_ERROR)
        return socket;
    return base;
}

static void register_socket_notifier(ThreadData& thread_data, Notifier& notifier)
{
    if (!thread_data.afd.handle)
        open_afd(thread_data);

    auto watched_socket = static_cast<SOCKET>(notifier.native_handle());
    auto& socket = *thread_data.sockets.ensure(watched_socket, [&] {
        auto socket = make<EventLoopSocket>();
        socket->socket = watched_socket;
        return socket;
    });
    // A socket that was closed under its notifiers may have had its handle reused since.
    if (socket.notifiers.is_empty() || socket.is_closed) {
        socket.base_socket = base_socket(socket.socket);
        socket.is_closed = false;
        // WSAEventSelect(), which sockets used to be watched with, made them non-blocking, so this does too.
        u_long non_blocking = 1;
        (void)ioctlsocket(socket.socket, FIONBIO, &non_blocking);
    }
    socket.notifiers.append(&notifier);
    thread_data.socket_notifiers.set(&notifier, &socket);
}

static void unregister_socket_notifier(ThreadData& thread_data, Notifier& notifier, EventLoopSocket& socket)
{
    socket.notifiers.remove_first_matching([&](auto* entry) { return entry == &notifier; });
    if (!socket.notifiers.is_empty())
        return;

    // A signal handler may unregister a notifier while its socket is polled.
    for (auto& polled_socket : thread_data.polled_sockets) {
        if (polled_socket.socket == &socket)
            polled_socket.socket = nullptr;
    }
    thread_data.sockets.remove(socket.socket);
}

static void register_pipe_notifier(ThreadData& thread_data, Notifier& notifier)
{
    auto* handle = reinterpret_cast<HANDLE>(notifier.native_handle());
    VERIFY(!has_flag(notifier.type(), NotificationType::Write));

    auto notifier_data = make<EventLoopPipeNotifier>();
    notifier_data->type = CompletionType::PipeNotifier;
    notifier_data->notifier = &notifier;
    notifier_data->wait_event.handle = CreateEvent(NULL, FALSE, FALSE, NULL);
    VERIFY(notifier_data->wait_event.handle);
    notifier_data->pipe_handle = handle;
    NTSTATUS status = g_system.NtCreateWaitCompletionPacket(&notifier_data->wait_packet.handle, GENERIC_READ | GENERIC_WRITE, NULL);
    VERIFY(NT_SUCCESS(status));
    status = g_system.NtAssociateWaitCompletionPacket(notifier_data->wait_packet.handle, thread_data.iocp.handle, notifier_data->wait_event.handle, notifier_data.ptr(), NULL, 0, 0, NULL);
    VERIFY(NT_SUCCESS(status));
    read_pipe_until_readable(*notifier_data);
    thread_data.pipe_notifiers.set(&notifier, move(notifier_data));
}

static void unregister_pipe_notifier(ThreadData& thread_data, NonnullOwnPtr<EventLoopPipeNotifier> notifier_data)
{
    // We are removing the signalled packets since the caller no longer expects them
    NTSTATUS status = g_system.NtCancelWaitCompletionPacket(notifier_data->wait_packet.handle, TRUE);
    VERIFY(NT_SUCCESS(status));
    thread_data.pipe_notifiers_to_rearm.remove_first_matching([&](auto* entry) { return entry == notifier_data.ptr(); });
    cancel_pipe_read(*notifier_data);
}

static void register_waitable_notifier(ThreadData& thread_data, Notifier& notifier)
{
    VERIFY(!has_flag(notifier.type(), NotificationType::Write));

    auto notifier_data = make<EventLoopWaitableNotifier>();
    notifier_data->type = CompletionType::WaitableNotifier;
    notifier_data->notifier = &notifier;
    notifier_data->object = reinterpret_cast<HANDLE>(notifier.native_handle());
    NTSTATUS status = g_system.NtCreateWaitCompletionPacket(&notifier_data->wait_packet.handle, GENERIC_READ | GENERIC_WRITE, NULL);
    VERIFY(NT_SUCCESS(status));
    wait_for_waitable_object(thread_data, *notifier_data);
    thread_data.waitable_notifiers.set(&notifier, move(notifier_data));
}

static void unregister_waitable_notifier(ThreadData& thread_data, NonnullOwnPtr<EventLoopWaitableNotifier> notifier_data)
{
    if (notifier_data->wait_packet_associated) {
        NTSTATUS status = g_system.NtCancelWaitCompletionPacket(notifier_data->wait_packet.handle, TRUE);
        VERIFY(NT_SUCCESS(status));
    }
    thread_data.waitable_notifiers_to_rearm.remove_first_matching([&](auto* entry) { return entry == notifier_data.ptr(); });
}

void EventLoopManagerWindows::register_notifier(Notifier& notifier)
{
    auto* thread_data = ThreadData::the();
    if (thread_data->socket_notifiers.contains(&notifier) || thread_data->pipe_notifiers.contains(&notifier) || thread_data->waitable_notifiers.contains(&notifier))
        return;

    switch (notifier.kind()) {
    case Notifier::Kind::Socket:
        register_socket_notifier(*thread_data, notifier);
        return;
    case Notifier::Kind::Pipe:
        register_pipe_notifier(*thread_data, notifier);
        return;
    case Notifier::Kind::WaitableObject:
        register_waitable_notifier(*thread_data, notifier);
        return;
    }
    VERIFY_NOT_REACHED();
}

void EventLoopManagerWindows::unregister_notifier(Notifier& notifier)
{
    auto* thread_data = ThreadData::the();
    if (!thread_data)
        return;

    if (auto notifier_data = thread_data->pipe_notifiers.take(&notifier); notifier_data.has_value())
        unregister_pipe_notifier(*thread_data, notifier_data.release_value());
    else if (auto waitable_notifier_data = thread_data->waitable_notifiers.take(&notifier); waitable_notifier_data.has_value())
        unregister_waitable_notifier(*thread_data, waitable_notifier_data.release_value());
    else if (auto socket = thread_data->socket_notifiers.take(&notifier); socket.has_value())
        unregister_socket_notifier(*thread_data, notifier, **socket);
}

intptr_t EventLoopManagerWindows::register_timer(EventReceiver& object, AK::Duration interval, bool should_reload)
{
    VERIFY(!interval.is_negative());
    auto* thread_data = ThreadData::the();
    VERIFY(thread_data);
    verify_clock_of_timeouts(*thread_data);

    auto timer = make<EventLoopTimer>();
    timer->owner = object.make_weak_ptr();
    timer->generation = object.timer_generation();
    timer->interval = interval;
    timer->should_reload = should_reload;
    timer->reload(EventLoopClock::now());
    thread_data->timeouts.schedule_absolute(timer.ptr());

    // Ids are process-wide unique so a stale id (e.g. one unregistered from the wrong thread) can never
    // match another thread's timer.
    static Atomic<intptr_t> next_timer_id { 1 };
    auto timer_id = next_timer_id.fetch_add(1, AK::MemoryOrder::memory_order_relaxed);
    thread_data->timers.set(timer_id, move(timer));
    arm_master_timer(*thread_data);
    return timer_id;
}

void EventLoopManagerWindows::unregister_timer(intptr_t timer_id)
{
    if (auto* thread_data = ThreadData::the()) {
        auto timer = thread_data->timers.take(timer_id);
        if (!timer.has_value())
            return;
        if ((*timer)->is_scheduled())
            thread_data->timeouts.unschedule(timer->ptr());
        arm_master_timer(*thread_data);
    }
}

int EventLoopManagerWindows::register_signal(int signal_number, Function<void(int)> handler)
{
    VERIFY(signal_number > 0 && signal_number < NSIG);

    HANDLE expected = nullptr;
    // Only the first thread to register a handler becomes the signals' target.
    (void)s_signal_iocp.compare_exchange_strong(expected, ThreadData::the()->iocp.handle, AK::MemoryOrder::memory_order_acq_rel);

    auto& handlers = signal_handlers();
    auto handler_id = ++handlers.next_handler_id;
    auto& handlers_of_signal = handlers.handlers_by_signal.ensure(signal_number);
    if (handlers_of_signal.is_empty())
        VERIFY(signal(signal_number, handle_signal) != SIG_ERR);
    handlers_of_signal.set(handler_id, move(handler));
    return handler_id;
}

void EventLoopManagerWindows::unregister_signal(int handler_id)
{
    VERIFY(handler_id != 0);

    auto& handlers = signal_handlers();
    for (auto& [signal_number, handlers_of_signal] : handlers.handlers_by_signal) {
        if (!handlers_of_signal.remove(handler_id))
            continue;
        if (handlers_of_signal.is_empty()) {
            auto signal_number_to_reset = signal_number;
            (void)signal(signal_number_to_reset, SIG_DFL);
            handlers.handlers_by_signal.remove(signal_number_to_reset);
        }
        return;
    }
}

ErrorOr<void> EventLoopManagerWindows::register_process(Process const& process, ESCAPING Function<void(pid_t, Optional<int> exit_code)> exit_handler)
{
    auto* thread_data = ThreadData::the();
    VERIFY(thread_data);

    // NB: Waiting for a process and reading its exit code take no more than the rights to do so. A job would tell of its
    //     exit as well, but a process can only be put in a second job if neither job limits what it may do with windows,
    //     and the sandbox of a helper is a job that does.
    HANDLE process_handle = nullptr;
    if (!DuplicateHandle(GetCurrentProcess(), process.handle().native(), GetCurrentProcess(), &process_handle, SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, FALSE, 0))
        return Error::from_windows_error();
    OwnHandle owned_process_handle { process_handle };

    auto pid = process.pid();
    s_processes.with_locked([&](auto& processes) {
        if (processes.contains(pid))
            return;

        auto process_data = make<EventLoopProcess>();
        process_data->process = move(owned_process_handle);
        process_data->pid = pid;
        process_data->completion_key = allocate_process_completion_key();
        process_data->exit_handler = move(exit_handler);

        NTSTATUS status = g_system.NtCreateWaitCompletionPacket(&process_data->wait_packet.handle, GENERIC_READ | GENERIC_WRITE, NULL);
        VERIFY(NT_SUCCESS(status));
        // A process is signaled once it has exited, and stays so, which queues the packet at once for one that already
        // has.
        status = g_system.NtAssociateWaitCompletionPacket(process_data->wait_packet.handle, thread_data->iocp.handle, process_data->process.handle, reinterpret_cast<PVOID>(process_data->completion_key), reinterpret_cast<PVOID>(static_cast<intptr_t>(pid)), 0, 0, NULL);
        VERIFY(NT_SUCCESS(status));

        processes.set(pid, move(process_data));
    });
    return {};
}

void EventLoopManagerWindows::unregister_process(pid_t pid)
{
    auto maybe_process = s_processes.with_locked([&](auto& processes) {
        return processes.take(pid);
    });
    if (!maybe_process.has_value())
        return;

    auto process_data = maybe_process.release_value();
    // This takes the packet out of the queue as well, if the process has exited meanwhile. A packet that a pump has
    // already taken finds its process gone, and is dropped.
    (void)g_system.NtCancelWaitCompletionPacket(process_data->wait_packet.handle, TRUE);
}

void EventLoopManagerWindows::did_post_event()
{
}

NonnullOwnPtr<EventLoopImplementation> EventLoopManagerWindows::make_implementation()
{
    return make<EventLoopImplementationWindows>();
}

}
