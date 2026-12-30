# What a rustc command line says about the unit it builds.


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


def unit_key(record):
    """What tells the unit of a record from others: where a build script's output goes, or what rustc is to write."""
    if record["kind"] == "build-script":
        return record["env"]["OUT_DIR"]
    args = record["argv"][1:]
    return arg(args, "--out-dir"), arg(args, "--crate-name"), codegen_option(args, "extra-filename")
