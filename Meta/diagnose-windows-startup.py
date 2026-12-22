#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Temporary: finds out what the instrumented browser waits for when a benchmark does not start on Windows.

Launches the browser through web-benchmarks' run.py, as record-pgo-profile.py does, and records the ladybird processes,
their CPU time, exit codes, modules, and the stacks of all their threads while no test has started.
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import pathlib
import queue
import shutil
import subprocess
import sys
import threading
import time
import traceback

from ctypes import wintypes

STARTUP_LIMIT_SECONDS = 60
STACKS_AT_SECONDS = (3, 8, 30)
CI_LIMIT_SECONDS = 10

# Runs run.py with a longer startup limit, and marks the launch of the browser.
RUNNER = """
import subprocess, sys
sys.path.insert(0, sys.argv.pop(1))
import run
run.STARTUP_TIMEOUT_SECONDS = float(sys.argv.pop(1))
popen = subprocess.Popen
def marked_popen(*args, **kwargs):
    print("@@launch", flush=True)
    return popen(*args, **kwargs)
run.subprocess.Popen = marked_popen
def log_request(self, code="-", size="-"):
    print(f"@@request {self.command} {self.path} {code}", flush=True)
run.BenchmarkHTTPRequestHandler.log_request = log_request
run.main()
"""

# Creates a Direct3D 12 device on every adapter, in a process of its own as that may hang.
ADAPTERS = """
import ctypes, time, uuid
from ctypes import wintypes as w
class Description(ctypes.Structure):
    _fields_ = [("name", w.WCHAR * 128), ("vendor", w.UINT), ("device", w.UINT), ("subsystem", w.UINT), ("revision", w.UINT),
                ("video_memory", ctypes.c_size_t), ("system_memory", ctypes.c_size_t), ("shared_memory", ctypes.c_size_t),
                ("luid", ctypes.c_int64), ("flags", w.UINT)]
def iid(text): return (ctypes.c_byte * 16).from_buffer_copy(uuid.UUID(text).bytes_le)
def method(this, index, *types):
    table = ctypes.cast(this, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
    return ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, *types)(table[index])
factory = ctypes.c_void_p()
result = ctypes.WinDLL("dxgi").CreateDXGIFactory1(iid("770aae78-f26f-4dba-a829-253c83d1b387"), ctypes.byref(factory))
print(f"CreateDXGIFactory1: {result & 0xffffffff:#x}", flush=True)
create = ctypes.WinDLL("d3d12").D3D12CreateDevice
create.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p]
for index in range(16):
    adapter = ctypes.c_void_p()
    if method(factory, 12, w.UINT, ctypes.c_void_p)(factory, index, ctypes.byref(adapter)) != 0: break
    d = Description()
    method(adapter, 10, ctypes.c_void_p)(adapter, ctypes.byref(d))
    print(f"adapter {index}: {d.name!r} {d.vendor:04x}:{d.device:04x} software={bool(d.flags & 2)}", flush=True)
    device = ctypes.c_void_p()
    start = time.monotonic()
    result = create(adapter, 0xb000, iid("189819f1-1db6-4b57-be54-1821339b85f7"), ctypes.byref(device))
    print(f"  D3D12CreateDevice: {result & 0xffffffff:#x} after {time.monotonic() - start:.2f} s", flush=True)
"""

SYSTEM_INFORMATION = """
Get-CimInstance Win32_OperatingSystem | Format-List Caption, Version, LastBootUpTime
Get-CimInstance Win32_Processor | Format-List Name, NumberOfLogicalProcessors
Get-CimInstance Win32_VideoController | Format-List Name, DriverVersion, Status
"d3d10warp.dll: " + (Get-Item $env:SystemRoot\\System32\\d3d10warp.dll).VersionInfo.ProductVersion
Get-CimInstance Win32_LogicalDisk | Format-Table DeviceID, Size, FreeSpace
"Elevated: " + ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole('Administrators')
Get-MpComputerStatus -ErrorAction SilentlyContinue | Format-List AntivirusEnabled, RealTimeProtectionEnabled
"localhost: " + ([Net.Dns]::GetHostAddresses('localhost') -join ', ')
"Session: " + (Get-Process -Id $PID).SessionId + ", interactive: " + [Environment]::UserInteractive
"""

MACHINE_LOAD = """
$before = @{}; Get-Process | ForEach-Object { $before[$_.Id] = $_.CPU }
Start-Sleep -Seconds 1
Get-Process | ForEach-Object { [pscustomobject]@{ Name = $_.ProcessName; Id = $_.Id; Cores = [math]::Round($_.CPU - $before[$_.Id], 2) } } |
    Sort-Object Cores -Descending | Select-Object -First 8 | Format-Table -AutoSize
$os = Get-CimInstance Win32_OperatingSystem
"Free memory: {0:N0} of {1:N0} MB" -f ($os.FreePhysicalMemory / 1024), ($os.TotalVisibleMemorySize / 1024)
Get-CimInstance Win32_PerfFormattedData_PerfDisk_PhysicalDisk -Filter "Name='_Total'" | Format-List PercentDiskTime, CurrentDiskQueueLength
"""

CRASH_EVENTS = """
Get-WinEvent -FilterHashtable @{ LogName = 'Application'; StartTime = (Get-Date).AddMinutes(-15) } -ErrorAction SilentlyContinue |
    Where-Object { $_.ProviderName -match 'Application Error|Windows Error Reporting|Application Hang' } |
    Select-Object -First 20 | Format-List TimeCreated, ProviderName, Message
"""


class ProcessEntry(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD),
        ("usage", wintypes.DWORD),
        ("pid", wintypes.DWORD),
        ("heap", ctypes.c_size_t),
        ("module", wintypes.DWORD),
        ("threads", wintypes.DWORD),
        ("parent", wintypes.DWORD),
        ("priority", wintypes.LONG),
        ("flags", wintypes.DWORD),
        ("name", wintypes.WCHAR * 260),
    ]


class ThreadEntry(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD),
        ("usage", wintypes.DWORD),
        ("tid", wintypes.DWORD),
        ("pid", wintypes.DWORD),
        ("base_priority", wintypes.LONG),
        ("delta_priority", wintypes.LONG),
        ("flags", wintypes.DWORD),
    ]


class Address(ctypes.Structure):
    _fields_ = [("offset", ctypes.c_uint64), ("segment", wintypes.WORD), ("mode", wintypes.DWORD)]


class StackFrame(ctypes.Structure):
    _fields_ = [
        ("pc", Address),
        ("return_address", Address),
        ("frame", Address),
        ("stack", Address),
        ("backing_store", Address),
        ("function_table", ctypes.c_void_p),
        ("parameters", ctypes.c_uint64 * 4),
        ("far", wintypes.BOOL),
        ("virtual", wintypes.BOOL),
        ("reserved", ctypes.c_uint64 * 3),
        ("kd_help", ctypes.c_uint64 * 32),
    ]


class Symbol(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.ULONG),
        ("type_index", wintypes.ULONG),
        ("reserved", ctypes.c_uint64 * 2),
        ("index", wintypes.ULONG),
        ("symbol_size", wintypes.ULONG),
        ("module_base", ctypes.c_uint64),
        ("flags", wintypes.ULONG),
        ("value", ctypes.c_uint64),
        ("address", ctypes.c_uint64),
        ("register", wintypes.ULONG),
        ("scope", wintypes.ULONG),
        ("tag", wintypes.ULONG),
        ("name_length", wintypes.ULONG),
        ("max_name_length", wintypes.ULONG),
        ("name", ctypes.c_char * 1000),
    ]


kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
psapi = ctypes.WinDLL("psapi")
dbghelp = ctypes.WinDLL("dbghelp", use_last_error=True)

HANDLE, DWORD, POINTER = wintypes.HANDLE, wintypes.DWORD, ctypes.c_void_p
for function in ("OpenProcess", "OpenThread", "CreateToolhelp32Snapshot"):
    getattr(kernel32, function).restype = HANDLE
for function in ("SuspendThread", "ResumeThread", "CloseHandle"):
    getattr(kernel32, function).argtypes = [HANDLE]
for function in ("Process32FirstW", "Process32NextW", "Thread32First", "Thread32Next", "GetThreadContext"):
    getattr(kernel32, function).argtypes = [HANDLE, POINTER]
for function in ("GetProcessTimes", "GetThreadTimes"):
    getattr(kernel32, function).argtypes = [HANDLE, POINTER, POINTER, POINTER, POINTER]
kernel32.GetExitCodeProcess.argtypes = [HANDLE, POINTER]
kernel32.TerminateProcess.argtypes = [HANDLE, wintypes.UINT]
kernel32.CreateFileW.argtypes = [wintypes.LPCWSTR, DWORD, DWORD, POINTER, DWORD, DWORD, HANDLE]
kernel32.CreateFileW.restype = HANDLE
dbghelp.MiniDumpWriteDump.argtypes = [HANDLE, DWORD, HANDLE, DWORD, POINTER, POINTER, POINTER]
psapi.EnumProcessModulesEx.argtypes = [HANDLE, POINTER, DWORD, POINTER, DWORD]
psapi.GetModuleBaseNameW.argtypes = [HANDLE, POINTER, wintypes.LPWSTR, DWORD]
dbghelp.SymInitializeW.argtypes = [HANDLE, wintypes.LPCWSTR, wintypes.BOOL]
kernel32.GetModuleHandleW.argtypes = [wintypes.LPCWSTR]
kernel32.GetModuleHandleW.restype = ctypes.c_uint64
dbghelp.SymLoadModuleExW.argtypes = [HANDLE, HANDLE, wintypes.LPCWSTR, wintypes.LPCWSTR, ctypes.c_uint64, DWORD, POINTER, DWORD]
dbghelp.SymLoadModuleExW.restype = ctypes.c_uint64
dbghelp.SymCleanup.argtypes = [HANDLE]
dbghelp.SymFromAddr.argtypes = [HANDLE, ctypes.c_uint64, POINTER, POINTER]
dbghelp.SymGetModuleBase64.argtypes = [HANDLE, ctypes.c_uint64]
dbghelp.SymGetModuleBase64.restype = ctypes.c_uint64
dbghelp.StackWalk64.argtypes = [DWORD, HANDLE, HANDLE, *[POINTER] * 6]

# Duplicating handles is for the handle data of a dump.
PROCESS_ACCESS = 0x0001 | 0x0400 | 0x0010 | 0x0040
STILL_ACTIVE = 259


def entries(kind: int, entry: ctypes.Structure, first: str, following: str):
    snapshot = kernel32.CreateToolhelp32Snapshot(kind, 0)
    entry.size = ctypes.sizeof(entry)
    more = getattr(kernel32, first)(snapshot, ctypes.byref(entry))
    while more:
        yield entry
        more = getattr(kernel32, following)(snapshot, ctypes.byref(entry))
    kernel32.CloseHandle(snapshot)


def cpu_and_creation_time(function, handle: int) -> tuple[float, float]:
    times = [wintypes.FILETIME() for _ in range(4)]
    function(handle, *map(ctypes.byref, times))
    created, _, kernel, user = ((time.dwHighDateTime << 32 | time.dwLowDateTime) / 1e7 for time in times)
    return kernel + user, created - 11644473600


class BrowserProcess:
    """Keeps a handle open, so that the PID is not reused and the exit code can be read afterwards."""

    def __init__(self, pid: int, name: str, handle: int) -> None:
        self.pid, self.name, self.handle = pid, name, handle
        self.created = cpu_and_creation_time(kernel32.GetProcessTimes, handle)[1]

    @property
    def cpu(self) -> float:
        return cpu_and_creation_time(kernel32.GetProcessTimes, self.handle)[0]

    @property
    def exit_code(self) -> int | None:
        code = DWORD()
        kernel32.GetExitCodeProcess(self.handle, ctypes.byref(code))
        return None if code.value == STILL_ACTIVE else code.value

    def modules(self) -> list[str]:
        handles, needed = (wintypes.HMODULE * 1024)(), DWORD()
        if not psapi.EnumProcessModulesEx(self.handle, handles, ctypes.sizeof(handles), ctypes.byref(needed), 3):
            return []
        return [self.module_name(handle) for handle in handles[: needed.value // ctypes.sizeof(wintypes.HMODULE)]]

    def module_name(self, module: int) -> str:
        name = ctypes.create_unicode_buffer(260)
        psapi.GetModuleBaseNameW(self.handle, module, name, 260)
        return name.value

    def stacks(self, symbol_path: str) -> list[str]:
        dbghelp.SymSetOptions(0x2 | 0x4 | 0x200)
        lines = []
        if not dbghelp.SymInitializeW(self.handle, symbol_path, True):
            # The process is stuck so early that its list of modules cannot be read. These have the same address in
            # every process.
            lines.append(f"  no module list ({ctypes.get_last_error() & 0xFFFFFFFF:#x}), so only system DLLs have names")
            if not dbghelp.SymInitializeW(self.handle, symbol_path, False):
                return [*lines, f"  SymInitialize failed: {ctypes.get_last_error() & 0xFFFFFFFF:#x}"]
            for name in ("ntdll", "kernelbase", "kernel32"):
                module = kernel32.GetModuleHandleW(name)
                path = f"{os.environ['SystemRoot']}\\System32\\{name}.dll"
                dbghelp.SymLoadModuleExW(self.handle, None, path, name, module, 0, None, 0)
        threads = [e.tid for e in entries(4, ThreadEntry(), "Thread32First", "Thread32Next") if e.pid == self.pid]
        for tid in threads:
            if thread := kernel32.OpenThread(0x2 | 0x8 | 0x40, False, tid):
                cpu = cpu_and_creation_time(kernel32.GetThreadTimes, thread)[0]
                lines.append(f"  thread {tid}, {cpu:.2f} s of CPU time")
                lines += [f"    {self.describe(address)}" for address in self.walk(thread)]
                kernel32.CloseHandle(thread)
        dbghelp.SymCleanup(self.handle)
        return lines

    def write_dump(self, path: pathlib.Path) -> str:
        file = kernel32.CreateFileW(str(path), 0x40000000, 0, None, 2, 0x80, None)
        # With handle data, unloaded modules and thread information, but without the heap.
        written = dbghelp.MiniDumpWriteDump(self.handle, self.pid, file, 0x4 | 0x20 | 0x1000, None, None, None)
        error = ctypes.get_last_error()
        kernel32.CloseHandle(file)
        return f"wrote {path.name}" if written else f"writing {path.name} failed: {error & 0xffffffff:#x}"

    def walk(self, thread: int) -> list[int]:
        # A CONTEXT of x86-64 has 1232 bytes, and is aligned to 16.
        buffer = ctypes.create_string_buffer(1232 + 16)
        context = (ctypes.addressof(buffer) + 15) & ~15
        ctypes.c_uint32.from_address(context + 0x30).value = 0x10000B
        addresses = []
        kernel32.SuspendThread(thread)
        try:
            if not kernel32.GetThreadContext(thread, context):
                return []
            frame = StackFrame()
            for address, register in ((frame.pc, 0xF8), (frame.stack, 0x98), (frame.frame, 0xA0)):
                address.offset = ctypes.c_uint64.from_address(context + register).value
                address.mode = 3
            function_table = ctypes.cast(dbghelp.SymFunctionTableAccess64, POINTER)
            module_base = ctypes.cast(dbghelp.SymGetModuleBase64, POINTER)
            while len(addresses) < 80 and dbghelp.StackWalk64(
                0x8664, self.handle, thread, ctypes.byref(frame), context, None, function_table, module_base, None
            ):
                if not frame.pc.offset:
                    break
                addresses.append(frame.pc.offset)
        finally:
            kernel32.ResumeThread(thread)
        return addresses

    def describe(self, address: int) -> str:
        symbol, offset = Symbol(), ctypes.c_uint64()
        symbol.size, symbol.max_name_length = 88, 999
        module = self.module_name(dbghelp.SymGetModuleBase64(self.handle, address))
        if dbghelp.SymFromAddr(self.handle, address, ctypes.byref(offset), ctypes.byref(symbol)):
            return f"{module}!{symbol.name.decode(errors='replace')}+{offset.value:#x}"
        return f"{module}!{address:#x}"


def running_browser_processes() -> list[tuple[int, str]]:
    processes = entries(2, ProcessEntry(), "Process32FirstW", "Process32NextW")
    return [(entry.pid, entry.name) for entry in processes if entry.name.lower().startswith("ladybird")]


class Report:
    def __init__(self, path: pathlib.Path) -> None:
        self.file = path.open("w", encoding="utf-8")

    def __call__(self, text: str) -> None:
        print(text, flush=True)
        self.file.write(text + "\n")
        self.file.flush()


def run_powershell(script: str) -> str:
    command = ["powershell", "-NoProfile", "-NonInteractive", "-Command", script]
    try:
        output = subprocess.run(command, capture_output=True, text=True, errors="replace", timeout=60).stdout
    except subprocess.TimeoutExpired:
        return "timed out"
    return "\n".join(line for line in output.splitlines() if line.strip())


def describe_adapters() -> str:
    command = [sys.executable, "-c", ADAPTERS]
    try:
        result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60)
        return result.stdout.decode(errors="replace") + f"exit code {result.returncode}"
    except subprocess.TimeoutExpired as error:
        return (error.stdout or b"").decode(errors="replace") + "TIMED OUT after 60 s"


def launch(report: Report, name: str, args: argparse.Namespace, number: int, browser_arguments: list[str]) -> dict[str, object]:
    report(f"\n======== {name}")
    if leftovers := running_browser_processes():
        raise RuntimeError(f"The browser is already running: {leftovers}")

    raw_profiles = args.output / "raw"
    raw_profiles.mkdir(exist_ok=True)
    environment = dict(os.environ, LLVM_PROFILE_FILE=str(raw_profiles / "%p-%m.profraw"), PYTHONIOENCODING="utf-8")
    command = [sys.executable, "-u", "-c", RUNNER, str(args.web_benchmarks), str(STARTUP_LIMIT_SECONDS)]
    command += ["--executable", str(args.executable), "--benchmarks", "Speedometer3", "--iterations", "1", "--verbose"]
    command += ["--timeout", "1200", "--output", str(raw_profiles / "results.json")]
    command += [f"--browser-argument={argument}" for argument in browser_arguments]
    # run.py finds its benchmarks beside itself, whatever the working directory is.
    runner = subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=environment)

    output: queue.Queue[tuple[float, str | None]] = queue.Queue()

    def read_output() -> None:
        for line in runner.stdout:
            output.put((time.time(), line.decode("utf-8", "replace").rstrip()))
        output.put((time.time(), None))

    threading.Thread(target=read_output, daemon=True).start()

    launched = first_test = None
    processes: dict[int, BrowserProcess] = {}
    stacks_at = list(STACKS_AT_SECONDS)
    ended = False
    while not ended and first_test is None:
        try:
            when, line = output.get(timeout=0.02)
            if line is None:
                ended = True
            elif line == "@@launch":
                launched = when
            else:
                report(f"[{when - launched if launched else 0:6.2f} s] {line}")
                if line.startswith("Started"):
                    first_test = when - launched
        except queue.Empty:
            pass
        for pid, process_name in running_browser_processes():
            if pid not in processes and (handle := kernel32.OpenProcess(PROCESS_ACCESS, False, pid)):
                processes[pid] = BrowserProcess(pid, process_name, handle)
        if launched and first_test is None and stacks_at and time.time() - launched > stacks_at[0]:
            seconds = stacks_at.pop(0)
            report(f"---- No test after {seconds} s")
            for process in list(processes.values()):
                state = "running" if process.exit_code is None else f"exited with {process.exit_code:#x}"
                report(f"{process.name} {process.pid}: {state}, {process.cpu:.2f} s of CPU time")
                if process.exit_code is None:
                    for line in process.stacks(str(args.executable.parent)):
                        report(line)
                    if seconds == 8:
                        report(f"  modules: {' '.join(process.modules())}")
                        report(f"  {process.write_dump(args.output / f'launch{number}-{process.name}-{process.pid}.dmp')}")
            if seconds == 8:
                report(run_powershell(MACHINE_LOAD))

    report("---- Processes")
    for process in sorted(processes.values(), key=lambda process: process.created):
        state = "running" if process.exit_code is None else f"exited with {process.exit_code:#x}"
        started = process.created - launched if launched else 0
        report(f"{process.name} {process.pid}: started at {started:.2f} s, {state}, {process.cpu:.2f} s of CPU time")
        if "gpu" in process.name:
            report(f"  modules: {' '.join(process.modules())}")

    runner.kill()
    runner.wait()
    for process in processes.values():
        kernel32.TerminateProcess(process.handle, 1)
        kernel32.CloseHandle(process.handle)
    time.sleep(1)
    shutil.rmtree(raw_profiles, ignore_errors=True)
    report(f"---- First test: {'never' if first_test is None else f'{first_test:.2f} s'}")
    return {"launch": name, "first_test_seconds": first_test}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--executable", required=True, type=pathlib.Path)
    parser.add_argument("--web-benchmarks", required=True, type=pathlib.Path)
    parser.add_argument("--output", required=True, type=pathlib.Path, help="A new directory for the report")
    parser.add_argument("--launches", type=int, default=2, help="Launches with each way of painting")
    args = parser.parse_args()

    sys.stdout.reconfigure(encoding="utf-8")
    args.executable, args.web_benchmarks = args.executable.resolve(), args.web_benchmarks.resolve()
    args.output = args.output.resolve()
    args.output.mkdir(parents=True)

    report = Report(args.output / "report.txt")
    system = run_powershell(SYSTEM_INFORMATION)
    report(system)
    results = []
    # The browser goes before the adapters are tried, so that its first launch is as cold as when recording a profile.
    launches = [("GPU painting", ["--disable-sandbox"])] * args.launches
    launches += [("CPU painting", ["--disable-sandbox", "--force-cpu-painting"])] * args.launches
    launches += [("GPU painting, with the sandbox", [])]
    for number, (name, browser_arguments) in enumerate(launches, 1):
        try:
            results.append(launch(report, f"{number}: {name}", args, number, browser_arguments))
        except Exception:
            report(traceback.format_exc())
    report("\n======== Direct3D 12 adapters")
    adapters = describe_adapters()
    report(adapters)
    report("\n======== Crashes and hangs in the event log")
    report(run_powershell(CRASH_EVENTS) or "none")
    (args.output / "results.json").write_text(json.dumps(results, indent=2))

    if summary_path := os.environ.get("GITHUB_STEP_SUMMARY"):
        rows = ["| Launch | First test |", "|---|---|"]
        for result in results:
            seconds = result["first_test_seconds"]
            text = f"never, within {STARTUP_LIMIT_SECONDS} s" if seconds is None else f"{seconds:.2f} s"
            if seconds is not None and seconds > CI_LIMIT_SECONDS:
                text += f" (over the {CI_LIMIT_SECONDS} s limit)"
            rows.append(f"| {result['launch']} | {text} |")
        with open(summary_path, "a", encoding="utf-8") as summary:
            summary.write("\n".join(rows) + f"\n\n```\n{adapters}\n\n{system}\n```\n")


if __name__ == "__main__":
    main()
