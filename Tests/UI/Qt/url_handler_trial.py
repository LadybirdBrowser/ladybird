#!/usr/bin/env python3

# Copyright (c) 2027-present, the Ladybird developers.
# SPDX-License-Identifier: BSD-2-Clause

import csv
import itertools
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import uuid
import xml.etree.ElementTree as ET

from collections import Counter
from collections import defaultdict
from contextlib import suppress
from datetime import datetime
from pathlib import Path
from pathlib import PureWindowsPath

HELPER = "ExternalURLHandlerHelperCounting.exe"
POLICY = r"Software\Microsoft\Windows\CurrentVersion\Policies\System\Audit"
VALUE = "ProcessCreationIncludeCmdLine_Enabled"
STATE = Path("Build/url-trial-policy.json")
ACTIVE = Path("Build/url-trial-scheme.txt")
ORDERS = ("PQ", "QP", "PP", "QQ")
MODES = ("base", "handle", "pump", "pause")


def output(*args):
    return subprocess.run(args, capture_output=True, check=True, timeout=30).stdout


def audits_success(report):
    # The columns are the machine, the target, the subcategory, its GUID, and then the setting in words.
    for row in csv.reader(report.splitlines()):
        if len(row) >= 5 and row[3].startswith("{"):
            return "success" in row[4].casefold()
    raise ValueError("No audit setting")


def enable_audit():
    if sys.platform != "win32":
        raise OSError("Windows required")
    import winreg

    disabled = []
    for name in ("Process Creation", "Process Termination"):
        data = output("auditpol", "/get", "/subcategory:" + name, "/r")
        if not audits_success(data.decode("oem")):
            disabled.append(name)
    existed = False
    previous = None
    with suppress(FileNotFoundError), winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, POLICY) as key:
        existed = True
        previous = winreg.QueryValueEx(key, VALUE)
    STATE.write_text(json.dumps([disabled, existed, previous]))
    with winreg.CreateKeyEx(winreg.HKEY_LOCAL_MACHINE, POLICY, access=winreg.KEY_WRITE) as key:
        winreg.SetValueEx(key, VALUE, 0, winreg.REG_DWORD, 1)
    for name in disabled:
        output("auditpol", "/set", "/subcategory:" + name, "/success:enable")


def restore():
    if sys.platform != "win32":
        raise OSError("Windows required")
    import winreg

    if not STATE.exists():
        return
    disabled, existed, previous = json.loads(STATE.read_text())
    with winreg.CreateKeyEx(winreg.HKEY_LOCAL_MACHINE, POLICY, access=winreg.KEY_WRITE | winreg.KEY_QUERY_VALUE) as key:
        if previous is None:
            with suppress(FileNotFoundError):
                winreg.DeleteValue(key, VALUE)
        else:
            winreg.SetValueEx(key, VALUE, 0, previous[1], previous[0])
        empty = winreg.QueryInfoKey(key)[:2] == (0, 0)
    if not existed and empty:
        winreg.DeleteKey(winreg.HKEY_LOCAL_MACHINE, POLICY)
    for name in disabled:
        output("auditpol", "/set", "/subcategory:" + name, "/success:disable")
    if ACTIVE.exists():
        cleanup_scheme("ladybird-test-" + str(uuid.UUID(ACTIVE.read_text())))
    STATE.unlink()


def cleanup_scheme(scheme):
    if sys.platform != "win32":
        raise OSError("Windows required")
    import winreg

    # The driver normally unregisters the scheme. It can't do that if we stop it at the deadline.
    for suffix in (r"\shell\open\command", r"\shell\open", r"\shell", ""):
        with suppress(FileNotFoundError):
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, "Software\\Classes\\" + scheme + suffix)
    ACTIVE.unlink(missing_ok=True)


def parse_events(xml):
    for event in ET.fromstring(xml):
        system = event.find("{*}System")
        if system is None:
            continue
        kind = int(system.findtext("{*}EventID", "0"))
        provider = system.findall("{*}Provider")[0].attrib["Name"]
        fields = {node.get("Name"): node.text or "" for node in event.findall("{*}EventData/{*}Data")}
        if kind in (4688, 4689) and provider == "Microsoft-Windows-Security-Auditing":
            prefix = "New" if kind == 4688 else ""
            image = fields[prefix + "ProcessName"]
            pid = fields[prefix + "ProcessId"]
        elif kind == 1000 and provider == "Application Error":
            image = fields.get("AppName", "")
            pid = fields.get("ProcessId")
        elif kind == 1001 and provider == "Windows Error Reporting":
            image = fields.get("P1", "")
            pid = None
        else:
            continue
        if PureWindowsPath(image).name.casefold() != HELPER.casefold():
            continue
        stamp = system.findall("{*}TimeCreated")[0].attrib["SystemTime"]
        item: dict = {"event": kind, "ms": int(datetime.fromisoformat(stamp.replace("Z", "+00:00")).timestamp() * 1000)}
        if pid:
            item["pid"] = int(pid, 0)
        if kind == 4688:
            command = fields.get("CommandLine", "")
            match = re.search(r'(ladybird-test-[0-9a-f-]+):([^"\s]*)', command)
            if match:
                item["scheme"] = match[1]
                item["url"] = match[0]
        if kind == 4689:
            item["exit"] = f"0x{int(fields['Status'], 0):08x}"
        if kind in (1000, 1001):
            code = fields.get("ExceptionCode" if kind == 1000 else "P7", "")
            if re.fullmatch(r"(?:0x)?[a-fA-F0-9]{8}", code):
                item["exception"] = f"0x{int(code, 16):08x}"
            module = fields.get("ModuleName" if kind == 1000 else "P4", "").lower()
            if module in (
                "clang_rt.asan_dynamic-x86_64.dll",
                "qt6core.dll",
                "ntdll.dll",
                "kernelbase.dll",
                "ucrtbase.dll",
            ):
                item["module"] = module
        yield (provider, system.findtext("{*}EventRecordID")), item


def report_error(error):
    # Never print command lines, event data or local paths.
    frame = error.__traceback__
    while frame.tb_next:
        frame = frame.tb_next
    print(f"Trial error: {type(error).__name__}, line {frame.tb_lineno}, code {getattr(error, 'returncode', None)}")


def try_to_collect(events, since):
    # The launches still count without the events.
    try:
        collect(events, since)
    except Exception as error:  # noqa: BLE001
        report_error(error)


def collect(events, since):
    age = int((time.monotonic() - since + 5) * 1000)
    for channel, ids in (("Security", (4688, 4689)), ("Application", (1000, 1001))):
        query = f"*[System[(EventID={ids[0]} or EventID={ids[1]}) and TimeCreated[timediff(@SystemTime) <= {age}]]]"
        data = output("wevtutil", "qe", channel, "/q:" + query, "/f:xml", "/e:Events", "/uni:true")
        if data:
            events.update(parse_events(data.decode("utf-16").lstrip("\ufeff")))


def match(rows, events):
    # Both launches can have the same URL. Use the helper's PID when available, then the launch interval.
    pairs = defaultdict(list)
    for row in rows:
        pairs[row["scheme"]].append(row)
    by_pid = {}
    for event in sorted(events, key=lambda e: e["ms"]):
        pid = event.get("pid")
        ms = event["ms"]
        kind = event["event"]
        if kind in (1000, 1001) and not pid:
            for row in rows:
                if not row["ok"] and row["start_ms"] <= ms <= row["end_ms"] + 10000:
                    row["events"].append(dict(event, candidate=True))
            continue
        if kind == 4688:
            candidates = pairs[event["scheme"]] if "scheme" in event else rows
            same_url = [r for r in candidates if r["url"] == event.get("url")]
            known = [r for r in candidates if pid in r["pids"] and r["start_ms"] <= ms <= r["end_ms"] + 100]
            possible = [r for r in candidates if r["start_ms"] <= ms <= r["end_ms"]]
            found = known or (same_url if len(same_url) == 1 else possible)
            if not found:
                continue
            row = found[-1]
            by_pid[pid] = row
            row["pids"].add(pid)
            url = row["url"] if row["url"] == event.get("url") else "<unmatched>"
            event = {"event": kind, "ms": ms, "pid": pid, "command": HELPER + " " + url}
        else:
            row = by_pid.get(pid)
            if not row or ms > row["end_ms"] + 10000:
                row = next(
                    (r for r in reversed(rows) if pid in r["pids"] and r["start_ms"] <= ms <= r["end_ms"] + 10000), None
                )
            if not row:
                row = next((r for r in rows if not r["ok"] and r["start_ms"] <= ms <= r["end_ms"]), None)
                if row:
                    row["events"].append(dict(event, candidate=True))
                continue
        row["events"].append(event)


def report(rows, events):
    totals = {(mode + "-" + order, load): Counter() for mode in MODES for order in ORDERS for load in ("idle", "busy")}
    for row in rows:
        row["events"] = []
        row["pids"] = set(row["init"] + row["main"] + row["error"] + [row.get("pid"), row.get("handle_pid")]) - {
            None,
            0,
        }
    match(rows, events)
    coverage = Counter()
    for row in rows:
        counts = totals[row["arm"], row["load"]]
        counts["runs"] += row["launch"] == 1
        if row["ok"]:
            coverage["good"] += 1
            for stage in ("init", "main"):
                coverage[stage] += row["pid"] in row[stage]
            for event in row["events"]:
                if event.get("pid") == row["pid"]:
                    coverage[event["event"]] += 1
                    if event["event"] == 4688 and row["url"] in event["command"]:
                        coverage["command"] += 1
            continue
        counts[row["launch"]] += 1
        counts["created"] += bool(row["pids"] or row["starts"])
        exits = [e["ms"] for e in row["events"] if e["event"] == 4689 and not e.get("candidate")]
        if "exit_ms" in row:
            exits.append(row["exit_ms"])
        counts["early"] += bool(
            exits and min(exits) <= row["end_ms"] and not (row["main"] or row["starts"] or row.get("pid"))
        )
        print(f"::group::Run {row['run']} {row['arm']} {row['load']} failed launch {row['launch']}")
        print(json.dumps({k: v for k, v in row.items() if k not in ("events", "pids")}))
        for event in row["events"]:
            print(json.dumps(event))
        if not row["events"]:
            print("No matching events")
        print("::endgroup::")
    print(
        f"Successful launches: {coverage['good']}, 4688: {coverage[4688]}, matching command: {coverage['command']}, "
        f"init: {coverage['init']}, main: {coverage['main']}, 4689: {coverage[4689]}"
    )
    print("Arm        Load   Runs  Fail1  Fail2  Created  DiedEarly")
    for (arm, load), c in totals.items():
        print(f"{arm:10} {load:4} {c['runs']:6} {c[1]:6} {c[2]:6} {c['created']:8} {c['early']:10}")
    if not all(coverage[key] for key in (4688, 4689, "command", "init", "main")):
        print("Incomplete helper or audit coverage")
        raise RuntimeError


def arms():
    for i in itertools.count():
        for offset, mode in enumerate(("base", "handle", "base", "pump", "pause")):
            yield mode, ORDERS[(i + offset) % len(ORDERS)]


def run_pair(number, mode, order, load, remaining):
    token = str(uuid.uuid4())
    scheme = "ladybird-test-" + token
    with tempfile.TemporaryDirectory(prefix="handler arguments ") as directory, tempfile.TemporaryFile() as log:
        env = os.environ.copy()
        presets = json.loads(Path("CMakePresets.json").read_text())["testPresets"]
        for key, options in next(p for p in presets if p["name"] == "Sanitizer")["environment"].items():
            prefix = Path(directory).as_posix() + "/" + key.split("_")[0]
            env[key] = options.replace("$penv{" + key + "}", f'log_path="{prefix}"')
        ACTIVE.write_text(token)
        try:
            result = subprocess.run(
                ["Build/bin/URLHandlerTrial.exe", mode, order, scheme, directory],
                check=False,
                stdout=log,
                stderr=subprocess.DEVNULL,
                env=env,
                timeout=min(remaining, 45),
            )
        except subprocess.TimeoutExpired:
            if remaining > 45:
                raise
            print("Excluded pair interrupted by the time limit")
            return []
        finally:
            cleanup_scheme(scheme)
        if result.returncode:
            print(f"Driver exit {result.returncode:#x}")
            raise RuntimeError("Driver failed")
        log.seek(0)
        rows = [json.loads(line) for line in log]
        if len(rows) != 2:
            raise RuntimeError("Expected two launches")
        for launch, row in enumerate(rows, 1):
            row.update(run=number, arm=mode + "-" + order, load=load, launch=launch, scheme=scheme)
            row["sanitizer_pids"] = [
                int(p.suffix[1:]) for p in Path(directory).glob("*SAN.*") if p.suffix[1:].isdigit()
            ]
            print(json.dumps(row))
        return rows


def main():
    rows, events = [], {}
    last = time.monotonic()
    try:
        try:
            enable_audit()
        except Exception as error:  # noqa: BLE001 - The launches still count without the events.
            report_error(error)
        start = last = time.monotonic()
        for half, load in enumerate(("idle", "busy"), 1):
            deadline = start + half * 750
            workers = []
            try:
                if load == "busy":
                    for _ in range(8):
                        workers.append(subprocess.Popen([sys.executable, "-c", "while True: pass"]))
                for mode, order in arms():
                    if time.monotonic() - last >= 60:
                        now = time.monotonic()
                        try_to_collect(events, last)
                        last = now
                    remaining = deadline - time.monotonic()
                    if remaining < 1:
                        break
                    rows.extend(run_pair(len(rows) // 2 + 1, mode, order, load, remaining))
            finally:
                for worker in workers:
                    worker.terminate()
                for worker in workers:
                    worker.wait()
    finally:
        restore()
        if rows:
            time.sleep(3)
            try_to_collect(events, last)
            report(rows, events.values())


if __name__ == "__main__":
    try:
        restore() if "--restore" in sys.argv else main()
    except Exception as error:  # noqa: BLE001
        report_error(error)
        sys.exit(1)
