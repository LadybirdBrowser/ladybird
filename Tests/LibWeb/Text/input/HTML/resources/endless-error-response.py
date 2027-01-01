# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import time


# Sends a body without an end to a request with token=<token>. The response to a request with token=<token> and wait says
# whether the client closed the connection of the first one.
def main(request, response):
    token = request.GET.first(b"token")
    stash = request.server.stash

    if b"wait" in request.GET:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if stash.take(token):
                return "stopped"
            time.sleep(0.01)
        return "still loading"

    response.status = 403
    response.headers.set(b"Cache-Control", b"no-store")
    response.write_status_headers()
    while response.writer.write_content(b"x" * 65536):
        pass
    stash.put(token, True)
