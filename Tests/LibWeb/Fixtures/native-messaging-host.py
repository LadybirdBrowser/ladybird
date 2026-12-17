#!/usr/bin/env python3

# A native messaging host for tests. It echoes each message that it reads, except for the commands below.

import json
import os
import struct
import sys
import time

MAX_MESSAGE_LENGTH = 1024 * 1024


def read_message():
    header = sys.stdin.buffer.read(4)
    if len(header) < 4:
        return None
    (length,) = struct.unpack("=I", header)
    return json.loads(sys.stdin.buffer.read(length))


def frame(message):
    body = json.dumps(message, ensure_ascii=False).encode()
    return struct.pack("=I", len(body)) + body


def write(data):
    sys.stdout.buffer.write(data)
    sys.stdout.buffer.flush()


def end_marker_path(marker):
    if not isinstance(marker, str) or not marker.isalnum():
        raise ValueError("The marker is not alphanumeric")
    return os.path.join(os.path.dirname(sys.argv[1]), f"ended-{marker}")


def is_running(pid):
    if not isinstance(pid, int):
        raise ValueError("The process ID is not a number")
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    return True


# Goes on without reading or writing, for longer than a test may take, or until the browser is gone.
def linger():
    browser = os.getppid()
    deadline = time.monotonic() + 600
    while os.getppid() == browser and time.monotonic() < deadline:
        time.sleep(0.1)


def main():
    end_marker = None
    while (message := read_message()) is not None:
        command = message.get("command") if isinstance(message, dict) else None
        if command == "arguments":
            directory, file = os.path.split(sys.argv[1])
            write(frame({"manifest": f"{os.path.basename(directory)}/{file}", "extension": sys.argv[2]}))
        elif command == "exit":
            return
        elif command == "invalid":
            write(struct.pack("=I", 1) + b"{")
        elif command == "too-long":
            write(struct.pack("=I", MAX_MESSAGE_LENGTH + 1))
        elif command == "burst":
            write(b"".join(frame({"burst": index}) for index in range(3)))
        elif command == "split":
            data = frame({"split": "x" * 100000})
            write(data[:3])
            write(data[3:70000])
            write(data[70000:])
        elif command == "mark-end":
            end_marker = end_marker_path(message.get("marker"))
            write(frame({"marked": True}))
        elif command == "has-ended":
            write(frame({"ended": os.path.exists(end_marker_path(message.get("marker")))}))
        elif command == "ignore-end":
            write(frame({"pid": os.getpid()}))
            linger()
            return
        elif command == "close-output":
            write(frame({"pid": os.getpid()}))
            os.close(sys.stdout.fileno())
            linger()
            return
        elif command == "close-input":
            os.close(sys.stdin.fileno())
            write(frame({"pid": os.getpid()}))
            linger()
            return
        elif command == "delegate":
            launcher = os.getpid()
            if os.fork() != 0:
                os._exit(0)
            while os.getppid() == launcher:
                time.sleep(0.01)
            write(frame({"delegated": True}))
        elif command == "is-running":
            write(frame({"running": is_running(message.get("pid"))}))
        else:
            write(frame({"echo": message}))
    if end_marker is not None:
        open(end_marker, "w").close()


if __name__ == "__main__":
    main()
