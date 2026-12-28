set(SOURCES
    AllocationTrace.cpp
    Assertions.cpp
    Base64.cpp
    ByteString.cpp
    ByteStringImpl.cpp
    CircularBuffer.cpp
    Demangle.cpp
    Error.cpp
    FFIHelpers.cpp
    Format.cpp
    Hex.cpp
    JsonArray.cpp
    JsonObject.cpp
    JsonParser.cpp
    JsonValue.cpp
    MathFunctions.cpp
    MemoryStream.cpp
    NumberFormat.cpp
    OptionParser.cpp
    Random.cpp
    StackInfo.cpp
    StackUnwinder.cpp
    Stream.cpp
    String.cpp
    StringBase.cpp
    StringBuilder.cpp
    StringConversions.cpp
    StringUtils.cpp
    StringView.cpp
    ThreadID.cpp
    Time.cpp
    Utf16FlyString.cpp
    Utf16String.cpp
    Utf16StringBuilder.cpp
    Utf16StringData.cpp
    Utf16View.cpp
    Utf8View.cpp
    kmalloc.cpp
)

if (WIN32)
    list(APPEND SOURCES
        LexicalPathWindows.cpp
        DemangleWindows.cpp
        ConditionVariableWindows.cpp
        MutexWindows.cpp
        RWLockWindows.cpp
    )
else()
    list(APPEND SOURCES
        LexicalPath.cpp
        ConditionVariablePOSIX.cpp
        MutexPOSIX.cpp
        RWLockPOSIX.cpp
    )
endif()

# The table of static fly strings. See Utf16StringData.h.
set(UTF16_STATIC_STRING_GENERATOR "${LADYBIRD_SOURCE_DIR}/Meta/Generators/generate_utf16_static_strings.py")
set(UTF16_STATIC_STRING_MANIFEST "${LADYBIRD_SOURCE_DIR}/Meta/static-fly-string-sources.txt")
file(STRINGS "${UTF16_STATIC_STRING_MANIFEST}" UTF16_STATIC_STRING_LISTS REGEX "^[^#]")
list(TRANSFORM UTF16_STATIC_STRING_LISTS PREPEND "${LADYBIRD_SOURCE_DIR}/")
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${UTF16_STATIC_STRING_MANIFEST}")
# NB: The generator writes an output only if it changes, and the depfile names the IDL files and the Python modules
#     that it reads besides the lists. The ak crate of every cargo build takes the Rust output (see AK/Rust/build.rs).
add_custom_command(
    OUTPUT Utf16StaticStringTable.h Utf16StaticStringTable.cpp Utf16StaticStringEntries.h Utf16StaticFlyStrings.rs
    COMMAND ${Python3_EXECUTABLE} "${UTF16_STATIC_STRING_GENERATOR}"
            --manifest "${UTF16_STATIC_STRING_MANIFEST}" --source-root "${LADYBIRD_SOURCE_DIR}"
            --header Utf16StaticStringTable.h --implementation Utf16StaticStringTable.cpp
            --entries Utf16StaticStringEntries.h --rust Utf16StaticFlyStrings.rs
            --depfile "${CMAKE_CURRENT_BINARY_DIR}/Utf16StaticStringTable.d"
    VERBATIM
    DEPENDS "${UTF16_STATIC_STRING_GENERATOR}" "${UTF16_STATIC_STRING_MANIFEST}" ${UTF16_STATIC_STRING_LISTS}
    DEPFILE "${CMAKE_CURRENT_BINARY_DIR}/Utf16StaticStringTable.d"
)
list(APPEND SOURCES "${CMAKE_CURRENT_BINARY_DIR}/Utf16StaticStringTable.cpp")
set(LADYBIRD_STATIC_FLY_STRINGS "${CMAKE_CURRENT_BINARY_DIR}/Utf16StaticFlyStrings.rs")
set(LADYBIRD_STATIC_FLY_STRINGS "${LADYBIRD_STATIC_FLY_STRINGS}" PARENT_SCOPE)
add_custom_target(generate_utf16_static_strings DEPENDS "${LADYBIRD_STATIC_FLY_STRINGS}")

ladybird_lib(AK ak)
add_dependencies(AK generate_utf16_static_strings)

configure_file(Debug.h.in Debug.h @ONLY)

target_include_directories(AK SYSTEM PRIVATE "${LLVM_LIBC_INCLUDE_DIR}/llvm-libc")


if(cpptrace_FOUND AND LADYBIRD_ENABLE_CPPTRACE)
    target_link_libraries(AK PRIVATE cpptrace::cpptrace)
    target_compile_definitions(AK PRIVATE AK_HAS_CPPTRACE=1)
elseif(Backtrace_FOUND)
    if (CMAKE_VERSION VERSION_GREATER_EQUAL 3.30)
        target_link_libraries(AK PRIVATE Backtrace::Backtrace)
    else()
        target_include_directories(AK PRIVATE ${Backtrace_INCLUDE_DIRS})
        target_link_libraries(AK PRIVATE ${Backtrace_LIBRARIES})
    endif()
else()
    message(WARNING "Cpptrace and Backtrace.h not found. Stack traces will not be available.")
endif()
configure_file(Backtrace.h.in Backtrace.h @ONLY)

target_link_libraries(AK PRIVATE FastFloat::fast_float simdutf::simdutf zmij::zmij)

if (ENABLE_ALLOCATION_TRACING)
    if (NOT UNIX OR ENABLE_ADDRESS_SANITIZER OR ENABLE_MEMORY_SANITIZER OR ENABLE_THREAD_SANITIZER)
        message(FATAL_ERROR "Allocation tracing requires a POSIX build without address, memory or thread sanitizers")
    endif()
    target_compile_definitions(AK PRIVATE ENABLE_ALLOCATION_TRACING)
endif()

# Only the archive linked into AK may own the fly-string table. The ak
# crate itself is an rlib that appears in several libraries in a process.
set(ak_ffi_features)
if (ENABLE_LADYBIRD_ALLOCATOR)
    list(APPEND ak_ffi_features native-heap)
    target_compile_definitions(AK PUBLIC ENABLE_LADYBIRD_ALLOCATOR)
endif()
import_rust_crate(
    MANIFEST_PATH Rust/FFI/Cargo.toml
    CRATE_NAME ak_ffi
    NO_AK
    SEPARATE_TARGET_DIR
    ENVIRONMENT LADYBIRD_BUILDS_AK=1
    FEATURES ${ak_ffi_features}
)
add_dependencies(ak_ffi-build generate_utf16_static_strings)
target_link_libraries(AK PRIVATE "$<BUILD_INTERFACE:ak_ffi>")
if (NOT BUILD_SHARED_LIBS)
    # Imported Cargo targets cannot be exported. Static AK consumers
    # need the archive and its platform link requirements.
    install(FILES "$<TARGET_FILE:ak_ffi>" DESTINATION "${CMAKE_INSTALL_LIBDIR}" COMPONENT Lagom_Development)
    get_target_property(ak_archive ak_ffi IMPORTED_LOCATION)
    get_filename_component(ak_filename "${ak_archive}" NAME)
    get_property(ak_libraries TARGET ak_ffi PROPERTY INTERFACE_LINK_LIBRARIES)
    get_property(ak_options TARGET ak_ffi PROPERTY INTERFACE_LINK_OPTIONS)
    set(ak_libdir "${CMAKE_INSTALL_LIBDIR}")
    if (NOT IS_ABSOLUTE "${ak_libdir}")
        set(ak_libdir "$<INSTALL_PREFIX>/${ak_libdir}")
    endif()
    target_link_libraries(AK INTERFACE "$<INSTALL_INTERFACE:${ak_libdir}/${ak_filename};${ak_libraries}>")
    target_link_options(AK INTERFACE "$<INSTALL_INTERFACE:${ak_options}>")

    # The Rust archive calls back into AK. Give one-pass linkers another
    # chance to pull in those objects after they have seen ak_ffi.
    # TARGET_NAME keeps the reference valid in the installed export.
    target_link_libraries(AK INTERFACE "$<TARGET_FILE:$<TARGET_NAME:AK>>")
endif()

# FIXME: Make this generic for all imported shared library dependencies and apply globally
if (BUILD_SHARED_LIBS AND NOT CMAKE_SKIP_INSTALL_RULES AND NOT "${VCPKG_INSTALLED_DIR}" STREQUAL "")
    install(IMPORTED_RUNTIME_ARTIFACTS simdutf::simdutf
            LIBRARY COMPONENT Lagom_Runtime NAMELINK_COMPONENT Lagom_Development
            FRAMEWORK COMPONENT Lagom_Runtime
    )
endif()

if (WIN32)
    # FIXME: Windows on ARM
    target_link_libraries(AK PRIVATE clang_rt.builtins-x86_64.lib)
    target_link_libraries(AK PRIVATE Bcrypt.lib)
    ladybird_delay_load(AK dbghelp.dll)
    # FIXME: Add support for building LibUnicode in sanitize
    #   lld-link: error: /failifmismatch: mismatch detected for 'annotate_string':
    #   >>> lagom-ak.lib(Utf16View.cpp.obj) has value 1
    #   >>> lagom-unicode.lib(IDNA.cpp.obj) has value 0
    if (ENABLE_ADDRESS_SANITIZER)
        target_compile_options(AK PRIVATE -fno-sanitize=address)
    endif()
elseif (APPLE)
    set(ASSERTION_HANDLER_VISIBILITY PRIVATE)
    if (NOT BUILD_SHARED_LIBS)
        set(ASSERTION_HANDLER_VISIBILITY INTERFACE)
    endif()
    target_link_options(AK ${ASSERTION_HANDLER_VISIBILITY} LINKER:-U,_ak_assertion_handler)
endif()

# Manually install AK headers
if (ENABLE_INSTALL_HEADERS)
    install(
        DIRECTORY "${CMAKE_CURRENT_SOURCE_DIR}"
        COMPONENT Lagom_Development
        DESTINATION ${CMAKE_INSTALL_INCLUDEDIR}
        FILES_MATCHING PATTERN "*.h"
    )
    install(FILES
        ${CMAKE_CURRENT_BINARY_DIR}/Debug.h
        ${CMAKE_CURRENT_BINARY_DIR}/Backtrace.h
        ${CMAKE_CURRENT_BINARY_DIR}/Utf16StaticStringEntries.h
        ${CMAKE_CURRENT_BINARY_DIR}/Utf16StaticStringTable.h
        COMPONENT Lagom_Development
        DESTINATION "${CMAKE_INSTALL_INCLUDEDIR}/AK"
    )
endif()

test_rust_crate(MANIFEST_PATH Rust/Cargo.toml CRATE_NAME ak IN libhttp_rust)
test_rust_crate(
    MANIFEST_PATH ../Libraries/LibAllocator/FFI/Cargo.toml
    CRATE_NAME allocator_ffi
    IN ak_ffi
    FEATURES ${ak_ffi_features}
)
test_rust_crate(
    MANIFEST_PATH ../Libraries/LibAllocator/Cargo.toml
    CRATE_NAME liballocator
    IN allocation_replay
    TESTS
        address_space
        allocator
        classification
        exit
        global
        inline_vector
        object
        vector
)
