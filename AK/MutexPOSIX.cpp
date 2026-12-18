/*
 * Copyright (c) 2018-2021, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2021, kleines Filmröllchen <malu.bertsch@gmail.com>
 * Copyright (c) 2025, Ryszard Goc <ryszardgoc@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Assertions.h>
#include <AK/Diagnostics.h>
#include <AK/Error.h>
#include <AK/Format.h>
#include <AK/Mutex.h>
#include <AK/Platform.h>
#include <pthread.h>

namespace AK {

namespace {

ALWAYS_INLINE pthread_mutex_t* to_impl(void* ptr)
{
    return reinterpret_cast<pthread_mutex_t*>(ptr);
}

}

template<bool recursive>
MutexBase<recursive>::~MutexBase()
{
    int result = pthread_mutex_destroy(to_impl(m_storage));
    if (result != 0) {
        warnln("pthread_mutex_destroy failed with: {}", Error::from_errno(result));
        VERIFY_NOT_REACHED();
    }
}

template<bool recursive>
bool MutexBase<recursive>::try_lock()
{
    int result = pthread_mutex_trylock(to_impl(m_storage));
    if (result == 0)
        return true;
    if (result == EBUSY)
        return false;
    warnln("pthread_mutex_lock failed with: {}", Error::from_errno(result));
    VERIFY_NOT_REACHED();
}

template<bool recursive>
void MutexBase<recursive>::lock()
{
    int result = pthread_mutex_lock(to_impl(m_storage));
    if (result != 0) {
        warnln("pthread_mutex_lock failed with: {}", Error::from_errno(result));
        VERIFY_NOT_REACHED();
    }
}

template<bool recursive>
void MutexBase<recursive>::unlock()
{
    int result = pthread_mutex_unlock(to_impl(m_storage));
    if (result != 0) {
        warnln("pthread_mutex_unlock failed with: {}", Error::from_errno(result));
        VERIFY_NOT_REACHED();
    }
}

template<bool recursive>
MutexBase<recursive>::MutexBase()
{
    static_assert(sizeof(m_storage) == sizeof(pthread_mutex_t));
    pthread_mutex_t* mutex_ptr = new (m_storage) pthread_mutex_t;
    pthread_mutexattr_t attr;
    pthread_mutexattr_init(&attr);
    pthread_mutexattr_settype(&attr, recursive ? PTHREAD_MUTEX_RECURSIVE : PTHREAD_MUTEX_ERRORCHECK);
    int result = pthread_mutex_init(mutex_ptr, &attr);
    if (result != 0) {
        warnln("pthread_mutex_init failed with: {}", Error::from_errno(result));
        VERIFY_NOT_REACHED();
    }
    pthread_mutexattr_destroy(&attr);
}

template class MutexBase<false>;
template class MutexBase<true>;

}
