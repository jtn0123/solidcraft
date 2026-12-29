#!/usr/bin/env python3
"""Show what fills Cargo's target/ folder and clear build setups that are no longer used.

Usage: scripts/fx-build-cache.py [--clean] [--target DIR]
  (no option)   print the breakdown; change nothing
  --clean       also delete the old setups
  --target DIR  target folder (default: CARGO_TARGET_DIR, else target/)

There is no size limit. Cargo never deletes the output of an earlier dependency set, toolchain
or combination of build settings, so each update leaves a full copy behind. An output counts as
old only if all of these hold:
  - it was built before the current setup began: the last change to Cargo.lock or
    rust-toolchain.toml, or 14 days ago if that is later, and always at least a day ago;
  - no build we keep depends on it, directly or through other crates;
  - the current setup has built the same crate and target again.
So nothing goes until the new setup has been built. Everything else stays. A wrong guess costs a rebuild of that crate, never source or results.
A folder that Cargo is using, that has no lock file, or whose records cannot be read is left alone.
"""
import argparse
import collections
import fcntl
import json
import os
import re
import shutil
import struct
import sys
import time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DAY = 86400
HASH = re.compile(r"-([0-9a-f]{16})(?=\.|$)")
F_LOG2PHYS_EXT = 65  # <sys/fcntl.h>
LOCKS = (".cargo-lock", ".cargo-build-lock", ".cargo-artifact-lock")
KINDS = {
    "deps": "compiled crates and test programs",
    "examples": "upstream example programs",
    "incremental": "incremental data (faster rebuilds)",
    "build": "build scripts",
}


def identity(path, st):
    """What makes a file's disk space its own. Cargo's second copy of a program is a macOS clone:
    another file on the same disk blocks, so big files there are known by their first block."""
    if sys.platform == "darwin" and st.st_size >= 1 << 20 and not os.path.islink(path):
        try:
            with open(path, "rb") as f:
                answer = fcntl.fcntl(f, F_LOG2PHYS_EXT, struct.pack("=Iqq", 0, 4096, 0))
            return st.st_dev, "block", struct.unpack("=Iqq", answer)[2]
        except OSError:
            pass
    return st.st_dev, "inode", st.st_ino


def size(path, seen):
    """Disk space of a file or folder, 0 if it is gone, leaving out what `seen` already holds."""
    total, stack = 0, [path]
    while stack:
        p = stack.pop()
        try:
            st = os.lstat(p)
            if os.path.isdir(p) and not os.path.islink(p):
                stack += [e.path for e in os.scandir(p)]
        except OSError:
            continue
        key = identity(p, st)
        if key not in seen:
            seen.add(key)
            total += st.st_blocks * 512
    return total


def children(path):
    try:
        return sorted(e.path for e in os.scandir(path))
    except OSError:
        return []


def profile_dirs(target):
    """Every folder under `target` that Cargo builds a profile in."""
    found = []
    for base, dirs, _ in os.walk(target):
        if ".fingerprint" in dirs:
            found.append(base)
            dirs[:] = []
        elif base[len(target):].count(os.sep) >= 3:
            dirs[:] = []
    return sorted(found)


def setup_start(now, root=ROOT):
    changed = [os.stat(os.path.join(root, f)).st_mtime
               for f in ("Cargo.lock", "rust-toolchain.toml")
               if os.path.exists(os.path.join(root, f))]
    return min(max(changed + [now - 14 * DAY]), now - DAY)


def read_units(profile):
    """Cargo's record of each build: hash -> package, targets, dependencies, time."""
    units, owner = {}, {}
    for folder in children(os.path.join(profile, ".fingerprint")):
        name = os.path.basename(folder)
        m = HASH.search(name)
        if not m:
            continue
        unit = {"pkg": name[:m.start()], "deps": set(), "targets": set(), "time": 0.0}
        for path in children(folder):
            if not path.endswith(".json"):
                continue
            with open(path) as f:
                unit["deps"] |= {d[3] for d in json.load(f)["deps"]}
            unit["targets"].add(os.path.basename(path)[:-5])
            unit["time"] = max(unit["time"], os.stat(path).st_mtime)
            if os.path.exists(path[:-5]):
                with open(path[:-5]) as f:
                    text = f.read().strip()
                if text:  # empty while a build is unfinished
                    owner[int.from_bytes(bytes.fromhex(text), "little")] = m[1]
        if unit["targets"]:
            units[m[1]] = unit
    return units, owner


def old_units(units, owner, start):
    """Replaced builds outside the dependency tree of every retained build."""
    newest = collections.defaultdict(float)
    for u in units.values():
        for t in u["targets"]:
            newest[u["pkg"], t] = max(newest[u["pkg"], t], u["time"])
    old = {h for h, u in units.items()
           if u["time"] < start and all(newest[u["pkg"], t] >= start for t in u["targets"])}
    # An unchanged tool can still use an older build of a dependency even
    # after another target builds that dependency with different features.
    stack = list(units.keys() - old)
    while stack:
        for dep in units[stack.pop()]["deps"]:
            h = owner.get(dep)
            if h in old:
                old.remove(h)
                stack.append(h)
    return old


def old_paths(profile, start):
    """What can be deleted from one profile folder. Raises ValueError if its records are unclear."""
    try:
        units, owner = read_units(profile)
    except (KeyError, IndexError, TypeError, ValueError, OSError) as e:
        raise ValueError(f"cannot read Cargo's build records ({e})")
    links = [d for u in units.values() for d in u["deps"]]
    if links and sum(d in owner for d in links) < 0.9 * len(links):
        raise ValueError("Cargo's build records are incomplete")
    old = old_units(units, owner, start)
    paths = []
    for sub in ("deps", "examples", "build", ".fingerprint"):
        for p in children(os.path.join(profile, sub)):
            m = HASH.search(os.path.basename(p))
            if m and m[1] in old:
                paths.append(p)
    crates = collections.defaultdict(list)
    for p in children(os.path.join(profile, "incremental")):
        crates[os.path.basename(p).rsplit("-", 1)[0]].append((os.stat(p).st_mtime, p))
    for dirs in crates.values():
        newest = max(dirs)[0]
        paths += [p for t, p in dirs if t < start <= newest]
    return paths


class Locked(Exception):
    pass


def lock(profile):
    """Hold Cargo's own locks, so no build runs during a clean and no clean during a build."""
    held = []
    if not os.path.exists(os.path.join(profile, LOCKS[0])):
        raise Locked("it has no lock file")
    for name in LOCKS:
        path = os.path.join(profile, name)
        if not os.path.exists(path):
            continue
        f = open(path, "r+")
        held.append(f)
        try:
            fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError:
            for h in held:
                h.close()
            raise Locked("a build is using it")
    return held


def remove(path, profile):
    if os.path.dirname(os.path.dirname(path)) != profile:
        raise ValueError(f"{path} is outside {profile}")
    if os.path.isdir(path) and not os.path.islink(path):
        shutil.rmtree(path)
    else:
        os.unlink(path)


def gb(n):
    return f"{n / 1e9:7.1f} GB"


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--clean", action="store_true", help="delete the old setups")
    ap.add_argument("--target", default=os.environ.get("CARGO_TARGET_DIR") or "target")
    args = ap.parse_args()
    target = os.path.normpath(os.path.join(ROOT, args.target))
    if not os.path.isdir(target):
        print(f"No build cache at {target}")
        return 0
    start = setup_start(time.time())
    print(f"Build cache: {target}")
    print(f"Current setup began {time.strftime('%Y-%m-%d %H:%M', time.localtime(start))}\n")
    print(f"{'Total':>10} {'Old':>10}   What")
    total = old_total = 0
    for profile in profile_dirs(target):
        name, notes = os.path.relpath(profile, target), []
        held, by_kind, seen = [], collections.Counter(), set()
        try:
            if args.clean:
                held = lock(profile)
            for p in old_paths(profile, start):
                n = size(p, seen)
                if args.clean:
                    remove(p, profile)
                by_kind[os.path.basename(os.path.dirname(p))] += n
        except (Locked, ValueError, OSError) as e:
            notes = [f"left alone: {e}"]
        for f in held:
            f.close()
        rest, seen = 0, set()
        for p in children(profile):
            kind, n = os.path.basename(p), size(p, seen)
            if args.clean:
                n += by_kind[kind]
            total += n
            if kind in KINDS and n >= 5e8:
                print(f"{gb(n)} {gb(by_kind[kind])}   {name}: {KINDS[kind]}")
            else:
                rest += n
        if rest >= 5e8:
            print(f"{gb(rest)} {'':>10}   {name}: other")
        for note in notes:
            print(f"{'':>21}   {name}: {note}")
        old_total += sum(by_kind.values())
    print(f"\n{gb(total)} {gb(old_total)}   in all")
    if args.clean:
        print(f"Deleted {old_total / 1e9:.1f} GB of old setups.")
    elif old_total:
        print("Run scripts/fx-build-cache.py --clean to delete the old setups.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
