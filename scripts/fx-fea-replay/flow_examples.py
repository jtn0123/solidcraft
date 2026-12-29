#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Build and check external flow studies one at a time. Only the Python standard library is required."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

WINGS = {"wing-plus-6": 6, "wing-level": 0, "wing-minus-6": -6}
CASES = ("submerged-sphere", *WINGS, "submerged-capsule", "sphere-in-air")
# Refai Ahmed and Yovanovich, J. Heat Transfer 119 (1997), 70–79, Fig. 7.
# Speed, Reynolds number, reference Nusselt number and dimensions in mm.
# The square bars use width, the circular cylinder uses diameter.
# For the plate the reference length is its 50 mm streamwise edge. Keep the original
# C11 reference (49.9) and also check the laminar flat-plate solution independently.
# These long checks use the fixed 15% criterion in docs/fx-fea-limits/cooling.md.
HEATED = {
    "heated-bar-2650": (2.363, 2650, 19.4, (17, 17, 155)),
    "heated-bar-3869": (3.45, 3869, 24.2, (17, 17, 155)),
    "heated-plate": (2.0, 6597, 49.9, (50, 50, 2)),
    # Re on sqrt(area) = 22000. The smooth-stream reference comes from
    # equations 26, 27 and 28a at the Prandtl number of the input air.
    "heated-cylinder": (3.05205480616, 4027.04, 35.17672, (20, 20, 180)),
}
# Axial flow along a flat-ended cylinder, length/diameter = 3. Same
# two Reynolds numbers and fixed 8% criterion as D6 in the drag checks.
AXIAL = {"submerged-cylinder-100": (100, "plus_z"), "submerged-cylinder-200": (200, "minus_z")}
LARGE = {"wing-plus-6": (50, 30.0), "submerged-capsule": (100, 2.0)}
# Fin spacing and number of 1 mm fins on a 2 mm base.
SINKS = {"sink-tiny": (.04, 21), "sink-narrow": (.6, 21), "sink-spaced": (3, 11)}
# Same section, same grid. Joining two halves or adding fins to a base
# must never let a cooling study bypass the check on its 1 mm walls.
CHANNELS = {
    "channel-whole": (
        [[0, 0], [5, 0], [5, 15], [4, 15], [4, 2], [1, 2], [1, 15], [0, 15]],
    ),
    "channel-halves": (
        [[0, 0], [2.5, 0], [2.5, 2], [1, 2], [1, 15], [0, 15]],
        [[2.5, 0], [5, 0], [5, 15], [4, 15], [4, 2], [2.5, 2]],
    ),
    "channel-fins": (
        [[0, 0], [5, 0], [5, 2], [0, 2]],
        [[0, 2], [1, 2], [1, 15], [0, 15]],
        [[4, 2], [5, 2], [5, 15], [4, 15]],
    ),
    "channel-overlap": (
        [[0, 0], [5, 0], [5, 2], [0, 2]],
        [[0, 1.9], [1, 1.9], [1, 15], [0, 15]],
        [[4, 1.9], [5, 1.9], [5, 15], [4, 15]],
    ),
}
# A 0.35 mm sheet either alone or supported by 3 mm thick roots.
# A wall link at each end is insufficient if the whole middle is lost.
FOILS = ("thin-foil", "rooted-foil", "two-roots")
COOLING_LIMITS = (*SINKS, *CHANNELS, "heated-ring")


def require(works, message):
    if not works:
        raise ValueError(message)


def expected_axis(name):
    if name in AXIAL:
        return AXIAL[name][1]
    return "minus_x" if name == "submerged-sphere" else "plus_x"


def recipe(name, large=False):
    """Dimensions in mm, physical properties and speed in SI. Use only native CAD commands."""
    scale, speed = LARGE[name] if large and name in LARGE else (1, None)
    commands = []

    def send(command, **params):
        commands.append({"command": command, "params": params})

    def polygon(plane, points, body):
        send("sketch.create", plane=plane, name=f"Section{body}" if name in CHANNELS else "Section")
        for i in range(len(points)):
            start = f"e{i-1}.end" if i else points[0]
            end = points[i+1] if i + 1 < len(points) else "e0.start"
            send("sketch.line", points=[start, end], ids=[f"e{i}"])
        send("sketch.finish")

    def extrude(plane, points, distance, body):
        polygon(plane, points, body)
        options = {"operation": "new"} if name in CHANNELS else {}
        send("solid.extrude", distance=distance, body_name=body, **options)

    material = dict(name="Aluminium", young_pa=70e9, poisson=0.33, density_kg_m3=2700.0)
    if name in FOILS:
        title, body, study_id = "Air past a thin plate", "Foil", "example"
        if name == "thin-foil":
            send("solid.box", length=20, width=.35, height=10, corner=[0, 0, 0], body_name=body)
        else:
            points = [[0, 0], [3, 0], [3, 1], [1.675, 1]]
            if name == "two-roots":
                points += [[1.675, 9], [3, 9], [3, 10], [0, 10], [0, 9], [1.325, 9]]
            else:
                points += [[1.675, 10], [1.325, 10]]
            extrude("YZ", points + [[1.325, 1], [0, 1]], 20, body)
    elif name in CHANNELS:
        title, body, study_id = "Cooling through a 3 mm slot", "Part0", "example"
        material.update(conductivity_w_m_k=200.0, specific_heat_j_kg_k=900.0)
        for i, section in enumerate(CHANNELS[name]):
            extrude("YZ", section, 40, f"Part{i}")
    elif name in SINKS:
        title, body, study_id = "Heat sink in air", "Sink", "example"
        material.update(conductivity_w_m_k=200.0, specific_heat_j_kg_k=900.0)
        gap, count = SINKS[name]
        points = [[0, 0], [(count - 1) * (gap + 1) + 1, 0]]
        for index in reversed(range(count)):
            left = index * (gap + 1)
            points.extend([[left + 1, 15], [left, 15]])
            if index:
                points.extend([[left, 2], [left - gap, 2]])
        extrude("YZ", points, 40, body)
    elif name == "heated-ring":
        # E1 in the cooling log. Revolve a square section to create the
        # two circular rims and central passage in the published test.
        title, body, study_id = "Cooling of a square-section annulus", "Annulus", "example"
        material.update(conductivity_w_m_k=167.0, specific_heat_j_kg_k=900.0)
        polygon("XY", [[-8.5, 17], [8.5, 17], [8.5, 34], [-8.5, 34]], body)
        send("solid.revolve", sketch="Section", axis=dict(origin=[0, 0, 0], dir=[1, 0, 0]),
             operation="new", body_name=body)
    elif name in HEATED:
        title, body, study_id = "Flow past heated bar", "Block", "example"
        if name == "heated-cylinder":
            title, body = "Flow across heated cylinder", "Cylinder"
        elif name == "heated-plate":
            title = "Flow along heated plate"
        length, width, height = HEATED[name][3]
        material.update(conductivity_w_m_k=200.0, specific_heat_j_kg_k=900.0)
        if name == "heated-cylinder":
            send("solid.cylinder", radius=length / 2, height=height, body_name=body)
        else:
            send("solid.box", length=length, width=width, height=height, corner=[0, 0, 0], body_name=body)
    elif name in WINGS:
        # Original polygonal symmetric section, rotated about its quarter chord.
        angle = WINGS[name]
        title = {6: "Wing at +6°", 0: "Wing at 0°", -6: "Wing at −6°"}[angle]
        body, study_id = "Wing", "wing"
        half = [(0, 0), (.02, .03), (.08, .054), (.2, .071), (.3, .075),
                (.5, .065), (.75, .04), (.94, .012), (1, 0)]
        section = half + [(x, -y) for x, y in half[-2:0:-1]]
        c, s = math.cos(math.radians(angle)), math.sin(math.radians(angle))
        chord = 20.0 * scale
        points = [[(x - .25) * chord * c + y * chord * s, -(x - .25) * chord * s + y * chord * c]
                  for x, y in section]
        extrude("XY", points, 40.0 * scale, body)
    elif name in AXIAL:
        title, body, study_id = f"Submerged cylinder at Re {AXIAL[name][0]}", "Cylinder", "example"
        send("solid.cylinder", radius=10, height=60, body_name=body)
    elif name == "submerged-capsule":
        title, body, study_id = "Submerged capsule", "Capsule", "capsule"
        r, length, tip = 10 * scale, 25 * scale, 35 * scale
        send("sketch.create", plane="XY", name="Profile")
        send("sketch.line", points=[[-tip, 0], [tip, 0]], ids=["axis"])
        send("sketch.arc.center_point", center=[length, 0], start="axis.end", end=[length, r], id="stern")
        send("sketch.line", points=["stern.end", [-length, r]], ids=["side"])
        send("sketch.arc.center_point", center=[-length, 0], start="side.end", end="axis.start", id="bow")
        send("sketch.finish")
        send("solid.revolve", sketch="Profile", axis=dict(origin=[0, 0, 0], dir=[1, 0, 0]),
             operation="new", body_name=body)
    else:
        title = "Submerged sphere at Re 100" if name == "submerged-sphere" else "Air sphere at Re 20000"
        body, study_id = "P", "example"
        send("solid.sphere", radius=10, center=[0, 0, 0], body_name=body)
        material = dict(name="Steel", young_pa=200e9, poisson=.3, density_kg_m3=7850, yield_pa=250e6)

    water = name.startswith("submerged")
    rho, mu = (998.2, .001002) if water else (1.204, 1.825e-5)
    re = AXIAL[name][0] if name in AXIAL else (20000 if name == "sphere-in-air" else 100)
    flow = dict(kind="cfd_flow", mode="external", thermal_coupling=False,
                flow_axis=expected_axis(name),
                inlet_velocity_m_s=speed if large else re * mu / rho / .02)
    if name not in WINGS:  # The wing also checks the default air properties.
        flow.update(fluid_density_kg_m3=rho, fluid_viscosity_pa_s=mu)
    if name in HEATED or name in COOLING_LIMITS:
        flow.update(inlet_velocity_m_s=HEATED[name][0] if name in HEATED else 1.0,
                    thermal_coupling=True, inlet_temp_c=20.0,
                    fluid_conductivity_w_m_k=.0257, fluid_specific_heat_j_kg_k=1007.0, solid_heat_power_w=6.0)
    if name == "heated-ring":
        flow.update(inlet_velocity_m_s=3.34, solid_heat_power_w=5.)
    if name in FOILS:
        flow.update(inlet_velocity_m_s=.01, cell_size_m=.001)
    if name in COOLING_LIMITS or name in FOILS:
        # Keep a regression on an older worker short. The intended rejection
        # is a grid check before any time stepping, independent of this cap.
        flow.update(max_steps=50)
    if name in CHANNELS:
        flow.update(cell_size_m=.001)
    if water:
        flow.update(fluid_conductivity_w_m_k=.598, fluid_specific_heat_j_kg_k=4182.0)
    parts = dict(body=body, material=material)
    if name in CHANNELS and len(CHANNELS[name]) > 1:
        parts = dict(bodies=[
            dict(key=dict(definition=f"Part{i}", occurrence_path=[]), label=f"Part{i}",
                 use_cad_material=False, material=material, mesh=dict(target_size_m=.001, quadratic=True))
            for i in range(len(CHANNELS[name]))
        ])
    send("sim.study.create", id=study_id, name=title, analysis=flow, constraints=[], loads=[], **parts)
    return commands


def launch(args, design, commands, folder, result_name, *, create=False, expect_limit=False, all_results=False):
    """Keep all writes, including results from rejected runs, in this run's own directory."""
    plan, out = folder / (Path(result_name).stem + "-commands.json"), folder / result_name
    plan.write_text(json.dumps(commands, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    command = [args.cli, "run"]
    if not create:
        command.extend(["--in", design])
    command.extend([plan, "--results", "--param-check", "strict", "--json-out", out])
    if create:
        command.extend(["--save", design])
    result = subprocess.run(command, cwd=folder, text=True, capture_output=True,
                            env={**os.environ, "FIELDCRAFT_THREADS": str(args.threads), "RUST_MIN_STACK": "8388608"})
    if expect_limit:
        require(result.returncode != 0, f"{design.stem} unexpectedly produced a result on an unresolved grid")
        error = json.loads(out.read_text(encoding="utf-8"))["error"]
        if design.stem in FOILS:
            text = error["error"].lower()
            required = ["flow grid", "smaller cell size"]
            if design.stem == "thin-foil":
                required += ["the body has no exposed wall", "zero"]
            else:
                required += ["no nearby wall", "exposed surface"]
            require(error["command"] == "sim.solve" and all(s in text for s in required), str(error))
            print(f"{design.stem}  {error['error']}")
            return None
        if design.stem in CHANNELS:
            text = error["error"].lower()
            require(error["command"] == "sim.solve" and all(s in text for s in
                    ("cannot estimate cooling", "passage walls", "5.33 cells", "1 mm section")), str(error))
            if design.stem in ("channel-fins", "channel-overlap"):
                # Part0 is the two-millimetre base, not one of the thin fins.
                require("part0" not in text, f"Wrong part named in the cooling refusal: {error}")
            print(f"{design.stem}  {error['error']}")
            return None
        if design.stem in COOLING_LIMITS:
            required = ["reporting limit", "without heat"]
            if design.stem == "heated-ring":
                required += ["2.05 mm", "passage walls" if result_name == "res.json" else "above the limit"]
            elif result_name == "res.json":
                gap, _ = SINKS[design.stem]
                required.extend(["cannot estimate cooling", "unresolved gap", f"{gap} mm", "flow grid"])
            elif result_name == "walls.json":
                required.extend(["passage walls", "1 mm section"])
            else:
                required.append("above the limit of 4000000")
            text = error["error"].lower()
            require(error["command"] == "sim.solve" and all(part in text for part in required), str(error))
            require("automatic one" not in text and "use a cell size" not in text,
                    "A manual setting cannot resolve both the fins and the gap on this model")
            print(f"{design.stem}  {error['error']}")
            return None
        # The solver requires U h / ν <= 1200. A finer manual grid would exceed
        # the reporting budget for both of these bodies, even at that limit.
        stable = "0.606 mm" if design.stem in WINGS else "0.602 mm"
        reason = "above the limit of 4000000" if len(commands) > 1 else "cell Reynolds number"
        required = (reason, stable, "stability", "exceed the reporting limit")
        text = error["error"].lower()
        require(error["command"] == "sim.solve" and all(part.lower() in text for part in required), str(error))
        require("try auto" not in text, "A manual refusal recommended an infeasible automatic grid")
        print(f"{design.stem}  {error['error']}")
        return None
    if result.returncode:
        raise RuntimeError(f"{design.name} failed. {(result.stderr or result.stdout)[-1800:]}")
    results = json.loads(out.read_text(encoding="utf-8"))
    return results if all_results else results[-1]


def check_geometry(name, mass, study, large):
    """Check the reopened CAD bodies before spending time on an external solve."""
    bodies = mass["bodies"]
    count = len(CHANNELS[name]) if name in CHANNELS else 1
    require(not mass["skipped"] and len(bodies) == count,
            f"{name} has missing or unexpected CAD bodies")
    if name in CHANNELS:
        target = 40 * (5 * 2 + 2 * (13.1 if name == "channel-overlap" else 13))
        # Account for the two overlapping roots in the sum of body volumes.
        require(math.isclose(sum(b["volume"] for b in bodies), target, rel_tol=1e-6),
                f"{name} has a different channel cross section")
        return
    body, = bodies
    require(study["body"] == body["body"], f"{name} selects a different body")
    scale = LARGE[name][0] if large and name in LARGE else 1
    if name in WINGS:
        # Trapezoidal integration of the 20 mm polygonal profile gives
        # 40.036 mm². Its centroid lies aft of the quarter-chord pivot.
        target = 40.036 * 40
        x, y, z = body["center"]
        angle = math.degrees(math.atan2(-y, x))
        require(math.isclose(angle, WINGS[name], abs_tol=1e-5) and math.isclose(z, 20 * scale, rel_tol=1e-6),
                f"{name} has a different wing angle or span (measured {angle:g}°, midspan {z:g} mm)")
    elif name in FOILS:
        roots = {"thin-foil": 0, "rooted-foil": 1, "two-roots": 2}[name]
        target = 20 * (.35 * (10 - roots) + 3 * roots)
    elif name in SINKS:
        gap, count = SINKS[name]
        target = 40 * (2 * (count + gap * (count - 1)) + count * 13)
    elif name == "heated-ring":
        target = math.pi * (34**2 - 17**2) * 17
    elif name in AXIAL or name == "heated-cylinder":
        target = math.pi * 10**2 * (60 if name in AXIAL else 180)
    elif name in HEATED:
        target = math.prod(HEATED[name][3])
    else:
        # The capsule is a 50 mm cylinder with two hemispherical caps.
        barrel = 50 if name == "submerged-capsule" else 0
        target = math.pi * 10**2 * (barrel + 40 / 3)
    expected = target * scale**3
    require(math.isclose(body["volume"], expected, rel_tol=1e-6),
            f"{name} has volume {body['volume']:.8g} mm³, expected {expected:.8g} mm³")


def evaluate(name, c, a):
    require(c["mode"] == "external" and c["steady_converged"], f"{name} did not settle")
    require(c["convergence"]["averaged"] is True, f"{name} did not record time averages")
    fast_water = name == "submerged-capsule" and a["inlet_velocity_m_s"] == 1.0
    fast_wing = name in WINGS and a["inlet_velocity_m_s"] > 1
    monitored = {r["quantity"] for r in c["convergence"].get("residuals", [])}
    if "velocity" in monitored:
        require("total force vector" in monitored and "drag" not in monitored,
                "The short-window force vector was labelled as drag")
    expected_les = name == "sphere-in-air" or name in HEATED or fast_water or fast_wing
    require(c["smagorinsky_enabled"] is expected_les, f"{name} used an unexpected subgrid model")
    x, y, z = c["total_force_n"]
    require(all(map(math.isfinite, [x, y, z])), "Nonfinite force")
    drag = c["drag_force_n"]
    direction = -1 if a["flow_axis"].startswith("minus") else 1
    axial, lateral = (z, math.hypot(x, y)) if name in AXIAL else (x, math.hypot(y, z))
    require(drag > 0 and math.isclose(direction * axial, drag, rel_tol=1e-7), "Incorrect direction or drag")
    require(math.isclose(c["lift_force_n"], lateral, rel_tol=1e-7, abs_tol=drag * 1e-9),
            "Incorrect transverse force")
    if name in HEATED:
        # Nearly isothermal aluminium. Use the maximum temperature and
        # total exposed area, including both ends of the cylinder.
        length, width, height = (mm * .001 for mm in HEATED[name][3])
        if name == "heated-cylinder":
            area = math.pi * length * (height + length / 2)
        else:
            area = 2 * (length * width + length * height + width * height)
        rise = c["max_solid_temperature_c"] - a["inlet_temp_c"]
        require(math.isfinite(rise) and rise > 0, f"Invalid solid temperature rise {rise}")
        require(c.get("fluid_conductivity_factor", 1) == 1, "Raised fluid conductivity")
        nu = a["solid_heat_power_w"] * length / (a["fluid_conductivity_w_m_k"] * area * rise)
        reference = HEATED[name][2]
        error = nu / reference - 1
        check = f"Nu {nu:.4f} vs {reference}, {error:+.2%}. Peak temperature {c['max_solid_temperature_c']:.3f} °C"
        if name == "heated-cylinder":
            # The measured fit (17) at 2.2% turbulence is a separate
            # comparison. The solver imposes a uniform inlet.
            measured = .508 * .022**.174 * 22000**.647 * length / math.sqrt(area)
            check += f". Tunnel fit Nu {measured:.4f}, {nu / measured - 1:+.2%}"
        require(abs(error) <= .15, check)
        if name == "heated-plate":
            re = length * a["inlet_velocity_m_s"] * a["fluid_density_kg_m3"] / a["fluid_viscosity_pa_s"]
            pr = a["fluid_specific_heat_j_kg_k"] * a["fluid_viscosity_pa_s"] / a["fluid_conductivity_w_m_k"]
            exact = .664 * math.sqrt(re) * pr**(1 / 3)
            check += f". Laminar flat plate Nu {exact:.4f}, {nu / exact - 1:+.2%}"
            require(abs(nu / exact - 1) <= .15, check)
    elif name in WINGS:
        # Solver Re uses the 40 mm span. Airfoil Re uses the 20 mm chord.
        chord_re = 10000 if fast_wing else 100
        require(math.isclose(c["reynolds_number"], 2 * chord_re, rel_tol=1e-5),
                "Use the span for solver Re and the chord for airfoil Re")
        if WINGS[name] != 0:
            require(WINGS[name] * y > 0, "Unexpected signed force for wing angle")
        elif not fast_wing:
            require(abs(y) < drag * .01, "Unexpected cross-flow force on the level wing")
        check = f"Chord Re {chord_re}. Y force / drag {y / drag:+.2%}. Direction check only."
        if fast_wing and WINGS[name] == 0:
            check = f"Level wing at chord Re {chord_re}. Residual Y force / drag {y / drag:+.2%}. Diagnostic only."
    elif fast_water:
        require(math.isclose(c["reynolds_number"], 998.2 * .02 / .001002, rel_tol=1e-5),
                "Wrong Reynolds number for the faster capsule")
        check = f"Transverse force is {math.hypot(y, z) / drag:.2%} of drag. Direction is exploratory."
    elif name == "submerged-capsule":
        require(math.hypot(y, z) < drag * .01, "Unexpected lateral force on the symmetric capsule")
        check = "symmetry only"
    else:
        area = math.pi * .01**2
        cd = drag / (.5 * a["fluid_density_kg_m3"] * a["inlet_velocity_m_s"]**2 * area)
        if name in AXIAL:
            # Kharrouba, Pierson & Magnaudet, arxiv.org/abs/2103.07385,
            # equations 6–9. Simulation fit, not experimental measurements.
            re, ratio = AXIAL[name][0], 3.0
            require(math.isclose(c["reynolds_number"], re, rel_tol=1e-5), "Use diameter as the transverse size")
            front = .62 + 11.7 / (re**.9 * (1 + .004 * re**.9))
            rear = 2.05 * ratio**(-.25) / math.sqrt(re)
            shear = 16.45 * ratio**.7 * re**(-.8) + (4.1e-5 * ratio - 6e-4) * re
            reference, tolerance = front + rear + shear, .08
        # Clift, Grace & Weber sphere drag curve, the two relevant Reynolds number ranges.
        elif name == "submerged-sphere":
            reference, tolerance = 1.087, .05
        else:
            xlog = math.log10(20000)
            reference, tolerance = 10**(-1.9181 + .6370*xlog - .0636*xlog*xlog), .1
        error = cd / reference - 1
        require(abs(error) <= tolerance, f"{name} Cd {cd:.5f} outside {tolerance:.0%} of {reference:.5f}")
        check = f"Cd {cd:.5f} ({error:+.2%} vs {reference:.5f})"
    print(f"  F = ({x:.7g}, {y:.7g}, {z:.7g}) N, {check}")


def check_step_limits(name, folder, solve):
    """Compare complete windows on either side of the cap using the same CAD study."""
    plate = name == "heated-plate"
    window = 117 if plate else 250
    steps = (468, 469) if plate else (250, 251, 499, 500, 501)
    results = {}
    for limit in steps:
        destination = folder / str(limit)
        destination.mkdir()
        result = solve(destination, max_steps=limit)
        results[limit] = result
        check = result["convergence"]
        require(result["steps_run"] == limit and not result["steady_converged"] and
                check["averaged"] and check["stop_reason"] == "step_limit" and check["window_steps"] == window,
                f"Unexpected stopping point at {limit} steps: {check}")
        residuals = check.get("residuals", [])
        require(len(residuals) == (0 if limit < 2 * window else 2) and
                all(math.isfinite(r["value"]) for r in residuals),
                f"Only complete windows can be compared at {limit} steps: {check}")
        if limit % window:
            base = results[limit - limit % window]
            require(check == base["convergence"], "Trailing steps changed a completed-window comparison")
            if limit % window == 1:
                require(math.isclose(result["drag_force_n"], base["drag_force_n"], rel_tol=.001),
                        "One extra step changed drag by more than 0.1%")
    if plate:
        # This is a continuity check on a provisional result. The separate
        # heated-plate run tests the converged heat transfer coefficient.
        early, late = (r["max_solid_temperature_c"] for r in results.values())
        require(60 < early < 80 and abs(early - late) < .2, f"Temperature jump at step 469: {early} to {late}")
        print(f"  468 and 469 steps gave {early:.4f} and {late:.4f} °C. Both are provisional.")


def check(args, name, folder):
    design = (args.models or folder) / (name + ".sc")
    if args.models:
        nested = args.models / name / design.name
        require(not (design.is_file() and nested.is_file()), f"Found both {design} and {nested}")
        if nested.is_file():
            design = nested
        require(design.is_file(), f"Missing {name}.sc in {args.models} or its {name} subdirectory")
    else:
        launch(args, design, recipe(name, args.limits), folder, "build.json", create=True)
    queries = [{"command": cmd, "params": {}} for cmd in ("inspect.center_of_mass", "sim.study.list")]
    mass, listing = launch(args, design, queries, folder, "study.json", all_results=True)
    study, = listing["studies"]
    check_geometry(name, mass, study, args.limits)
    a = study["analysis"]
    require(a["kind"] == "cfd_flow" and a["mode"] == "external", "Expected an external flow study")
    powered = name in HEATED or name in COOLING_LIMITS
    spacing = .001 if name in CHANNELS or name in FOILS else 0
    require(a["thermal_coupling"] == powered and a["cell_size_m"] == spacing, "Unexpected heating or grid")
    if name in CHANNELS:
        require(len(study.get("bodies") or [study.get("body")]) == len(CHANNELS[name]), "Different channel assembly")
    if name in HEATED:
        require((a["solid_heat_power_w"], a["inlet_temp_c"], a["fluid_conductivity_w_m_k"]) == (6, 20, .0257),
                "Different heating conditions")
    require(a["flow_axis"] == expected_axis(name), "Unexpected flow direction")
    water = name.startswith("submerged")
    require(math.isclose(a["fluid_density_kg_m3"], 998.2 if water else 1.204), "Unexpected fluid density")
    require(math.isclose(a["fluid_viscosity_pa_s"], .001002 if water else 1.825e-5), "Unexpected viscosity")
    if not args.limits:
        length = HEATED[name][3][0] * .001 if name in HEATED else .02
        re = a["fluid_density_kg_m3"] * a["inlet_velocity_m_s"] * length / a["fluid_viscosity_pa_s"]
        target = HEATED[name][1] if name in HEATED else (20000 if name == "sphere-in-air" else 100)
        if name in AXIAL:
            target = AXIAL[name][0]
        require(math.isclose(re, target, rel_tol=.001), "Unexpected Reynolds number")
    if args.inspect:
        print(f"{design.name}  {study['name']}, {a['flow_axis']}, {a['inlet_velocity_m_s']:.8g} m/s")
        return

    def solve(work, **changes):
        settings = dict(a, **changes)
        plan = []
        if changes:
            plan.append({"command": "sim.study.update", "params": {"id": study["id"], "analysis": settings}})
        plan.append({"command": "sim.solve", "params": {
            "study_id": study["id"], "worker_bin": args.worker, "max_threads": args.threads,
            "cache_dir": str(work / "cache"), "bypass_cache": True,
        }})
        start = time.monotonic()
        reply = launch(args, design, plan, work, "res.json", expect_limit=args.limits)
        if args.limits and name in FOILS:
            if name == "two-roots":
                # Here the stepped fluid neighbors of the two thick roots
                # reach across the missing span. Check the solid end too.
                for mm in (4.5, 5):
                    update = {"command": "sim.study.update",
                              "params": {"id": study["id"], "analysis": dict(a, cell_size_m=.001 * mm)}}
                    launch(args, design, [update, *plan], work, f"roots-{mm}.json", expect_limit=True)
            return None
        if args.limits and name in COOLING_LIMITS:
            if name == "heated-ring":
                update = {"command": "sim.study.update",
                          "params": {"id": study["id"], "analysis": dict(a, cell_size_m=.00205)}}
                launch(args, design, [update, *plan], work, "manual.json", expect_limit=True)
            if name == "sink-spaced":
                # At 1 mm the passage opens but the wall shell drops out.
                # Finer still exceeds the reporting limit. Neither setting
                # may send the user back to the rejected automatic grid.
                for size, result in [(.001, "walls.json"), (.00089, "report-limit.json")]:
                    update = {"command": "sim.study.update",
                              "params": {"id": study["id"], "analysis": dict(a, cell_size_m=size)}}
                    launch(args, design, [update, *plan], work, result, expect_limit=True)
            return None
        if args.limits:
            # Reproduce the manual-grid error too. It used to send the user
            # back to Auto even though we just established that Auto fails.
            edit = {"command": "sim.study.update",
                    "params": {"id": study["id"], "analysis": dict(a, cell_size_m=.0016)}}
            launch(args, design, [edit, *plan], work, "manual.json", expect_limit=True)
            return None
        require(not reply["cached"], "A fresh solve was requested")
        summary = reply["summary"]
        c = summary["cfd"]
        if not args.step_limits:
            evaluate(name, c, settings)
        if settings.get("cell_size_m"):
            require(math.isclose(c["cell_size_m"], settings["cell_size_m"]), "Unexpected manual grid")
        for warning in summary.get("warnings", []):
            if "time means over" in warning:
                require("earlier total force" in warning, "Missing transverse force scale")
        # Repeat temporary edits before reading the pinned result. Reporting
        # must never trigger a re-solve.
        report_file = work / "flow.html"
        digest = reply["staleness"]["solve_hash"]
        commands = plan[:-1] + [{"command": "sim.report.html", "params": {
            "study_id": study["id"], "worker_bin": args.worker, "cache_dir": str(work / "cache"),
            "solve_hash": digest, "out_path": str(report_file),
        }}]
        report = launch(args, design, commands, work, "report.json")
        # The wire format omits false fresh_solve flags and empty warning lists.
        require(report.get("fresh_solve", False) is False and report["solve_hash"] == digest,
                "Report did not use the saved result")
        require(report.get("warnings", []) == summary.get("warnings", []), "A solver warning was lost in the report")
        html = report_file.read_text(encoding="utf-8")
        require("Result source</th><td>Cache" in html, "HTML did not confirm a cached result")
        if name in WINGS:
            # Comparing two empty warning lists cannot catch a suppressed
            # resolution warning. Look for the warning in each output.
            for phrase in ("thinner than a flow cell", "false lift or side force"):
                require(any(phrase in w for w in summary.get("warnings", [])), f"Missing wing warning: {phrase}")
                require(phrase in html, f"Missing wing warning in HTML: {phrase}")
        residuals = c["convergence"].get("residuals", [])
        if name in AXIAL:
            # These CAD cases used to report the velocity interval (227 steps)
            # for the force comparison too, even though it used 681 steps.
            require(any("window_steps" in r for r in residuals), "Lost the longer force comparison")
        for residual in residuals:
            if "window_steps" in residual:
                base = c["convergence"]["window_steps"]
                steps = residual["window_steps"]
                require(residual["quantity"] == "total force vector" and steps == 3 * base, "Wrong force interval")
                require(f"Force comparison interval</th><td>{steps} steps" in html and
                        f"Velocity comparison interval</th><td>{base} steps" in html, "Lost a comparison interval")
                print(f"  Force compared over {steps} steps per interval, velocity over {base}.")
        model = "Smagorinsky (LES)" if c["smagorinsky_enabled"] else "No subgrid model"
        require(f"Turbulence model used</th><td>{model}" in html, "Report shows the wrong turbulence model")
        if args.step_limits:
            require("time averages did not converge" in html and "Not converged after" in html,
                    "Report must identify provisional averages")
            if c["steps_run"] % c["convergence"]["window_steps"]:
                require("incomplete interval" in html, "Missing explanation of a partial interval")
            if c["steps_run"] < 2 * c["convergence"]["window_steps"]:
                require("too few samples" in html and "largest residual" not in html,
                        "Need two complete intervals for a residual")
        else:
            require("time averages converged" in html and "steady state reached" not in html,
                    "Report confuses time averages with steady flow")
        print(f"  {c['steps_run']} steps, {time.monotonic()-start:.1f} s.  {summary['worker_fingerprint']}")
        for warning in summary.get("warnings", []):
            print("  ", warning, flush=True)
        return c

    unit = "thread" if args.threads == 1 else "threads"
    print(f"Solving {name} with {args.threads} {unit}", flush=True)
    if args.step_limits:
        return check_step_limits(name, folder, solve)

    def compare_grid(baseline, directory, spacing, **settings):
        fine = folder / directory
        fine.mkdir()
        refined = solve(fine, cell_size_m=spacing, **settings)
        require(refined["cell_size_m"] < baseline["cell_size_m"], "Automatic cell spacing has changed")
        drag_change = refined["drag_force_n"] / baseline["drag_force_n"] - 1
        if WINGS.get(name):
            y_change = refined["total_force_n"][1] / baseline["total_force_n"][1] - 1
            print(f"  Drag change {drag_change:+.2%}. Y force change {y_change:+.2%}.")
        else:
            print(f"  Drag change {drag_change:+.2%}. Compare the signed transverse components above.")
        return refined

    c = solve(folder)
    if args.refine_wing and name == "wing-plus-6":
        print("  Checking the same +6° wing at 0.750 mm", flush=True)
        compare_grid(c, "refined", .00075)
    if (args.compare_wing and name in WINGS) or (args.compare_capsule and name == "submerged-capsule"):
        speed = 10000 * a["fluid_viscosity_pa_s"] / (a["fluid_density_kg_m3"] * .020) if name in WINGS else 1.0
        print(f"  Repeating {name} at {speed:.6g} m/s", flush=True)
        auto = folder / "fast"
        auto.mkdir()
        baseline = solve(auto, inlet_velocity_m_s=speed)
        if name == "submerged-capsule":
            compare_grid(baseline, "fast-fine", .0015, inlet_velocity_m_s=speed)
        else:
            fine = None
            if args.refine_wing and name in ("wing-plus-6", "wing-level"):
                fine = compare_grid(baseline, "fast-fine", .00075, inlet_velocity_m_s=speed)
            return baseline, fine


def wing_diagnostics(results):
    """Print each independent comparison at chord Re 10,000, including misses."""
    missed = 0

    def compare(label, value, limit):
        nonlocal missed
        ok = abs(value) < limit
        missed += int(not ok)
        print(f"  {'Within limit' if ok else 'MISS'}  {label} {value:+.2%} (target magnitude < {limit:.0%})")

    if 0 in results:
        for grid, run in zip(("Auto", "0.750 mm"), results[0]):
            if run:
                compare(f"Level wing, {grid}, signed Y / drag", run["total_force_n"][1] / run["drag_force_n"], .01)
    if 6 in results and -6 in results:
        for axis, label in enumerate(("drag", "Y force")):
            plus, minus = (abs(results[angle][0]["total_force_n"][axis]) for angle in (6, -6))
            compare(f"Auto, +6° vs −6° {label} magnitude, difference / pair mean",
                    (plus - minus) / ((plus + minus) / 2), .10)
    if 6 in results and results[6][1]:
        auto, refined = results[6]
        for axis, label in enumerate(("drag", "Y force")):
            compare(f"+6°, 0.750 mm vs Auto, change in {label}",
                    refined["total_force_n"][axis] / auto["total_force_n"][axis] - 1, .10)
    return missed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", default="solidcraft-cli", help="path to the FEA-enabled SolidCraft CLI")
    parser.add_argument("--worker", default="fea-worker", help="path to the matching release worker")
    parser.add_argument("--threads", type=int, default=2, help="solver threads per run (default 2)")
    parser.add_argument("--models", type=Path, help="reuse flow designs from a saved run or an example pack")
    parser.add_argument("--save", type=Path, help="retain designs and outputs inside a new directory")
    parser.add_argument("--compare-capsule", action="store_true", help="also run a submerged capsule at 1 m/s on two grids")
    parser.add_argument("--compare-wing", action="store_true", help="also run the selected wing angles at chord Re 10,000")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--case", choices=(*CASES, *HEATED, *AXIAL), action="append", help="one or more cases (default submerged-sphere)")
    group.add_argument("--all", action="store_true", help="run all six flow-only designs, including the longer fast-air solve")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--inspect", action="store_true", help="check the models and settings without a worker")
    mode.add_argument("--refine-wing", action="store_true", help="repeat the +6° wing at 0.750 mm and also the fast level wing if selected")
    mode.add_argument("--limits", action="store_true", help="check large models, a thin plate, unresolved fins, multi-body passages and a heated annulus")
    mode.add_argument("--step-limits", action="store_true", help="compare incomplete averaging intervals on a sphere and heated plate")
    args = parser.parse_args()
    require(args.threads >= 1, "Choose a positive thread count")
    require(not (args.limits or args.step_limits) or not (args.models or args.case or args.all),
            "--limits and --step-limits each build their own models")
    require(not (args.compare_wing or args.compare_capsule) or not (args.limits or args.step_limits or args.inspect),
            "Speed comparisons require a complete solve")
    for key in (["cli"] if args.inspect else ["cli", "worker"]):
        binary = shutil.which(getattr(args, key))
        require(binary, "Cannot find executable " + getattr(args, key))
        setattr(args, key, str(Path(binary).resolve()))
    if args.models:
        args.models = args.models.resolve()
    chosen = []
    if args.compare_wing:
        chosen.extend(WINGS)
    elif args.refine_wing:
        chosen.append("wing-plus-6")
    if args.compare_capsule:
        chosen.append("submerged-capsule")
    names = chosen or [CASES[0]]
    if args.limits:
        names = (*LARGE, *COOLING_LIMITS, *FOILS)
    elif args.step_limits:
        names = ("submerged-sphere", "heated-plate")
    elif args.case:
        names = tuple(dict.fromkeys(args.case))
    elif args.all or args.inspect:
        names = CASES
    require(not args.refine_wing or "wing-plus-6" in names, "--refine-wing requires wing-plus-6 or --all")
    require(not args.compare_wing or any(n in WINGS for n in names), "--compare-wing requires a wing case or --all")
    require(not args.compare_capsule or "submerged-capsule" in names,
            "--compare-capsule requires submerged-capsule or --all")
    if args.save:
        args.save = args.save.resolve()
        args.save.mkdir(parents=True)
    fast_wings = {}
    for name in names:
        if args.save:
            folder = args.save / name
            folder.mkdir()
            result = check(args, name, folder)
        else:
            with tempfile.TemporaryDirectory(prefix="flow-example-") as work:
                result = check(args, name, Path(work))
        if args.compare_wing and name in WINGS:
            fast_wings[WINGS[name]] = result
    plural = "" if len(names) == 1 else "s"
    if args.inspect:
        print(f"Checked geometry and settings for {len(names)} saved design{plural}. No solver was run.")
    elif args.step_limits:
        print("Passed seven deliberately truncated runs. None reached convergence.")
    elif args.limits:
        print("The two large bodies, three heat sinks, four channel assemblies, heated ring and three foils reported the expected grid limits.")
    elif fast_wings:
        print("Wing diagnostics at chord Re 10,000")
        misses = wing_diagnostics(fast_wings)
        status = f"{misses} missed diagnostic target" + ("" if misses == 1 else "s")
        print(f"Completed {len(names)} case{plural} with {status}. "
              "These checks do not validate wing lift, stall or hull resistance.")
    else:
        print(f"Passed {len(names)} case{plural}. These checks do not validate wing lift, stall or hull resistance.")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, RuntimeError, ValueError) as error:
        sys.exit(f"Check failed. {error}")
