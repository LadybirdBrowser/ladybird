ladybird_test_suite(AK)

set(AK_TEST_SOURCES
    TestAddOnlyAtomicSet.cpp
    TestAllOf.cpp
    TestAnyOf.cpp
    TestArray.cpp
    TestAtomic.cpp
    TestBadge.cpp
    TestBase64.cpp
    TestBinarySearch.cpp
    TestBitCast.cpp
    TestBitmap.cpp
    TestBuiltinWrappers.cpp
    TestByteBuffer.cpp
    TestByteString.cpp
    TestCharacterTypes.cpp
    TestChecked.cpp
    TestCircularBuffer.cpp
    TestDemangle.cpp
    TestDistinctNumeric.cpp
    TestDoublyLinkedList.cpp
    TestEndian.cpp
    TestEnumBits.cpp
    TestEnumerate.cpp
    TestFFIHelpers.cpp
    TestFind.cpp
    TestFixedArray.cpp
    TestFormat.cpp
    TestFunction.cpp
    TestGenericLexer.cpp
    TestGenericShorthands.cpp
    TestHashFunctions.cpp
    TestHashMap.cpp
    TestHashTable.cpp
    TestHeapPartition.cpp
    TestHex.cpp
    TestIndexSequence.cpp
    TestInsertionSort.cpp
    TestIntegerMath.cpp
    TestIntrusiveList.cpp
    TestIPv4Address.cpp
    TestIPv6Address.cpp
    TestJSON.cpp
    TestLEB128.cpp
    TestMath.cpp
    TestMemory.cpp
    TestMemoryStream.cpp
    TestNeverDestroyed.cpp
    TestNonnullOwnPtr.cpp
    TestNonnullRefPtr.cpp
    TestNumberFormat.cpp
    TestOptional.cpp
    TestOptionParser.cpp
    TestOwnPtr.cpp
    TestQueue.cpp
    TestQuickSort.cpp
    TestRandom.cpp
    TestRefPtr.cpp
    TestSaturatingMath.cpp
    TestSeqLock.cpp
    TestSharedMemoryValue.cpp
    TestSourceGenerator.cpp
    TestSourceLocation.cpp
    TestSpan.cpp
    TestStackUnwinder.cpp
    TestStdLibExtras.cpp
    TestString.cpp
    TestStringConversions.cpp
    TestStringUtils.cpp
    TestStringView.cpp
    TestTearableAtomic.cpp
    TestThreadSafeWeakable.cpp
    TestTime.cpp
    TestTuple.cpp
    TestTypedTransfer.cpp
    TestTypeTraits.cpp
    TestUtf16FlyString.cpp
    TestUtf16String.cpp
    TestUtf16StringBuilder.cpp
    TestUtf16View.cpp
    TestUtf8View.cpp
    TestVariant.cpp
    TestVector.cpp
    TestWeakPtr.cpp
)

# FIXME: LexicalPathWindows has some parenting and path parts sizing inconsistencies with LexicalPath, so it deserves
#  it's own platform-specific tests to avoid if-def soup in the Unix-based tests.
if(NOT WIN32)
    list(APPEND AK_TEST_SOURCES TestLexicalPath.cpp)
else()
    list(APPEND AK_TEST_SOURCES TestDelayLoadWindows.cpp)
endif()

target_sources(TestAK PRIVATE ${AK_TEST_SOURCES})
target_link_libraries(TestAK PRIVATE LibThreading LibUnicode)

if (WIN32)
    # FIXME: Windows on ARM
    target_link_libraries(TestAK PRIVATE clang_rt.builtins-x86_64.lib)
endif()

if (APPLE)
    ladybird_test(TestFunctionObjC.mm AK NAME TestFunctionObjC)

    ladybird_test(TestFunctionObjC.mm AK NAME TestFunctionObjCArc)
    target_compile_options(TestFunctionObjCArc PRIVATE -fobjc-arc)
endif()

if (ENABLE_ALLOCATION_TRACING)
    add_executable(TestAllocationTraceChild AllocationTraceChild.cpp)
    target_link_libraries(TestAllocationTraceChild PRIVATE AK)
    add_dependencies(TestAK TestAllocationTraceChild allocation-replay)
    ladybird_python_test(test-allocation-trace.py ARGS "$<TARGET_FILE:TestAllocationTraceChild>" "$<TARGET_FILE:allocation-replay>")
endif()
