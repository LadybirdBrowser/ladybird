#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#

import json
import os
import select
import socket
import sys
import time


def wait_for_port(process, log=None):
    deadline = time.monotonic() + 30
    offset = 0
    pending = b""
    while True:
        if log is not None:
            chunk = os.pread(log.fileno(), 65536, offset)
        elif select.select([process.stderr], [], [], 0.05)[0]:
            chunk = os.read(process.stderr.fileno(), 65536)
            sys.stderr.buffer.write(chunk)
        else:
            chunk = b""
        if chunk:
            offset += len(chunk)
            *lines, pending = (pending + chunk).split(b"\n")
            for line in lines:
                if line.startswith(b"Unable to launch devtools server:"):
                    raise RuntimeError(line.decode(errors="replace"))
                if line.startswith(b"DevTools server listening on port "):
                    return int(line.rsplit(b" ", 1)[1])
        elif process.poll() is not None:
            raise RuntimeError(f"Browser exited with status {process.returncode} before reporting the DevTools port")
        else:
            time.sleep(0.05)
        if time.monotonic() >= deadline:
            raise TimeoutError("Timed out waiting for the browser to report the DevTools port")


class Connection:
    def __init__(self, port, timeout):
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=timeout)
        self.buffer = b""

    def receive(self):
        while True:
            separator = self.buffer.find(b":")
            if separator != -1:
                length = int(self.buffer[:separator])
                if len(self.buffer) >= separator + 1 + length:
                    packet = self.buffer[separator + 1 : separator + 1 + length]
                    self.buffer = self.buffer[separator + 1 + length :]
                    return json.loads(packet)
            chunk = self.socket.recv(65536)
            if not chunk:
                raise EOFError("the DevTools server closed the connection")
            self.buffer += chunk

    def send(self, packet):
        data = json.dumps(packet).encode()
        self.socket.sendall(str(len(data)).encode() + b":" + data)

    def wait_for(self, predicate):
        while True:
            packet = self.receive()
            if predicate(packet):
                return packet
