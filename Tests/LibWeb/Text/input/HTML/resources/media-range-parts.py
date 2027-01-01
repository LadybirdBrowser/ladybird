# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import struct

SAMPLE_RATE = 8000
DATA_SIZE = SAMPLE_RATE * 2
PART_SIZE = 4096


def silent_wav():
    header = b"RIFF" + struct.pack("<I", 36 + DATA_SIZE) + b"WAVE"
    header += b"fmt " + struct.pack("<IHHIIHH", 16, 1, 1, SAMPLE_RATE, SAMPLE_RATE * 2, 2, 16)
    header += b"data" + struct.pack("<I", DATA_SIZE)
    return header + bytes(DATA_SIZE)


# Each response has one part of the resource, so that the element has to request the next part.
# - first=<url> and rest=<url> redirect the request for the first part and those for the other parts.
# - next=<url>,<url> with token=<token> redirects each request to the next URL of the list.
# - status=<200 or 416> replaces the status 206.
def main(request, response):
    headers = [(b"Cache-Control", b"no-store"), (b"Accept-Ranges", b"bytes")]
    if b"cors" in request.GET:
        headers.append((b"Access-Control-Allow-Origin", b"*"))

    if b"next" in request.GET:
        token = request.GET.first(b"token")
        stash = request.server.stash
        with stash.lock:
            count = stash.take(token) or 0
            stash.put(token, count + 1)
        locations = request.GET.first(b"next").split(b",")
        return 302, headers + [(b"Location", locations[count % len(locations)])], b""

    resource = silent_wav()
    first_byte = int(request.headers.get(b"Range", b"bytes=0-")[len(b"bytes=") :].split(b"-")[0])
    location = request.GET.first(b"rest" if first_byte else b"first", None)
    if location:
        return 302, headers + [(b"Location", location)], b""

    headers.append((b"Content-Type", b"audio/wav"))
    status = int(request.GET.first(b"status", b"206"))
    if status == 200:
        return status, headers, resource
    if status == 416:
        return status, headers + [(b"Content-Range", b"bytes */%d" % len(resource))], b""

    part = resource[first_byte : first_byte + PART_SIZE]
    content_range = b"bytes %d-%d/%d" % (first_byte, first_byte + len(part) - 1, len(resource))
    return status, headers + [(b"Content-Range", content_range)], part
