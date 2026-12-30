#!/usr/bin/env bash

set -e

cd angle

ninja -j"$(nproc)" -C out \
    libEGL.so \
    libGLESv1_CM.so \
    libGLESv2.so \
    libchrome_zlib.so \
    libfeature_support.so \
    libthird_party_abseil-cpp_absl.so
