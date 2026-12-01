cmake_minimum_required(VERSION 3.25)
project(libva-ladybird LANGUAGES C)

file(READ "${LIBVA_SOURCE_DIR}/meson.build" meson_build)
foreach(part major minor micro)
    string(REGEX MATCH "va_api_${part}_version = ([0-9]+)" _ "${meson_build}")
    string(TOUPPER "${part}" upper_part)
    set(VA_API_${upper_part}_VERSION "${CMAKE_MATCH_1}")
endforeach()
set(VA_API_VERSION "${VA_API_MAJOR_VERSION}.${VA_API_MINOR_VERSION}.${VA_API_MICRO_VERSION}")

set(generated_include_dir "${CMAKE_CURRENT_BINARY_DIR}/include")
configure_file("${LIBVA_SOURCE_DIR}/va/va_version.h.in" "${generated_include_dir}/va/va_version.h" @ONLY)
configure_file("${LIBVA_SOURCE_DIR}/va/drm/va_drm.h" "${generated_include_dir}/va/va_drm.h" COPYONLY)

set(headers
    va.h
    va_backend.h
    va_backend_prot.h
    va_backend_vpp.h
    va_compat.h
    va_dec_av1.h
    va_dec_hevc.h
    va_dec_jpeg.h
    va_dec_vp8.h
    va_dec_vp9.h
    va_dec_vvc.h
    va_drmcommon.h
    va_egl.h
    va_enc_av1.h
    va_enc_h264.h
    va_enc_hevc.h
    va_enc_jpeg.h
    va_enc_mpeg2.h
    va_enc_vp8.h
    va_enc_vp9.h
    va_fei.h
    va_fei_h264.h
    va_fei_hevc.h
    va_prot.h
    va_str.h
    va_tpi.h
    va_vpp.h
)
list(TRANSFORM headers PREPEND "${LIBVA_SOURCE_DIR}/va/")
list(APPEND headers "${generated_include_dir}/va/va_drm.h" "${generated_include_dir}/va/va_version.h")
install(FILES ${headers} DESTINATION include/va)

add_library(va-ladybird forward.c)
target_include_directories(va-ladybird PRIVATE "${LIBVA_SOURCE_DIR}" "${generated_include_dir}")
find_package(Threads REQUIRED)
target_link_libraries(va-ladybird PRIVATE ${CMAKE_DL_LIBS} Threads::Threads)
set_target_properties(va-ladybird PROPERTIES C_VISIBILITY_PRESET hidden POSITION_INDEPENDENT_CODE ON)
install(TARGETS va-ladybird LIBRARY DESTINATION lib ARCHIVE DESTINATION lib)

# FFmpeg finds libva and libva-drm by these names, and both are this library.
foreach(module libva libva-drm)
    configure_file("${module}.pc.in" "${CMAKE_CURRENT_BINARY_DIR}/${module}.pc" @ONLY)
    install(FILES "${CMAKE_CURRENT_BINARY_DIR}/${module}.pc" DESTINATION lib/pkgconfig)
endforeach()
