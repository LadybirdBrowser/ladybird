/*
 * Copyright (c) 2025, Ryszard Goc <ryszardgoc@gmail.com>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Assertions.h>
#include <AK/Mutex.h>
#include <AK/Windows.h>
#include <new>

namespace AK {

template<>
Mutex::MutexBase()
{
    static_assert(sizeof(m_storage) == sizeof(SRWLOCK));
    PSRWLOCK pSRW = new (m_storage) SRWLOCK;
    InitializeSRWLock(pSRW);
}
template<>
Mutex::~MutexBase() = default;

template<>
void Mutex::lock()
{
    AcquireSRWLockExclusive(reinterpret_cast<PSRWLOCK>(m_storage));
}

template<>
bool Mutex::try_lock()
{
    return TryAcquireSRWLockExclusive(reinterpret_cast<PSRWLOCK>(m_storage));
}

template<>
void Mutex::unlock()
{
    ReleaseSRWLockExclusive(reinterpret_cast<PSRWLOCK>(m_storage));
}

template<>
RecursiveMutex::MutexBase()
{
    static_assert(sizeof(m_storage) == sizeof(CRITICAL_SECTION));
    LPCRITICAL_SECTION pCS = new (m_storage) CRITICAL_SECTION;
    // TODO: Optimize this for our use case
    InitializeCriticalSectionAndSpinCount(pCS, 4000);
}

template<>
RecursiveMutex::~MutexBase()
{
    DeleteCriticalSection(reinterpret_cast<LPCRITICAL_SECTION>(m_storage));
}

template<>
void RecursiveMutex::lock()
{
    EnterCriticalSection(reinterpret_cast<LPCRITICAL_SECTION>(m_storage));
}

template<>
bool RecursiveMutex::try_lock()
{
    return TryEnterCriticalSection(reinterpret_cast<LPCRITICAL_SECTION>(m_storage));
}

template<>
void RecursiveMutex::unlock()
{
    LeaveCriticalSection(reinterpret_cast<LPCRITICAL_SECTION>(m_storage));
}

template class MutexBase<false>;
template class MutexBase<true>;

}
