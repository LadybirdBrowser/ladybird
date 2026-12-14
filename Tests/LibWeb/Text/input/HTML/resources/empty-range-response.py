# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import struct
import time

SAMPLE_RATE = 8000
DATA_SIZE = SAMPLE_RATE * 2


def silent_wav():
    header = b"RIFF" + struct.pack("<I", 36 + DATA_SIZE) + b"WAVE"
    header += b"fmt " + struct.pack("<IHHIIHH", 16, 1, 1, SAMPLE_RATE, SAMPLE_RATE * 2, 2, 16)
    header += b"data" + struct.pack("<I", DATA_SIZE)
    return header + bytes(DATA_SIZE)


def main(request, response):
    token = request.GET.first(b"token")
    stash = request.server.stash

    if b"release" in request.GET:
        stash.put(token, True, path="release")
        return [(b"Cache-Control", b"no-store")], b""

    resource = silent_wav()
    empty_from = int(request.GET.first(b"empty_from"))
    range_header = request.headers.get(b"Range", b"")
    first_byte = int(range_header[len(b"bytes=") :].split(b"-")[0])
    headers = [(b"Content-Type", b"audio/wav"), (b"Accept-Ranges", b"bytes"), (b"Cache-Control", b"no-store")]

    if first_byte < empty_from:
        last_byte = empty_from - 1
        body = resource[first_byte:empty_from]
    else:
        # Answer the request for the rest of the resource once the page has seen the metadata.
        if first_byte > 0:
            deadline = time.monotonic() + 10
            while not stash.take(token, path="release") and time.monotonic() < deadline:
                time.sleep(0.01)
        last_byte = len(resource) - 1
        body = b""

    headers.append((b"Content-Range", f"bytes {first_byte}-{last_byte}/{len(resource)}".encode("ascii")))
    headers.append((b"Content-Length", str(len(body)).encode("ascii")))
    return 206, headers, body
