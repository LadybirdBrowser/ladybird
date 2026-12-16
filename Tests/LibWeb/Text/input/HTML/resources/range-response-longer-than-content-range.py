# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import json
import struct
import time

SAMPLE_RATE = 8000
DATA_SIZE = SAMPLE_RATE * 2
DECLARED_FIRST_RANGE_LENGTH = 4096
HOLD_TIMEOUT_SECONDS = 10
FIRST_RESPONSE_OPEN_PATH = b"/first-response-open"
NEXT_REQUEST_ARRIVED_PATH = b"/next-request-arrived"


def silent_wav():
    header = b"RIFF" + struct.pack("<I", 36 + DATA_SIZE) + b"WAVE"
    header += b"fmt " + struct.pack("<IHHIIHH", 16, 1, 1, SAMPLE_RATE, SAMPLE_RATE * 2, 2, 16)
    header += b"data" + struct.pack("<I", DATA_SIZE)
    return header + bytes(DATA_SIZE)


def main(request, response):
    token = request.GET.first(b"token")
    stash = request.server.stash

    if b"report" in request.GET:
        requested_ranges = stash.take(token) or []
        return [(b"Content-Type", b"application/json"), (b"Cache-Control", b"no-store")], json.dumps(requested_ranges)

    range_header = request.headers.get(b"Range", b"")
    requested_range = range_header.decode("ascii")
    # Whichever of the held first response and the next request takes this flag first decides the outcome.
    if stash.take(token, FIRST_RESPONSE_OPEN_PATH) is not None:
        requested_range += " while the first response was open"
        stash.put(token, True, NEXT_REQUEST_ARRIVED_PATH)
    requested_ranges = stash.take(token) or []
    requested_ranges.append(requested_range)
    stash.put(token, requested_ranges)

    resource = silent_wav()
    first_byte = int(range_header[len(b"bytes=") :].split(b"-")[0])
    headers = [(b"Content-Type", b"audio/wav"), (b"Accept-Ranges", b"bytes"), (b"Cache-Control", b"no-store")]

    # With "hold", the first response sends exactly its declared range, with no Content-Length, and then keeps the
    # connection open until the next request arrives.
    if b"hold" in request.GET and first_byte == 0:
        last_byte = DECLARED_FIRST_RANGE_LENGTH - 1
        response.status = 206
        for name, value in headers:
            response.headers.set(name, value)
        response.headers.set(b"Content-Range", f"bytes 0-{last_byte}/{len(resource)}".encode("ascii"))
        stash.put(token, True, FIRST_RESPONSE_OPEN_PATH)
        response.write_status_headers()
        response.writer.write(resource[:DECLARED_FIRST_RANGE_LENGTH])
        deadline = time.monotonic() + HOLD_TIMEOUT_SECONDS
        while time.monotonic() < deadline:
            if stash.take(token, NEXT_REQUEST_ARRIVED_PATH) is not None:
                return
            time.sleep(0.05)
        stash.take(token, FIRST_RESPONSE_OPEN_PATH)
        return

    if first_byte >= len(resource):
        headers.append((b"Content-Range", f"bytes */{len(resource)}".encode("ascii")))
        return 416, headers, b""

    # The first response declares a shorter range than it sends. The bytes past that range are not the resource's.
    if first_byte == 0:
        last_byte = DECLARED_FIRST_RANGE_LENGTH - 1
        body = resource[:DECLARED_FIRST_RANGE_LENGTH] + b"\xff" * (len(resource) - DECLARED_FIRST_RANGE_LENGTH)
    else:
        last_byte = len(resource) - 1
        body = resource[first_byte:]

    headers.append((b"Content-Range", f"bytes {first_byte}-{last_byte}/{len(resource)}".encode("ascii")))
    headers.append((b"Content-Length", str(len(body)).encode("ascii")))
    return 206, headers, body
