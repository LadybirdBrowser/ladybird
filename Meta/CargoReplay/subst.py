# The stand-ins that build scripts print while cargo is recorded, which driver.rs replaces with what they print when
# they run.
import hashlib
import os
import re

TAG = re.compile(r"c2n_[0-9a-f]{16}")


def tag(out_dir, root):
    # Of where the build script's output goes below the build directory, the same while recording as after.
    return "c2n_" + hashlib.sha1(os.path.relpath(out_dir, root).encode()).hexdigest()[:16]


def stand_ins(t):
    """What a build script prints while cargo is recorded, tagged t."""
    lines = (
        f"rustc-link-search={t}",
        f"rustc-link-lib={t}",
        f"rustc-cfg={t}",
        f"rustc-check-cfg=cfg({t})",
        f"rustc-env={t.upper()}=1",
        f"rustc-link-arg={t}",
        f"c2n={t}",
    )
    return "".join(f"cargo:{line}\n" for line in lines)


def tags_in(argv, env):
    found = set(TAG.findall(" ".join(argv)))
    for k, v in env.items():
        found.update(TAG.findall(k.lower()))
        if k.startswith("DEP_") and k.endswith("_C2N"):
            found.add(v)
    return found
