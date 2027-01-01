function(add_simple_fuzzer name)
  add_executable(${name} "${name}.cpp")

  if (ENABLE_FUZZERS_OSSFUZZ)
    if (EXISTS "${CMAKE_CURRENT_SOURCE_DIR}/${name}.dict")
      configure_file("${name}.dict" "${FUZZER_DICTIONARY_DIRECTORY}/${name}.dict" COPYONLY)
    endif()
    target_link_libraries(${name}
      PUBLIC ${ARGN} AK LibCore)
  elseif (ENABLE_FUZZERS_LIBFUZZER)
    target_compile_options(${name}
      PRIVATE $<$<CXX_COMPILER_ID:Clang>:-g -O1 -fsanitize=fuzzer>
      )
    target_link_libraries(${name}
      PUBLIC ${ARGN} AK LibCore
      PRIVATE $<$<CXX_COMPILER_ID:Clang>:-fsanitize=fuzzer>
      )
  else()
    target_sources(${name} PRIVATE "EntryShim.cpp")
    target_link_libraries(${name} PUBLIC ${ARGN} AK LibCore)
  endif()

  if (CMAKE_CXX_COMPILER_ID MATCHES "Clang$")
    target_compile_options(${name} PRIVATE -Wno-missing-prototypes)
  else()
    target_compile_options(${name} PRIVATE -Wno-missing-declarations)
  endif()
endfunction()

include(fuzzers.cmake)

import_rust_crate(MANIFEST_PATH MatroskaReader/Cargo.toml CRATE_NAME fuzz_matroska_reader FEATURES allocator)
# The crate calls into the C++ that the MediaServer crate calls into.
target_link_libraries(fuzz_matroska_reader INTERFACE LibAudio LibCore LibIPC LibMediaCodecs)
if (APPLE)
    target_link_libraries(fuzz_matroska_reader INTERFACE "-framework IOSurface")
endif()
import_rust_crate(MANIFEST_PATH WasmParser/Cargo.toml CRATE_NAME fuzz_wasm_parser FEATURES allocator)
import_rust_crate(MANIFEST_PATH WOFF/Cargo.toml CRATE_NAME fuzz_woff FEATURES allocator)
# The crate calls into the C++ that the crate of LibGfx calls into.
target_link_libraries(fuzz_woff INTERFACE LibCore LibGfx LibIPC $<LINK_ONLY:harfbuzz>)
import_rust_crate(MANIFEST_PATH XML/Cargo.toml CRATE_NAME fuzz_xml FEATURES allocator)

foreach(target IN LISTS FUZZER_TARGETS)
  add_simple_fuzzer("Fuzz${target}" "${FUZZER_DEPENDENCIES_${target}}")
endforeach()

if (ENABLE_FUZZERS_LIBFUZZER)
set(CMAKE_EXE_LINKER_FLAGS "${ORIGINAL_CMAKE_EXE_LINKER_FLAGS} -fsanitize=address")
set(CMAKE_SHARED_LINKER_FLAGS "${ORIGINAL_CMAKE_SHARED_LINKER_FLAGS} -fsanitize=address")
set(CMAKE_MODULE_LINKER_FLAGS "${ORIGINAL_CMAKE_MODULE_LINKER_FLAGS} -fsanitize=address")
add_executable(FuzzilliJs FuzzilliJs.cpp)
target_compile_options(FuzzilliJs
    PRIVATE $<$<CXX_COMPILER_ID:Clang>:-g -O1 -fsanitize-coverage=trace-pc-guard>
    )
target_link_libraries(FuzzilliJs
    PUBLIC AK LibCore LibJSStandalone LibGC
    PRIVATE $<$<CXX_COMPILER_ID:Clang>:-fsanitize-coverage=trace-pc-guard>
    )
endif()
