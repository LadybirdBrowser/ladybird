/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

// A crate with no code: its build script writes the C++ header of the media vocabulary that libmedia_rust defines,
// which LibMediaCodecs' headers include, so that the C++ that includes them waits for the header alone rather than
// for the crate (Libraries/LibMediaCodecs/CMakeLists.txt).
