/*
 * Copyright (c) 2024, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/StdLibExtras.h>
#include <AK/Types.h>
#include <AK/kmalloc.h>
#include <LibGC/Export.h>
#include <LibGC/HoldsNoCellEdges.h>

namespace GC {

struct CAPI;
class Cell;
class CellAllocator;
struct CellTypeInfo;
struct CellTypeThunks;
class DeferGC;
class ForeignCell;
class RootImpl;
class Heap;
class HeapGroup;
class CrossHeapMemberBase;
class HeapBlock;
class NanBoxedValue;
class Timer;
class WeakContainer;
class WeakImpl;

template<typename T>
class Function;

template<typename T>
class HeapHashTable;

template<class T>
class Root;

template<class T>
class Ref;

template<class T>
class Ptr;

template<class T>
class Member;

template<class T>
class NonnullMember;

template<class T>
class HeapVector;

template<class T, size_t inline_capacity = 0>
class RootVector;

template<typename T, typename TraitsForT, bool IsOrdered>
class RootHashTable;

template<typename K, typename V>
class WeakHashMap;

}

namespace AK {

// Keep arrays of native cell pointers and root handles with pointer arrays
// even at call sites where the pointed-to cell is incomplete.
template<typename T>
inline constexpr HeapPartition ArrayHeapPartition<GC::Ptr<T>> = HeapPartition::PointerArray;
template<typename T>
inline constexpr HeapPartition ArrayHeapPartition<GC::Ref<T>> = HeapPartition::PointerArray;
template<typename T>
inline constexpr HeapPartition ArrayHeapPartition<GC::Root<T>> = HeapPartition::PointerArray;
template<typename T>
inline constexpr HeapPartition ArrayHeapPartition<GC::Member<T>> = HeapPartition::PointerArray;
template<typename T>
inline constexpr HeapPartition ArrayHeapPartition<GC::NonnullMember<T>> = HeapPartition::PointerArray;
template<typename T>
inline constexpr HeapPartition ArrayHeapPartition<GC::Function<T>> = HeapPartition::Callable;

}
