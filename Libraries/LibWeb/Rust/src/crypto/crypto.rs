/*
 * Copyright (c) 2021, Idan Horowitz <idan.horowitz@serenityos.org>
 * Copyright (c) 2022, stelar7 <dudedbz@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use ak::Utf16String;

/// https://w3c.github.io/webcrypto/#dfn-generate-a-random-uuid
pub fn generate_random_uuid() -> Utf16String {
    // 1. Let bytes be a byte sequence of length 16.
    let mut bytes = [0u8; 16];

    // 2. Fill bytes with cryptographically secure random bytes.
    getrandom::fill(&mut bytes).expect("the platform CSPRNG fills buffers");

    // 3. Set the 4 most significant bits of bytes[6], which represent the UUID version, to 0100.
    bytes[6] = (bytes[6] & 0x0f) | 0x40;

    // 4. Set the 2 most significant bits of bytes[8], which represent the UUID variant, to 10.
    bytes[8] = (bytes[8] & 0x3f) | 0x80;

    // 5. Return the string concatenation of «
    //    hexadecimal representation of bytes[0], hexadecimal representation of bytes[1], hexadecimal representation of
    //    bytes[2], hexadecimal representation of bytes[3],
    //    "-",
    //    hexadecimal representation of bytes[4], hexadecimal representation of bytes[5],
    //    "-",
    //    hexadecimal representation of bytes[6], hexadecimal representation of bytes[7],
    //    "-",
    //    hexadecimal representation of bytes[8], hexadecimal representation of bytes[9],
    //    "-",
    //    hexadecimal representation of bytes[10], hexadecimal representation of bytes[11], hexadecimal representation
    //    of bytes[12], hexadecimal representation of bytes[13], hexadecimal representation of bytes[14], hexadecimal
    //    representation of bytes[15]
    //    ».
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut uuid = Vec::with_capacity(36);
    for (index, byte) in bytes.into_iter().enumerate() {
        if matches!(index, 4 | 6 | 8 | 10) {
            uuid.push(b'-');
        }
        uuid.push(HEX_DIGITS[usize::from(byte >> 4)]);
        uuid.push(HEX_DIGITS[usize::from(byte & 0x0f)]);
    }
    Utf16String::from_ascii(&uuid)
}
