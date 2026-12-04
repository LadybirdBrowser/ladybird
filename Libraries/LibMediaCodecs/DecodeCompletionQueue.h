/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/ConditionVariable.h>
#include <AK/Function.h>
#include <AK/Mutex.h>
#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Queue.h>
#include <AK/Vector.h>
#include <LibMediaCodecs/DecoderError.h>
#include <LibMediaCodecs/VideoDecoder.h>
#include <LibThreading/Thread.h>

namespace Media {

// Carries the decodes that a device finishes asynchronously from the thread that submits them to a thread that waits for
// each to finish, and back out to the submitting thread in the order they were submitted.
template<typename Pending, typename Completed>
class DecodeCompletionQueue {
    AK_MAKE_NONCOPYABLE(DecodeCompletionQueue);
    AK_MAKE_NONMOVABLE(DecodeCompletionQueue);

public:
    // Runs on the completion thread, without the queue's lock held.
    using Completer = Function<DecoderErrorOr<Completed>(Pending&)>;

    DecodeCompletionQueue() = default;

    ~DecodeCompletionQueue()
    {
        VERIFY(m_thread == nullptr);
    }

    DecoderErrorOr<void> start(StringView thread_name, Completer completer)
    {
        m_completer = move(completer);
        m_thread = DECODER_TRY_ALLOC(Threading::Thread::try_create(thread_name, [this] -> intptr_t {
            complete_until_stopped();
            return 0;
        }));
        m_thread->start();
        return {};
    }

    // Waits for the decode being completed, if any, and leaves the rest to be discarded.
    void stop()
    {
        {
            MutexLocker locker { m_mutex };
            m_should_stop = true;
            m_condition.broadcast();
        }
        if (m_thread)
            (void)m_thread->join();
        m_thread = nullptr;
    }

    void set_decode_completed_callback(Function<void(DecodeCompletion)> callback)
    {
        MutexLocker locker { m_mutex };
        m_decode_completed_callback = move(callback);
    }

    bool has_any_decode_in_progress() const
    {
        MutexLocker locker { m_mutex };
        return decodes_in_progress_while_locked() > 0 || !m_completed.is_empty() || m_failure.has_value();
    }

    // The decodes still being completed, and those completed but not yet taken.
    size_t uncollected_count() const
    {
        MutexLocker locker { m_mutex };
        return decodes_in_progress_while_locked() + m_completed.size();
    }

    void wait_until_decodes_in_progress_are_fewer_than(size_t count)
    {
        MutexLocker locker { m_mutex };
        while (decodes_in_progress_while_locked() >= count && !m_should_stop)
            m_condition.wait();
    }

    void enqueue(Pending pending)
    {
        enqueue_entry({ move(pending) });
    }

    // Marks the end of the stream, after the decodes enqueued before it.
    void enqueue_end_of_stream()
    {
        enqueue_entry({});
    }

    // Waits for a decode still being completed only when told to, since only then would nothing else wake the caller.
    DecoderErrorOr<Completed> take_completed(bool wait_for_completion)
    {
        MutexLocker locker { m_mutex };
        while (m_completed.is_empty()) {
            if (m_failure.has_value())
                return m_failure.release_value();
            if (m_completed_end_of_stream)
                return DecoderError::with_description(DecoderErrorCategory::EndOfStream, "The decoder has been drained"sv);
            if (!wait_for_completion)
                return DecoderError::with_description(DecoderErrorCategory::NeedsMoreInput, "The decoder has no finished frame to hand out"sv);

            m_caller_is_waiting = true;
            m_condition.wait();
            m_caller_is_waiting = false;
        }
        return m_completed.take_first();
    }

    // Puts back a completed decode that could not be handed out yet, to be taken first next time.
    void return_to_front(Completed completed)
    {
        MutexLocker locker { m_mutex };
        m_completed.prepend(move(completed));
    }

    // Only the first failure is kept, since it is the one that says whether another decoder can take the stream over.
    void record_failure(DecoderError error)
    {
        MutexLocker locker { m_mutex };
        if (!m_failure.has_value())
            m_failure = move(error);
    }

    // Forgets every decode, including the one being completed. Everything discarded is released after the queue's lock,
    // which the completion thread waits on, and the decodes not yet completed are given back for the caller to release.
    Vector<Pending> discard_all()
    {
        Vector<Pending> discarded;
        Vector<Completed> discarded_completed;
        {
            MutexLocker locker { m_mutex };
            m_generation++;
            while (!m_in_progress.is_empty()) {
                auto entry = m_in_progress.dequeue();
                if (entry.pending.has_value())
                    discarded.append(entry.pending.release_value());
            }
            discarded_completed = move(m_completed);
            m_failure.clear();
            m_completed_end_of_stream = false;
        }
        return discarded;
    }

private:
    struct Entry {
        // None marks the end of the stream.
        Optional<Pending> pending;
        u64 generation { 0 };
    };

    size_t decodes_in_progress_while_locked() const
    {
        return m_in_progress.size() + (m_entry_is_completing ? 1 : 0);
    }

    void enqueue_entry(Entry entry)
    {
        MutexLocker locker { m_mutex };
        entry.generation = m_generation;
        m_in_progress.enqueue(move(entry));
        m_condition.broadcast();
    }

    void complete_until_stopped()
    {
        while (true) {
            Entry entry;
            {
                MutexLocker locker { m_mutex };
                while (m_in_progress.is_empty() && !m_should_stop)
                    m_condition.wait();
                if (m_should_stop)
                    return;
                entry = m_in_progress.dequeue();
                m_entry_is_completing = true;
            }

            Optional<DecoderErrorOr<Completed>> completed;
            if (entry.pending.has_value())
                completed = m_completer(entry.pending.value());

            MutexLocker locker { m_mutex };
            m_entry_is_completing = false;
            auto completion = DecodeCompletion::ProducedNothing;
            if (entry.generation == m_generation) {
                if (!completed.has_value()) {
                    m_completed_end_of_stream = true;
                } else if (completed->is_error()) {
                    if (!m_failure.has_value())
                        m_failure = completed->release_error();
                } else if (!m_failure.has_value()) {
                    // Decodes after a failure would go out before it, skipping the failed one.
                    m_completed.append(completed->release_value());
                }
                completion = DecodeCompletion::ProducedOutput;
            }
            auto caller_needs_waking = completion == DecodeCompletion::ProducedOutput || m_in_progress.is_empty();
            if (caller_needs_waking && !m_caller_is_waiting && m_decode_completed_callback)
                m_decode_completed_callback(completion);
            m_condition.broadcast();
        }
    }

    Completer m_completer;
    RefPtr<Threading::Thread> m_thread;

    mutable Mutex m_mutex;
    ConditionVariable m_condition { m_mutex };
    Queue<Entry> m_in_progress;
    bool m_entry_is_completing { false };
    Vector<Completed> m_completed;
    Optional<DecoderError> m_failure;
    bool m_completed_end_of_stream { false };
    bool m_caller_is_waiting { false };
    bool m_should_stop { false };
    u64 m_generation { 0 };
    Function<void(DecodeCompletion)> m_decode_completed_callback;
};

}
