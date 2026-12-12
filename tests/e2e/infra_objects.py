"""Exercise the library editor in a real host, offline, using its stdin protocol.

Set OCS_BIN to the Open CAD Studio executable and OCS_BUNDLED_PLUGINS_DIR
to the directory containing the unpacked GIS plugin folder. No user
configuration, installed plugins, network service or existing drawing is used.
"""
import csv
import json
import os
import shutil
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path


@contextmanager
def drawing(root, path=None):
    env = dict(os.environ, HOME=str(root), XDG_CONFIG_HOME=str(root), APPDATA=str(root),
               XDG_CACHE_HOME=str(root / "cache"), XDG_DATA_HOME=str(root / "data"),
               OCS_PLUGINS_DIR=str(root / "empty"),
               OCS_BUNDLED_PLUGINS_DIR=str(Path(os.environ["OCS_BUNDLED_PLUGINS_DIR"]).resolve()))
    with subprocess.Popen([os.environ["OCS_BIN"], "--serve"], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, encoding="utf-8", env=env) as process:
        def send(op, allow_error=False, **args):
            print(json.dumps({"op": op, **args}), file=process.stdin, flush=True)
            reply = json.loads(process.stdout.readline())
            assert allow_error or reply.get("ok"), reply
            return reply

        def command(line, name, success=True):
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
                send("run", cmd=current, allow_error=not success)
                current = "GIS_INFRA_CATALOG QUERY=persleiding"
            reply = json.loads(result.read_text(encoding="utf-8"))
            assert reply["ok"] == success, reply
            return (reply.get("data") or {}).get("infra")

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


def exploded_edges(root):
    with drawing(root) as (send, command):
        pipe = command("GIS_INFRA_PLACE ITEM=persleiding-pe75 INSTANCE=main AT=0,0,9 "
                       "LENGTH=10 SLOPE=0 CONFIRM=true", "place")
        send("save", path=str(root / "pipe.dwg"))
        send("select", handles=pipe["handles"][1:])
        send("run", cmd="EXPLODE")
        assert sorted(e["type"] for e in send("query")["entities"]) == ["Line", "Line", "Polyline"]
        command("GIS_QUANTITIES_CSV", "quantities")
        with (root / "pipe_hoeveelheden.csv").open(encoding="utf-8-sig", newline="") as stream:
            row, = csv.DictReader(stream, delimiter=";")
        assert row["Aantal"] == "1" and float(row["Lengte (m)"].replace(",", ".")) == 10, row
        path = root / "pipe.ifc"
        command(f"GIS_IFC BESTAND={path}", "export")
        assert path.read_text(encoding="utf-8").count("=IFCPIPESEGMENT(") == 1
        # A fragment can identify a drawing aid without being replaceable.
        command("GIS_INFRA_UPDATE INSTANCE=main LENGTH=12", "protect", success=False)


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
    shutil.copyfile(Path(__file__).resolve().parents[2] / "examples/infra-bibliotheek/aansluitvoorbeeld.dwg", original)
    with drawing(root, original) as (send, command):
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


if __name__ == "__main__":
    for destination, expected in [("RESEAUX", "N"), ("V-XX-RI-PERSLEIDING-G", "V")]:
        with tempfile.TemporaryDirectory() as work:
            check(Path(work), destination, expected)
    for scenario in (exploded_edges, moved_branch, moved_hatch, separate_networks):
        with tempfile.TemporaryDirectory() as work:
            scenario(Path(work))
            print(scenario.__name__, "passed")
