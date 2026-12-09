"""Read an owned normal-mode app's UI-thread CPU through libproc.

The UI thread is identified by /usr/bin/sample before the measurement, rather
than by guessing from thread address/order. No debugger is attached in a sample.
"""
import ctypes as C
import ctypes.util
import json
import os
import re
import subprocess
import time


class ThreadInfo(C.Structure):
    _fields_ = [("user", C.c_uint64), ("system", C.c_uint64)] + [
        (name, C.c_int32) for name in
        ["usage", "policy", "state", "flags", "sleep", "curpri", "priority", "maxpri"]
    ] + [("name", C.c_char * 64)]


class TaskInfo(C.Structure):
    _fields_ = [(name, C.c_uint64) for name in
                ["virtual", "resident", "user", "system", "threads_user", "threads_system"]] + [
        (name, C.c_int32) for name in ["policy", "faults", "pageins", "cow_faults", "sent", "received",
                                     "mach_calls", "unix_calls", "switches", "threads", "running", "priority"]
    ]


def observe(pid, root, profile, started, duration_ms, intervals, sample_after=False):
    lib = C.CDLL(ctypes.util.find_library("proc"), use_errno=True)
    lib.proc_pidinfo.argtypes = [C.c_int, C.c_int, C.c_uint64, C.c_void_p, C.c_int]
    lib.proc_pidinfo.restype = C.c_int

    def thread_info(target, thread):
        info = ThreadInfo()
        n = lib.proc_pidinfo(target, 15, thread, C.byref(info), C.sizeof(info))
        if n != C.sizeof(info):
            raise RuntimeError(("PROC_PIDTHREADID64INFO", target, thread, n, C.get_errno()))
        return info

    def cpu(target, thread):
        info = thread_info(target, thread)
        return info.user + info.system

    def task_info(target):
        info = TaskInfo()
        n = lib.proc_pidinfo(target, 4, 0, C.byref(info), C.sizeof(info))
        if n != C.sizeof(info):
            raise RuntimeError(("PROC_PIDTASKINFO", target, n, C.get_errno()))
        return info

    def threads():
        addresses = (C.c_uint64 * 2048)()
        n = lib.proc_pidinfo(pid, 6, 0, addresses, C.sizeof(addresses))
        assert 0 < n < C.sizeof(addresses) and n % 8 == 0
        result = {}
        for address in list(addresses)[:n // 8]:
            info = ThreadInfo()
            # Flavor 5 takes the opaque thread address returned by flavor 6;
            # flavor 15 above takes sample's unique 64-bit thread ID.
            if lib.proc_pidinfo(pid, 5, address, C.byref(info), C.sizeof(info)) == C.sizeof(info):
                result[address] = (info.user + info.system, info.name.decode(errors="replace"))
        return result

    # Check units and identity against the Python caller's POSIX thread clock.
    libc = C.CDLL(ctypes.util.find_library("c"))
    class Timebase(C.Structure):
        _fields_ = [("numerator", C.c_uint32), ("denominator", C.c_uint32)]
    timebase = Timebase()
    libc.mach_timebase_info.argtypes = [C.POINTER(Timebase)]
    assert libc.mach_timebase_info(C.byref(timebase)) == 0

    def task_cpu_ns(info):
        # proc_taskinfo totals are Mach absolute ticks; proc_threadinfo is ns.
        return (info.user + info.system) * timebase.numerator // timebase.denominator

    libc.pthread_threadid_np.argtypes = [C.c_void_p, C.POINTER(C.c_uint64)]
    own_thread = C.c_uint64()
    assert libc.pthread_threadid_np(None, C.byref(own_thread)) == 0
    a, b = cpu(os.getpid(), own_thread.value), time.thread_time_ns()
    own_task = task_info(os.getpid())
    process_a, process_b = task_cpu_ns(own_task), time.process_time_ns()
    until = time.monotonic() + .03
    while time.monotonic() < until:
        pass
    delta_external = cpu(os.getpid(), own_thread.value) - a
    delta_posix = time.thread_time_ns() - b
    assert abs(delta_external - delta_posix) < 1_000_000
    own_task = task_info(os.getpid())
    process_error = abs(task_cpu_ns(own_task) - process_a - (time.process_time_ns() - process_b))
    assert process_error < 1_000_000

    def identity():
        command = subprocess.check_output(["ps", "-p", str(pid), "-o", "command="], text=True)
        assert str(profile) in command, "owned process identity changed"

    identity()
    # Inspect only the owned child, and retain variable names, never values.
    process_environment = subprocess.check_output(["ps", "eww", "-p", str(pid), "-o", "command="], text=True)
    profiler_variables = re.findall(r"(?:^|\s)((?:CHRO_[A-Z0-9_]*|GPUI_PROFILE_RENDER_PHASES))=", process_environment)
    del process_environment
    assert not profiler_variables, profiler_variables
    sample = root / "thread-identification.sample.txt"
    subprocess.run(["/usr/bin/sample", str(pid), "1", "1", "-file", str(sample)],
                   check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    matches = re.findall(r"Thread_(\d+)[^\n]*(?:: main\b|com\.apple\.main-thread)", sample.read_text())
    assert len(set(matches)) == 1, "UI thread could not be identified unambiguously"
    thread = int(matches[0])
    cpu(pid, thread)  # Fail before measurement if access is unavailable.

    # The same native setup as the harness, followed by a fixed startup period.
    time.sleep(max(0, started + 5 - time.monotonic()))
    (root / "ready.marker").write_text("normal-mode native setup\n")
    time.sleep(max(0, started + 10 - time.monotonic()))
    activation = json.loads((root / "activation.json").read_text())
    assert activation["native_activation_accepted"] and activation["setup_click"]["delivered"]

    C.CDLL(ctypes.util.find_library("AppKit"))
    objc = C.CDLL(ctypes.util.find_library("objc"))
    objc.objc_getClass.argtypes = [C.c_char_p]
    objc.objc_getClass.restype = C.c_void_p
    objc.sel_registerName.argtypes = [C.c_char_p]
    objc.sel_registerName.restype = C.c_void_p
    send = C.CFUNCTYPE(C.c_void_p, C.c_void_p, C.c_void_p)(("objc_msgSend", objc))
    send_pid = C.CFUNCTYPE(C.c_int, C.c_void_p, C.c_void_p)(("objc_msgSend", objc))
    workspace = send(objc.objc_getClass(b"NSWorkspace"), objc.sel_registerName(b"sharedWorkspace"))

    def foreground():
        app = send(workspace, objc.sel_registerName(b"frontmostApplication"))
        return send_pid(app, objc.sel_registerName(b"processIdentifier")) == pid

    ax = C.CDLL(ctypes.util.find_library("ApplicationServices"))
    cf = C.CDLL(ctypes.util.find_library("CoreFoundation"))
    ax.AXUIElementCreateApplication.argtypes = [C.c_int]
    ax.AXUIElementCreateApplication.restype = C.c_void_p
    ax.AXUIElementCopyAttributeValue.argtypes = [C.c_void_p, C.c_void_p, C.POINTER(C.c_void_p)]
    cf.CFStringCreateWithCString.argtypes = [C.c_void_p, C.c_char_p, C.c_uint32]
    cf.CFStringCreateWithCString.restype = C.c_void_p
    cf.CFStringGetCString.argtypes = [C.c_void_p, C.c_void_p, C.c_long, C.c_uint32]
    cf.CFStringGetCString.restype = C.c_bool
    cf.CFRelease.argtypes = [C.c_void_p]
    cf.CFRetain.argtypes = [C.c_void_p]
    cf.CFRetain.restype = C.c_void_p
    cf.CFArrayGetCount.argtypes = [C.c_void_p]
    cf.CFArrayGetCount.restype = C.c_long
    cf.CFArrayGetValueAtIndex.argtypes = [C.c_void_p, C.c_long]
    cf.CFArrayGetValueAtIndex.restype = C.c_void_p
    ax.AXUIElementSetAttributeValue.argtypes = [C.c_void_p, C.c_void_p, C.c_void_p]

    def attribute(element, name):
        key = cf.CFStringCreateWithCString(None, name.encode(), 0x08000100)
        value = C.c_void_p()
        error = ax.AXUIElementCopyAttributeValue(element, key, C.byref(value))
        cf.CFRelease(key)
        if error:
            raise RuntimeError((name, error))
        return value.value

    def string(value):
        text = C.create_string_buffer(4096)
        assert cf.CFStringGetCString(value, text, len(text), 0x08000100)
        cf.CFRelease(value)
        return text.value.decode()

    app = ax.AXUIElementCreateApplication(pid)
    window = attribute(app, "AXFocusedWindow")
    title = string(attribute(window, "AXTitle"))
    assert foreground(), "fixture lost foreground before focus setup"
    # Focus the actual accessible composer after loading, rather than relying
    # on a startup click's guessed position. This is a normal AX Focus action.
    stack, composer, inspected = [cf.CFRetain(window)], None, 0
    while stack and inspected < 2500:
        element = stack.pop()
        inspected += 1
        try:
            if string(attribute(element, "AXRole")) == "AXTextArea":
                composer = element
                break
            children = attribute(element, "AXChildren")
            stack.extend(cf.CFRetain(cf.CFArrayGetValueAtIndex(children, index))
                         for index in range(cf.CFArrayGetCount(children)))
            cf.CFRelease(children)
        except RuntimeError:
            pass
        cf.CFRelease(element)
    for element in stack:
        cf.CFRelease(element)
    assert composer, "loaded composer accessibility element not found"
    focus_attribute = cf.CFStringCreateWithCString(None, b"AXFocused", 0x08000100)
    focus_result = ax.AXUIElementSetAttributeValue(composer, focus_attribute, C.c_void_p.in_dll(cf, "kCFBooleanTrue"))
    cf.CFRelease(focus_attribute)
    cf.CFRelease(composer)
    assert focus_result == 0, ("composer AX Focus", focus_result)
    time.sleep(3)  # Same finite-transition settlement, before every interval.
    cf.CFRelease(window)
    role, role_error = None, None
    try:
        focused = attribute(app, "AXFocusedUIElement")
        role = string(attribute(focused, "AXRole"))
        cf.CFRelease(focused)
    except RuntimeError as error:
        # GPUI's application AX root may not expose this native attribute.
        # Foreground/title checks still apply; do not claim composer-focus
        # qualification here (the internal harness verifies that separately).
        role_error = error.args
    cf.CFRelease(app)
    assert "Long transcript performance fixture" in title, title
    assert role in ["AXTextField", "AXTextArea"], ("composer focus", role, role_error)
    reports = []
    for index in range(intervals):
        identity()
        assert foreground(), "normal-mode fixture is not foreground"
        begin = thread_info(pid, thread)
        process_begin = task_info(pid)
        thread_begin = threads()
        wall = time.monotonic()
        checks = 0
        while time.monotonic() - wall < duration_ms / 1000:
            time.sleep(min(.1, max(0, wall + duration_ms / 1000 - time.monotonic())))
            assert foreground(), "normal-mode fixture lost foreground"
            checks += 1
        elapsed = time.monotonic() - wall
        end = thread_info(pid, thread)
        process_end = task_info(pid)
        thread_end = threads()
        user = (end.user - begin.user) / elapsed / 1e7
        system = (end.system - begin.system) / elapsed / 1e7
        report = {"interval_index": index, "pid": pid, "ui_thread_id": thread,
                  "main_thread_cpu_pct": user + system,
                  "main_thread_user_cpu_pct": user, "main_thread_system_cpu_pct": system,
                  "process_cpu_pct": (task_cpu_ns(process_end) - task_cpu_ns(process_begin)) / elapsed / 1e7,
                  "process_mach_calls_per_second": (process_end.mach_calls - process_begin.mach_calls) / elapsed,
                  "process_messages_sent_per_second": (process_end.sent - process_begin.sent) / elapsed,
                  "seconds": elapsed, "foreground_checks_passed": checks,
                  "window_title": title, "thread_identification": sample.name,
                  "focused_role": role,
                  "focused_role_error": role_error,
                  "focus_setup": "AX Focus on loaded composer; three-second settlement",
                  "profiler_environment": "no CHRO_* or GPUI_PROFILE_RENDER_PHASES variables",
                  "profiler_variables_found": profiler_variables,
                  "self_clock_calibration_error_ns": abs(delta_external - delta_posix),
                  "self_process_clock_calibration_error_ns": process_error,
                  "process_timebase": [timebase.numerator, timebase.denominator]}
        report["threads"] = sorted([
            {"address": address, "name": name, "cpu_pct": (value - thread_begin[address][0]) / elapsed / 1e7}
            for address, (value, name) in thread_end.items()
            if address in thread_begin and value >= thread_begin[address][0]
        ], key=lambda item: item["cpu_pct"], reverse=True)
        (root / f"normal.interval-{index}.json").write_text(json.dumps(report, indent=2) + "\n")
        reports.append(report)
    (root / "normal.json").write_text(json.dumps(reports, indent=2) + "\n")
    print(json.dumps([{k: v for k, v in report.items() if k != "threads"} for report in reports]), flush=True)
    if sample_after:
        identity()
        subprocess.run(["/usr/bin/sample", str(pid), "3", "1", "-file", str(root / "settled.sample.txt")],
                       check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
