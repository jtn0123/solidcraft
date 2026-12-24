#!/usr/bin/env python3
"""Independent local verification harness for SolidCraft FEA review fixes.

Exercises the immutable evidence inputs in the `evidence/` folder next to this script
(plus isolated temporary same-name default-export scripts) against a caller-supplied
`solidcraft-cli` binary and `fea-worker` solver binary, using a fresh temporary
working directory and cache for every run.

Python stdlib only. Exit codes:
  0  All executed checks passed.
  1  One or more checks failed (unfixed problem or regression detected).
  2  Invocation / environment / missing-file setup error.
"""

from __future__ import annotations

import argparse
import dataclasses
import datetime as dt
import hashlib
import html.parser
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Any


REQUIRED_EVIDENCE_FILES = (
    "assembly.input.json",
    "probe0.05.input.json",
    "probe0.075.input.json",
    "missing.input.json",
    "modal.input.json",
    "vibration.input.json",
    "volume.input.json",
    "damaged.input.json",
)

SENTINEL_BYTES = b"SUBSTITUTED_CORRUPT_VOLUME_SENTINEL"


@dataclasses.dataclass
class CheckResult:
    name: str
    issue_ref: str
    passed: bool
    summary: str
    diagnostics: list[str] = dataclasses.field(default_factory=list)
    details: dict[str, Any] = dataclasses.field(default_factory=dict)
    elapsed_s: float = 0.0


@dataclasses.dataclass
class CliRunResult:
    returncode: int
    ok: bool
    steps: list[dict[str, Any]]
    error: dict[str, Any] | None
    stdout: str
    stderr: str
    elapsed_s: float
    raw_json: Any


class HtmlReportParser(html.parser.HTMLParser):
    """Minimal stdlib HTML parser extracting banners, h2-scoped tables and rows."""

    def __init__(self) -> None:
        super().__init__()
        self._in_h2 = False
        self._h2_buf: list[str] = []
        self.current_h2 = ""
        self._in_table = False
        self._table_id = ""
        self._table_h2 = ""
        self._table_rows: list[list[tuple[str, str]]] = []
        self._in_tr = False
        self._row_cells: list[tuple[str, str]] = []
        self._cell_tag: str | None = None
        self._cell_buf: list[str] = []
        self._in_li = False
        self._li_buf: list[str] = []
        self._banner: tuple[str, str] | None = None
        self._banner_buf: list[str] = []
        self.banners: list[tuple[str, str, str]] = []
        self.tables: list[dict[str, Any]] = []
        self.list_items: list[tuple[str, str]] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attr_map = dict(attrs)
        if tag == "div" and "banner" in (attr_map.get("class") or "").split():
            self._banner = (attr_map.get("id") or "", attr_map.get("class") or "")
            self._banner_buf = []
        elif tag == "h2":
            self._in_h2 = True
            self._h2_buf = []
        elif tag == "li":
            self._in_li = True
            self._li_buf = []
        elif tag == "table":
            self._in_table = True
            self._table_id = attr_map.get("id") or ""
            self._table_h2 = self.current_h2
            self._table_rows = []
        elif self._in_table and tag == "tr":
            self._in_tr = True
            self._row_cells = []
        elif self._in_tr and tag in ("th", "td"):
            self._cell_tag = tag
            self._cell_buf = []

    def handle_endtag(self, tag: str) -> None:
        if tag == "div" and self._banner is not None:
            self.banners.append((*self._banner, " ".join("".join(self._banner_buf).split())))
            self._banner = None
        elif tag == "h2" and self._in_h2:
            self._in_h2 = False
            self.current_h2 = " ".join("".join(self._h2_buf).split())
        elif tag == "li" and self._in_li:
            self._in_li = False
            text = " ".join("".join(self._li_buf).split())
            if text:
                self.list_items.append((self.current_h2, text))
        elif tag in ("th", "td") and self._cell_tag == tag:
            text = " ".join("".join(self._cell_buf).split())
            self._row_cells.append((tag, text))
            self._cell_tag = None
        elif tag == "tr" and self._in_tr:
            self._in_tr = False
            if self._row_cells:
                self._table_rows.append(self._row_cells)
        elif tag == "table" and self._in_table:
            self._in_table = False
            self.tables.append(
                {
                    "id": self._table_id,
                    "section": self._table_h2,
                    "rows": self._table_rows,
                }
            )

    def handle_data(self, data: str) -> None:
        if self._banner is not None:
            self._banner_buf.append(data)
        if self._in_h2:
            self._h2_buf.append(data)
        if self._in_li:
            self._li_buf.append(data)
        if self._cell_tag is not None:
            self._cell_buf.append(data)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(65536)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def snapshot_directory(root: Path) -> dict[str, tuple[int, str]]:
    snap: dict[str, tuple[int, str]] = {}
    for p in sorted(root.rglob("*")):
        if p.is_file():
            rel = p.relative_to(root).as_posix()
            snap[rel] = (p.stat().st_size, sha256_file(p))
    return snap


def rel_close(a: float, b: float, rel_tol: float) -> bool:
    if not (math.isfinite(a) and math.isfinite(b)):
        return False
    denom = max(abs(a), abs(b), 1e-18)
    return abs(a - b) / denom <= rel_tol


def parse_leading_float(text: str) -> float | None:
    m = re.match(r"^\s*([+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?)", text)
    if not m:
        return None
    try:
        return float(m.group(1))
    except ValueError:
        return None


def parse_int_cell(text: str) -> int | None:
    cleaned = re.sub(r"[\s,\u00a0]+", "", text)
    m = re.match(r"^(\d+)$", cleaned)
    if not m:
        return None
    return int(m.group(1))


def run_cli(
    cli_path: Path,
    solver_path: Path,
    script_path: Path | None,
    cwd: Path,
    cache_dir: Path,
    timeout_s: float,
    stdin_payload: str | None = None,
    json_out_name: str = "cli_result.json",
) -> CliRunResult:
    cache_dir.mkdir(parents=True, exist_ok=True)
    json_out = cwd / json_out_name
    if json_out.exists():
        json_out.unlink()

    target = "-" if script_path is None else str(script_path.resolve())
    cmd = [
        str(cli_path.resolve()),
        "run",
        target,
        "--results",
        "--param-check",
        "strict",
        "--json-out",
        str(json_out.resolve()),
    ]
    env = os.environ.copy()
    env["FX_FEA_WORKER_BIN"] = str(solver_path.resolve())
    env["FX_FEA_CACHE_DIR"] = str(cache_dir.resolve())
    env.setdefault("RUST_MIN_STACK", "8388608")

    t0 = time.monotonic()
    try:
        proc = subprocess.run(
            cmd,
            input=stdin_payload,
            cwd=str(cwd),
            env=env,
            capture_output=True,
            text=True,
            timeout=timeout_s,
            check=False,
        )
    except subprocess.TimeoutExpired as exc:
        elapsed = time.monotonic() - t0
        return CliRunResult(
            returncode=124,
            ok=False,
            steps=[],
            error={"command": "<timeout>", "error": f"CLI timed out after {timeout_s:.1f}s"},
            stdout=exc.stdout or "" if isinstance(exc.stdout, str) else "",
            stderr=exc.stderr or "" if isinstance(exc.stderr, str) else "",
            elapsed_s=elapsed,
            raw_json=None,
        )
    elapsed = time.monotonic() - t0

    raw_json: Any = None
    if json_out.exists():
        try:
            raw_json = json.loads(json_out.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            raw_json = None
    if raw_json is None and proc.stdout.strip():
        try:
            raw_json = json.loads(proc.stdout)
        except json.JSONDecodeError:
            raw_json = None

    steps: list[dict[str, Any]] = []
    error: dict[str, Any] | None = None
    if isinstance(raw_json, list):
        steps = raw_json
    elif isinstance(raw_json, dict):
        if isinstance(raw_json.get("results"), list):
            steps = raw_json["results"]
        if isinstance(raw_json.get("error"), dict):
            error = raw_json["error"]

    ok = proc.returncode == 0 and error is None and isinstance(raw_json, list)
    return CliRunResult(
        returncode=proc.returncode,
        ok=ok,
        steps=steps,
        error=error,
        stdout=proc.stdout,
        stderr=proc.stderr,
        elapsed_s=elapsed,
        raw_json=raw_json,
    )


def find_cache_entry_dir(cache_dir: Path, solve_hash: str) -> Path | None:
    direct = cache_dir / "results" / solve_hash
    if direct.is_dir():
        return direct
    for p in cache_dir.rglob(solve_hash):
        if p.is_dir():
            return p
    return None


def find_cached_volume_vtu(cache_dir: Path, solve_hash: str) -> Path | None:
    entry = find_cache_entry_dir(cache_dir, solve_hash)
    if entry is not None:
        mesh_vtu = entry / "mesh.vtu"
        if mesh_vtu.is_file():
            return mesh_vtu
        vtus = sorted(entry.glob("*.vtu"))
        if vtus:
            return vtus[0]
    results_dir = cache_dir / "results"
    if results_dir.is_dir():
        vtus = sorted(results_dir.rglob("*.vtu"))
        if vtus:
            return vtus[0]
    return None


def parse_vtu_summary(vtu_path: Path) -> dict[str, Any]:
    raw_bytes = vtu_path.read_bytes()
    text = raw_bytes.decode("utf-8", errors="replace")
    comments = re.findall(r"<!--(.*?)-->", text, flags=re.DOTALL)
    root = ET.fromstring(raw_bytes)
    if root.tag != "VTKFile":
        raise ValueError(f"Expected root <VTKFile>, got <{root.tag}>")
    if root.attrib.get("type") != "UnstructuredGrid":
        raise ValueError(f"Expected VTKFile type='UnstructuredGrid', got {root.attrib.get('type')!r}")
    piece = root.find("./UnstructuredGrid/Piece")
    if piece is None:
        raise ValueError("Missing <UnstructuredGrid><Piece> element")
    num_points = int(piece.attrib.get("NumberOfPoints", "0"))
    num_cells = int(piece.attrib.get("NumberOfCells", "0"))

    point_data_elem = piece.find("PointData")
    pd_attribs = dict(point_data_elem.attrib) if point_data_elem is not None else {}
    point_arrays: dict[str, dict[str, Any]] = {}
    if point_data_elem is not None:
        for arr in point_data_elem.findall("DataArray"):
            name = arr.attrib.get("Name", "")
            comps = int(arr.attrib.get("NumberOfComponents", "1"))
            fmt = arr.attrib.get("format", "ascii")
            info: dict[str, Any] = {
                "name": name,
                "type": arr.attrib.get("type", ""),
                "components": comps,
                "format": fmt,
            }
            if fmt == "ascii":
                tokens = (arr.text or "").split()
                vals = [float(tok) for tok in tokens]
                info["count"] = len(vals)
                if vals:
                    if comps == 1:
                        info["min"] = min(vals)
                        info["max"] = max(vals)
                        info["max_abs"] = max(abs(v) for v in vals)
                    elif comps == 3 and len(vals) % 3 == 0:
                        mags = [
                            math.sqrt(vals[i] ** 2 + vals[i + 1] ** 2 + vals[i + 2] ** 2)
                            for i in range(0, len(vals), 3)
                        ]
                        info["max_mag"] = max(mags)
                        info["min_mag"] = min(mags)
                        xs = vals[0::3]
                        ys = vals[1::3]
                        zs = vals[2::3]
                        info["min_xyz"] = [min(xs), min(ys), min(zs)]
                        info["max_xyz"] = [max(xs), max(ys), max(zs)]
            point_arrays[name] = info

    return {
        "bytes": len(raw_bytes),
        "sha256": hashlib.sha256(raw_bytes).hexdigest(),
        "num_points": num_points,
        "num_cells": num_cells,
        "comments": comments,
        "point_data_attribs": pd_attribs,
        "point_arrays": point_arrays,
    }


def check_ping_identity(
    cli_path: Path,
    solver_path: Path,
    run_dir: Path,
    timeout_s: float,
    expected_worker_rev: str | None,
) -> CheckResult:
    t0 = time.monotonic()
    case_dir = run_dir / "01_ping_identity"
    cache_dir = case_dir / "scratch"
    cache_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    cli_real = cli_path.resolve()
    solver_real = solver_path.resolve()
    cli_sha = sha256_file(cli_real)
    solver_sha = sha256_file(solver_real)

    # Direct solver version probe
    direct_info: dict[str, Any] | None = None
    try:
        wproc = subprocess.run(
            [str(solver_real), "version", "--json"],
            capture_output=True,
            text=True,
            timeout=30,
            check=False,
        )
        if wproc.returncode != 0:
            diagnostics.append(
                f"Direct `{solver_real} version --json` failed (rc={wproc.returncode}): {wproc.stderr.strip()}"
            )
        else:
            direct_info = json.loads(wproc.stdout)
    except (OSError, subprocess.TimeoutExpired, json.JSONDecodeError) as exc:
        diagnostics.append(f"Failed to query solver directly via `version --json`: {exc}")

    # CLI sim.ping probe
    res = run_cli(
        cli_path=cli_real,
        solver_path=solver_real,
        script_path=None,
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
        stdin_payload=json.dumps([{"command": "sim.ping", "params": {}}]),
    )
    ping: dict[str, Any] = {}
    if not res.ok or len(res.steps) != 1:
        diagnostics.append(
            f"sim.ping failed (rc={res.returncode}, error={res.error}, stderr={res.stderr.strip()!r})"
        )
    else:
        ping = res.steps[0]
        if ping.get("status") != "ok":
            diagnostics.append(f"sim.ping status={ping.get('status')!r}, expected 'ok'")
        if ping.get("worker_available") is not True:
            diagnostics.append(f"sim.ping worker_available={ping.get('worker_available')!r}, expected True")

        reported_worker = ping.get("worker_path")
        if not isinstance(reported_worker, str) or Path(reported_worker).resolve() != solver_real:
            diagnostics.append(
                f"sim.ping bound to wrong worker_path: got {reported_worker!r}, expected {str(solver_real)!r}"
            )

        reported_cache = ping.get("cache_dir")
        if not isinstance(reported_cache, str) or Path(reported_cache).resolve() != cache_dir.resolve():
            diagnostics.append(
                f"sim.ping cache_dir did not isolate to FX_FEA_CACHE_DIR: got {reported_cache!r}, expected {str(cache_dir.resolve())!r}"
            )

        winfo = ping.get("worker_info")
        if not isinstance(winfo, dict):
            diagnostics.append(f"sim.ping missing worker_info dict: {winfo!r}")
        else:
            if ping.get("protocol_version") != winfo.get("protocol_version"):
                diagnostics.append(
                    f"protocol_version mismatch between ping ({ping.get('protocol_version')}) and worker_info ({winfo.get('protocol_version')})"
                )
            if direct_info is not None:
                for key in ("protocol_version", "worker_version", "worker_git_rev", "fieldcraft_rev"):
                    if winfo.get(key) != direct_info.get(key):
                        diagnostics.append(
                            f"worker_info.{key} ({winfo.get(key)!r}) != direct solver version ({direct_info.get(key)!r})"
                        )
            if expected_worker_rev is not None:
                actual_rev = str(winfo.get("worker_git_rev", ""))
                if not actual_rev.startswith(expected_worker_rev):
                    diagnostics.append(
                        f"worker_git_rev={actual_rev!r} does not match --expected-worker-rev={expected_worker_rev!r}"
                    )

    passed = not diagnostics
    winfo_out = ping.get("worker_info") if isinstance(ping.get("worker_info"), dict) else {}
    summary = (
        f"worker ok (proto {winfo_out.get('protocol_version')}, rev {winfo_out.get('worker_git_rev')}, "
        f"fieldcraft {winfo_out.get('fieldcraft_rev')}, cache isolated)"
        if passed
        else diagnostics[0]
    )
    return CheckResult(
        name="ping_identity",
        issue_ref="ping/F1",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={
            "cli_path": str(cli_real),
            "cli_sha256": cli_sha,
            "solver_path": str(solver_real),
            "solver_sha256": solver_sha,
            "direct_worker_info": direct_info,
            "ping": ping,
        },
        elapsed_s=time.monotonic() - t0,
    )


def run_assembly_checks(
    cli_path: Path,
    solver_path: Path,
    evidence_dir: Path,
    run_dir: Path,
    timeout_s: float,
) -> list[CheckResult]:
    t0 = time.monotonic()
    case_dir = run_dir / "02_assembly"
    cache_dir = case_dir / "scratch"
    cache_dir.mkdir(parents=True, exist_ok=True)
    input_path = evidence_dir / "assembly.input.json"

    res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=input_path,
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
    )
    elapsed = time.monotonic() - t0

    if not res.ok or len(res.steps) < 5:
        msg = (
            f"assembly.input.json failed (rc={res.returncode}, steps={len(res.steps)}, "
            f"error={res.error}, stderr={res.stderr.strip()!r})"
        )
        return [
            CheckResult("assembly_safety_factor", "B1", False, msg, [msg], elapsed_s=elapsed),
            CheckResult("assembly_mesh_refinement", "B2", False, msg, [msg], elapsed_s=elapsed),
        ]

    conv_step = res.steps[3]
    html_step = res.steps[4]
    fine_summary = conv_step.get("fine_summary", {})
    report = conv_step.get("report", {})
    body_summaries = fine_summary.get("body_summaries") or []
    levels = report.get("levels") or []

    # Parse generated pair.html
    html_path = Path(html_step.get("path", str(cache_dir / "pair.html")))
    if not html_path.is_absolute():
        html_path = (case_dir / html_path).resolve()
    html_tables: list[dict[str, Any]] = []
    html_parse_err: str | None = None
    if not html_path.is_file():
        html_parse_err = f"Expected generated HTML report at {html_path}, file missing"
    else:
        parser = HtmlReportParser()
        parser.feed(html_path.read_text(encoding="utf-8", errors="replace"))
        html_tables = parser.tables

    # --- Check 2a: B1 Assembly Safety Factor ---
    b1_diag: list[str] = []
    body_sf_map: dict[str, float | None] = {}
    for b in body_summaries:
        body_sf_map[str(b.get("id"))] = b.get("min_safety_factor")

    fine_min_sf = fine_summary.get("min_safety_factor")
    al_sf = body_sf_map.get("AlBar")
    steel_sf = body_sf_map.get("SteelBar")

    if not isinstance(al_sf, (int, float)) or al_sf >= 1.0:
        b1_diag.append(f"Unexpected AlBar body min_safety_factor={al_sf!r}; expected < 1.0 (~0.476)")
    if not isinstance(steel_sf, (int, float)) or steel_sf <= 1.0:
        b1_diag.append(f"Unexpected SteelBar body min_safety_factor={steel_sf!r}; expected > 1.0 (~1.74)")
    if not isinstance(fine_min_sf, (int, float)):
        b1_diag.append(f"fine_summary.min_safety_factor is missing/non-numeric: {fine_min_sf!r}")
    elif isinstance(al_sf, (int, float)) and not rel_close(fine_min_sf, min(al_sf, steel_sf or al_sf), 1e-3):
        b1_diag.append(
            f"fine_summary.min_safety_factor ({fine_min_sf:.4f}) disagrees with weakest body AlBar ({al_sf:.4f})"
        )

    rep_sf = report.get("safety_factor")
    rep_withheld = bool(report.get("safety_factor_withheld"))
    verdict = report.get("verdict")

    if rep_withheld:
        if rep_sf is not None:
            b1_diag.append(
                f"report.safety_factor_withheld is True yet report.safety_factor={rep_sf!r} (expected None)"
            )
    else:
        if not isinstance(rep_sf, (int, float)):
            b1_diag.append(f"report.safety_factor is {rep_sf!r} while safety_factor_withheld is False")
        else:
            if isinstance(fine_min_sf, (int, float)) and not rel_close(rep_sf, fine_min_sf, 1e-3):
                extra = ""
                if isinstance(steel_sf, (int, float)) and rel_close(rep_sf, steel_sf, 1e-2):
                    extra = " (used SteelBar / first material instead of weakest body AlBar!)"
                b1_diag.append(
                    f"report.safety_factor ({rep_sf:.4f}) != fine_summary.min_safety_factor ({fine_min_sf:.4f}){extra}"
                )
            if rep_sf >= 1.0:
                b1_diag.append(
                    f"report.safety_factor ({rep_sf:.4f}) >= 1.0 (false pass!) while AlBar min_safety_factor is {al_sf!r}"
                )

    # Check HTML report headline Safety factor vs body table
    html_headline_sf_cell: str | None = None
    html_al_sf_cell: str | None = None
    if html_parse_err:
        b1_diag.append(html_parse_err)
    else:
        for tbl in html_tables:
            if tbl["section"].lower() == "results":
                for row in tbl["rows"]:
                    if len(row) >= 2 and row[0][0] == "th" and row[0][1].lower() == "safety factor":
                        html_headline_sf_cell = row[1][1]
            if tbl["id"] == "body-table" or tbl["section"].lower() == "bodies":
                if tbl["rows"]:
                    headers = [c[1].lower() for c in tbl["rows"][0]]
                    sf_col = next((i for i, h in enumerate(headers) if "sf" in h or "safety" in h), None)
                    for row in tbl["rows"][1:]:
                        if row and row[0][1] == "AlBar" and sf_col is not None and sf_col < len(row):
                            html_al_sf_cell = row[sf_col][1]

        if html_headline_sf_cell is None:
            b1_diag.append("Could not find 'Safety factor' row in Results table of pair.html")
        elif rep_withheld:
            if "withheld" not in html_headline_sf_cell.lower():
                b1_diag.append(
                    f"report.safety_factor_withheld is True but pair.html headline cell is {html_headline_sf_cell!r}"
                )
        else:
            parsed_html_sf = parse_leading_float(html_headline_sf_cell)
            if parsed_html_sf is None:
                b1_diag.append(
                    f"pair.html headline Safety factor cell has no leading number: {html_headline_sf_cell!r}"
                )
            else:
                if parsed_html_sf >= 1.0:
                    b1_diag.append(
                        f"pair.html headline Safety factor is {parsed_html_sf:.4f} ({html_headline_sf_cell!r}), "
                        f"contradicting AlBar table Min SF {html_al_sf_cell!r} and fine_summary {fine_min_sf!r}"
                    )
                elif isinstance(fine_min_sf, (int, float)) and not rel_close(parsed_html_sf, fine_min_sf, 0.02):
                    b1_diag.append(
                        f"pair.html headline Safety factor ({parsed_html_sf:.4f}) disagrees with "
                        f"fine_summary.min_safety_factor ({fine_min_sf:.4f})"
                    )

        if html_al_sf_cell is None:
            b1_diag.append("Could not find AlBar Min SF cell in Bodies table of pair.html")
        elif rep_withheld:
            # H1: a withheld headline withholds every body's safety factor in the table too.
            if "withheld" not in html_al_sf_cell.lower():
                b1_diag.append(
                    f"report.safety_factor_withheld is True but pair.html AlBar Min SF cell is {html_al_sf_cell!r}"
                )
        else:
            al_html_val = parse_leading_float(html_al_sf_cell)
            if al_html_val is None or al_html_val >= 1.0:
                b1_diag.append(f"pair.html AlBar Min SF cell unexpected: {html_al_sf_cell!r}")

    b1_passed = not b1_diag
    b1_summary = (
        f"assembly headline SF={rep_sf:.4f} (withheld={rep_withheld}) matches fine_summary={fine_min_sf:.4f} "
        f"and pair.html={html_headline_sf_cell!r}"
        if b1_passed and isinstance(rep_sf, (int, float)) and isinstance(fine_min_sf, (int, float))
        else (
            f"assembly SF withheld consistently in JSON and pair.html (verdict={verdict})"
            if b1_passed
            else b1_diag[0]
        )
    )
    b1_result = CheckResult(
        name="assembly_safety_factor",
        issue_ref="B1",
        passed=b1_passed,
        summary=b1_summary,
        diagnostics=b1_diag,
        details={
            "verdict": verdict,
            "fine_summary_min_safety_factor": fine_min_sf,
            "body_safety_factors": body_sf_map,
            "report_safety_factor": rep_sf,
            "report_safety_factor_withheld": rep_withheld,
            "html_headline_safety_factor_cell": html_headline_sf_cell,
            "html_albar_sf_cell": html_al_sf_cell,
            "html_path": str(html_path),
        },
        elapsed_s=elapsed,
    )

    # --- Check 2b: B2 Actual Mesh Refinement (results + cache artifacts + HTML review output) ---
    b2_diag: list[str] = []
    level_records: list[dict[str, Any]] = []
    if len(levels) < 3:
        b2_diag.append(f"Expected 3 convergence levels (Coarse/Medium/Fine), got {len(levels)}")
    else:
        for lvl in levels:
            shash = str(lvl.get("solve_hash", ""))
            entry = find_cache_entry_dir(cache_dir, shash) if shash else None
            surf_path = entry / "surface_field.bin" if entry else None
            vol_path = entry / "volume_field.bin" if entry else None
            sum_path = entry / "summary.json" if entry else None
            per_body_counts: dict[str, tuple[int, int]] = {}
            if sum_path and sum_path.is_file():
                try:
                    sdata = json.loads(sum_path.read_text(encoding="utf-8"))
                    for bs in sdata.get("body_summaries") or []:
                        per_body_counts[str(bs.get("id"))] = (
                            int(bs.get("node_count", 0)),
                            int(bs.get("element_count", 0)),
                        )
                except (OSError, json.JSONDecodeError, ValueError):
                    pass

            rec = {
                "label": lvl.get("label"),
                "target_size_m": lvl.get("target_size_m"),
                "node_count": lvl.get("node_count"),
                "element_count": lvl.get("element_count"),
                "dof_count": lvl.get("dof_count"),
                "solve_hash": shash,
                "cache_entry_found": entry is not None,
                "surface_field_bytes": surf_path.stat().st_size if surf_path and surf_path.is_file() else None,
                "surface_field_sha256": sha256_file(surf_path) if surf_path and surf_path.is_file() else None,
                "volume_field_bytes": vol_path.stat().st_size if vol_path and vol_path.is_file() else None,
                "volume_field_sha256": sha256_file(vol_path) if vol_path and vol_path.is_file() else None,
                "per_body_node_elem": per_body_counts,
            }
            level_records.append(rec)

        elem_counts = [r["element_count"] for r in level_records]
        node_counts = [r["node_count"] for r in level_records]
        dof_counts = [r["dof_count"] for r in level_records]
        job_hashes = [r["solve_hash"] for r in level_records]
        surf_hashes = [r["surface_field_sha256"] for r in level_records]
        vol_hashes = [r["volume_field_sha256"] for r in level_records]

        # 1) Check actual mesh counts strictly increase across Coarse -> Medium -> Fine
        if not all(isinstance(x, int) and x > 0 for x in elem_counts):
            b2_diag.append(f"Invalid element counts in convergence levels: {elem_counts!r}")
        elif len(set(elem_counts)) < len(elem_counts) or not (elem_counts[0] < elem_counts[1] < elem_counts[2]):
            b2_diag.append(
                f"Element counts did not strictly refine across Coarse/Medium/Fine: {elem_counts} "
                f"(nodes={node_counts}, dofs={dof_counts}, verdict={verdict!r}, solve_hashes={job_hashes})"
            )

        if not all(isinstance(x, int) and x > 0 for x in node_counts) or not (
            node_counts[0] < node_counts[1] < node_counts[2]
        ):
            b2_diag.append(
                f"Node counts did not strictly refine across Coarse/Medium/Fine: {node_counts}"
            )

        if not all(isinstance(x, int) and x > 0 for x in dof_counts) or not (
            dof_counts[0] < dof_counts[1] < dof_counts[2]
        ):
            b2_diag.append(f"DOF counts did not strictly refine across Coarse/Medium/Fine: {dof_counts}")

        # 2) Check per-body refinement when cache summary.json is present
        all_bodies = set().union(*(r["per_body_node_elem"].keys() for r in level_records))
        for body_id in sorted(all_bodies):
            b_elems = [r["per_body_node_elem"].get(body_id, (None, None))[1] for r in level_records]
            if all(isinstance(x, int) for x in b_elems) and not (b_elems[0] < b_elems[1] < b_elems[2]):
                b2_diag.append(
                    f"Body {body_id!r} element count did not strictly refine across levels: {b_elems}"
                )

        # 3) Check generated cache binary field files actually differ (NOT job hash alone!)
        if any(h is None for h in surf_hashes):
            b2_diag.append(
                f"Could not locate generated surface_field.bin for every level in {cache_dir}: "
                f"found={[r['cache_entry_found'] for r in level_records]}"
            )
        elif len(set(surf_hashes)) < len(surf_hashes):
            b2_diag.append(
                f"Generated surface_field.bin files are byte-identical across levels despite solve_hashes={job_hashes}: "
                f"sha256s={surf_hashes}"
            )

        if all(h is not None for h in vol_hashes):
            if len(set(vol_hashes)) < len(vol_hashes):
                b2_diag.append(
                    f"Generated volume_field.bin files are byte-identical across levels: sha256s={vol_hashes}"
                )

        # 4) Check review HTML convergence table reflects real mesh change and matches report.levels
        html_conv_rows: list[dict[str, Any]] = []
        if html_parse_err:
            b2_diag.append(html_parse_err)
        else:
            conv_table = next(
                (t for t in html_tables if "convergence" in t["section"].lower()),
                None,
            )
            if conv_table is None or len(conv_table["rows"]) < 2:
                b2_diag.append("Could not find Mesh convergence study table in pair.html")
            else:
                hdrs = [c[1].lower() for c in conv_table["rows"][0]]
                idx_lbl = next((i for i, h in enumerate(hdrs) if "level" in h), 0)
                idx_el = next((i for i, h in enumerate(hdrs) if "element" in h and "size" not in h), None)
                idx_nd = next((i for i, h in enumerate(hdrs) if "node" in h), None)
                idx_dof = next((i for i, h in enumerate(hdrs) if "dof" in h), None)
                for row in conv_table["rows"][1:]:
                    if idx_el is None or idx_nd is None or idx_dof is None:
                        continue
                    if max(idx_lbl, idx_el, idx_nd, idx_dof) < len(row):
                        html_conv_rows.append(
                            {
                                "label": row[idx_lbl][1],
                                "elements": parse_int_cell(row[idx_el][1]),
                                "nodes": parse_int_cell(row[idx_nd][1]),
                                "dofs": parse_int_cell(row[idx_dof][1]),
                            }
                        )
                if len(html_conv_rows) != len(level_records):
                    b2_diag.append(
                        f"pair.html convergence table has {len(html_conv_rows)} rows, expected {len(level_records)}"
                    )
                else:
                    html_elems = [r["elements"] for r in html_conv_rows]
                    html_nodes = [r["nodes"] for r in html_conv_rows]
                    html_dofs = [r["dofs"] for r in html_conv_rows]
                    if html_elems != elem_counts or html_nodes != node_counts or html_dofs != dof_counts:
                        b2_diag.append(
                            f"pair.html convergence counts (elems={html_elems}, nodes={html_nodes}, dofs={html_dofs}) "
                            f"disagree with report.levels (elems={elem_counts}, nodes={node_counts}, dofs={dof_counts})"
                        )
                    elif not (
                        all(isinstance(x, int) for x in html_elems)
                        and html_elems[0] < html_elems[1] < html_elems[2]
                    ):
                        b2_diag.append(
                            f"pair.html convergence table does not show strictly refining element counts: {html_elems}"
                        )

    b2_passed = not b2_diag
    b2_summary = (
        f"mesh refined across levels: elements={[r['element_count'] for r in level_records]}, "
        f"nodes={[r['node_count'] for r in level_records]}, all field hashes distinct, pair.html matches"
        if b2_passed
        else b2_diag[0]
    )
    b2_result = CheckResult(
        name="assembly_mesh_refinement",
        issue_ref="B2",
        passed=b2_passed,
        summary=b2_summary,
        diagnostics=b2_diag,
        details={
            "verdict": verdict,
            "disp_change_rel": report.get("disp_change_rel"),
            "stress_change_rel": report.get("stress_change_rel"),
            "levels": level_records,
        },
        elapsed_s=elapsed,
    )
    return [b1_result, b2_result]


def _positive_number(value: Any) -> bool:
    return type(value) in (int, float) and math.isfinite(value) and value > 0


def _check_assessment(
    label: str, step: dict[str, Any], status: str, raw_sf: Any, diagnostics: list[str]
) -> None:
    assessment = step.get("safety_assessment")
    if not isinstance(assessment, dict):
        diagnostics.append(f"{label}: missing safety_assessment")
        return
    if assessment.get("status") != status:
        diagnostics.append(f"{label}: expected {status} safety assessment, got {assessment!r}")
    reason = assessment.get("reason")
    if not isinstance(reason, str) or not reason.strip():
        diagnostics.append(f"{label}: missing safety assessment reason")
    diagnostic_sf = assessment.get("diagnostic_safety_factor")
    if status == "converged":
        if "diagnostic_safety_factor" not in assessment or diagnostic_sf is not None:
            diagnostics.append(f"{label}: converged result must have a null diagnostic_safety_factor")
    elif not (_positive_number(raw_sf) and _positive_number(diagnostic_sf) and rel_close(diagnostic_sf, raw_sf, 1e-9)):
        diagnostics.append(f"{label}: diagnostic_safety_factor={diagnostic_sf!r}, expected whole-model SF={raw_sf!r}")
    if step.get("safety_factor") is not None:
        diagnostics.append(f"{label}: unexpected top-level safety factor outside the assessment/report")
    if status == "diagnostic" and step.get("safety_factor_withheld", True) is not True:
        diagnostics.append(f"{label}: diagnostic impact must withhold the headline safety factor")


def check_probes_b1(
    cli_path: Path,
    solver_path: Path,
    evidence_dir: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    t0 = time.monotonic()
    diagnostics: list[str] = []
    probe_outputs: dict[str, dict[str, Any]] = {}

    # The original beam probes have a settled local stress and adverse global SF.
    # A yield strength between the Coarse and Fine peaks forces an unresolved
    # whole-model margin without changing the linear elastic stress field.
    for label, fname, yield_pa in (
        ("probe0.05", "probe0.05.input.json", 250e6),
        ("probe0.075", "probe0.075.input.json", 250e6),
        ("probe_threshold", "probe0.05.input.json", 295e6),
    ):
        case_dir = run_dir / f"03_{label}"
        cache_dir = case_dir / "scratch"
        cache_dir.mkdir(parents=True, exist_ok=True)
        script_path = evidence_dir / fname
        payload = None
        if label == "probe_threshold":
            script = json.loads(script_path.read_text(encoding="utf-8"))
            script[1]["params"]["material"]["yield_pa"] = yield_pa
            payload = json.dumps(script)
        res = run_cli(
            cli_path=cli_path,
            solver_path=solver_path,
            script_path=script_path if payload is None else None,
            stdin_payload=payload,
            cwd=case_dir,
            cache_dir=cache_dir,
            timeout_s=timeout_s,
        )
        if not res.ok or len(res.steps) < 3:
            diagnostics.append(
                f"{label} failed (rc={res.returncode}, error={res.error}, stderr={res.stderr.strip()!r})"
            )
            continue

        conv = res.steps[2]
        fine_summary = conv.get("fine_summary", {})
        report = conv.get("report", {})
        levels = report.get("levels") or []
        fine_min_sf = fine_summary.get("min_safety_factor")
        rep_sf = report.get("safety_factor")
        rep_withheld = report.get("safety_factor_withheld")
        fine_tracked = levels[-1].get("tracked_von_mises_pa") if levels else None
        local_probe_sf = yield_pa / fine_tracked if _positive_number(fine_tracked) else None

        # Verify beam mesh actually refined
        elems = [lvl.get("element_count") for lvl in levels]
        if len(elems) != 3 or not (
            all(type(x) is int for x in elems) and 0 < elems[0] < elems[1] < elems[2]
        ):
            diagnostics.append(f"{label}: expected strictly refining beam mesh levels, got elements={elems}")
            continue

        peaks = [level.get("global_max_von_mises_pa") for level in levels]
        if not all(_positive_number(peak) for peak in peaks):
            diagnostics.append(f"{label}: invalid global stresses {peaks!r}")
            continue
        global_change = abs(peaks[2] - peaks[1]) / peaks[2]
        crosses_yield = min(peaks) <= yield_pa <= max(peaks)
        if label == "probe_threshold" and not crosses_yield:
            diagnostics.append(f"{label}: expected global stresses {peaks!r} to straddle {yield_pa} Pa")
        if local_probe_sf is None or local_probe_sf <= 1.0 or report.get("verdict") != "converged":
            diagnostics.append(f"{label}: expected converged local probe with SF > 1, got {fine_tracked!r} Pa")

        must_withhold = global_change > 0.05 or crosses_yield
        _check_assessment(label, conv, "unresolved" if must_withhold else "converged", fine_min_sf, diagnostics)
        if rep_withheld is not must_withhold or conv.get("safety_factor_withheld", False) is not must_withhold:
            diagnostics.append(
                f"{label}: expected safety_factor_withheld={must_withhold} for global change "
                f"{global_change:.2%}, yield threshold crossed={crosses_yield}"
            )
        if must_withhold and conv.get("diagnostic_fine_safety_factor") != fine_min_sf:
            diagnostics.append(f"{label}: missing or incorrect diagnostic_fine_safety_factor")

        if not _positive_number(fine_min_sf) or fine_min_sf >= 1.0 or not rel_close(fine_min_sf, yield_pa / peaks[2], 1e-6):
            diagnostics.append(
                f"{label}: expected adverse fine_summary.min_safety_factor={yield_pa / peaks[2]:.5f}, got {fine_min_sf!r}"
            )

        if must_withhold:
            if "safety_factor" not in report or rep_sf is not None:
                diagnostics.append(
                    f"{label}: safety_factor_withheld is True yet report.safety_factor={rep_sf!r} (expected None)"
                )
        else:
            if not isinstance(rep_sf, (int, float)):
                diagnostics.append(f"{label}: report.safety_factor={rep_sf!r} with safety_factor_withheld=False")
            else:
                if rep_sf >= 1.0:
                    extra = ""
                    if local_probe_sf is not None and rel_close(rep_sf, local_probe_sf, 0.02):
                        extra = f" (matches local probe ratio {local_probe_sf:.4f} instead of whole-model minimum!)"
                    diagnostics.append(
                        f"{label}: report.safety_factor={rep_sf:.4f} >= 1.0 while whole-model "
                        f"fine_summary.min_safety_factor={fine_min_sf!r}{extra}"
                    )
                elif isinstance(fine_min_sf, (int, float)) and not rel_close(rep_sf, fine_min_sf, 1e-3):
                    diagnostics.append(
                        f"{label}: report.safety_factor ({rep_sf:.4f}) != fine_summary.min_safety_factor ({fine_min_sf:.4f})"
                    )

        probe_outputs[label] = {
            "safety_assessment": conv.get("safety_assessment"),
            "global_change_rel": global_change,
            "global_peaks_pa": peaks,
            "yield_pa": yield_pa,
            "fine_min_safety_factor": fine_min_sf,
            "report_safety_factor": rep_sf,
            "report_safety_factor_withheld": rep_withheld,
            "local_safety_factor": (
                report.get("local_safety_factor")
                or report.get("tracked_safety_factor")
                or report.get("probe_safety_factor")
            ),
            "fine_tracked_von_mises_pa": fine_tracked,
            "implied_local_probe_sf": local_probe_sf,
            "tracked_target": report.get("tracked_target"),
            "verdict": report.get("verdict"),
            "elements": elems,
        }

    # Cross-probe invariance check
    if "probe0.05" in probe_outputs and "probe0.075" in probe_outputs:
        p50 = probe_outputs["probe0.05"]
        p75 = probe_outputs["probe0.075"]
        t50 = p50["fine_tracked_von_mises_pa"]
        t75 = p75["fine_tracked_von_mises_pa"]
        raw50, raw75 = p50["fine_min_safety_factor"], p75["fine_min_safety_factor"]
        if _positive_number(raw50) and _positive_number(raw75) and not rel_close(raw50, raw75, 1e-4):
            diagnostics.append(f"Probe position changed the raw whole-model SF: {raw50} vs {raw75}")
        if isinstance(t50, (int, float)) and isinstance(t75, (int, float)) and rel_close(t50, t75, 0.05):
            diagnostics.append(
                f"Sanity check failed: probe0.05 ({t50:.1f} Pa) and probe0.075 ({t75:.1f} Pa) "
                f"did not measure distinct local stresses"
            )
        if p50["report_safety_factor_withheld"] != p75["report_safety_factor_withheld"]:
            diagnostics.append(
                f"Probe position changed safety_factor_withheld: "
                f"probe0.05={p50['report_safety_factor_withheld']}, probe0.075={p75['report_safety_factor_withheld']}"
            )
        elif not p50["report_safety_factor_withheld"]:
            sf50 = p50["report_safety_factor"]
            sf75 = p75["report_safety_factor"]
            if (
                isinstance(sf50, (int, float))
                and isinstance(sf75, (int, float))
                and not rel_close(sf50, sf75, 1e-4)
            ):
                diagnostics.append(
                    f"Headline report.safety_factor changed with probe position: "
                    f"probe0.05={sf50:.4f} vs probe0.075={sf75:.4f} "
                    f"(whole-model fine_summary={raw50!r})"
                )

    passed = not diagnostics
    summary = (
        f"both probes keep whole-model SF invariant ({probe_outputs['probe0.05']['fine_min_safety_factor']:.4f}), "
        f"yield crossing withholds headline and retains diagnostic SF={probe_outputs['probe_threshold']['fine_min_safety_factor']:.4f}"
        if passed
        else diagnostics[0]
    )
    return CheckResult(
        name="probes_whole_model_sf",
        issue_ref="B1",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details=probe_outputs,
        elapsed_s=time.monotonic() - t0,
    )


def check_missing_yield_b3(
    cli_path: Path,
    solver_path: Path,
    evidence_dir: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    t0 = time.monotonic()
    case_dir = run_dir / "04_missing_yield"
    cache_dir = case_dir / "scratch"
    cache_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=evidence_dir / "missing.input.json",
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
    )
    if not res.ok or len(res.steps) < 4:
        msg = (
            f"missing.input.json failed (rc={res.returncode}, error={res.error}, "
            f"stderr={res.stderr.strip()!r})"
        )
        return CheckResult("missing_yield_assembly", "B3", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    solve_step = res.steps[3]
    summary = solve_step.get("summary", {})
    body_summaries = summary.get("body_summaries") or []
    warnings = summary.get("warnings") or []
    overall_sf = summary.get("min_safety_factor")

    al_body = next((b for b in body_summaries if b.get("id") == "AlBar"), None)
    steel_body = next((b for b in body_summaries if b.get("id") == "SteelBar"), None)

    if al_body is None or steel_body is None:
        diagnostics.append(f"Expected SteelBar and AlBar in body_summaries, got {[b.get('id') for b in body_summaries]}")
    else:
        al_stress = al_body.get("max_von_mises_pa", 0.0)
        if not isinstance(al_stress, (int, float)) or al_stress <= 1e6:
            diagnostics.append(f"Expected AlBar to be stressed (> 1 MPa), got max_von_mises_pa={al_stress!r}")
        if al_body.get("min_safety_factor") is not None:
            diagnostics.append(
                f"AlBar has no yield_pa yet body_summaries reported min_safety_factor={al_body.get('min_safety_factor')!r}"
            )
        if not isinstance(steel_body.get("min_safety_factor"), (int, float)):
            diagnostics.append(
                f"Expected SteelBar to retain its own min_safety_factor, got {steel_body.get('min_safety_factor')!r}"
            )

    if overall_sf is not None:
        diagnostics.append(
            f"Overall summary.min_safety_factor was NOT withheld when loaded body AlBar has no yield_pa: "
            f"got {overall_sf!r} (expected None)"
        )

    # Check explicit reporting/warning about missing yield strength / AlBar
    warning_texts = [str(w) for w in warnings]
    warning_mentions_missing = any(
        ("albar" in w.lower() or "yield" in w.lower() or "strength" in w.lower() or "safety factor" in w.lower())
        for w in warning_texts
    )
    # Also allow structured coverage fields on summary or solve_step
    structured_missing_hit = False
    for container in (summary, solve_step):
        for k, v in container.items():
            kl = k.lower()
            if any(tok in kl for tok in ("missing_yield", "yield_missing", "without_yield", "safety_factor_missing", "incomplete_safety")):
                if v:
                    structured_missing_hit = True

    if not (warning_mentions_missing or structured_missing_hit):
        diagnostics.append(
            f"No warning or structured coverage indicator named missing yield strength / AlBar "
            f"(warnings={warning_texts!r})"
        )

    passed = not diagnostics
    msg = (
        f"overall min_safety_factor withheld (None) with explicit notice (warnings={len(warning_texts)})"
        if passed
        else diagnostics[0]
    )
    return CheckResult(
        name="missing_yield_assembly",
        issue_ref="B3",
        passed=passed,
        summary=msg,
        diagnostics=diagnostics,
        details={
            "overall_min_safety_factor": overall_sf,
            "body_summaries": [
                {
                    "id": b.get("id"),
                    "max_von_mises_pa": b.get("max_von_mises_pa"),
                    "min_safety_factor": b.get("min_safety_factor"),
                }
                for b in body_summaries
            ],
            "warnings": warning_texts,
        },
        elapsed_s=time.monotonic() - t0,
    )


def check_modal_filter_b4(
    cli_path: Path,
    solver_path: Path,
    evidence_dir: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    t0 = time.monotonic()
    case_dir = run_dir / "05_modal_filter"
    cache_dir = case_dir / "scratch"
    cache_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=evidence_dir / "modal.input.json",
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
    )

    # Steps 0..10 (unfiltered solve + unfiltered optimize) MUST have succeeded.
    if len(res.steps) < 11:
        msg = (
            f"modal.input.json failed before unfiltered optimize completed "
            f"(rc={res.returncode}, steps={len(res.steps)}, error={res.error}, stderr={res.stderr.strip()!r})"
        )
        return CheckResult("modal_filtered_vs_unfiltered", "B4", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    unfiltered_solve = res.steps[9]
    unfiltered_opt = res.steps[10].get("report", {})
    unfiltered_modes = ((unfiltered_solve.get("summary") or {}).get("modal") or {}).get("modes") or []
    elastic_unfiltered = [m["frequency_hz"] for m in unfiltered_modes if not m.get("is_rigid_body")]
    unfiltered_f1 = min(elastic_unfiltered) if elastic_unfiltered else None

    if unfiltered_f1 is None or unfiltered_f1 >= 1200.0:
        diagnostics.append(f"Unexpected unfiltered fundamental frequency: {unfiltered_f1!r} Hz (expected ~814.7 Hz < 1200)")

    unfiltered_evals = unfiltered_opt.get("evaluations") or []
    if not unfiltered_evals:
        diagnostics.append("Unfiltered sim.optimize returned no evaluations")
    else:
        unfilt_feasible = [e for e in unfiltered_evals if e.get("feasible") is True]
        if unfilt_feasible:
            diagnostics.append(
                f"Sanity check failed: unfiltered optimize unexpectedly marked {len(unfilt_feasible)} candidates feasible"
            )

    mode = "unknown"
    filtered_evals: list[dict[str, Any]] = []
    refusal_msg: str | None = None

    if res.ok and len(res.steps) >= 14:
        # Outcome B: filtered optimize ran to completion; must use true unfiltered fundamental (< 1200 Hz, infeasible)
        mode = "unfiltered_fundamental"
        filtered_opt = res.steps[13].get("report", {})
        filtered_evals = filtered_opt.get("evaluations") or []
        if not filtered_evals:
            diagnostics.append("Filtered sim.optimize completed with no evaluations")
        else:
            false_feasible = [e for e in filtered_evals if e.get("feasible") is True]
            if false_feasible:
                freqs = [e.get("first_freq_hz") for e in filtered_evals]
                diagnostics.append(
                    f"Filtered sim.optimize (min_hz=1200) returned {len(false_feasible)}/{len(filtered_evals)} "
                    f"FALSE FEASIBLE candidates with first_freq_hz={freqs} "
                    f"(unfiltered fundamental is {unfiltered_f1:.2f} Hz < 1200 Hz!)"
                )
            for idx, ev in enumerate(filtered_evals):
                f_hz = ev.get("first_freq_hz")
                if isinstance(f_hz, (int, float)) and f_hz >= 1200.0:
                    diagnostics.append(
                        f"Filtered sim.optimize evaluation[{idx}] reported filtered first_freq_hz={f_hz:.2f} Hz >= 1200 Hz "
                        f"instead of unfiltered fundamental (~{unfiltered_f1:.2f} Hz)"
                    )
    elif res.error is not None and res.error.get("command") == "sim.optimize" and len(res.steps) == 13:
        # Outcome A: meaningful refusal of filtered optimize (step 14, 1-based; 13 prior steps succeeded)
        mode = "meaningful_refusal"
        refusal_msg = str(res.error.get("error", "")).strip()
        lower = refusal_msg.lower()
        meaningful_tokens = ("min_hz", "filter", "fundamental", "frequency", "min_first_freq", "lower", "hz", "band")
        if not refusal_msg or not any(tok in lower for tok in meaningful_tokens):
            diagnostics.append(
                f"Filtered sim.optimize failed, but error message does not clearly explain the lower-frequency "
                f"filter refusal: {refusal_msg!r}"
            )
    else:
        diagnostics.append(
            f"Unexpected outcome on modal.input.json (rc={res.returncode}, steps={len(res.steps)}, "
            f"error={res.error}, stderr={res.stderr.strip()!r})"
        )

    passed = not diagnostics
    if passed and mode == "meaningful_refusal":
        summary = f"unfiltered optimize all infeasible (f1={unfiltered_f1:.2f} Hz); filtered optimize meaningfully refused: {refusal_msg!r}"
    elif passed:
        summary = (
            f"unfiltered and filtered optimize agree (0 feasible; "
            f"filtered f1={[round(e.get('first_freq_hz', 0.0), 2) for e in filtered_evals]})"
        )
    else:
        summary = diagnostics[0]

    return CheckResult(
        name="modal_filtered_vs_unfiltered",
        issue_ref="B4",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={
            "mode": mode,
            "unfiltered_fundamental_hz": unfiltered_f1,
            "unfiltered_evals": [
                {"iteration": e.get("iteration"), "feasible": e.get("feasible"), "first_freq_hz": e.get("first_freq_hz")}
                for e in unfiltered_evals
            ],
            "filtered_evals": [
                {"iteration": e.get("iteration"), "feasible": e.get("feasible"), "first_freq_hz": e.get("first_freq_hz")}
                for e in filtered_evals
            ],
            "refusal_error": res.error,
        },
        elapsed_s=time.monotonic() - t0,
    )


def check_vibration_vtu_c1(
    cli_path: Path,
    solver_path: Path,
    evidence_dir: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    t0 = time.monotonic()
    case_dir = run_dir / "06_vibration_vtu"
    cache_dir = case_dir / "scratch"
    cache_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=evidence_dir / "vibration.input.json",
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
    )
    if not res.ok or len(res.steps) < 4:
        msg = (
            f"vibration.input.json failed (rc={res.returncode}, error={res.error}, "
            f"stderr={res.stderr.strip()!r})"
        )
        return CheckResult("random_vibration_vtu", "C1", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    solve_summary = res.steps[2].get("summary", {})
    psd = solve_summary.get("psd") or {}
    export_step = res.steps[3]

    vm_1s = psd.get("max_von_mises_1sigma_pa")
    vm_3s = psd.get("max_von_mises_3sigma_pa")
    disp_1s = psd.get("max_disp_1sigma_m")
    disp_3s = psd.get("max_disp_3sigma_m")

    if not all(isinstance(v, (int, float)) and v > 0 for v in (vm_1s, vm_3s, disp_1s, disp_3s)):
        diagnostics.append(
            f"Missing/invalid PSD summary fields: 1s_vm={vm_1s!r}, 3s_vm={vm_3s!r}, 1s_disp={disp_1s!r}, 3s_disp={disp_3s!r}"
        )

    vtu_path = Path(export_step.get("path", str(cache_dir / "vibration.vtu")))
    if not vtu_path.is_absolute():
        vtu_path = (case_dir / vtu_path).resolve()

    vtu_info: dict[str, Any] = {}
    if not vtu_path.is_file():
        diagnostics.append(f"Exported vibration VTU not found at {vtu_path}")
    else:
        try:
            vtu_info = parse_vtu_summary(vtu_path)
        except Exception as exc:
            diagnostics.append(f"Failed to parse vibration VTU XML at {vtu_path}: {exc}")

    if vtu_info and isinstance(vm_3s, (int, float)) and isinstance(disp_3s, (int, float)):
        arrays = vtu_info["point_arrays"]
        array_names = sorted(arrays.keys())

        # 1) No misleading Mode_N_* arrays on random vibration
        mode_arrays = [n for n in array_names if re.match(r"^mode_\d+", n, flags=re.IGNORECASE)]
        if mode_arrays:
            diagnostics.append(
                f"Random vibration VTU mislabels PSD arrays as modes: {mode_arrays}"
            )

        # 2) Primary scalar stress matches 3-sigma (headline displayed state), not 1-sigma
        primary_scalar = vtu_info["point_data_attribs"].get("Scalars")
        stress_name = primary_scalar if primary_scalar in arrays else (
            "von_mises_avg_pa" if "von_mises_avg_pa" in arrays else None
        )
        if stress_name is None or "max" not in arrays[stress_name]:
            diagnostics.append(
                f"Could not find primary stress scalar array in PointData (Scalars={primary_scalar!r}, arrays={array_names})"
            )
        else:
            exported_vm = arrays[stress_name]["max"]
            if not rel_close(exported_vm, vm_3s, 0.02):
                extra = ""
                if isinstance(vm_1s, (int, float)) and rel_close(exported_vm, vm_1s, 0.02):
                    extra = f" (matches 1σ={vm_1s/1e6:.3f} MPa instead of 3σ={vm_3s/1e6:.3f} MPa!)"
                diagnostics.append(
                    f"Primary VTU stress `{stress_name}` max={exported_vm/1e6:.3f} MPa != 3σ summary "
                    f"{vm_3s/1e6:.3f} MPa{extra}"
                )

        # 3) Primary displacement vector (and disp_mag_m if present) matches 3-sigma, not 1-sigma
        primary_vec = vtu_info["point_data_attribs"].get("Vectors")
        vec_name = primary_vec if primary_vec in arrays else (
            "Displacement" if "Displacement" in arrays else None
        )
        if vec_name is None or "max_mag" not in arrays[vec_name]:
            diagnostics.append(
                f"Could not find primary displacement vector array in PointData (Vectors={primary_vec!r}, arrays={array_names})"
            )
        else:
            exported_disp = arrays[vec_name]["max_mag"]
            if not rel_close(exported_disp, disp_3s, 0.02):
                extra = ""
                if isinstance(disp_1s, (int, float)) and rel_close(exported_disp, disp_1s, 0.02):
                    extra = f" (matches 1σ={disp_1s*1e3:.4f} mm instead of 3σ={disp_3s*1e3:.4f} mm!)"
                diagnostics.append(
                    f"Primary VTU vector `{vec_name}` max_mag={exported_disp*1e3:.4f} mm != 3σ summary "
                    f"{disp_3s*1e3:.4f} mm{extra}"
                )

        if "disp_mag_m" in arrays and "max" in arrays["disp_mag_m"]:
            dm = arrays["disp_mag_m"]["max"]
            if not rel_close(dm, disp_3s, 0.02):
                diagnostics.append(
                    f"VTU scalar `disp_mag_m` max={dm*1e3:.4f} mm != 3σ summary {disp_3s*1e3:.4f} mm"
                )

        # 4) Explicit frame/state labeling in XML comments, array names, or command result metadata
        label_haystack = "\n".join(
            list(vtu_info["comments"])
            + array_names
            + [json.dumps(export_step, sort_keys=True)]
        )
        has_state_label = bool(
            re.search(
                r"(?:3\s*[-_]?\s*(?:sigma|σ)|1\s*[-_]?\s*(?:sigma|σ)|3sigma|1sigma|frame\s*[:=]|frame_label|\bsigma\b|σ)",
                label_haystack,
                flags=re.IGNORECASE,
            )
        )
        if not has_state_label:
            diagnostics.append(
                "Exported random-vibration VTU and sim.export.vtu metadata omit an explicit loading-level / frame label "
                "(e.g. 3σ / 3sigma / frame label)"
            )

    passed = not diagnostics
    summary = (
        f"vibration VTU exports 3σ stress ({vm_3s/1e6:.3f} MPa) and displacement ({disp_3s*1e3:.4f} mm) "
        f"with explicit state label and no Mode_* arrays"
        if passed and isinstance(vm_3s, (int, float)) and isinstance(disp_3s, (int, float))
        else diagnostics[0]
    )
    return CheckResult(
        name="random_vibration_vtu",
        issue_ref="C1",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={
            "psd_summary": {
                "max_von_mises_1sigma_pa": vm_1s,
                "max_von_mises_3sigma_pa": vm_3s,
                "max_disp_1sigma_m": disp_1s,
                "max_disp_3sigma_m": disp_3s,
            },
            "export_step": export_step,
            "vtu_summary": {
                "bytes": vtu_info.get("bytes"),
                "point_data_attribs": vtu_info.get("point_data_attribs"),
                "point_arrays": vtu_info.get("point_arrays"),
                "comments": vtu_info.get("comments"),
            }
            if vtu_info
            else {},
        },
        elapsed_s=time.monotonic() - t0,
    )


def _run_volume_tamper_check(
    name: str,
    tamper_kind: str,
    cli_path: Path,
    solver_path: Path,
    evidence_dir: Path,
    run_dir: Path,
    subdir_name: str,
    timeout_s: float,
) -> CheckResult:
    t0 = time.monotonic()
    case_dir = run_dir / subdir_name
    cache_dir = case_dir / "scratch"
    cache_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    # Step A: generate clean cached volume mesh using saved volume.input.json
    orig_res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=evidence_dir / "volume.input.json",
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
        json_out_name="orig_result.json",
    )
    if not orig_res.ok or len(orig_res.steps) < 4:
        msg = (
            f"Setup volume.input.json failed (rc={orig_res.returncode}, error={orig_res.error}, "
            f"stderr={orig_res.stderr.strip()!r})"
        )
        return CheckResult(name, "E1", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    orig_export = orig_res.steps[3]
    solve_hash = str(orig_export.get("solve_hash", ""))
    orig_out_path = Path(orig_export.get("path", str(cache_dir / "orig-volume.vtu")))
    if not orig_out_path.is_absolute():
        orig_out_path = (case_dir / orig_out_path).resolve()

    if not orig_out_path.is_file() or orig_out_path.stat().st_size < 1000:
        msg = f"Setup orig-volume.vtu missing or unexpectedly small: {orig_out_path}"
        return CheckResult(name, "E1", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    try:
        orig_vtu_info = parse_vtu_summary(orig_out_path)
    except Exception as exc:
        msg = f"Setup orig-volume.vtu is not valid VTK XML: {exc}"
        return CheckResult(name, "E1", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    cached_vtu = find_cached_volume_vtu(cache_dir, solve_hash)
    if cached_vtu is None:
        msg = f"Could not locate cached volume VTU under {cache_dir} for solve_hash={solve_hash!r}"
        return CheckResult(name, "E1", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    orig_cache_size = cached_vtu.stat().st_size
    orig_cache_sha = sha256_file(cached_vtu)

    # Step B: tamper with the disposable cached volume file
    tampered_sha: str
    if tamper_kind == "truncate":
        cached_vtu.write_bytes(b"")
        tampered_sha = sha256_file(cached_vtu)
    elif tamper_kind == "substitute_same_length":
        header = (
            b'<?xml version="1.0"?>\n<!-- '
            + SENTINEL_BYTES
            + b' -->\n<VTKFile type="UnstructuredGrid"><UnstructuredGrid><!-- '
        )
        trailer = b" --></UnstructuredGrid></VTKFile>\n"
        pad_len = max(0, orig_cache_size - len(header) - len(trailer))
        payload = header + (b"X" * pad_len) + trailer
        if len(payload) > orig_cache_size:
            payload = payload[:orig_cache_size]
        cached_vtu.write_bytes(payload)
        tampered_sha = sha256_file(cached_vtu)
    else:
        raise ValueError(f"Unknown tamper_kind: {tamper_kind}")

    # Step C: run saved damaged.input.json against the tampered disposable cache
    dmg_res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=evidence_dir / "damaged.input.json",
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
        json_out_name="damaged_result.json",
    )

    dmg_out_path = cache_dir / "damaged-volume.vtu"
    if dmg_res.ok and len(dmg_res.steps) >= 4:
        p = Path(dmg_res.steps[3].get("path", str(dmg_out_path)))
        dmg_out_path = p if p.is_absolute() else (case_dir / p).resolve()

    mode = "unknown"
    dmg_vtu_info: dict[str, Any] | None = None

    if not dmg_res.ok:
        # Acceptable fixed path A: clear refusal on damaged/substituted cache
        err_cmd = (dmg_res.error or {}).get("command")
        err_msg = str((dmg_res.error or {}).get("error", "")).strip()
        if err_cmd != "sim.export.vtu" or not err_msg:
            diagnostics.append(
                f"damaged.input.json failed unexpectedly outside sim.export.vtu: "
                f"rc={dmg_res.returncode}, error={dmg_res.error}, stderr={dmg_res.stderr.strip()!r}"
            )
        elif dmg_out_path.exists():
            leftover = dmg_out_path.read_bytes()
            if len(leftover) == 0 or SENTINEL_BYTES in leftover:
                diagnostics.append(
                    f"sim.export.vtu refused, but left corrupted/empty output file at {dmg_out_path} ({len(leftover)} bytes)"
                )
            else:
                mode = f"rejected_{tamper_kind}"
        else:
            mode = f"rejected_{tamper_kind}"
    else:
        # Must NOT have silently copied the empty or substituted payload!
        reported_bytes = dmg_res.steps[3].get("bytes") if len(dmg_res.steps) >= 4 else None
        if not dmg_out_path.is_file():
            diagnostics.append(
                f"sim.export.vtu reported success (bytes={reported_bytes!r}) but {dmg_out_path} does not exist"
            )
        else:
            out_bytes = dmg_out_path.read_bytes()
            out_sha = hashlib.sha256(out_bytes).hexdigest()
            if len(out_bytes) == 0 or reported_bytes == 0:
                diagnostics.append(
                    f"sim.export.vtu silently succeeded with 0 bytes after {tamper_kind} of cached {cached_vtu.name} "
                    f"(original valid size was {orig_cache_size} bytes)"
                )
            elif SENTINEL_BYTES in out_bytes or out_sha == tampered_sha:
                diagnostics.append(
                    f"sim.export.vtu silently copied the substituted bogus cache file ({len(out_bytes)} bytes, "
                    f"matching tampered sha256={tampered_sha[:12]}...) without content verification"
                )
            else:
                try:
                    dmg_vtu_info = parse_vtu_summary(dmg_out_path)
                    if dmg_vtu_info["num_points"] <= 0 or dmg_vtu_info["num_cells"] <= 0:
                        diagnostics.append(
                            f"Rebuilt volume VTU has empty mesh (points={dmg_vtu_info['num_points']}, cells={dmg_vtu_info['num_cells']})"
                        )
                    else:
                        mode = f"rebuilt_valid_after_{tamper_kind}"
                except Exception as exc:
                    diagnostics.append(f"Exported volume VTU after {tamper_kind} is invalid XML: {exc}")

    passed = not diagnostics
    if passed and mode.startswith("rejected_"):
        summary = f"refused {tamper_kind} cached volume mesh: {(dmg_res.error or {}).get('error')!r}"
    elif passed and mode.startswith("rebuilt_"):
        summary = (
            f"detected {tamper_kind} cached volume mesh and rebuilt valid VTU "
            f"({dmg_vtu_info['bytes']} bytes, {dmg_vtu_info['num_points']} pts, {dmg_vtu_info['num_cells']} cells)"
        )
    else:
        summary = diagnostics[0]

    return CheckResult(
        name=name,
        issue_ref="E1",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={
            "tamper_kind": tamper_kind,
            "mode": mode,
            "solve_hash": solve_hash,
            "cached_vtu_path": str(cached_vtu),
            "orig_cache_bytes": orig_cache_size,
            "orig_cache_sha256": orig_cache_sha,
            "orig_vtu_points_cells": [orig_vtu_info["num_points"], orig_vtu_info["num_cells"]],
            "tampered_sha256": tampered_sha,
            "damaged_returncode": dmg_res.returncode,
            "damaged_error": dmg_res.error,
            "damaged_export_step": dmg_res.steps[3] if len(dmg_res.steps) >= 4 else None,
        },
        elapsed_s=time.monotonic() - t0,
    )


def check_same_name_default_exports_e2(
    cli_path: Path,
    solver_path: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    t0 = time.monotonic()
    case_dir = run_dir / "09_same_name_default_exports"
    cache_dir = case_dir / "scratch"
    cache_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    def make_design_script(body_name: str, study_name: str, length: float, width: float, force_x: float) -> list[dict[str, Any]]:
        return [
            {
                "command": "solid.box",
                "params": {
                    "length": length,
                    "width": width,
                    "height": width,
                    "corner": [0, 0, 0],
                    "body_name": body_name,
                },
            },
            {
                "command": "sim.study.create",
                "params": {
                    "id": "bar",
                    "name": study_name,
                    "body": body_name,
                    "constraints": [
                        {"kind": "fixed", "name": "Root", "face_names": ["F1:-x"]}
                    ],
                    "loads": [
                        {
                            "kind": "force_on_faces",
                            "name": "Pull",
                            "face_names": ["F1:+x"],
                            "force_n": [force_x, 0.0, 0.0],
                        }
                    ],
                    "material": {
                        "name": "Steel",
                        "young_pa": 200_000_000_000.0,
                        "poisson": 0.3,
                        "density_kg_m3": 7850.0,
                        "yield_pa": 250_000_000.0,
                    },
                    "mesh": {
                        "target_size_m": 0.008,
                        "quadratic": True,
                        "max_tets": 80000,
                    },
                },
            },
            {
                "command": "sim.report.html",
                "params": {
                    "study_id": "bar",
                    "cache_dir": "./scratch",
                },
            },
            {
                "command": "sim.export.vtu",
                "params": {
                    "study_id": "bar",
                    "cache_dir": "./scratch",
                },
            },
        ]

    script_a = case_dir / "design_a.input.json"
    script_b = case_dir / "design_b.input.json"
    script_a.write_text(json.dumps(make_design_script("DesignABar", "Design A Bar", 50.0, 10.0, 1000.0), indent=2), encoding="utf-8")
    script_b.write_text(json.dumps(make_design_script("DesignBBar", "Design B Bar", 80.0, 12.0, 2500.0), indent=2), encoding="utf-8")

    res_a = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=script_a,
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
        json_out_name="result_a.json",
    )
    if not res_a.ok or len(res_a.steps) < 4:
        msg = f"Design A default export failed (rc={res_a.returncode}, error={res_a.error}, stderr={res_a.stderr.strip()!r})"
        return CheckResult("same_name_default_exports", "E2", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    html_a_step, vtu_a_step = res_a.steps[2], res_a.steps[3]
    html_a_path = Path(html_a_step["path"])
    vtu_a_path = Path(vtu_a_step["path"])
    if not html_a_path.is_absolute():
        html_a_path = (case_dir / html_a_path).resolve()
    if not vtu_a_path.is_absolute():
        vtu_a_path = (case_dir / vtu_a_path).resolve()

    if not html_a_path.is_file() or not vtu_a_path.is_file():
        msg = f"Design A default outputs missing: html={html_a_path.is_file()}, vtu={vtu_a_path.is_file()}"
        return CheckResult("same_name_default_exports", "E2", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    html_a_sha_before = sha256_file(html_a_path)
    vtu_a_sha_before = sha256_file(vtu_a_path)
    html_a_text_before = html_a_path.read_text(encoding="utf-8", errors="replace")
    if "Design A Bar" not in html_a_text_before:
        diagnostics.append(f"Design A HTML report at {html_a_path} does not contain 'Design A Bar'")

    res_b = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=script_b,
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
        json_out_name="result_b.json",
    )
    if not res_b.ok or len(res_b.steps) < 4:
        msg = f"Design B default export failed (rc={res_b.returncode}, error={res_b.error}, stderr={res_b.stderr.strip()!r})"
        return CheckResult("same_name_default_exports", "E2", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    html_b_step, vtu_b_step = res_b.steps[2], res_b.steps[3]
    html_b_path = Path(html_b_step["path"])
    vtu_b_path = Path(vtu_b_step["path"])
    if not html_b_path.is_absolute():
        html_b_path = (case_dir / html_b_path).resolve()
    if not vtu_b_path.is_absolute():
        vtu_b_path = (case_dir / vtu_b_path).resolve()

    if html_a_step.get("solve_hash") == html_b_step.get("solve_hash"):
        diagnostics.append("Sanity check failed: Design A and Design B produced the same solve_hash")

    # HTML default path collision / overwrite check
    if html_a_path.resolve() == html_b_path.resolve():
        diagnostics.append(
            f"Default HTML export path collided for two distinct designs sharing study_id='bar': {html_a_path}"
        )
    if not html_a_path.is_file():
        diagnostics.append(f"Design A HTML report disappeared after Design B export: {html_a_path}")
    else:
        html_a_sha_after = sha256_file(html_a_path)
        if html_a_sha_after != html_a_sha_before:
            diagnostics.append(
                f"Design A HTML report at {html_a_path} was OVERWRITTEN by Design B "
                f"(sha256 {html_a_sha_before[:12]} -> {html_a_sha_after[:12]})"
            )
    if not html_b_path.is_file() or "Design B Bar" not in html_b_path.read_text(encoding="utf-8", errors="replace"):
        diagnostics.append(f"Design B HTML report missing or lacks 'Design B Bar': {html_b_path}")

    # VTU default path collision / overwrite check
    if vtu_a_path.resolve() == vtu_b_path.resolve():
        diagnostics.append(
            f"Default VTU export path collided for two distinct designs sharing study_id='bar': {vtu_a_path}"
        )
    if not vtu_a_path.is_file():
        diagnostics.append(f"Design A VTU export disappeared after Design B export: {vtu_a_path}")
    else:
        vtu_a_sha_after = sha256_file(vtu_a_path)
        if vtu_a_sha_after != vtu_a_sha_before:
            diagnostics.append(
                f"Design A VTU export at {vtu_a_path} was OVERWRITTEN by Design B "
                f"(sha256 {vtu_a_sha_before[:12]} -> {vtu_a_sha_after[:12]})"
            )
    if not vtu_b_path.is_file():
        diagnostics.append(f"Design B VTU export missing: {vtu_b_path}")
    else:
        try:
            parse_vtu_summary(vtu_b_path)
        except Exception as exc:
            diagnostics.append(f"Design B VTU export at {vtu_b_path} is invalid XML: {exc}")

    passed = not diagnostics
    summary = (
        f"same-name study_id='bar' exported to distinct non-overwriting HTML ({html_a_path.name} vs {html_b_path.name}) "
        f"and VTU ({vtu_a_path.name} vs {vtu_b_path.name})"
        if passed
        else diagnostics[0]
    )
    return CheckResult(
        name="same_name_default_exports",
        issue_ref="E2",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={
            "design_a_solve_hash": html_a_step.get("solve_hash"),
            "design_b_solve_hash": html_b_step.get("solve_hash"),
            "html_a_path": str(html_a_path),
            "html_b_path": str(html_b_path),
            "vtu_a_path": str(vtu_a_path),
            "vtu_b_path": str(vtu_b_path),
        },
        elapsed_s=time.monotonic() - t0,
    )


def _cli_error_text(res: CliRunResult) -> str:
    parts: list[str] = []
    if isinstance(res.error, dict):
        cmd = res.error.get("command")
        msg = res.error.get("error")
        if cmd:
            parts.append(f"command={cmd}")
        if msg:
            parts.append(str(msg))
    if res.stderr.strip():
        parts.append(res.stderr.strip())
    return " | ".join(parts)


def _parse_html_report(html_path: Path) -> tuple[HtmlReportParser | None, str | None]:
    if not html_path.is_file():
        return None, f"Expected HTML report at {html_path}, file missing"
    parser = HtmlReportParser()
    parser.feed(html_path.read_text(encoding="utf-8", errors="replace"))
    return parser, None


def _html_results_row(parser: HtmlReportParser, label_lower: str) -> str | None:
    for tbl in parser.tables:
        if tbl["section"].lower() == "results":
            for row in tbl["rows"]:
                if len(row) >= 2 and row[0][0] == "th" and row[0][1].lower() == label_lower:
                    return row[1][1]
    return None


def _html_table_by_id_or_section(
    parser: HtmlReportParser, table_id: str | None = None, section_lower: str | None = None
) -> dict[str, Any] | None:
    for tbl in parser.tables:
        if table_id and tbl["id"] == table_id:
            return tbl
        if section_lower and tbl["section"].lower() == section_lower:
            return tbl
    return None


def _check_drop_html(
    case_dir: Path, html_step: dict[str, Any], solve: dict[str, Any], diagnostics: list[str]
) -> dict[str, Any]:
    path = case_dir / (html_step.get("path") or "")
    label = path.name
    summary = solve.get("summary") or {}
    raw_sf = summary.get("min_safety_factor")
    _check_assessment(label, html_step, "diagnostic", raw_sf, diagnostics)
    if html_step.get("safety_factor_withheld") is not True:
        diagnostics.append(f"{label}: sim.report.html must withhold the impact verdict")
    if not html_step.get("solve_hash") or html_step["solve_hash"] != (solve.get("staleness") or {}).get("solve_hash"):
        diagnostics.append(f"{label}: report does not identify the requested solve")
    parser, error = _parse_html_report(path)
    if parser is None:
        diagnostics.append(error or f"{label}: could not parse HTML")
        return {}

    assessment = html_step.get("safety_assessment")
    reason = assessment.get("reason") if isinstance(assessment, dict) else None
    headlines = [text for key, classes, text in parser.banners if key == "drop-summary" and "warn" in classes.split()]
    if headlines != [f"Impact safety — Diagnostic {reason} Impact verdict WITHHELD."]:
        diagnostics.append(f"{label}: expected diagnostic impact warning explicitly withholding verdict, got {headlines!r}")
    for _, classes, text in parser.banners:
        if "ok" in classes.split() or re.search(r"\b(pass(?:ed|es)?|safe)\b", text, re.I):
            diagnostics.append(f"{label}: unexpected passing banner {text!r}")
    for table in parser.tables:
        for row in table["rows"]:
            if len(row) >= 2 and row[0][0] == "th":
                header = row[0][1].lower()
                if header != "diagnostic safety factor" and re.search(r"\b(safety factor|sf)\b", header):
                    diagnostics.append(f"{label}: unexpected {header} headline {row[1][1]!r}")

    drop = _html_table_by_id_or_section(parser, table_id="drop-results")
    if not drop:
        diagnostics.append(f"{label}: missing Drop Test Results table")
        return {}
    cells = {row[0][1]: row[1][1] for row in drop["rows"] if len(row) == 2 and row[0][0] == "th"}
    if cells.get("Safety status") != "Diagnostic" or cells.get("Safety assessment reason") != reason:
        diagnostics.append(f"{label}: safety status or reason disagrees with sim.report.html")
    energy = (summary.get("drop_test") or {}).get("energy_balance_rel")
    if not isinstance(energy, (float, int)) or not math.isfinite(energy) or energy < 0:
        diagnostics.append(f"{label}: invalid energy balance error {energy!r}")
    else:
        energy_status = "Within 5% limit" if energy <= 0.05 else "Above 5% limit"
        if cells.get("Time stepping (energy balance)") != energy_status or cells.get("Energy balance error") != f"{energy:.1%}":
            diagnostics.append(f"{label}: expected separate energy balance {energy:.1%} ({energy_status})")

    # fmt_sig rounds these MPa and SF values to four decimal places.
    def check_cell(field: str, cell: str, expected: Any, suffix: str = "") -> None:
        value = parse_leading_float(cell)
        if (
            not _positive_number(expected)
            or value is None
            or abs(value - expected) > 0.00005001
            or not re.fullmatch(r"[0-9]+(?:\.[0-9]+)?" + re.escape(suffix), cell)
        ):
            diagnostics.append(f"{label}: {field}={cell!r}, expected {expected!r}{suffix}")

    peak = summary.get("max_von_mises_pa")
    peak_cell = cells.get("Peak von Mises stress", "")
    sf_cell = cells.get("Diagnostic safety factor", "")
    check_cell("Peak von Mises stress", peak_cell, peak / 1e6 if _positive_number(peak) else None, " MPa")
    check_cell("Diagnostic safety factor", sf_cell, raw_sf)
    if (parse_leading_float(sf_cell) or 0) >= 1:
        diagnostics.append(f"{label}: overall SF={sf_cell!r} misses BoxB yield")

    body_table = _html_table_by_id_or_section(parser, table_id="body-table")
    if not body_table or len(body_table["rows"]) < 3:
        diagnostics.append(f"{label}: missing Bodies table or body rows")
        return {}
    headers = [cell[1] for cell in body_table["rows"][0]]
    sf_headers = [hdr for hdr in headers if "sf" in hdr.lower() or "safety" in hdr.lower()]
    if sf_headers != ["Diagnostic Min SF"]:
        diagnostics.append(f"{label}: expected a diagnostic-only SF column, got {sf_headers!r}")
    rows = {row[0][1]: dict(zip(headers, (cell[1] for cell in row))) for row in body_table["rows"][1:] if row}
    bodies = {body.get("id"): body for body in summary.get("body_summaries") or []}
    details = {"html_headline_sf": None, "html_banners": headlines, "html_peak_vm": peak_cell, "html_diagnostic_sf": sf_cell}
    for name in ("BoxA", "BoxB"):
        row = rows.get(name, {})
        body = bodies.get(name, {})
        stress = body.get("max_von_mises_pa")
        vm_cell = row.get("Peak Stress", "")
        body_sf_cell = row.get("Diagnostic Min SF", "")
        check_cell(f"{name} Peak Stress", vm_cell, stress / 1e6 if _positive_number(stress) else None, " MPa")
        check_cell(f"{name} Diagnostic Min SF", body_sf_cell, body.get("min_safety_factor"), " (diagnostic only)")
        if name == "BoxB" and ((parse_leading_float(vm_cell) or 0) < 30 or (parse_leading_float(body_sf_cell) or 0) >= 1):
            diagnostics.append(f"{label}: BoxB must retain adverse stress and factor, got {vm_cell!r}, {body_sf_cell!r}")
        details[f"html_{name.lower()}_vm"] = vm_cell
        details[f"html_{name.lower()}_sf"] = body_sf_cell
    return details


def check_v4_b1_drop_staggered(
    cli_path: Path,
    solver_path: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    """v4/B1: Staggered multi-body drop must preserve every body's peak across duration extension."""
    t0 = time.monotonic()
    case_dir = run_dir / "10_v4_b1_drop_staggered"
    cache_dir = case_dir / "scratch"
    cache_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    def drop_bodies() -> list[dict[str, Any]]:
        return [
            {
                "key": {"definition": "BoxA", "occurrence_path": []},
                "label": "BoxA",
                "use_cad_material": False,
                "material": {
                    "name": "Steel",
                    "young_pa": 200e9,
                    "poisson": 0.3,
                    "density_kg_m3": 7850.0,
                    "yield_pa": 250e6,
                },
            },
            {
                "key": {"definition": "BoxB", "occurrence_path": []},
                "label": "BoxB",
                "use_cad_material": False,
                "material": {
                    "name": "WeakAl",
                    "young_pa": 70e9,
                    "poisson": 0.33,
                    "density_kg_m3": 2700.0,
                    "yield_pa": 30e6,
                },
            },
        ]

    def drop_study_step(study_id: str, name: str, duration_s: float) -> dict[str, Any]:
        return {
            "command": "sim.study.create",
            "params": {
                "id": study_id,
                "name": name,
                "bodies": drop_bodies(),
                "analysis": {
                    "kind": "drop_test",
                    "drop_height_m": 1.0,
                    "initial_velocity_m_s": [0.0, 0.0, 0.0],
                    "velocity_mode": "add_to_drop_height",
                    "floor_normal": [0.0, 0.0, 1.0],
                    "floor_offset_m": 0.00003,
                    "floor_friction": 0.0,
                    "duration_s": duration_s,
                    "frames": 6,
                },
                "mesh": {"target_size_m": 0.01, "quadratic": False},
            },
        }

    geom_steps = [
        {
            "command": "solid.box",
            "params": {"length": 20.0, "width": 20.0, "height": 20.0, "corner": [0.0, 0.0, 0.0], "body_name": "BoxA"},
        },
        {
            "command": "solid.box",
            "params": {"length": 20.0, "width": 20.0, "height": 20.0, "corner": [40.0, 0.0, 0.58], "body_name": "BoxB"},
        },
    ]

    fresh_script = geom_steps + [
        drop_study_step("drop_short", "Multi-body staggered drop short control", 0.0005),
        {"command": "sim.solve", "params": {"study_id": "drop_short", "wait": True}},
        drop_study_step("drop_long", "Multi-body staggered drop extended duration", 0.05),
        {"command": "sim.solve", "params": {"study_id": "drop_long", "wait": True}},
        {
            "command": "sim.report.html",
            "params": {"study_id": "drop_long", "out_path": "./scratch/drop_long.html", "wait": True},
        },
    ]

    res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=None,
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=max(timeout_s, 240.0),
        stdin_payload=json.dumps(fresh_script),
        json_out_name="fresh_result.json",
    )
    if not res.ok or len(res.steps) < 7:
        msg = f"staggered drop script failed (rc={res.returncode}, steps={len(res.steps)}, err={_cli_error_text(res)})"
        return CheckResult("v4_b1_drop_staggered", "v4/B1", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    short_step = res.steps[3]
    long_step = res.steps[5]
    html_step = res.steps[6]
    short_sum = short_step.get("summary") or {}
    long_sum = long_step.get("summary") or {}

    if short_step.get("cached") is not False:
        diagnostics.append(f"Expected fresh solve for drop_short, got cached={short_step.get('cached')!r}")
    if long_step.get("cached") is not False:
        diagnostics.append(f"Expected fresh solve for drop_long, got cached={long_step.get('cached')!r}")

    short_bodies = {str(b.get("id")): b for b in (short_sum.get("body_summaries") or [])}
    long_bodies = {str(b.get("id")): b for b in (long_sum.get("body_summaries") or [])}

    for lbl, bmap in (("drop_short", short_bodies), ("drop_long", long_bodies)):
        if "BoxA" not in bmap or "BoxB" not in bmap:
            diagnostics.append(f"{lbl}: missing BoxA/BoxB in body_summaries: {sorted(bmap)}")

    short_dt = short_sum.get("drop_test") or {}
    long_dt = long_sum.get("drop_test") or {}
    if short_dt.get("floor_contact_detected") is not True:
        diagnostics.append(f"drop_short: floor_contact_detected={short_dt.get('floor_contact_detected')!r}")
    if long_dt.get("floor_contact_detected") is not True:
        diagnostics.append(f"drop_long: floor_contact_detected={long_dt.get('floor_contact_detected')!r}")

    short_sf = short_sum.get("min_safety_factor")
    long_sf = long_sum.get("min_safety_factor")
    short_vm = short_sum.get("max_von_mises_pa")
    long_vm = long_sum.get("max_von_mises_pa")
    for label, step, bodies, raw_sf in (
        ("drop_short", short_step, short_bodies, short_sf),
        ("drop_long", long_step, long_bodies, long_sf),
    ):
        _check_assessment(label, step, "diagnostic", raw_sf, diagnostics)
        factors = [bodies.get(name, {}).get("min_safety_factor") for name in ("BoxA", "BoxB")]
        if _positive_number(raw_sf) and all(map(_positive_number, factors)) and not rel_close(raw_sf, min(factors), 1e-9):
            diagnostics.append(f"{label}: raw safety factor {raw_sf} disagrees with weakest body in {factors}")
        for name, strength in (("BoxA", 250e6), ("BoxB", 30e6)):
            stress = bodies.get(name, {}).get("max_von_mises_pa")
            sf = bodies.get(name, {}).get("min_safety_factor")
            if not (_positive_number(stress) and _positive_number(sf) and rel_close(sf, strength / stress, 1e-6)):
                diagnostics.append(f"{label}: {name} SF={sf!r} disagrees with yield={strength} Pa and peak={stress!r} Pa")

    if "BoxA" in short_bodies and "BoxB" in short_bodies and "BoxA" in long_bodies and "BoxB" in long_bodies:
        s_a_vm = short_bodies["BoxA"].get("max_von_mises_pa")
        s_b_vm = short_bodies["BoxB"].get("max_von_mises_pa")
        s_b_sf = short_bodies["BoxB"].get("min_safety_factor")
        l_a_vm = long_bodies["BoxA"].get("max_von_mises_pa")
        l_b_vm = long_bodies["BoxB"].get("max_von_mises_pa")
        l_b_sf = long_bodies["BoxB"].get("min_safety_factor")

        # Short control sanity
        if not isinstance(s_a_vm, (int, float)) or s_a_vm < 50e6:
            diagnostics.append(f"drop_short control sanity failed: BoxA max_von_mises_pa={s_a_vm!r} (expected ~215 MPa)")
        if not isinstance(s_b_vm, (int, float)) or s_b_vm < 30e6:
            diagnostics.append(f"drop_short control sanity failed: BoxB max_von_mises_pa={s_b_vm!r} (expected ~79 MPa)")
        if not isinstance(s_b_sf, (int, float)) or s_b_sf >= 1.0:
            diagnostics.append(f"drop_short control sanity failed: BoxB min_safety_factor={s_b_sf!r} (expected < 1.0)")
        if not isinstance(short_sf, (int, float)) or short_sf >= 1.0:
            diagnostics.append(f"drop_short control sanity failed: overall min_safety_factor={short_sf!r} (expected < 1.0)")

        # Duration-extension monotonicity: longer run must never lose an earlier impact peak
        if isinstance(s_a_vm, (int, float)) and isinstance(l_a_vm, (int, float)):
            if l_a_vm < s_a_vm * 0.99:
                diagnostics.append(
                    f"Extending drop duration lowered BoxA peak stress: {s_a_vm/1e6:.2f} MPa (0.5 ms) -> {l_a_vm/1e6:.2f} MPa (50 ms)"
                )
        if isinstance(s_b_vm, (int, float)) and isinstance(l_b_vm, (int, float)):
            if l_b_vm < s_b_vm * 0.99:
                diagnostics.append(
                    f"Extending drop duration missed BoxB impact peak: {s_b_vm/1e6:.2f} MPa (0.5 ms) -> {l_b_vm/1e6:.2f} MPa (50 ms)"
                )
        if not isinstance(l_b_sf, (int, float)) or l_b_sf >= 1.0:
            diagnostics.append(
                f"drop_long BoxB min_safety_factor={l_b_sf!r} >= 1.0 (missed yield; 0.5 ms control was {s_b_sf!r})"
            )
        elif isinstance(s_b_sf, (int, float)) and l_b_sf > s_b_sf * 1.01:
            diagnostics.append(
                f"Extending drop duration raised BoxB min_safety_factor: {s_b_sf:.4f} (0.5 ms) -> {l_b_sf:.4f} (50 ms)"
            )
        if not isinstance(long_sf, (int, float)) or long_sf >= 1.0:
            diagnostics.append(
                f"drop_long overall min_safety_factor={long_sf!r} >= 1.0 (false pass! 0.5 ms control was {short_sf!r})"
            )
        elif isinstance(short_sf, (int, float)) and long_sf > short_sf * 1.01:
            diagnostics.append(
                f"Extending drop duration raised overall min_safety_factor: {short_sf:.4f} (0.5 ms) -> {long_sf:.4f} (50 ms)"
            )
        if isinstance(short_vm, (int, float)) and isinstance(long_vm, (int, float)) and long_vm < short_vm * 0.99:
            diagnostics.append(
                f"Extending drop duration lowered overall max_von_mises_pa: {short_vm/1e6:.2f} -> {long_vm/1e6:.2f} MPa"
            )
        dt_peak_vm = long_dt.get("peak_von_mises_pa")
        if isinstance(dt_peak_vm, (int, float)) and isinstance(long_vm, (int, float)) and not rel_close(dt_peak_vm, long_vm, 1e-3):
            diagnostics.append(
                f"drop_long drop_test.peak_von_mises_pa ({dt_peak_vm/1e6:.2f} MPa) != summary.max_von_mises_pa ({long_vm/1e6:.2f} MPa)"
            )

    html = _check_drop_html(case_dir, html_step, long_step, diagnostics)

    # Fresh vs warm-cache parity on drop_long (cache hit is near-instant)
    cached_script = geom_steps + [
        drop_study_step("drop_long", "Multi-body staggered drop extended duration", 0.05),
        {"command": "sim.solve", "params": {"study_id": "drop_long", "wait": True}},
        {
            "command": "sim.report.html",
            "params": {"study_id": "drop_long", "out_path": "./scratch/drop_cached.html", "wait": True},
        },
    ]
    cached_res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=None,
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
        stdin_payload=json.dumps(cached_script),
        json_out_name="cached_result.json",
    )
    cached_hit: bool | None = None
    if not cached_res.ok or len(cached_res.steps) < 5:
        diagnostics.append(f"Warm-cache replay for drop_long failed: {_cli_error_text(cached_res)}")
    else:
        c_step = cached_res.steps[3]
        c_sum = c_step.get("summary") or {}
        cached_hit = c_step.get("cached")
        if cached_hit is not True:
            diagnostics.append(f"Expected warm-cache hit on drop_long replay, got cached={cached_hit!r}")
        f_hash = (long_step.get("staleness") or {}).get("solve_hash")
        c_hash = (c_step.get("staleness") or {}).get("solve_hash")
        if f_hash != c_hash:
            diagnostics.append(f"drop_long fresh vs cached solve_hash mismatch: {f_hash!r} vs {c_hash!r}")
        c_sf = c_sum.get("min_safety_factor")
        _check_assessment("drop_long cached", c_step, "diagnostic", c_sf, diagnostics)
        if not (_positive_number(long_sf) and _positive_number(c_sf) and rel_close(long_sf, c_sf, 1e-9)):
            diagnostics.append(f"drop_long fresh vs cached min_safety_factor mismatch: {long_sf} vs {c_sf}")
        if (c_sum.get("drop_test") or {}).get("floor_contact_detected") is not True:
            diagnostics.append("drop_long cached result lost floor contact")
        c_bodies = {str(b.get("id")): b for b in (c_sum.get("body_summaries") or [])}
        for name in ("BoxA", "BoxB"):
            for field in ("max_von_mises_pa", "min_safety_factor"):
                fresh = long_bodies.get(name, {}).get(field)
                cached = c_bodies.get(name, {}).get(field)
                if not (_positive_number(fresh) and _positive_number(cached) and rel_close(fresh, cached, 1e-9)):
                    diagnostics.append(f"drop_long fresh vs cached {name} {field} mismatch: {fresh} vs {cached}")
        if cached_res.steps[4].get("path") == html_step.get("path"):
            diagnostics.append("drop_long cached report did not use its own requested output path")
        cached_html = _check_drop_html(case_dir, cached_res.steps[4], c_step, diagnostics)
        if cached_html != html:
            diagnostics.append("drop_long fresh and cached HTML diagnostics differ")
        # Raw factors are checked numerically above to tolerate cache roundoff.
        assessments = [step.get("safety_assessment") for step in (long_step, html_step, c_step, cached_res.steps[4])]
        reasons = [a.get("reason") for a in assessments if isinstance(a, dict)]
        if any(reason != reasons[0] for reason in reasons):
            diagnostics.append("drop_long assessment reason changed between solve, report or cache replay")

    passed = not diagnostics
    summary = (
        f"50 ms staggered drop preserves BoxB impact ({long_bodies.get('BoxB', {}).get('max_von_mises_pa', 0.0)/1e6:.2f} MPa, "
        f"diagnostic SF={long_sf:.4f} vs 0.5 ms control SF={short_sf:.4f}), verdict withheld, HTML & warm cache match"
        if passed and isinstance(long_sf, (int, float)) and isinstance(short_sf, (int, float))
        else diagnostics[0]
    )
    return CheckResult(
        name="v4_b1_drop_staggered",
        issue_ref="v4/B1",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={
            "short_min_sf": short_sf,
            "long_min_sf": long_sf,
            "short_box_a_vm_pa": short_bodies.get("BoxA", {}).get("max_von_mises_pa"),
            "short_box_b_vm_pa": short_bodies.get("BoxB", {}).get("max_von_mises_pa"),
            "long_box_a_vm_pa": long_bodies.get("BoxA", {}).get("max_von_mises_pa"),
            "long_box_b_vm_pa": long_bodies.get("BoxB", {}).get("max_von_mises_pa"),
            "short_assessment": short_step.get("safety_assessment"),
            "long_assessment": long_step.get("safety_assessment"),
            **html,
            "warm_cache_hit": cached_hit,
        },
        elapsed_s=time.monotonic() - t0,
    )


def check_v4_a1_material_inheritance(
    cli_path: Path,
    solver_path: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    """v4/A1: Omitted assembly body material settings inherit study CAD policy and disclose fallbacks."""
    t0 = time.monotonic()
    case_dir = run_dir / "11_v4_a1_material_inheritance"
    case_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    steel_mat = {
        "name": "Structural Steel",
        "young_pa": 200e9,
        "poisson": 0.3,
        "density_kg_m3": 7850.0,
        "yield_pa": 250e6,
    }

    def make_series_bar_script(
        *, assign_aluminum: bool, body_mode: str, study_name: str, html_out: str | None = None
    ) -> list[dict[str, Any]]:
        steps: list[dict[str, Any]] = [
            {
                "command": "solid.box",
                "params": {"length": 50.0, "width": 10.0, "height": 10.0, "corner": [0.0, 0.0, 0.0], "body_name": "SteelBar"},
            },
            {
                "command": "solid.box",
                "params": {"length": 50.0, "width": 10.0, "height": 10.0, "corner": [50.0, 0.0, 0.0], "body_name": "AlBar"},
            },
        ]
        if assign_aluminum:
            steps.append(
                {"command": "material.assign", "params": {"bodies": ["SteelBar", "AlBar"], "material": "Aluminum"}}
            )

        bodies: list[dict[str, Any]] = [
            {
                "key": {"definition": "SteelBar", "occurrence_path": []},
                "label": "SteelBar",
                "mesh": {"target_size_m": 0.004, "quadratic": True, "max_tets": 80000},
            },
            {
                "key": {"definition": "AlBar", "occurrence_path": []},
                "label": "AlBar",
                "mesh": {"target_size_m": 0.005, "quadratic": True, "max_tets": 80000},
            },
        ]
        if body_mode == "explicit_cad":
            for b in bodies:
                b["use_cad_material"] = True
        elif body_mode == "explicit_steel":
            for b in bodies:
                b["use_cad_material"] = False
                b["material"] = dict(steel_mat)

        steps.append(
            {
                "command": "sim.study.create",
                "params": {
                    "id": "bar",
                    "name": study_name,
                    "bodies": bodies,
                    "constraints": [{"kind": "fixed", "name": "Wall", "face_refs": [{"body": 0, "face": "F1:-x"}]}],
                    "loads": [
                        {
                            "kind": "force_on_faces",
                            "name": "Pull",
                            "face_refs": [{"body": 1, "face": "F2:+x"}],
                            "force_n": [10000.0, 0.0, 0.0],
                        }
                    ],
                    "ties": [
                        {
                            "name": "Joint",
                            "main": [{"body": 0, "face": "F1:+x"}],
                            "secondary": [{"body": 1, "face": "F2:-x"}],
                        }
                    ],
                },
            }
        )
        steps.append({"command": "sim.solve", "params": {"study_id": "bar", "wait": True}})
        if html_out is not None:
            steps.append({"command": "sim.report.html", "params": {"study_id": "bar", "out_path": html_out, "wait": True}})
        return steps

    def run_variant(tag: str, steps: list[dict[str, Any]], cache_subdir: str, json_name: str) -> CliRunResult:
        cdir = case_dir / cache_subdir
        cdir.mkdir(parents=True, exist_ok=True)
        return run_cli(
            cli_path=cli_path,
            solver_path=solver_path,
            script_path=None,
            cwd=case_dir,
            cache_dir=cdir,
            timeout_s=timeout_s,
            stdin_payload=json.dumps(steps),
            json_out_name=json_name,
        )

    # 1) Omitted material & use_cad_material with CAD Aluminum assigned
    inh_steps = make_series_bar_script(
        assign_aluminum=True,
        body_mode="omit",
        study_name="Series Bar (inherited CAD Aluminum)",
        html_out="./scratch_inherited/inherited.html",
    )
    inh_res = run_variant("inherited", inh_steps, "scratch_inherited", "inherited_fresh.json")
    # 2) Explicit use_cad_material=true control
    exp_cad_steps = make_series_bar_script(
        assign_aluminum=True,
        body_mode="explicit_cad",
        study_name="Series Bar (explicit CAD Aluminum)",
    )
    exp_cad_res = run_variant("explicit_cad", exp_cad_steps, "scratch_explicit_cad", "explicit_cad.json")
    # 3) Explicit use_cad_material=false override control (must stay Steel despite CAD Aluminum)
    exp_steel_steps = make_series_bar_script(
        assign_aluminum=True,
        body_mode="explicit_steel",
        study_name="Series Bar (explicit Steel override)",
    )
    exp_steel_res = run_variant("explicit_steel", exp_steel_steps, "scratch_explicit_steel", "explicit_steel.json")
    # 4) Omitted material & use_cad_material with NO CAD material assigned (must disclose fallback)
    fb_steps = make_series_bar_script(
        assign_aluminum=False,
        body_mode="omit",
        study_name="Series Bar (omitted, no CAD material fallback)",
        html_out="./scratch_fallback/fallback.html",
    )
    fb_res = run_variant("fallback", fb_steps, "scratch_fallback", "fallback_fresh.json")

    for lbl, r, min_steps in (
        ("inherited_cad_al", inh_res, 6),
        ("explicit_cad_al", exp_cad_res, 5),
        ("explicit_override_steel", exp_steel_res, 5),
        ("omitted_no_cad_fallback", fb_res, 5),
    ):
        if not r.ok or len(r.steps) < min_steps:
            diagnostics.append(f"{lbl} failed (rc={r.returncode}, steps={len(r.steps)}, err={_cli_error_text(r)})")

    if diagnostics:
        return CheckResult(
            "v4_a1_material_inheritance", "v4/A1", False, diagnostics[0], diagnostics, elapsed_s=time.monotonic() - t0
        )

    inh_solve = inh_res.steps[4]
    inh_html_step = inh_res.steps[5]
    exp_cad_solve = exp_cad_res.steps[4]
    exp_steel_solve = exp_steel_res.steps[4]
    fb_solve = fb_res.steps[3]
    fb_html_step = fb_res.steps[4]

    inh_sum = inh_solve.get("summary") or {}
    exp_cad_sum = exp_cad_solve.get("summary") or {}
    exp_steel_sum = exp_steel_solve.get("summary") or {}
    fb_sum = fb_solve.get("summary") or {}

    inh_disp = inh_sum.get("max_displacement_m")
    exp_cad_disp = exp_cad_sum.get("max_displacement_m")
    exp_steel_disp = exp_steel_sum.get("max_displacement_m")
    fb_disp = fb_sum.get("max_displacement_m")
    inh_sf = inh_sum.get("min_safety_factor")
    exp_cad_sf = exp_cad_sum.get("min_safety_factor")

    if inh_solve.get("cached") is not False:
        diagnostics.append(f"inherited_cad_al expected fresh solve, got cached={inh_solve.get('cached')!r}")
    if fb_solve.get("cached") is not False:
        diagnostics.append(f"omitted_no_cad_fallback expected fresh solve, got cached={fb_solve.get('cached')!r}")

    # Control sanity
    if not isinstance(exp_cad_disp, (int, float)) or not (0.12e-3 <= exp_cad_disp <= 0.17e-3):
        diagnostics.append(f"explicit_cad_al control sanity failed: max_displacement_m={exp_cad_disp!r} (expected ~0.1446 mm)")
    if not isinstance(exp_steel_disp, (int, float)) or not (0.04e-3 <= exp_steel_disp <= 0.06e-3):
        diagnostics.append(
            f"explicit_override_steel control failed: explicit use_cad_material=false gave max_displacement_m={exp_steel_disp!r} (expected ~0.0498 mm)"
        )

    # Core A1 check: omitted body settings must inherit study CAD policy and match explicit_cad_al
    if isinstance(inh_disp, (int, float)) and isinstance(exp_cad_disp, (int, float)):
        if not rel_close(inh_disp, exp_cad_disp, 1e-3):
            extra = ""
            if isinstance(exp_steel_disp, (int, float)) and rel_close(inh_disp, exp_steel_disp, 0.02):
                extra = " (silently solved as Structural Steel instead of assigned CAD Aluminum!)"
            diagnostics.append(
                f"inherited_cad_al max_displacement_m={inh_disp*1e3:.4f} mm != explicit CAD Aluminum "
                f"{exp_cad_disp*1e3:.4f} mm{extra}"
            )
    if isinstance(inh_sf, (int, float)) and isinstance(exp_cad_sf, (int, float)) and not rel_close(inh_sf, exp_cad_sf, 1e-3):
        diagnostics.append(
            f"inherited_cad_al min_safety_factor={inh_sf:.4f} != explicit CAD Aluminum {exp_cad_sf:.4f}"
        )

    # HTML report truthfulness for inherited_cad_al
    inh_html_path = Path(inh_html_step.get("path", str(case_dir / "scratch_inherited" / "inherited.html")))
    if not inh_html_path.is_absolute():
        inh_html_path = (case_dir / inh_html_path).resolve()
    inh_parser, inh_html_err = _parse_html_report(inh_html_path)
    html_mat_rows: dict[str, str] = {}
    if inh_html_err or inh_parser is None:
        diagnostics.append(inh_html_err or "Failed to parse inherited.html")
    else:
        mtbl = _html_table_by_id_or_section(inh_parser, table_id="material-table", section_lower="material")
        if mtbl is None or len(mtbl["rows"]) < 2:
            diagnostics.append("inherited.html missing Material table")
        else:
            for row in mtbl["rows"][1:]:
                if len(row) >= 4:
                    body_id = row[0][1]
                    mat_name = row[1][1]
                    young_cell = row[3][1]
                    html_mat_rows[body_id] = f"{mat_name} ({young_cell})"
                    if "aluminum" not in mat_name.lower() or "steel" in mat_name.lower():
                        diagnostics.append(
                            f"inherited.html Material table reports {body_id} as {mat_name!r} ({young_cell!r}), expected Aluminum"
                        )
            for req_body in ("SteelBar", "AlBar"):
                if req_body not in html_mat_rows:
                    diagnostics.append(f"inherited.html Material table missing row for {req_body}")

        btbl = _html_table_by_id_or_section(inh_parser, table_id="body-table", section_lower="bodies")
        if btbl is not None and len(btbl["rows"]) >= 2:
            hdrs = [c[1].lower() for c in btbl["rows"][0]]
            idx_mat = next((i for i, h in enumerate(hdrs) if "material" in h), None)
            if idx_mat is not None:
                for row in btbl["rows"][1:]:
                    if row and idx_mat < len(row):
                        b_mat = row[idx_mat][1]
                        if "aluminum" not in b_mat.lower() or "steel" in b_mat.lower():
                            diagnostics.append(
                                f"inherited.html Bodies table reports {row[0][1]} material as {b_mat!r}, expected Aluminum"
                            )

        disp_cell = _html_results_row(inh_parser, "maximum displacement")
        if disp_cell is not None and isinstance(inh_disp, (int, float)):
            disp_mm = parse_leading_float(disp_cell)
            if disp_mm is None or not rel_close(disp_mm, inh_disp * 1e3, 0.02):
                diagnostics.append(
                    f"inherited.html Maximum displacement ({disp_cell!r}) disagrees with JSON ({inh_disp*1e3:.4f} mm)"
                )

    # Fallback disclosure when no CAD material is assigned
    if isinstance(fb_disp, (int, float)) and isinstance(exp_steel_disp, (int, float)) and not rel_close(fb_disp, exp_steel_disp, 1e-3):
        diagnostics.append(
            f"omitted_no_cad_fallback max_displacement_m={fb_disp*1e3:.4f} mm != Steel fallback {exp_steel_disp*1e3:.4f} mm"
        )
    fb_warnings = [str(w) for w in (fb_sum.get("warnings") or [])]

    def has_fallback_warning(warnings_list: list[str], body_id: str) -> bool:
        bl = body_id.lower()
        return any(
            bl in w.lower() and ("fallback" in w.lower() or "no cad material" in w.lower() or "default" in w.lower())
            for w in warnings_list
        )

    for body_id in ("SteelBar", "AlBar"):
        if not has_fallback_warning(fb_warnings, body_id):
            diagnostics.append(
                f"omitted_no_cad_fallback silently fell back to Steel for {body_id} with no fallback warning (warnings={fb_warnings!r})"
            )

    fb_html_path = Path(fb_html_step.get("path", str(case_dir / "scratch_fallback" / "fallback.html")))
    if not fb_html_path.is_absolute():
        fb_html_path = (case_dir / fb_html_path).resolve()
    fb_parser, fb_html_err = _parse_html_report(fb_html_path)
    if fb_html_err or fb_parser is None:
        diagnostics.append(fb_html_err or "Failed to parse fallback.html")
    else:
        fb_html_warn_items = [text for sec, text in fb_parser.list_items if "warning" in sec.lower()]
        fb_mtbl = _html_table_by_id_or_section(fb_parser, table_id="material-table", section_lower="material")
        fb_html_haystack = " ".join(fb_html_warn_items)
        if fb_mtbl is not None:
            fb_html_haystack += " " + " ".join(c[1] for row in fb_mtbl["rows"] for c in row)
        if "fallback" not in fb_html_haystack.lower() and "no cad material" not in fb_html_haystack.lower():
            diagnostics.append(
                f"fallback.html does not disclose fallback material use in Warnings or Material table (warnings={fb_html_warn_items!r})"
            )

    # Fresh vs warm-cache parity on both inherited_cad_al and omitted_no_cad_fallback
    inh_cached_res = run_variant(
        "inherited_cached",
        make_series_bar_script(assign_aluminum=True, body_mode="omit", study_name="Series Bar (inherited CAD Aluminum)"),
        "scratch_inherited",
        "inherited_cached.json",
    )
    inh_warm_hit: bool | None = None
    if not inh_cached_res.ok or len(inh_cached_res.steps) < 5:
        diagnostics.append(f"inherited_cad_al warm-cache replay failed: {_cli_error_text(inh_cached_res)}")
    else:
        c_step = inh_cached_res.steps[4]
        c_sum = c_step.get("summary") or {}
        inh_warm_hit = c_step.get("cached")
        if inh_warm_hit is not True:
            diagnostics.append(f"inherited_cad_al warm-cache replay expected cached=True, got {inh_warm_hit!r}")
        if (inh_solve.get("staleness") or {}).get("solve_hash") != (c_step.get("staleness") or {}).get("solve_hash"):
            diagnostics.append("inherited_cad_al fresh vs cached solve_hash mismatch")
        if isinstance(inh_disp, (int, float)) and isinstance(c_sum.get("max_displacement_m"), (int, float)):
            if not rel_close(inh_disp, c_sum["max_displacement_m"], 1e-9):
                diagnostics.append("inherited_cad_al fresh vs cached max_displacement_m mismatch")

    fb_cached_res = run_variant(
        "fallback_cached",
        make_series_bar_script(assign_aluminum=False, body_mode="omit", study_name="Series Bar (omitted, no CAD material fallback)"),
        "scratch_fallback",
        "fallback_cached.json",
    )
    fb_warm_hit: bool | None = None
    if not fb_cached_res.ok or len(fb_cached_res.steps) < 4:
        diagnostics.append(f"omitted_no_cad_fallback warm-cache replay failed: {_cli_error_text(fb_cached_res)}")
    else:
        fc_step = fb_cached_res.steps[3]
        fc_sum = fc_step.get("summary") or {}
        fb_warm_hit = fc_step.get("cached")
        if fb_warm_hit is not True:
            diagnostics.append(f"omitted_no_cad_fallback warm-cache replay expected cached=True, got {fb_warm_hit!r}")
        fc_warnings = [str(w) for w in (fc_sum.get("warnings") or [])]
        for body_id in ("SteelBar", "AlBar"):
            if not has_fallback_warning(fc_warnings, body_id):
                diagnostics.append(
                    f"omitted_no_cad_fallback warm-cache solve dropped fallback warning for {body_id} (warnings={fc_warnings!r})"
                )

    passed = not diagnostics
    summary = (
        f"omitted assembly material inherited CAD Aluminum ({inh_disp*1e3:.4f} mm == explicit {exp_cad_disp*1e3:.4f} mm; "
        f"explicit Steel override={exp_steel_disp*1e3:.4f} mm), HTML & fallback warnings & warm cache verified"
        if passed
        and isinstance(inh_disp, (int, float))
        and isinstance(exp_cad_disp, (int, float))
        and isinstance(exp_steel_disp, (int, float))
        else diagnostics[0]
    )
    return CheckResult(
        name="v4_a1_material_inheritance",
        issue_ref="v4/A1",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={
            "inherited_disp_m": inh_disp,
            "explicit_cad_disp_m": exp_cad_disp,
            "explicit_steel_disp_m": exp_steel_disp,
            "fallback_disp_m": fb_disp,
            "inherited_sf": inh_sf,
            "explicit_cad_sf": exp_cad_sf,
            "html_material_rows": html_mat_rows,
            "fallback_warnings": fb_warnings,
            "inherited_warm_cache_hit": inh_warm_hit,
            "fallback_warm_cache_hit": fb_warm_hit,
        },
        elapsed_s=time.monotonic() - t0,
    )


def check_v4_b2_shell_opposite_skin(
    cli_path: Path,
    solver_path: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    """v4/B2: Opposite-skin tangential forces on offset shells must preserve transfer moments and bending sign."""
    t0 = time.monotonic()
    case_dir = run_dir / "12_v4_b2_shell_opposite_skin"
    cache_dir = case_dir / "scratch"
    cache_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    def shell_study(study_id: str, shell_face: str, loads: list[dict[str, Any]]) -> list[dict[str, Any]]:
        return [
            {
                "command": "sim.study.create",
                "params": {
                    "id": study_id,
                    "name": study_id,
                    "body": "Body1",
                    "use_cad_material": False,
                    "material": {
                        "name": "Steel0",
                        "young_pa": 200e9,
                        "poisson": 0.0,
                        "density_kg_m3": 7850.0,
                        "yield_pa": 250e6,
                    },
                    "mesh": {"target_size_m": 0.005, "quadratic": True, "max_tets": 100000},
                    "shell": {"face_names": [shell_face], "thickness_m": 0.001, "offset": 0.5},
                    "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F1:-x"]}],
                    "loads": loads,
                },
            },
            {"command": "sim.solve", "params": {"study_id": study_id, "wait": True}},
            {
                "command": "sim.export.vtu",
                "params": {"study_id": study_id, "out_path": f"./scratch/{study_id}.vtu", "wait": True},
            },
        ]

    box_step = {
        "command": "solid.box",
        "params": {"corner": [0.0, 0.0, 0.0], "length": 100.0, "width": 20.0, "height": 1.0},
    }
    cases_spec = [
        (
            "top_skin_off05",
            "F1:+z",
            [{"kind": "force_on_faces", "name": "TopShear", "face_names": ["F1:+z"], "force_n": [1000.0, 0.0, 0.0]}],
        ),
        (
            "opp_skin_off05",
            "F1:+z",
            [{"kind": "force_on_faces", "name": "BotShear", "face_names": ["F1:-z"], "force_n": [1000.0, 0.0, 0.0]}],
        ),
        (
            "sym_skins_off05",
            "F1:+z",
            [
                {"kind": "force_on_faces", "name": "TopShear", "face_names": ["F1:+z"], "force_n": [500.0, 0.0, 0.0]},
                {"kind": "force_on_faces", "name": "BotShear", "face_names": ["F1:-z"], "force_n": [500.0, 0.0, 0.0]},
            ],
        ),
        (
            "couple_skins_off05",
            "F1:+z",
            [
                {"kind": "force_on_faces", "name": "TopShear", "face_names": ["F1:+z"], "force_n": [1000.0, 0.0, 0.0]},
                {"kind": "force_on_faces", "name": "BotShear", "face_names": ["F1:-z"], "force_n": [-1000.0, 0.0, 0.0]},
            ],
        ),
        (
            "ctrl_bot_as_shell",
            "F1:-z",
            [{"kind": "force_on_faces", "name": "BotShear", "face_names": ["F1:-z"], "force_n": [1000.0, 0.0, 0.0]}],
        ),
    ]

    script: list[dict[str, Any]] = [box_step]
    for sid, sface, loads in cases_spec:
        script.extend(shell_study(sid, sface, loads))

    res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=None,
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
        stdin_payload=json.dumps(script),
        json_out_name="shell_fresh.json",
    )
    if not res.ok or len(res.steps) < 1 + 3 * len(cases_spec):
        msg = f"shell opposite-skin script failed (rc={res.returncode}, steps={len(res.steps)}, err={_cli_error_text(res)})"
        return CheckResult("v4_b2_shell_opposite_skin", "v4/B2", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    measured: dict[str, dict[str, Any]] = {}
    for idx, (sid, _, _) in enumerate(cases_spec):
        solve_step = res.steps[1 + idx * 3 + 1]
        vtu_step = res.steps[1 + idx * 3 + 2]
        s = solve_step.get("summary") or {}
        vtu_path = Path(vtu_step.get("path", str(cache_dir / f"{sid}.vtu")))
        if not vtu_path.is_absolute():
            vtu_path = (case_dir / vtu_path).resolve()
        min_uz: float | None = None
        max_uz: float | None = None
        if not vtu_path.is_file():
            diagnostics.append(f"{sid}: exported VTU missing at {vtu_path}")
        else:
            try:
                vinfo = parse_vtu_summary(vtu_path)
                disp_arr = vinfo["point_arrays"].get("Displacement") or {}
                if "min_xyz" in disp_arr and "max_xyz" in disp_arr:
                    min_uz = float(disp_arr["min_xyz"][2])
                    max_uz = float(disp_arr["max_xyz"][2])
                else:
                    diagnostics.append(f"{sid}: VTU missing Displacement vector min/max")
            except Exception as exc:
                diagnostics.append(f"{sid}: failed to parse VTU {vtu_path}: {exc}")

        if solve_step.get("cached") is not False:
            diagnostics.append(f"{sid}: expected fresh solve, got cached={solve_step.get('cached')!r}")
        eq_f = s.get("equilibrium_error_rel")
        eq_m = s.get("moment_equilibrium_error_rel")
        if isinstance(eq_f, (int, float)) and eq_f > 1e-6:
            diagnostics.append(f"{sid}: force equilibrium_error_rel={eq_f:.3e} > 1e-6")
        if isinstance(eq_m, (int, float)) and eq_m > 1e-6:
            diagnostics.append(f"{sid}: moment_equilibrium_error_rel={eq_m:.3e} > 1e-6")

        measured[sid] = {
            "solve_hash": (solve_step.get("staleness") or {}).get("solve_hash"),
            "max_disp_m": s.get("max_displacement_m"),
            "max_vm_pa": s.get("max_von_mises_pa"),
            "min_sf": s.get("min_safety_factor"),
            "strain_energy_j": s.get("strain_energy_j"),
            "applied_force_n": s.get("applied_force_n"),
            "min_uz_m": min_uz,
            "max_uz_m": max_uz,
        }

    # 1) Controls: top_skin_off05 bends -z (~-5 mm), ctrl_bot_as_shell bends +z (~+5 mm)
    top = measured["top_skin_off05"]
    ctrl_bot = measured["ctrl_bot_as_shell"]
    opp = measured["opp_skin_off05"]
    sym = measured["sym_skins_off05"]
    cpl = measured["couple_skins_off05"]

    if not isinstance(top["min_uz_m"], (int, float)) or not rel_close(top["min_uz_m"], -0.005, 0.05):
        diagnostics.append(f"top_skin_off05 control unexpected min_uz={top['min_uz_m']!r} m (expected ~-0.005 m)")
    if not isinstance(ctrl_bot["max_uz_m"], (int, float)) or not rel_close(ctrl_bot["max_uz_m"], 0.005, 0.05):
        diagnostics.append(f"ctrl_bot_as_shell control unexpected max_uz={ctrl_bot['max_uz_m']!r} m (expected ~+0.005 m)")

    # 2) Reference-skin invariance: opp_skin_off05 loads physical bottom skin F1:-z (+1000 N), must match ctrl_bot_as_shell (+z bending)
    if isinstance(opp["max_uz_m"], (int, float)) and isinstance(opp["min_uz_m"], (int, float)) and isinstance(ctrl_bot["max_uz_m"], (int, float)):
        if not (opp["max_uz_m"] > 0.0 and rel_close(opp["max_uz_m"], ctrl_bot["max_uz_m"], 0.05) and opp["max_uz_m"] > 10.0 * abs(opp["min_uz_m"])):
            diagnostics.append(
                f"opp_skin_off05 bent the wrong way / disagreed with ctrl_bot_as_shell: "
                f"opp uz=[{opp['min_uz_m']:+.5f}, {opp['max_uz_m']:+.5f}] m vs ctrl_bot uz=[{ctrl_bot['min_uz_m']:+.5f}, {ctrl_bot['max_uz_m']:+.5f}] m"
            )
    if isinstance(opp["max_vm_pa"], (int, float)) and isinstance(ctrl_bot["max_vm_pa"], (int, float)):
        if not rel_close(opp["max_vm_pa"], ctrl_bot["max_vm_pa"], 0.05):
            diagnostics.append(
                f"opp_skin_off05 max_vm ({opp['max_vm_pa']/1e6:.2f} MPa) != ctrl_bot_as_shell ({ctrl_bot['max_vm_pa']/1e6:.2f} MPa)"
            )

    # 3) Symmetric skin shear (+500 N on both +z and -z): pure axial tension, zero bending moment
    #    Analytical: u_x = F*L/(2*E*A) = 1.25e-5 m, sigma = F/A = 50 MPa, uz ~ 0
    if not isinstance(sym["max_disp_m"], (int, float)) or not rel_close(sym["max_disp_m"], 1.25e-5, 0.10):
        diagnostics.append(
            f"sym_skins_off05 max_displacement_m={sym['max_disp_m']!r} m != analytical pure axial 1.25e-5 m "
            f"(spurious transfer moment not cancelled between +z and -z skins)"
        )
    if not isinstance(sym["max_vm_pa"], (int, float)) or not rel_close(sym["max_vm_pa"], 50e6, 0.10):
        diagnostics.append(
            f"sym_skins_off05 max_von_mises_pa={sym['max_vm_pa']!r} Pa != analytical pure axial 50 MPa"
        )
    if isinstance(sym["min_uz_m"], (int, float)) and isinstance(sym["max_uz_m"], (int, float)):
        if max(abs(sym["min_uz_m"]), abs(sym["max_uz_m"])) > 1e-4:
            diagnostics.append(
                f"sym_skins_off05 produced spurious out-of-plane bending uz=[{sym['min_uz_m']:+.5f}, {sym['max_uz_m']:+.5f}] m (expected ~0)"
            )

    # 4) Equal-and-opposite skin shear (+1000 N on +z, -1000 N on -z): pure 1 N*m bending couple
    #    Analytical: F_net = 0, w(L) = -0.010 m, sigma_b = 300 MPa (SF ~ 0.833 < 1.0), U = 0.050 J
    af = cpl["applied_force_n"] or [0.0, 0.0, 0.0]
    af_mag = math.sqrt(sum(float(x) ** 2 for x in af))
    if af_mag > 1e-4:
        diagnostics.append(f"couple_skins_off05 net applied force {af} has magnitude {af_mag:.3e} N (expected ~0)")
    if not isinstance(cpl["max_disp_m"], (int, float)) or not rel_close(cpl["max_disp_m"], 0.010, 0.05):
        diagnostics.append(
            f"couple_skins_off05 max_displacement_m={cpl['max_disp_m']!r} m != analytical 0.010 m "
            f"(1 N·m opposite-skin bending couple vanished or mis-scaled)"
        )
    if not isinstance(cpl["min_uz_m"], (int, float)) or not rel_close(cpl["min_uz_m"], -0.010, 0.05):
        diagnostics.append(
            f"couple_skins_off05 min_uz={cpl['min_uz_m']!r} m != analytical -0.010 m"
        )
    if not isinstance(cpl["max_vm_pa"], (int, float)) or not rel_close(cpl["max_vm_pa"], 300e6, 0.05):
        diagnostics.append(
            f"couple_skins_off05 max_von_mises_pa={cpl['max_vm_pa']!r} Pa != analytical 300 MPa"
        )
    if not isinstance(cpl["min_sf"], (int, float)) or cpl["min_sf"] >= 1.0:
        diagnostics.append(
            f"couple_skins_off05 min_safety_factor={cpl['min_sf']!r} >= 1.0 (expected ~0.84 < 1.0 for 300 MPa vs 250 MPa yield)"
        )
    if not isinstance(cpl["strain_energy_j"], (int, float)) or not rel_close(cpl["strain_energy_j"], 0.050, 0.05):
        diagnostics.append(
            f"couple_skins_off05 strain_energy_j={cpl['strain_energy_j']!r} J != analytical 0.050 J"
        )

    # 5) Fresh vs warm-cache parity on couple_skins_off05
    cpl_cached_script = [box_step] + shell_study(
        "couple_skins_off05",
        "F1:+z",
        [
            {"kind": "force_on_faces", "name": "TopShear", "face_names": ["F1:+z"], "force_n": [1000.0, 0.0, 0.0]},
            {"kind": "force_on_faces", "name": "BotShear", "face_names": ["F1:-z"], "force_n": [-1000.0, 0.0, 0.0]},
        ],
    )[:2]
    cpl_cached_res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=None,
        cwd=case_dir,
        cache_dir=cache_dir,
        timeout_s=timeout_s,
        stdin_payload=json.dumps(cpl_cached_script),
        json_out_name="couple_cached.json",
    )
    couple_warm_hit: bool | None = None
    if not cpl_cached_res.ok or len(cpl_cached_res.steps) < 3:
        diagnostics.append(f"couple_skins_off05 warm-cache replay failed: {_cli_error_text(cpl_cached_res)}")
    else:
        cs = cpl_cached_res.steps[2]
        csum = cs.get("summary") or {}
        couple_warm_hit = cs.get("cached")
        if couple_warm_hit is not True:
            diagnostics.append(f"couple_skins_off05 warm-cache replay expected cached=True, got {couple_warm_hit!r}")
        if (cs.get("staleness") or {}).get("solve_hash") != cpl["solve_hash"]:
            diagnostics.append("couple_skins_off05 fresh vs cached solve_hash mismatch")
        if isinstance(cpl["max_disp_m"], (int, float)) and isinstance(csum.get("max_displacement_m"), (int, float)):
            if not rel_close(cpl["max_disp_m"], csum["max_displacement_m"], 1e-9):
                diagnostics.append("couple_skins_off05 fresh vs cached max_displacement_m mismatch")

    passed = not diagnostics
    summary = (
        f"opposite-skin transfer moments preserved: couple uz={cpl['min_uz_m']*1e3:+.2f} mm ({cpl['max_vm_pa']/1e6:.1f} MPa), "
        f"sym axial={sym['max_disp_m']*1e3:.4f} mm ({sym['max_vm_pa']/1e6:.1f} MPa), opp matches ctrl_bot (+z)"
        if passed
        and isinstance(cpl["min_uz_m"], (int, float))
        and isinstance(cpl["max_vm_pa"], (int, float))
        and isinstance(sym["max_disp_m"], (int, float))
        and isinstance(sym["max_vm_pa"], (int, float))
        else diagnostics[0]
    )
    return CheckResult(
        name="v4_b2_shell_opposite_skin",
        issue_ref="v4/B2",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={"cases": measured, "couple_warm_cache_hit": couple_warm_hit},
        elapsed_s=time.monotonic() - t0,
    )


def check_v4_b3_thermal_tie_conflict(
    cli_path: Path,
    solver_path: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    """v4/B3: Conflicting temperatures on a bonded face must be refused in both tie directions and BC orders."""
    t0 = time.monotonic()
    case_dir = run_dir / "13_v4_b3_thermal_tie_conflict"
    case_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    steel_thermal = {
        "name": "Steel",
        "young_pa": 200e9,
        "poisson": 0.3,
        "density_kg_m3": 7850.0,
        "yield_pa": 250e6,
        "conductivity_w_m_k": 50.0,
        "thermal_expansion_1_k": 1.2e-5,
        "specific_heat_j_kg_k": 500.0,
    }

    def make_thermal_script(
        *, main_body: int, constraints: list[dict[str, Any]], study_id: str = "s1"
    ) -> list[dict[str, Any]]:
        if main_body == 1:
            tie_main = [{"body": 1, "face": "F2:-y"}]
            tie_sec = [{"body": 0, "face": "F1:+y"}]
        else:
            tie_main = [{"body": 0, "face": "F1:+y"}]
            tie_sec = [{"body": 1, "face": "F2:-y"}]
        return [
            {"command": "solid.box", "params": {"corner": [0.0, 0.0, 0.0], "length": 50.0, "width": 10.0, "height": 10.0}},
            {
                "command": "solid.box",
                "params": {"corner": [0.0, 10.0, 0.0], "length": 50.0, "width": 10.0, "height": 10.0, "operation": "new_body"},
            },
            {
                "command": "sim.study.create",
                "params": {
                    "id": study_id,
                    "name": study_id,
                    "bodies": [
                        {
                            "key": {"definition": "Body1", "occurrence_path": []},
                            "label": "Body1",
                            "material": dict(steel_thermal),
                            "mesh": {"target_size_m": 0.004, "quadratic": True, "max_tets": 100000},
                            "use_cad_material": False,
                        },
                        {
                            "key": {"definition": "Body2", "occurrence_path": []},
                            "label": "Body2",
                            "material": dict(steel_thermal),
                            "mesh": {"target_size_m": 0.005, "quadratic": True, "max_tets": 100000},
                            "use_cad_material": False,
                        },
                    ],
                    "ties": [{"name": "Bond", "main": tie_main, "secondary": tie_sec}],
                    "mesh": {"target_size_m": 0.005, "quadratic": True, "max_tets": 100000},
                    "analysis": {"kind": "thermal"},
                    "constraints": constraints,
                    "loads": [],
                },
            },
            {"command": "sim.solve", "params": {"study_id": study_id, "wait": True}},
        ]

    hot_both = {
        "kind": "temperature",
        "name": "Hot",
        "face_refs": [{"body": 0, "face": "F1:+y"}, {"body": 1, "face": "F2:-y"}],
        "face_names": [],
        "temperature_c": 100.0,
    }
    conflict_20 = {
        "kind": "temperature",
        "name": "Conflict20",
        "face_refs": [{"body": 0, "face": "F1:+y"}],
        "face_names": [],
        "temperature_c": 20.0,
    }
    same_100 = {
        "kind": "temperature",
        "name": "HotSame",
        "face_refs": [{"body": 0, "face": "F1:+y"}],
        "face_names": [],
        "temperature_c": 100.0,
    }
    sink_0 = {
        "kind": "temperature",
        "name": "Sink",
        "face_refs": [{"body": 1, "face": "F2:+y"}],
        "face_names": [],
        "temperature_c": 0.0,
    }

    conflict_tokens = ("held at both", "conflict", "incompatible", "temperature", "373.15", "293.15", "100", "20")
    conflict_outcomes: dict[str, dict[str, Any]] = {}

    conflict_specs = [
        ("conflict_secondary_06d", 1, [hot_both, conflict_20, sink_0]),
        ("conflict_reversed_tie_06e", 0, [hot_both, conflict_20, sink_0]),
        ("conflict_reversed_order", 1, [conflict_20, hot_both, sink_0]),
    ]

    for tag, main_body, cstrs in conflict_specs:
        cdir = case_dir / f"scratch_{tag}"
        cdir.mkdir(parents=True, exist_ok=True)
        r = run_cli(
            cli_path=cli_path,
            solver_path=solver_path,
            script_path=None,
            cwd=case_dir,
            cache_dir=cdir,
            timeout_s=timeout_s,
            stdin_payload=json.dumps(make_thermal_script(main_body=main_body, constraints=cstrs)),
            json_out_name=f"{tag}.json",
        )
        err_txt = _cli_error_text(r)
        heat_w = None
        if r.ok and len(r.steps) >= 4:
            heat_w = ((r.steps[3].get("summary") or {}).get("thermal") or {}).get("total_heat_in_w")
            diagnostics.append(
                f"{tag}: silently SOLVED conflicting 100 °C / 20 °C boundary conditions on tied face "
                f"(rc=0, total_heat_in_w={heat_w!r} W); expected refusal"
            )
        else:
            if not any(tok in err_txt.lower() for tok in conflict_tokens):
                diagnostics.append(
                    f"{tag}: failed (rc={r.returncode}) without clear conflicting-temperature diagnostic: {err_txt!r}"
                )
        conflict_outcomes[tag] = {"returncode": r.returncode, "ok": r.ok, "heat_w": heat_w, "error": err_txt}

    # Control 1: Compatible dissimilar-mesh bond (1D conduction: Q = 50 * 2e-4 * 80 / 0.05 = 16.0 W) + warm cache
    compat_cstrs = [
        {
            "kind": "temperature",
            "name": "Hot",
            "face_refs": [{"body": 0, "face": "F1:-x"}, {"body": 1, "face": "F2:-x"}],
            "face_names": [],
            "temperature_c": 100.0,
        },
        {
            "kind": "temperature",
            "name": "Cold",
            "face_refs": [{"body": 0, "face": "F1:+x"}, {"body": 1, "face": "F2:+x"}],
            "face_names": [],
            "temperature_c": 20.0,
        },
    ]
    compat_script = make_thermal_script(main_body=1, constraints=compat_cstrs, study_id="asm_th_compat")
    compat_cache = case_dir / "scratch_compat"
    compat_cache.mkdir(parents=True, exist_ok=True)
    compat_fresh = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=None,
        cwd=case_dir,
        cache_dir=compat_cache,
        timeout_s=timeout_s,
        stdin_payload=json.dumps(compat_script),
        json_out_name="compat_fresh.json",
    )
    compat_heat_w: float | None = None
    compat_warm_hit: bool | None = None
    if not compat_fresh.ok or len(compat_fresh.steps) < 4:
        diagnostics.append(f"control_compatible_bond failed: {_cli_error_text(compat_fresh)}")
    else:
        fs = compat_fresh.steps[3]
        fth = (fs.get("summary") or {}).get("thermal") or {}
        compat_heat_w = fth.get("total_heat_in_w")
        if fs.get("cached") is not False:
            diagnostics.append(f"control_compatible_bond expected fresh solve, got cached={fs.get('cached')!r}")
        if not isinstance(compat_heat_w, (int, float)) or not rel_close(compat_heat_w, 16.0, 0.02):
            diagnostics.append(f"control_compatible_bond total_heat_in_w={compat_heat_w!r} W (expected ~16.0 W)")
        if not isinstance(fth.get("min_temperature_c"), (int, float)) or abs(fth["min_temperature_c"] - 20.0) > 0.5:
            diagnostics.append(f"control_compatible_bond min_temperature_c={fth.get('min_temperature_c')!r} (expected ~20 °C)")
        if not isinstance(fth.get("max_temperature_c"), (int, float)) or abs(fth["max_temperature_c"] - 100.0) > 0.5:
            diagnostics.append(f"control_compatible_bond max_temperature_c={fth.get('max_temperature_c')!r} (expected ~100 °C)")
        if isinstance(fth.get("heat_balance_error_rel"), (int, float)) and fth["heat_balance_error_rel"] > 1e-6:
            diagnostics.append(f"control_compatible_bond heat_balance_error_rel={fth['heat_balance_error_rel']:.3e} > 1e-6")

        compat_cached = run_cli(
            cli_path=cli_path,
            solver_path=solver_path,
            script_path=None,
            cwd=case_dir,
            cache_dir=compat_cache,
            timeout_s=timeout_s,
            stdin_payload=json.dumps(compat_script),
            json_out_name="compat_cached.json",
        )
        if not compat_cached.ok or len(compat_cached.steps) < 4:
            diagnostics.append(f"control_compatible_bond warm-cache replay failed: {_cli_error_text(compat_cached)}")
        else:
            cs = compat_cached.steps[3]
            cth = (cs.get("summary") or {}).get("thermal") or {}
            compat_warm_hit = cs.get("cached")
            if compat_warm_hit is not True:
                diagnostics.append(f"control_compatible_bond warm-cache replay expected cached=True, got {compat_warm_hit!r}")
            if (fs.get("staleness") or {}).get("solve_hash") != (cs.get("staleness") or {}).get("solve_hash"):
                diagnostics.append("control_compatible_bond fresh vs cached solve_hash mismatch")
            if isinstance(compat_heat_w, (int, float)) and isinstance(cth.get("total_heat_in_w"), (int, float)):
                if not rel_close(compat_heat_w, cth["total_heat_in_w"], 1e-9):
                    diagnostics.append("control_compatible_bond fresh vs cached total_heat_in_w mismatch")

    # Control 2: Compatible matching-temperature duplicate on tied face (100 °C + 100 °C -> 250 W)
    match_cache = case_dir / "scratch_matching_dup"
    match_cache.mkdir(parents=True, exist_ok=True)
    match_res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=None,
        cwd=case_dir,
        cache_dir=match_cache,
        timeout_s=timeout_s,
        stdin_payload=json.dumps(make_thermal_script(main_body=1, constraints=[hot_both, same_100, sink_0], study_id="s_match")),
        json_out_name="matching_dup.json",
    )
    match_heat_w: float | None = None
    if not match_res.ok or len(match_res.steps) < 4:
        diagnostics.append(
            f"control_matching_redundant_temp (both 100 °C) was wrongly refused: {_cli_error_text(match_res)}"
        )
    else:
        mth = (match_res.steps[3].get("summary") or {}).get("thermal") or {}
        match_heat_w = mth.get("total_heat_in_w")
        if not isinstance(match_heat_w, (int, float)) or not rel_close(match_heat_w, 250.0, 0.02):
            diagnostics.append(f"control_matching_redundant_temp total_heat_in_w={match_heat_w!r} W (expected ~250.0 W)")

    passed = not diagnostics
    summary = (
        f"all 3 conflicting-temperature tie cases refused; compatible controls pass "
        f"(bond={compat_heat_w:.2f} W, matching_dup={match_heat_w:.2f} W)"
        if passed and isinstance(compat_heat_w, (int, float)) and isinstance(match_heat_w, (int, float))
        else diagnostics[0]
    )
    return CheckResult(
        name="v4_b3_thermal_tie_conflict",
        issue_ref="v4/B3",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={
            "conflicts": conflict_outcomes,
            "control_compatible_heat_w": compat_heat_w,
            "control_compatible_warm_cache_hit": compat_warm_hit,
            "control_matching_dup_heat_w": match_heat_w,
        },
        elapsed_s=time.monotonic() - t0,
    )


def check_v4_a2_placement_identity(
    cli_path: Path,
    solver_path: Path,
    run_dir: Path,
    timeout_s: float,
) -> CheckResult:
    """v4/A2: Assembly collapse and single->multi expansion must preserve the chosen copy's material, supports and loads."""
    t0 = time.monotonic()
    case_dir = run_dir / "14_v4_a2_placement_identity"
    case_dir.mkdir(parents=True, exist_ok=True)
    diagnostics: list[str] = []

    geom_copy_steps = [
        {"command": "component.create", "params": {"name": "Part"}},
        {
            "command": "solid.box",
            "params": {"length": 100.0, "width": 10.0, "height": 10.0, "corner": [0.0, 0.0, 0.0], "body_name": "Bar"},
        },
        {"command": "component.activate", "params": {"component": "root"}},
        {"command": "occurrence.copy", "params": {"component": "Part", "translate": [0.0, 40.0, 0.0]}},
    ]

    al_body0 = {
        "key": {"definition": "Bar", "occurrence_path": [2]},
        "label": "Bar",
        "use_cad_material": False,
        "material": {
            "name": "Aluminum 6061",
            "young_pa": 70e9,
            "poisson": 0.33,
            "density_kg_m3": 2700.0,
            "yield_pa": 95e6,
        },
        "mesh": {"target_size_m": 0.005, "quadratic": True, "max_tets": 15000},
        "shell": {"thickness_m": 0.001, "offset": 0.5, "face_names": ["F3:+z"]},
    }
    ti_body1 = {
        "key": {"definition": "Bar", "occurrence_path": [4]},
        "label": "Bar (Part:2)",
        "use_cad_material": False,
        "material": {
            "name": "Titanium Ti-6Al-4V",
            "young_pa": 110e9,
            "poisson": 0.34,
            "density_kg_m3": 4430.0,
            "yield_pa": 880e6,
        },
        "mesh": {"target_size_m": 0.008, "quadratic": True, "max_tets": 15000},
    }

    two_body_create = {
        "command": "sim.study.create",
        "params": {
            "id": "asm",
            "name": "asm",
            "bodies": [al_body0, ti_body1],
            "constraints": [
                {"kind": "fixed", "name": "Clamp0", "face_refs": [{"body": 0, "face": "F3:-x"}]},
                {"kind": "fixed", "name": "Clamp1", "face_refs": [{"body": 1, "face": "F3:-x"}]},
            ],
            "loads": [
                {"kind": "pressure", "name": "Load0", "pressure_pa": 1000.0, "face_refs": [{"body": 0, "face": "F3:+z"}]},
                {"kind": "pressure", "name": "Load1", "pressure_pa": 5000.0, "face_refs": [{"body": 1, "face": "F3:+z"}]},
            ],
        },
    }

    # --- Direction 1a: Two-step retain-then-collapse control ---
    ctrl_cache = case_dir / "scratch_ctrl"
    ctrl_cache.mkdir(parents=True, exist_ok=True)
    ctrl_script = geom_copy_steps + [
        two_body_create,
        {"command": "sim.study.update", "params": {"id": "asm", "bodies": [ti_body1]}},
        {"command": "sim.study.update", "params": {"id": "asm", "bodies": []}},
        {"command": "sim.solve", "params": {"study_id": "asm", "wait": True}},
    ]
    ctrl_res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=None,
        cwd=case_dir,
        cache_dir=ctrl_cache,
        timeout_s=timeout_s,
        stdin_payload=json.dumps(ctrl_script),
        json_out_name="ctrl_result.json",
    )
    if not ctrl_res.ok or len(ctrl_res.steps) < 8:
        msg = f"retain_selected control failed (rc={ctrl_res.returncode}, err={_cli_error_text(ctrl_res)})"
        return CheckResult("v4_a2_placement_identity", "v4/A2", False, msg, [msg], elapsed_s=time.monotonic() - t0)

    ctrl_solve = ctrl_res.steps[7]
    ctrl_sum = ctrl_solve.get("summary") or {}
    ctrl_disp = ctrl_sum.get("max_displacement_m")
    ctrl_vm = ctrl_sum.get("max_von_mises_pa")
    ctrl_fz = (ctrl_sum.get("applied_force_n") or [0.0, 0.0, 0.0])[2]
    ctrl_geom_hash = (ctrl_solve.get("staleness") or {}).get("geometry_hash")

    if ctrl_solve.get("body") != "Bar (Part:2)":
        diagnostics.append(f"retain_selected control body={ctrl_solve.get('body')!r}, expected 'Bar (Part:2)'")
    if not rel_close(float(ctrl_fz), -5.0, 0.02):
        diagnostics.append(f"retain_selected control applied Fz={ctrl_fz!r} N, expected -5.0 N")
    if not isinstance(ctrl_disp, (int, float)) or ctrl_disp >= 2e-5:
        diagnostics.append(f"retain_selected control max_displacement_m={ctrl_disp!r} m (expected ~6.77e-6 m solid Titanium)")

    # --- Direction 1b: Combined update `body: "Bar (Part:2)", bodies: []` ---
    direct_cache = case_dir / "scratch_direct"
    direct_cache.mkdir(parents=True, exist_ok=True)
    direct_script = geom_copy_steps + [
        two_body_create,
        {"command": "sim.study.update", "params": {"id": "asm", "body": "Bar (Part:2)", "bodies": []}},
        {"command": "sim.solve", "params": {"study_id": "asm", "wait": True}},
        {"command": "sim.report.html", "params": {"study_id": "asm", "out_path": "./scratch_direct/direct.html", "wait": True}},
    ]
    direct_res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=None,
        cwd=case_dir,
        cache_dir=direct_cache,
        timeout_s=timeout_s,
        stdin_payload=json.dumps(direct_script),
        json_out_name="direct_result.json",
    )

    direct_mode = "unknown"
    direct_disp: float | None = None
    direct_fz: float | None = None
    direct_warm_hit: bool | None = None

    if not direct_res.ok and len(direct_res.steps) == 5 and (direct_res.error or {}).get("command") == "sim.study.update":
        # Acceptable Path B: explicitly refuse contradictory `body` + `bodies: []` update
        direct_mode = "refused_contradictory_update"
        err_msg = _cli_error_text(direct_res).lower()
        if not any(tok in err_msg for tok in ("body", "bodies", "collapse", "conflict", "ambiguous", "contradict", "cannot", "both")):
            diagnostics.append(
                f"direct combined collapse refused, but error lacks clear explanation: {_cli_error_text(direct_res)!r}"
            )
    elif direct_res.ok and len(direct_res.steps) >= 8:
        # Acceptable Path A: preserve chosen copy `Bar (Part:2)` with its own Titanium solid, Clamp1, Load1
        direct_mode = "preserved_selected_body"
        upd_study = direct_res.steps[5].get("study") or {}
        d_solve = direct_res.steps[6]
        d_html = direct_res.steps[7]
        d_sum = d_solve.get("summary") or {}
        direct_disp = d_sum.get("max_displacement_m")
        direct_vm = d_sum.get("max_von_mises_pa")
        direct_fz = float((d_sum.get("applied_force_n") or [0.0, 0.0, 0.0])[2])
        d_geom_hash = (d_solve.get("staleness") or {}).get("geometry_hash")

        if upd_study.get("body") != "Bar (Part:2)":
            diagnostics.append(f"direct collapse study.body={upd_study.get('body')!r}, expected 'Bar (Part:2)'")
        if upd_study.get("shell") is not None:
            diagnostics.append(
                f"direct collapse carried Bar's shell idealization onto solid 'Bar (Part:2)': shell={upd_study.get('shell')!r}"
            )
        upd_young = (upd_study.get("material") or {}).get("young_pa")
        if not isinstance(upd_young, (int, float)) or not rel_close(upd_young, 110e9, 1e-3):
            diagnostics.append(
                f"direct collapse kept wrong material (young_pa={upd_young!r}, name={(upd_study.get('material') or {}).get('name')!r}); "
                f"expected Titanium (110 GPa)"
            )
        upd_load_names = [l.get("name") for l in (upd_study.get("loads") or [])]
        upd_cstr_names = [c.get("name") for c in (upd_study.get("constraints") or [])]
        if "Load1" not in upd_load_names or "Load0" in upd_load_names:
            diagnostics.append(f"direct collapse kept wrong loads: {upd_load_names!r} (expected ['Load1'])")
        if "Clamp1" not in upd_cstr_names or "Clamp0" in upd_cstr_names:
            diagnostics.append(f"direct collapse kept wrong constraints: {upd_cstr_names!r} (expected ['Clamp1'])")

        if d_geom_hash != ctrl_geom_hash:
            diagnostics.append(f"direct collapse geometry_hash ({d_geom_hash!r}) != control ({ctrl_geom_hash!r})")
        if not rel_close(direct_fz, float(ctrl_fz), 0.02):
            diagnostics.append(
                f"direct collapse applied Fz={direct_fz:.3f} N != retain_selected control {float(ctrl_fz):.3f} N "
                f"(carried Bar's Load0 instead of Bar (Part:2)'s Load1!)"
            )
        if isinstance(direct_disp, (int, float)) and isinstance(ctrl_disp, (int, float)) and not rel_close(direct_disp, ctrl_disp, 0.02):
            diagnostics.append(
                f"direct collapse max_displacement_m={direct_disp*1e3:.4f} mm != retain_selected control {ctrl_disp*1e3:.4f} mm"
            )
        if isinstance(direct_vm, (int, float)) and isinstance(ctrl_vm, (int, float)) and not rel_close(direct_vm, ctrl_vm, 0.02):
            diagnostics.append(
                f"direct collapse max_von_mises_pa={direct_vm/1e6:.3f} MPa != retain_selected control {ctrl_vm/1e6:.3f} MPa"
            )

        # HTML report truthfulness for direct collapse
        d_html_path = Path(d_html.get("path", str(direct_cache / "direct.html")))
        if not d_html_path.is_absolute():
            d_html_path = (case_dir / d_html_path).resolve()
        d_parser, d_html_err = _parse_html_report(d_html_path)
        if d_html_err or d_parser is None:
            diagnostics.append(d_html_err or "Failed to parse direct.html")
        else:
            d_html_text = d_html_path.read_text(encoding="utf-8", errors="replace").lower()
            if "titanium" not in d_html_text or "aluminum" in d_html_text:
                diagnostics.append("direct.html does not truthfully report Titanium (or leaks Aluminum)")
            af_cell = _html_results_row(d_parser, "applied force")
            if af_cell is not None:
                nums = re.findall(r"[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?", af_cell)
                if len(nums) < 3 or not rel_close(float(nums[2]), -5.0, 0.02):
                    diagnostics.append(f"direct.html Applied force cell is {af_cell!r}, expected Fz ~ -5 N")

        # Warm-cache parity on direct collapse
        d_cached = run_cli(
            cli_path=cli_path,
            solver_path=solver_path,
            script_path=None,
            cwd=case_dir,
            cache_dir=direct_cache,
            timeout_s=timeout_s,
            stdin_payload=json.dumps(direct_script[:7]),
            json_out_name="direct_cached.json",
        )
        if not d_cached.ok or len(d_cached.steps) < 7:
            diagnostics.append(f"direct collapse warm-cache replay failed: {_cli_error_text(d_cached)}")
        else:
            dc_step = d_cached.steps[6]
            direct_warm_hit = dc_step.get("cached")
            if direct_warm_hit is not True:
                diagnostics.append(f"direct collapse warm-cache replay expected cached=True, got {direct_warm_hit!r}")
            if (dc_step.get("staleness") or {}).get("solve_hash") != (d_solve.get("staleness") or {}).get("solve_hash"):
                diagnostics.append("direct collapse fresh vs cached solve_hash mismatch")
    else:
        diagnostics.append(
            f"direct combined collapse ended unexpectedly (rc={direct_res.returncode}, steps={len(direct_res.steps)}, "
            f"err={_cli_error_text(direct_res)})"
        )

    # --- Direction 2: Single (`Bar (Part:2)`) -> prepend `Bar` ahead of it -> retain `Bar (Part:2)` & collapse ---
    expand_cache = case_dir / "scratch_expand"
    expand_cache.mkdir(parents=True, exist_ok=True)
    ti_plain = {
        "name": "Titanium Ti-6Al-4V",
        "young_pa": 110e9,
        "poisson": 0.34,
        "density_kg_m3": 4430.0,
        "yield_pa": 880e6,
    }
    al_plain = {
        "name": "Aluminum 6061",
        "young_pa": 70e9,
        "poisson": 0.33,
        "density_kg_m3": 2700.0,
        "yield_pa": 95e6,
    }
    occ2_entry = {"key": {"definition": "Bar", "occurrence_path": [2]}, "label": "Bar", "use_cad_material": False, "material": al_plain}
    occ4_entry = {"key": {"definition": "Bar", "occurrence_path": [4]}, "label": "Bar (Part:2)", "use_cad_material": False, "material": ti_plain}

    expand_script = geom_copy_steps + [
        {
            "command": "sim.study.create",
            "params": {
                "id": "s2",
                "name": "s2",
                "body": "Bar (Part:2)",
                "use_cad_material": False,
                "material": ti_plain,
                "mesh": {"target_size_m": 0.006, "quadratic": True, "max_tets": 15000},
                "constraints": [{"kind": "fixed", "name": "Clamp", "face_names": ["F3:-x"]}],
                "loads": [{"kind": "force_on_faces", "name": "Force", "face_names": ["F3:+x"], "force_n": [0.0, 0.0, 10.0]}],
            },
        },
        {"command": "sim.solve", "params": {"study_id": "s2", "wait": True}},
        {"command": "sim.study.update", "params": {"id": "s2", "bodies": [occ2_entry, occ4_entry]}},
        {"command": "sim.study.update", "params": {"id": "s2", "bodies": [occ4_entry]}},
        {"command": "sim.study.update", "params": {"id": "s2", "bodies": []}},
        {"command": "sim.solve", "params": {"study_id": "s2", "wait": True}},
    ]
    expand_res = run_cli(
        cli_path=cli_path,
        solver_path=solver_path,
        script_path=None,
        cwd=case_dir,
        cache_dir=expand_cache,
        timeout_s=timeout_s,
        stdin_payload=json.dumps(expand_script),
        json_out_name="expand_result.json",
    )

    expand_mode = "unknown"
    if len(expand_res.steps) < 6:
        diagnostics.append(f"expand baseline solve failed (rc={expand_res.returncode}, err={_cli_error_text(expand_res)})")
    else:
        orig_solve = expand_res.steps[5]
        orig_geom_hash = (orig_solve.get("staleness") or {}).get("geometry_hash")
        orig_disp = (orig_solve.get("summary") or {}).get("max_displacement_m")

        if not expand_res.ok and len(expand_res.steps) == 6 and (expand_res.error or {}).get("command") == "sim.study.update":
            # Acceptable Path B: explicitly refuse ambiguous prepend expansion
            expand_mode = "refused_ambiguous_expand"
            err_msg = _cli_error_text(expand_res).lower()
            if not any(tok in err_msg for tok in ("body", "bodies", "constraint", "load", "remap", "placement", "ambiguous")):
                diagnostics.append(
                    f"expand_prepend refused, but error lacks clear explanation: {_cli_error_text(expand_res)!r}"
                )
        elif len(expand_res.steps) >= 7:
            expand_mode = "preserved_placement_across_expand"
            exp_study = expand_res.steps[6].get("study") or {}
            for kind_lbl, items in (("constraint", exp_study.get("constraints") or []), ("load", exp_study.get("loads") or [])):
                if not items:
                    diagnostics.append(f"expand_prepend lost {kind_lbl}s after prepending Bar ahead of Bar (Part:2)")
                for it in items:
                    frefs = it.get("face_refs") or []
                    fnames = it.get("face_names") or []
                    # Body-qualified references take precedence. The flat field may
                    # also mirror their face names for single-body readers.
                    face = "F3:-x" if kind_lbl == "constraint" else "F3:+x"
                    if frefs != [{"body": 1, "face": face}] or fnames not in ([], [face]):
                        diagnostics.append(
                            f"expand_prepend moved/left {kind_lbl} {it.get('name')!r} off body 1 (Bar (Part:2)): "
                            f"face_refs={frefs!r}, face_names={fnames!r}"
                        )
            if not expand_res.ok or len(expand_res.steps) < 10:
                diagnostics.append(
                    f"expand_prepend round-trip retain/collapse/solve failed (rc={expand_res.returncode}, "
                    f"steps={len(expand_res.steps)}, err={_cli_error_text(expand_res)})"
                )
            else:
                after_solve = expand_res.steps[9]
                after_sum = after_solve.get("summary") or {}
                after_geom_hash = (after_solve.get("staleness") or {}).get("geometry_hash")
                after_disp = after_sum.get("max_displacement_m")
                after_fz = float((after_sum.get("applied_force_n") or [0.0, 0.0, 0.0])[2])
                if after_solve.get("body") != "Bar (Part:2)":
                    diagnostics.append(f"expand_prepend round-trip body={after_solve.get('body')!r}, expected 'Bar (Part:2)'")
                if after_geom_hash != orig_geom_hash:
                    diagnostics.append(
                        f"expand_prepend round-trip moved to different placement geometry_hash: {orig_geom_hash!r} -> {after_geom_hash!r}"
                    )
                if not rel_close(after_fz, 10.0, 0.02):
                    diagnostics.append(f"expand_prepend round-trip applied Fz={after_fz:.3f} N (expected 10.0 N)")
                if isinstance(orig_disp, (int, float)) and isinstance(after_disp, (int, float)) and not rel_close(after_disp, orig_disp, 0.02):
                    diagnostics.append(
                        f"expand_prepend round-trip max_displacement_m={after_disp*1e3:.4f} mm != original {orig_disp*1e3:.4f} mm"
                    )

    passed = not diagnostics
    summary = (
        f"placement identity preserved in both directions (collapse={direct_mode}, expand={expand_mode})"
        if passed
        else diagnostics[0]
    )
    return CheckResult(
        name="v4_a2_placement_identity",
        issue_ref="v4/A2",
        passed=passed,
        summary=summary,
        diagnostics=diagnostics,
        details={
            "control_disp_m": ctrl_disp,
            "control_fz_n": ctrl_fz,
            "direct_mode": direct_mode,
            "direct_disp_m": direct_disp,
            "direct_fz_n": direct_fz,
            "direct_warm_cache_hit": direct_warm_hit,
            "expand_mode": expand_mode,
        },
        elapsed_s=time.monotonic() - t0,
    )


def build_arg_parser(repo_root: Path) -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(
        description="Repeatable local verification harness for SolidCraft FEA review fixes."
    )
    p.add_argument(
        "--cli",
        type=Path,
        default=repo_root / "target" / "debug" / "solidcraft-cli",
        help="Path to solidcraft-cli binary (default: %(default)s)",
    )
    p.add_argument(
        "--solver",
        "--worker",
        dest="solver",
        type=Path,
        default=repo_root / "dist" / "SolidCraft-FEA" / "fea-worker",
        help="Path to fea-worker solver binary (default: %(default)s)",
    )
    p.add_argument(
        "--evidence-dir",
        type=Path,
        default=Path(__file__).resolve().parent / "evidence",
        help="Path to immutable evidence directory (default: %(default)s)",
    )
    p.add_argument(
        "--work-dir",
        type=Path,
        default=None,
        help="Optional parent directory for the fresh per-run temp directory (auto-retained when set).",
    )
    p.add_argument(
        "--keep-temp",
        action="store_true",
        help="Retain the fresh temporary working directory after the run.",
    )
    p.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Write full structured JSON verification report to this file.",
    )
    p.add_argument(
        "--only",
        type=str,
        default=None,
        help=(
            "Comma-separated subset of suites to run: "
            "ping,assembly,probes,missing_yield,modal,vibration,volume_damaged,volume_substituted,same_name_exports,"
            "drop_staggered,material_inheritance,shell_opposite_skin,thermal_tie_conflict,placement_identity"
        ),
    )
    p.add_argument(
        "--expected-worker-rev",
        type=str,
        default=None,
        help="Optional prefix check on worker_git_rev returned by sim.ping.",
    )
    p.add_argument(
        "--timeout",
        type=float,
        default=180.0,
        help="Per-CLI invocation timeout in seconds (default: %(default)s).",
    )
    return p


def main(argv: list[str] | None = None) -> int:
    repo_root = Path(__file__).resolve().parents[2]
    args = build_arg_parser(repo_root).parse_args(argv)

    cli_path: Path = args.cli.resolve()
    solver_path: Path = args.solver.resolve()
    evidence_dir: Path = args.evidence_dir.resolve()

    if not cli_path.is_file() or not os.access(cli_path, os.X_OK):
        print(f"ERROR: --cli binary not found or not executable: {cli_path}", file=sys.stderr)
        return 2
    if not solver_path.is_file() or not os.access(solver_path, os.X_OK):
        print(f"ERROR: --solver binary not found or not executable: {solver_path}", file=sys.stderr)
        return 2
    if not evidence_dir.is_dir():
        print(f"ERROR: --evidence-dir not found: {evidence_dir}", file=sys.stderr)
        return 2

    missing_evidence = [f for f in REQUIRED_EVIDENCE_FILES if not (evidence_dir / f).is_file()]
    if missing_evidence:
        print(
            f"ERROR: missing required evidence file(s) in {evidence_dir}: {', '.join(missing_evidence)}",
            file=sys.stderr,
        )
        return 2

    all_suites = [
        "ping",
        "assembly",
        "probes",
        "missing_yield",
        "modal",
        "vibration",
        "volume_damaged",
        "volume_substituted",
        "same_name_exports",
        "drop_staggered",
        "material_inheritance",
        "shell_opposite_skin",
        "thermal_tie_conflict",
        "placement_identity",
    ]
    if args.only:
        selected = [s.strip() for s in args.only.split(",") if s.strip()]
        unknown = [s for s in selected if s not in all_suites]
        if unknown:
            print(f"ERROR: unknown --only suite(s): {', '.join(unknown)}", file=sys.stderr)
            return 2
    else:
        selected = all_suites

    # Snapshot immutable evidence directory before touching anything
    evidence_before = snapshot_directory(evidence_dir)

    # Create a guaranteed fresh per-run temp directory
    ts = dt.datetime.now(dt.timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    if args.work_dir is not None:
        args.work_dir.mkdir(parents=True, exist_ok=True)
        run_dir = Path(tempfile.mkdtemp(prefix=f"fea-verify-{ts}-", dir=str(args.work_dir.resolve())))
        keep_temp = True
    else:
        run_dir = Path(tempfile.mkdtemp(prefix=f"fea-verify-{ts}-"))
        keep_temp = args.keep_temp

    results: list[CheckResult] = []
    t_start = time.monotonic()
    try:
        if "ping" in selected:
            results.append(
                check_ping_identity(cli_path, solver_path, run_dir, args.timeout, args.expected_worker_rev)
            )
        if "assembly" in selected:
            results.extend(run_assembly_checks(cli_path, solver_path, evidence_dir, run_dir, args.timeout))
        if "probes" in selected:
            results.append(check_probes_b1(cli_path, solver_path, evidence_dir, run_dir, args.timeout))
        if "missing_yield" in selected:
            results.append(check_missing_yield_b3(cli_path, solver_path, evidence_dir, run_dir, args.timeout))
        if "modal" in selected:
            results.append(check_modal_filter_b4(cli_path, solver_path, evidence_dir, run_dir, args.timeout))
        if "vibration" in selected:
            results.append(check_vibration_vtu_c1(cli_path, solver_path, evidence_dir, run_dir, args.timeout))
        if "volume_damaged" in selected:
            results.append(
                _run_volume_tamper_check(
                    name="volume_damaged_cache",
                    tamper_kind="truncate",
                    cli_path=cli_path,
                    solver_path=solver_path,
                    evidence_dir=evidence_dir,
                    run_dir=run_dir,
                    subdir_name="07_volume_damaged",
                    timeout_s=args.timeout,
                )
            )
        if "volume_substituted" in selected:
            results.append(
                _run_volume_tamper_check(
                    name="volume_substituted_cache",
                    tamper_kind="substitute_same_length",
                    cli_path=cli_path,
                    solver_path=solver_path,
                    evidence_dir=evidence_dir,
                    run_dir=run_dir,
                    subdir_name="08_volume_substituted",
                    timeout_s=args.timeout,
                )
            )
        if "same_name_exports" in selected:
            results.append(check_same_name_default_exports_e2(cli_path, solver_path, run_dir, args.timeout))
        if "drop_staggered" in selected:
            results.append(check_v4_b1_drop_staggered(cli_path, solver_path, run_dir, args.timeout))
        if "material_inheritance" in selected:
            results.append(check_v4_a1_material_inheritance(cli_path, solver_path, run_dir, args.timeout))
        if "shell_opposite_skin" in selected:
            results.append(check_v4_b2_shell_opposite_skin(cli_path, solver_path, run_dir, args.timeout))
        if "thermal_tie_conflict" in selected:
            results.append(check_v4_b3_thermal_tie_conflict(cli_path, solver_path, run_dir, args.timeout))
        if "placement_identity" in selected:
            results.append(check_v4_a2_placement_identity(cli_path, solver_path, run_dir, args.timeout))

        # Verify evidence immutability after all runs
        evidence_after = snapshot_directory(evidence_dir)
        imm_diag: list[str] = []
        if evidence_before != evidence_after:
            added = sorted(set(evidence_after) - set(evidence_before))
            removed = sorted(set(evidence_before) - set(evidence_after))
            modified = sorted(
                k for k in set(evidence_before) & set(evidence_after) if evidence_before[k] != evidence_after[k]
            )
            imm_diag.append(
                f"Evidence directory mutated! added={added}, removed={removed}, modified={modified}"
            )
        results.append(
            CheckResult(
                name="evidence_immutability",
                issue_ref="guard",
                passed=not imm_diag,
                summary=f"all {len(evidence_before)} evidence files unchanged (SHA-256 verified)"
                if not imm_diag
                else imm_diag[0],
                diagnostics=imm_diag,
                details={"file_count": len(evidence_before)},
            )
        )
    finally:
        if not keep_temp and run_dir.exists():
            shutil.rmtree(run_dir, ignore_errors=True)

    total_elapsed = time.monotonic() - t_start
    passed_count = sum(1 for r in results if r.passed)
    failed_count = len(results) - passed_count

    print(f"SolidCraft FEA Verification Harness ({dt.datetime.now(dt.timezone.utc).isoformat()})")
    print(f"  CLI:      {cli_path}")
    print(f"  Solver:   {solver_path}")
    print(f"  Evidence: {evidence_dir}")
    print(f"  Run dir:  {run_dir} ({'retained' if keep_temp else 'cleaned up'})")
    print()
    for r in results:
        tag = "PASS" if r.passed else "FAIL"
        print(f"[{tag}] {r.name} ({r.issue_ref}, {r.elapsed_s:.2f}s): {r.summary}")
        if not r.passed:
            for d in r.diagnostics:
                print(f"       - {d}")
    print()
    print(f"Summary: {passed_count}/{len(results)} checks passed, {failed_count} failed ({total_elapsed:.2f}s)")

    if args.json_out is not None:
        args.json_out.parent.mkdir(parents=True, exist_ok=True)
        report_payload = {
            "timestamp_utc": dt.datetime.now(dt.timezone.utc).isoformat(),
            "cli": str(cli_path),
            "solver": str(solver_path),
            "evidence_dir": str(evidence_dir),
            "run_dir": str(run_dir),
            "run_dir_retained": keep_temp,
            "passed": passed_count,
            "failed": failed_count,
            "total": len(results),
            "elapsed_s": round(total_elapsed, 3),
            "checks": [dataclasses.asdict(r) for r in results],
        }
        args.json_out.write_text(json.dumps(report_payload, indent=2) + "\n", encoding="utf-8")

    return 0 if failed_count == 0 else 1


if __name__ == "__main__":
    raise SystemExit(main())
