"""Exercise the library editor in a real host, offline, using its stdin protocol.

Set OCS_BIN to the Open CAD Studio executable and OCS_BUNDLED_PLUGINS_DIR
to the directory containing the unpacked GIS plugin folder. No user
configuration, installed plugins, network service or existing drawing is used.
"""
import csv
import json
import math
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path


@contextmanager
def drawing(root, path=None, offline=False, disk=None):
    """Open CAD Studio on `path` (or a new drawing). `disk`: a folder and a
    size in KiB; Open CAD Studio sees a disk of that size there (a tmpfs in
    its own mount namespace), which `command.inside(path)` reaches."""
    scratch = root / "temp"
    scratch.mkdir(exist_ok=True)
    env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root), APPDATA=str(root),
               TMPDIR=str(scratch), TEMP=str(scratch), TMP=str(scratch),
               XDG_CACHE_HOME=str(root / "cache"), XDG_DATA_HOME=str(root / "data"),
               OCS_PLUGINS_DIR=str(root / "empty"),
               OCS_BUNDLED_PLUGINS_DIR=str(Path(os.environ["OCS_BUNDLED_PLUGINS_DIR"]).resolve()))
    if offline:
        # Every download fails at once, as on a machine without internet.
        env.update({k: "http://127.0.0.1:9" for k in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy")})
        env.pop("NO_PROXY", None)
        env.pop("no_proxy", None)
    program = [os.environ["OCS_BIN"], "--serve"]
    if disk:
        program = ["unshare", "--user", "--map-root-user", "--mount", "sh", "-c",
                   'mount -t tmpfs -o size="$1"k tmpfs "$0" && shift && exec "$@"', str(disk[0]), str(disk[1])] + program
    with subprocess.Popen(program, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, encoding="utf-8", env=env) as process:
        def send(op, allow_error=False, **args):
            print(json.dumps({"op": op, **args}), file=process.stdin, flush=True)
            reply = json.loads(process.stdout.readline())
            assert allow_error or reply.get("ok"), reply
            return reply

        def command(line, name, success=True, part="infra", warned=False):
            # `warned`: the command succeeds and also pushes an error.
            result = root / "OpenCADStudio" / "open-infra" / "api" / (name + ".json")
            result.unlink(missing_ok=True)
            # In --serve the host handles plugin worker requests during
            # plugin commands. A read-only catalogue query gives it a turn.
            stop = time.monotonic() + 30
            current = line + " ID=" + name
            while not result.exists():
                if time.monotonic() > stop:
                    raise TimeoutError(line)
                # The worker may push an expected error just before it
                # writes its own reply. That reply determines success.
                send("run", cmd=current, allow_error=warned or not success)
                current = "GIS_INFRA_CATALOG QUERY=persleiding"
            reply = json.loads(result.read_text(encoding="utf-8"))
            assert reply["ok"] == success, reply
            data = reply.get("data") or {}
            return data.get(part) if part else data

        command.inside = lambda p: Path(f"/proc/{process.pid}/root") / Path(p).resolve().relative_to("/")
        try:
            banner = json.loads(process.stdout.readline())
            assert banner["ready"], banner
            if path:
                send("open", path=str(path))
            else:
                send("new")
            yield send, command
        finally:
            process.stdin.close()
            process.wait(timeout=10)


FIXTURES = Path(__file__).resolve().parent.parent / "fixtures" / "dwg"


def fields(send, handle, app):
    record = send("xdata_get", protocol=1, handles=[handle], app=app)["items"][0]
    return record["xdata"].get(app, [])


def check(root, layer, status):
    original, revision = root / "original.dwg", root / "revision.dwg"
    with drawing(root) as (send, command):
        placed = command("GIS_INFRA_PLACE ITEM=persleiding-pe75 INSTANCE=main AT=0,0,9 "
                         "LENGTH=10 SLOPE=0.003 CONFIRM=true", "place")
        handles = placed["handles"]
        doc = send("query")["document_id"]
        send("run", cmd="-LAYER M " + layer + " ")
        send("entities_set", protocol=1, document_id=doc, request_id="move-layer",
             handles=handles, layer=layer)
        for handle, app, extra in [(handles[0], "OPENINFRA", "owner=City"), (handles[1], "SURVEY", "revision=1973")]:
            data = fields(send, handle, app) + [extra]
            send("xdata_set", protocol=1, document_id=doc, request_id=app, handles=[handle],
                 app=app, data=[{"code": 1000, "value": v} for v in data])
        send("save", path=str(original))

    def verify(send, length):
        entities = send("query")["entities"]
        assert {e["handle"]: e["layer"] for e in entities} == dict.fromkeys(handles, layer), entities
        values = fields(send, handles[0], "OPENINFRA")
        assert "owner=City" in values and f"infra_quantity={length}" in values, values
        assert fields(send, handles[1], "SURVEY") == ["revision=1973"]

    with drawing(root, original) as (send, command):
        verify(send, 10)
        command("GIS_INFRA_UPDATE INSTANCE=main LENGTH=12", "edit")
        verify(send, 12)
        send("run", cmd="U")
        verify(send, 10)
        send("run", cmd="REDO")
        verify(send, 12)
        send("save", path=str(revision))

    def inspect(command, label, expected):
        obj, = command("GIS_INFRA_INSPECT INSTANCE=main", label)["objects"]
        report = root / "revision_hoeveelheden.csv"
        report.unlink(missing_ok=True)
        command("GIS_QUANTITIES_CSV", "report_" + label)
        with report.open(encoding="utf-8-sig", newline="") as stream:
            row, = csv.DictReader(stream, delimiter=";")
        assert row["Laag"] == layer and row["Status"] == status and row["Aantal"] == "1", row
        assert float(row["Lengte (m)"].replace(",", ".")) == obj["quantity"] == expected, obj
        assert obj["placement"]["status"] == status, obj
        return obj

    with drawing(root, revision) as (send, command):
        verify(send, 12)
        inspect(command, "inspect", 12)
        send("select", handles=handles)
        send("run", cmd="SCALE 0,0 1.5")
        # A native CAD edit changes the drawing but leaves its parameters.
        # Never offer the former end of a 12 m pipe as a current connection.
        obj = inspect(command, "scaled", 18)
        assert not obj["ports"] and obj["warnings"], obj
        command("GIS_INFRA_UPDATE INSTANCE=main LENGTH=15", "protect", success=False)
        connect = (f"GIS_INFRA_PLACE ITEM=afsluiter-pe75 INSTANCE=valve STATUS={status} "
                   "CONNECT=main PORT=out OWN=in CONFIRM=true")
        command(connect, "connect", success=False)
        # Refused writes must leave the saved parameters intact.
        verify(send, 12)
        send("run", cmd="U")
        obj = inspect(command, "restored", 12)
        assert len(obj["ports"]) == 2, obj
        # A refusal due to an invalid test command would otherwise pass too.
        valve = command(connect, "connect_after_undo")
        end = next(port for port in obj["ports"] if port["id"] == "out")
        inlet = next(port for port in valve["ports"] if port["id"] == "in")
        assert all(abs(a - b) < 1e-8 for a, b in zip(end["at"], inlet["at"]))
    print(layer, "passed")


def quantities(command, path, name):
    report = path.with_name(path.stem + "_hoeveelheden.csv")
    report.unlink(missing_ok=True)
    command("GIS_QUANTITIES_CSV", name + "_quantities")
    with report.open(encoding="utf-8-sig", newline="") as stream:
        return list(csv.DictReader(stream, delimiter=";"))


def check_pipes(command, path, name, count, length):
    rows = quantities(command, path, name)
    assert sum(int(row["Aantal"]) for row in rows) == count, rows
    assert sum(float(row["Lengte (m)"].replace(",", ".")) for row in rows) == length, rows
    out = path.with_name(name + ".ifc")
    command(f"GIS_IFC BESTAND={out}", name + "_export")
    assert out.read_text(encoding="utf-8").count("=IFCPIPESEGMENT(") == count


def exploded_edges(root):
    path = root / "pipe.dwg"
    with drawing(root) as (send, command):
        pipe = command("GIS_INFRA_PLACE ITEM=persleiding-pe75 INSTANCE=main AT=0,0,9 "
                       "LENGTH=10 SLOPE=0 CONFIRM=true", "place")
        send("save", path=str(path))
        send("select", handles=pipe["handles"][1:])
        send("run", cmd="EXPLODE")
        assert sorted(e["type"] for e in send("query")["entities"]) == ["Line", "Line", "Polyline"]
        check_pipes(command, path, "before", 1, 10)
        # A fragment can identify a drawing aid without being replaceable.
        command("GIS_INFRA_UPDATE INSTANCE=main LENGTH=12", "protect", success=False)
        # A half turn exchanges the side lines while the axis remains
        # on exactly the same two coordinates.
        send("select", handles=[e["handle"] for e in send("query")["entities"]])
        send("run", cmd="ROTATE 5,0 180 ")
        check_pipes(command, path, "reversed", 1, 10)
        send("run", cmd="U")
        # The edges follow the drawn route even when its parameters no
        # longer describe the position, direction or length of the pipe.
        for operation in ["MOVE 0,0 30,30 ", "ROTATE 30,30 60 ", "SCALE 30,30 2"]:
            send("select", handles=[e["handle"] for e in send("query")["entities"]])
            send("run", cmd=operation)
        send("save", path=str(path))
    with drawing(root, path) as (send, command):
        check_pipes(command, path, "after", 1, 20)


def edited_routes(root):
    # One IFC product per intact axis or exploded axis segment. The two
    # sides of a pipe are never additional metres of pipe.
    bend = "0,0;4,0;4,6"
    for name, route, split_axis, operations, vertex, count, length in [
        ("copy", bend, True, ["COPY 0,0 30,30 "], [34, 36], 4, 20),
        ("loop", "0,0;4,0;4,3;0,0", False, ["MOVE 0,0 30,30 "], [34, 33], 1, 12),
        ("mirror", bend, False, ["MIRROR 0,0 1,0 Y "], [4, -6], 1, 10),
        ("short_start", "0,0;0.05,0;0.05,200;50,200", True,
         ["MOVE 0,0 107462,428991 ", "ROTATE 107462,428991 90 "], [107262, 429041], 3, 250),
    ]:
        path = root / (name + ".dwg")
        with drawing(root) as (send, command):
            pipe = command("GIS_INFRA_PLACE ITEM=persleiding-pe75 INSTANCE=main AT=0,0,9 "
                           f"PATH={route} SLOPE=0 CONFIRM=true", "place")
            handles = pipe["handles"]
            send("select", handles=handles if split_axis else handles[1:])
            send("run", cmd="EXPLODE")
            for operation in operations:
                send("select", handles=[e["handle"] for e in send("query")["entities"]])
                assert send("run", cmd=operation)["status"] == "completed"
            send("save", path=str(path))
        with drawing(root, path) as (send, command):
            entities = send("query")["entities"]
            lines = [e for e in entities if e["type"] == "Line"]
            assert len(lines) == (3 * count if split_axis else 2 * route.count(";")), entities
            assert any(vertex in e.get("vertices", []) or e.get("end", [])[:2] == vertex for e in entities), entities
            check_pipes(command, path, name, count, length)


def reused_instance(root):
    path = root / "trunk.dwg"

    place = "GIS_INFRA_PLACE ITEM=persleiding-pe75 INSTANCE=main LENGTH=10 SLOPE=0 CONFIRM=true"
    with drawing(root) as (send, command):
        main, edge, other = command(place + " AT=0,0,9", "place")["handles"]
        send("select", handles=[edge])
        send("run", cmd="EXPLODE")
        send("select", handles=[main, other])
        send("run", cmd="ERASE")
        line, = send("query")["entities"]
        send("select", handles=[line["handle"]])
        send("run", cmd="MOVE 0,0 30,30 ")
        send("save", path=str(path))
        check_pipes(command, path, "before", 1, 10)
        command(place + " AT=20,5,9", "replacement")
        send("save", path=str(path))
    with drawing(root, path) as (send, command):
        check_pipes(command, path, "after", 2, 20)


def different_item_same_id(root):
    # Transfer just one edge, including its record, into a copy of the
    # catalogue. There the same instance and part number identify a tee.
    path = root / "catalogue.dwg"
    shutil.copyfile(Path(__file__).resolve().parents[2] / "examples/infra-bibliotheek/catalogus.dwg", path)
    with drawing(root) as (send, command):
        pipe = command("GIS_INFRA_PLACE ITEM=persleiding-pe75 INSTANCE=catalogue-31 "
                       "AT=40,40,0 LENGTH=10 SLOPE=0 CONFIRM=true", "place")
        handle = pipe["handles"][1]
        data = fields(send, handle, "OPENINFRA")
        edge = next(e for e in send("query")["entities"] if e["handle"] == handle)
    with drawing(root, path) as (send, command):
        doc = send("query")
        old = {e["handle"] for e in doc["entities"]}
        send("run", cmd="-LAYER M " + edge["layer"] + " ")
        send("run", cmd="PLINE " + " ".join(f"{x},{y}" for x, y in edge["vertices"]) + " ")
        copied, = [e for e in send("query")["entities"] if e["handle"] not in old]
        send("xdata_set", protocol=1, document_id=doc["document_id"], request_id="transfer",
             handles=[copied["handle"]], app="OPENINFRA", data=[{"code": 1000, "value": v} for v in data])
        send("save", path=str(path))
    with drawing(root, path) as (send, command):
        tee, = command("GIS_INFRA_INSPECT INSTANCE=catalogue-31", "inspect")["objects"]
        assert tee["item"] == "t-stuk-pe75" and {p["id"] for p in tee["ports"]} == {"in", "out", "branch"}, tee
        command("GIS_INFRA_UPDATE INSTANCE=catalogue-31 LENGTH=0.6", "edit")
        command("GIS_INFRA_PLACE ITEM=afsluiter-pe75 INSTANCE=joined CONNECT=catalogue-31 PORT=branch OWN=in CONFIRM=true", "join")
        assert fields(send, copied["handle"], "OPENINFRA") == data
        actual = next(e for e in send("query")["entities"] if e["handle"] == copied["handle"])
        assert actual["vertices"] == edge["vertices"] and actual["layer"] == edge["layer"]


def moved_branch(root):
    with drawing(root) as (send, command):
        tee = command("GIS_INFRA_PLACE ITEM=t-stuk-pe75 INSTANCE=tee AT=0,0,9", "place")
        send("select", handles=[tee["handles"][1]])
        send("run", cmd="MOVE 0,0 0,1 ")
        obj, = command("GIS_INFRA_INSPECT INSTANCE=tee", "inspect")["objects"]
        assert {p["id"] for p in obj["ports"]} == {"in", "out"} and obj["warnings"], obj
        attach = "GIS_INFRA_PLACE ITEM=afsluiter-pe75 INSTANCE=valve CONNECT=tee PORT=branch OWN=in"
        command(attach, "protect", success=False)
        send("run", cmd="U")
        valve = command(attach, "restored")
        end = next(port for port in tee["ports"] if port["id"] == "branch")
        inlet = next(port for port in valve["ports"] if port["id"] == "in")
        assert all(abs(a - b) < 1e-8 for a, b in zip(end["at"], inlet["at"]))
        # A stale branch must not disable the intact through run.
        send("select", handles=[tee["handles"][1]])
        send("run", cmd="MOVE 0,0 0,1 ")
        through = command("GIS_INFRA_PLACE ITEM=afsluiter-pe75 INSTANCE=inline CONNECT=tee PORT=out OWN=in", "through")
        end = next(port for port in tee["ports"] if port["id"] == "out")
        inlet = next(port for port in through["ports"] if port["id"] == "in")
        assert all(abs(a - b) < 1e-8 for a, b in zip(end["at"], inlet["at"]))


def moved_hatch(root):
    with drawing(root) as (send, command):
        paving = command("GIS_INFRA_PLACE ITEM=straatbaksteen-kf INSTANCE=paving AT=0,0,9", "place")
        send("select", handles=[paving["handles"][1]])
        send("run", cmd="MOVE 0,0,0 0,0,1 ")
        edit = "GIS_INFRA_UPDATE INSTANCE=paving LENGTH=6"
        command(edit, "protect", success=False)
        # Check the hatch plane in the saved file. The host's query only
        # reports its two-dimensional boundary.
        path = root / "moved.dxf"
        send("save", path=str(path))
        lines = path.read_text(encoding="latin-1").splitlines()
        pairs = iter(zip(lines[::2], lines[1::2]))
        next(value for code, value in pairs if code.strip() == "0" and value == "HATCH")
        assert float(next(value for code, value in pairs if code.strip() == "30")) == 10
        send("run", cmd="U")
        command(edit, "restored")


def separate_networks(root):
    original = root / "example.dwg"
    edited = root / "edited.dwg"
    source = Path(__file__).resolve().parents[2] / "examples/infra-bibliotheek/aansluitvoorbeeld.dwg"
    shutil.copyfile(source, original)
    with drawing(root, original) as (send, command):
        # The first GIS command reads the drawing alongside GEODATA discovery.
        rows = quantities(command, original, "first")
        placements = json.loads(source.with_suffix(".json").read_text(encoding="utf-8"))
        assert sum(int(row["Aantal"]) for row in rows) == len(placements), rows
        # If OCS cannot create the temporary view, a drafter who reduces
        # the drawing and retries should immediately get a fresh report.
        original_handles = {e["handle"] for e in send("query")["entities"]}
        send("run", cmd="LINE 20,20 21,22 ")
        extra, = {e["handle"] for e in send("query")["entities"]} - original_handles
        scratch = root / "temp"
        held = scratch.rename(root / "held")
        try:
            command("GIS_QUANTITIES_CSV", "unavailable", success=False)
        finally:
            held.rename(scratch)
        send("select", handles=[extra])
        send("run", cmd="ERASE")
        assert {e["handle"] for e in send("query")["entities"]} == original_handles
        assert quantities(command, original, "retry") == rows
        send("open", path=str(original))
        assert quantities(command, original, "reopened") == rows
        doc = send("query")
        main, = [e["handle"] for e in doc["entities"]
                 if {"infra_instance=hoofd", "infra_primary=1"}.issubset(fields(send, e["handle"], "OPENINFRA"))]
        layer = "V-OI-RI-PERSLEIDING-G"
        send("run", cmd="-LAYER M " + layer + " ")
        send("entities_set", protocol=1, document_id=doc["document_id"], request_id="move-layer",
             handles=[main], layer=layer)
        send("save", path=str(edited))
    with drawing(root, edited) as (send, command):
        # The pipe and valve now have conflicting statuses. The independent
        # paving and its linked curb must still be editable together.
        command("GIS_INFRA_UPDATE INSTANCE=hoofd LENGTH=13", "conflict", success=False)
        command("GIS_INFRA_PLACE ITEM=straatbaksteen-kf INSTANCE=hoofd AT=40,40", "duplicate", success=False)
        command("GIS_INFRA_PLACE ITEM=straatbaksteen-kf INSTANCE=extra AT=40,40", "place")
        result = command("GIS_INFRA_UPDATE INSTANCE=vak LENGTH=9", "update")
        assert {p["instance"] for p in result["objects"]} == {"vak", "band"}, result
        assert next(e["layer"] for e in send("query")["entities"] if e["handle"] == main) == layer
        assert "infra_instance=hoofd" in fields(send, main, "OPENINFRA")


PIPE = "GIS_INFRA_PLACE ITEM=persleiding-pe75 LENGTH=10 SLOPE=0 CONFIRM=true"


def export_ifc(command, path, name):
    """Export the drawing as IFC: the file's text and the command's result."""
    data = command(f"GIS_IFC BESTAND={path}", name, part=None)
    return path.read_text(encoding="utf-8"), data


def globalids(ifc):
    """The GlobalId of every rooted instance, by class, in file order."""
    ids = {}
    for line in ifc.splitlines():
        match = re.match(r"#\d+=(IFC\w+)\('([0-9A-Za-z_$]{22})'", line)
        if match:
            ids.setdefault(match[1], []).append(match[2])
    return ids


def element_ids(ifc):
    """The GlobalId of each exported product by its first DWG handle."""
    out = {}
    for line in ifc.splitlines():
        match = re.match(r"#\d+=IFC\w+\('([0-9A-Za-z_$]{22})'.*?'DWG ([0-9A-F]+)", line)
        if match:
            out[match[2]] = match[1]
    return out


def new_handles(send, before):
    return [e["handle"] for e in send("query")["entities"] if e["handle"] not in before]


def renamed_drawing_keeps_its_ids(root):
    # Save under another name, reopen: every GlobalId stays, the project
    # and the site included.
    original, revision = root / "original.dwg", root / "revisie.dwg"
    with drawing(root) as (send, command):
        command(PIPE + " INSTANCE=main AT=0,0,9", "place")
        send("save", path=str(original))
        # A destination that cannot be written fails before the drawing
        # gets its identity: undo takes back the pipe, not an export step.
        command(f"GIS_IFC BESTAND={original / 'out.ifc'}", "nowhere", success=False, part=None)
        assert send("run", cmd="U")["status"] == "completed"
        assert not send("query")["entities"], "the failed export changed the drawing"
        assert send("run", cmd="REDO")["status"] == "completed"
        before, _ = export_ifc(command, root / "before.ifc", "before")
        send("save", path=str(revision))
    with drawing(root, revision) as (send, command):
        after, _ = export_ifc(command, root / "after.ifc", "after")
    assert globalids(before) == globalids(after), (globalids(before), globalids(after))
    assert {"IFCPROJECT", "IFCSITE", "IFCPIPESEGMENT"} <= set(globalids(after))


def placed_object_keeps_its_id(root):
    # A command stores the object's identity on each of its entities; a
    # fresh host reads it back from the saved file.
    path = root / "pipe.dwg"
    with drawing(root) as (send, command):
        handles = command(PIPE + " INSTANCE=main AT=0,0,9", "place")["handles"]
        send("save", path=str(path))
    with drawing(root, path) as (send, command):
        records = [fields(send, h, "OPENINFRA_ID") for h in handles]
    ids = {v for r in records for v in r if v.startswith("oi.id=")}
    assert len(ids) == 1 and all(any(v.startswith("oi.id=") for v in r) for r in records), records
    parts = sorted(next((int(v[8:]) for v in r if v.startswith("oi.part=")), 0) for r in records)
    assert parts == list(range(len(handles))), records


def same_name_other_drawing(root):
    # Two drawings with the same file name and the same handles hold
    # different pipes: they share no GlobalId.
    exports = []
    for folder in ("a", "b"):
        (root / folder).mkdir()
        path = root / folder / "leiding.dwg"
        with drawing(root) as (send, command):
            handles = command(PIPE + " INSTANCE=main AT=0,0,9", "place")["handles"]
            send("save", path=str(path))
            exports.append((handles, export_ifc(command, root / folder / "leiding.ifc", "export_" + folder)[0]))
    (first, a), (second, b) = exports
    assert first == second, exports
    shared = {g for ids in globalids(a).values() for g in ids} & {g for ids in globalids(b).values() for g in ids}
    assert not shared, shared


def copied_pipe(root):
    # The original keeps its GlobalId, the copy gets its own; both stay
    # the same over a second export and after saving and reopening.
    path = root / "kopie.dwg"
    with drawing(root) as (send, command):
        handles = command(PIPE + " INSTANCE=main AT=0,0,9", "place")["handles"]
        main = handles[0]
        first = element_ids(export_ifc(command, root / "first.ifc", "first")[0])
        send("select", handles=handles)
        assert send("run", cmd="COPY 0,0 30,30 ")["status"] == "completed"
        copy = next(h for h in new_handles(send, handles) if "infra_primary=1" in fields(send, h, "OPENINFRA"))
        second = element_ids(export_ifc(command, root / "second.ifc", "second")[0])
        third = element_ids(export_ifc(command, root / "third.ifc", "third")[0])
        send("save", path=str(path))
    with drawing(root, path) as (send, command):
        fourth = element_ids(export_ifc(command, root / "fourth.ifc", "fourth")[0])
    assert second[main] == first[main] and second[copy] != first[main], (first, second)
    assert second == third == fourth, (second, third, fourth)


def drawing_from_before_ids(root):
    # A drawing saved before objects had an identity. The first export
    # issues them; from then on a second export, a rename or erasing the
    # original of a copy changes no GlobalId. A plain CAD line is left as
    # the drafter drew it.
    old, renamed = root / "oud.dwg", root / "hernoemd.dwg"
    shutil.copyfile(Path(__file__).resolve().parents[2] / "examples/infra-bibliotheek/aansluitvoorbeeld.dwg", old)
    with drawing(root, old) as (send, command):
        entities = send("query")["entities"]
        assert not any(fields(send, e["handle"], "OPENINFRA_ID") for e in entities)
        main = [e["handle"] for e in entities if "infra_instance=hoofd" in fields(send, e["handle"], "OPENINFRA")]
        primary = next(h for h in main if "infra_primary=1" in fields(send, h, "OPENINFRA"))
        before = [e["handle"] for e in entities]
        send("run", cmd="LINE 200,200 210,220 ")
        line, = new_handles(send, before)
        before.append(line)
        send("select", handles=main)
        assert send("run", cmd="COPY 0,0 0,40 ")["status"] == "completed"
        copies = new_handles(send, before)
        copy = next(h for h in copies if "infra_primary=1" in fields(send, h, "OPENINFRA"))
        send("save", path=str(old))
        first, issued = export_ifc(command, root / "first.ifc", "first")
        second, again = export_ifc(command, root / "second.ifc", "second")
        line_record = fields(send, line, "OPENINFRA_ID")
        stamped = [h for h in main + copies if fields(send, h, "OPENINFRA_ID")]
        send("save", path=str(old))
    # Byte for byte the same file, apart from the time it was written.
    assert re.sub(r"FILE_NAME\(.*", "", first) == re.sub(r"FILE_NAME\(.*", "", second)
    shutil.move(old, renamed)
    with drawing(root, renamed) as (send, command):
        third = export_ifc(command, root / "third.ifc", "third")[0]
        send("select", handles=main)
        send("run", cmd="ERASE")
        fourth = element_ids(export_ifc(command, root / "fourth.ifc", "fourth")[0])
    assert globalids(first) == globalids(third)
    assert fourth[copy] == element_ids(first)[copy] != element_ids(first)[primary], (fourth, element_ids(first))
    assert issued.get("identiteiten", 0) > 0 and again.get("identiteiten") == 0, (issued, again)
    assert sorted(stamped) == sorted(main + copies), stamped
    assert line_record == [], line_record


def saved_drawing_id(send, path):
    """Whether the drawing, saved as DXF at `path`, holds its UUID
    (`OPENINFRA/DRAWING`)."""
    send("save", path=str(path))
    lines = path.read_text(encoding="latin-1").splitlines()
    return any(code.strip() == "3" and value == "DRAWING" for code, value in zip(lines[::2], lines[1::2]))


def failed_export_changes_nothing(root):
    # A drawing saved before it had an identity. An export that fails after
    # it opened its file (a full disk) leaves the drawing as it was, keeps
    # an IFC already at the destination, and leaves nothing beside it. So
    # does an export over an IFC the designer made read-only; once it may
    # be written, the export replaces it.
    old = root / "oud.dwg"
    shutil.copyfile(Path(__file__).resolve().parents[2] / "examples/infra-bibliotheek/aansluitvoorbeeld.dwg", old)
    with drawing(root, old) as (send, command):
        whole, _ = export_ifc(command, root / "whole.ifc", "whole")
        send("select", handles=[send("query")["entities"][0]["handle"]])
        command(f"GIS_IFC BESTAND={root / 'part.ifc'} SELECTIE", "part", part=None)
    existing = (root / "part.ifc").read_text(encoding="utf-8")
    # A disk that holds the earlier export, not the new one.
    size = (len(existing.encode()) + len(whole.encode())) // 2 // 1024
    assert len(existing.encode()) < size * 1024 - 4096 and len(whole.encode()) > size * 1024, (len(existing), len(whole), size)
    out = root / "uit" / "model.ifc"
    out.parent.mkdir()
    protected = root / "vast" / "model.ifc"
    protected.parent.mkdir()
    protected.write_text(existing, encoding="utf-8")
    protected.chmod(0o444)
    cases = [("unwritable", "/dev/full", None), ("full_disk", out, (out.parent, size)), ("read_only", protected, None)]
    for name, target, disk in cases:
        with drawing(root, old, disk=disk) as (send, command):
            if disk:
                command.inside(out).write_text(existing, encoding="utf-8")
            before = sorted(e["handle"] for e in send("query")["entities"])
            send("run", cmd="LINE 200,200 210,220 ")
            line, = new_handles(send, before)
            command(f"GIS_IFC BESTAND={target}", name, success=False, part=None)
            message = json.loads((root / "OpenCADStudio" / "open-infra" / "api" / (name + ".json")).read_text(encoding="utf-8"))["message"]
            stamped = [h for h in before if fields(send, h, "OPENINFRA_ID")]
            if disk:
                kept = command.inside(out).read_text(encoding="utf-8") == existing
                beside = sorted(p.name for p in command.inside(out.parent).iterdir())
            if target == protected:
                untouched = (protected.read_text(encoding="utf-8") == existing, oct(protected.stat().st_mode & 0o777))
                left = sorted(p.name for p in protected.parent.iterdir())
            # Undo takes back the line, not a step of the export.
            assert send("run", cmd="U")["status"] == "completed"
            after = sorted(e["handle"] for e in send("query")["entities"])
            if target == protected:
                unkept = saved_drawing_id(send, root / "na_fout.dxf")
                protected.chmod(0o644)
                replaced, issued = export_ifc(command, protected, "writable")
                restamped = [h for h in before if fields(send, h, "OPENINFRA_ID")]
                now_kept = saved_drawing_id(send, root / "na_export.dxf")
        assert not stamped, (name, stamped)
        assert after == before, (name, line, after)
    assert kept, "the IFC at the destination changed"
    assert beside == ["model.ifc"], beside
    assert str(protected) in message, message
    assert untouched == (True, "0o444"), untouched
    assert left == ["model.ifc"], left
    assert not unkept, "the failed export kept the drawing's UUID"
    assert replaced != existing and issued.get("identiteiten", 0) > 0 and restamped and now_kept, (issued, restamped, now_kept)


def locked_drawing_from_before_ids(root):
    # A sewer saved before objects had an identity, on locked layers. The
    # first export stores every identity it issues, in one undo step, with
    # the layers locked again; a recalculation after reopening keeps it.
    path = root / "oud.dwg"
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        command(SEWER, "sewer", part=None)
        doc = send("query")
        for e in doc["entities"]:
            send("xdata_set", protocol=1, document_id=doc["document_id"], request_id="strip-" + e["handle"],
                 handles=[e["handle"]], app="OPENINFRA_ID", data=[])
        layers = sorted({e["layer"] for e in doc["entities"] if e["layer"].startswith("N-XX-RI-")})
        for layer in layers:
            send("run", cmd=f"-LAYER LO {layer} ")
        send("save", path=str(path))
    with drawing(root, path) as (send, command):
        assert not any(oid for oid, _ in sewer_objects(send).values())
        first, issued_report = export_ifc(command, root / "first.ifc", "first")
        stamped = {n: oid for n, (oid, _) in sewer_objects(send).items()}
        locked = {l["name"] for l in send("layers")["layers"] if l["locked"]}
        assert send("run", cmd="U")["status"] == "completed"
        undone = {n: oid for n, (oid, _) in sewer_objects(send).items()}
        assert send("run", cmd="REDO")["status"] == "completed"
        redone = {n: oid for n, (oid, _) in sewer_objects(send).items()}
        send("save", path=str(path))
    with drawing(root, path) as (send, command):
        command("CIV_SEWER_UPDATE RIOOL=net LEIDING=P101-P102 DIAMETER=400", "enlarged", part=None)
        after = sewer_ids(export_ifc(command, root / "second.ifc", "second")[0])
    issued = sewer_ids(first)
    assert set(stamped) == NETWORK and all(stamped.values()), (issued_report, stamped)
    assert issued == {n: ifc_guid(oid) for n, oid in stamped.items()}, (issued, stamped)
    assert set(layers) <= locked, (layers, locked)
    assert not any(undone.values()) and redone == stamped, (undone, redone)
    assert after == issued, (issued, after)


def road_ids(ifc):
    """The GlobalId of each road, by its name."""
    return dict((m[2], m[1]) for m in re.finditer(r"IFCROAD\('([0-9A-Za-z_$]{22})',\$,'([^']*)'", ifc))


def generated_courses(ifc, road):
    """The GlobalIds of the courses Open Infra makes from a road's surfaces."""
    return sorted(re.findall(r"IFCCOURSE\('([0-9A-Za-z_$]{22})',\$,'[^']*','" + re.escape(road) + "'", ifc))


def selected_road_keeps_its_id(root):
    # A road spans the corridor's design surface, its subgrade and other
    # surfaces, its bodies and its 3D axis line. Exported whole or only in
    # part, it has one GlobalId, and each course made from a surface keeps
    # the GlobalId the whole drawing gives it.
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        axis = command("CIV_ALIGNMENT PI=5,15;55,15 NAAM=Weg", "axis", part=None)["as"]
        command(f"CIV_LONG_PROFILE AS={axis}", "length", part=None)
        command(f"CIV_DESIGN_PROFILE AS={axis} PVI=0:10.5;50:10.5", "design", part=None)
        command(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10", "corridor", part=None)
        whole_ifc = export_ifc(command, root / "whole.ifc", "whole")[0]
        whole, courses = road_ids(whole_ifc), generated_courses(whole_ifc, "Corridor Weg")
        parts, surfaces = {}, {}
        for e in send("query")["entities"]:
            data = fields(send, e["handle"], "OPENINFRA")
            if "corridor=Corridor Weg" in data:
                parts.setdefault(e["type"], []).append(e["handle"])
                if any(v.startswith(("sjabloon=", "oppervlak=")) for v in data):
                    surfaces.setdefault(e["layer"], e["handle"])

        def selection(handle):
            send("select", handles=[handle])
            path = root / f"{handle}.ifc"
            command(f"GIS_IFC BESTAND={path} SELECTIE", "selection_" + handle, part=None)
            return path.read_text(encoding="utf-8")

        selected = {f"{kind} {h}": road_ids(selection(h)) for kind, handles in sorted(parts.items()) for h in (handles[0], handles[-1])}
        alone = [g for h in surfaces.values() for g in generated_courses(selection(h), "Corridor Weg")]
    assert list(whole) == ["Corridor Weg"], whole
    assert all(ids == whole for ids in selected.values()), (whole, selected)
    assert len(surfaces) >= 2 and alone, surfaces
    assert len(set(alone)) == len(alone) and set(alone) <= set(courses), (courses, alone)


SEWER = "CIV_SEWER PUNTEN=5,5;20,5;35,5 DIAMETER=250 MATERIAAL=PVC VERHANG=4 STELSEL=DWA NAAM=net"
NETWORK = {"P101", "P102", "P103", "P101-P102", "P102-P103"}


def local_ground(root):
    """A flat terrain of 60 by 30 m at +10 m, in a local datum."""
    path = root / "ground.xml"
    points = "".join(f'<P id="{i}">{y} {x} 10</P>' for i, (x, y) in enumerate(((0, 0), (60, 0), (60, 30), (0, 30)), 1))
    path.write_text(f"""<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
      <Units><Metric linearUnit="meter"/></Units><CoordinateSystem verticalDatum="Pier"/>
      <Surfaces><Surface name="Ground" state="existing"><Definition surfType="TIN">
      <Pnts>{points}</Pnts><Faces><F>1 2 3</F><F>1 3 4</F></Faces></Definition></Surface></Surfaces></LandXML>""",
                    encoding="utf-8")
    return path


def flat_survey(root, name, x0, y0, x1, y1, z):
    """A flat survey `name` over the rectangle (x0, y0)-(x1, y1) at `z`, in the datum of `local_ground`."""
    path = root / f"{name}.xml"
    points = "".join(f'<P id="{i}">{y} {x} {z}</P>' for i, (x, y) in enumerate(((x0, y0), (x1, y0), (x1, y1), (x0, y1)), 1))
    path.write_text(f"""<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
      <Units><Metric linearUnit="meter"/></Units><CoordinateSystem verticalDatum="Pier"/>
      <Surfaces><Surface name="{name}" state="existing"><Definition surfType="TIN">
      <Pnts>{points}</Pnts><Faces><F>1 2 3</F><F>1 3 4</F></Faces></Definition></Surface></Surfaces></LandXML>""",
                    encoding="utf-8")
    return path


def on_local_ground(root, command):
    command("GIS_SITE RD 155000 463000 100 100 Pier", "site", part=None)
    command(f"CIV_LANDXML {local_ground(root)}", "ground", part=None)


def sewer_ids(ifc):
    """The GlobalId of each manhole and pipe, by its name."""
    out = {}
    for line in ifc.splitlines():
        match = re.match(r"#\d+=IFC(?:PIPESEGMENT|DISTRIBUTIONCHAMBERELEMENT)\('([0-9A-Za-z_$]{22})',[^,]*,'([^']*)'", line)
        if match:
            out[match[2]] = match[1]
    return out


def sewer_objects(send):
    """The identity (oi.id) and handle of each manhole and pipe, by its name."""
    out = {}
    for e in send("query")["entities"]:
        data = fields(send, e["handle"], "OPENINFRA")
        role = next((v[4:] for v in data if v.startswith("rol=")), None)
        name = next((v.split("=", 1)[1] for v in data if v.startswith(f"{role}=")), None) if role in ("put", "leiding") else None
        if name:
            oid = next((v[6:] for v in fields(send, e["handle"], "OPENINFRA_ID") if v.startswith("oi.id=")), None)
            out[name] = (oid, e["handle"])
    return out


def move_manhole(send, objects, name, dx, dy):
    send("select", handles=[objects[name][1]])
    assert send("run", cmd=f"MOVE 0,0 {dx},{dy} ")["status"] == "completed"


def manhole(data, name):
    return next(p for p in data["putten"] if p["naam"] == name)


def without_time(ifc):
    return re.sub(r"FILE_NAME\(.*", "", ifc)


def updated_sewer_keeps_its_ids(root):
    # Move a manhole and recompute; enlarge a pipe and recompute: every
    # manhole and pipe keeps the GlobalId it was issued with. Undo brings
    # back the old entities with that id, redo the new ones.
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        command(SEWER, "sewer", part=None)
        first = export_ifc(command, root / "first.ifc", "first")[0]
        issued = sewer_ids(first)
        assert set(issued) == NETWORK, issued
        before = sewer_objects(send)
        move_manhole(send, before, "P102", 0, 4)
        moved = command("CIV_SEWER_UPDATE RIOOL=net", "moved", part=None)
        assert math.isclose(manhole(moved, "P102")["y"], 9), moved
        second = export_ifc(command, root / "second.ifc", "second")[0]
        assert without_time(second) != without_time(first)
        assert sewer_ids(second) == issued, ("moved", issued, sewer_ids(second))
        after_move = sewer_objects(send)
        assert all(after_move[n][1] != before[n][1] for n in NETWORK), (before, after_move)
        enlarged = command("CIV_SEWER_UPDATE RIOOL=net LEIDING=P101-P102 DIAMETER=400", "enlarged", part=None)
        assert {l["naam"]: l["diameter"] for l in enlarged["leidingen"]} == {"P101-P102": 400, "P102-P103": 250}, enlarged
        third = export_ifc(command, root / "third.ifc", "third")[0]
        assert sewer_ids(third) == issued, ("enlarged", issued, sewer_ids(third))
        after_enlarge = sewer_objects(send)
        # The update is one undo step, its drawing index included.
        assert send("run", cmd="U")["status"] == "completed"
        undone = sewer_objects(send)
        assert undone == after_move, ("undo", after_move, undone)
        assert sewer_ids(export_ifc(command, root / "undone.ifc", "undone")[0]) == issued
        assert send("run", cmd="REDO")["status"] == "completed"
        redone = sewer_objects(send)
        assert redone == after_enlarge, ("redo", after_enlarge, redone)
        assert sewer_ids(export_ifc(command, root / "redone.ifc", "redone")[0]) == issued


def inserted_manhole(root):
    # A manhole inserted in a pipe is new, and so are both halves of the
    # pipe it splits: no pipe runs from P101 to P102 any more. Every other
    # manhole and pipe keeps its GlobalId.
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        command(SEWER, "sewer", part=None)
        issued = sewer_ids(export_ifc(command, root / "first.ifc", "first")[0])
        inserted = command("CIV_SEWER_UPDATE RIOOL=net INVOEGEN=12,5", "inserted", part=None)
        new, = {p["naam"] for p in inserted["putten"]} - {"P101", "P102", "P103"}
        after = sewer_ids(export_ifc(command, root / "second.ifc", "second")[0])
    kept = NETWORK - {"P101-P102"}
    added = {new, f"P101-{new}", f"{new}-P102"}
    assert set(after) == kept | added, after
    assert {n: after[n] for n in kept} == {n: issued[n] for n in kept}, (issued, after)
    assert not {after[n] for n in added} & set(issued.values()), (issued, after)


def saved_sewer_keeps_its_ids(root):
    # Exported, saved and opened again: an update keeps every GlobalId.
    path = root / "riool.dwg"
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        command(SEWER, "sewer", part=None)
        issued = sewer_ids(export_ifc(command, root / "first.ifc", "first")[0])
        send("save", path=str(path))
    with drawing(root, path) as (send, command):
        move_manhole(send, sewer_objects(send), "P103", 3, 0)
        command("CIV_SEWER_UPDATE RIOOL=net", "moved", part=None)
        after = sewer_ids(export_ifc(command, root / "second.ifc", "second")[0])
    assert after == issued, (issued, after)


def ifc_guid(uuid_text):
    b = bytes.fromhex(uuid_text.replace("-", ""))
    alphabet = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz_$"
    out = [alphabet[(b[0] >> 6) & 63], alphabet[b[0] & 63]]
    for i in range(1, 16, 3):
        v = (b[i] << 16) | (b[i + 1] << 8) | b[i + 2]
        out += [alphabet[(v >> (6 * k)) & 63] for k in (3, 2, 1, 0)]
    return "".join(out)


def unexported_sewer_keeps_its_ids(root):
    # Never exported, only stamped when drawn: after saving, opening and
    # an update every manhole and pipe has the identity it was drawn with,
    # and the first export issues exactly that.
    path = root / "riool.dwg"
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        command(SEWER, "sewer", part=None)
        drawn = {n: oid for n, (oid, _) in sewer_objects(send).items()}
        assert set(drawn) == NETWORK and all(drawn.values()), drawn
        send("save", path=str(path))
    with drawing(root, path) as (send, command):
        move_manhole(send, sewer_objects(send), "P101", 0, -2)
        command("CIV_SEWER_UPDATE RIOOL=net", "moved", part=None)
        after = {n: oid for n, (oid, _) in sewer_objects(send).items()}
        issued = sewer_ids(export_ifc(command, root / "first.ifc", "first")[0])
    assert after == drawn, (drawn, after)
    assert issued == {n: ifc_guid(oid) for n, oid in drawn.items()}, (drawn, issued)


def on_nap_ground(root, command):
    """A site in RD with a flat terrain at +1 m NAP east and north of its base point: GWSW expects NAP."""
    path = root / "nap.xml"
    points = "".join(f'<P id="{i}">{y} {x} 1</P>' for i, (x, y) in enumerate(((155000, 463000), (155060, 463000), (155060, 463030), (155000, 463030)), 1))
    path.write_text(f"""<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
      <Units><Metric linearUnit="meter"/></Units><CoordinateSystem verticalDatum="NAP"/>
      <Surfaces><Surface name="Ground" state="existing"><Definition surfType="TIN">
      <Pnts>{points}</Pnts><Faces><F>1 2 3</F><F>1 3 4</F></Faces></Definition></Surface></Surfaces></LandXML>""",
                    encoding="utf-8")
    command("GIS_SITE RD 155000 463000 100 100 Proef", "site", part=None)
    command(f"CIV_LANDXML {path}", "ground", part=None)


GWSW = "http://data.gwsw.nl/1.7/totaal/"
SEWER_RD = "CIV_SEWER PUNTEN=155005,463005;155020,463005;155035,463005 DIAMETER=250 MATERIAAL=PVC VERHANG=4 STELSEL=DWA NAAM=net"


def gwsw(path):
    """The triples of a GWSW-OroX file, read as RDF (rdflib)."""
    import rdflib
    return set(rdflib.Graph().parse(str(path), format="turtle"))


def gwsw_term(name):
    import rdflib
    return rdflib.URIRef(GWSW + name)


def gwsw_objects(triples):
    """The subjects of each manhole and pipe (what is part of a network), by name."""
    import rdflib
    out = {}
    for s in {s for s, p, _ in triples if p == gwsw_term("isPartOf")}:
        name = next(str(o) for t, p, o in triples if t == s and p == rdflib.RDFS.label)
        out.setdefault(name, set()).add(s)
    return out


def owned(triples, node):
    """`node` and what belongs to it: its aspects and parts, and theirs. A
    pipe end connects to its manhole, which is not the pipe's."""
    import rdflib
    ends = {s for s, p, o in triples if p == rdflib.RDF.type and o in (gwsw_term("BeginpuntLeiding"), gwsw_term("EindpuntLeiding"))}
    edges = {}
    for s, p, o in triples:
        if p in (gwsw_term("hasAspect"), gwsw_term("hasPart")) or (p == gwsw_term("hasConnection") and s not in ends):
            edges.setdefault(s, []).append(o)
    seen, todo = {node}, [node]
    while todo:
        for o in edges.get(todo.pop(), []):
            if o not in seen:
                seen.add(o)
                todo.append(o)
    return seen


def of_type(triples, *names):
    import rdflib
    return {s for s, p, o in triples if p == rdflib.RDF.type and o in {gwsw_term(n) for n in names}}


def status_of(triples, node):
    """The GWSW StatusFunctioneren of an object (InOntwerp, InGebruik …), or None."""
    for a in {o for s, p, o in triples if s == node and p == gwsw_term("hasAspect")} & of_type(triples, "StatusFunctioneren"):
        return next(str(o)[len(GWSW):] for s, p, o in triples if s == a and p == gwsw_term("hasReference"))
    return None


def sewer_export(command, path, name):
    command(f"CIV_SEWER_EXPORT FORMAAT=GWSW PAD={path}", name, part=None)
    return gwsw(path)


def gwsw_keeps_its_subjects(root):
    # F2. Exported twice under other names: the same triples. One pipe made
    # larger: every manhole, pipe and the network keep their subject; only
    # the triples of that pipe and the levels it moves differ. A pipe
    # copied in place is another object: it gets a subject of its own.
    with drawing(root) as (send, command):
        on_nap_ground(root, command)
        command(SEWER_RD, "sewer", part=None)
        first = sewer_export(command, root / "eerste.orox.ttl", "first")
        renamed = sewer_export(command, root / "anders.orox.ttl", "renamed")
        command("CIV_SEWER_UPDATE RIOOL=net LEIDING=P101-P102 DIAMETER=400", "enlarged", part=None)
        enlarged = sewer_export(command, root / "groter.orox.ttl", "enlarged_out")
        send("select", handles=[sewer_objects(send)["P102-P103"][1]])
        assert send("run", cmd="COPY 0,0 0,0 ")["status"] == "completed"
        copied = sewer_export(command, root / "kopie.orox.ttl", "copied")
    assert first == renamed, ("another file name changed", len(first ^ renamed), "of", len(first), "triples")
    before, after = gwsw_objects(first), gwsw_objects(enlarged)
    assert set(before) == NETWORK and all(len(s) == 1 for s in before.values()), before
    assert after == before, ("subjects changed", {n: (before[n], after.get(n)) for n in before if before[n] != after.get(n)})
    pipe, = before["P101-P102"]
    changed = first ^ enlarged
    allowed = owned(first, pipe) | owned(enlarged, pipe) | of_type(first | enlarged, "BobBeginpuntLeiding", "BobEindpuntLeiding", "HoogtePut")
    assert changed and {t[0] for t in changed} <= allowed, sorted(t for t in changed if t[0] not in allowed)[:8]
    width = owned(enlarged, pipe) & of_type(enlarged, "BreedteLeiding")
    assert {int(o) for s, p, o in enlarged if s in width and p == gwsw_term("hasValue")} == {400}, width
    twice = gwsw_objects(copied)
    assert len(twice["P102-P103"]) == 2 and before["P102-P103"] < twice["P102-P103"], twice["P102-P103"]
    assert not (twice["P102-P103"] - before["P102-P103"]) & {s for s, _, _ in first}, "the copy took a subject the export had already"


def gwsw_return_keeps_identity(root):
    # F3. A design sewer exported as GWSW and read into another drawing comes
    # back as design (N layers) with the identity it had: taken over, every
    # manhole and pipe has its oi.id and its IFC GlobalId, and a second export
    # names them as the first did. Reading the file again adds nothing.
    sent = root / "ontwerp.orox.ttl"
    with drawing(root) as (send, command):
        on_nap_ground(root, command)
        command(SEWER_RD, "sewer", part=None)
        issued = sewer_ids(export_ifc(command, root / "ontwerp.ifc", "source")[0])
        drawn = {n: oid for n, (oid, _) in sewer_objects(send).items()}
        subjects = gwsw_objects(sewer_export(command, sent, "out"))
    with drawing(root) as (send, command):
        on_nap_ground(root, command)
        command(f"CIV_SEWER_IMPORT {sent}", "in", part=None)
        sewer_layers = lambda: {e["layer"] for e in send("query")["entities"] if "-RI-" in e["layer"]}
        assert sewer_layers() and all(layer.startswith("N-") for layer in sewer_layers()), sewer_layers()
        count = len(send("query")["entities"])
        again = command(f"CIV_SEWER_IMPORT {sent}", "again", success=False, part=None)
        assert len(send("query")["entities"]) == count, "the file read twice added objects"
        assert again.get("al_aanwezig") == len(NETWORK), again
        command("CIV_SEWER_GWSW NAAM=net", "take", part=None)
        taken = sewer_objects(send)
        records = {n: fields(send, h, "OPENINFRA") for n, (_, h) in taken.items()}
        layers = {e["handle"]: e["layer"] for e in send("query")["entities"]}
        returned = sewer_ids(export_ifc(command, root / "terug.ifc", "return")[0])
        back = gwsw_objects(sewer_export(command, root / "terug.orox.ttl", "back"))
    assert {n: oid for n, (oid, _) in taken.items()} == drawn, (drawn, taken)
    assert all(layers[h].startswith("N-") for _, h in taken.values()), layers
    assert not [n for n, r in records.items() if "bestaand=ja" in r], records
    assert returned == issued, (issued, returned)
    assert back == subjects, (subjects, back)


FOREIGN = """@prefix gwsw: <http://data.gwsw.nl/1.7/totaal/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix geo: <http://www.opengis.net/ont/geosparql#> .
@prefix g: <https://example.org/gemeente/riool#> .
g:S1 a gwsw:Vuilwaterstelsel ; rdfs:label "Stelsel 1" .
""" + "".join(f"""
g:{k} a gwsw:Inspectieput ; rdfs:label "{k}" ; gwsw:isPartOf g:S1 ;
    gwsw:hasAspect g:{k}o , [ a gwsw:BreedtePut ; gwsw:hasValue 1000 ]{status} .
g:{k}o a gwsw:Putorientatie ; gwsw:hasAspect [ a gwsw:Punt ; gwsw:hasValue "<gml:Point xmlns:gml='http://www.opengis.net/gml/3.2'><gml:pos>{x} 463010</gml:pos></gml:Point>"^^geo:gmlLiteral ] .
""" for k, x, status in [("K1", 155005, " , [ a gwsw:StatusFunctioneren ; gwsw:hasReference gwsw:InGebruik ]"), ("K2", 155015, ""),
                         ("K3", 155025, " , [ a gwsw:StatusFunctioneren ; gwsw:hasReference gwsw:InOntwerp ]"), ("K4", 155035, "")]) + "".join(f"""
g:{n} a gwsw:Vuilwaterriool ; rdfs:label "{a}-{b}" ; gwsw:isPartOf g:S1 ;
    gwsw:hasAspect g:{n}o , [ a gwsw:BreedteLeiding ; gwsw:hasValue 300 ] , [ a gwsw:MateriaalLeiding ; gwsw:hasReference gwsw:Beton ]{status} .
g:{n}o a gwsw:Leidingorientatie ; gwsw:hasPart g:{n}b , g:{n}e ;
    gwsw:hasAspect [ a gwsw:Lijn ; gwsw:hasValue "<gml:LineString xmlns:gml='http://www.opengis.net/gml/3.2'><gml:posList>{xa} 463010 {xb} 463010</gml:posList></gml:LineString>"^^geo:gmlLiteral ] .
g:{n}b a gwsw:BeginpuntLeiding ; gwsw:hasConnection g:{a}o ; gwsw:hasAspect [ a gwsw:BobBeginpuntLeiding ; gwsw:hasValue {za}{how} ] .
g:{n}e a gwsw:EindpuntLeiding ; gwsw:hasConnection g:{b}o ; gwsw:hasAspect [ a gwsw:BobEindpuntLeiding ; gwsw:hasValue {zb}{how} ] .
""" for n, a, b, xa, xb, za, zb, status, how in [
    ("L1", "K1", "K2", 155005, 155015, -0.5, -0.55, " , [ a gwsw:StatusFunctioneren ; gwsw:hasReference gwsw:InGebruik ]", ""),
    ("L2", "K2", "K3", 155015, 155025, -0.6, -0.68, "", " ; gwsw:hasAspect [ a gwsw:Inwinning ; gwsw:hasAspect [ a gwsw:WijzeVanInwinning ; gwsw:hasReference gwsw:Plan_Ontwerp ] ]"),
    ("L3", "K3", "K4", 155025, 155035, -0.7, -0.75, "", "")])


def foreign_gwsw_keeps_its_iris(root):
    # Another party's GWSW: what it states as existing comes back existing
    # (B layers), what it states as design comes back design (N layers), a
    # manhole without a status follows its pipes, and what states nothing is
    # existing and counted. Taken over and exported again, every manhole,
    # pipe and the network keep the IRI that party gave them.
    path = root / "gemeente.orox.ttl"
    path.write_text(FOREIGN, encoding="utf-8")
    given = gwsw_objects(gwsw(path))
    with drawing(root) as (send, command):
        on_nap_ground(root, command)
        read = command(f"CIV_SEWER_IMPORT {path}", "in", part=None)
        assert read.get("status_onbekend") == 2, read
        status = {}
        for e in send("query")["entities"]:
            name = next((v[5:] for v in fields(send, e["handle"], "OPENINFRA") if v.startswith("naam=")), None)
            if name and "-RI-" in e["layer"]:
                status.setdefault(name, set()).add(e["layer"][0])
        assert status == {"K1": {"B"}, "K2": {"B"}, "K3": {"N"}, "K4": {"B"}, "K1-K2": {"B"}, "K2-K3": {"N"}, "K3-K4": {"B"}}, status
        command("CIV_SEWER_GWSW NAAM=gemeente", "take", part=None)
        taken = sewer_objects(send)
        layers = {e["handle"]: e["layer"] for e in send("query")["entities"]}
        records = {n: dict(v.split("=", 1) for v in fields(send, h, "OPENINFRA") if "=" in v) for n, (_, h) in taken.items()}
        assert {n: layers[h][0] for n, (_, h) in taken.items()} == {n: s.pop() for n, s in status.items()}, layers
        assert {n: r.get("bestaand", "") for n, r in records.items()} == {"K1": "ja", "K2": "ja", "K3": "", "K4": "ja", "K1-K2": "ja", "K2-K3": "", "K3-K4": "ja"}, records
        assert (float(records["K2-K3"]["bob_van"]), float(records["K2-K3"]["bob_naar"])) == (-0.6, -0.68), records["K2-K3"]
        back = sewer_export(command, root / "terug.orox.ttl", "back")
    assert gwsw_objects(back) == given, (given, gwsw_objects(back))
    s1 = {o for s, p, o in back if p == gwsw_term("isPartOf")}
    assert {str(s) for s in s1} == {"https://example.org/gemeente/riool#S1"}, s1
    stated = {n: status_of(back, s) for n, (s,) in gwsw_objects(back).items()}
    assert stated == {"K1": "InGebruik", "K2": "InGebruik", "K3": "InOntwerp", "K4": "InGebruik", "K1-K2": "InGebruik", "K2-K3": "InOntwerp", "K3-K4": "InGebruik"}, stated


def design_surface_keeps_its_ids(root):
    # A second plateau joins the design surface, which is drawn anew: each
    # of its parts keeps its identity and its GlobalId.
    def parts(send):
        out = {}
        for e in send("query")["entities"]:
            data = fields(send, e["handle"], "OPENINFRA")
            if "grading=bouwrijp" in data:
                part = next(v[5:] for v in data if v.startswith("deel="))
                out[part] = (next(v[6:] for v in fields(send, e["handle"], "OPENINFRA_ID") if v.startswith("oi.id=")), e["handle"])
        return out

    with drawing(root) as (send, command):
        on_local_ground(root, command)
        command("CIV_PLATEAU PUNTEN=10,8;20,8;20,18;10,18 PEIL=11 TALUD=1:2 NAAM=A", "first", part=None)
        first = parts(send)
        issued = set(globalids(export_ifc(command, root / "first.ifc", "first_ifc")[0]).get("IFCGEOGRAPHICELEMENT", []))
        command("CIV_PLATEAU PUNTEN=38,8;48,8;48,18;38,18 PEIL=11 TALUD=1:2 NAAM=B", "second", part=None)
        second = parts(send)
        again = set(globalids(export_ifc(command, root / "second.ifc", "second_ifc")[0]).get("IFCGEOGRAPHICELEMENT", []))
    assert first and set(first) == set(second), (first, second)
    assert all(second[p][1] != first[p][1] for p in first), (first, second)
    assert {p: v[0] for p, v in second.items()} == {p: v[0] for p, v in first.items()}, (first, second)
    assert {ifc_guid(v[0]) for v in first.values()} <= issued <= again, (first, issued, again)


def oi_ids(send, handles):
    """The `oi.id` of each of `handles` that has one."""
    out = {}
    for h in handles:
        oid = next((v[6:] for v in fields(send, h, "OPENINFRA_ID") if v.startswith("oi.id=")), None)
        if oid:
            out[h] = oid
    return out


def tagged(send, value):
    """The handles of the entities whose object data holds `value`."""
    return {e["handle"] for e in send("query")["entities"] if value in fields(send, e["handle"], "OPENINFRA")}


def corridor_of(send, axis):
    """The handles of the entities of the corridor named Weg on `axis`."""
    return {e["handle"] for e in send("query")["entities"] if {"corridor=Corridor Weg", f"as_handle={axis}"} <= set(fields(send, e["handle"], "OPENINFRA"))}


def corridor_drawn_again(root):
    # A corridor computed again on its axis replaces the one it computed
    # before, in one undo step: its surfaces, bodies, cross sections, volumes
    # table and the section volumes the mass haul reads, in the place they
    # had. The road and its courses keep their GlobalIds; a corridor on
    # another axis is not touched, also not on an axis of the same name (an
    # existing road on B). After saving and reopening it is still the same
    # corridor.
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        axis = command("CIV_ALIGNMENT PI=5,15;55,15 NAAM=Weg", "axis", part=None)["as"]
        layer = next(e["layer"] for e in send("query")["entities"] if e["handle"] == axis)
        other = command("CIV_ALIGNMENT PI=5,25;55,25 NAAM=Pad", "other", part=None)["as"]
        existing = command("CIV_ALIGNMENT PI=5,5;55,5 NAAM=Weg STATUS=B", "existing", part=None)["as"]
        for a, n, z in ((axis, "weg", 10.5), (other, "pad", 10.5), (existing, "bestaand", 10.2)):
            command(f"CIV_LONG_PROFILE AS={a}", "length_" + n, part=None)
            command(f"CIV_DESIGN_PROFILE AS={a} PVI=0:{z};50:{z}", "design_" + n, part=None)
        command(f"CIV_CORRIDOR AS={other} SJABLOON=weg FREQUENTIE=10", "pad", part=None)
        pad = tagged(send, "corridor=Corridor Pad")
        existing_run = command(f"CIV_CORRIDOR AS={existing} SJABLOON=weg FREQUENTIE=10", "existing_corridor", part=None)
        existing_corridor = corridor_of(send, existing)
        start = {e["handle"] for e in send("query")["entities"]}
        first_run = command(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10 DWARSPROFIELEN=ja", "first", part=None)
        drawn = {e["handle"] for e in send("query")["entities"]} - start
        first = corridor_of(send, axis)
        first_ids = sorted(oi_ids(send, first).values())
        first_ifc = export_ifc(command, root / "first.ifc", "first_ifc")[0]
        command(f"CIV_DESIGN_PROFILE AS={axis} PVI=0:10.8;50:10.8", "design_again", part=None)
        before = {e["handle"] for e in send("query")["entities"]}
        again = command(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10 DWARSPROFIELEN=ja", "again", part=None)
        now = {e["handle"] for e in send("query")["entities"]}
        second = corridor_of(send, axis)
        second_ids = sorted(oi_ids(send, second).values())
        second_ifc = export_ifc(command, root / "second.ifc", "second_ifc")[0]
        pad_after = tagged(send, "corridor=Corridor Pad")
        existing_after = corridor_of(send, existing)
        assert send("run", cmd="U")["status"] == "completed"
        undone = {e["handle"] for e in send("query")["entities"]}
        send("save", path=str(root / "weg.dwg"))
    with drawing(root, root / "weg.dwg") as (send, command):
        # The mass haul of the corridor the undo brought back, not of the
        # run it took back, whose list lies beside the drawing.
        unhauled = {e["handle"] for e in send("query")["entities"]}
        haul_undone = command(f"CIV_MASS_HAUL AS={axis}", "haul_undone", part=None)
        hauled = {e["handle"] for e in send("query")["entities"]} - unhauled
        reopened_run = command(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10 DWARSPROFIELEN=ja", "reopened", part=None)
        reopened = corridor_of(send, axis)
        reopened_ids = sorted(oi_ids(send, reopened).values())
        total = len(send("query")["entities"]) - len(hauled)
        # Each axis of the name its own corridor's volumes.
        haul_reopened = command(f"CIV_MASS_HAUL AS={axis}", "haul_reopened", part=None)
        haul_existing = command(f"CIV_MASS_HAUL AS={existing}", "haul_existing", part=None)
    # A drawing saved before runs were kept (origin/main, 7e3d794): the
    # axis drawn again under its name and status is revised, with its
    # stationing found where it lies; the corridor computed again replaces
    # what carries its name.
    old = root / "before-runs.dwg"
    shutil.copy(FIXTURES / "redraw-before-runs-7e3d794.dwg", old)
    with drawing(root, old) as (send, command):
        # Before c27a9ad a new axis was drawn on B.
        (old_axis,) = axes_named(send)[("Weg", "B")]
        old_corridor = tagged(send, "corridor=Corridor Weg")
        old_all = {e["handle"] for e in send("query")["entities"]}
        # Its corridor kept no section volumes: the mass haul says so and
        # names the command, rather than measure something else.
        no_sections = []
        for n, source in enumerate(("", " BRON=CORRIDOR")):
            command(f"CIV_MASS_HAUL AS={old_axis}{source}", f"old_haul{n}", success=False, part=None)
            no_sections.append(json.loads((root / "OpenCADStudio" / "open-infra" / "api" / f"old_haul{n}.json").read_text(encoding="utf-8"))["message"])
        # Without STATUS=: the axis of the name, in the status it has.
        old_axis_again = command("CIV_ALIGNMENT PI=5,15;55,15 NAAM=Weg", "old_axis", part=None)
        old_corridor_again = command(f"CIV_CORRIDOR AS={old_axis} SJABLOON=weg FREQUENTIE=10", "old_corridor", part=None)
        old_now = {e["handle"] for e in send("query")["entities"]}
        old_axes = axes_named(send)
        new_corridor = tagged(send, "corridor=Corridor Weg")
        # Its design profile, which knows its axis only by name, is that
        # axis's: drawn again, it is replaced.
        old_design = tagged(send, "ontwerpprofiel=Ontwerpprofiel Weg")
        old_design_again = command(f"CIV_DESIGN_PROFILE AS={old_axis} PVI=0:10.6;50:10.6", "old_design", part=None)
        new_design = tagged(send, "ontwerpprofiel=Ontwerpprofiel Weg")
        old_haul = command(f"CIV_MASS_HAUL AS={old_axis}", "old_haul", part=None)
    print("corridor_drawn_again (before runs):", {"axis": old_axis_again, "corridor": {k: v for k, v in old_corridor_again.items() if k in ("vervangen", "niet_vervangen", "dwarsprofielen_niet_herkend")}})
    assert len(old_design) == 1 and len(new_design) == 1 and old_design != new_design and old_design_again.get("vervangen"), (old_design, new_design, old_design_again)
    assert all("CIV_CORRIDOR AS=" + old_axis in m and "BRON=TIN" in m for m in no_sections), no_sections
    assert round(old_haul["ophogen_m3"], 1) == round(old_corridor_again["ophogen_m3"], 1), ("drawn again, the corridor gives the mass haul", old_haul.get("bron"))
    assert old_axes == {("Weg", "B"): [old_axis]} and old_axis_again.get("herzien") == old_axis and "niet_gevonden" not in old_axis_again, old_axis_again
    assert old_axis_again["verouderd"] == [], ("the same axis drawn again leaves nothing out of date", old_axis_again)
    assert old_corridor and not old_corridor & old_now and len(new_corridor) == len(old_corridor), (len(old_corridor), len(new_corridor))
    # Its section views, which carry no name, stay; the designer is told.
    assert len(old_now) == len(old_all) and old_corridor_again.get("dwarsprofielen_niet_herkend"), ("drawn again from before runs adds or leaves entities", len(old_all), len(old_now))
    assert layer.startswith("N-"), ("a new axis is new work", layer)
    # Everything the first run drew (views and table included) is gone;
    # nothing else is.
    assert again.get("vervangen") == len(drawn) and not drawn & now, (again, len(drawn), drawn & now)
    assert before - drawn <= now, ("drawn again removed more", (before - drawn) - now)
    assert len(second) == len(first) and second_ids == first_ids, (len(first), len(second))
    assert road_ids(second_ifc) == road_ids(first_ifc) and road_ids(first_ifc), (road_ids(first_ifc), road_ids(second_ifc))
    roads = [sorted(re.findall(r"IFCROAD\('([0-9A-Za-z_$]{22})',\$,'Corridor Weg'", ifc)) for ifc in (first_ifc, second_ifc)]
    assert len(roads[0]) == 2 and roads[1] == roads[0], ("each axis named Weg is its own road", roads)
    fill = lambda d: round(d["ophogen_m3"], 1)
    print("corridor_drawn_again (mass haul):", {"first": fill(first_run), "again": fill(again), "undone": fill(haul_undone), "reopened": (fill(reopened_run), fill(haul_reopened)), "existing": (fill(existing_run), fill(haul_existing))})
    assert fill(first_run) != fill(again) and fill(haul_undone) == fill(first_run), ("the mass haul reads the corridor in the drawing", haul_undone.get("bron"))
    assert fill(haul_reopened) == fill(reopened_run) and fill(haul_existing) == fill(existing_run) != fill(reopened_run), (haul_reopened.get("bron"), haul_existing.get("bron"))
    assert haul_reopened["csv"] != haul_existing["csv"], ("each axis named Weg its own list", haul_reopened["csv"])
    assert generated_courses(second_ifc, "Corridor Weg") == generated_courses(first_ifc, "Corridor Weg"), "the courses changed GlobalId"
    assert pad_after == pad and pad, ("the other corridor changed", pad, pad_after)
    assert existing_after == existing_corridor and existing_corridor and not existing_corridor & first, ("the corridor of the existing road changed", existing_corridor, existing_after)
    assert undone == before, ("one undo brings back the earlier corridor", len(before), len(undone))
    assert len(reopened) == len(first) and reopened_ids == first_ids and total == len(now), (len(reopened), total, len(now))


def grading_drawn_again(root):
    # A plateau, slope or feature line drawn again under its name replaces
    # the one drawn before, in one undo step, and keeps its identity. The
    # design surface is laid again with the new plateau in the old one's
    # place: the same as when it had been drawn so from the start.
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        command("CIV_PLATEAU PUNTEN=10,8;20,8;20,18;10,18 PEIL=11 TALUD=1:2 NAAM=A", "a", part=None)
        a = tagged(send, "grading=A")
        a_ids = sorted(oi_ids(send, a).values())
        command("CIV_PLATEAU PUNTEN=24,8;34,8;34,18;24,18 PEIL=11 TALUD=1:2 NAAM=B", "b", part=None)
        b = tagged(send, "grading=B")
        command("CIV_FEATURE_LINE PUNTEN=40,5;50,5;50,25 HOOGTE=MAAIVELD NAAM=K", "k", part=None)
        k = tagged(send, "kantlijn=K")
        command("CIV_SLOPE PUNTEN=5,26;30,26 ZIJDE=LINKS NAAR=PEIL PEIL=11 RANDPEIL=10 TALUD=1:2 NAAM=S", "s", part=None)
        slope = tagged(send, "grading=S")
        command("CIV_PLATEAU PUNTEN=40,22;50,22;50,28;40,28 PEIL=11 TALUD=1:2 NAAM=C SAMENVOEGEN=nee", "c", part=None)
        c = tagged(send, "grading=C")
        before = {e["handle"] for e in send("query")["entities"]}
        again = command("CIV_PLATEAU PUNTEN=12,8;23,8;23,18;12,18 PEIL=11.5 TALUD=1:2 NAAM=A", "a_again", part=None)
        k_again = command("CIV_FEATURE_LINE PUNTEN=40,6;50,6;50,26 HOOGTE=MAAIVELD NAAM=K", "k_again", part=None)
        s_again = command("CIV_SLOPE PUNTEN=5,27;30,27 ZIJDE=LINKS NAAR=PEIL PEIL=11 RANDPEIL=10 TALUD=1:2 NAAM=S", "s_again", part=None)
        # Drawn apart again: its own surface is replaced, the design
        # surface stays as it was.
        design = tagged(send, "grading=bouwrijp")
        c_again = command("CIV_PLATEAU PUNTEN=41,22;51,22;51,28;41,28 PEIL=11.2 TALUD=1:2 NAAM=C SAMENVOEGEN=nee", "c_again", part=None)
        now = {e["handle"] for e in send("query")["entities"]}
        a2, b2, k2, s2, c2 = tagged(send, "grading=A"), tagged(send, "grading=B"), tagged(send, "kantlijn=K"), tagged(send, "grading=S"), tagged(send, "grading=C")
        a2_ids = sorted(oi_ids(send, a2).values())
        assert tagged(send, "grading=bouwrijp") == design, "a grading drawn apart changed the design surface"
        for _ in range(4):
            assert send("run", cmd="U")["status"] == "completed"
        undone = {e["handle"] for e in send("query")["entities"]}
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        fresh_a = command("CIV_PLATEAU PUNTEN=12,8;23,8;23,18;12,18 PEIL=11.5 TALUD=1:2 NAAM=A", "fresh_a", part=None)
        command("CIV_PLATEAU PUNTEN=24,8;34,8;34,18;24,18 PEIL=11 TALUD=1:2 NAAM=B", "fresh_b", part=None)
        command("CIV_FEATURE_LINE PUNTEN=40,6;50,6;50,26 HOOGTE=MAAIVELD NAAM=K", "fresh_k", part=None)
        fresh_s = command("CIV_SLOPE PUNTEN=5,27;30,27 ZIJDE=LINKS NAAR=PEIL PEIL=11 RANDPEIL=10 TALUD=1:2 NAAM=S", "fresh_s", part=None)
        fresh_c = command("CIV_PLATEAU PUNTEN=41,22;51,22;51,28;41,28 PEIL=11.2 TALUD=1:2 NAAM=C SAMENVOEGEN=nee", "fresh_c", part=None)
        drawn = len(send("query")["entities"])
    # A drawing saved before runs were kept (origin/main, 7e3d794): each
    # grading and feature line drawn again replaces the earlier one, the
    # other plateau stays; the design surface, which does not keep each
    # grading's triangles there, is said to keep the old ones.
    old = root / "before-runs.dwg"
    shutil.copy(FIXTURES / "redraw-before-runs-7e3d794.dwg", old)
    with drawing(root, old) as (send, command):
        old_a, old_b, old_c, old_k = (tagged(send, f"{kind}={n}") for kind, n in (("grading", "A"), ("grading", "B"), ("grading", "C"), ("kantlijn", "K")))
        old_design = tagged(send, "grading=bouwrijp")
        # What carries object data of something else, B among them.
        unrelated = {e["handle"] for e in send("query")["entities"] if fields(send, e["handle"], "OPENINFRA")} - old_a - old_c - old_k - old_design
        old_again = command("CIV_PLATEAU PUNTEN=10,2;20,2;20,8;10,8 PEIL=11.3 TALUD=1:2 NAAM=A", "old_a", part=None)
        old_c_again = command("CIV_PLATEAU PUNTEN=40,22;50,22;50,28;40,28 PEIL=11.3 TALUD=1:2 NAAM=C SAMENVOEGEN=nee", "old_c", part=None)
        old_k_again = command("CIV_FEATURE_LINE PUNTEN=5,26;30,26;30,29 HOOGTE=MAAIVELD NAAM=K", "old_k", part=None)
        old_now = {e["handle"] for e in send("query")["entities"]}
        new_a, new_b, new_c, new_k = (tagged(send, f"{kind}={n}") for kind, n in (("grading", "A"), ("grading", "B"), ("grading", "C"), ("kantlijn", "K")))
    print("grading_drawn_again (before runs):", {"a": old_again, "c": old_c_again, "k": old_k_again})
    assert old_a and old_c and old_k and not (old_a | old_c | old_k) & old_now, ("drawn again from before runs leaves the earlier one", old_a & old_now, old_c & old_now, old_k & old_now)
    assert new_b == old_b and len(new_a) == len(old_a) and len(new_c) == len(old_c) and len(new_k) == len(old_k), (len(old_a), len(new_a), len(old_c), len(new_c), len(old_k), len(new_k))
    assert unrelated <= old_now and len(unrelated) > 100, ("drawn again from before runs removed more", sorted(unrelated - old_now))
    assert old_again.get("ontwerp_niet_vervangen") == "A" and "ontwerp_niet_vervangen" not in old_c_again, (old_again, old_c_again)
    assert len(now) == drawn and not (a | k | slope | c) & now, ("drawn again adds or leaves entities", drawn, len(now))
    assert len(c2) == len(c) and c_again["vervangen"] >= len(c) and c_again["ontwerp_driehoeken"] == fresh_c["ontwerp_driehoeken"], (c_again, fresh_c)
    assert again["vervangen"] >= len(a) and k_again["vervangen"] >= 1 and s_again["vervangen"] >= len(slope), (again, k_again, s_again)
    assert len(s2) == len(slope) and s_again["ontwerp_driehoeken"] == fresh_s["ontwerp_driehoeken"], (s_again, fresh_s)
    assert b2 == b, "the other plateau changed"
    assert len(a2) == len(a) and a2_ids == a_ids and len(k2) == len(k), (a_ids, a2_ids, len(k), len(k2))
    assert again["gradings_in_ontwerp"] == 3, again
    assert math.isclose(again["ophogen_m3"], fresh_a["ophogen_m3"]), (again, fresh_a)
    assert undone == before, ("one undo per command", len(before), len(undone))
    # A grading drawn as existing ground (STATUS=B) is a delivery in the
    # stack of existing ground. Drawn again it is the same delivery: it
    # keeps its place in the order and its links, the one that names it
    # and its own; also after saving and reopening.
    plateau = "PEIL={} TALUD=1:2 STATUS=B SAMENVOEGEN=nee NAAM={}"
    with drawing(root) as (send, command):
        on_local_ground(root, command)
        command(f"CIV_LANDXML {flat_survey(root, 'Oud', 8, 6, 22, 20, 10.1)}", "oud", part=None)
        command("CIV_PLATEAU PUNTEN=10,8;20,8;20,18;10,18 " + plateau.format(11, "P"), "p", part=None)
        command("CIV_TERRAIN_ORDER TERREIN=P VERVANGT=Oud", "p_replaces", part=None)
        command("CIV_TERRAIN_ORDER TERREIN=P ONDER=Ground", "p_under", part=None)
        command("CIV_PLATEAU PUNTEN=40,8;50,8;50,18;40,18 " + plateau.format(11, "Q"), "q", part=None)
        command(f"CIV_LANDXML {flat_survey(root, 'Nieuw', 38, 6, 52, 20, 10.3)} VERVANGT=Q", "nieuw", part=None)
        stack_before = command("CIV_TERRAIN_ORDER", "order_before", part=None)
        p_again = command("CIV_PLATEAU PUNTEN=11,8;21,8;21,18;11,18 " + plateau.format(11.4, "P"), "p_again", part=None)
        q_again = command("CIV_PLATEAU PUNTEN=41,8;51,8;51,18;41,18 " + plateau.format(11.4, "Q"), "q_again", part=None)
        stack_after = command("CIV_TERRAIN_ORDER", "order_after", part=None)
        send("save", path=str(root / "stack.dwg"))
    with drawing(root, root / "stack.dwg") as (send, command):
        stack_reopened = command("CIV_TERRAIN_ORDER", "order_reopened", part=None)

    def standing(listing):
        names = lambda label: re.findall(r"'([^']*)'", label or "")[:1]
        return ([d["naam"] for d in listing["volgorde"]],
                sorted((d["naam"], names(d.get("vervangen_door"))[0] if d.get("vervangen_door") else None) for d in listing["vervangen"]),
                sorted((d["naam"], tuple(sorted(n for v in d.get("vervangt", []) for n in names(v)))) for d in listing["volgorde"]))
    print("grading_drawn_again (existing ground):", {"before": standing(stack_before), "after": standing(stack_after), "reopened": standing(stack_reopened), "p_again": p_again.get("vervangen"), "q_again": q_again.get("vervangen")})
    assert standing(stack_before) == (["Nieuw", "Ground", "P"], [("Oud", "P"), ("Q", "Nieuw")], [("Ground", ()), ("Nieuw", ("Q",)), ("P", ("Oud",))]), standing(stack_before)
    assert standing(stack_after) == standing(stack_before), ("a grading drawn again keeps its place and its links", standing(stack_before), standing(stack_after))
    assert standing(stack_reopened) == standing(stack_before), ("and after reopening", standing(stack_reopened))


def axes_named(send):
    """The handles of the axes, by name and status."""
    out = {}
    for e in send("query")["entities"]:
        if "-AM-AS-G" in e["layer"]:
            data = fields(send, e["handle"], "OPENINFRA")
            if data and data[0].startswith("as=") and not any(v.startswith("verschuiving_m=") for v in data):
                out.setdefault((data[0][3:], e["layer"][0]), []).append(e["handle"])
    return out


def alignment_ids(ifc):
    """The GlobalId of each alignment, by its name."""
    return dict((m[2], m[1]) for m in re.finditer(r"IFCALIGNMENT\('([0-9A-Za-z_$]{22})',\$,'([^']*)'", ifc))


def axis_drawn_again(root):
    # CIV_ALIGNMENT run again under the same name revises the axis: one
    # axis, the same handle, oi.id and IFC GlobalId, in one undo step. What
    # refers to it by handle still does and is out of date: the profiles in
    # the graph follow it with CIV_PROFILES_UPDATE, the labels with
    # CIV_LABELS_UPDATE. An axis of another name, or of another status (an
    # existing road under the same name), is another axis: without STATUS=
    # the design one of the two is revised, and the result says so. A
    # revision that cannot be drawn whole changes nothing.
    def annotations(send):
        return {e["handle"] for e in send("query")["entities"] if re.search(r"-AM-(KILOMETRERING|TANGENTPUNT|AS)-", e["layer"])}

    with drawing(root) as (send, command):
        on_local_ground(root, command)
        axis = command("CIV_ALIGNMENT PI=5,15;30,12;55,15 R=40 NAAM=Weg", "axis", part=None)["as"]
        command("CIV_ALIGNMENT PI=5,25;55,25 NAAM=Pad", "pad", part=None)
        existing = command("CIV_ALIGNMENT PI=5,5;55,5 NAAM=Weg STATUS=B", "existing", part=None)["as"]
        # The profiles drawn twice, directly: the second replaces the first
        # where it lay, keeping its identities.
        profiles = {e["handle"] for e in send("query")["entities"]}
        length = command(f"CIV_LONG_PROFILE AS={axis}", "length", part=None)
        sections = command(f"CIV_CROSS_SECTIONS AS={axis} OM=10 LINKS=8 RECHTS=8", "sections", part=None)
        drawn = {e["handle"] for e in send("query")["entities"]} - profiles
        drawn_ids = sorted(oi_ids(send, drawn).values())
        length2 = command(f"CIV_LONG_PROFILE AS={axis}", "length2", part=None)
        sections2 = command(f"CIV_CROSS_SECTIONS AS={axis} OM=10 LINKS=8 RECHTS=8", "sections2", part=None)
        redrawn = {e["handle"] for e in send("query")["entities"]} - profiles
        redrawn_ids = sorted(oi_ids(send, redrawn).values())
        command(f"CIV_DESIGN_PROFILE AS={axis} PVI=0:10.5;50:10.5", "design", part=None)
        # The existing road of the same name has a design profile of its
        # own: drawing it leaves the design axis's one as it is.
        command(f"CIV_LONG_PROFILE AS={existing}", "existing_length", part=None)
        command(f"CIV_DESIGN_PROFILE AS={existing} PVI=0:9.5;50:9.5", "existing_design", part=None)
        command(f"CIV_DESIGN_PROFILE AS={existing} PVI=0:9.6;50:9.6", "existing_design_again", part=None)
        designs = sorted(next(v[4:] for v in fields(send, h, "OPENINFRA") if v.startswith("pvi=")) for h in tagged(send, "ontwerpprofiel=Ontwerpprofiel Weg"))
        command(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10", "corridor", part=None)
        command(f"CIV_LABELS AS={axis} SOORT=stationering", "labels", part=None)
        first = axes_named(send)
        first_id = oi_ids(send, [axis])
        first_ifc = alignment_ids(export_ifc(command, root / "first.ifc", "first_ifc")[0])
        start = annotations(send)
        placed = command(f"CIV_STATION AS={axis} 30,12", "placed", part=None)["punten"][0]["offset_m"]
        # Its stationing on a layer locked by hand, then the axis itself:
        # the revision is refused and leaves the axis where it was.
        entities = lambda: {e["handle"] for e in send("query")["entities"]}
        layer_of = lambda h: next(e["layer"] for e in send("query")["entities"] if e["handle"] == h)
        stationing = next(l for l in {e["layer"] for e in send("query")["entities"]} if l.startswith("N-") and l.endswith("-AM-KILOMETRERING-G"))
        refusals = []
        for n, locked in enumerate((stationing, layer_of(axis))):
            ahead = entities()
            send("run", cmd=f"-LAYER LO {locked} ")
            command("CIV_ALIGNMENT PI=5,17;30,14;55,17 R=40 NAAM=Weg", f"refused_axis{n}", success=False, part=None)
            refusals.append((locked, entities() == ahead, command(f"CIV_STATION AS={axis} 30,12", f"refused_at{n}", part=None)["punten"][0]["offset_m"]))
            send("run", cmd=f"-LAYER U {locked} ")
        before = {e["handle"] for e in send("query")["entities"]}
        again = command("CIV_ALIGNMENT PI=5,17;30,14;55,17 R=40 NAAM=Weg", "again", part=None)
        now = {e["handle"] for e in send("query")["entities"]}
        assert send("run", cmd="U")["status"] == "completed"
        undone = {e["handle"] for e in send("query")["entities"]}
        back = axes_named(send)
        restored = command(f"CIV_STATION AS={axis} 30,12", "restored", part=None)["punten"][0]["offset_m"]
        assert send("run", cmd="REDO")["status"] == "completed"
        second = axes_named(send)
        second_id = oi_ids(send, [axis])
        moved = command(f"CIV_STATION AS={axis} 30,12", "moved", part=None)["punten"][0]["offset_m"]
        check = command("CIV_PROFILES_UPDATE CONTROLE", "check", part=None)
        second_ifc = alignment_ids(export_ifc(command, root / "second.ifc", "second_ifc")[0])
        after = annotations(send)
        updated = command("CIV_PROFILES_UPDATE", "update", part=None)
        relabelled = command("CIV_LABELS_UPDATE", "relabel", part=None)
        fresh = command("CIV_PROFILES_UPDATE CONTROLE", "check_after", part=None)
        # An axis moved to B by hand is revised where it is, under its
        # name, not drawn a second time on N.
        lane = command("CIV_ALIGNMENT PI=5,35;55,35 NAAM=Laan", "lane", part=None)["as"]
        b_layer = "B" + layer_of(lane)[1:]
        send("run", cmd=f"-LAYER M {b_layer} ")
        send("entities_set", protocol=1, document_id=send("query")["document_id"], request_id="to-b", handles=[lane], layer=b_layer)
        lane_again = command("CIV_ALIGNMENT PI=5,37;55,37 NAAM=Laan", "lane_again", part=None)
        lanes = {k: v for k, v in axes_named(send).items() if k[0] == "Laan"}
        # An axis from a file with the same name and status is that axis:
        # revised too, on its locked layer, and from then on it comes from
        # the drawing.
        imported = root / "imported.xml"
        imported.write_text("""<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
          <Units><Metric linearUnit="meter"/></Units><Alignments><Alignment name="Imp" staStart="0"><CoordGeom>
          <Line><Start>20 5</Start><End>20 55</End></Line></CoordGeom></Alignment></Alignments></LandXML>""", encoding="utf-8")
        command(f"CIV_LANDXML {imported} STATUS=N", "imported", part=None)
        (from_file,) = axes_named(send)[("Imp", "N")]
        file_again = command("CIV_ALIGNMENT PI=5,21;55,21 NAAM=Imp", "file_again", part=None)
        file_axes = axes_named(send)[("Imp", "N")]
        file_data = fields(send, from_file, "OPENINFRA")
        # The designer builds on the axis read from the file, and on the
        # axis drawn here whose layer it shares: their design profiles and
        # corridors are drawn.
        command(f"CIV_LONG_PROFILE AS={from_file}", "file_length", part=None)
        command(f"CIV_DESIGN_PROFILE AS={from_file} PVI=0:10.5;50:10.5", "file_design", part=None)
        axis_layer = next(e["layer"] for e in send("query")["entities"] if e["handle"] == from_file)
        locked_after_import = {l["name"] for l in send("layers")["layers"] if l["locked"]}
        file_corridor = command(f"CIV_CORRIDOR AS={from_file} SJABLOON=weg FREQUENTIE=10", "file_corridor", part=None)
        # A layer the designer locked stays theirs: the corridor is not
        # drawn, and the one drawn before stays as it was.
        weg_corridor = tagged(send, "corridor=Corridor Weg")
        by_hand = sorted({e["layer"] for e in send("query")["entities"] if e["handle"] in weg_corridor} - {axis_layer})[0]
        send("run", cmd=f"-LAYER LO {by_hand} ")
        before_refusal = {e["handle"] for e in send("query")["entities"]}
        refused = command(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10", "refused_corridor", success=False, part=None)
        after_refusal = {e["handle"] for e in send("query")["entities"]}
        refused_message = json.loads((root / "OpenCADStudio" / "open-infra" / "api" / "refused_corridor.json").read_text(encoding="utf-8"))["message"]
        send("run", cmd=f"-LAYER U {by_hand} ")
        shared_corridor = command(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10", "shared_corridor", part=None)
        weg_again = tagged(send, "corridor=Corridor Weg")
        locked_at_end = {l["name"] for l in send("layers")["layers"] if l["locked"]}
        # The existing road's axis given by handle: its own stationing is
        # drawn again; the design axis of its name and all on it stay.
        design_side = {e["handle"] for e in send("query")["entities"] if e["layer"].startswith("N-")}
        command(f"CIV_ALIGNMENT AS={existing}", "existing_again", part=None)
        design_side_after = {e["handle"] for e in send("query")["entities"] if e["layer"].startswith("N-")}
    print("axis_drawn_again (refused, given, moved):", {"refusals": refusals, "lane": lane_again.get("herzien"), "lanes": lanes})
    assert all(same and abs(at - placed) < 0.01 for _, same, at in refusals), ("a refused revision changes nothing", placed, refusals)
    assert design_side_after == design_side and axis in design_side, ("the existing axis by handle leaves the design axis of its name", len(design_side), len(design_side_after))
    assert lane_again.get("herzien") == lane and lanes == {("Laan", "B"): [lane]}, (lane_again, lanes)
    assert again.get("andere_status") == ["B"] and again.get("status") == "N", again
    assert designs == ["0.000:10.500;50.000:10.500", "0.000:9.600;50.000:9.600"], ("each axis of one name has its own design profile", designs)
    print("axis_drawn_again (imported axis):", {"layer": axis_layer, "file_corridor": file_corridor.get("vervangen"), "shared_corridor": shared_corridor.get("vervangen"), "by_hand": by_hand, "refused": refused_message})
    # An axis read from a file on N is one to build on: its corridor, and
    # the corridor of the axis drawn on the layer it shares, are drawn there,
    # and the layer is locked again. The earlier corridor's 3D axis on that
    # layer is replaced too.
    assert axis_layer in locked_after_import and axis_layer in locked_at_end, (axis_layer, locked_after_import, locked_at_end)
    assert by_hand in refused_message and after_refusal == before_refusal, (refused_message, len(before_refusal), len(after_refusal))
    assert shared_corridor.get("vervangen") and not weg_corridor & weg_again and len(weg_again) == len(weg_corridor), (shared_corridor, len(weg_corridor), len(weg_again))
    assert by_hand not in locked_at_end, ("the designer's unlock stays", by_hand, locked_at_end)
    assert len(redrawn) == len(drawn) and not drawn & redrawn, ("a profile drawn again replaces the earlier one", len(drawn), len(redrawn))
    assert length2.get("vervangen") and sections2.get("vervangen") and length2.get("vervangen") + sections2["vervangen"] == len(drawn), (length2, sections2, len(drawn))
    assert redrawn_ids == drawn_ids and drawn_ids, "the profiles changed identity"
    assert length2.get("plaats") == length.get("plaats") and sections2.get("plaats") == sections.get("plaats"), (length, length2, sections, sections2)
    print("axis_drawn_again:", {"first": first, "second": second, "again": again, "check": check, "updated": updated, "relabelled": relabelled, "fresh": fresh, "placed": placed, "moved": moved, "restored": restored, "undo": (sorted(before - undone), sorted(undone - before))})
    assert second == first and second[("Weg", "N")] == [axis], ("one axis per name and status", first, second)
    assert existing in second[("Weg", "B")], ("the existing road's axis is another axis", second)
    assert file_axes == [from_file] and file_again.get("herzien") == from_file and not any(v.startswith("bron=") for v in file_data), (file_again, file_axes, file_data)
    assert second_id == first_id and first_id, (first_id, second_id)
    assert abs(abs(moved - placed) - 2) < 0.05, ("the axis follows the new points", placed, moved)
    assert second_ifc.get("Weg") == first_ifc.get("Weg") and first_ifc.get("Weg"), (first_ifc, second_ifc)
    assert again.get("vervangen", 0) > 0 and len(after) == len(start) and axis in after, (again, len(start), len(after))
    assert check["verouderd"] == 2 and len(again["verouderd"]) == 4, (check, again)
    assert updated["verouderd"] == 2 and relabelled["bijgewerkt"] == 1 and fresh["verouderd"] == 0, (updated, relabelled, fresh)
    assert undone == before and back == first and abs(restored - placed) < 0.01, ("one undo brings back the earlier axis", len(before), len(undone), restored)


def sloping_ground(path):
    """A TIN over 120 x 60 m at RD 155000 463000 that rises 1 m per 100 m eastward."""
    xs, ys = range(0, 121, 10), range(0, 61, 10)
    index = {(i, j): j * len(xs) + i + 1 for j in range(len(ys)) for i in range(len(xs))}
    points = "".join(f'<P id="{index[i, j]}">{463000 + y} {155000 + x} {2.0 + 0.01 * x:.3f}</P>' for j, y in enumerate(ys) for i, x in enumerate(xs))
    faces = "".join(f"<F>{index[i, j]} {index[i + 1, j]} {index[i + 1, j + 1]}</F><F>{index[i, j]} {index[i + 1, j + 1]} {index[i, j + 1]}</F>"
                    for j in range(len(ys) - 1) for i in range(len(xs) - 1))
    path.write_text(f"""<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
      <Units><Metric linearUnit="meter"/></Units><CoordinateSystem verticalDatum="NAP"/>
      <Surfaces><Surface name="Inmeting R0" state="existing"><Definition surfType="TIN">
      <Pnts>{points}</Pnts><Faces>{faces}</Faces></Definition></Surface></Surfaces></LandXML>""", encoding="utf-8")
    return path


def compared(root, name):
    """The full answer of a command run with ID=name: ok, message and data."""
    return json.loads((root / "OpenCADStudio" / "open-infra" / "api" / (name + ".json")).read_text(encoding="utf-8"))["data"]


def overlay_entities(send):
    return [e["handle"] for e in send("query")["entities"] if e["layer"].upper().startswith(("OI-VERGELIJKING", "OI-COMPARE"))]


def rows_by_name(data):
    return {(row["naam"], row["wijziging"]): row for row in data["rijen"]}


def compared_versions(root):
    # The trial of docs/onderzoek: a sewer and a road are issued (U1); "the
    # specialist" moves P102 3.00 m north, makes P101-P102 400 concrete
    # instead of 315 PVC and joins a new run (S1). Of the 11 sewer objects
    # in both, 5 stay as they were, 2 are changed and 4 change only because
    # of them (levels, a length, a pipe end at the moved manhole); 2 are new.
    # The road, terrain and profiles are unchanged. Through GWSW the same
    # changes come back, without the manholes' computed levels that GWSW
    # does not carry. The overlay is replaced by the next comparison, is in
    # no export or quantity, and goes with WISSEN=ja. A drawing compared with
    # itself after saving and reopening, or after moving everything away and
    # back, shows no change; another drawing is said to share no object.
    issued, returned, returned_gwsw = root / "U1.dwg", root / "S1.dwg", root / "S1.orox.ttl"
    P = lambda *pts: ";".join(f"{155000 + x},{463000 + y}" for x, y in pts)
    with drawing(root) as (send, command):
        command("GIS_SITE RD 155060 463030 300 200 Proef", "site", part=None)
        command(f"CIV_LANDXML {sloping_ground(root / 'r0.xml')}", "ground", part=None)
        command(f"CIV_SEWER PUNTEN={P((10, 30), (50, 30), (90, 30))} DIAMETER=400 MATERIAAL=beton STELSEL=GWA NAAM=Bestaand PUTNR=B01", "existing", part=None)
        axis = command(f"CIV_ALIGNMENT PI={P((0, 15), (120, 15))} NAAM=Weg STATUS=N", "axis", part=None)["as"]
        command(f"CIV_LONG_PROFILE AS={axis}", "long", part=None)
        command(f"CIV_DESIGN_PROFILE AS={axis} PVI=0:2.40;120:3.60", "design", part=None)
        command(f"CIV_CORRIDOR AS={axis} SJABLOON=weg FREQUENTIE=10", "corridor", part=None)
        command(f"CIV_SEWER PUNTEN={P((20, 15), (60, 15), (90, 15), (90, 30))} DIAMETER=315 MATERIAAL=PVC STELSEL=GWA", "sewer", part=None)
        send("save", path=str(issued))
    with drawing(root, issued) as (send, command):
        move_manhole(send, sewer_objects(send), "P102", 0, 3)
        command("CIV_SEWER_UPDATE RIOOL=Bestaand", "moved", part=None)
        command("CIV_SEWER_UPDATE RIOOL=Bestaand LEIDING=P101-P102 DIAMETER=400 MATERIAAL=beton", "bigger", part=None)
        command(f"CIV_SEWER PUNTEN={P((60, 2), (60, 18))} DIAMETER=250 MATERIAAL=PVC STELSEL=GWA", "joined", part=None)
        send("save", path=str(returned))
        command(f"CIV_SEWER_EXPORT FORMAAT=GWSW PAD={returned_gwsw}", "returned_gwsw", part=None)
    with drawing(root, issued) as (send, command):
        count = len(send("query")["entities"])
        command(f"CIV_COMPARE MET={returned}", "dwg", part=None)
        dwg, drawn = compared(root, "dwg"), overlay_entities(send)
        command(f"CIV_COMPARE MET={returned}", "again", part=None)
        redrawn = overlay_entities(send)
        ifc = export_ifc(command, root / "U1.ifc", "ifc")[0]
        quantity_layers = {row["Laag"] for row in quantities(command, issued, "q")}
        command(f"CIV_COMPARE MET={returned_gwsw}", "gwsw", part=None)
        via_gwsw = compared(root, "gwsw")
        command("CIV_COMPARE WISSEN=ja", "clear", part=None)
        cleared, count_after = overlay_entities(send), len(send("query")["entities"])
        command(f"CIV_COMPARE MET={root / 'S1.ifc'}", "ifc_file", success=False, part=None)
        command(f"CIV_COMPARE MET={issued} TEKENEN=nee", "itself", part=None)
        itself = compared(root, "itself")
        everything = [e["handle"] for e in send("query")["entities"]]
        send("select", handles=everything)
        assert send("run", cmd="MOVE 0,0 250,-40 ")["status"] == "completed"
        send("select", handles=everything)
        assert send("run", cmd="MOVE 250,-40 0,0 ")["status"] == "completed"
        command(f"CIV_COMPARE MET={issued} TEKENEN=nee", "back", part=None)
        back = compared(root, "back")
        other = Path(__file__).resolve().parents[2] / "examples/infra-bibliotheek/aansluitvoorbeeld.dwg"
        command(f"CIV_COMPARE MET={other} TEKENEN=nee", "other", part=None)
        unrelated = compared(root, "other")
    counts = dwg["telling"]["objecten"]
    assert (counts["nieuw"], counts["gewijzigd"], counts["gevolgd"], counts["vervallen"], counts["ongewijzigd"]) == (2, 2, 4, 0, 16), counts
    rows = rows_by_name(dwg)
    assert set(rows) == {("P104", "nieuw"), ("P104-P102", "nieuw"), ("P102", "gewijzigd"), ("P101-P102", "gewijzigd"),
                         ("P101", "gevolgd"), ("P103", "gevolgd"), ("P102-P103", "gevolgd"), ("P103-B03", "gevolgd")}, sorted(rows)
    p102, pipe = rows[("P102", "gewijzigd")], rows[("P101-P102", "gewijzigd")]
    assert abs(p102["verplaatst_m"] - 3.0) < 0.001 and len(p102["wijzigingen"]) == 1 and re.search(r"3[,.]00 m", p102["wijzigingen"][0]), p102
    assert any("315 → 400 mm" in w for w in pipe["wijzigingen"]) and any("PVC → " in w for w in pipe["wijzigingen"]), pipe
    assert not [w for w in pipe["wijzigingen"] if "BOB" in w] and [w for w in pipe["gevolgd"] if "BOB" in w], ("a level that follows is not the specialist's change", pipe)
    assert dwg["telling"]["los"]["ongewijzigd"] > 0 and not any(dwg["telling"]["los"][k] for k in ("nieuw", "vervallen", "gewijzigd")), dwg["telling"]["los"]
    assert drawn and len(redrawn) == len(drawn) and not set(drawn) & set(redrawn), ("the next comparison replaces the overlay", len(drawn), len(redrawn))
    assert not re.search(r"VERGELIJKING|OI-COMPARE", ifc) and not any(re.match(r"OI-(VERGELIJKING|COMPARE)", layer.upper()) for layer in quantity_layers), "the overlay went into an export"
    assert not cleared and count_after == count, ("WISSEN=ja leaves the drawing as it was", len(cleared), count, count_after)
    counts = via_gwsw["telling"]["objecten"]
    assert (counts["nieuw"], counts["gewijzigd"], counts["vervallen"]) == (2, 2, 0) and via_gwsw["buiten"] > 0, (counts, via_gwsw["buiten"])
    rows = rows_by_name(via_gwsw)
    assert abs(rows[("P102", "gewijzigd")]["verplaatst_m"] - 3.0) < 0.001, rows[("P102", "gewijzigd")]
    assert any("315 → 400 mm" in w for w in rows[("P101-P102", "gewijzigd")]["wijzigingen"]) and any("PVC → " in w for w in rows[("P101-P102", "gewijzigd")]["wijzigingen"]), rows[("P101-P102", "gewijzigd")]
    for name, data in (("itself", itself), ("back", back)):
        changed = {role: {k: v for k, v in c.items() if k != "ongewijzigd" and v} for role, c in data["telling"].items()}
        assert not any(changed.values()) and not data["rijen"], (name, changed, data["rijen"][:3])
    assert unrelated["geen_gedeelde_identiteit"] and not unrelated["rijen"], unrelated["telling"]


IDENTITY = (renamed_drawing_keeps_its_ids, placed_object_keeps_its_id, same_name_other_drawing, copied_pipe, drawing_from_before_ids,
            failed_export_changes_nothing, locked_drawing_from_before_ids, selected_road_keeps_its_id, updated_sewer_keeps_its_ids, inserted_manhole, saved_sewer_keeps_its_ids, unexported_sewer_keeps_its_ids,
            gwsw_keeps_its_subjects, gwsw_return_keeps_identity, foreign_gwsw_keeps_its_iris,
            design_surface_keeps_its_ids, corridor_drawn_again, grading_drawn_again, axis_drawn_again, compared_versions)
LIBRARY = (exploded_edges, edited_routes, reused_instance, different_item_same_id, moved_branch, moved_hatch, separate_networks)


if __name__ == "__main__":
    # `infra_objects.py [scenario …]` runs only the named scenarios.
    wanted = set(sys.argv[1:])
    known = {"check"} | {s.__name__ for s in LIBRARY + IDENTITY}
    if wanted - known:
        print("unknown scenario:", ", ".join(sorted(wanted - known)))
        print("available:", ", ".join(sorted(known)))
        sys.exit(2)
    if not wanted or "check" in wanted:
        for destination, expected in [("RESEAUX", "N"), ("V-XX-RI-PERSLEIDING-G", "V")]:
            with tempfile.TemporaryDirectory() as work:
                check(Path(work), destination, expected)
    failed = []
    for scenario in LIBRARY + IDENTITY:
        if wanted and scenario.__name__ not in wanted:
            continue
        with tempfile.TemporaryDirectory() as work:
            try:
                scenario(Path(work))
            except AssertionError as error:
                failed.append(scenario.__name__)
                print(scenario.__name__, "FAILED:", str(error)[:600])
                continue
            print(scenario.__name__, "passed")
    sys.exit(1 if failed else 0)
