# What a rustc command line says about the unit it builds.
import os
import sys


def arg(args, flag):
    for i, a in enumerate(args):
        if a == flag:
            return args[i + 1]
        if a.startswith(flag + "="):
            return a[len(flag) + 1 :]
    return None


def required_arg(args, flag):
    value = arg(args, flag)
    if value is None:
        raise ValueError(f"no {flag} in {' '.join(args)}")
    return value


def codegen_option(args, name):
    for i, a in enumerate(args):
        value = args[i + 1] if a == "-C" and i + 1 < len(args) else a[2:] if a.startswith("-C") else None
        if value and value.startswith(name + "="):
            return value.split("=", 1)[1]
    return None


def crate_types(args):
    return [args[i + 1] for i, a in enumerate(args) if a == "--crate-type"]


def externs(args):
    return [args[i + 1].split("=", 1)[1] for i, a in enumerate(args) if a == "--extern" and "=" in args[i + 1]]


def shared_library_suffix(args):
    """What rustc names a dynamic library for the target of the command, or the host, which a proc macro is for."""
    target = arg(args, "--target")
    apple = "-apple-" in target if target else sys.platform == "darwin"
    return ".dylib" if apple else ".so"


def outputs(args):
    """The files rustc writes, by kind: dep-info, metadata, and link:<crate type>."""
    crate = arg(args, "--crate-name")
    extra = codegen_option(args, "extra-filename") or ""
    out_dir = required_arg(args, "--out-dir")
    dynamic = f"lib{crate}{extra}{shared_library_suffix(args)}"
    names = {
        "lib": f"lib{crate}{extra}.rlib",
        "rlib": f"lib{crate}{extra}.rlib",
        "staticlib": f"lib{crate}{extra}.a",
        "proc-macro": dynamic,
        "dylib": dynamic,
        "cdylib": dynamic,
        "bin": f"{crate}{extra}",
    }
    out = {}
    for emit in (arg(args, "--emit") or "link").split(","):
        kind, _, path = emit.partition("=")
        if kind == "dep-info":
            out[kind] = path or os.path.join(out_dir, f"{crate}{extra}.d")
        elif kind == "metadata":
            out[kind] = path or os.path.join(out_dir, f"lib{crate}{extra}.rmeta")
        elif kind == "link":
            for t in crate_types(args):
                out[f"link:{t}"] = os.path.join(out_dir, names[t])
            if "--test" in args:
                out["link:test"] = os.path.join(out_dir, f"{crate}{extra}")
    return out
