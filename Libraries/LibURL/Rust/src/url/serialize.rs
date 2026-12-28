/*
 * Copyright (c) 2026, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::net::Ipv4Addr;

// Include the colon so the entire port can be replaced in a single edit.
pub(crate) fn serialize_port(port: u16, buffer: &mut [u8; 6]) -> &str {
    let i = write_decimal(port, buffer);
    buffer[i - 1] = b':';
    str::from_utf8(&buffer[i - 1..]).unwrap()
}

fn write_decimal(mut value: u16, buffer: &mut [u8; 6]) -> usize {
    let mut i = buffer.len();
    loop {
        i -= 1;
        buffer[i] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            return i;
        }
    }
}

// https://url.spec.whatwg.org/#concept-ipv4-serializer
pub(super) fn serialize_ipv4_address(address: Ipv4Addr, buffer: &mut [u8; 16]) -> &str {
    let mut length = 0;
    for (i, octet) in address.octets().into_iter().enumerate() {
        if i != 0 {
            buffer[length] = b'.';
            length += 1;
        }
        if octet >= 100 {
            buffer[length] = b'0' + octet / 100;
            length += 1;
        }
        if octet >= 10 {
            buffer[length] = b'0' + (octet / 10) % 10;
            length += 1;
        }
        buffer[length] = b'0' + octet % 10;
        length += 1;
    }
    &super::input::validated_str(buffer)[..length]
}
