# The tags in the stand-ins that build scripts print while cargo is recorded (see recorder.rs), which driver.rs replaces
# with what they print when they run.
import re

TAG = re.compile(r"c2n_[0-9a-f]{16}")


def tags_in(argv, env):
    found = set(TAG.findall(" ".join(argv)))
    for k, v in env.items():
        found.update(TAG.findall(k.lower()))
        if k.startswith("DEP_") and k.endswith("_C2N"):
            found.add(v)
    return found
