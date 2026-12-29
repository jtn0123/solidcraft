#!/usr/bin/env python3
"""Tests scripts/fx-build-cache.py on small made-up target folders."""
import fcntl
import importlib.util
import json
import os
import tempfile
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("cache", os.path.join(HERE, "fx-build-cache.py"))
cache = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cache)
OLD, START, NEW = 1000.0, 2000.0, 3000.0


class Clean(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = os.path.join(tmp.name, "debug")

    def write(self, path, text, when):
        path = os.path.join(self.dir, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as f:
            f.write(text)
        os.utime(path, (when, when))

    def unit(self, pkg, n, when, deps=(), target="lib"):
        folder = f".fingerprint/{pkg}-{n:016x}"
        links = [[0, "x", False, d] for d in deps]
        self.write(f"{folder}/{target}.json", json.dumps({"deps": links}), when)
        self.write(f"{folder}/{target}", n.to_bytes(8, "little").hex(), when)
        self.write(f"deps/{pkg}-{n:016x}", "x", when)

    def old(self):
        return {os.path.relpath(p, self.dir) for p in cache.old_paths(self.dir, START)}

    def test_replaced_setup_goes_with_its_own_dependencies(self):
        self.unit("dep", 1, OLD)
        self.unit("app", 2, OLD, [1])
        self.unit("dep", 3, NEW)
        self.unit("app", 4, NEW, [3])
        want = {f"{d}/{u}" for d in ("deps", ".fingerprint")
                for u in (f"dep-{1:016x}", f"app-{2:016x}")}
        self.assertEqual(self.old(), want)

    def test_old_dependency_of_a_new_build_stays(self):
        self.unit("base", 1, OLD)
        self.unit("dep", 2, OLD, [1])
        self.unit("app", 3, NEW, [2])
        self.unit("base", 4, NEW)
        self.unit("dep", 5, NEW, [4])
        self.assertEqual(self.old(), set())

    def test_unchanged_tool_keeps_its_own_dependency_variants(self):
        # The app rebuilt with different features. The next xtask still needs
        # both the zip build it used before and that build's dependencies.
        self.unit("codec", 1, OLD)
        self.unit("zip", 2, OLD, [1])
        self.unit("xtask", 3, OLD, [2], target="bin-xtask")
        self.unit("codec", 4, NEW)
        self.unit("zip", 5, NEW, [4])
        self.unit("app", 6, NEW, [5])
        self.assertEqual(self.old(), set())

        # Once the tool also moves on, the old dependency chain can go.
        self.unit("xtask", 7, NEW, [5], target="bin-xtask")
        self.assertEqual(self.old(), {f"{d}/{pkg}-{n:016x}"
                                      for d in ("deps", ".fingerprint")
                                      for pkg, n in (("codec", 1), ("zip", 2), ("xtask", 3))})

    def test_old_build_without_a_replacement_stays(self):
        self.unit("tool", 1, OLD)
        self.unit("app", 2, OLD, target="lib")
        self.unit("app", 3, NEW, target="test-lib")
        self.assertEqual(self.old(), set())

    def test_nothing_goes_before_the_new_setup_is_built(self):
        # Two versions of one crate, and a check copy beside a build copy, all in daily use.
        for n in (1, 2):
            self.unit("syn", n, OLD + n)
            self.unit("dep", 10 + n, OLD + n, [n])
        self.unit("app", 20, OLD + 5, [11])
        self.unit("app", 21, OLD + 6, [12])
        self.assertEqual(self.old(), set())

    def test_only_replaced_incremental_data_goes(self):
        for name, when in (("app-aa", OLD), ("app-bb", NEW), ("tool-cc", OLD)):
            os.makedirs(os.path.join(self.dir, "incremental", name))
            os.utime(os.path.join(self.dir, "incremental", name), (when, when))
        self.assertEqual(self.old(), {"incremental/app-aa"})

    def test_unreadable_or_incomplete_records_are_refused(self):
        self.unit("app", 1, OLD, [99])
        self.unit("app", 2, NEW)
        with self.assertRaises(ValueError):
            self.old()
        self.write(f".fingerprint/app-{1:016x}/lib.json", "{", OLD)
        with self.assertRaises(ValueError):
            self.old()

    def test_a_folder_in_use_or_without_a_lock_is_left_alone(self):
        os.makedirs(self.dir)
        with self.assertRaises(cache.Locked):
            cache.lock(self.dir)
        self.write(".cargo-lock", "", OLD)
        with open(os.path.join(self.dir, ".cargo-lock"), "r+") as f:
            fcntl.flock(f, fcntl.LOCK_EX)
            with self.assertRaises(cache.Locked):
                cache.lock(self.dir)
        for f in cache.lock(self.dir):
            f.close()

    def test_nothing_outside_the_profile_is_removed(self):
        self.write("deps/app", "x", OLD)
        with self.assertRaises(ValueError):
            cache.remove(os.path.join(self.dir, "deps", "app"), self.dir + "/other")

    def test_setup_start(self):
        now, root = time.time(), os.path.dirname(self.dir)
        lock = os.path.join(root, "Cargo.lock")
        open(lock, "w").close()
        for age, want in ((0.1, 1), (5, 5), (40, 14)):
            os.utime(lock, (now - age * cache.DAY,) * 2)
            self.assertAlmostEqual(cache.setup_start(now, root), now - want * cache.DAY, delta=1)


if __name__ == "__main__":
    unittest.main()
