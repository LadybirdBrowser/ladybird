#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause
#

import json
import socket
import time


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Connection:
    def __init__(self, port, timeout):
        deadline = time.monotonic() + timeout
        while True:
            try:
                self.socket = socket.create_connection(("127.0.0.1", port), timeout=timeout)
                break
            except OSError:
                if time.monotonic() > deadline:
                    raise
                time.sleep(0.1)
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
