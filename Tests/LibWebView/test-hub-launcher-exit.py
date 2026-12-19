#!/usr/bin/env python3
#
# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import argparse
import os
import signal
import subprocess
import tempfile

from pathlib import Path


def timed_out(signum, frame):
    raise TimeoutError("The Hub did not reach the resource map or did not exit with its launcher")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("hub_binary")
    hub_binary = parser.parse_args().hub_binary

    with tempfile.TemporaryDirectory(prefix="ladybird-hub-") as directory:
        environment = os.environ.copy()
        for name in ("HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR"):
            environment[name] = directory

        resource_map = Path(directory) / "resource-map"
        os.mkfifo(resource_map)

        # Closing cat's input lets us exit the launcher while the Hub is still starting up.
        with subprocess.Popen(["cat"], stdin=subprocess.PIPE) as launcher:
            # The first -- is the profile name. The second ends the options, so the PID after it is just a URL.
            hub = subprocess.Popen(
                [
                    hub_binary,
                    "--headless=text",
                    "--profile",
                    "--",
                    f"--ui-pid={launcher.pid}",
                    f"--resource-map={resource_map}",
                    "--",
                    f"--ui-pid={os.getpid()}",
                ],
                env=environment,
                start_new_session=True,
            )
            try:
                signal.signal(signal.SIGALRM, timed_out)
                signal.alarm(60)
                # Opening the writer waits for the Hub to read the resource map. Keep it open without
                # writing so only the exit watcher can shut down the Hub when the launcher exits.
                with resource_map.open("wb"):
                    launcher.communicate()
                    hub.wait()
            finally:
                signal.alarm(0)
                # Take down any helper processes that outlived the Hub.
                try:
                    os.killpg(hub.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                hub.wait()

        assert launcher.returncode == 0, f"The launcher exited with {launcher.returncode}"
        assert hub.returncode == 1, f"The Hub exited with {hub.returncode}"


if __name__ == "__main__":
    main()
