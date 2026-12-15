#!/usr/bin/env python3
"""End-to-end test of the LandXML export (and the corridor in the IFC 4.3
export) in Open CAD Studio.

Runs its own Open CAD Studio (REST on --port, default 18813) with an
isolated configuration folder (``XDG_CONFIG_HOME``), so the plugin
installed for daily use is left alone. A window appears.

Builds a small civil model in Dordrecht (``GIS_SITE RD 104885 425320 200
150 Dordrecht``):

  tin          CIV_TIN BRON=AHN: the existing ground (status B)
  points       CIV_POINT: two survey points with code
  axis         CIV_ALIGNMENT PI=… R=…: an alignment from PIs with a curve
  profiles     CIV_LONG_PROFILE and CIV_DESIGN_PROFILE (PVIs, curves)
  corridor     CIV_CORRIDOR SJABLOON=weg: design TIN (N), feature lines
  landxml      CIV_LANDXML_EXPORT … ALLES, validated against the LandXML
               1.2 XSD
  round trip   the file read back with CIV_LANDXML into a new drawing
  ifc          CIV_IFC BESTAND=… (main's IFC 4.3 export), opened and
               validated with ifcopenshell (schema and EXPRESS rules),
               alignment lengths, stations and georeferencing read back; the
               corridor as IfcRoad with road parts, courses and earthwork
               bodies, their volumes against the corridor's own
  selection    only the selected axis is exported
  millimetres  a drawing in mm with a relative site: the same lengths

Validation needs a venv with lxml and ifcopenshell (PyPI) under
target/e2e-uitwisseling/venv (see uitwisseling_check.py). Nothing is
uploaded anywhere.

Usage
  python3 tests/e2e/uitwisseling_e2e.py [--ocs PATH] [--port 18813]
  python3 tests/e2e/uitwisseling_e2e.py --height-references [--ahn]
  python3 tests/e2e/uitwisseling_e2e.py --survey-sources [--online]

The last two commands are offline. With --ahn the height checks also run
the sewer checks that fetch AHN from PDOK. With --online the survey checks
also download NSGI's RD correction grid and EPSG definitions. Set OCS_BIN and
OCS_BUNDLED_PLUGINS_DIR to the host and a directory with both plugins.
No GUI or venv is needed.

The report goes to target/e2e-uitwisseling/rapport.md.
"""

import argparse
import contextlib
import json
import math
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import xml.etree.ElementTree as ET
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ocs_e2e  # noqa: E402

REPO = ocs_e2e.REPO
OUT = REPO / "target" / "e2e-uitwisseling"
VENV_PY = OUT / "venv" / "bin" / "python"
SITE = (104885.0, 425320.0)


def install(xdg):
    env = dict(os.environ, XDG_CONFIG_HOME=str(xdg))
    subprocess.run(["bash", str(REPO / "scripts" / "install.sh")], check=True, env=env, cwd=REPO)


def check(**files):
    args = [str(VENV_PY), str(REPO / "tests" / "e2e" / "uitwisseling_check.py")]
    for k, v in files.items():
        args += [f"--{k}", str(v)]
    r = subprocess.run(args, capture_output=True, text=True, timeout=900)
    try:
        return json.loads(r.stdout)
    except ValueError:
        raise RuntimeError(f"uitwisseling_check.py: {r.stderr[-800:]}")


def height_references(root, ahn=False):
    """Follow survey heights through design, DWG reopen and exchange.
    With `ahn` the sewer cases that fetch AHN from PDOK run as well."""
    from infra_objects import drawing, fields

    def landxml(name, body, datum, system=""):
        vertical = (f' verticalDatum="{datum}"' if datum else "") + (f' verticalCoordinateSystemName="{system}"' if system else "")
        crs = f'<CoordinateSystem{vertical}/>' if vertical else ""
        path = root / (name + ".xml")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(f"""<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
          <Units><Metric linearUnit="meter"/></Units>{crs}{body}</LandXML>""", encoding="utf-8")
        return path

    def surface(name, height, datum, east=None, system="", xy=((0, 0), (20, 0), (0, 10))):
        points = "".join(f'<P id="{i}">{y} {x} {east if i == 2 and east is not None else height}</P>'
                         for i, (x, y) in enumerate(xy, 1))
        return landxml(name, f"""<Surfaces><Surface name="Ground" state="existing"><Definition surfType="TIN">
          <Pnts>{points}</Pnts><Faces><F>1 2 3</F></Faces></Definition></Surface></Surfaces>""", datum, system)

    def point(name, x, y, datum, system=""):
        return landxml(name, f'<CgPoints><CgPoint name="{name}">{y} {x} 4</CgPoint></CgPoints>', datum, system)

    def handles(kind):
        return [e["handle"] for e in send("query")["entities"] if e["type"] == kind]

    def result(key):
        file = root / "OpenCADStudio" / "open-infra" / "api" / (key + ".json")
        return json.loads(file.read_text(encoding="utf-8"))

    pier = surface("pier", 10, "Pier")
    # Horizontal work has no vertical record. A name from an observation
    # must be usable as the exact previous name, including literal quotes.
    with drawing(root) as (send, run):
        doc = (REPO / "tests/fixtures/landxml/site.xml").read_text()
        axis = landxml("axis", doc[doc.index("<Alignments>"):doc.index("</LandXML>")], "", "x" * 240)
        run(f"CIV_LANDXML {axis}", "alignment")
        quoted = point("Ref", 2, 1, "Pier &quot;7&quot;")
        run(f"CIV_LANDXML {quoted}", "quoted")
        h, = handles("Point")
        # The second point needs a ground that is not there. The first,
        # with its own Z, must not stay behind from the refused command.
        run("CIV_POINT 4,3,2 3,2 NR=P", "halfPlaced", success=False)
        assert handles("Point") == [h]
        send("select", handles=[h])
        run('CIV_HEIGHT_REFERENCE VAN="Pier ""7""" DATUM="Pier 7" ONTGRENDEL=ja', "quotedEdit")
        assert 'oi.height.v1.prior.datum=Pier "7"' in fields(send, h, "OPENINFRA")

    with drawing(root) as (send, run):
        for path in (point("A", 0, 0, "NAP", "NAP height"), point("B", 10, 0, "NAP", "NAP height (EPSG:5709)"),
                     point("C", 0, 10, "", "NAP height")):
            run(f"CIV_LANDXML {path}", path.stem)
        run("CIV_TIN BRON=PUNTEN", "sameZero")
        assert "oi.height.v1.datum=NAP" in fields(send, handles("Mesh")[0], "OPENINFRA")

    # Two adjacent surveys spell the system of NAP differently. The design
    # of 24 m² crosses their shared edge and names the system only.
    with drawing(root) as (send, run):
        run(f"CIV_LANDXML {surface('west', 10, 'NAP', system='NAP height')}", "west")
        east = surface("east", 10, "NAP", system="NAP height (EPSG:5709)", xy=((20, 0), (20, 10), (0, 10)))
        run(f"CIV_LANDXML {east}", "east")
        design = surface("crossing", 11, "", system="NAP height", xy=((2, 1), (9, 5), (4, 9)))
        run(f"CIV_LANDXML {design} STATUS=N", "crossing")
        for key, command in (("gridJoined", "CIV_VOLUME"), ("exactJoined", "CIV_VOLUME_TIN KAART=nee")):
            run(command, key)
            assert math.isclose(result(key)["data"]["ophogen_m3"], 24, rel_tol=0.02), result(key)

    # The two surveys name only the system. A design 1 m higher on each
    # links both spellings to NAP, so the 200 m² compare as one ground.
    with drawing(root) as (send, run):
        for name, height, datum, status in (("westGround", 10, "", ""), ("westDesign", 11, "NAP", " STATUS=N")):
            run(f"CIV_LANDXML {surface(name, height, datum, system='NAP height')}{status}", name)
            east = surface(name.replace("west", "east"), height, datum, system="NAP height (EPSG:5709)", xy=((20, 0), (20, 10), (0, 10)))
            run(f"CIV_LANDXML {east}{status}", name.replace("west", "east"))
        for key, command in (("gridLinked", "CIV_VOLUME"), ("exactLinked", "CIV_VOLUME_TIN KAART=nee")):
            run(command, key)
            assert math.isclose(result(key)["data"]["ophogen_m3"], 200, rel_tol=0.02), result(key)

    with drawing(root) as (send, run):
        run(f"CIV_LANDXML {pier}", "sampleGround")
        run("CIV_POINT 3,2 NR=X", "sample")
        run("CIV_POINT 4,3,2 NR=Y", "manual")
        auto, manual = handles("Point")
        assert "oi.height.v1.datum=Pier" in fields(send, auto, "OPENINFRA")
        assert "oi.height.v1.datum=Pier" not in fields(send, manual, "OPENINFRA")
        for path in (point("A", 0, 0, "Yard"), point("B", 8, 0, "Yard")):
            run(f"CIV_LANDXML {path}", path.stem)
        send("select", handles=[h for h in handles("Point") if h != manual])
        run("CIV_TIN BRON=SELECTIE STATUS=N", "sampleConflict", success=False)
        assert all(name in result("sampleConflict")["message"] for name in ("Yard", "Pier"))

    # The code joins three observations. Only two have a measured Z.
    for z in ("", "0"):
        with drawing(root) as (send, run):
            codes = root / "codes.csv"
            codes.write_text(f"A,0,0,4,LBRK1 B\nB,10,0,4,LBRK1\nC,0,10,{z},LBRK1\n")
            run(f"CIV_POINTS_IMPORT {codes} FORMAAT=PENZD DATUM=Pier CODES=ja", "coded")
            assert handles("Polyline3D" if z else "Polyline")
            if z:
                # The breakline stays on Pier while one of its observations
                # is. It follows when the last one is corrected to Yard.
                line, = handles("Polyline3D")
                by_number = {n: h for h in handles("Point") for n in "ABC" if f"puntnummer={n}" in fields(send, h, "OPENINFRA")}
                for key, numbers, datum in (("two", "AB", "Pier"), ("third", "C", "Yard")):
                    send("select", handles=[by_number[n] for n in numbers])
                    run("CIV_HEIGHT_REFERENCE VAN=Pier DATUM=Yard ONTGRENDEL=ja", key)
                    assert f"oi.height.v1.datum={datum}" in fields(send, line, "OPENINFRA")
                send("select", handles=[])
            run("CIV_TIN BRON=PUNTEN", "codedGround", success=bool(z))
            assert bool(handles("Mesh")) == bool(z)

    # Confirming all points of an undeclared import also declares their
    # breakline. A line from CIV_CODES_APPLY follows a correction as well,
    # also after DWG reopen.
    codes.write_text("A,0,0,4,LBRK1 B\nB,10,0,4,LBRK1\nC,0,10,0,LBRK1\n")
    for key, imported, correction in (("confirmed", "CODES=ja", "DATUM=Yard"), ("applied", "DATUM=Pier", "VAN=Pier DATUM=Yard")):
        with drawing(root) as (send, run):
            run(f"CIV_POINTS_IMPORT {codes} FORMAAT=PENZD {imported}", key)
            if "CODES" not in imported:
                run("CIV_CODES_APPLY", key + "Codes")
            assert not send("save", path=str(root / (key + ".dwg"))).get("dropped_on_save")
        with drawing(root, root / (key + ".dwg")) as (send, run):
            send("select", handles=handles("Point"))
            run(f"CIV_HEIGHT_REFERENCE {correction} ONTGRENDEL=ja", key + "Points")
            line, = handles("Polyline3D")
            assert "oi.height.v1.datum=Yard" in fields(send, line, "OPENINFRA"), key
            send("select", handles=[])
            run("CIV_TIN BRON=PUNTEN", key + "Ground")
            assert "hoogtereferentie_melding" not in result(key + "Ground")["data"], result(key + "Ground")

    for datum in ("", "Yard"):
        dwg = root / ((datum or "undeclared") + ".dwg")
        with drawing(root) as (send, run):
            run("GIS_SITE RD 155000 463000 100 100 Pier", "site")
            run(f"CIV_LANDXML {pier}", "first")
            run(f"CIV_LANDXML {surface('revision', 11, datum)}", "second")
            assert not send("save", path=str(dwg)).get("dropped_on_save")
        with drawing(root, dwg) as (send, run):
            meshes = [e["handle"] for e in send("query")["entities"] if e["type"] == "Mesh"]
            assert len(meshes) == 2, meshes
            for key, command in (("grid", "CIV_VOLUME"), ("exact", "CIV_VOLUME_TIN KAART=nee")):
                send("select", handles=[meshes[1]])
                before = send("query")["entities"]
                run(command, key, success=not datum)
                reply = result(key)
                if datum:
                    assert "Pier" in reply["message"] and "Yard" in reply["message"], reply
                    assert send("query")["entities"] == before
                else:
                    # The selected B mesh is the design. Its own triangles
                    # cannot also contribute to the existing ground.
                    data = reply["data"]
                    assert math.isclose(data["ophogen_m3"], 100) and data["afgraven_m3"] == 0, reply
                    assert data["hoogtereferentie_melding"] in reply["message"], reply
            send("select", handles=[meshes[0]])
            run("CIV_ELEVATION_ANALYSIS", "one")
            send("select", handles=[])
            # Two surveys of the same place, 1 m apart: the later one lies
            # on top and covers the earlier one, so the whole ground is the
            # later one alone, whatever the earlier one's reference.
            # CIV_INFO shows the overlap and its step of 1 m.
            run("CIV_ELEVATION_ANALYSIS", "both")
            run("CIV_INFO", "diagnose")
            info = result("diagnose")
            overlap, = info["data"]["overlappingen"]
            assert math.isclose(overlap["grootste_verschil_m"], 1, abs_tol=1e-6) and "revision.xml" in overlap["boven"], overlap
            ground = info["data"]["terrein_bestaand"]
            assert ground["hoogte_min"] == 11 and not ground.get("conflict") and info["data"]["meetpunten"] == 0, info
            for key, selection in (("first_only", meshes[:1]), ("all_surfaces", meshes)):
                send("select", handles=selection)
                out = root / (key + ".xml")
                run(f"CIV_LANDXML_EXPORT PAD={out}", key)
                crs = ET.parse(out).find("{*}CoordinateSystem")
                assert crs is not None and crs.get("verticalDatum") == ("Pier" if len(selection) == 1 else None)
                assert bool(result(key)["data"].get("waarschuwing")) == (len(selection) > 1)
            if datum:
                # The surveyor has confirmed a mislabel on Yard. Resolve
                # that delivery, keeping the other one byte-for-byte intact.
                records = {e["handle"]: fields(send, e["handle"], "OPENINFRA") for e in send("query")["entities"]}
                yard_parts = [h for h, row in records.items() if "oi.height.v1.datum=Yard" in row]
                assert len(yard_parts) == 2, records
                send("select", handles=list(records))
                correction = "CIV_HEIGHT_REFERENCE VAN=Yard DATUM=Pier ONTGRENDEL=ja"
                run(correction, "mixed", success=False)
                send("select", handles=[meshes[1]])
                run(correction, "incomplete", success=False)
                assert records == {h: fields(send, h, "OPENINFRA") for h in records}
                send("select", handles=yard_parts)
                run(correction, "repair")
                for h, row in records.items():
                    changed = fields(send, h, "OPENINFRA")
                    if h in yard_parts:
                        assert "oi.height.v1.datum=Pier" in changed and "oi.height.v1.prior.datum=Yard" in changed
                    else:
                        assert changed == row
                send("select", handles=[meshes[1]])
                run("CIV_VOLUME_TIN KAART=nee", "repaired")
                assert math.isclose(result("repaired")["data"]["ophogen_m3"], 100)

    # Three revisions have identical file names, metadata and footprints.
    # The 100 m² triangle must never be measured twice against both bases.
    with drawing(root) as (send, run):
        run("GIS_SITE RD 155000 463000 400 400 Pier", "site")
        for i in range(3):
            run(f"CIV_LANDXML {surface(f'r{i}/survey', 10+i, 'Pier')}", f"survey{i}")
        assert not send("save", path=str(root / "revisions.dwg")).get("dropped_on_save")
    with drawing(root, root / "revisions.dwg") as (send, run):
        out = root / "revisions.ifc"
        run(f"CIV_IFC BESTAND={out}", "revisions")
        assert sum("IFCGEOGRAPHICELEMENT(" in line and ".TERRAIN." in line for line in out.read_text().splitlines()) == 3
        meshes = handles("Mesh")
        for key, command in (("gridOverlap", "CIV_VOLUME"), ("exactOverlap", "CIV_VOLUME_TIN KAART=nee")):
            # The latest revision against the rest: r1 lies on r0, so the
            # triangle is measured once, against r1.
            send("select", handles=meshes[2:])
            run(command, key)
            data = result(key)["data"]
            assert math.isclose(data["ophogen_m3"], 100) and data["afgraven_m3"] == 0, data
            # Two selected revisions are a pair: the first one read is the
            # ground. GROND= names the ground and reverses the comparison.
            send("select", handles=[meshes[0], meshes[2]])
            run(command, key + "Pair")
            data = result(key + "Pair")["data"]
            assert math.isclose(data["ophogen_m3"], 200) and data["afgraven_m3"] == 0, data
            assert data["ondergrond"] == meshes[0], data
            send("select", handles=[meshes[0]])
            run(f"{command} GROND={meshes[2]}", key + "Reversed")
            data = result(key + "Reversed")["data"]
            assert math.isclose(data["afgraven_m3"], 200) and data["ophogen_m3"] == 0, data
        latest = meshes[2:] + handles("Polyline3D")[2:]
        # A pad 100 m away lies on one survey. The overlapping revisions
        # are not under it and take no part in its volume.
        send("select", handles=[])
        run(f"CIV_LANDXML {surface('plain', 10, 'Pier', xy=((100, 0), (200, 0), (100, 100)))}", "plain")
        run("CIV_PLATEAU PUNTEN=120,10;140,10;140,30;120,30 PEIL=11 TALUD=1:2 NAAM=Kavel", "pad")
        run("CIV_VOLUME_TIN ONTWERP=BOUWRIJP KAART=nee", "padVolume")
        assert math.isclose(result("padVolume")["data"]["ophogen_m3"], result("pad")["data"]["ophogen_m3"], rel_tol=1e-6), result("padVolume")
        send("select", handles=latest)
        run("CIV_HEIGHT_REFERENCE DATUM=Yard VAN=Pier ONTGRENDEL=ja", "latest")
        assert ["oi.height.v1.datum=Yard" in fields(send, h, "OPENINFRA") for h in meshes] == [False, False, True]
        # A survey on Yard 100 m away is not under a second pad on Pier.
        run("CIV_PLATEAU PUNTEN=120,40;130,40;130,50;120,50 PEIL=11 TALUD=1:2 NAAM=Buur", "beside")
        assert result("beside")["data"]["ophogen_m3"] > 0, result("beside")

    # A selection of the existing ground itself must still find the design.
    with drawing(root) as (send, run):
        run("GIS_SITE RD 155000 463000 100 100 Pier", "site")
        run(f"CIV_LANDXML {pier} STATUS=B", "ground")
        meshes = [e["handle"] for e in send("query")["entities"] if e["type"] == "Mesh"]
        run(f"CIV_LANDXML {surface('design', 11, 'Pier')} STATUS=N", "proposal")
        for key, command in (("gridB", "CIV_VOLUME"), ("exactB", "CIV_VOLUME_TIN KAART=nee")):
            send("select", handles=meshes)
            run(command, key)
            data = result(key)["data"]
            assert math.isclose(data["ophogen_m3"], 100) and data["afgraven_m3"] == 0, data
        # A plain 3D line also carries elevations. It cannot inherit the
        # reference of the terrain by appearing beside it in the exchange.
        send("select", handles=[])
        send("run", cmd="3DPOLY 1,1,7 1,2,8 3,3,7  ")
        out = root / "line.ifc"
        run(f"CIV_IFC BESTAND={out}", "line")
        crs = next(line for line in out.read_text().splitlines() if "IFCPROJECTEDCRS(" in line)
        assert "'Pier'" not in crs and result("line")["data"]["waarschuwing"], crs

        # A second design elsewhere is irrelevant. COPY one metre east
        # retains the original ID and overlaps 90.25 m² of the footprint.
        original = next(e for e in send("query")["entities"] if e["type"] == "Mesh" and e["handle"] not in meshes)
        remote = surface("otherDesign", 12, "Yard", xy=((101, 0), (120, 0), (101, 10)))
        run(f"CIV_LANDXML {remote} STATUS=N", "otherDesign")
        send("select", handles=meshes)
        run("CIV_VOLUME_TIN KAART=nee", "nearby")
        assert math.isclose(result("nearby")["data"]["ophogen_m3"], 100)
        send("run", cmd=f"-LAYER UNLOCK {original['layer']} ")
        send("select", handles=[original["handle"]])
        assert send("run", cmd="COPY 0,0 1,0  ")["added"] == 1
        send("select", handles=meshes)
        run("CIV_VOLUME_TIN KAART=nee", "overlappingCopy", success=False)
        assert "overlap" in result("overlappingCopy")["message"].lower()
        send("select", handles=meshes + [original["handle"]])
        run("CIV_VOLUME_TIN KAART=nee", "chosenPair")
        assert math.isclose(result("chosenPair")["data"]["ophogen_m3"], 100)

    # A design of 102,400 points is stored as two meshes. A copy of the
    # second one is another terrain. Either original mesh still selects
    # the whole design of 31.9 x 31.9 m, 1 m above the ground. A copy of the
    # first one, made apart to another place, is a terrain of its own too:
    # each copy alone gives its own part of the volume, not the whole. The
    # whole design copied in one go and turned is one copy: either of its
    # tiles selects all of it.
    n = 320
    nodes = "".join(f'<P id="{r * n + c + 1}">{r / 10} {c / 10} 11</P>' for r in range(n) for c in range(n))
    faces = "".join(f"<F>{a} {a + 1} {a + n}</F><F>{a + 1} {a + n + 1} {a + n}</F>"
                    for r in range(n - 1) for a in range(r * n + 1, r * n + n))
    tiles = landxml("tiles", f"""<Surfaces><Surface name="Design"><Definition surfType="TIN">
      <Pnts>{nodes}</Pnts><Faces>{faces}</Faces></Definition></Surface></Surfaces>""", "Pier")
    with drawing(root) as (send, run):
        run(f"CIV_LANDXML {surface('under', 10, 'Pier', xy=((-10, -10), (500, -10), (-10, 500)))} STATUS=B", "under")
        run(f"CIV_LANDXML {tiles} STATUS=N", "tiles")
        first, last = [e for e in send("query")["entities"] if e["type"] == "Mesh"][1:]
        send("run", cmd=f"-LAYER UNLOCK {last['layer']} ")
        copies = []
        for tile, to in ((last, "200,0"), (first, "0,200")):
            before = {e["handle"] for e in send("query")["entities"]}
            send("select", handles=[tile["handle"]])
            assert send("run", cmd=f"COPY 0,0 {to}  ")["added"] == 1
            copies += [e["handle"] for e in send("query")["entities"] if e["handle"] not in before]
        before = {e["handle"] for e in send("query")["entities"]}
        send("select", handles=[first["handle"], last["handle"]])
        assert send("run", cmd="COPY 0,0 150,150  ")["added"] == 2
        turned = [e["handle"] for e in send("query")["entities"] if e["handle"] not in before]
        send("select", handles=turned)
        assert send("run", cmd="ROTATE 150,150 30")["status"] == "completed"
        assert not send("save", path=str(root / "tiles.dwg")).get("dropped_on_save")
    with drawing(root, root / "tiles.dwg") as (send, run):
        send("select", handles=[first["handle"]])
        run("CIV_VOLUME_TIN KAART=nee", "tileVolume")
        assert math.isclose(result("tileVolume")["data"]["ophogen_m3"], 31.9 ** 2, rel_tol=1e-6), result("tileVolume")
        apart = []
        for n, copy in enumerate(copies):
            send("select", handles=[copy])
            run("CIV_VOLUME_TIN KAART=nee", f"copyVolume{n}")
            apart.append(result(f"copyVolume{n}")["data"]["ophogen_m3"])
        assert all(0 < v < 31.9 ** 2 * 0.99 for v in apart) and math.isclose(sum(apart), 31.9 ** 2, rel_tol=1e-3), apart
        whole = []
        for n, copy in enumerate(turned):
            send("select", handles=[copy])
            run("CIV_VOLUME_TIN KAART=nee", f"turnedVolume{n}")
            whole.append(result(f"turnedVolume{n}")["data"]["ophogen_m3"])
        assert all(math.isclose(v, 31.9 ** 2, rel_tol=1e-6) for v in whole), ("a terrain copied whole and turned is one copy", whole)

    # A hand-drawn breakline contributes geometry, not a declaration.
    # The result must still remember the survey when compared with Yard.
    survey = root / "observations.xml"
    fixture = REPO / "tests" / "fixtures" / "landxml" / "survey-feet.xml"
    survey.write_text(fixture.read_text().replace("<CgPoints>", '<CoordinateSystem verticalDatum="Pier"/><CgPoints>'))
    with drawing(root) as (send, run):
        run(f"CIV_LANDXML {survey}", "observations")
        send("run", cmd="LINE 0,8,2 3,8,2 ")
        send("select", handles=[e["handle"] for e in send("query")["entities"]])
        run("CIV_TIN BRON=SELECTIE", "with_line")
        reply = result("with_line")
        assert reply["data"]["hoogtereferentie_melding"] in reply["message"], reply
        assert not send("save", path=str(root / "breakline.dwg")).get("dropped_on_save")
    with drawing(root, root / "breakline.dwg") as (send, run):
        send("select", handles=[e["handle"] for e in send("query")["entities"] if e["type"] == "Mesh"])
        out = root / "partial.xml"
        run(f"CIV_LANDXML_EXPORT PAD={out}", "partial")
        assert ET.parse(out).find(".//{*}Surface") is not None
        assert "verticalDatum" not in out.read_text() and result("partial")["data"]["waarschuwing"]
        # Yard lies on top but leaves a strip of Pier at x < 1 m: the whole
        # ground uses both and cannot have one reference.
        run(f"CIV_LANDXML {surface('other', 11, 'Yard', xy=((1, 0), (20, 0), (1, 10)))}", "other")
        send("select", handles=[])
        run("CIV_ELEVATION_ANALYSIS", "conflict", success=False)
        assert all(name in result("conflict")["message"] for name in ("Yard", "Pier"))
    print("Both volume methods, terrain selection and breakline warnings survived DWG reopen.")

    existing_ground(root, ahn)

    # The design covers the entire network. An unused fallback terrain
    # cannot change its datum or invalidate a saved cover calculation.
    with drawing(root) as (send, run):
        run(f"CIV_LANDXML {pier} STATUS=N", "primary")
        run("CIV_SEWER PUNTEN=1,2;8,2 DIAMETER=250 MATERIAAL=PVC VERHANG=4 STELSEL=DWA NAAM=cover MAAIVELD=ONTWERP BOB=6", "cover")
        far = surface("remote", 11, "Yard", xy=((101, 0), (120, 0), (101, 10)))
        run(f"CIV_LANDXML {far}", "remote")
        run("CIV_SEWER_UPDATE RIOOL=cover REFERENTIE=ONTWERP", "covered")
        # PVC wall 7.3 mm, invert 6.00 m, outside diameter 250 mm.
        assert math.isclose(result("covered")["data"]["leidingen"][0]["dekking_min"], 10 - (6 + .250 - .0073))
        assert not send("save", path=str(root / "cover.dwg")).get("dropped_on_save")
    with drawing(root, root / "cover.dwg") as (send, run):
        run(f"CIV_SEWER_EXPORT RIOOL=cover FORMAAT=CSV PAD={root / 'cover.csv'}", "savedCover")
        row = (root / "cover_leidingen.csv").read_text().splitlines()[1].split(";")
        assert row[14:16] == ["3,757", "0,80"], row

    if ahn:
        # A design on NAP covers half of a street in Dordrecht. AHN gives the
        # other half. A survey on Yard, 100 m away, is not under this sewer.
        with drawing(root) as (send, run):
            run("GIS_SITE RD 104885 425320 200 150 Dordrecht", "street")
            run(f"CIV_LANDXML {surface('yardSurvey', 11, 'Yard', xy=((104960, 425380), (104975, 425380), (104960, 425390)))}", "yardSurvey")
            half = surface("half", 2.5, "NAP", system="NAP height", xy=((104880, 425270), (104920, 425270), (104880, 425300)))
            run(f"CIV_LANDXML {half} STATUS=N", "half")
            run("CIV_SEWER PUNTEN=104910,425283;104850,425285 DIAMETER=250 MATERIAAL=PVC VERHANG=1:250 STELSEL=DWA NAAM=street MAAIVELD=ONTWERP", "filled")
            ground = result("filled")["data"]["maaiveld"]
            assert "AHN" in ground and "TIN N" in ground, result("filled")

        # The same half on Pier, with the sewer starting outside it. AHN
        # cannot fill the gap, so the profile draws without it.
        with drawing(root) as (send, run):
            run("GIS_SITE RD 104885 425320 200 150 Dordrecht", "localStreet")
            half = surface("pierHalf", 2.5, "Pier", xy=((104880, 425270), (104920, 425270), (104880, 425300)))
            run(f"CIV_LANDXML {half} STATUS=N", "pierHalf")
            run("CIV_SEWER PUNTEN=104850,425285;104890,425283 DIAMETER=250 MATERIAAL=PVC VERHANG=1:250 STELSEL=DWA NAAM=local MAAIVELD=ONTWERP", "local")
            assert "AHN" not in result("local")["data"]["maaiveld"], result("local")
            run("CIV_SEWER_PROFILE RIOOL=local", "localProfile")
            assert "AHN" not in result("localProfile")["message"], result("localProfile")

    # The only sampled terrain is at x=7. A first estimate at x=10
    # is not evidence for the next one at x=16 or for pipe cover.
    with drawing(root) as (send, run):
        patch = surface("patch", 10, "Pier", xy=((6.7, 9.7), (7.5, 9.7), (7, 10.6)))
        run(f"CIV_LANDXML {patch}", "patch")
        run("CIV_SEWER PUNTEN=10,10;16,10 DIAMETER=250 MATERIAAL=PVC VERHANG=4 STELSEL=DWA NAAM=edge", "edge")
        data = result("edge")["data"]
        assert [p["maaiveld_schatting_m"] for p in data["putten"]] == [3, 9], data
        assert data["leidingen"][0]["dekking_min"] is None

    # Ground at (x,2) rises by 0.1 m per metre and ends at x=16.
    # Moving P102 from x=8 to x=50 replaces the old level of 10.80 m
    # with an estimate of 11.60 m from the last sample, 34 m away.
    with drawing(root) as (send, run):
        run("GIS_SITE RD 155000 463000 100 100 Pier", "sewer_site")
        run(f"CIV_LANDXML {surface('slope', 10, 'Pier', 12)}", "sewer_ground")
        run("CIV_SEWER PUNTEN=1,2;8,2 DIAMETER=250 MATERIAAL=PVC VERHANG=4 STELSEL=DWA NAAM=gap", "gap")
        assert math.isclose(result("gap")["data"]["putten"][1]["maaiveld"], 10.8)
        handle = next(e["handle"] for e in send("query")["entities"] if "put=P102" in fields(send, e["handle"], "OPENINFRA"))
        send("select", handles=[handle])
        send("run", cmd="MOVE 0,0 42,0 ")
        run("CIV_SEWER_UPDATE RIOOL=gap", "moved")
        assert not send("save", path=str(root / "sewer.dwg")).get("dropped_on_save")
    with drawing(root, root / "sewer.dwg") as (send, run):
        run(f"CIV_SEWER_EXPORT RIOOL=gap FORMAAT=CSV PAD={root / 'gap.csv'}", "csv")
        for suffix in ("putten", "leidingen"):
            table = (root / f"gap_{suffix}.csv").read_text()
            assert "NAP" not in table and "Pier" in table, table
        records = [fields(send, e["handle"], "OPENINFRA") for e in send("query")["entities"]]
        manholes = [r for r in records if "rol=put" in r and "riool=gap" in r]
        assert len(manholes) == 2 and all("oi.height.v1.datum=Pier" in r for r in manholes)
        assert any("maaiveld=11.600" in r and "maaiveld_schatting_m=34.000" in r for r in manholes), manholes
        rows = (root / "gap_putten.csv").read_text().splitlines()
        assert sum(row.endswith(";Pier;34,000") and "11,600" in row.split(";") for row in rows) == 1, rows
        for fmt in ("GWSW", "HYDX"):
            out = root / ("gap.ttl" if fmt == "GWSW" else "gap_hydx")
            run(f"CIV_SEWER_EXPORT RIOOL=gap FORMAAT={fmt} PAD={out}", fmt.lower(), success=False)
            assert not out.exists() and all(name in result(fmt.lower())["message"] for name in ("Pier", "NAP"))
        run("CIV_SEWER_UPDATE RIOOL=gap", "again")
        for key in ("moved", "again"):
            reply = result(key)
            put = next(p for p in reply["data"]["putten"] if p["naam"] == "P102")
            assert math.isclose(put["maaiveld"], 11.6) and math.isclose(put["maaiveld_schatting_m"], 34), reply
            assert any("P102" in msg for msg in reply["data"]["waarschuwingen"]), reply

        def replace_ground(path, key):
            mesh, = [e for e in send("query")["entities"] if e["type"] == "Mesh"]
            send("run", cmd=f"-LAYER UNLOCK {mesh['layer']} ")
            send("select", handles=[mesh["handle"]])
            assert send("run", cmd="ERASE")["added"] == -1
            run(f"CIV_LANDXML {path}", key)

        def refuse(command, key):
            before = send("query")["entities"]
            run(command, key, success=False)
            assert all(name in result(key)["message"] for name in ("Yard", "Pier")), result(key)
            assert send("query")["entities"] == before

        check = "CIV_SEWER_CHECK RIOOL=gap Q=10"
        profile = "CIV_SEWER_PROFILE RIOOL=gap PLAATS=100,100"
        run(check, "gapCheck")
        findings = result("gapCheck")["data"]["bevindingen"]
        assert any(b["object"] == "P102" and "34" in b["tekst"] for b in findings), findings
        assert any(b["soort"] == "dekking" and b["ernst"] == "waarschuwing" for b in findings), findings
        run(profile, "initialProfile")
        report = Path(result("gapCheck")["data"]["csv"])
        original = report.read_bytes()

        # A check or profile uses the saved inverts. Only an explicit
        # redesign can replace them from a different survey.
        yard = surface("yard", 15, "Yard", 17)
        replace_ground(yard, "yardGround")
        refuse(check, "foreignGround")
        refuse(profile, "foreignProfile")
        assert report.read_bytes() == original
        run("CIV_SEWER PUNTEN=5,0.5;5,6 DIAMETER=250 MATERIAAL=PVC VERHANG=4 STELSEL=DWA NAAM=across", "across")
        replace_ground(root / "slope.xml", "pierAgain")
        # A conflicting crossing invalidates one clearance, not the
        # hydraulics of the pipe or the rest of the report.
        run(check, "foreignCrossing")
        data = result("foreignCrossing")["data"]
        crossing, = data["kruisingen"]
        assert crossing["ok"] is None and crossing["vrije_ruimte"] is None, crossing
        assert data["leidingen"] and any(b["soort"] == "dekking" for b in data["bevindingen"]), data
        assert any(b["soort"] == "kruising" and b["ernst"] == "waarschuwing"
                   and all(x in b["tekst"] for x in ("Pier", "Yard")) for b in data["bevindingen"])
        assert all(name in report.read_text() for name in ("Yard", "Pier"))
        replace_ground(yard, "yardAgain")
        run("CIV_SEWER_UPDATE RIOOL=gap", "redesign")
        redesigned = {p["naam"]: p for p in result("redesign")["data"]["putten"]}
        assert math.isclose(redesigned["P101"]["maaiveld"], 15.1), redesigned
        assert math.isclose(redesigned["P102"]["maaiveld"], 16.6), redesigned
        assert math.isclose(redesigned["P102"]["maaiveld_schatting_m"], 34), redesigned
        run(check, "sameReference")
        crossing, = result("sameReference")["data"]["kruisingen"]
        assert isinstance(crossing["ok"], bool) and math.isfinite(crossing["vrije_ruimte"]), crossing
    print("Estimated ground and the local reference are visible after DWG reopen and CSV export.")

    # A temporary manual ground level must not erase the supplied pipe
    # levels' reference or leave the next fully derived result uncertain.
    nap = surface("nap", 10, "NAP", 12, "NAP height")
    orox = root / "measured.orox.ttl"
    with drawing(root) as (send, run):
        run("GIS_SITE RD 25 3 100 100 Survey", "site")
        run(f"CIV_LANDXML {nap}", "survey")
        run("CIV_SEWER PUNTEN=1,2;8,2 DIAMETER=250 MATERIAAL=PVC VERHANG=4 STELSEL=DWA NAAM=survey", "build")
        run(f"CIV_SEWER_EXPORT RIOOL=survey FORMAAT=GWSW PAD={orox}", "deliver")
    # Without the height of its shaft a chamber has no body in IFC. Its
    # ground level is still on NAP and cannot be delivered as Pier.
    flat = root / "flat.orox.ttl"
    flat.write_text(re.sub(r"\n *\[ a gwsw:HoogtePut ; gwsw:hasValue \d+ \] ,", "", orox.read_text()))
    for source in (orox, flat):
        with drawing(root) as (send, run):
            run("GIS_SITE RD 25 3 100 100 Existing", "site")
            run(f"CIV_LANDXML {pier}", "local")
            run(f"CIV_SEWER_IMPORT {source}", "import")
            send("select", handles=handles("Mesh") + handles("Circle")[:1])
            out = root / "raw.ifc"
            run(f"CIV_IFC BESTAND={out} SELECTIE", "raw")
            text = out.read_text()
            assert "IFCDISTRIBUTIONCHAMBERELEMENT(" in text
            assert ("IFCEXTRUDEDAREASOLID(" in text) == (source is orox)
            assert "'Pier'" not in next(s for s in text.splitlines() if "IFCPROJECTEDCRS(" in s)
            assert all(name in result("raw")["message"] for name in ("NAP", "Pier"))
    with drawing(root) as (send, run):
        run("GIS_SITE RD 25 3 100 100 Existing", "site")
        run(f"CIV_LANDXML {nap}", "terrain")
        run(f"CIV_SEWER_IMPORT {orox}", "import")
        run("CIV_SEWER_GWSW NAAM=existing", "adopt")
        run("CIV_SEWER_UPDATE RIOOL=existing PUTNR=P101 MAAIVELD=10.4", "override")
        run(f"CIV_SEWER_EXPORT RIOOL=existing FORMAAT=CSV PAD={root / 'override.csv'}", "partial")
        assert "NAP" not in (root / "override_putten.csv").read_text()
        assert not send("save", path=str(root / "fixed.dwg")).get("dropped_on_save")
    with drawing(root, root / "fixed.dwg") as (send, run):
        run("CIV_SEWER_UPDATE RIOOL=existing PUTNR=P101 MAAIVELD=AUTO", "restore")
        run(f"CIV_SEWER_EXPORT RIOOL=existing FORMAAT=CSV PAD={root / 'restored.csv'}", "restored")
        for suffix in ("putten", "leidingen"):
            table = (root / f"restored_{suffix}.csv").read_text()
            assert "NAP" in table, table
        rows = (root / "restored_putten.csv").read_text().splitlines()
        assert any("P101" in row.split(";") and "10,100" in row.split(";") for row in rows), rows
    print("GWSW, manual override and return to sampled ground survived DWG reopen.")

    # A CSV survey can use a local zero even at an RD site. Declaring
    # the reference does not change elevations or fill a missing value.
    csv = root / "bank.csv"
    csv.write_text("A,0,0,0,K\nB,20,0,1,K\nC,0,10,2,K\nD,2,2,,K\n")
    with drawing(root) as (send, run):
        run("GIS_SITE RD 155000 463000 100 100 Pier", "site")
        run(f'CIV_POINTS_IMPORT {csv} FORMAAT=PENZD DATUM="Pier 7"', "measured")
        assert not send("save", path=str(root / "declared.dwg")).get("dropped_on_save")
    with drawing(root, root / "declared.dwg") as (send, run):
        points = [e["handle"] for e in send("query")["entities"] if e["type"] == "Point"]
        assert len(points) == 4, points
        records = [fields(send, h, "OPENINFRA") for h in points]
        assert all("oi.height.v1.datum=Pier 7" in p for p in records), records
        assert any("puntnummer=A" in p and "z=0.000" in p for p in records)
        assert any("puntnummer=D" in p and not any(k.startswith("z=") for k in p) for p in records)
        # A wrong declaration is corrected on a selection only. An
        # ordinary window selection also includes symbols and labels.
        run("CIV_HEIGHT_REFERENCE DATUM=Yard", "empty", success=False)
        send("select", handles=[e["handle"] for e in send("query")["entities"]])
        run("CIV_HEIGHT_REFERENCE DATUM=Yard", "ambiguous", success=False)
        assert "Pier 7" in result("ambiguous")["message"], result("ambiguous")
        correction = 'CIV_HEIGHT_REFERENCE VAN="Pier 7" DATUM=Yard'
        locks = {l["name"]: l["locked"] for l in send("layers")["layers"]}
        run(correction, "locked", success=False)
        assert [fields(send, h, "OPENINFRA") for h in points] == records
        run(correction + " ONTGRENDEL=ja", "correction")
        assert result("correction")["data"]["gewijzigd"] == 4
        assert {l["name"]: l["locked"] for l in send("layers")["layers"]} == locks
        updated = [fields(send, h, "OPENINFRA") for h in points]
        for before, after in zip(records, updated):
            assert "oi.height.v1.datum=Yard" in after and "oi.height.v1.prior.datum=Pier 7" in after
            assert all(k in after for k in before if not k.startswith("oi.height.")), (before, after)
        send("run", cmd="U")
        assert [fields(send, h, "OPENINFRA") for h in points] == records
        assert {l["name"]: l["locked"] for l in send("layers")["layers"]} == locks
        send("run", cmd="REDO")
        assert [fields(send, h, "OPENINFRA") for h in points] == updated
        assert {l["name"]: l["locked"] for l in send("layers")["layers"]} == locks
        send("select", handles=[])
        run("CIV_TIN BRON=PUNTEN", "bankTerrain")
        assert not send("save", path=str(root / "corrected.dwg")).get("dropped_on_save")
    with drawing(root, root / "corrected.dwg") as (send, run):
        out = root / "bank.xml"
        run(f"CIV_LANDXML_EXPORT PAD={out}", "bankDelivery")
        assert ET.parse(out).find("{*}CoordinateSystem").get("verticalDatum") == "Yard"
    print("A declared CSV, its corrected reference and its heights survived undo, redo and DWG reopen.")


def existing_ground(root, ahn=False):
    """The existing ground is an ordered composite of the current surveys:
    where several lie, the one on top gives the height, the others fill the
    rest. Every case runs in its own drawing; all are reported before the
    first failure is raised."""
    import traceback
    from infra_objects import drawing, fields

    work = root / "ground"
    work.mkdir(parents=True, exist_ok=True)

    def result(key):
        file = root / "OpenCADStudio" / "open-infra" / "api" / (key + ".json")
        return json.loads(file.read_text(encoding="utf-8"))

    def grid(name, xs, ys, z, origin=(155000, 463000), state=None):
        ids, pts, faces = {}, [], []
        for j, y in enumerate(ys):
            for i, x in enumerate(xs):
                ids[i, j] = len(pts) + 1
                pts.append(f'<P id="{len(pts) + 1}">{origin[1] + y} {origin[0] + x} {z(x, y):.3f}</P>')
        for j in range(len(ys) - 1):
            for i in range(len(xs) - 1):
                a, b, c, d = ids[i, j], ids[i + 1, j], ids[i + 1, j + 1], ids[i, j + 1]
                faces += [f"<F>{a} {b} {c}</F>", f"<F>{a} {c} {d}</F>"]
        st = f' state="{state}"' if state else ""
        return (f'<Surface name="{name}"{st}><Definition surfType="TIN"><Pnts>{"".join(pts)}</Pnts>'
                f'<Faces>{"".join(faces)}</Faces></Definition></Surface>')

    def triangles(name, *tris, state=None):
        """A surface of separate triangles of (x, y, z) corners."""
        pts, faces = [], []
        for t in tris:
            for x, y, z in t:
                pts.append(f'<P id="{len(pts) + 1}">{463000 + y} {155000 + x} {z:.3f}</P>')
            faces.append(f"<F>{len(pts) - 2} {len(pts) - 1} {len(pts)}</F>")
        st = f' state="{state}"' if state else ""
        return (f'<Surface name="{name}"{st}><Definition surfType="TIN"><Pnts>{"".join(pts)}</Pnts>'
                f'<Faces>{"".join(faces)}</Faces></Definition></Surface>')

    def survey(file, *surfaces, date=None, measured=None, datum="NAP"):
        """`date`: when the file was written (the LandXML date);
        `measured`: the survey date (Survey date)."""
        path = work / (file + ".xml")
        stamp = f' date="{date}" time="12:00:00"' if date else ""
        system = ' verticalCoordinateSystemName="NAP height"' if datum == "NAP" else ""
        field = f'<Survey date="{measured}"><SurveyHeader name="{file}"/></Survey>' if measured else ""
        path.write_text(f"""<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2"{stamp}>
          <Units><Metric linearUnit="meter"/></Units><CoordinateSystem verticalDatum="{datum}"{system}/>{field}
          <Surfaces>{"".join(surfaces)}</Surfaces></LandXML>""", encoding="utf-8")
        return path

    # The street of F1: survey R1 raises x 40-80 by 0.5 m over R0.
    xs, ys = range(0, 121, 10), range(0, 61, 10)

    def street(r, date=None, file=None, xs=xs):
        z = lambda x, y: 2 + 0.01 * x + (0.5 if r == 1 and 40 <= x <= 80 else 0) + (0.8 if r == 2 and 40 <= x <= 80 else 0)
        return survey(file or f"r{r}{'d' if date else ''}", grid(f"Inmeting R{r}", xs, ys, z), measured=date)

    site = "GIS_SITE RD 155060 463030 300 200 Proef"
    road = "CIV_ALIGNMENT PI=155000,463015;155120,463015 NAAM=Weg STATUS=N"

    def street_drawing(send, run, first):
        run(site, "site")
        run(f"CIV_LANDXML {first}", "first")
        run(road, "road")
        axis = result("road")["data"]["as"]
        run(f"CIV_LONG_PROFILE AS={axis} PLAATS=155000,462800", "profile")
        run(f"CIV_DESIGN_PROFILE AS={axis} PVI=0:1.90;120:2.90", "design")
        return axis

    def cut(run, axis, key):
        run(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10", key)
        return round(result(key)["data"]["afgraven_m3"])

    def meshes(send, name=None):
        out = []
        for e in send("query")["entities"]:
            if e["type"] == "Mesh" and (name is None or f"terrein={name}" in fields(send, e["handle"], "OPENINFRA")):
                out.append(e)
        return out

    def run_info(run):
        run("CIV_INFO", "info")
        return result("info")["data"]["leveringen"]

    def annotation_blocks(send, subjects):
        """Per subject, the plan extent of its legend (its layer) and of
        its summary (texts from the first line that starts so, and those
        under it at the same x), from the bounds the host gives."""
        entities = send("query", detail="full")["entities"]
        value = lambda e: (e.get("properties") or {}).get("value", "")
        titles = [e for e in entities if e["type"] == "Text" and any(value(e).startswith(f) for _, f in subjects.values())]
        out = {}
        for name, (layer, first) in subjects.items():
            boxes = [e["bounds"] for e in entities if e["layer"] == layer]
            for t in (t for t in titles if value(t).startswith(first)):
                x, y = t["bounds"]["min"][0], t["bounds"]["max"][1]
                # Its lines: down to the next summary's first line at that x.
                below = [o["bounds"]["max"][1] for o in titles if abs(o["bounds"]["min"][0] - x) < 1e-6 and o["bounds"]["max"][1] < y]
                floor = max(below, default=y - 20)
                boxes += [e["bounds"] for e in entities if e["type"] == "Text" and e["layer"] == t["layer"]
                          and abs(e["bounds"]["min"][0] - x) < 1e-6 and floor < e["bounds"]["max"][1] <= y]
            assert boxes, (name, layer, first)
            out[name] = (min(b["min"][0] for b in boxes), min(b["min"][1] for b in boxes), max(b["max"][0] for b in boxes), max(b["max"][1] for b in boxes))
        return out

    def overlapping(blocks):
        """The pairs of blocks of `annotation_blocks` that overlap."""
        names = sorted(blocks)
        return [(a, b) for i, a in enumerate(names) for b in names[i + 1:]
                if blocks[a][0] < blocks[b][2] and blocks[b][0] < blocks[a][2] and blocks[a][1] < blocks[b][3] and blocks[b][1] < blocks[a][3]]

    def map_of(send, prefix):
        """Per layer of a map (layers starting with `prefix`): its hatches
        as (area, rings), the texts of its legend, and the other elements
        it holds."""
        hatches, texts, other = {}, [], []
        for e in send("query", detail="full")["entities"]:
            if not e["layer"].startswith(prefix):
                continue
            p = e.get("properties") or {}
            if e["type"] == "Hatch":
                rings = []
                for path in p["paths"]:
                    ring = []
                    for edge in path["edges"]:
                        if "Polyline" in edge:
                            ring += [(v["x"], v["y"]) for v in edge["Polyline"]["vertices"]]
                        else:
                            ring += [(edge["Line"]["start"]["x"], edge["Line"]["start"]["y"])]
                    flags = path["flags"]["bits"] if isinstance(path["flags"], dict) else path["flags"]
                    rings.append((ring, bool(flags & 1)))
                signed = [abs(sum(a[0] * b[1] - b[0] * a[1] for a, b in zip(r, r[1:] + r[:1]))) / 2 for r, _ in rings]
                area = sum(s if outer else -s for s, (_, outer) in zip(signed, rings))
                hatches.setdefault(e["layer"], []).append((round(area, 6), [r for r, _ in rings]))
            elif e["type"] in ("Text", "MText"):
                texts.append(p.get("value"))
            else:
                other.append((e["layer"], e["type"]))
        return hatches, texts, other

    @contextlib.contextmanager
    def language(code):
        """The plugins started inside speak `code` (nl or en)."""
        before = os.environ.get("OPENAEC_TAAL")
        os.environ["OPENAEC_TAAL"] = code
        try:
            yield
        finally:
            if before is None:
                os.environ.pop("OPENAEC_TAAL", None)
            else:
                os.environ["OPENAEC_TAAL"] = before

    report = {}

    def case(name):
        def run_case(fn):
            try:
                fn()
                report[name] = "green"
                print(f"[green] {name}")
            except Exception as error:  # every case is reported, then the first failure raised
                report[name] = f"red: {type(error).__name__}: {str(error)[:400]}"
                print(f"[red] {name}: {report[name]}")
                traceback.print_exc(limit=3)
        return run_case

    # The cut of the corridor on each survey alone.
    cuts = {}
    for r in (0, 1):
        with drawing(root) as (send, run):
            axis = street_drawing(send, run, street(r))
            cuts[r] = cut(run, axis, f"alone{r}")
    print(f"Cut (m3) on each survey alone: {cuts}")

    @case("a model under a detailed survey: the profile takes the survey where it lies, the model elsewhere, and says so")
    def _():
        model = survey("model", grid("Model", range(-20, 161, 20), range(-20, 81, 20), lambda x, y: 1.0))
        detail = survey("detail", grid("Inmeting", range(40, 81, 10), range(0, 31, 10), lambda x, y: 3.0))
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {model}", "model")
            run(f"CIV_LANDXML {detail}", "detail")
            order, = result("detail")["data"]["volgorde"]
            assert order["terrein"] == "Inmeting" and order["overlapt"] == "Model" and order["boven"], order
            assert "CIV_TERRAIN_ORDER" in result("detail")["message"], result("detail")
            run(road, "road")
            run(f"CIV_LONG_PROFILE AS={result('road')['data']['as']}", "profile")
            reply = result("profile")
            assert (round(reply["data"]["maaiveld_min"], 6), round(reply["data"]["maaiveld_max"], 6)) == (1.0, 3.0), reply
            message = reply["message"]
            assert "Inmeting" in message and "Model" in message and message.index("Inmeting") < message.index("Model"), message
            print(f"[model] {message}")

    if ahn:
        @case("AHN under a survey read before it: the downloaded model lies under the measured survey")
        def _():
            o = (104885, 425320)
            detail = survey("dordrecht", grid("Inmeting", range(0, 41, 10), range(-10, 11, 10), lambda x, y: 10.0, origin=o))
            with drawing(root) as (send, run):
                run("GIS_SITE RD 104885 425320 200 150 Dordrecht", "site")
                run(f"CIV_LANDXML {detail}", "detail")
                run("CIV_TIN BRON=AHN AFSTAND=5", "ahn")
                order, = result("ahn")["data"]["volgorde"]
                assert order["overlapt"] == "Inmeting" and not order["boven"] and order["reden"] == "soort", order
                run("CIV_ALIGNMENT PI=104835,425320;104935,425320 NAAM=Dwars STATUS=N", "road")
                run(f"CIV_LONG_PROFILE AS={result('road')['data']['as']}", "profile")
                reply = result("profile")
                assert reply["data"]["maaiveld_max"] == 10.0 and reply["data"]["maaiveld_min"] < 5, reply
                message = reply["message"]
                assert message.index("Inmeting") < message.index("Terrein"), message
                print(f"[ahn] {message}")

    @case("two adjacent surveys with an overlap strip: profile and corridor run at any step, CIV_INFO shows the strip")
    def _():
        west = survey("west", grid("West", range(0, 61, 10), ys, lambda x, y: 2.0 + 0.01 * x))
        east = survey("east", grid("Oost", range(50, 121, 10), ys, lambda x, y: 2.1 + 0.01 * x))
        with drawing(root) as (send, run):
            axis = street_drawing(send, run, west)
            run(f"CIV_LANDXML {east}", "east")
            ranges = []
            for step in ("1", "0.5"):
                key = "strip" + step.replace(".", "_")  # a reply ID is letters, digits, - and _
                run(f"CIV_LONG_PROFILE AS={axis} STAP={step} PLAATS=155000,462800", key)
                data = result(key)["data"]
                ranges.append((round(data["maaiveld_min"], 6), round(data["maaiveld_max"], 6)))
            assert ranges[0] == ranges[1] == (2.0, 3.3), ranges
            cut(run, axis, "stripCorridor")
            run("CIV_INFO", "strip")
            overlap, = result("strip")["data"]["overlappingen"]
            assert "Oost" in overlap["boven"] and "West" in overlap["onder"], overlap
            assert math.isclose(overlap["grootste_verschil_m"], 0.1, abs_tol=1e-6), overlap
            print(f"[strip] {result('strip')['message']}")

    # F1 with dated files: the later survey date lies on top in either
    # import order, and the cut is the same.
    @case("F1 with survey dates: the same order and the same cut in both import orders")
    def _():
        r0, r1 = street(0, "2024-03-01"), street(1, "2025-06-01")
        found = {}
        for first, second in ((r0, r1), (r1, r0)):
            with drawing(root) as (send, run):
                axis = street_drawing(send, run, first)
                run(f"CIV_LANDXML {second}", "second")
                order, = result("second")["data"]["volgorde"]
                assert order["reden"] == "datum" and order["boven"] == (second == r1), order
                found[first.stem] = cut(run, axis, "dated")
        assert found["r0d"] == found["r1d"] == cuts[1], (found, cuts)

    @case("two imports at once: the later survey date lies on top, whichever is written last")
    def _():
        # Both read the drawing before either writes: in --serve the host
        # answers a plug-in only during a command, so neither gets an answer
        # until both wait for one. The small 2025 survey is then written
        # first, the large 2024 one after it.
        n = 320
        older = survey("big2024", grid("Meting 2024", [c / 10 for c in range(n)], [r / 10 for r in range(n)], lambda x, y: 1.0), measured="2024-01-01")
        newer = survey("small2025", grid("Meting 2025", range(0, 21, 10), range(0, 21, 10), lambda x, y: 2.0), measured="2025-01-01")
        with drawing(root) as (send, run):
            run(site, "site")
            api = root / "OpenCADStudio" / "open-infra" / "api"
            for key in ("big", "small"):
                (api / f"{key}.json").unlink(missing_ok=True)
            send("run", cmd=f"CIV_LANDXML {older} ID=big")
            send("run", cmd=f"CIV_LANDXML {newer} ID=small")
            time.sleep(10)
            stop = time.monotonic() + 300
            while not all((api / f"{key}.json").exists() for key in ("big", "small")):
                assert time.monotonic() < stop, "the two imports did not finish"
                send("run", cmd="GIS_INFRA_CATALOG QUERY=persleiding")
            assert result("big")["ok"] and result("small")["ok"], (result("big"), result("small"))
            run("CIV_TERRAIN_ORDER", "together")
            names = [d["naam"] for d in result("together")["data"]["volgorde"]]
            assert names == ["Meting 2025", "Meting 2024"], names

    # Without dates the later arrival lies on top, and the message says so.
    # The command changes the order, one U takes it back, and the order
    # survives DWG save and reopen.
    @case("F1 without dates: the later arrival on top; CIV_TERRAIN_ORDER changes the cut, U takes it back, DWG keeps it")
    def _():
        r0, r1 = street(0), street(1)
        found = {}
        for first, second in ((r0, r1), (r1, r0)):
            with drawing(root) as (send, run):
                axis = street_drawing(send, run, first)
                run(f"CIV_LANDXML {second}", "second")
                order, = result("second")["data"]["volgorde"]
                assert order["reden"] == "later" and order["boven"], order
                assert "CIV_TERRAIN_ORDER" in result("second")["message"], result("second")
                found[first.stem] = cut(run, axis, "undated")
                if first == r0:
                    def listed(key):
                        run("CIV_TERRAIN_ORDER", key)
                        return [d["naam"] for d in result(key)["data"]["volgorde"]]
                    run('CIV_TERRAIN_ORDER TERREIN="Inmeting R0" BOVEN="Inmeting R1"', "reorder")
                    assert listed("listReordered") == ["Inmeting R0", "Inmeting R1"]
                    send("run", cmd="U")
                    assert listed("listBack") == ["Inmeting R1", "Inmeting R0"]
                    assert cut(run, axis, "back") == cuts[1]
                    run('CIV_TERRAIN_ORDER TERREIN="Inmeting R0" BOVEN="Inmeting R1"', "reorderAgain")
                    assert cut(run, axis, "reordered") == cuts[0]
                    assert not send("save", path=str(work / "ordered.dwg")).get("dropped_on_save")
        assert found == {"r0": cuts[1], "r1": cuts[0]}, (found, cuts)
        with drawing(root, work / "ordered.dwg") as (send, run):
            run("CIV_INFO", "reopened")
            axis = result("reopened")["data"]["assen"][0]["handle"]
            assert cut(run, axis, "reopenedCut") == cuts[0]

    @case("replacement: refused without overlap, names the area left without ground, restores in a chain R0 <- R1 <- R2, each keeps its id and GlobalId")
    def _():
        with drawing(root) as (send, run):
            axis = street_drawing(send, run, street(0))
            # A delivery keeps its identity and its IFC GlobalId through a
            # replacement, a restore and a change of order.
            def ifc_id(name, key):
                send("select", handles=[e["handle"] for e in meshes(send, name)])
                out = work / f"{key}.ifc"
                run(f"CIV_IFC BESTAND={out} SELECTIE", key)
                send("select", handles=[])
                terrain = [line for line in out.read_text().splitlines() if "IFCGEOGRAPHICELEMENT(" in line and f"'{name}'" in line]
                assert len(terrain) == 1, terrain
                return terrain[0].split("'")[1]

            def identity(name):
                return [fields(send, e["handle"], "OPENINFRA_ID") for e in meshes(send, name)]

            r0 = (identity("Inmeting R0"), ifc_id("Inmeting R0", "r0Ifc"))
            assert all(r0[0]), r0
            far = survey("far", grid("Elders", range(300, 341, 10), ys, lambda x, y: 5.0))
            before = send("query")["entities"]
            run(f'CIV_LANDXML {far} VERVANGT="Inmeting R0"', "apart", success=False)
            assert "Inmeting R0" in result("apart")["message"] and send("query")["entities"] == before, result("apart")
            part = street(1, file="r1part", xs=range(40, 81, 10))
            run(f'CIV_LANDXML {part} VERVANGT="Inmeting R0"', "partial")
            reply = result("partial")
            assert math.isclose(reply["data"]["zonder_maaiveld_m2"], 4800, rel_tol=1e-6), reply
            assert "BOVEN" in reply["message"] and "CIV_CORRIDOR" in reply["message"], reply
            print(f"[partial] {reply['message']}")
            send("run", cmd="U")
            run(f'CIV_LANDXML {street(1)} VERVANGT="Inmeting R0"', "r1")
            assert cut(run, axis, "replaced") == cuts[1]
            assert (identity("Inmeting R0"), ifc_id("Inmeting R0", "r0SupersededIfc")) == r0
            r1 = identity("Inmeting R1")
            run(f'CIV_LANDXML {street(2)} VERVANGT="Inmeting R1"', "r2")
            run('CIV_TERRAIN_ORDER HERSTEL="Inmeting R1"', "restoreR1")
            assert identity("Inmeting R1") == r1
            reply = result("restoreR1")
            assert reply["data"]["boven"] == ["Inmeting R2"] and reply["data"]["onder"] == [], reply
            print(f"[restore] {reply['message']}")
            layers = {d["naam"]: d["status"] for d in run_info(run)}
            assert layers == {"Inmeting R0": "vervangen", "Inmeting R1": "actueel", "Inmeting R2": "actueel"}, layers
            # Exports carry the current ground; the superseded survey only
            # when it is selected, and they say so.
            out = work / "chain.xml"
            run(f"CIV_LANDXML_EXPORT PAD={out}", "chainExport")
            names = [s.get("name") for s in ET.parse(out).iterfind(".//{*}Surface")]
            assert "Inmeting R0" not in names and "Inmeting R1" in names, names
            assert "Inmeting R0" in result("chainExport")["message"], result("chainExport")
            send("select", handles=[axis])
            run(f"CIV_LANDXML_EXPORT PAD={out} ALLES=nee", "axisOnly")
            assert "Inmeting R0" not in result("axisOnly")["message"], result("axisOnly")
            send("select", handles=[])
            out = work / "chain.ifc"
            run(f"CIV_IFC BESTAND={out}", "chainIfc")
            terrains = [line for line in out.read_text().splitlines() if "IFCGEOGRAPHICELEMENT(" in line and ".TERRAIN." in line]
            assert not any("'Inmeting R0'" in t for t in terrains) and any("'Inmeting R2'" in t for t in terrains), terrains
            run('CIV_TERRAIN_ORDER TERREIN="Inmeting R1" BOVEN="Inmeting R2"', "reorderR1")
            assert identity("Inmeting R1") == r1

    @case("CIV_PROFILES_UPDATE: an overlapping survey updates the profiles, a ground that cannot be read leaves them")
    def _():
        with drawing(root) as (send, run):
            axis = street_drawing(send, run, street(0))
            run(f"CIV_LONG_PROFILE AS={axis} PLAATS=155000,462800", "profile")
            run(f"CIV_CROSS_SECTIONS AS={axis} PLAATS=155300,463000 OM=40", "sections")
            run(f"CIV_LANDXML {street(1)}", "r1")
            run("CIV_PROFILES_UPDATE", "overlapUpdate")
            assert "as verwijderd" not in result("overlapUpdate")["message"], result("overlapUpdate")
            run("CIV_PROFILES_UPDATE CONTROLE", "afterOverlap")
            assert result("afterOverlap")["data"]["producten"] == 2 and result("afterOverlap")["data"]["verouderd"] == 0, result("afterOverlap")
            yard = survey("yard", grid("Werf", range(80, 121, 10), ys, lambda x, y: 3.0), datum="Yard")
            run(f"CIV_LANDXML {yard}", "yard")
            before = send("query")["entities"]
            run("CIV_PROFILES_UPDATE", "unreadable", success=False)
            assert "Yard" in result("unreadable")["message"] and send("query")["entities"] == before, result("unreadable")
            run("CIV_PROFILES_UPDATE CONTROLE", "afterRefusal")
            assert result("afterRefusal")["data"]["producten"] == 2, result("afterRefusal")

    @case("CIV_VOLUME on R0 and R1 has the same sign before and after the replacement, with a design elsewhere")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {street(0)}", "r0")
            run(f"CIV_LANDXML {street(1)}", "r1")
            both = [m["handle"] for m in meshes(send)]
            # A design on another site: the two selected surveys are still
            # compared with each other.
            far = survey("farDesign", grid("Elders", range(300, 341, 10), ys, lambda x, y: 5.0, state="proposed"))
            run(f"CIV_LANDXML {far}", "farDesign")
            signs = []
            for key in ("before", "after"):
                if key == "after":
                    run('CIV_TERRAIN_ORDER TERREIN="Inmeting R1" VERVANGT="Inmeting R0"', "replace")
                send("select", handles=both)
                run("CIV_VOLUME_TIN KAART=nee", key)
                data = result(key)["data"]
                signs.append((round(data["ophogen_m3"]), round(data["afgraven_m3"])))
                send("select", handles=[])
            # R1 lies 0.5 m higher at x 40-80 and ramps over the 10 m
            # triangles on either side: 0.5 x 40 x 60 + 2 x 0.25 x 10 x 60.
            assert signs[0] == signs[1] == (1500, 0), signs

    def volume_map_as_known(send):
        """The cut/fill map of the sloping design over x and y 10-30: one
        hatch per region, borders and areas known by hand, its legend in
        Dutch and nothing else on its layers."""
        hatches, texts, other = map_of(send, "OI-GRONDVERZET-N-")
        at = lambda ring: {(round(x - 155000, 6), round(y - 463000, 6)) for x, y in ring}
        found = {layer: [(a, [at(r) for r in rings]) for a, rings in hs] for layer, hs in hatches.items()}
        # 1 to 2 m: west of the contour of 2 m at x = 20, and on the grid,
        # one region across the step of 1 m where the grid begins.
        # Over 2 m: the coarse survey east of x = 20, south of the step.
        assert found == {
            "OI-GRONDVERZET-N-OP-02": [(300, [{(10, 10), (20, 10), (20, 20), (30, 20), (30, 30), (10, 30)}])],
            "OI-GRONDVERZET-N-OP-03": [(100, [{(20, 10), (30, 10), (30, 20), (20, 20)}])],
        }, found
        assert sorted(texts) == sorted([
            "Ontgraven en ophogen (ontwerp t.o.v. bestaand)",
            "ophogen > 2,00 m · 100 m² · 250 m³", "ophogen 1,00 tot 2,00 m · 300 m² · 450 m³", "ophogen 0,00 tot 1,00 m · 0 m² · 0 m³",
            "afgraven 0,00 tot 1,00 m · 0 m² · 0 m³", "afgraven 1,00 tot 2,00 m · 0 m² · 0 m³", "afgraven > 2,00 m · 0 m² · 0 m³",
        ]), texts
        # A swatch per band on the legend layer: no mesh anywhere.
        assert other == [("OI-GRONDVERZET-N-LEGENDA", "Solid")] * 6, other
        summaries = [e for e in send("query", detail="full")["entities"]
                     if e["type"] == "Text" and (e.get("properties") or {}).get("value", "").startswith("Grondverzet TIN-TIN")]
        assert len(summaries) == 1, summaries

    @case("A coarse survey under a fine grid: the grid gives the ground where it lies, the coarse one the rest, the cut/fill map is a filled area per region, and replacing it leaves exactly the rest without ground")
    def _():
        # Two triangles of 100 x 100 m at +1, under a grid of 0.5 m (28,800
        # triangles) over x and y 20-80 at +2. To +3: 2 m over 6,400 m² and
        # 1 m over 3,600 m², 16,400 m³. A design over x and y 10-30 that
        # rises from +2 at x = 10 to +4 at x = 30 lies 1 to 2 m over the
        # coarse one west of x = 20 (200 m², 300 m³), 2 to 3 m over it east
        # of x = 20 and south of the grid (100 m², 250 m³) and 1 to 2 m over
        # the grid (100 m², 150 m³): 700 m³. Replacing the coarse one leaves
        # its 6,400 m² outside the grid without ground.
        coarse = survey("grof", triangles("Grof", ((0, 0, 1), (100, 0, 1), (0, 100, 1)), ((100, 0, 1), (100, 100, 1), (0, 100, 1))))
        steps = [20 + 0.5 * i for i in range(121)]
        fine = survey("fijn", grid("Fijn", steps, steps, lambda x, y: 2.0))
        design = survey("ontwerp-grof", grid("Ontwerp", (10, 20, 30), (10, 30), lambda x, y: 2 + 0.1 * (x - 10), state="proposed"))
        with language("nl"), drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {coarse}", "coarse")
            run(f"CIV_LANDXML {fine}", "fine")
            run("CIV_VOLUME PEIL=3", "toLevel")
            level = result("toLevel")["data"]
            assert math.isclose(level["ophogen_m3"], 16400, rel_tol=1e-6) and math.isclose(level["afgraven_m3"], 0, abs_tol=1e-6), level
            run(f"CIV_LANDXML {design}", "design")
            run("CIV_VOLUME_TIN KAART=nee", "underDesign")
            under = result("underDesign")["data"]
            assert math.isclose(under["ophogen_m3"], 700, rel_tol=1e-6) and math.isclose(under["afgraven_m3"], 0, abs_tol=1e-6), under
            # The map in bands of 1 m, twice: the second replaces the first.
            run("CIV_VOLUME_TIN BANDEN=6", "map")
            run("CIV_VOLUME_TIN BANDEN=6", "mapAgain")
            assert not send("save", path=str(work / "map.dwg")).get("dropped_on_save")
        with language("nl"), drawing(root, work / "map.dwg") as (send, run):
            volume_map_as_known(send)
            bands = {b["laag"]: (round(b["oppervlak_m2"], 6), round(b["volume_m3"], 6), b["gebieden"]) for b in result("mapAgain")["data"]["banden"]}
            assert {k: v for k, v in bands.items() if v != (0, 0, 0)} == {"OI-GRONDVERZET-N-OP-02": (300, 450, 1), "OI-GRONDVERZET-N-OP-03": (100, 250, 1)}, bands
            assert result("mapAgain")["data"]["open_randen"] == 0, result("mapAgain")["data"]
            # Against a level, another subject: its map stays beside the
            # design's, which is left as it was, and neither its summary
            # nor its legend lies on the design's.
            design_map = {e["handle"] for e in send("query")["entities"] if e["layer"].startswith("OI-GRONDVERZET-N-")}
            run("CIV_VOLUME_TIN BANDEN=6 PEIL=3", "mapLevel")
            assert {e["handle"] for e in send("query")["entities"] if e["layer"].startswith("OI-GRONDVERZET-N-")} == design_map
            assert result("mapLevel")["data"]["onderwerp"] == "PEIL" and map_of(send, "OI-GRONDVERZET-PEIL-")[0], result("mapLevel")["data"]
            blocks = annotation_blocks(send, {"N": ("OI-GRONDVERZET-N-LEGENDA", "Grondverzet TIN-TIN — ontwerp"), "PEIL": ("OI-GRONDVERZET-PEIL-LEGENDA", "Grondverzet TIN-TIN — peil")})
            assert not overlapping(blocks), blocks
            design_layers = re.compile(r"OI-GRONDVERZET-N-(LEGENDA|AF-\d\d|OP-\d\d)$")
            send("select", handles=[m["handle"] for m in meshes(send, "Grof")])
            run("CIV_VOLUME_TIN BANDEN=6", "mapCoarse")
            send("select", handles=[])
            assert {e["handle"] for e in send("query")["entities"] if design_layers.match(e["layer"])} == design_map, ("the map on the coarse survey alone replaced the map on the whole ground", result("mapCoarse")["data"]["onderwerp"])
            run("CIV_TERRAIN_ORDER TERREIN=Fijn VERVANGT=Grof", "replaceCoarse")
            reply = result("replaceCoarse")
            assert math.isclose(reply["data"]["zonder_maaiveld_m2"], 6400, rel_tol=1e-6), reply
            print(f"[coarse under grid] {level['ophogen_m3']:.1f} m³ to +3, {under['ophogen_m3']:.1f} m³ under the design, {reply['data']['zonder_maaiveld_m2']:.1f} m² without ground")
        # A drawing of the version before, whose map was a MESH per band
        # with its legend and title on the band layers: the same design on
        # the coarse survey alone. Run again, the map and the summary over
        # it are replaced: 1 to 2 m west of x = 20, over 2 m east of it.
        fixture = work / "volume-map.dwg"
        shutil.copy(REPO / "tests" / "fixtures" / "dwg" / "volume-map-3e01768.dwg", fixture)
        with language("nl"), drawing(root, fixture) as (send, run):
            assert [t for _, t in map_of(send, "OI-GRONDVERZET")[2]].count("Mesh") == 8, map_of(send, "OI-GRONDVERZET")[2]
            run("CIV_VOLUME_TIN BANDEN=6", "mapLegacy")
            hatches, texts, other = map_of(send, "OI-GRONDVERZET")
            found = {layer: [(a, [{(round(x - 155000, 6), round(y - 463000, 6)) for x, y in r} for r in rings]) for a, rings in hs] for layer, hs in hatches.items()}
            assert found == {
                "OI-GRONDVERZET-N-OP-02": [(200, [{(10, 10), (20, 10), (20, 30), (10, 30)}])],
                "OI-GRONDVERZET-N-OP-03": [(200, [{(20, 10), (30, 10), (30, 30), (20, 30)}])],
            }, found
            assert other == [("OI-GRONDVERZET-N-LEGENDA", "Solid")] * 6 and len(texts) == 7, (texts, other)
            # The summary once, its title once: on the legend layer.
            values = [(e.get("properties") or {}).get("value", "") for e in send("query", detail="full")["entities"] if e["type"] == "Text"]
            assert [v for v in values if v.startswith("Grondverzet TIN-TIN")] != [] and len(values) == 7 + 4, values
            assert values.count("Ontgraven en ophogen (ontwerp t.o.v. bestaand)") == 1, values

    @case("CIV_VOLUME on a pair whose ground changes with a replacement says which survey is the ground and which the design")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('vlakR0', grid('Vlak R0', range(0, 11, 10), range(0, 11, 10), lambda x, y: 1.0))}", "r0")
            run(f"CIV_LANDXML {survey('vlakR1', grid('Vlak R1', range(0, 11, 10), range(0, 11, 10), lambda x, y: 2.0))}", "r1")
            run('CIV_TERRAIN_ORDER TERREIN="Vlak R1" ONDER="Vlak R0"', "under")
            both = [m["handle"] for m in meshes(send)]
            said = []
            for key in ("lowerFirst", "replacedFirst"):
                if key == "replacedFirst":
                    run('CIV_TERRAIN_ORDER TERREIN="Vlak R1" VERVANGT="Vlak R0"', "replace")
                send("select", handles=both)
                run("CIV_VOLUME_TIN KAART=nee", key)
                design, ground = result(key)["message"].split(" t.o.v. ", 1)
                said.append((round(result(key)["data"]["afgraven_m3"]), "Vlak R0" in design, "Vlak R1" in ground))
                send("select", handles=[])
            # R1, below in the order, is the ground: R0 is cut down onto it.
            # Once R0 is superseded it is the ground, and R1 fills it up.
            assert said == [(100, True, True), (0, False, False)], said
            design, ground = result("replacedFirst")["message"].split(" t.o.v. ", 1)
            assert "Vlak R1" in design and "Vlak R0" in ground and "vervangen" in ground, result("replacedFirst")

    @case("CIV_TIN ... VERVANGT= end to end, with a ; list, keeps the next CIV_TIN drawing")
    def _():
        points = work / "points.csv"
        points.write_text("A,155000,463000,2,M\nB,155040,463000,2.4,M\nC,155040,463030,2.6,M\nD,155000,463030,2.2,M\n")
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_POINTS_IMPORT {points} FORMAAT=PENZD DATUM=NAP", "points")
            names = []
            for key, extra in (("t1", ""), ("t2", 'VERVANGT="{}"'), ("t3", "VERVANGT=GEEN")):
                run(f"CIV_TIN BRON=PUNTEN {extra.format(names[-1] if names else '')}".strip(), key)
                names.append(result(key)["data"]["terrein"])
            run(f'CIV_TIN BRON=PUNTEN VERVANGT="{names[1]};{names[2]}"', "t4")
            names.append(result("t4")["data"]["terrein"])
            status = {d["naam"]: d["status"] for d in run_info(run)}
            assert status == {names[0]: "vervangen", names[1]: "vervangen", names[2]: "vervangen", names[3]: "actueel"}, status
            for e in meshes(send):
                current = f"terrein={names[3]}" in fields(send, e["handle"], "OPENINFRA")
                assert e["layer"].startswith("B-" if current else "V-"), e

    @case("a LandXML file with two dated surveys that overlap: the message says the one on top that the order has")
    def _():
        dated = lambda surface, date: surface.replace("</Surface>", f'<Feature name="OpenInfra"><Property label="surveyDate" value="{date}"/></Feature></Surface>')
        both = survey("twoDates", dated(grid("New", xs, ys, lambda x, y: 2.5), "2025-02-01"), dated(grid("Old", xs, ys, lambda x, y: 2.0), "2024-02-01"))
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {both}", "twoDates")
            message = result("twoDates")["message"]
            run("CIV_TERRAIN_ORDER", "twoDatesOrder")
            names = [d["naam"] for d in result("twoDatesOrder")["data"]["volgorde"]]
            assert names == ["New", "Old"], names
            assert "New ligt boven" in message and "Old ligt boven" not in message, message
            print(f"[two dates] {message}")

    @case("a LandXML file with existing and design ground: it says they overlap, and ONTWERP= reads one as design")
    def _():
        both = survey("civil3d", grid("EG", xs, ys, lambda x, y: 2.0), grid("FG", range(20, 101, 10), ys, lambda x, y: 2.5))
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {both}", "own")
            reply = result("own")
            assert "ONTWERP=" in reply["message"] and reply["data"]["eigen_overlap"] == [["EG", "FG"]], reply
            send("run", cmd="U")
            run(f"CIV_LANDXML {both} ONTWERP=FG", "design")
            layers = {m["layer"][0] for m in meshes(send, "FG")} | {"EG:" + m["layer"][0] for m in meshes(send, "EG")}
            assert layers == {"N", "EG:B"}, layers
            assert not result("design")["data"].get("eigen_overlap"), result("design")

    # ── Replacement links (review #235, decision A) ─────────────────────────

    def square(name, x0, y0, size, z, step=10, file=None, **kw):
        return survey(file or name.lower().replace(" ", ""), grid(name, range(x0, x0 + size + 1, step), range(y0, y0 + size + 1, step), lambda x, y: z), **kw)

    def info_by(run, key):
        return {d[key]: d for d in run_info(run)}

    @case("R replaces A, then B: both stay replaced by R, and each restores on its own")
    def _():
        a, b = square("A", 0, 0, 40, 1.0), square("B", 30, 0, 40, 1.2)
        r = survey("rab", grid("R", range(0, 71, 10), range(0, 41, 10), lambda x, y: 1.5))
        with drawing(root) as (send, run):
            run(site, "site")
            for f in (a, b, r):
                run(f"CIV_LANDXML {f}", f.stem)
            run("CIV_TERRAIN_ORDER TERREIN=R VERVANGT=A", "rA")
            run("CIV_TERRAIN_ORDER TERREIN=R VERVANGT=B", "rB")
            info = info_by(run, "naam")
            assert info["A"]["status"] == info["B"]["status"] == "vervangen", info
            assert all("'R'" in info[n]["vervangen_door"] for n in "AB"), info
            assert sorted(v.split("'")[1] for v in info["R"]["vervangt"]) == ["A", "B"], info["R"]
            run("CIV_TERRAIN_ORDER HERSTEL=A", "restoreA")
            info = info_by(run, "naam")
            assert info["A"]["status"] == "actueel" and info["B"]["status"] == "vervangen", info
            assert [v.split("'")[1] for v in info["R"]["vervangt"]] == ["B"], info["R"]

    @case("a survey and its copy, each replaced by its own revision: restoring the copy leaves the original replaced")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {square('A', 0, 0, 20, 1.0, file='copyA')}", "a")
            original, = meshes(send, "A")
            send("run", cmd=f"-LAYER UNLOCK {original['layer']} ")
            send("select", handles=[original["handle"]])
            assert send("run", cmd="COPY 0,0 0,100  ")["added"] == 1
            send("select", handles=[])
            copy, = [m for m in meshes(send, "A") if m["handle"] != original["handle"]]
            run(f"CIV_LANDXML {square('R', 0, 0, 20, 1.5, file='copyR')} VERVANGT={original['handle']}", "r")
            run(f"CIV_LANDXML {square('S', 0, 100, 20, 1.6, file='copyS')} VERVANGT={copy['handle']}", "s")
            info = info_by(run, "handle")
            assert "'R'" in info[original["handle"]]["vervangen_door"] and "'S'" in info[copy["handle"]]["vervangen_door"], info
            run(f"CIV_TERRAIN_ORDER HERSTEL={copy['handle']}", "restoreCopy")
            info = info_by(run, "handle")
            by_name = {d["naam"]: d for d in info.values()}
            assert info[copy["handle"]]["status"] == "actueel", info
            assert info[original["handle"]]["status"] == "vervangen" and "'R'" in info[original["handle"]]["vervangen_door"], info
            assert [v.split(", ")[-1].rstrip(")") for v in by_name["R"]["vervangt"]] == [original["handle"]], by_name["R"]
            assert "vervangt" not in by_name["S"], by_name["S"]

    @case("one revision replaces eight surveys at once; restoring the last brings back that one only")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            for i in range(1, 9):
                run(f"CIV_LANDXML {square(f'A{i}', 0, 0, 20, 1.0 + i / 100)}", f"a{i}")
            run(f"CIV_LANDXML {square('R', 0, 0, 20, 2.0, file='r8')} VERVANGT={';'.join(f'A{i}' for i in range(1, 9))}", "r")
            info = info_by(run, "naam")
            assert sorted(v.split("'")[1] for v in info["R"]["vervangt"]) == [f"A{i}" for i in range(1, 9)], info["R"]
            run("CIV_TERRAIN_ORDER HERSTEL=A8", "restoreA8")
            info = info_by(run, "naam")
            assert info["A8"]["status"] == "actueel" and info["A7"]["status"] == "vervangen", info
            assert sorted(v.split("'")[1] for v in info["R"]["vervangt"]) == [f"A{i}" for i in range(1, 8)], info["R"]

    @case("H8: replacing two surveys of one square by a survey of its left half leaves 50 m² without ground, not 100")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {square('A', 0, 0, 10, 1.0, file='halfA')}", "a")
            run(f"CIV_LANDXML {square('B', 0, 0, 10, 1.1, file='halfB')}", "b")
            left = survey("halfR", grid("R", range(0, 6, 5), range(0, 11, 10), lambda x, y: 1.2))
            run(f"CIV_LANDXML {left} VERVANGT=A;B", "r")
            assert math.isclose(result("r")["data"]["zonder_maaiveld_m2"], 50, rel_tol=1e-6), result("r")
            # The commands it gives to restore them work as given.
            commands = re.findall(r"CIV_TERRAIN_ORDER HERSTEL=[^\s,;)]+", result("r")["message"])
            assert len(commands) == 2, result("r")["message"]
            for i, command in enumerate(commands):
                run(command, f"restoreGiven{i}")
            assert {d["naam"]: d["status"] for d in run_info(run)} == {"A": "actueel", "B": "actueel", "R": "actueel"}

    # ── A strict order (decision B) ──────────────────────────────────────────

    @case("a terrain put under a copy lies under it, and moving terrains into the same gap again and again keeps the order")
    def _():
        def order(run, key):
            run("CIV_TERRAIN_ORDER", key)
            return [(d["naam"], d["handle"]) for d in result(key)["data"]["volgorde"]]
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {square('A', 0, 0, 20, 1.0, file='orderA')}", "a")
            original, = meshes(send, "A")
            send("run", cmd=f"-LAYER UNLOCK {original['layer']} ")
            send("select", handles=[original["handle"]])
            assert send("run", cmd="COPY 0,0 0,100  ")["added"] == 1
            send("select", handles=[])
            copy, = [m for m in meshes(send, "A") if m["handle"] != original["handle"]]
            run(f"CIV_LANDXML {square('C', 0, 100, 20, 1.5, file='orderC')}", "c")
            c, = meshes(send, "C")
            run(f"CIV_TERRAIN_ORDER TERREIN={c['handle']} ONDER={copy['handle']}", "under")
            handles = [h for _, h in order(run, "afterUnder")]
            assert handles.index(copy["handle"]) < handles.index(c["handle"]), handles
            # Into the gap above X, over and over: a number between two
            # runs out after some fifty halvings.
            for name in ("X", "Y", "P", "Q"):
                run(f"CIV_LANDXML {square(name, 0, 200, 20, 1.0, file='gap' + name)}", "gap" + name)
            for i in range(60):
                mover, other = ("P", "Q") if i % 2 == 0 else ("Q", "P")
                run(f"CIV_TERRAIN_ORDER TERREIN={mover} BOVEN=X", f"gap{i}")
                if i % 10 == 9 or i == 59:
                    names = [n for n, _ in order(run, f"gapOrder{i}") if n in "XYPQ"]
                    assert names == ["Y", other, mover, "X"], (i, names)

    # ── Origin and dates (decision C) ────────────────────────────────────────

    @case("a drawing saved before origins were recorded: its AHN terrain lies under its survey")
    def _():
        fixture = work / "ahn-under-survey.dwg"
        shutil.copy(REPO / "tests" / "fixtures" / "dwg" / "ahn-under-survey-7e3d794.dwg", fixture)
        with drawing(root, fixture) as (send, run):
            run("CIV_TERRAIN_ORDER", "legacy")
            names = [d["naam"] for d in result("legacy")["data"]["volgorde"]]
            assert names == ["Inmeting", "Terrein 1"], names
            herkomst = {d["naam"]: d["herkomst"] for d in run_info(run)}
            assert herkomst == {"Inmeting": "meting", "Terrein 1": "model"}, herkomst
        # Three LandXML surveys of that version, read in this order, from
        # files whose names begin like what a model importer wrote:
        # `earlier.xml`, `CityGML-site-survey.xml`, `AHN4-puntenwolk-meting.xml`.
        # They are all surveys: the last read lies on top.
        fixture = work / "survey-names.dwg"
        shutil.copy(REPO / "tests" / "fixtures" / "dwg" / "survey-names-7e3d794.dwg", fixture)
        with drawing(root, fixture) as (send, run):
            run("CIV_TERRAIN_ORDER", "legacyNames")
            names = [d["naam"] for d in result("legacyNames")["data"]["volgorde"]]
            assert names == ["Wolk", "Stad", "Eerder"], names
            herkomst = {d["naam"]: d["herkomst"] for d in run_info(run)}
            assert herkomst == {"Wolk": "meting", "Stad": "meting", "Eerder": "meting"}, herkomst

    @case("a drawing AutoCAD saved: the order, a replacement and a restore change its terrains")
    def _():
        # Its model space is block record 1F, not 15 as in a new drawing.
        fixture = work / "autocad.dwg"
        shutil.copy(REPO / "tests" / "fixtures" / "dwg" / "autocad-2025-lines.dwg", fixture)
        with drawing(root, fixture) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {square('A', 0, 0, 20, 1.0, file='acadA')}", "a")
            run(f"CIV_LANDXML {square('B', 10, 0, 20, 1.2, file='acadB')}", "b")
            owner = send("query", handles=[meshes(send, "A")[0]["handle"]], detail="full")["entities"][0]["owner"]
            assert owner == "1F", owner
            run("CIV_TERRAIN_ORDER TERREIN=A BOVEN=B", "acadOrder")
            run("CIV_TERRAIN_ORDER TERREIN=B VERVANGT=A", "acadReplace")
            run("CIV_TERRAIN_ORDER HERSTEL=A", "acadRestore")
            assert {d["naam"]: d["status"] for d in run_info(run)} == {"A": "actueel", "B": "actueel"}

    @case("a 2024 survey exported today lies under a 2025 survey: the survey date travels with it, the export date does not count")
    def _():
        old = survey("s2024", grid("Meting 2024", range(0, 41, 10), range(0, 21, 10), lambda x, y: 1.0), date="2024-03-02", measured="2024-03-01")
        new = survey("s2025", grid("Meting 2025", range(0, 41, 10), range(0, 21, 10), lambda x, y: 1.2), date="2025-06-02", measured="2025-06-01")
        out = work / "s2024-export.xml"
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {old}", "old")
            run(f"CIV_LANDXML_EXPORT PAD={out}", "export")
        dates = {p.get("label"): p.get("value") for p in ET.parse(out).iterfind(".//{*}Surface/{*}Feature/{*}Property")}
        assert dates == {"surveyDate": "2024-03-01", "deliveryDate": "2024-03-02"}, dates
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {new}", "new")
            run(f"CIV_LANDXML {out}", "exported")
            order, = result("exported")["data"]["volgorde"]
            assert not order["boven"] and order["reden"] == "datum", order
        # A file that states only when it was written lies under a survey
        # that states when it was measured, whatever arrives last.
        undated = survey("undated", grid("Zonder meetdatum", range(0, 41, 10), range(0, 21, 10), lambda x, y: 1.4), date="2026-01-01")
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {new}", "new")
            run(f"CIV_LANDXML {undated}", "undated")
            order, = result("undated")["data"]["volgorde"]
            assert not order["boven"] and order["reden"] == "meetdatum", order
        # A survey that states no date at all is exported saying so: the
        # date of the export never becomes its date. Read back first, it
        # lies under a survey read after it whose file is older than the
        # export, as the original file does.
        nodate = survey("nodate", grid("Zonder datum", range(0, 41, 10), range(0, 21, 10), lambda x, y: 1.0))
        older = survey("older", grid("Later ingelezen", range(0, 41, 10), range(0, 21, 10), lambda x, y: 1.2), date="2020-01-01")
        out = work / "nodate-export.xml"
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {nodate}", "nodate")
            run(f"CIV_LANDXML_EXPORT PAD={out}", "nodateExport")
        dates = {p.get("label"): p.get("value") for p in ET.parse(out).iterfind(".//{*}Surface/{*}Feature/{*}Property")}
        assert dates == {"surveyDate": "", "deliveryDate": ""}, dates
        for first in (nodate, out):
            with drawing(root) as (send, run):
                run(site, "site")
                run(f"CIV_LANDXML {first}", "first")
                run(f"CIV_LANDXML {older}", "older")
                order, = result("older")["data"]["volgorde"]
                assert order["boven"] and order["reden"] == "later", (first.name, order)

    if ahn:
        @case("a CityGML relief read after AHN lies above it and under the survey, and the import says where")
        def _():
            o = (104885, 425320)
            detail = survey("dordrecht2", grid("Inmeting", range(0, 41, 10), range(-10, 11, 10), lambda x, y: 10.0, origin=o))
            tri = lambda a, b, c: (f'<gml:Triangle><gml:exterior><gml:LinearRing><gml:posList>'
                                   f'{" ".join(f"{o[0] + x} {o[1] + y} 1.0" for x, y in (a, b, c, a))}'
                                   f'</gml:posList></gml:LinearRing></gml:exterior></gml:Triangle>')
            relief = work / "relief.gml"
            relief.write_text(f"""<?xml version="1.0" encoding="UTF-8"?>
<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0" xmlns:dem="http://www.opengis.net/citygml/relief/2.0" xmlns:gml="http://www.opengis.net/gml">
  <gml:boundedBy><gml:Envelope srsName="urn:ogc:def:crs:EPSG::28992" srsDimension="3"><gml:lowerCorner>{o[0] - 20} {o[1] - 20} 1</gml:lowerCorner><gml:upperCorner>{o[0] + 20} {o[1] + 20} 1</gml:upperCorner></gml:Envelope></gml:boundedBy>
  <core:cityObjectMember><dem:ReliefFeature gml:id="relief"><dem:lod>2</dem:lod><dem:reliefComponent><dem:TINRelief gml:id="tin"><dem:lod>2</dem:lod><dem:tin><gml:TriangulatedSurface><gml:trianglePatches>
    {tri((-20, -20), (20, -20), (20, 20))}{tri((-20, -20), (20, 20), (-20, 20))}
  </gml:trianglePatches></gml:TriangulatedSurface></dem:tin></dem:TINRelief></dem:reliefComponent></dem:ReliefFeature></core:cityObjectMember>
</core:CityModel>""", encoding="utf-8")
            with drawing(root) as (send, run):
                run("GIS_SITE RD 104885 425320 200 150 Dordrecht", "site")
                run(f"CIV_LANDXML {detail}", "detail")
                run("CIV_TIN BRON=AHN AFSTAND=5", "ahn")
                run(f"CIV_CITYGML {relief}", "relief")
                notes = {n["overlapt"]: n for n in result("relief")["data"]["volgorde"]}
                assert notes["Terrein 1"]["boven"] and notes["Terrein 1"]["reden"] == "later", notes
                assert not notes["Inmeting"]["boven"] and notes["Inmeting"]["reden"] == "soort", notes
                run("CIV_TERRAIN_ORDER", "reliefOrder")
                names = [d["naam"] for d in result("reliefOrder")["data"]["volgorde"]]
                assert names == ["Inmeting", "Reliëf relief.gml", "Terrein 1"], names

    # ── What a tool reads (decisions D and E) ────────────────────────────────

    yard_under_nap = lambda: (square("Werf", 0, 0, 30, 3.0, datum="Yard", file="yardUnder"),
                              survey("napOver", grid("NAP", range(0, 21, 10), range(0, 31, 10), lambda x, y: 1.0)))

    @case("D12: the volume under a design reads only the ground that shows under it")
    def _():
        design = survey("design12", grid("Ontwerp", range(0, 11, 10), range(0, 11, 10), lambda x, y: 2.0, state="proposed"))
        with drawing(root) as (send, run):
            run(site, "site")
            for i, f in enumerate(yard_under_nap()):
                run(f"CIV_LANDXML {f}", f"ground{i}")
            run(f"CIV_LANDXML {design}", "design")
            run("CIV_VOLUME_TIN KAART=nee", "volume")
            assert math.isclose(result("volume")["data"]["ophogen_m3"], 100, rel_tol=1e-6), result("volume")

    @case("two designs over each other at other heights are no stack: the sewer refuses and names both")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            for name, z in (("Plan A", 2.0), ("Plan B", 5.0)):
                plan = survey(name.replace(" ", ""), grid(name, range(0, 21, 10), range(0, 21, 10), lambda x, y: z, state="proposed"))
                run(f"CIV_LANDXML {plan}", name[-1])
            before = send("query")["entities"]
            run("CIV_SEWER PUNTEN=155005,463005;155015,463005 DIAMETER=250 MATERIAAL=PVC VERHANG=4 STELSEL=DWA NAAM=twee MAAIVELD=ONTWERP", "twoDesigns", success=False)
            message = result("twoDesigns")["message"]
            assert "Plan A" in message and "Plan B" in message and send("query")["entities"] == before, message
            print(f"[two designs] {message}")

    @case("D16: a spot label reads the ground that gives its height")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            for i, f in enumerate(yard_under_nap()):
                run(f"CIV_LANDXML {f}", f"ground{i}")
            run("CIV_LABELS SOORT=HOOGTES PUNTEN=155005,463005", "spot")
            run("CIV_LABELS_UPDATE", "spotUpdate")

    slope = lambda: survey("dropNap", grid("Helling", range(0, 21, 10), range(0, 11, 10), lambda x, y: 20 - x))

    @case("D13: a drop starts beside a ground of another datum")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {slope()}", "nap")
            run(f"CIV_LANDXML {square('Werf', 100, 0, 20, 3.0, datum='Yard', file='dropYard')}", "yard")
            run("CIV_WATER_DROP PUNTEN=155009,463002", "drop13")

    @case("E14: a drop runs down the step where one survey ends on another")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {slope()}", "nap")
            run(f"CIV_LANDXML {survey('dropUpper', grid('Bovenop', range(0, 11, 10), range(0, 11, 10), lambda x, y: 25 - x))}", "upper")
            run("CIV_WATER_DROP PUNTEN=155009,463002", "drop14")
            row, = result("drop14")["data"]["druppels"]
            # From 16 m down to the seam at x=10 (15 m), down the step to the
            # lower survey (10 m), on to its east edge (0 m).
            assert row["eindpunt"][0] > 155019.9 and math.isclose(row["eindpunt"][2], 0.0, abs_tol=1e-6), row
            assert math.isclose(row["verval_m"], 16, abs_tol=1e-6) and row["einde"] == "rand van het terrein", row
            # Let go on the seam itself: from the upper survey (15 m) down
            # the same step and on to the east edge, as from inside it.
            run("CIV_WATER_DROP PUNTEN=155010,463002", "drop14seam")
            row, = result("drop14seam")["data"]["druppels"]
            assert row["eindpunt"][0] > 155019.9 and math.isclose(row["eindpunt"][2], 0.0, abs_tol=1e-6), row
            assert math.isclose(row["verval_m"], 15, abs_tol=1e-6) and row["einde"] == "rand van het terrein", row

    @case("L10: a drop that falls down a step onto a survey of another datum is refused, and names it")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('stepYard', grid('Werf', range(10, 21, 10), range(0, 11, 10), lambda x, y: 10 + x), datum='Yard')}", "yard")
            run(f"CIV_LANDXML {survey('stepNap', grid('Helling', range(0, 11, 10), range(0, 11, 10), lambda x, y: 35 - x))}", "nap")
            # Down the NAP survey to the seam (25 m), down the step onto the
            # Yard survey (20 m), which slopes back up: it stays there.
            before = send("query")["entities"]
            run("CIV_WATER_DROP PUNTEN=155009,463002", "drop10", success=False)
            assert "Yard" in result("drop10")["message"] and send("query")["entities"] == before, result("drop10")

    @case("L11: a drop that stops against a survey of another datum is refused: its height decided the stop")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('wallNap', grid('Helling', range(0, 11, 10), range(0, 11, 10), lambda x, y: 20 - x))}", "nap")
            run(f"CIV_LANDXML {survey('wallYard', grid('Werf', range(10, 21, 10), range(0, 11, 10), lambda x, y: 30.0), datum='Yard')}", "yard")
            # Down the NAP survey to the seam at 10 m; the Yard survey beyond
            # is 30 m by its own numbers: whether that is a wall is not known.
            before = send("query")["entities"]
            run("CIV_WATER_DROP PUNTEN=155009,463005", "drop11", success=False)
            assert "Yard" in result("drop11")["message"] and send("query")["entities"] == before, result("drop11")

    @case("L12: a survey of another datum beside a road that no sight line reads does not stop the sight distance")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('sightNap', grid('Weg', range(-10, 111, 10), range(-20, 21, 10), lambda x, y: 1.0))}", "nap")
            run(f"CIV_LANDXML {square('Werf', 40, 40, 10, 3.0, datum='Yard', file='sightYard')}", "yard")
            run("CIV_ALIGNMENT PI=155000,463000;155100,463000 NAAM=Recht STATUS=N", "straight")
            run(f"CIV_SIGHT_DISTANCE AS={result('straight')['data']['as']} NODIG=60 MAX=100", "sight12")
            assert result("sight12")["data"]["terrein"] is True, result("sight12")

    @case("L13: a survey of another datum between the grid points of a settlement map does not stop it")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {square('Vlak', 0, 0, 10, 1.0, file='settleNap')}", "nap")
            run(f"CIV_LANDXML {survey('settleYard', grid('Werf', [1, 2], [1, 2], lambda x, y: 3.0), datum='Yard')}", "yard")
            run("CIV_SETTLEMENT GEBIED=155000,463000;155010,463000;155010,463010;155000,463010 HOOGTE=1 CEL=5 MARGE=0 "
                "LAGEN=1:klei_schoon_slap;-3:zand_schoon_vast BASIS=-15", "settle13")
            # Cells of 1 m put grid points on it: then its height counts, and is refused.
            run("CIV_SETTLEMENT GEBIED=155000,463000;155010,463000;155010,463010;155000,463010 HOOGTE=1 CEL=1 MARGE=0 "
                "LAGEN=1:klei_schoon_slap;-3:zand_schoon_vast BASIS=-15", "settle13fine", success=False)
            assert "Yard" in result("settle13fine")["message"], result("settle13fine")

    @case("D15: a catchment does not take a ground of another datum that only its box touches")
    def _():
        nap = triangles("NAP", ((0, 0, 1.0), (10, 0, 1.1), (0, 10, 1.2)))
        yard = triangles("Werf", ((6, 10, 3.0), (10, 6, 3.0), (10, 10, 3.0)))
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('catchNap', nap)}", "nap")
            run(f"CIV_LANDXML {survey('catchYard', yard, datum='Yard')}", "yard")
            run("CIV_CATCHMENT BRON=TIN PUNTEN=155002,463002", "catchment")

    @case("D17: a survey of another datum beside a length profile does not stop its update")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('along', grid('Langs', range(-10, 51, 10), range(0, 21, 10), lambda x, y: 1.0))}", "along")
            run("CIV_ALIGNMENT PI=155000,463010;155040,463010 NAAM=Kort STATUS=N", "short")
            run(f"CIV_LONG_PROFILE AS={result('short')['data']['as']} STAP=5 PLAATS=155000,462800", "profile17")
            run(f"CIV_LANDXML {square('Werf', 0, 60, 20, 3.0, datum='Yard', file='beside')}", "beside")
            run("CIV_PROFILES_UPDATE", "update17")
            run("CIV_PROFILES_UPDATE CONTROLE", "check17")
            assert result("check17")["data"]["verouderd"] == 0, result("check17")
            # Across the axis between the stations the profile reads (every
            # 5 m), on top: the profile does not read it, so it stays as it is.
            run(f"CIV_LANDXML {survey('between', grid('Strook', [2, 3], range(0, 21, 10), lambda x, y: 3.0), datum='Yard')}", "between")
            run("CIV_PROFILES_UPDATE STAP=5", "update17between")
            run("CIV_PROFILES_UPDATE CONTROLE", "check17between")
            assert result("check17between")["data"]["verouderd"] == 0, result("check17between")

    @case("K7: swapping two surveys that meet along a length profile makes it out of date; the update keeps how it was drawn")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('seamLow', grid('Laag', range(0, 21, 10), range(0, 11, 10), lambda x, y: 1.0))}", "low")
            run(f"CIV_LANDXML {survey('seamHigh', grid('Hoog', range(0, 21, 10), range(10, 21, 10), lambda x, y: 3.0))}", "high")
            run("CIV_ALIGNMENT PI=155000,463010;155020,463010 NAAM=Naad STATUS=N", "seam")
            run(f"CIV_LONG_PROFILE AS={result('seam')['data']['as']} STAP=5 OVERHOGING=20 PLAATS=155000,462800", "seamProfile")
            assert result("seamProfile")["data"]["maaiveld_max"] == 3.0, result("seamProfile")
            run("CIV_TERRAIN_ORDER TERREIN=Laag BOVEN=Hoog", "swap")
            run("CIV_PROFILES_UPDATE CONTROLE", "seamStale")
            assert result("seamStale")["data"]["verouderd"] == 1, result("seamStale")
            run("CIV_PROFILES_UPDATE", "seamUpdate")
            assert result("seamUpdate")["data"]["maaiveld_max"] == 1.0, result("seamUpdate")
            run("CIV_PROFILES_UPDATE CONTROLE", "seamCurrent")
            assert result("seamCurrent")["data"]["verouderd"] == 0, result("seamCurrent")
            frame, = [f for f in (fields(send, e["handle"], "OPENINFRA") for e in send("query")["entities"]) if "lengteprofiel=Lengteprofiel Naad" in f]
            assert "overhoging=20" in frame, frame

    @case("K9: two surveys of the same heights swapped under a length profile: it names the other one, so it is out of date")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('sameFirst', grid('Eerste', range(0, 21, 10), range(0, 21, 10), lambda x, y: 1.0))}", "first")
            run(f"CIV_LANDXML {survey('sameSecond', grid('Tweede', range(0, 21, 10), range(0, 21, 10), lambda x, y: 1.0))}", "second")
            run("CIV_ALIGNMENT PI=155000,463010;155020,463010 NAAM=Gelijk STATUS=N", "same")
            run(f"CIV_LONG_PROFILE AS={result('same')['data']['as']} STAP=5 PLAATS=155000,462800", "sameProfile")
            assert "Tweede" in result("sameProfile")["message"], result("sameProfile")
            run("CIV_TERRAIN_ORDER TERREIN=Eerste BOVEN=Tweede", "sameSwap")
            run("CIV_PROFILES_UPDATE CONTROLE", "sameStale")
            assert result("sameStale")["data"]["verouderd"] == 1, result("sameStale")
            run("CIV_PROFILES_UPDATE", "sameUpdate")
            assert "Eerste" in result("sameUpdate")["message"], result("sameUpdate")

    @case("D18: wide cross sections are out of date when a survey they cut is replaced, and are drawn again as wide")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('near', grid('Bij de as', range(-10, 31, 10), range(-20, 21, 10), lambda x, y: 1.0))}", "near")
            run(f"CIV_LANDXML {survey('strip', grid('Strook', range(-10, 31, 10), range(120, 141, 10), lambda x, y: 2.0))}", "strip")
            run("CIV_ALIGNMENT PI=155000,463000;155020,463000 NAAM=Breed STATUS=N", "wide")
            run(f"CIV_CROSS_SECTIONS AS={result('wide')['data']['as']} PLAATS=155300,463000 OM=10 LINKS=160 RECHTS=160", "sections18")
            run("CIV_PROFILES_UPDATE CONTROLE", "before18")
            assert result("before18")["data"]["verouderd"] == 0, result("before18")
            higher = survey("strip2", grid("Strook R1", range(-10, 31, 10), range(120, 141, 10), lambda x, y: 3.0))
            run(f'CIV_LANDXML {higher} VERVANGT=Strook', "replaced")
            run("CIV_PROFILES_UPDATE CONTROLE", "after18")
            assert result("after18")["data"]["verouderd"] == 1, result("after18")
            # Drawn again with its own widths, whatever the settings say.
            run("CIV_PROFILES_UPDATE", "update18")
            run("CIV_PROFILES_UPDATE CONTROLE", "current18")
            assert result("current18")["data"]["verouderd"] == 0, result("current18")
            lines = [e for e in send("query")["entities"] if "dwarsprofiel=" in " ".join(fields(send, e["handle"], "OPENINFRA"))]
            widths = {round(math.dist(*e["vertices"]), 6) for e in lines}
            assert len(lines) == 3 and widths == {320.0}, (len(lines), widths)

    # ── Matching what was written (decision F) ───────────────────────────────

    @case("F1: a file with existing ground, a design and a revision replaces the old survey by the revision")
    def _():
        mixed = survey("mixed",
                       grid("West", range(0, 41, 10), range(0, 31, 10), lambda x, y: 1.2),
                       grid("Oost ontwerp", range(50, 91, 10), range(0, 31, 10), lambda x, y: 2.0, state="proposed"),
                       grid("Oost R1", range(50, 91, 10), range(0, 31, 10), lambda x, y: 1.1))
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {square('Oost', 50, 0, 40, 1.0, file='oost')}", "oost")
            run(f"CIV_LANDXML {mixed} VERVANGT=Oost", "mixed")
            info = info_by(run, "naam")
            assert info["Oost"]["status"] == "vervangen" and "'Oost R1'" in info["Oost"]["vervangen_door"], info
            assert {m["layer"][0] for m in meshes(send, "Oost ontwerp")} == {"N"}, meshes(send, "Oost ontwerp")
            assert {m["layer"][0] for m in meshes(send, "Oost R1")} == {"B"}, meshes(send, "Oost R1")

    @case("F22: a design surface goes on the N layers whatever STATUS= the import has")
    def _():
        proposed = survey("proposedT", grid("EG", xs, ys, lambda x, y: 2.0), grid("FG", range(20, 101, 10), ys, lambda x, y: 2.5, state="proposed"))
        named = survey("namedT", grid("EG", xs, ys, lambda x, y: 2.0), grid("FG", range(20, 101, 10), ys, lambda x, y: 2.5))
        for key, line in (("proposedT", f"CIV_LANDXML {proposed} STATUS=T"), ("namedT", f"CIV_LANDXML {named} STATUS=T ONTWERP=FG")):
            with drawing(root) as (send, run):
                run(site, "site")
                run(line, key)
                layers = {m["layer"][0] for m in meshes(send, "FG")} | {"EG:" + m["layer"][0] for m in meshes(send, "EG")}
                assert layers == {"N", "EG:T"}, (key, layers)

    # ── Plain faces (decision G) ─────────────────────────────────────────────

    def face(send, layer, x0, z0, slope=0.0):
        send("run", cmd=f"-LAYER M {layer} ")
        before = {e["handle"] for e in send("query")["entities"]}
        corners = [(x0, 0), (x0 + 20, 0), (x0 + 20, 20), (x0, 20)]
        points = " ".join(f"{155000 + x},{463000 + y},{z0 + slope * (x - x0)}" for x, y in corners)
        send("run", cmd=f"3DFACE {points}  ")
        new, = [e["handle"] for e in send("query")["entities"] if e["handle"] not in before]
        return new

    revision = lambda: survey("plainR", grid("R", range(0, 21, 10), range(0, 21, 10), lambda x, y: 1.5 + 0.05 * x))

    @case("G3: replacing a plain existing face leaves a plain design face on its own layer")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            b = face(send, "B-XX-OG-TRIANGULATIE-G", 0, 1.0)
            n = face(send, "N-XX-OG-TRIANGULATIE-G", 0, 2.0, slope=0.1)
            run(f"CIV_LANDXML {revision()} VERVANGT={b}", "replacePlain")
            layers = {e["handle"]: e["layer"] for e in send("query")["entities"]}
            assert layers[b].startswith("V-") and layers[n].startswith("N-"), layers

    @case("G19: contours of a sloping 3D face on layer 0, selected")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            loose = face(send, "0", 100, 1.0, slope=0.1)
            send("select", handles=[loose])
            run("CIV_CONTOURS INTERVAL=1", "loose")
            assert "+1,00" in result("loose")["message"] and "+3,00" in result("loose")["message"], result("loose")

    @case("contours and the height analysis without existing ground read a terrain of status T, never a superseded one")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {square('Oud', 100, 0, 20, 10.0, file='oldV')}", "old")
            run(f"CIV_LANDXML {square('Nieuw', 100, 0, 20, 11.0, file='newV')} VERVANGT=Oud", "new")
            new = meshes(send, "Nieuw")
            send("run", cmd=f"-LAYER UNLOCK {new[0]['layer']} ")
            send("select", handles=[e["handle"] for e in new])
            send("run", cmd="ERASE")
            send("select", handles=[])
            assert not meshes(send, "Nieuw")
            sloped = survey("sloped", grid("Talud", range(0, 21, 10), range(0, 21, 10), lambda x, y: 1.0 + 0.1 * x))
            run(f"CIV_LANDXML {sloped} STATUS=T", "sloped")
            run("CIV_CONTOURS INTERVAL=1", "contoursT")
            message = result("contoursT")["message"]
            assert "+1,00" in message and "+3,00" in message and "+10,00" not in message, message
            run("CIV_ELEVATION_ANALYSIS", "analysisT")
            data = result("analysisT")["data"]
            assert "Oud" not in json.dumps(data), data

    @case("G20: OPPERVLAK=B with a design selected reads the existing ground")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {revision()}", "existing")
            n = face(send, "N-XX-OG-TRIANGULATIE-G", 0, 2.0, slope=0.1)
            # A design selected (2-4 m), OPPERVLAK=B: the existing ground
            # (R, 1.5-2.5 m).
            send("select", handles=[n])
            run("CIV_CONTOURS OPPERVLAK=B INTERVAL=0.5", "statusB")
            message = result("statusB")["message"]
            assert "+2,50" in message and "+4,00" not in message, message
            send("select", handles=[])

    @case("J1: plain faces on two layers replaced together stay two terrains through save and reopen, restore and reorder")
    def _():
        plots = work / "plots.dwg"
        with drawing(root) as (send, run):
            run(site, "site")
            run(f"CIV_LANDXML {survey('plots', grid('R', range(0, 61, 10), range(0, 21, 10), lambda x, y: 1.5))}", "plots")
            f1 = face(send, "B-XX-OG-TRIANGULATIE-G", 0, 1.0)
            f2 = face(send, "B-GR-OG-TRIANGULATIE-G", 40, 1.2)
            run(f"CIV_TERRAIN_ORDER TERREIN=R VERVANGT={f1};{f2}", "replacePlain")
            # Selected alone, one superseded face is exported alone.
            out = work / "plain-f1.xml"
            send("select", handles=[f1])
            run(f"CIV_LANDXML_EXPORT PAD={out} ALLES=nee", "exportF1")
            send("select", handles=[])
            exported = [len(list(s.iterfind(".//{*}F"))) for s in ET.parse(out).iterfind(".//{*}Surface")]
            assert exported == [2], exported
            assert not send("save", path=str(plots)).get("dropped_on_save")
        with drawing(root, plots) as (send, run):
            run(f"CIV_TERRAIN_ORDER HERSTEL={f1}", "restoreF1")
            layers = {e["handle"]: e["layer"] for e in send("query")["entities"]}
            assert layers[f1] == "B-XX-OG-TRIANGULATIE-G" and layers[f2] == "V-GR-OG-TRIANGULATIE-G", layers
            run(f"CIV_TERRAIN_ORDER HERSTEL={f2}", "restoreF2")
            run(f"CIV_TERRAIN_ORDER TERREIN={f2} ONDER={f1}", "reorderPlain")
            assert not send("save", path=str(plots)).get("dropped_on_save")
        with drawing(root, plots) as (send, run):
            run("CIV_TERRAIN_ORDER", "plainOrder")
            handles = [d["handle"] for d in result("plainOrder")["data"]["volgorde"]]
            assert f1 in handles and f2 in handles and handles.index(f1) < handles.index(f2), handles
            layers = {e["handle"]: e["layer"] for e in send("query")["entities"]}
            assert layers[f1] == "B-XX-OG-TRIANGULATIE-G" and layers[f2] == "B-GR-OG-TRIANGULATIE-G", layers

    @case("J3: two plain faces on one layer, each replaced by its own survey, restore on their own")
    def _():
        with drawing(root) as (send, run):
            run(site, "site")
            f1 = face(send, "B-XX-OG-TRIANGULATIE-G", 0, 1.0)
            run(f"CIV_LANDXML {survey('plainP', grid('P', range(0, 21, 10), range(0, 21, 10), lambda x, y: 1.5))} VERVANGT={f1}", "p")
            f2 = face(send, "B-XX-OG-TRIANGULATIE-G", 40, 1.2)
            run(f"CIV_LANDXML {survey('plainQ', grid('Q', range(40, 61, 10), range(0, 21, 10), lambda x, y: 1.6))} VERVANGT={f2}", "q")
            run(f"CIV_TERRAIN_ORDER HERSTEL={f2}", "restoreF2")
            layers = {e["handle"]: e["layer"] for e in send("query")["entities"]}
            assert layers[f2].startswith("B-") and layers[f1].startswith("V-"), layers
            info = info_by(run, "handle")
            assert "'P'" in info[f1]["vervangen_door"], info

    @case("J2: a revision with its first tile erased, and a copy that replaced another survey, keep their links through save and reopen")
    def _():
        n = 320  # 102,400 points: two meshes
        tiled = survey("tiledR", grid("R", [c / 10 for c in range(n)], [r / 10 for r in range(n)], lambda x, y: 1.5))
        links = work / "links.dwg"
        with drawing(root) as (send, run):
            run(site, "site")
            # A only at R's corner: what R leaves of it is quick to find.
            run(f"CIV_LANDXML {square('A', 30, 30, 10, 1.0, file='linkA')}", "a")
            run(f"CIV_LANDXML {square('B', 0, 300, 40, 1.0, file='linkB')}", "b")
            run(f"CIV_LANDXML {square('S', 0, 200, 20, 1.6, file='linkS')}", "s")
            run(f"CIV_LANDXML {tiled} VERVANGT=A", "r")
            r = sorted((e["handle"] for e in meshes(send, "R")), key=lambda h: int(h, 16))
            assert len(r) == 2, r
            s, = [e for e in meshes(send, "S")]
            send("run", cmd=f"-LAYER UNLOCK {s['layer']} ")
            before = {e["handle"] for e in send("query")["entities"]}
            send("select", handles=[s["handle"]])
            assert send("run", cmd="COPY 0,0 0,100  ")["added"] == 1
            copy, = [e["handle"] for e in meshes(send, "S") if e["handle"] not in before]
            run(f"CIV_TERRAIN_ORDER TERREIN={copy} VERVANGT=B", "copyB")
            send("select", handles=[r[0]])
            send("run", cmd="ERASE")
            send("select", handles=[])
            a, b = meshes(send, "A")[0]["handle"], meshes(send, "B")[0]["handle"]

            def linked(run, key):
                info = info_by(run, "handle")
                assert [v.split("'")[1] for v in info[r[1]].get("vervangt", [])] == ["A"], (key, info[r[1]])
                assert [v.split("'")[1] for v in info[copy].get("vervangt", [])] == ["B"], (key, info[copy])
                assert "vervangt" not in info[s["handle"]], (key, info[s["handle"]])
                assert r[1] in info[a]["vervangen_door"] and copy in info[b]["vervangen_door"], (key, info[a], info[b])
            linked(run, "erased")
            assert not send("save", path=str(links)).get("dropped_on_save")
        with drawing(root, links) as (send, run):
            linked(run, "reopened")
            run(f"CIV_TERRAIN_ORDER HERSTEL={b}", "restoreB")
            info = info_by(run, "handle")
            assert info[b]["status"] == "actueel" and info[a]["status"] == "vervangen" and "vervangt" not in info[copy], info

    # ── What a result says (decision H) ──────────────────────────────────────

    @case("H21: the corridor names the deliveries its ground came from")
    def _():
        west = survey("west21", grid("West", range(0, 61, 10), ys, lambda x, y: 2.0 + 0.01 * x))
        east = survey("east21", grid("Oost", range(50, 121, 10), ys, lambda x, y: 2.1 + 0.01 * x))
        with drawing(root) as (send, run):
            axis = street_drawing(send, run, west)
            run(f"CIV_LANDXML {east}", "east")
            run(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10 DWARSPROFIELEN=nee", "corridor21")
            reply = result("corridor21")
            assert sorted(reply["data"]["maaiveld_leveringen"]) == ["Oost", "West"], reply["data"]
            assert "Oost" in reply["message"] and "West" in reply["message"], reply["message"]

    # ── The elevation analysis ───────────────────────────────────────────────

    def bands_as_known(hatches):
        """Five regions in four bands; their areas known by hand."""
        areas = {layer[-2:]: sorted(a for a, _ in hs) for layer, hs in hatches.items()}
        assert areas == {"01": [200], "02": [200], "03": [200, 300], "04": [2300]}, areas
        # The pit is an island: its outline is the ring around the pit at
        # exactly 4 m, a hole in band 4, which runs on across the seam with
        # the T-junction and the step of 1 m and under the survey on top.
        (_, rings), = hatches["OI-ANALYSE-HOOGTE-B-04"]
        assert len(rings) == 2, [len(r) for r in rings]
        pit = {(155060, 463010), (155070, 463020), (155070, 463030), (155060, 463030), (155050, 463020), (155050, 463010)}
        island = next(r for a, r in hatches["OI-ANALYSE-HOOGTE-B-03"] if a == 300)
        for ring in (rings[1], island[0]):
            assert {(round(x, 6), round(y, 6)) for x, y in ring} == pit, ring
        # Band borders on the slope are its contours of 2, 3 and 4 m.
        for band, (x0, x1) in (("01", (0, 10)), ("02", (10, 20)), ("03", (20, 30))):
            (_, (ring,)), = [h for h in hatches[f"OI-ANALYSE-HOOGTE-B-{band}"] if h[0] == 200]
            xs = [x - 155000 for x, _ in ring]
            assert math.isclose(min(xs), x0, abs_tol=1e-6) and math.isclose(max(xs), x1, abs_tol=1e-6), (band, xs)

    # In Dutch and in English: each band's plan area and its share of 3200 m².
    legend = {
        "nl": ["Hoogteanalyse bestaand terrein", "+1,00 tot +2,00 m · 200,00 m² · 6,3 %", "+2,00 tot +3,00 m · 200,00 m² · 6,3 %",
               "+3,00 tot +4,00 m · 500,00 m² · 15,6 %", "+4,00 tot +5,00 m · 2.300,00 m² · 71,9 %"],
        "en": ["Elevation analysis existing ground", "+1.00 to +2.00 m · 200.00 m² · 6.3 %", "+2.00 to +3.00 m · 200.00 m² · 6.3 %",
               "+3.00 to +4.00 m · 500.00 m² · 15.6 %", "+4.00 to +5.00 m · 2,300.00 m² · 71.9 %"],
    }

    @case("the elevation analysis: a filled area per region, bounded by the contours, its plan area in the legend, one analysis after a second run, another beside it on another subject")
    def _():
        # A slope of 1 m in 10 m whose triangles are dense in its first
        # 10 m and one large cell after; east of it, across a seam with a
        # T-junction and a step of 1 m, a flat survey exactly at a band
        # height (4 m) with a pit of 1 m; on that, a survey at 4.5 m whose
        # outline cuts its triangles. Bands of 1 m from 1 m: by hand
        # 200, 200, 200 + 300 (the pit) and 200 + 2100 m². The drawing of
        # `tests/fixtures/dwg/elevation-analysis-3ebb37b.dwg` is this one,
        # with the analysis as that version drew it.
        files = [
            survey("bandSlope", grid("Helling", (0, 2, 4, 6, 8, 10, 40), (0, 20), lambda x, y: 1 + 0.1 * x)),
            survey("bandPit", grid("Put", range(40, 101, 10), range(0, 41, 10), lambda x, y: 3.0 if (x, y) == (60, 20) else 4.0)),
            survey("bandTop", grid("Bovenop", (75, 95), (5, 35), lambda x, y: 4.5)),
        ]
        with language("nl"):
            with drawing(root) as (send, run):
                run(site, "site")
                for i, f in enumerate(files):
                    run(f"CIV_LANDXML {f}", f"bands{i}")
                run("CIV_ELEVATION_ANALYSIS BANDEN=4", "analysis")
                run("CIV_ELEVATION_ANALYSIS BANDEN=4", "analysisAgain")
                data = result("analysisAgain")["data"]
                assert data["gebieden"] == 5 and data["open_randen"] == 0, data
                assert not send("save", path=str(work / "bands.dwg")).get("dropped_on_save")
            with drawing(root, work / "bands.dwg") as (send, run):
                hatches, texts, other = map_of(send, "OI-ANALYSE-HOOGTE")
                bands_as_known(hatches)
                assert sorted(texts) == sorted(legend["nl"]), texts
                # A swatch per band beside the legend: nothing else.
                assert len(other) == 4, other
                # Of the pit's survey alone, another subject: its analysis
                # stays beside that of the whole ground, which is left as
                # it was, and its legend does not lie on the other's.
                analysed = lambda: {e["handle"]: e["layer"] for e in send("query")["entities"] if e["layer"].startswith("OI-ANALYSE-HOOGTE-")}
                whole = analysed()
                send("select", handles=[m["handle"] for m in meshes(send, "Put")])
                run("CIV_ELEVATION_ANALYSIS BANDEN=4", "pitAnalysis")
                send("select", handles=[])
                pit = "OI-ANALYSE-HOOGTE-" + result("pitAnalysis")["data"]["onderwerp"] + "-"
                beside = analysed()
                assert pit.startswith("OI-ANALYSE-HOOGTE-B-") and {h: l for h, l in beside.items() if not l.startswith(pit)} == whole and len(beside) > len(whole), (pit, len(whole), len(beside))
                blocks = annotation_blocks(send, {"whole": ("OI-ANALYSE-HOOGTE-B-LEGENDA", "\0"), "pit": (pit + "LEGENDA", "\0")})
                assert not overlapping(blocks), blocks
                # Two analyses of the whole ground started at once: the
                # second replaces the first, as one after the other would.
                api = root / "OpenCADStudio" / "open-infra" / "api"
                for key in ("atOnce1", "atOnce2"):
                    (api / (key + ".json")).unlink(missing_ok=True)
                    send("run", cmd=f"CIV_ELEVATION_ANALYSIS BANDEN=4 ID={key}")
                stop = time.monotonic() + 120
                while not all((api / (key + ".json")).exists() for key in ("atOnce1", "atOnce2")):
                    assert time.monotonic() < stop, "two analyses at once did not answer"
                    send("run", cmd="GIS_INFRA_CATALOG QUERY=persleiding")
                at_once = analysed()
                assert {h: l for h, l in at_once.items() if l.startswith(pit)} == {h: l for h, l in beside.items() if l.startswith(pit)}, "the pit's analysis changed"
                assert len([l for l in at_once.values() if not l.startswith(pit)]) == len(whole), ("two at once leave two analyses", len(whole), len(at_once))
        # A drawing of the version before, whose analysis was a SOLID
        # per triangle: run again in English, it is replaced.
        with language("en"):
            fixture = work / "elevation-analysis.dwg"
            shutil.copy(REPO / "tests" / "fixtures" / "dwg" / "elevation-analysis-3ebb37b.dwg", fixture)
            with drawing(root, fixture) as (send, run):
                assert len(map_of(send, "OI-ANALYSE-HOOGTE")[2]) == 76, map_of(send, "OI-ANALYSE-HOOGTE")[2]
                earlier = {e["handle"] for e in send("query")["entities"] if e["layer"].startswith("OI-ANALYSE-HOOGTE-")}
                send("select", handles=[m["handle"] for m in meshes(send, "Put")])
                run("CIV_ELEVATION_ANALYSIS BANDEN=4", "pitLegacy")
                assert earlier <= {e["handle"] for e in send("query")["entities"]} and result("pitLegacy")["data"].get("eerdere_niet_herkend") == len(earlier), ("an analysis of the pit replaced that of the whole ground", result("pitLegacy")["data"])
                assert send("run", cmd="U")["status"] == "completed"
                send("select", handles=[])
                run("CIV_ELEVATION_ANALYSIS BANDEN=4", "analysisLegacy")
                hatches, texts, other = map_of(send, "OI-ANALYSE-HOOGTE")
                bands_as_known(hatches)
                assert sorted(texts) == sorted(legend["en"]) and len(other) == 4, (texts, other)

    print("Existing ground per case: " + json.dumps(report, indent=1))
    assert all(v == "green" for v in report.values()), report
    print("The existing ground is one ordered composite: overlaps never refuse, the order is shown, changed, undone and saved.")


def survey_sources(root, online=False):
    """Two field crews measured the same points with different units and column names."""
    from infra_objects import drawing, fields

    def observations(send):
        points = {}
        for e in send("query")["entities"]:
            if e["type"] == "Point":
                record = dict(item.split("=", 1) for item in fields(send, e["handle"], "OPENINFRA"))
                points[record["puntnummer"]] = record
        return points

    def reply(name):
        return json.loads((root / "OpenCADStudio" / "open-infra" / "api" / (name + ".json")).read_text(encoding="utf-8"))

    for crew, unit, column, values in [
        ("bank", "meter", "hoogte", [0, 0.3048, 0.6096, None]),
        ("field", "foot", "Level", [0, 1, 2, -9999]),
    ]:
        profile = root / f"{crew} profile.json"
        source = root / f"{crew} survey.geojson"
        identifier = "nummer" if crew == "bank" else "Station"
        definition = dict(version=1, id=crew, name=crew, attribution=f"Crew {crew}",
                          identifier=identifier, code="type",
                          height=dict(field=column, unit=unit, missing=[-9999], datum="Pier 7"))
        profile.write_text(json.dumps(definition))
        rows = []
        for name, z, (x, y) in zip("ABCD", values, [(0, 0), (20, 0), (0, 10), (5, 2)]):
            props = {identifier: name, column: z, "type": "SUR", "z": -555, "bron": "other", "code": "ZZ",
                     "prefix": "0003", "text": "123", "ok": False, "empty": None}
            rows.append(dict(type="Feature", properties=props,
                             geometry=dict(type="Point", coordinates=[155000 + x, 463000 + y, 42])))
        source.write_text(json.dumps(dict(type="FeatureCollection", features=rows)))
        dwg = root / f"{crew}.dwg"
        plain = f'GIS_FILE_IMPORT "{source}" EPSG:28992'
        mapped = f'{plain} SURVEY="{profile}"'
        with drawing(root, offline=True) as (send, run):
            run("GIS_SITE RD 155000 463000 100 100 Pier", "site")
            run(plain, "plain")
            assert [e["type"] for e in send("query")["entities"]] == ["Circle"] * 4
            send("run", cmd="U")
            if crew == "bank":
                # Changing the last row must never leave the first three in the drawing.
                last = rows[-1]
                for damaged in [
                    dict(last, properties={**last["properties"], identifier: "A"}),
                    dict(last, properties={**last["properties"], identifier: None}),
                    dict(last, properties={k: v for k, v in last["properties"].items() if k != column}),
                    dict(last, properties={**last["properties"], column: "NaN"}),
                    dict(last, geometry=dict(type="MultiPoint", coordinates=[[155005, 463002]])),
                    dict(last, properties={**last["properties"], "remark": "x" * 256}),
                ]:
                    source.write_text(json.dumps(dict(type="FeatureCollection", features=rows[:-1] + [damaged])))
                    run(mapped, "badrow", success=False)
                    assert not send("query")["entities"]
                # Fields that each fit but together exceed what a DWG keeps for
                # one object: the drawing could no longer be saved as DWG.
                wide = dict(last, properties={**last["properties"], **{f"p{i:02d}": "x" * 220 for i in range(80)}})
                source.write_text(json.dumps(dict(type="FeatureCollection", features=rows[:-1] + [wide])))
                run(mapped, "wide", success=False)
                assert "D · " in reply("wide")["message"], reply("wide")
                assert not send("query")["entities"]
                # Exclude an oversized optional comment without editing the original delivery.
                profile.write_text(json.dumps(dict(definition, keep=["bron"])))
                run(mapped, "nocomment")
                kept = observations(send)["D"]
                assert kept["oi.source.v1.field.bron"] == "other" and "oi.source.v1.field.remark" not in kept
                assert kept[f"oi.source.v1.field.{identifier}"] == "D" and "z" not in kept
                send("run", cmd="U")
                profile.write_text(json.dumps(dict(definition, id="bro-gmw-ground")))
                run(mapped, "reserved", success=False)
                profile.write_text(json.dumps(dict(definition, height=dict(definition["height"], unit="feet?"))))
                run(mapped, "badunit", success=False)
                profile.write_text(json.dumps(dict(definition, height=dict(definition["height"], missing=[]))))
                bottom = dict(last, properties={**last["properties"], column: -9999})
                source.write_text(json.dumps(dict(type="FeatureCollection", features=rows[:-1] + [bottom])))
                run(mapped, "undeclared", success=False)
                assert not send("query")["entities"]
                # A marker matches only its own JSON type: the text "0" as
                # missing value leaves a measured number 0 alone.
                profile.write_text(json.dumps(dict(definition, height=dict(definition["height"], missing=["0"]))))
                text_zero = dict(last, properties={**last["properties"], column: "0"})
                source.write_text(json.dumps(dict(type="FeatureCollection", features=rows[:-1] + [text_zero])))
                run(mapped, "textzero")
                typed = observations(send)
                assert typed["A"]["z"] == "0.000" and "z" not in typed["D"], typed
                send("run", cmd="U")
                assert not send("query")["entities"]
                profile.write_text(json.dumps(definition))
                for extra in [dict(numberMatched=8), dict(links=[{"rel": "next", "href": "more"}])]:
                    source.write_text(json.dumps(dict(type="FeatureCollection", features=rows, **extra)))
                    run(mapped, "incomplete", success=False)
                    assert not send("query")["entities"]
                # Projected coordinates without a usable declaration need an explicit choice.
                source.write_text(json.dumps(dict(type="FeatureCollection", features=rows,
                                                  crs=dict(type="name", properties=dict(name="LOCAL:grid")))))
                run(f'GIS_FILE_IMPORT "{source}" SURVEY="{profile}"', "unknown_crs", success=False)
                assert not send("query")["entities"]
            run(mapped, "survey")
            answer = json.loads((root / "OpenCADStudio" / "open-infra" / "api" / "survey.json").read_text())
            assert answer["data"]["hoogtebereik_m"] == [0, 0.6096] and "0.610" in answer["message"], answer
            assert len(observations(send)) == 4
            send("run", cmd="U")
            assert not send("query")["entities"]
            send("run", cmd="REDO")
            assert not send("save", path=str(dwg)).get("dropped_on_save")
        with drawing(root, dwg, offline=True) as (send, run):
            points = observations(send)
            assert set(points) == set("ABCD"), points
            assert points["A"]["z"] == "0.000" and "z" not in points["D"]
            for record in points.values():
                assert record["bron"] == source.name and record["code"] == "SUR", record
                assert record["oi.source.v1.id"] == crew
                assert record["oi.source.v1.attribution"] == f"Crew {crew}"
                assert record["oi.source.v1.field.z"] == "-555"
                assert record["oi.source.v1.field.bron"] == "other"
                assert record["oi.height.v1.datum"] == "Pier 7"
            run(mapped, "twice", success=False)
            assert len([e for e in send("query")["entities"] if e["type"] == "Point"]) == 4
            run("GIS_SHEET Survey", "sheet")
            assert any(f"Crew {crew}" in e.get("text", "") for e in send("query")["entities"])
            send("run", cmd="U")
            csv = root / f"{crew}.csv"
            run(f"CIV_POINTS_EXPORT PAD={csv} FORMAAT=PENZD", "csv")
            heights = {r.split(",")[0]: r.split(",")[3] for r in csv.read_text().splitlines()}
            assert heights == dict(A="0.000", B="0.305", C="0.610", D=""), heights
            for ext in ["geojson", "gpkg"]:
                run(f"GIS_EXPORT {root}/{crew}.{ext}", "exchange")
            exported = json.loads((root / f"{crew}.geojson").read_text())["features"]
            values = [f["properties"] for f in exported if "oi.source.v1.id" in f["properties"]]
            assert len(values) == 4
            for record in values:
                for key, value in {"bron": "other", "prefix": "0003", "text": "123", "z": -555, "ok": False, "empty": None}.items():
                    assert record[f"oi.source.v1.field.{key}"] == value, record
            run("CIV_TIN BRON=PUNTEN", "surface")
            xml = root / f"{crew}.xml"
            run(f"CIV_LANDXML_EXPORT PAD={xml}", "xml")
            doc = ET.parse(xml)
            assert doc.find("{*}CoordinateSystem").get("verticalDatum") == "Pier 7"
            assert len(doc.findall(".//{*}Faces/{*}F")) == 1
        for ext in ["geojson", "gpkg"]:
            with drawing(root, offline=True) as (send, run):
                run("GIS_SITE RD 155000 463000 100 100 Pier", "site")
                run(f"GIS_FILE_IMPORT {root}/{crew}.{ext}", "restore")
                recovered = observations(send)
                assert set(recovered) == set(points)
                for name, point in points.items():
                    assert point.items() <= recovered[name].items(), recovered[name]
                assert "z" not in recovered["D"]
    print("Both survey descriptions preserved zero, unknown, attribution and terrain after DWG reopen.")
    survey_frames(root, online)


def survey_frames(root, online=False):
    """A delivered point lands where it was measured, or nowhere. Offline the
    program cannot fetch NSGI's grid or an EPSG definition; `online` runs the
    cases that need them."""
    from infra_objects import drawing, fields

    def reply(name):
        return json.loads((root / "OpenCADStudio" / "open-infra" / "api" / (name + ".json")).read_text(encoding="utf-8"))

    def delivery(name, rows, crs=None):
        doc = dict(type="FeatureCollection", features=[
            dict(type="Feature", properties=props, geometry=dict(type="Point", coordinates=xy)) for xy, props in rows])
        if crs:
            doc["crs"] = dict(type="name", properties=dict(name=crs))
        path = root / f"{name}.geojson"
        path.write_text(json.dumps(doc))
        return path

    def observations(send):
        points = {}
        for e in send("query")["entities"]:
            if e["type"] == "Point":
                record = dict(item.split("=", 1) for item in fields(send, e["handle"], "OPENINFRA"))
                points[record["puntnummer"]] = record
        return points

    def refused(send, run, command, name, *words):
        run(command, name, success=False)
        message = reply(name)["message"]
        assert all(w in message for w in words), message
        assert not send("query")["entities"], "a refused delivery drew something"

    def at(record, x, y):
        # The drawing keeps millimetres; the reference has a tenth of one.
        assert abs(float(record["x"]) - x) <= 0.0011 and abs(float(record["y"]) - y) <= 0.0011, (record["x"], record["y"], x, y)

    def mercator(lon, lat, ellipsoid=True):
        # EPSG Guidance Note 7-2, Mercator variant A: World Mercator
        # (EPSG:3395) on the WGS 84 ellipsoid, Pseudo-Mercator (EPSG:3857)
        # on its sphere.
        a, f = 6378137.0, 1 / 298.257223563
        ecc = math.sqrt(f * (2 - f)) if ellipsoid else 0
        phi = math.radians(lat)
        return (a * math.radians(lon),
                a * math.log(math.tan(math.pi / 4 + phi / 2) * ((1 - ecc * math.sin(phi)) / (1 + ecc * math.sin(phi))) ** (ecc / 2)))

    def csv_points(run, name):
        # CIV_POINTS_EXPORT reads the positions from the drawn points.
        csv = root / f"{name}.csv"
        run(f"CIV_POINTS_EXPORT PAD={csv} FORMAAT=PENZD", name)
        return {r.split(",")[0]: (float(r.split(",")[1]), float(r.split(",")[2])) for r in csv.read_text().splitlines()}

    # NSGI's self-validation set for RDNAPTRANS 2018 (Z001_ETRS89andRDNAP.txt,
    # first row): ETRS89 51.728601274 N, 4.712120126 E is RD 108360.8790, 415757.2745.
    lon, lat, x, y = 4.712120126, 51.728601274, 108360.8790, 415757.2745

    def wells(first):
        return [([lon, lat], {"bro_id": f"GMW{first:012d}", "ground_level_position": 0, "local_vertical_reference_point": "NAP"}),
                ([lon + 0.0002, lat], {"bro_id": f"GMW{first + 1:012d}", "ground_level_position": None, "local_vertical_reference_point": "NAP"})]

    declared = delivery("wells etrs89", wells(1), "urn:ogc:def:crs:EPSG::4258")
    bare = delivery("wells", wells(3))
    wgs84 = delivery("wells wgs84", wells(5), "urn:ogc:def:crs:OGC:1.3:CRS84")
    local = delivery("wells local", wells(7), "LOCAL:grid")
    site = f"GIS_SITE RD {x:.0f} {y:.0f} 100 100 Wells"
    with drawing(root, offline=True) as (send, run):
        run(site, "site")
        # A plain import names the one description that fits these fields.
        run(f'GIS_FILE_IMPORT "{declared}"', "plainwells")
        message = reply("plainwells")["message"]
        assert "SURVEY=bro-gmw-ground" in message and "ri-ninigret-2018" not in message, message
        send("run", cmd="U")
        refused(send, run, f'GIS_FILE_IMPORT "{declared}" SURVEY=ri-ninigret-2018', "misfit", "'ID'")
        # Without NSGI's correction grid ETRS89 lands centimetres off in RD.
        refused(send, run, f'GIS_FILE_IMPORT "{declared}" SURVEY=bro-gmw-ground', "nogrid", "NSGI")
        # WGS 84 and ETRS89 drift apart by centimetres a year: no silent equation.
        refused(send, run, f'GIS_FILE_IMPORT "{wgs84}" SURVEY=bro-gmw-ground', "wgs84",
                "World Geodetic System 1984", "Amersfoort")
        # A declaration that cannot be read is no absent one: the supplier's
        # ETRS89 does not stand in for it, the designer names the system.
        refused(send, run, f'GIS_FILE_IMPORT "{local}" SURVEY=bro-gmw-ground', "localgrid", "EPSG")
        assert "4258" not in reply("localgrid")["message"], reply("localgrid")
    if online:
        with drawing(root) as (send, run):
            run(site, "site")
            run(f'GIS_FILE_IMPORT "{declared}" SURVEY=bro-gmw-ground', "etrs89")
            # The supplier's ETRS89 applies when the file declares nothing.
            run(f'GIS_FILE_IMPORT "{bare}" SURVEY=bro-gmw-ground', "bare")
            placed = observations(send)
            assert len(placed) == 4, placed
            assert not send("save", path=str(root / "wells.dwg")).get("dropped_on_save")
        with drawing(root, root / "wells.dwg", offline=True) as (send, run):
            points = observations(send)
            for number in ("GMW000000000001", "GMW000000000003"):
                at(points[number], x, y)
                assert points[number]["z"] == "0.000" and points[number]["oi.height.v1.datum"] == "NAP", points[number]
            assert "z" not in points["GMW000000000002"] and "z" not in points["GMW000000000004"]

    # PROJ 9.8.1, conversion only (cs2cs EPSG:4326 EPSG:32619):
    # 71.66 W, 41.36 N is WGS 84 / UTM 19N E 277501.2884, N 4582135.9048.
    lon, lat, e, n = -71.66, 41.36, 277501.2884, 4582135.9048
    marsh = [([lon, lat], {"ID": "M1", "Elevation_m": 0}),
             ([lon + 0.0005, lat], {"ID": "M2", "Elevation_m": 0.5}),
             ([lon, lat + 0.0005], {"ID": "M3", "Elevation_m": 1.2}),
             ([lon + 0.0001, lat + 0.0001], {"ID": "M4", "Elevation_m": None})]
    plain = delivery("marsh", marsh)
    claimed = delivery("marsh etrs89", marsh, "urn:ogc:def:crs:EPSG::4258")
    swapped = delivery("marsh swapped", [([lat, lon], marsh[0][1])])
    nad83 = delivery("marsh nad83", marsh, "urn:ogc:def:crs:EPSG::6318")
    with drawing(root, offline=True) as (send, run):
        run(f"GIS_SITE {lon} {lat} 200 200 EPSG:32619 Marsh", "site")
        refused(send, run, f'GIS_FILE_IMPORT "{claimed}" SURVEY=ri-ninigret-2018', "claimed",
                "European Terrestrial Reference System 1989", "World Geodetic System 1984")
        # Valid degree ranges alone cannot detect swapped axes.
        refused(send, run, f'GIS_FILE_IMPORT "{swapped}" SURVEY=ri-ninigret-2018', "swapped", "EPSG:4326 → EPSG:32619")
        run(f'GIS_FILE_IMPORT "{plain}" SURVEY=ri-ninigret-2018', "marsh")
        assert not send("save", path=str(root / "marsh.dwg")).get("dropped_on_save")
    with drawing(root, root / "marsh.dwg", offline=True) as (send, run):
        points = observations(send)
        at(points["M1"], e, n)
        assert points["M1"]["z"] == "0.000" and "z" not in points["M4"], points
        assert points["M1"]["oi.height.v1.datum"] == "NAVD88"
        run("CIV_TIN BRON=PUNTEN", "marshtin")
        xml = root / "marsh.xml"
        run(f"CIV_LANDXML_EXPORT PAD={xml}", "marshxml")
        assert ET.parse(xml).find("{*}CoordinateSystem").get("verticalDatum") == "NAVD88"
    if online:
        # NAD83(2011) and WGS 84 differ by about a metre here.
        with drawing(root) as (send, run):
            run(f"GIS_SITE {lon} {lat} 200 200 EPSG:32619 Marsh", "site")
            refused(send, run, f'GIS_FILE_IMPORT "{nad83}" SURVEY=ri-ninigret-2018', "nad83",
                    "NAD83 (National Spatial Reference System 2011)", "World Geodetic System 1984")
        # Two ordinates of a geocentric position fix no place on the ground.
        geocentric = delivery("marsh geocentric", [([6378136.999035, 0, 110.574276], {"ID": "G1", "Elevation_m": 0})],
                              "urn:ogc:def:crs:EPSG::4978")
        with drawing(root) as (send, run):
            run("GIS_SITE 0 0 100 100 EPSG:3857", "site")
            refused(send, run, f'GIS_FILE_IMPORT "{geocentric}" SURVEY=ri-ninigret-2018', "geocentric", "EPSG:4978", "X, Y, Z")
        # A project system fetched once keeps its reference frame in the
        # drawing: the next import is verified offline after reopening.
        with drawing(root) as (send, run):
            run(f"GIS_SITE {lon} {lat} 200 200 EPSG:3395 Marsh", "site")
            assert not send("save", path=str(root / "mercator.dwg")).get("dropped_on_save")
        with drawing(root, root / "mercator.dwg", offline=True) as (send, run):
            run(f'GIS_FILE_IMPORT "{plain}" SURVEY=ri-ninigret-2018', "mercator")
            points = observations(send)
            assert len(points) == 4, points
            at(points["M1"], *mercator(lon, lat))
    # A drawing saved before its SITE record kept the reference frame (the
    # same World Mercator location, saved at eedbfcc): the frame of the
    # default RD location must not stand in for its own. Offline the frame
    # cannot be looked up; online the import goes through.
    before = root / "mercator before frame.dwg"
    shutil.copy(REPO / "tests" / "fixtures" / "dwg" / "mercator-site-2026-12-14.dwg", before)
    with drawing(root, before, offline=True) as (send, run):
        refused(send, run, f'GIS_FILE_IMPORT "{plain}" SURVEY=ri-ninigret-2018', "beforeframe", "EPSG:3395")
        assert "Amersfoort" not in reply("beforeframe")["message"], reply("beforeframe")
    if online:
        with drawing(root, before) as (send, run):
            run(f'GIS_FILE_IMPORT "{plain}" SURVEY=ri-ninigret-2018', "beforeframeonline")
            points = observations(send)
            assert len(points) == 4, points
            at(points["M1"], *mercator(lon, lat))
    # An export put back in another project follows the same rule as the
    # delivery: its survey points need a transformation the program can
    # vouch for. Dordrecht measured in WGS 84, designed in UTM 31N.
    profile = root / "pier.json"
    profile.write_text(json.dumps(dict(version=1, id="pier-7-survey", name="Pier 7 survey", attribution="Pier 7 field team",
                                       identifier="Station", height=dict(field="Level", unit="foot", datum="Pier 7"))))
    lon, lat = 4.6606, 51.8141
    pier = delivery("pier", [([lon, lat], {"Station": "P1", "Level": 1}), ([lon + 0.0002, lat], {"Station": "P2", "Level": 0})])
    with drawing(root, offline=True) as (send, run):
        run(f"GIS_SITE {lon} {lat} 200 200 EPSG:32631 Pier", "site")
        run(f'GIS_FILE_IMPORT "{pier}" SURVEY="{profile}"', "pier")
        for ext in ["geojson", "gpkg"]:
            run(f"GIS_EXPORT {root}/pier-export.{ext}", "pierexport")
    for ext in ["geojson", "gpkg"]:
        with drawing(root, offline=True) as (send, run):
            run("GIS_SITE RD 104885 425320 200 200 Pier", "site")
            refused(send, run, f'GIS_FILE_IMPORT "{root}/pier-export.{ext}"', "pierrd", "World Geodetic System 1984", "Amersfoort")
        # The same frame: only the projections apply.
        with drawing(root, offline=True) as (send, run):
            run(f"GIS_SITE {lon} {lat} 200 200 EPSG:3857 Pier", "site")
            run(f'GIS_FILE_IMPORT "{root}/pier-export.{ext}"', "piermercator")
            points = observations(send)
            assert set(points) == {"P1", "P2"}
            # The object record says where the point is now, as the point does.
            drawn = csv_points(run, f"piermercator-{ext}")
            for name, point in points.items():
                at(point, *drawn[name])
            at(points["P1"], *mercator(lon, lat, ellipsoid=False))
    # An exact position that is gone from a point (its record edited by
    # hand): its longitude and latitude place it, through the verified path.
    partial = json.loads((root / "pier-export.geojson").read_text())
    [p1] = [f for f in partial["features"] if f["properties"].get("puntnummer") == "P1"]
    extra = json.loads(p1["properties"]["cad_extra"])
    del extra["xy"]
    p1["properties"]["cad_extra"] = json.dumps(extra)
    (root / "pier-without-xy.geojson").write_text(json.dumps(partial))
    with drawing(root, offline=True) as (send, run):
        run(f"GIS_SITE {lon} {lat} 200 200 EPSG:3857 Pier", "site")
        run(f'GIS_FILE_IMPORT "{root}/pier-without-xy.geojson"', "piernoxy")
        points = observations(send)
        assert set(points) == {"P1", "P2"}, points
        drawn = csv_points(run, "piernoxy")
        x, y = mercator(lon, lat, ellipsoid=False)
        # GeoJSON keeps 8 decimals of a degree: about a millimetre.
        assert abs(drawn["P1"][0] - x) <= 0.002 and abs(drawn["P1"][1] - y) <= 0.002, (drawn["P1"], x, y)
        at(points["P1"], *drawn["P1"])
    # A spatial reference that keeps the EPSG number as its srs_id but is
    # another organisation's (a local grid): no system the program can
    # identify, so it cannot place survey points, not even unchanged.
    local_grid = root / "pier-local-grid.gpkg"
    shutil.copy(root / "pier-export.gpkg", local_grid)
    with sqlite3.connect(local_grid) as db:
        srs = db.execute("SELECT srs_id FROM gpkg_geometry_columns WHERE table_name = 'punten'").fetchone()[0]
        assert srs == 32631, srs
        db.execute("UPDATE gpkg_spatial_ref_sys SET srs_name = 'Pier grid', organization = 'LOCAL', organization_coordsys_id = 1, "
                   "definition = ? WHERE srs_id = ?",
                   ('LOCAL_CS["Pier grid",LOCAL_DATUM["Pier",0],UNIT["metre",1],AXIS["X",EAST],AXIS["Y",NORTH]]', srs))
    db.close()
    with drawing(root, offline=True) as (send, run):
        run(f"GIS_SITE {lon} {lat} 200 200 EPSG:32631 Pier", "site")
        refused(send, run, f'GIS_FILE_IMPORT "{local_grid}"', "pierlocalgrid", "punten")
    # A layer whose coordinate system the file no longer names (srs_id -1,
    # undefined Cartesian): the project's does not stand in for the system
    # survey points were measured in.
    undefined = root / "pier-undefined.gpkg"
    shutil.copy(root / "pier-export.gpkg", undefined)
    with sqlite3.connect(undefined) as db:
        column = db.execute("SELECT column_name FROM gpkg_geometry_columns WHERE table_name = 'punten'").fetchone()[0]
        db.execute("UPDATE gpkg_geometry_columns SET srs_id = -1 WHERE table_name = 'punten'")
        db.execute("UPDATE gpkg_contents SET srs_id = -1 WHERE table_name = 'punten'")
        for fid, blob in db.execute(f'SELECT fid, "{column}" FROM punten').fetchall():
            db.execute(f'UPDATE punten SET "{column}" = ? WHERE fid = ?', (blob[:4] + b"\xff\xff\xff\xff" + blob[8:], fid))
    db.close()
    with drawing(root, offline=True) as (send, run):
        run(f"GIS_SITE {lon} {lat} 200 200 EPSG:3857 Pier", "site")
        refused(send, run, f'GIS_FILE_IMPORT "{undefined}"', "pierundefined", "punten")
    # A survey point moved in a GIS editor: its edited longitude and latitude
    # hold, and they are verified, not the RD position the export also kept.
    rd = delivery("pier rd", [([104885.0, 425320.0], {"Station": "R1", "Level": 1})], "urn:ogc:def:crs:EPSG::28992")
    with drawing(root, offline=True) as (send, run):
        run("GIS_SITE RD 104885 425320 200 200 Pier", "site")
        run(f'GIS_FILE_IMPORT "{rd}" SURVEY="{profile}"', "pierrdimport")
        run(f"GIS_EXPORT {root}/pier-rd-export.geojson", "pierrdexport")
    edited = json.loads((root / "pier-rd-export.geojson").read_text())
    moved = [f for f in edited["features"] if f["properties"].get("oi.source.v1.kind") == "survey"]
    assert len(moved) == 1, edited
    moved[0]["geometry"]["coordinates"] = [lon, lat]
    (root / "pier-rd-edited.geojson").write_text(json.dumps(edited))
    with drawing(root, offline=True) as (send, run):
        run(f"GIS_SITE {lon} {lat} 200 200 EPSG:3857 Pier", "site")
        run(f'GIS_FILE_IMPORT "{root}/pier-rd-edited.geojson"', "pieredited")
        x, y = mercator(lon, lat, ellipsoid=False)
        # GeoJSON keeps 8 decimals of a degree: about a millimetre.
        e, n = csv_points(run, "pieredited")["R1"]
        assert abs(e - x) <= 0.002 and abs(n - y) <= 0.002, (e, n, x, y)
        at(observations(send)["R1"], e, n)
    # The same edited point in a file that declares its system: the
    # declaration holds, not the GeoJSON default. ETRS89 to WGS 84 has no
    # verified transformation; a declaration that cannot be read is refused.
    etrs89 = dict(edited, features=moved, crs=dict(type="name", properties=dict(name="urn:ogc:def:crs:EPSG::4258")))
    (root / "pier-etrs89-edited.geojson").write_text(json.dumps(etrs89))
    (root / "pier-local-edited.geojson").write_text(json.dumps(dict(etrs89, crs=dict(type="name", properties=dict(name="LOCAL:grid")))))
    with drawing(root, offline=True) as (send, run):
        run(f"GIS_SITE {lon} {lat} 200 200 EPSG:3857 Pier", "site")
        refused(send, run, f'GIS_FILE_IMPORT "{root}/pier-etrs89-edited.geojson"', "pieretrs89",
                "European Terrestrial Reference System 1989", "World Geodetic System 1984")
        refused(send, run, f'GIS_FILE_IMPORT "{root}/pier-local-edited.geojson"', "pierlocalcrs", "EPSG")
        assert "4326" not in reply("pierlocalcrs")["message"], reply("pierlocalcrs")
    if online:
        # A geocentric system gives no position with two ordinates, also when
        # the export and the project name the same one.
        geocentric = json.loads((root / "pier-export.geojson").read_text())
        geocentric["openinfra"]["crs"] = "EPSG:4978"
        (root / "pier-geocentric.geojson").write_text(json.dumps(geocentric))
        with drawing(root) as (send, run):
            # The location is kept; only GEODATA for other CAD programs is refused.
            run("GIS_SITE 0 0 100 100 EPSG:4978", "site", warned=True)
            assert reply("site")["data"]["projectlocatie"]["crs"] == "EPSG:4978", reply("site")
            refused(send, run, f'GIS_FILE_IMPORT "{root}/pier-geocentric.geojson"', "piergeocentric", "EPSG:4978", "X, Y, Z")
    print("Survey points landed within a millimetre of NSGI's and PROJ's values, or were refused with the missing transformation.")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--ocs", default=os.environ.get("OCS_BIN", ocs_e2e.default_ocs()))
    ap.add_argument("--port", type=int, default=18813)
    ap.add_argument("--no-install", action="store_true", help="use the plugins already in the isolated folder")
    ap.add_argument("--height-references", action="store_true", help="run the offline DWG height checks only")
    ap.add_argument("--ahn", action="store_true", help="with --height-references: also the sewer checks that fetch AHN from PDOK")
    ap.add_argument("--survey-sources", action="store_true", help="run the offline survey description checks")
    ap.add_argument("--online", action="store_true", help="with --survey-sources: also the cases that download NSGI's grid and EPSG definitions")
    args = ap.parse_args()
    if args.ahn and not args.height_references:
        ap.error("--ahn only applies to --height-references")
    if args.online and not args.survey_sources:
        ap.error("--online only applies to --survey-sources")
    if args.height_references or args.survey_sources:
        os.environ["OCS_BIN"] = args.ocs
        with tempfile.TemporaryDirectory() as work:
            if args.height_references:
                height_references(Path(work), args.ahn)
            if args.survey_sources:
                survey_sources(Path(work), args.online)
        return
    OUT.mkdir(parents=True, exist_ok=True)
    xdg = OUT / "xdg"
    if not args.no_install:
        install(xdg)
    os.environ["XDG_CONFIG_HOME"] = str(xdg)
    api_dir = xdg / "OpenCADStudio" / "open-infra" / "api"
    ocs_e2e.OUT = OUT
    ocs = ocs_e2e.Ocs(args.ocs, args.port)
    results = []
    state = {}

    def step(name, fn):
        t = time.time()
        try:
            ok, detail = fn()
        except Exception as e:  # noqa: BLE001
            ok, detail = False, f"{type(e).__name__}: {e}"
        results.append((name, ok, detail, time.time() - t))
        print(("✔" if ok else "✘"), name, "—", detail, flush=True)
        return ok

    def run_id(cmd, rid, timeout=600):
        """Run an Open Infra command with ID= and wait for its JSON result."""
        path = api_dir / f"{rid}.json"
        if path.exists():
            path.unlink()
        ocs.run(f"{cmd} ID={rid}")
        t0 = time.time()
        while time.time() - t0 < timeout:
            if path.exists():
                time.sleep(0.2)
                r = json.loads(path.read_text())
                if not r.get("ok"):
                    raise RuntimeError(r.get("message"))
                return r
            time.sleep(0.5)
        raise RuntimeError(f"{cmd.split()[0]}: no result within {timeout} s")

    def capture(name, bounds=None):
        path = OUT / f"{name}.png"
        if path.exists():
            path.unlink()
        body = {"path": str(path), "document_id": ocs.doc(), "max_dimension": 1400}
        if bounds:
            body.update({"view": "region", "bounds": bounds})
        ocs.call("/capture", body)
        t0 = time.time()
        while not (path.exists() and path.stat().st_size > 0) and time.time() - t0 < 60:
            time.sleep(0.25)
        return path.exists()

    def save(path):
        """Save the drawing as `path`: the automation save, else QSAVE of
        the start drawing and a copy."""
        try:
            ocs.call("/save", {"path": str(path), "document_id": ocs.doc()})
        except Exception:  # noqa: BLE001
            pass
        t0 = time.time()
        while not path.exists() and time.time() - t0 < 10:
            time.sleep(0.5)
        if not path.exists():
            ocs.run("QSAVE")
            time.sleep(3)
            shutil.copy(OUT / "start.dwg", path)
        return path.exists()

    def site():
        ocs.run("GIS_SITE RD 104885 425320 200 150 Dordrecht")
        time.sleep(2)
        return True, "GIS_SITE RD 104885 425320 200 150 Dordrecht"

    def tin():
        r = run_id("CIV_TIN BRON=AHN AFSTAND=5", "ux-tin")
        d = r["data"]
        state["ground"] = (d["hoogte_min"], d["hoogte_max"])
        return d["driehoeken"] > 500 and d["laag"].startswith("B-"), f"{d['driehoeken']} triangles on {d['laag']}, {d['hoogte_min']:.2f}–{d['hoogte_max']:.2f} m"

    def ahn_datum():
        path = OUT / "ahn.ifc"
        run_id(f"CIV_IFC BESTAND={path}", "ux-ahn-ifc", 900)
        mc = check(ifc=path)["ifc"]["map_conversion"]
        return mc.get("vertical") in ("NAP", "EPSG:5709"), f"AHN terrain only: {mc}"

    def points():
        r = run_id("CIV_POINT 104850,425300 104920,425340 NR=501 CODE=PUT", "ux-pt")
        return r["data"].get("punten") == 2, r["message"][:160]

    def axis():
        r = run_id("CIV_ALIGNMENT PI=104800,425270;104880,425290;104960,425360 R=60", "ux-as")
        d = r["data"]
        state["axis"] = d["as"]
        state["axis_len"] = d["lengte_m"]
        state["axis_name"] = d["naam"]
        return d["bogen"] == 1 and d["lengte_m"] > 150, f"{d['naam']} handle {d['as']}: {d['lengte_m']:.3f} m, {d['bogen']} curve"

    def profiles():
        r = run_id(f"CIV_LONG_PROFILE AS={state['axis']}", "ux-lp")
        lo, hi = r["data"]["maaiveld_min"], r["data"]["maaiveld_max"]
        mid = round((lo + hi) / 2, 2)
        state["pvi"] = [(0.0, mid), (80.0, mid + 0.6), (state["axis_len"], mid - 0.2)]
        pvi = ";".join(f"{s:.3f}:{z:.2f}" for s, z in state["pvi"])
        r2 = run_id(f"CIV_DESIGN_PROFILE AS={state['axis']} PVI={pvi} BOOG=40", "ux-op")
        n = len(r2["data"]["pvi"])
        return n == 3, f"ground {lo:.2f}–{hi:.2f} m; design {pvi}, {n} PVIs"

    def corridor():
        r = run_id(f"CIV_CORRIDOR AS={state['axis']} SJABLOON=weg FREQUENTIE=10", "ux-cor", 900)
        d = r["data"]
        state["corridor"] = d
        return d["driehoeken"] > 0 and d["kantlijnen"] > 0, f"{d['dwarsprofielen']} sections, {d['driehoeken']} triangles, {d['kantlijnen']} feature lines, cut {d['afgraven_m3']:.0f} m³, fill {d['ophogen_m3']:.0f} m³"

    def landxml():
        path = OUT / "dordrecht.xml"
        r = run_id(f"CIV_LANDXML_EXPORT BESTAND={path} ALLES", "ux-lx")
        rep = check(landxml=path)["landxml"]
        state["landxml"] = rep
        (OUT / "landxml-check.json").write_text(json.dumps(rep, indent=1))
        states = sorted(s["state"] for s in rep["surfaces"])
        al = rep["alignments"][0] if rep["alignments"] else {}
        ok = (
            rep["valid"]
            and rep["epsg"] == "28992"
            and rep["cgpoints"] >= 2
            and states == ["existing", "proposed"]
            and any(s["breaklines"] > 0 for s in rep["surfaces"])
            and al.get("profsurf") == 1
            and al.get("pvi") == 3
            and al.get("curves") == 1
            and abs(al.get("length", 0) - state["axis_len"]) < 1e-3
            and rep["planfeatures"] > 0
        )
        return ok, f"XSD {'valid' if rep['valid'] else 'INVALID ' + str(rep['errors'][:3])}; {rep['cgpoints']} points, surfaces {[(s['name'], s['state'], s['faces']) for s in rep['surfaces']]}, alignment {al}, {rep['planfeatures']} plan features; {r['message'][:120]}"

    def ifc():
        path = OUT / "dordrecht.ifc"
        r = run_id(f"CIV_IFC BESTAND={path}", "ux-ifc", 900)
        state["ifc_result"] = r["data"]
        rep = check(ifc=path)["ifc"]
        state["ifc"] = rep
        (OUT / "ifc-check.json").write_text(json.dumps(rep, indent=1))
        mc = rep.get("map_conversion", {})
        al = rep["alignments"][0] if rep["alignments"] else {}
        fp = al.get("FootPrint_Curve2D", {})
        first_pi = (104800 - SITE[0], 425270 - SITE[1])
        last_pi = (104960 - SITE[0], 425360 - SITE[1])
        geo_ok = isinstance(fp, dict) and math.dist(fp.get("start", [9e9, 9e9])[:2], first_pi) < 1e-3 and math.dist(fp.get("end", [9e9, 9e9])[:2], last_pi) < 1e-3
        ok = (
            rep["error_count"] == 0
            and rep["bodies_failed"] == 0
            and abs(mc.get("eastings", 0) - SITE[0]) < 1e-6
            and abs(mc.get("northings", 0) - SITE[1]) < 1e-6
            and mc.get("crs") == "EPSG:28992"
            # The design has no declaration. AHN's NAP cannot label it.
            and mc.get("vertical") is None
            and r["data"].get("waarschuwing")
            and abs(al.get("horizontal_length", 0) - state["axis_len"]) < 1e-3
            and abs(al.get("vertical_length", 0) - state["axis_len"]) < 1e-3
            and al.get("start_station") == 0.0
            and al.get("horizontal_types", [])[:3] == ["LINE", "CIRCULARARC", "LINE"]
            and "PARABOLICARC" in al.get("vertical_types", [])
            and geo_ok
            and rep["roads"]
            and sorted(rep["road_parts"]) == ["CARRIAGEWAY", "ROADSIDE", "SOFTSHOULDER"]
            and len(rep["courses"]) == 3
            and len(rep["terrain"]) >= 1
        )
        return ok, (
            f"{rep['issue_count']} validation issues, {rep['bodies']} bodies ({rep['bodies_failed']} failed); map conversion {mc}; "
            f"alignment {al.get('horizontal_types')} {al.get('horizontal_length', 0):.3f} m, vertical {al.get('vertical_types')}, "
            f"start station {al.get('start_station')}, footprint {fp.get('start') if isinstance(fp, dict) else fp} → {fp.get('end') if isinstance(fp, dict) else ''}; "
            f"roads {rep['roads']}, parts {rep['road_parts']}, courses {rep['courses']}"
        )

    def earthworks():
        e = state["ifc"]["earthworks"]
        fill = next((v for k, v in e.items() if k.startswith("IfcEarthworksFill")), None)
        cut = next((v for k, v in e.items() if k.startswith("IfcEarthworksCut")), None)
        c = state["corridor"]
        def show(b):
            return "none" if b is None else f"{b['volume']:.1f} m³ (closed {b['closed']}, voids {b['voids']})"
        detail = f"IFC fill {show(fill)}, cut {show(cut)}; corridor sections: fill {c['ophogen_m3']:.1f}, cut {c['afgraven_m3']:.1f} m³"
        ok = True
        for body, ref in ((fill, c["ophogen_m3"]), (cut, c["afgraven_m3"])):
            if ref > 20:
                ok &= body is not None and body["closed"] and abs(body["volume"] - ref) <= 0.15 * ref
        return ok, detail

    def round_trip():
        ocs_e2e.nieuwe_tekening(ocs, "terug")
        ocs.run("GIS_SITE RD 104885 425320 200 150 Dordrecht")
        time.sleep(2)
        r = run_id(f"CIV_LANDXML {OUT / 'dordrecht.xml'}", "ux-rt", 600)
        d = r["data"]
        rep = state["landxml"]
        back = {s["naam"]: s["driehoeken"] for s in d["oppervlakken"]}
        sent = {s["name"]: s["faces"] for s in rep["surfaces"]}
        axes = d.get("assen", [])
        ok = d["punten"] == rep["cgpoints"] and back == sent and len(axes) == 1 and axes[0]["naam"] == state["axis_name"]
        info = run_id("CIV_INFO", "ux-info")["data"]
        lengths = [a["lengte_m"] for a in info.get("assen", [])]
        ok &= any(abs(l - state["axis_len"]) < 1e-3 for l in lengths)
        return ok, f"points {d['punten']}, surfaces {back} (sent {sent}), axes {[a['naam'] for a in axes]} with lengths {lengths}"

    def selection():
        ocs.open(OUT / "uitwisseling.dwg")
        time.sleep(3)
        r = ocs.call("/select", {"handles": [state["axis"]], "document_id": ocs.doc()})
        sel = ocs.call("/get_selection", {"document_id": ocs.doc()})
        path = OUT / "alleen-as.xml"
        run_id(f"CIV_LANDXML_EXPORT BESTAND={path}", "ux-sel")
        rep = check(landxml=path)["landxml"]
        ok = rep["valid"] and len(rep["alignments"]) == 1 and not rep["surfaces"] and rep["cgpoints"] == 0
        return ok, f"select → {str(r)[:80]}, selection {str(sel)[:120]}; exported {len(rep['alignments'])} alignment(s), {len(rep['surfaces'])} surfaces, {rep['cgpoints']} points"

    def millimetres():
        ocs_e2e.nieuwe_tekening(ocs, "mm", "leeg-mm.dwg")
        ocs.run("GIS_SITE RD 104885 425320 200 150 RELATIEF Dordrecht")
        time.sleep(2)
        r = run_id("CIV_ALIGNMENT PI=104800,425270;104880,425290;104960,425360 R=60", "ux-mm-as")
        length = r["data"]["lengte_m"]
        path = OUT / "mm.ifc"
        run_id(f"CIV_IFC BESTAND={path}", "ux-mm-ifc")
        rep = check(ifc=path)["ifc"]
        al = rep["alignments"][0]
        fp = al.get("Axis_Curve2D", {})
        ok = rep["error_count"] == 0 and abs(length - state["axis_len"]) < 1e-3 and abs(al["horizontal_length"] - state["axis_len"]) < 1e-3
        ok &= isinstance(fp, dict) and math.dist(fp["start"][:2], (104800 - SITE[0], 425270 - SITE[1])) < 1e-3
        return ok, f"mm drawing: {length:.3f} m in the drawing, {al['horizontal_length']:.3f} m in IFC, start {fp.get('start') if isinstance(fp, dict) else fp}"

    try:
        step("site", site)
        if step("tin", tin):
            step("AHN height reference", ahn_datum)
            step("points", points)
        if step("axis", axis) and step("profiles", profiles) and step("corridor", corridor):
            ocs.call("/run", {"cmd": "ZOOM EXTENTS", "document_id": ocs.doc()})
            time.sleep(1)
            capture("plan", [104780, 425240, 104990, 425400])
            if step("landxml export", landxml):
                pass
            if step("ifc export", ifc):
                step("earthworks", earthworks)
            save(OUT / "uitwisseling.dwg")
            if "landxml" in state:
                step("round trip", round_trip)
            if (OUT / "uitwisseling.dwg").exists():
                step("selection", selection)
        step("millimetres", millimetres)
    finally:
        ocs.stop()
    lines = ["# LandXML and IFC export e2e", "", "| Step | Result | Detail | s |", "|---|---|---|---|"]
    lines += [f"| {n} | {'✔' if ok else '✘'} | {str(d).replace('|', '/')} | {t:.1f} |" for n, ok, d, t in results]
    (OUT / "rapport.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))
    sys.exit(0 if all(ok for _, ok, _, _ in results) else 1)


if __name__ == "__main__":
    main()
