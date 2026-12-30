/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

/// AK::fill_with_random(): fills `buffer` from the best CSPRNG of the platform.
#[cfg(target_os = "macos")]
pub fn fill_with_random(buffer: &mut [u8]) {
    // OPTIMIZATION: The getrandom crate calls getentropy() here, which is a system call every time. This generator runs
    //               in user space, and the kernel seeds it.
    // SAFETY: The buffer is writable for its whole length.
    unsafe { libc::arc4random_buf(buffer.as_mut_ptr().cast(), buffer.len()) };
}

/// AK::fill_with_random(): fills `buffer` from the best CSPRNG of the platform.
#[cfg(not(target_os = "macos"))]
pub fn fill_with_random(buffer: &mut [u8]) {
    getrandom::fill(buffer).expect("the platform CSPRNG fills buffers");
}
