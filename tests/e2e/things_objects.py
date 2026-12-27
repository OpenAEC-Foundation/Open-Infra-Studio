import csv
import hashlib
import json
import math
import os
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from infra_objects import FIXTURES, drawing
from replay import FORMS, Arcgis, Ogc, Replay, as_if_proven, esri_coordinates, extent, shape_meets


THINGS = Path(__file__).resolve().parents[1] / "data" / "things"
VERSIONS = ["AC1015", "AC1018", "AC1021", "AC1024", "AC1027", "AC1032"]
FOOT = 0.3048
AREAS = {
    "lyon-trees": {"site": "GIS_SITE 4.833777 45.751498 200 200 EPSG:2154", "source": "identifiant"},
    "invented-buildings": {"site": "GIS_SITE -73.987 40.7475 400 400 EPSG:32618", "source": "structure_no", "area": "EPSG:3857", "insunits": 2},
    "invented-sewer-pipes": {"site": "GIS_SITE 115.85774 -31.95253 600 600 EPSG:7850", "source": "id", "area": "EPSG:7844"},
}
PYPROJ = {
    "invented-buildings": {"500150": (1920945.2941098872, 14800341.691040449), "500206": (1920823.1692336882, 14800369.554642325),
                           "500304": (1921082.1810910397, 14800513.038154298)},
    "invented-sewer-pipes": {"P01011": (391848.37074380345, 6463996.975776518), "P01012": (391841.7967891883, 6464020.734420218)},
}
P1 = {
    "trees": ("lyon-trees", "lyon-trees.geojson", 2154, "GIS_SITE 4.87 45.72 600 600 EPSG:2154"),
    "buildings": ("invented-buildings", "invented-buildings.geojson", 32618, "GIS_SITE -73.987 40.7475 2000 2000 EPSG:32618"),
    "pipes": ("invented-sewer-pipes", "invented-pipes.geojson", 7850, "GIS_SITE 115.86 -31.95 1000 1000 EPSG:7850"),
}


def things_on():
    os.environ["OIS_THINGS"] = "1"


def localized(en, nl):
    return nl if os.environ.get("OPENAEC_TAAL", "").strip().lower().startswith("nl") else en


def settings(root, **values):
    folder = root / "OpenCADStudio" / "open-infra"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "settings.json").write_text(json.dumps({"language": "en", "region": "international", **values}))


def inner(e):
    w, h = e[2] - e[0], e[3] - e[1]
    return [e[0] + 0.2 * w, e[1] + 0.2 * h, e[2] - 0.2 * w, e[3] - 0.2 * h]


def area_text(box, crs):
    return ",".join(repr(v) for v in box) + "," + crs


def place(command, form, name="source", area=None, wait=120):
    line = f"GIS_SOURCE FORM={form}" + (f" AREA={area}" if area else "")
    return command(line, name, part="things", wait=wait)


def inspect_things(command, name, extra=""):
    return command(("GIS_THINGS_INSPECT " + extra).strip(), name, part="things")


def what(thing):
    return sorted(f["what"] for f in thing["findings"])


def originals_by_source(report):
    out = {}
    for t in report["things"]:
        origin = (t.get("record") or {}).get("origin")
        if origin and not {"copy", "split", "loose_hole"} & set(what(t)):
            out[origin["source"]] = t
    return out


def copies_of(report, thing):
    return [t for t in report["things"] if any(f.get("from") == thing["id"] for f in t["findings"])]


def handles(thing, ring=None):
    return [p["handle"] for p in thing["parts"] if ring is None or (p["ring"] or {}).get("ring") == ring]


def outcome(report):
    return {(t["id"], tuple(what(t))) for t in report["things"]}


def value(thing, name):
    layers = thing["record"]["properties"].get(name)
    return layers[-1][1] if layers else None


def first_vertex(entity):
    if "center" in entity:
        return entity["center"][:2]
    if "start" in entity:
        return entity["start"][:2]
    points = entity.get("vertices") or entity.get("points")
    assert points, entity
    point = points[0]
    return [point["x"], point["y"]] if isinstance(point, dict) else point[:2]


def all_handles(send):
    return sorted(e["handle"] for e in send("query")["entities"])


def drawn(send, handles):
    return send("query", handles=handles)["entities"]


def served_features(name, source):
    served = json.loads((FORMS / "served" / f"{name}.json").read_text())
    if "lonlat" in served:
        return {str(f["properties"][source]): (f["properties"], f["geometry"]["coordinates"]) for f in served["features"]}
    return {str(f["attributes"][source]): (f["attributes"], esri_coordinates(f["geometry"])) for f in served["features"]}


def kept_by_form(name, attributes):
    form = json.loads((FORMS / f"{name}.json").read_text())
    rules = form.get("filter", []) + [f for layer in form["layers"] for f in layer.get("filter", [])]
    allowed = {"=": lambda v, w: v == w, "!=": lambda v, w: v != w, "in": lambda v, w: v in w}
    return all(allowed[r["op"]](attributes.get(r["field"]), r.get("value")) for r in rules)


def wanted(name, area, box):
    inside = {k: a for k, (a, c) in served_features(name, area["source"]).items() if shape_meets(c, box)}
    kept = {k for k, a in inside.items() if kept_by_form(name, a)}
    return kept, len(inside) - len(kept)


def fields_read(form):
    meaning = form["meaning"]
    named = json.dumps({k: v for k, v in meaning.items() if k != "evidence"})
    return set(re.findall(r'"([^"]+)"', named)) | set(re.findall(r"\{([^{}\"]+)\}", named))


def check_values(name, thing, attributes):
    if name == "lyon-trees":
        assert value(thing, "height") == {"type": "number", "value": float(attributes["hauteurtotale_m"]), "unit": "m"}, thing["record"]
        assert value(thing, "species") == {"type": "text", "value": attributes["essence"]}, thing["record"]
    elif name == "invented-buildings":
        roof = value(thing, "roof_height")
        if attributes["top_above_ground_ft"]:
            assert abs(roof["value"] - attributes["top_above_ground_ft"] * FOOT) < 1e-9, roof
        ground = value(thing, "ground_level")
        assert ground["type"] == "elevation" and abs(ground["value"]["metres"] - attributes["base_elev_ft"] * FOOT) < 1e-9 and ground["value"]["datum"] == 5703, ground
    else:
        assert value(thing, "diameter") == {"type": "unknown", "value": "unproven"}, thing["record"]
        assert value(thing, "system") == {"type": "text", "value": "foul"}, thing["record"]


def sources_in_their_place(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        for name, area in AREAS.items():
            form, _ = replay.recorded(name, root / "forms")
            served = served_features(name, area["source"])
            saved = root / f"{name}.dwg"
            with drawing(root) as (send, command):
                if area.get("insunits"):
                    send("run", cmd=f"INSUNITS {area['insunits']}")
                site = command(area["site"], "site", part=None)["projectlocatie"]
                if "area" in area:
                    box = inner(extent([c for _, c in served.values()]))
                    report = place(command, form, area=area_text(box, area["area"]))
                else:
                    box = [site["x"] - 100, site["y"] - 100, site["x"] + 100, site["y"] + 100]
                    report = place(command, form)
                expected, left_out = wanted(name, area, box)
                assert 0 < len(expected) < len(served), (name, len(expected))
                assert (report["placed"], report["refused"], report["already"]) == (len(expected), 0, 0), {k: report[k] for k in ("placed", "refused", "already")}
                layer, = report["layers"]
                assert layer.get("left_out", 0) == left_out and (left_out == 0 or localized("left out by the form's filter", "weggelaten door het filter van het formulier") in report["says"]), (left_out, layer.get("left_out"))
                assert layer["all_fetched"] and not layer["short"], layer
                print(name, "placed", report["placed"], "of", len(served), "served; unknown:", layer["unknown"], "; standard", report["standard"])
                send("run", cmd="U")
                undone = inspect_things(command, "undone")
                assert (undone["count"], undone["deliveries"], undone["journal"]) == (0, [], []), {k: undone[k] for k in ("count", "deliveries")}
                send("run", cmd="REDO")
                assert inspect_things(command, "redone")["count"] == len(expected)
                send("save", path=str(saved))
            with drawing(root, saved) as (send, command):
                report = inspect_things(command, "reopened", "ORIGINALS=ja")
                assert (report["count"], report["unchanged"], report["checkpoint"]) == (len(expected),) * 3, {k: report[k] for k in ("count", "unchanged", "checkpoint")}
                assert [k for k in report["kinds"]] == [report["things"][0]["kind"]] and len(report["deliveries"]) == 1, report["kinds"]
                things = originals_by_source(report)
                assert set(things) == expected, sorted(set(things) ^ expected)[:5]
                read = fields_read(json.loads(Path(form).read_text())) & {k for attributes, _ in served.values() for k in attributes}
                assert 0 < len(read) < max(len(attributes) for attributes, _ in served.values()), read
                worst = 0.0
                for source, thing in things.items():
                    attributes, coordinates = served[source]
                    kept = thing["originals"]["properties"]
                    assert kept == {k: attributes[k] for k in read}, (source, sorted(set(kept) ^ read), {k: (v, attributes.get(k)) for k, v in kept.items() if v != attributes.get(k)})
                    check_values(name, thing, attributes)
                    if name == "lyon-trees":
                        got = first_vertex(drawn(send, handles(thing)[:1])[0])
                        worst = max(worst, abs(got[0] - coordinates[0]), abs(got[1] - coordinates[1]))
                for source, truth in PYPROJ.get(name, {}).items():
                    got = first_vertex(drawn(send, handles(things[source])[:1])[0])
                    worst = max(worst, abs(got[0] - truth[0]), abs(got[1] - truth[1]))
                assert worst < 0.001, (name, worst)
                if name == "invented-buildings":
                    courtyard = things["500304"]
                    assert sorted((p["ring"] or {}).get("ring") for p in courtyard["parts"]) == ["hole", "outer"], courtyard["parts"]
                    hatch, = drawn(send, courtyard["views"])
                    assert hatch["type"] == "Hatch" and hatch["layer"] == "BUILDING-EXST-HATCH", hatch
                before = all_handles(send)
                again = place(command, form, "again", area=area_text(box, area["area"]) if "area" in area else None)
                assert (again["placed"], again["already"]) == (0, len(expected)), {k: again[k] for k in ("placed", "already")}
                assert all_handles(send) == before, "placing the same source twice draws nothing new"
                copy = json.loads(Path(form).read_text())
                copy["id"] += "-copy"
                copied = Path(form).with_name(f"{name}-copy.json")
                copied.write_text(json.dumps(copy))
                other = place(command, copied, "copy", area=area_text(box, area["area"]) if "area" in area else None)
                assert (other["placed"], other["already"]) == (0, len(expected)), {k: other[k] for k in ("placed", "already", "says")}
                assert all_handles(send) == before, "the same supplier's objects through a form with another id draw nothing new"
                assert len(inspect_things(command, "twice")["deliveries"]) == 1
            print(name, "saved, reopened in a fresh host and placed again: the same", len(expected), "things, worst position", f"{worst * 1000:.4f} mm")
    finally:
        replay.close()


def source_cancelled(root):
    things_on()
    settings(root)
    replay = Replay(cap=5)
    try:
        form, _ = replay.recorded("lyon-trees", root / "forms")
        replay.delay = 0.5
        with drawing(root) as (send, command):
            command("GIS_SITE 4.833777 45.751498 400 400 EPSG:2154", "site", part=None)
            before = all_handles(send)
            result = root / "OpenCADStudio" / "open-infra" / "api" / "slow.json"
            send("run", cmd=f"GIS_SOURCE FORM={form} ID=slow")
            while replay.pages < 2:
                time.sleep(0.05)
            assert command("GIS_SOURCE STOP", "stop", part="things")["stopping"] is True
            stop = time.monotonic() + 60
            while not result.exists():
                assert time.monotonic() < stop, "the cancelled source never answered"
                send("run", cmd="GIS_INFRA_CATALOG QUERY=persleiding", allow_error=True)
            reply = json.loads(result.read_text())
            assert reply["ok"] is False and localized("cancelled", "afgebroken") in reply["message"].lower(), reply
            state = inspect_things(command, "after")
            assert (state["count"], state["deliveries"], state["journal"], state["kinds"]) == (0, [], [], []), state
            assert all_handles(send) == before, "a cancelled source leaves nothing behind"
            replay.delay = 0.0
            assert place(command, form, "after_cancel")["placed"] > 0, "after a cancel the next source runs"
    finally:
        replay.close()
    print("a cancelled source changed nothing; the next one ran")


def switched_off(root):
    things_on()
    settings(root)
    replay = Replay()
    saved = root / "placed.dwg"
    old = FIXTURES / sorted(p.name for p in FIXTURES.glob("*.dwg"))[0]
    try:
        form, _ = replay.recorded("lyon-trees", root / "forms")
        with drawing(root) as (send, command):
            command("GIS_SITE 4.833777 45.751498 200 200 EPSG:2154", "site", part=None)
            placed = place(command, form)["placed"]
            send("save", path=str(saved))
        os.environ["OIS_THINGS"] = "0"
        with drawing(root, saved) as (send, command):
            entities = send("query")["entities"]
            send("run", cmd=f"GIS_SOURCE FORM={form} ID=off", allow_error=True)
            send("run", cmd="GIS_THINGS_INSPECT ID=off_inspect", allow_error=True)
            assert send("query")["entities"] == entities
            answers = [json.loads(p.read_text()) for p in (root / "OpenCADStudio" / "open-infra" / "api").glob("off*.json")]
            assert all(not a["ok"] for a in answers), answers
            send("save", path=str(root / "untouched.dwg"))
        with drawing(root, old) as (send, command):
            plain = send("query")["entities"]
        things_on()
        with drawing(root, old) as (send, command):
            assert send("query")["entities"] == plain, "an old drawing opens unchanged"
            state = inspect_things(command, "old")
            assert (state["count"], state["deliveries"], state["kinds"], state["views"]) == (0, [], [], []), state
            assert send("query")["entities"] == plain
        with drawing(root, root / "untouched.dwg") as (send, command):
            state = inspect_things(command, "back")
            assert (state["count"], state["unchanged"]) == (placed, placed), state["counts"]
    finally:
        replay.close()
    print("switched off: GIS_SOURCE does nothing, a things drawing saves through unchanged, an old drawing opens unchanged")


def p1_forms(replay, root, which):
    out = {}
    for key in which:
        name, file, wkid, site = P1[key]
        form = json.loads((FORMS / f"{name}.json").read_text())
        form.update(technique="arcgis_layer", layers=[{"name": "0"}])
        form.pop("request_crs", None)
        collection = json.loads((THINGS / file).read_text())
        e = extent([f["geometry"]["coordinates"] for f in collection["features"]])
        area = area_text([e[0] - 50, e[1] - 50, e[2] + 50, e[3] + 50], f"EPSG:{wkid}")
        out[key] = (replay.form(form, f"p1-{key}", Arcgis.of(collection, wkid), root / "forms"), site, area)
    return out


def place_p1(command, forms, key):
    form, site, area = forms[key]
    command(site, "site_" + key, part=None)
    return place(command, form, "place_" + key, area=area)


def p1_feature(file, field, value):
    return next(f for f in json.loads((THINGS / file).read_text())["features"] if str(f["properties"][field]) == value)


def along(a, b, t):
    return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]


def xy(p):
    return f"{p[0]!r},{p[1]!r}"


def run_on(send, selection, line):
    if selection is not None:
        send("select", handles=selection)
    reply = send("run", cmd=line)
    assert reply["status"] == "completed", (line, reply)


def trees_edited(send, t):
    tree_copied, tree_moved, tree_erased, tree_scaled, tree_mirrored = (t[s] for s in ("209181", "94141", "107520", "90393", "209157"))
    label, = drawn(send, tree_erased["views"])
    assert label["type"] in ("Text", "MText"), label
    run_on(send, handles(tree_copied), "COPY 0,0 10,0  ")
    run_on(send, handles(tree_moved), "MOVE 0,0 0,5 ")
    run_on(send, handles(tree_scaled), "SCALE " + xy(p1_feature("lyon-trees.geojson", "identifiant", "90393")["geometry"]["coordinates"]) + " 2")
    run_on(send, handles(tree_erased), "ERASE")
    run_on(send, handles(tree_mirrored), "MIRROR 852000,6514300 852000,6514500 N")

    def label_position(e):
        return (e.get("insertion_point") or e["position"])[:2]

    def check(send, after, t2):
        assert what(t2[tree_moved["id"]]) == ["shape_edited"], t2[tree_moved["id"]]
        scaled = next(f for f in t2[tree_scaled["id"]]["findings"] if f["what"] == "bound_edited")
        assert scaled["property"] == "crown_diameter" and scaled["old"] == 4 and abs(scaled["new"] - 8) < 1e-6 and scaled["ask"], scaled
        assert what(t2[tree_scaled["id"]]) == ["bound_edited"], ("a scale about its centre moves nothing", t2[tree_scaled["id"]])
        removed = t2[tree_erased["id"]]
        assert what(removed) == ["removed"] and not removed["parts"] and not removed["views"], removed
        for e in send("query")["entities"]:
            if e["type"] in ("Text", "MText"):
                assert e["handle"] != label["handle"] and math.dist(label_position(e), label_position(label)) > 1e-6, ("erased tree left its label", e)
        copy, = copies_of(after, tree_copied)
        assert what(copy) == ["copy"] and not what(t2[tree_copied["id"]]), (copy, t2[tree_copied["id"]])
        mirrored, = copies_of(after, tree_mirrored)
        assert what(mirrored) == ["copy"], mirrored
    return check, 3


def pipes_edited(send, t):
    trimmed, split = t["P01031"], t["P01041"]
    a, b = p1_feature("invented-pipes.geojson", "id", "P01031")["geometry"]["coordinates"]
    cut_a, cut_b = along(a, b, 0.3), [b[1] - a[1], -(b[0] - a[0])]
    norm = (cut_b[0] ** 2 + cut_b[1] ** 2) ** 0.5
    cut_b = [c / norm * 2 for c in cut_b]
    run_on(send, None, f"LINE {xy([cut_a[0] - cut_b[0], cut_a[1] - cut_b[1]])} {xy([cut_a[0] + cut_b[0], cut_a[1] + cut_b[1]])} ")
    run_on(send, None, f"TRIM  {xy(along(a, b, 0.1))} ")
    a, b = p1_feature("invented-pipes.geojson", "id", "P01041")["geometry"]["coordinates"]
    run_on(send, None, f"BREAK {xy(along(a, b, 0.1))} F {xy(along(a, b, 0.1))} {xy(along(a, b, 0.2))}")

    def check(send, after, t2):
        assert what(t2[trimmed["id"]]) == ["shape_edited"], t2[trimmed["id"]]
        half, = copies_of(after, split)
        assert what(half) == ["split"] and what(t2[split["id"]]) == ["shape_edited"], (half, t2[split["id"]])
    return check, 2


def buildings_edited(send, t):
    courtyard, partial, broken_outer, exploded = (t[s] for s in ("700101", "700102", "700103", "700104"))
    run_on(send, handles(exploded), "EXPLODE")
    run_on(send, handles(courtyard, "hole"), "ERASE")
    run_on(send, handles(partial, "hole"), "COPY 0,0 0,100  ")
    run_on(send, handles(broken_outer, "outer"), "ERASE")

    def check(send, after, t2):
        assert what(t2[exploded["id"]]) == ["exploded"] and {p["entity"] for p in t2[exploded["id"]]["parts"]} == {"line"}, t2[exploded["id"]]
        assert what(t2[courtyard["id"]]) == ["shape_edited"] and len(t2[courtyard["id"]]["parts"]) == 1, t2[courtyard["id"]]
        loose, = copies_of(after, partial)
        assert what(loose) == ["loose_hole"] and not what(t2[partial["id"]]), loose
        assert what(t2[broken_outer["id"]]) == ["invalid_shape"], t2[broken_outer["id"]]
    return check, 3


def things_through_cad_operations(root):
    things_on()
    settings(root)
    replay = Replay()
    untouched, total = 0, 0
    try:
        forms = p1_forms(replay, root, P1)
        for key, edit in (("trees", trees_edited), ("buildings", buildings_edited), ("pipes", pipes_edited)):
            saved = root / f"operations-{key}.dwg"
            with drawing(root) as (send, command):
                place_p1(command, forms, key)
                before = inspect_things(command, "before")
                assert before["count"] == before["unchanged"] == before["checkpoint"] and before["asks"] == 0, {k: before[k] for k in ("count", "unchanged", "asks", "counts")}
                check, touched = edit(send, originals_by_source(before))
                after = inspect_things(command, "after")
                check(send, after, {x["id"]: x for x in after["things"]})
                untouched += len({x["id"] for x in after["things"] if not x["findings"]})
                total += before["count"] - touched
                expected = outcome(after)
                run_on(send, None, "-PURGE A * N")
                send("run", cmd="AUDIT Y", allow_error=True)
                assert outcome(inspect_things(command, "purged")) == expected, "PURGE and AUDIT change no thing"
                send("save", path=str(saved))
                for version in VERSIONS:
                    send("save", path=str(root / f"operations-{key}-{version}.dwg"), target_version=version)
            for version in [None] + VERSIONS:
                path = saved if version is None else root / f"operations-{key}-{version}.dwg"
                with drawing(root, path) as (send, command):
                    reopened = inspect_things(command, "reopened")
                    assert outcome(reopened) == expected, ("the same after saving as", key, version)
                    check(send, reopened, {x["id"]: x for x in reopened["things"]})
        assert untouched == total == 24 + 63 + 149 - 8, (untouched, total)
    finally:
        replay.close()
    print("things through", len(VERSIONS), "DWG versions: every operation read back the same")


def things_undo_redo_journal(root):
    things_on()
    settings(root)
    saved = root / "journal.dwg"
    replay = Replay()

    def label_of(send, thing):
        text, = drawn(send, thing["views"])
        return text.get("value") or text.get("text")

    try:
        forms = p1_forms(replay, root, ("trees",))
        with drawing(root) as (send, command):
            place_p1(command, forms, "trees")
            assert inspect_things(command, "placed")["changes"] == 1
            send("run", cmd="U")
            gone = inspect_things(command, "undone")
            assert (gone["count"], gone["checkpoint"], gone["changes"], gone["deliveries"]) == (0, 0, 0, []), {k: gone[k] for k in ("count", "checkpoint", "changes", "deliveries")}
            send("run", cmd="REDO")
            back = inspect_things(command, "redone", "ORIGINALS=ja")
            assert (back["count"], back["checkpoint"], back["changes"], back["unchanged"]) == (24, 24, 1, 24), {k: back[k] for k in ("count", "checkpoint", "changes")}
            tree = originals_by_source(back)["209181"]
            assert tree["originals"]["properties"]["essence"] == "Pirus calleryana Chanticleer", tree["originals"]
            before = label_of(send, tree)
            edited = command(f"GIS_THINGS_EDIT THING={tree['id']} PROPERTY=species VALUE=Malus LAYER=designed", "edit", part="things")
            assert edited["rev"] == 2 and edited["views"] == 1, edited
            state = inspect_things(command, "edited", f"THING={tree['id']}")
            one, = state["things"]
            assert (one["rev"], state["changes"], label_of(send, tree), what(one)) == (2, 2, "Malus", []), (one, state["counts"])
            assert one["record"]["properties"]["species"] == [["supplied", {"type": "text", "value": "Pirus calleryana Chanticleer"}], ["designed", {"type": "text", "value": "Malus"}]]
            send("run", cmd="U")
            state = inspect_things(command, "edit_undone", f"THING={tree['id']}")
            one, = state["things"]
            assert (one["rev"], state["changes"], label_of(send, tree), what(one)) == (1, 1, before, []), (one["rev"], state["changes"], what(one))
            send("run", cmd="REDO")
            state = inspect_things(command, "edit_redone", f"THING={tree['id']}")
            assert (state["things"][0]["rev"], state["changes"], label_of(send, tree)) == (2, 2, "Malus")
            command(f"GIS_THINGS_EDIT THING={tree['id']} PROPERTY=crown_diameter VALUE=8 LAYER=designed", "crown", part="things")
            circle, = drawn(send, handles(tree))
            assert abs(circle["radius"] - 4) < 1e-9, circle
            send("run", cmd="U")
            circle, = drawn(send, handles(tree))
            assert abs(circle["radius"] - 1.5) < 1e-9, circle
            send("save", path=str(saved))
        with drawing(root, saved) as (send, command):
            state = inspect_things(command, "reopened")
            one = next(x for x in state["things"] if x["id"] == tree["id"])
            assert (one["rev"], state["changes"], state["unchanged"], label_of(send, tree)) == (2, 2, 24, "Malus"), (one["rev"], state["changes"], state["counts"])
            assert [c["cause"]["cause"] for c in state["journal"]] == ["edit", "import"], state["journal"]
    finally:
        replay.close()
    print("undo and redo take back and bring back things, views and journal as one step")


def proef_drawing(root, path):
    def fc(*features):
        return {"type": "FeatureCollection", "features": [{"type": "Feature", "geometry": g, "properties": p} for g, p in features]}

    def shifted(c):
        return [shifted(x) for x in c] if isinstance(c[0], list) else [c[0] + 155000, c[1] + 463000]

    def point(x, y):
        return {"type": "Point", "coordinates": shifted([x, y])}

    def line(*points):
        return {"type": "LineString", "coordinates": shifted(list(points))}

    trees = fc(*[(point(x, 5), {"name": n, "crown_m": c, "height_m": h, "species": s}) for n, x, c, h, s in [
        ("T1", 5, 4, 8, "Tilia cordata"), ("T2", 12, 3, 6, "Acer campestre"), ("T3", 19, 5, 10, "Quercus robur"), ("T4", 26, 2, 4, "Prunus avium")]])
    buildings = fc(
        ({"type": "Polygon", "coordinates": shifted([[[35, 0], [55, 0], [55, 20], [35, 20], [35, 0]], [[40, 5], [40, 15], [50, 15], [50, 5], [40, 5]]])}, {"name": "B1", "height_m": 12}),
        ({"type": "Polygon", "coordinates": shifted([[[60, 0], [70, 0], [70, 10], [60, 10], [60, 0]]])}, {"name": "B2", "height_m": 6}))
    pipes = fc(
        (line([0, 30], [40, 30]), {"name": "P1", "diameter_mm": 300, "material": "PVC"}),
        (line([0, 40], [40, 40]), {"name": "P2", "diameter_mm": 250, "material": "PVC"}),
        (line([45, 30], [55, 36], [65, 30]), {"name": "P3", "diameter_mm": 400, "material": "concrete"}))
    meanings = {
        "vegetation": ("tree", trees, {"height": {"from": "height_m", "unit": "m"}, "crown_diameter": {"from": "crown_m", "unit": "m"}, "species": {"from": "species"}}),
        "buildings": ("building", buildings, {"roof_height": {"from": "height_m", "unit": "m"}}),
        "utilities": ("sewer_pipe", pipes, {"diameter": {"from": "diameter_mm", "unit": "mm"}, "material": {"from": "material", "map": {"PVC": "pvc", "concrete": "concrete"}}}),
    }
    settings(root, language="nl", region="NL")
    replay = Replay()
    try:
        with drawing(root) as (send, command):
            command("GIS_SITE RD 155000 463000 200 200 RELATIEF Proef", "site", part=None)
            for key, (kind, collection, properties) in meanings.items():
                form = as_if_proven({"form": 1, "id": f"proef-{key}", "revision": 1, "name": {"en": key}, "provider": "test", "subject": key, "attribution": "test", "use_answered_by": "the tester",
                        "technique": "arcgis_layer", "url": "", "layers": [{"name": "0"}], "delivery": "objects",
                        "meaning": {"kind": kind, "identifier": ["name"], "properties": properties}})
                placed = place(command, replay.form(form, f"proef-{key}", Arcgis.of(collection, 28992), root / "forms"), key)
                assert placed["placed"] == len(collection["features"]) and placed["standard"] == "nlcs", placed
            send("run", cmd="-LAYER M L ")
            send("run", cmd="LINE 20,25 20,35 ")
            send("run", cmd="TEXT 20.5,34 1 0 L")
            report = inspect_things(command, "placed")
            assert (report["count"], report["unchanged"]) == (9, 9), report["counts"]
            send("save", path=str(path), target_version="AC1032")
    finally:
        replay.close()
    return {t["id"]: t["record"]["origin"]["source"] for t in report["things"]}


def proef_steps_in_open_cad_studio(root, original, back):
    with drawing(root, original) as (send, command):
        t = originals_by_source(inspect_things(command, "steps"))
        send("run", cmd="AUDIT N", allow_error=True)
        for name, line in [("T1", "COPY 0,0 10,0  "), ("T2", "MOVE 0,0 0,5 "), ("T4", "SCALE 26,5 2"), ("T3", "ERASE")]:
            send("select", handles=handles(t[name]))
            assert send("run", cmd=line)["status"] == "completed", line
        assert send("run", cmd="TRIM  10,30 ")["status"] == "completed"
        assert send("run", cmd="BREAK 15,40 F 20,40 20,40")["status"] == "completed"
        for name, ring, line in [("B2", None, "EXPLODE"), ("B1", "hole", "ERASE")]:
            send("select", handles=handles(t[name], ring))
            assert send("run", cmd=line)["status"] == "completed", line
        send("wblock", protocol=1, request_id="wb", document_id=send("query")["document_id"], path=str(back / "wblock.dwg"), handles=handles(t["B1"]))
        send("run", cmd="-PURGE A * N")
        send("save", path=str(back / "after-2018.dwg"), target_version="AC1032")
        send("save", path=str(back / "after-2010.dwg"), target_version="AC1024")
        send("run", cmd="AUDIT N", allow_error=True)
        send("select", handles=handles(t["T1"]))
        copied = send("run", cmd="COPYCLIP", allow_error=True)
        svg_error = (r'GUI runtime required for Action::Clipboard(Write { content: Text("'
                     r'<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" ')
        if not copied.get("ok") and copied.get("error", "").startswith(svg_error):
            print("COPYCLIP under --serve cannot write SVG to the system clipboard. Checking the CAD clipboard via PASTEORIG.")
        else:
            assert copied.get("ok") and copied["status"] == "completed", copied
        send("new")
        assert not all_handles(send), "paste target must be empty"
        assert send("run", cmd="PASTEORIG")["status"] == "completed"
        send("save", path=str(back / "paste.dwg"))


PROEF = {
    "after-2018.dwg": {("T1", ()), ("T1", ("copy",)), ("T2", ("shape_edited",)), ("T3", ("removed",)), ("T4", ("bound_edited",)),
                       ("P1", ("shape_edited",)), ("P2", ("shape_edited",)), ("P2", ("split",)), ("P3", ()), ("B1", ("shape_edited",)), ("B2", ("exploded",))},
    "wblock.dwg": {("B1", ("arrived", "shape_edited"))},
    "paste.dwg": {("T1", ("arrived",))},
}
PROEF["after-2010.dwg"] = PROEF["after-2018.dwg"]


def things_autocad_proef(root):
    things_on()
    if os.environ.get("AUTOCAD_PROEF"):
        back = Path(os.environ["AUTOCAD_PROEF"]).resolve()
        with drawing(root, back / "ois-autocad.dwg") as (send, command):
            names = {t["id"]: t["record"]["origin"]["source"] for t in inspect_things(command, "sent")["things"]}
    else:
        back = root / "back"
        back.mkdir()
        names = proef_drawing(root, root / "ois-autocad.dwg")
        proef_steps_in_open_cad_studio(root, root / "ois-autocad.dwg", back)
    differences = {}
    for file, expected in PROEF.items():
        with drawing(root, back / file) as (send, command):
            report = inspect_things(command, file.split(".")[0])
            found = {((t["record"] or {}).get("origin", {}).get("source") or names.get(t["id"], "?"), tuple(what(t))) for t in report["things"]}
            if file == "after-2018.dwg":
                scaled = next(f for t in report["things"] for f in t["findings"] if f["what"] == "bound_edited")
                assert (scaled["old"], scaled["new"]) == (2, 4), scaled
            if file == "paste.dwg":
                pasted, = report["things"]
                assert what(pasted) == ["arrived"] and pasted["findings"][0]["originals_here"] is False, pasted
                circle, = drawn(send, handles(pasted))
                assert math.dist(circle["center"][:2], [5, 5]) < 1e-6 and abs(circle["radius"] - 2) < 1e-6, circle
        if found != expected:
            differences[file] = {"missing": sorted(expected - found), "unexpected": sorted(found - expected)}
        print(file, "read back:", sorted(found))
    assert not differences, differences
    print("ois-autocad.dwg: every step read back as section 2.2 says")

SENTINELS = (-99.9, -99.89999)
LAMP_POST = {
    "kind": "lamp_post", "revision": 1, "name": {"en": "Lamp post", "nl": "Lantaarnpaal"}, "shape": "point",
    "properties": {
        "height": {"name": {"en": "mast height", "nl": "masthoogte"}, "quantity": "length"},
        "mast_diameter": {"name": {"en": "mast diameter", "nl": "mastdiameter"}, "quantity": "length"},
        "lamp": {"name": {"en": "lamp", "nl": "lamp"}, "type": "term", "terms": ["led", "sodium"],
                 "names": {"en": {"led": "LED", "sodium": "sodium"}, "nl": {"led": "LED", "sodium": "natrium"}}},
    },
    "plan": [{"recipe": "label", "text": "{lamp}"}],
    "section": {"recipe": "point_vertical", "top": "height", "size": "mast_diameter"},
    "count": [{"rule": "count", "by": ["status", "lamp"]}],
}

VALIDATE = Path(__file__).resolve().parents[1] / "ifc_validate.py"
MASS = {
    "kind": "building_mass", "revision": 1, "name": {"en": "Building mass", "nl": "Bouwmassa"}, "shape": "area",
    "properties": {"ground_level": {"quantity": "elevation"}, "roof_height": {"quantity": "length"},
                   "roof_level": {"quantity": "elevation", "sum_of": ["ground_level", "roof_height"]}},
    "plan": [{"recipe": "hatch"}],
    "section": {"recipe": "area_extrusion", "bottom": "ground_level", "top": "roof_level"},
    "count": [{"rule": "count"}],
    "ifc": {"class": "IfcBuildingElementProxy", "predefined": "USERDEFINED", "body": "area_extrusion", "pset": "OpenInfra_BuildingMass"},
}
EDITS = {"lyon-trees": ("height", "7"), "invented-buildings": ("roof_height", "30"), "invented-sewer-pipes": ("diameter", "0.3")}


def ifc_things(path):
    listed = path.with_suffix(".things.json")
    run = subprocess.run([os.environ.get("IFC_PYTHON", sys.executable), str(VALIDATE), str(path), "--things", str(listed)], capture_output=True, text=True)
    assert run.returncode == 0, run.stdout[-3000:] + run.stderr[-2000:]
    return {(t["source"]["Form"], str(t["source"]["SourceId"])): t for t in json.loads(listed.read_text())}, run.stdout


def height(thing):
    return thing["body"]["top"] - thing["body"]["bottom"]


def in_bytes(data, words):
    low = data.lower()
    return sorted(w for w in words if w.lower().encode() in low or w.lower().encode("utf-16-le") in low)


def people_in_copy(root, copy, prop, val):
    sender = os.environ.get("USER", "")
    os.environ["USER"] = "recipient"
    try:
        with drawing(root, copy) as (send, command):
            one = inspect_things(command, "copy_one")["things"][0]
            command(f"GIS_THINGS_EDIT THING={one['id']} PROPERTY={prop} VALUE={val} LAYER=corrected", "copy_edit", part="things")
            return inspect_things(command, "copy_people")["journal"][0]["person"]
    finally:
        os.environ["USER"] = sender


def buildings_extra(replay, root, command, form, area):
    mass = json.loads(form.read_text())
    mass.update(id="invented-building-masses")
    mass["meaning"]["kind"] = "building_mass"
    folder = root / "mass"
    (folder / "kinds").mkdir(parents=True, exist_ok=True)
    (folder / "kinds" / "building_mass@1.json").write_text(json.dumps(MASS))
    (folder / "invented-building-masses.json").write_text(json.dumps(mass))
    placed = place(command, folder / "invented-building-masses.json", "mass", area=area)["placed"]
    samples = json.loads((FORMS / "samples" / "invented-buildings.json").read_text())
    tall = {"features": [f for f in samples["features"] if f["properties"]["structure_no"] == 900101]}
    sample = dict(json.loads(form.read_text()), id="invented-buildings-sample")
    e = extent([f["geometry"]["coordinates"] for f in tall["features"]])
    path = replay.form(sample, "buildings-sample", Arcgis.of(tall, 4326), root / "forms")
    return placed + place(command, path, "sample", area=area_text([e[0] - 0.001, e[1] - 0.001, e[2] + 0.001, e[3] + 0.001], "EPSG:4326"))["placed"]


def check_ifc(name, first, again, count):
    assert len(first) == count, (name, len(first), count)
    assert {k: t["guid"] for k, t in first.items()} == {k: t["guid"] for k, t in again.items()}, "GlobalIds after save-as"
    if name == "lyon-trees":
        assert {(t["class"], t["predefined"]) for t in first.values()} == {("IfcGeographicElement", "VEGETATION")}
        tree = first[("lyon-trees@1009", next(s for f, s in first if f == "lyon-trees@1009"))]
        assert "body" not in tree and "OpenInfra_Tree" in tree["psets"], tree
    elif name == "invented-buildings":
        tall = first[("invented-buildings-sample@2001", "900101")]
        assert tall["class"] == "IfcBuilding" and abs(height(tall) - 125.60) < 0.005, (tall["class"], tall.get("body"))
        courtyard = first[("invented-buildings@1001", "500304")]
        assert courtyard["body"]["voids"] >= 1, courtyard["body"]
        mass = first[("invented-building-masses@1001", "500304")]
        assert (mass["class"], mass["predefined"], mass["object_type"]) == ("IfcBuildingElementProxy", "USERDEFINED", "Building mass"), mass
        assert "OpenInfra_BuildingMass" in mass["psets"] and abs(mass["body"]["volume"] - courtyard["body"]["volume"]) < 1e-3, (mass["psets"], mass["body"], courtyard["body"])
        print("invented buildings: 900101 is", round(height(tall), 3), "m tall; 500304 has", courtyard["body"]["voids"], "courtyard(s); building_mass from JSON alone:", mass["class"], mass["object_type"])
    else:
        assert {(t["class"], t["predefined"]) for t in first.values()} == {("IfcPipeSegment", "RIGIDSEGMENT")}
        assert any("body" in t for t in first.values()) and any("body" not in t for t in first.values()), "pipes with and without both inverts"
        deepest = min(t["body"]["bottom"] for t in first.values() if "body" in t)
        assert deepest > -10, ("a sentinel invert of -99.9 is no depth", deepest)
        assert all({tuple(p) for p in t["plan"]} == {("Axis", "Plan", 2)} for t in first.values() if "body" not in t), "a pipe without invert keeps its axis in plan, not at 0 m"


def things_to_ifc_and_issue(root):
    things_on()
    settings(root)
    replay = Replay()
    watched = [os.environ.get("USER", ""), str(root)]
    try:
        for name, area in AREAS.items():
            form, served = replay.recorded(name, root / "forms", proven=True)
            saved, saved_as = root / f"{name}.dwg", root / f"{name}-as.dwg"
            with drawing(root) as (send, command):
                if area.get("insunits"):
                    send("run", cmd=f"INSUNITS {area['insunits']}")
                command(area["site"], "site", part=None)
                box = area_text(inner(extent([c for _, c in served_features(name, area["source"]).values()])), area["area"]) if "area" in area else None
                count = place(command, form, area=box)["placed"]
                if name == "invented-buildings":
                    count += buildings_extra(replay, root, command, form, box)
                command(f"GIS_IFC BESTAND={root / (name + '.ifc')}", "ifc", part=None, wait=120)
                send("save", path=str(saved))
                send("save", path=str(saved_as))
            with drawing(root, saved_as) as (send, command):
                command(f"GIS_IFC BESTAND={root / (name + '-as.ifc')}", "ifc_as", part=None, wait=120)
            first, log = ifc_things(root / f"{name}.ifc")
            again, _ = ifc_things(root / f"{name}-as.ifc")
            check_ifc(name, first, again, count)
            print(name, "IFC:", " ".join(line for line in log.splitlines() if line.startswith(("schema and", "bodies", "products"))))

            prop, val = EDITS[name]
            with drawing(root, saved) as (send, command):
                before = inspect_things(command, "before")
                one = before["things"][0]
                command(f"GIS_THINGS_EDIT THING={one['id']} PROPERTY={prop} VALUE={val} LAYER=corrected", "edit", part="things")
                before = inspect_things(command, "before")
                shapes, own = send("query")["entities"], saved.read_bytes()
                issued = command("GIS_ISSUE RECIPIENT=Gemeente", "issue", part="issue", wait=120)
                assert saved.read_bytes() == own, "issuing leaves the sender's own file as it was"
                after = inspect_things(command, "after")
                send("save", path=str(saved))
                assert send("query")["entities"] == shapes, "issuing draws nothing in the sender's drawing"
                for k in ("count", "checkpoint", "unchanged", "changes", "kinds"):
                    assert after[k] == before[k], (k, after[k], before[k])
                assert sorted(after["deliveries"], key=str) == sorted(before["deliveries"], key=str) and all(v["frozen"] for v in after["views"]), after["views"]
            copy = Path(issued["file"])
            data = copy.read_bytes()
            assert issued["sha256"] == hashlib.sha256(data).hexdigest() and issued["history"] == "none" and not issued["people"], issued
            assert not in_bytes(data, watched), in_bytes(data, watched)
            withheld = {d["name"]: d["why"] for d in issued["deliveries"] if not d["originals"]}
            with drawing(root, copy) as (send, command):
                back = inspect_things(command, "copy", "ORIGINALS=ja")
                assert (back["count"], back["unchanged"], back["changes"], back["journal"]) == (before["count"], before["count"], 0, []), {k: back[k] for k in ("count", "unchanged", "changes")}
                assert all(v["frozen"] for v in back["views"]) and len(back["deliveries"]) == len(before["deliveries"])
                kept = {t["record"]["origin"]["form"] for t in back["things"] if t.get("originals")}
                assert kept == {t["record"]["origin"]["form"] for t in before["things"]} and not withheld, (kept, withheld)
            assert people_in_copy(root, copy, prop, val) == 1, "the recipient is the first name in a copy without names"
            with drawing(root, saved) as (send, command):
                reopened = inspect_things(command, "sender")
                assert (reopened["count"], reopened["changes"]) == (before["count"], before["changes"])
            print(name, "issued:", copy.name, f"{len(data)} bytes", "originals withheld:", withheld or "none", "; read back with", back["count"], "living things, no history")

        with drawing(root, root / "lyon-trees.dwg") as (send, command):
            trees = inspect_things(command, "tree")
            tree = trees["things"][0]
            label = lambda: (drawn(send, tree["views"])[0].get("value") or drawn(send, tree["views"])[0].get("text"))
            fixed = label()
            command(f"GIS_THINGS_EDIT THING={tree['id']} PROPERTY=species VALUE=Malus LAYER=designed", "species", part="things")
            assert label() == fixed, "a fixed label waits for a new revision"
            revised = command("GIS_ISSUE NEW_REVISION", "revision", part="issue")
            assert revised["views"] >= 1 and label() == "Malus", (revised, label())
            second = command("GIS_ISSUE RECIPIENT=Gemeente HISTORY=since PEOPLE=keep IFC=yes", "second", part="issue", wait=120)
            ifc = Path(second["ifc"]["file"])
            assert second["ifc"]["sha256"] == hashlib.sha256(ifc.read_bytes()).hexdigest() and len(ifc_things(ifc)[0]) == trees["count"], second["ifc"]
            assert (second["issue"], second["changes"], second["people"]) == (2, 1, True), second
            assert people_in_copy(root, Path(second["file"]), "height", "8") == 2, "names kept on request come along"
            leak = root / "leak.dwg"
            command(f"GIS_THINGS_EDIT THING={tree['id']} PROPERTY=species VALUE={root}/notes.txt LAYER=designed", "path", part="things")
            command(f"GIS_ISSUE RECIPIENT=Gemeente FILE={leak}", "refused", success=False, part=None, wait=120)
            refused = json.loads((root / "OpenCADStudio" / "open-infra" / "api" / "refused.json").read_text())["message"]
            assert not leak.exists() and str(root) in refused, refused
            print("refused:", refused)
        print("a fixed label waits for NEW_REVISION; the second issue carries one change; a copy holding a local folder is refused")
    finally:
        replay.close()


def points(entity):
    if "start" in entity:
        return [entity["start"][:2], entity["end"][:2]]
    return [[p["x"], p["y"]] if isinstance(p, dict) else p[:2] for p in entity.get("vertices") or entity.get("points")]


def path_length(path):
    return sum(math.dist(a, b) for a, b in zip(path, path[1:]))


def shoelace(ring):
    return abs(sum(p[0] * q[1] - q[0] * p[1] for p, q in zip(ring, ring[1:] + ring[:1]))) / 2


def crossings(line, path):
    (p, q), out, walked, total = line, [], 0.0, path_length(path)
    for a, b in zip(path, path[1:]):
        d = (q[0] - p[0]) * (b[1] - a[1]) - (q[1] - p[1]) * (b[0] - a[0])
        if abs(d) > 1e-12:
            t = ((a[0] - p[0]) * (b[1] - a[1]) - (a[1] - p[1]) * (b[0] - a[0])) / d
            u = ((a[0] - p[0]) * (q[1] - p[1]) - (a[1] - p[1]) * (q[0] - p[0])) / d
            if 0 <= t <= 1 and 0 <= u <= 1:
                out.append((t * math.dist(p, q), (walked + u * math.dist(a, b)) / total))
        walked += math.dist(a, b)
    return out


def scanline(y, x0, x1, rings):
    xs = sorted(a[0] + (y - a[1]) * (b[0] - a[0]) / (b[1] - a[1]) for ring in rings for a, b in zip(ring, ring[1:] + ring[:1]) if (a[1] > y) != (b[1] > y))
    pairs = [(max(a, x0) - x0, min(b, x1) - x0) for a, b in zip(xs[::2], xs[1::2])]
    return [list(p) for p in pairs if p[1] > p[0]]


def texts(send):
    return [e.get("value") or e.get("text") or "" for e in send("query")["entities"] if e["type"] in ("Text", "MText")]


def by_source(section):
    drawn_ = {}
    for d in section["drawn"]:
        drawn_.setdefault(d["source"], []).append(d["measured"])
    return drawn_, {l["source"]: l for l in section["listed"]}


def rows_of(report, kind):
    return [r for r in report["rows"] if r["kind"].split("@")[0] == kind]


def same_groups(rows, groups):
    got = sorted(sorted(r["sources"]) for r in rows)
    assert got == sorted(sorted(g) for g in groups.values()), (len(got), len(groups))


def lamp_posts(replay, root, cx, cy):
    folder = root / "forms"
    (folder / "kinds").mkdir(parents=True, exist_ok=True)
    (folder / "kinds" / "lamp_post@1.json").write_text(json.dumps(LAMP_POST))
    lights = [("L1", -20.0, 0.0, 8.0, 200, "LED", "in service"), ("L2", 25.0, 1.0, None, 150, "SHP", "in service"), ("L3", 10.0, 12.0, 6.0, 150, "LED", "planned")]
    collection = {"type": "FeatureCollection", "features": [
        {"type": "Feature", "geometry": {"type": "Point", "coordinates": [cx + dx, cy + dy]},
         "properties": {"mast": m, "hoogte": h, "diam_mm": d, "lampe": lamp, "etat": state}} for m, dx, dy, h, d, lamp, state in lights]}
    form = as_if_proven({"form": 1, "id": "street-lights", "revision": 1, "name": {"en": "Street lights"}, "subject": "utilities", "attribution": "made for this test", "use_answered_by": "the tester",
            "technique": "arcgis_layer", "url": "", "layers": [{"name": "0"}], "delivery": "objects",
            "meaning": {"kind": "lamp_post", "identifier": ["mast"], "status": {"field": "etat", "map": {"in service": "existing", "planned": "planned"}},
                        "properties": {"height": {"from": "hoogte", "unit": "m"}, "mast_diameter": {"from": "diam_mm", "unit": "mm"},
                                       "lamp": {"from": "lampe", "map": {"LED": "led", "SHP": "sodium"}}}}})
    e = extent([f["geometry"]["coordinates"] for f in collection["features"]])
    return replay.form(form, "street-lights", Arcgis.of(collection, 2154), folder), area_text([e[0] - 5, e[1] - 5, e[2] + 5, e[3] + 5], "EPSG:2154")


def labelled(send):
    return sum(t.endswith("(9 m)") for t in texts(send))


def lyon_section_and_quantities(root, replay):
    form, _ = replay.recorded("lyon-trees", root / "forms")
    served = served_features("lyon-trees", "identifiant")
    saved = root / "lyon-views.dwg"
    with drawing(root) as (send, command):
        command(AREAS["lyon-trees"]["site"], "site", part=None)
        place(command, form)
        trees = originals_by_source(inspect_things(command, "trees"))
        at = {s: drawn(send, handles(t))[0]["center"][:2] for s, t in trees.items()}
        six = min(s for s in trees if served[s][0]["hauteurtotale_m"] == 6)
        cx, cy = at[six]
        lights, area = lamp_posts(replay, root, cx, cy)
        assert place(command, lights, "lights", area=area)["placed"] == 3
        line = [[cx - 40, cy], [cx + 40, cy]]
        before = len(send("query")["entities"])
        section = command(f"GIS_THINGS_SECTION LINE={xy(line[0])};{xy(line[1])} WIDTH=6", "section", part="things")
        assert (section["name"], section["relative"], section["datum"]) == ("A", True, None), section["datum"]
        made = len(send("query")["entities"])
        assert made == before + len(section["entities"])
        send("run", cmd="U")
        assert len(send("query")["entities"]) == before, "undo takes the whole section back"
        send("run", cmd="REDO")
        assert len(send("query")["entities"]) == made
        got, listed = by_source(section)
        reach = {s: max(3.0, ((value(t, "crown_diameter") or {}).get("value") or 0) / 2) for s, t in trees.items()}
        near = {s for s, (x, y) in at.items() if abs(y - cy) <= reach[s] and abs(x - cx) <= 40}
        tall = {s for s in near if (served[s][0]["hauteurtotale_m"] or 0) > 0}
        assert set(got) - {"L1"} == tall and set(listed) - {"L2"} == near - tall, (sorted(set(got) ^ tall), sorted(set(listed) ^ (near - tall)))
        for s in tall:
            m, = got[s]
            attributes = served[s][0]
            assert (m["top"], m["base"]) == (attributes["hauteurtotale_m"], 0.0) and abs(m["d"] - (at[s][0] - line[0][0])) < 1e-6, (s, m)
            assert (m.get("crown") or 0) == (attributes["diametrecouronne_m"] or 0), (s, m)
        assert got[six][0]["top"] == 6, got[six]
        light, = got["L1"]
        assert (light["top"], abs(light["d"] - 20) < 1e-6) == (8.0, True), light
        assert localized("mast height", "masthoogte") in listed["L2"]["reason"] and not listed["L2"]["drawn"], listed["L2"]
        print("lyon: section A through", len(near), "trees and the new lamp_post kind:", len(tall), "trees drawn,", len(near - tall), "listed; the 6 m tree", six, "stands 6 m")
        quantities = command("GIS_THINGS_QUANTITIES", "quantities", part="things")
        tree_rows = rows_of(quantities, "tree")
        groups = {}
        for s in trees:
            groups.setdefault(served[s][0]["essence"] or None, set()).add(s)
        same_groups(tree_rows, groups)
        assert all(r["amount"] == len(r["sources"]) for r in tree_rows) and sum(r["amount"] for r in tree_rows) == len(trees)
        light_rows = {tuple(r["by"]): r["sources"] for r in rows_of(quantities, "lamp_post")}
        existing, planned, sodium = localized(("existing", "planned", "sodium"), ("bestaand", "nieuw", "natrium"))
        assert light_rows == {(existing, "LED"): ["L1"], (existing, sodium): ["L2"], (planned, "LED"): ["L3"]}, light_rows
        with open(quantities["csv"], newline="", encoding="utf-8") as f:
            table = list(csv.reader(f, delimiter=localized(",", ";")))
        header = localized(["Kind", "Description", "Quantity", "Unit", "Things"], ["Soort", "Omschrijving", "Hoeveelheid", "Eenheid", "Objecten"])
        assert table[0] == header and len(table) == len(quantities["rows"]) + 1, table[:2]
        for row, r in zip(table[1:], quantities["rows"]):
            assert (float(row[2]), sorted(row[4].split())) == (r["amount"], sorted(r["sources"])), (row, r["amount"])
        print("lyon: quantities count", len(trees), "trees in", len(tree_rows), "rows by species, and the street lights by lamp; the CSV says the same")
        tree = trees[six]
        edited = command(f"GIS_THINGS_EDIT THING={tree['id']} PROPERTY=height VALUE=9 LAYER=designed", "edit", part="things")
        again, = [f for f in edited["followed"] if f.get("name") == "A"]
        assert by_source(again)[0][six][0]["top"] == 9, again["drawn"]
        assert labelled(send) == 1
        send("run", cmd="U")
        assert labelled(send) == 0 and value(inspect_things(command, "undone", f"THING={tree['id']}")["things"][0], "height")["value"] == 6
        send("run", cmd="REDO")
        assert labelled(send) == 1
        command("GIS_THINGS_VIEW VIEW=A FROZEN=yes", "freeze", part="things")
        edited = command(f"GIS_THINGS_EDIT THING={tree['id']} PROPERTY=height VALUE=12 LAYER=designed", "edit12", part="things")
        assert not [f for f in edited["followed"] if f.get("name") == "A"] and labelled(send) == 1, ("a frozen section was redrawn", [f.get("name") for f in edited["followed"]], [t for t in texts(send) if t.endswith(" m)")])
        send("save", path=str(saved))
    with drawing(root, saved) as (send, command):
        assert labelled(send) == 1 and not any(t.endswith("(12 m)") for t in texts(send))
        command("GIS_THINGS_VIEW VIEW=A", "redraw", success=False, part=None)
        thawed = command("GIS_THINGS_VIEW VIEW=A FROZEN=no", "thaw", part="things")
        assert by_source(thawed["redrawn"][0])[0][six][0]["top"] == 12 and any(t.endswith("(12 m)") for t in texts(send))
    print("lyon: an edit redraws the section in the same undo step; frozen, it stays as it was through save and reopen")


def buildings_section_and_quantities(root, replay):
    form, _ = replay.recorded("invented-buildings", root / "forms")
    served = served_features("invented-buildings", "structure_no")
    with drawing(root) as (send, command):
        send("run", cmd="INSUNITS 2")
        command(AREAS["invented-buildings"]["site"], "site", part=None)
        place(command, form)
        buildings = originals_by_source(inspect_things(command, "buildings"))
        rings = {s: [points(e) for e in drawn(send, handles(t))] for s, t in buildings.items()}
        outer, = [points(e) for e in drawn(send, handles(buildings["500304"], "outer"))]
        cx, cy = sum(p[0] for p in outer) / len(outer), sum(p[1] for p in outer) / len(outer)
        line = [[cx - 200, cy], [cx + 200, cy]]
        cut = ";".join(xy([v * FOOT for v in p]) for p in line)
        section = command(f"GIS_THINGS_SECTION LINE={cut}", "section", part="things")
        assert (section["datum"], section["relative"], section["unit_factor"]) == ("EPSG:5703", False, 1 / FOOT), section
        got, listed = by_source(section)
        expected = {s: spans for s in buildings if (spans := scanline(cy, line[0][0], line[1][0], rings[s]))}
        assert set(got) == set(expected) and not listed, (sorted(got), sorted(expected), listed)
        for s, spans in expected.items():
            m, = got[s]
            attributes = served[s][0]
            base, roof = attributes["base_elev_ft"] * FOOT, attributes["top_above_ground_ft"] * FOOT
            assert all(abs(a - b) < 1e-6 for p, q in zip(m["spans"], spans) for a, b in zip(p, q)) and len(m["spans"]) == len(spans), (s, m["spans"], spans)
            assert abs(m["base"] - base) < 1e-9 and abs(m["top"] - base - roof) < 1e-9 and not m["open"], (s, m)
        assert len(expected["500304"]) == 2, "the courtyard of 500304 is a gap in its section"
        other = command(f"GIS_THINGS_SECTION LINE={cut} DATUM=EPSG:5709", "nap", part="things")
        assert not other["drawn"] and {l["source"] for l in other["listed"]} == set(expected) and all("NAVD88" in l["reason"] for l in other["listed"]), other["listed"][:2]
        print("invented buildings: section A crosses", len(expected), "buildings, 500304 in two parts around its courtyard; in NAP all", len(expected), "are listed, none drawn")
        quantities = command("GIS_THINGS_QUANTITIES", "quantities", part="things")
        count, area = rows_of(quantities, "building")
        assert (count["rule"], count["amount"], area["rule"]) == ("count", len(buildings), "area"), (count["rule"], area["rule"])
        drawn_area = sum(shoelace(r) * (1 if (p["ring"] or {}).get("ring", "outer") == "outer" else -1)
                         for t in buildings.values() for p in t["parts"] for r in [points(drawn(send, [p["handle"]])[0])]) * FOOT ** 2
        supplier = sum(a["Shape__Area"] * math.cos(math.atan(math.sinh(c[0][0][1] / 6378137))) ** 2 for a, c in (served[s] for s in buildings))
        assert abs(area["amount"] - drawn_area) < 1e-6 * drawn_area and abs(area["amount"] / supplier - 1) < 0.005, (area["amount"], drawn_area, supplier)
        print(f"invented buildings: {len(buildings)} buildings, {area['amount']:.1f} m² without courtyards; by hand from the drawing {drawn_area:.1f} m², from the supplier's Shape__Area {supplier:.1f} m²")


def building_samples_in_section(root, replay):
    form = json.loads((FORMS / "invented-buildings.json").read_text())
    collection = json.loads((FORMS / "samples" / "invented-buildings.json").read_text())
    path = replay.form(form, "buildings-samples", Arcgis.of(collection, 4326), root / "forms")
    with drawing(root) as (send, command):
        command("GIS_SITE -73.987 40.7475 2000 2000 EPSG:32618", "site", part=None)
        e = extent([f["geometry"]["coordinates"] for f in collection["features"]])
        place(command, path, area=area_text([e[0] - 0.001, e[1] - 0.001, e[2] + 0.001, e[3] + 0.001], "EPSG:4326"))
        buildings = originals_by_source(inspect_things(command, "samples"))
        out = {}
        for name, source in (("tall", "900101"), ("open", "900303")):
            ring, = [points(e) for e in drawn(send, handles(buildings[source], "outer"))]
            cx, cy = sum(p[0] for p in ring) / len(ring), sum(p[1] for p in ring) / len(ring)
            out[name] = command(f"GIS_THINGS_SECTION LINE={xy([cx - 40, cy])};{xy([cx + 40, cy])}", name, part="things")
        m, = by_source(out["tall"])[0]["900101"]
        assert abs(m["base"] - 53 * FOOT) < 1e-9 and round(m["top"] - m["base"], 2) == 125.60, m
        m, = by_source(out["open"])[0]["900303"]
        note = by_source(out["open"])[1]["900303"]
        assert m["open"] and note["drawn"] and note["reason"] == localized("Roof height above ground unknown", "Dakhoogte boven maaiveld onbekend") and localized("height unknown", "hoogte onbekend") in texts(send) and any(note["reason"] in t for t in texts(send)), (m, note)
    print("invented building samples: 900101 from ground to 125.60 m above it; 900303 without a roof height drawn open and said so")


def wa_section_and_quantities(root, replay):
    form_path, _ = replay.recorded("invented-sewer-pipes", root / "forms", proven=True)
    form = json.loads((FORMS / "invented-sewer-pipes.json").read_text())["meaning"]
    served = served_features("invented-sewer-pipes", "id")
    with drawing(root) as (send, command):
        command(AREAS["invented-sewer-pipes"]["site"], "site", part=None)
        place(command, form_path)
        pipes = originals_by_source(inspect_things(command, "pipes"))
        paths = {}
        for s, t in pipes.items():
            part, = drawn(send, handles(t))
            paths[s] = points(part)
        unknown = lambda s: any(served[s][0][f] is None or served[s][0][f] in SENTINELS for f in ("invert_level_upstream", "invert_level_downstream"))
        best = None
        for s, path in sorted(paths.items()):
            a, b = path[0], path[-1]
            m = [(a[0] + b[0]) / 2, (a[1] + b[1]) / 2]
            for k in range(12):
                u = [math.cos(math.pi * k / 12), math.sin(math.pi * k / 12)]
                line = [[m[0] - 40 * u[0], m[1] - 40 * u[1]], [m[0] + 40 * u[0], m[1] + 40 * u[1]]]
                hits = [(o, c) for o, p in paths.items() for c in crossings(line, p)]
                score = (any(unknown(o) for o, _ in hits), len(hits))
                if best is None or score > best[0]:
                    best = (score, line, hits)
        _, line, hits = best
        section = command(f"GIS_THINGS_SECTION LINE={xy(line[0])};{xy(line[1])}", "section", part="things")
        got, listed = by_source(section)
        assert section["datum"] == "EPSG:5711"
        for s, (d, along) in hits:
            attributes = served[s][0]
            if unknown(s):
                assert s in listed and listed[s]["reason"].startswith(localized("Invert level", "Binnenonderkant")) and s not in got, (s, listed.get(s))
                continue
            a, b, size = attributes["invert_level_upstream"], attributes["invert_level_downstream"], float(attributes["size_height"]) / 1000
            m = min(got[s], key=lambda m: abs(m["d"] - d))
            invert = a + (b - a) * along
            assert abs(m["d"] - d) < 1e-6 and abs(m["invert"] - invert) < 1e-6 and abs(m["centre"] - invert - size / 2) < 1e-6, (s, m, d, along, invert)
        assert sum(len(v) for v in got.values()) + len(listed) == len(hits), (len(hits), got, listed)
        print("pipes: section A crosses", len(hits), "pipes:", sum(len(v) for v in got.values()), "drawn at the interpolated invert + d/2,", len(listed), "with an unknown invert listed")
        quantities = command("GIS_THINGS_QUANTITIES", "quantities", part="things")
        rows = rows_of(quantities, "sewer_pipe")
        status = form["status"]["map"]
        materials = form["properties"]["material"]["map"]
        groups = {}
        for s in pipes:
            a = served[s][0]
            groups.setdefault((a["size_height"], materials.get(a["pipe_material"]), status.get(a["status"])), set()).add(s)
        same_groups(rows, groups)
        for r in rows:
            assert abs(r["amount"] - sum(path_length(paths[s]) for s in r["sources"])) < 1e-6, r["description"]
        total = sum(r["amount"] for r in rows)
        supplier = sum(served[s][0]["length"] for s in pipes)
        assert abs(total / supplier - 1) < 0.01, (total, supplier)
        print(f"pipes: {len(pipes)} pipes in {len(rows)} rows by diameter, material and status, {total:.1f} m; by hand {sum(path_length(p) for p in paths.values()):.1f} m, supplier's length field {supplier:.1f} m")


def sections_and_quantities(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        for check in (lyon_section_and_quantities, buildings_section_and_quantities, building_samples_in_section, wa_section_and_quantities):
            folder = root / check.__name__
            folder.mkdir()
            settings(folder)
            check(folder, replay)
    finally:
        replay.close()


def sloping(root, corners, z):
    points = "".join(f'<P id="{i}">{y!r} {x!r} {z(x, y)!r}</P>' for i, (x, y) in enumerate(corners, 1))
    path = root / "terrain.xml"
    path.write_text(f"""<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
      <Units><Metric linearUnit="meter"/></Units><CoordinateSystem verticalDatum="NGF-IGN69"/>
      <Surfaces><Surface name="Terrain Lyon" state="existing"><Definition surfType="TIN">
      <Pnts>{points}</Pnts><Faces><F>1 2 3</F><F>1 3 4</F></Faces></Definition></Surface></Surfaces></LandXML>""", encoding="utf-8")
    return path


def message(root, name):
    return json.loads((root / "OpenCADStudio" / "open-infra" / "api" / (name + ".json")).read_text(encoding="utf-8"))["message"]


def things_on_the_ground(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        form, _ = replay.recorded("lyon-trees", root / "forms")
        served = served_features("lyon-trees", "identifiant")
        bare, grounded = root / "bare.ifc", root / "grounded.ifc"
        with drawing(root) as (send, command):
            site = command(AREAS["lyon-trees"]["site"], "site", part=None)["projectlocatie"]
            shift = (0.0, 0.0) if site["absoluut"] else (site["x"], site["y"])
            place(command, form)
            trees = originals_by_source(inspect_things(command, "trees"))
            at = {s: drawn(send, handles(t))[0]["center"][:2] for s, t in trees.items()}
            command(f"GIS_IFC BESTAND={bare}", "bare", part=None, wait=120)
            without = message(root, "bare")
            xs, ys = [p[0] for p in at.values()], [p[1] for p in at.values()]
            x0, y0 = min(xs) - 30, min(ys) - 30
            level = lambda x, y: 170.0 + 0.02 * (x - x0) + 0.01 * (y - y0)
            corners = [(x0, y0), (max(xs) + 30, y0), (max(xs) + 30, max(ys) + 30), (x0, max(ys) + 30)]
            command(f"CIV_LANDXML {sloping(root, [(x + shift[0], y + shift[1]) for x, y in corners], lambda x, y: level(x - shift[0], y - shift[1]))}", "ground", part=None)
            six = min(s for s in trees if served[s][0]["hauteurtotale_m"] == 6)
            cx, cy = at[six]
            line = [[cx - 40, cy], [cx + 40, cy]]
            section = command(f"GIS_THINGS_SECTION LINE={xy(line[0])};{xy(line[1])} WIDTH=6", "section", part="things")
            command(f"GIS_IFC BESTAND={grounded}", "grounded", part=None, wait=120)
            with_ground = message(root, "grounded")
        assert section["datum"] == "EPSG:5720" and not section["relative"] and section["ground"], {k: section[k] for k in ("datum", "relative", "ground")}
        for d, z in (p for run in section["ground"]["runs"] for p in run):
            assert abs(z - level(line[0][0] + d, cy)) < 1e-6, (d, z, level(line[0][0] + d, cy))
        got, _ = by_source(section)
        near = {s for s, (x, y) in at.items() if abs(y - cy) <= 3 and abs(x - cx) <= 40 and (served[s][0]["hauteurtotale_m"] or 0) > 0}
        assert near and near <= set(got), (near, set(got))
        for s in near:
            m, = got[s]
            foot = level(*at[s])
            assert m["on_ground"] and abs(m["base"] - foot) < 1e-6 and abs(m["top"] - (foot + served[s][0]["hauteurtotale_m"])) < 1e-6, (s, m, foot)
        print(f"lyon: on a sloping ground in NGF-IGN69 the section draws the ground line and {len(near)} trees standing on it; the 6 m tree {six} from {level(*at[six]):.3f} to {level(*at[six]) + 6:.3f} m")
        before, _ = ifc_things(bare)
        assert all("body" not in t for t in before.values()) and len(before) == len(trees), "no ground, no body"
        assert {tuple(p) for t in before.values() for p in t["plan"]} <= {("FootPrint", "Plan", 2), ("Reference", "Plan", 2)}, "a plan shape only in plan, never at a height of 0"
        assert localized("would give it a 3D body", "zou een 3D-lichaam geven") in without and localized("existing ground surface", "een bestaand maaiveld") in without, without
        for (f, s), t in before.items():
            tall, crown = served[s][0]["hauteurtotale_m"], served[s][0]["diametrecouronne_m"]
            if tall and crown:
                bottom = 0.0 if t["values"].get("trunk_diameter") else tall - min(crown, 0.7 * tall)
                assert t["source"].get("BaseLevel") is None and abs(t["type_body"]["bottom"] - bottom) < 1e-3 and abs(t["type_body"]["top"] - tall) < 1e-3, (s, tall, t.get("type_body"))
        assert localized("its shape above its foot is in its type", "de vorm boven de voet staat in het type") in without, without
        print("without ground:", without[without.index(". ") + 2:])
        after, log = ifc_things(grounded)
        bodies = 0
        for (f, s), t in after.items():
            tall, crown = served[s][0]["hauteurtotale_m"], served[s][0]["diametrecouronne_m"]
            base = t["source"].get("BaseLevel")
            if tall and crown:
                bodies += 1
                assert abs(base - level(*at[s])) < 1e-6 and abs(t["body"]["top"] - (base + tall)) < 1e-3, (s, base, t["body"], level(*at[s]))
        assert bodies > 0 and "body" in after[("lyon-trees@1009", six)], bodies
        print(f"lyon IFC with the ground: {bodies} of {len(after)} trees have a body standing on it, top at ground + height;", " ".join(line for line in log.splitlines() if line.startswith("bodies")))
        print("with ground:", with_ground)
    finally:
        replay.close()


def names_in_sight(root):
    things_on()
    settings(root)
    replay = Replay()
    sender = os.environ.get("USER", "")
    os.environ["USER"] = "gailleton"
    try:
        form = dict(json.loads((FORMS / "lyon-trees.json").read_text()), id="lyon-trees-open")
        served = json.loads((FORMS / "served" / "lyon-trees.json").read_text())
        path = replay.form(form, "lyon-open", Ogc(served, form["request_crs"]), root / "forms")
        saved = root / "names.dwg"
        with drawing(root) as (send, command):
            command(AREAS["lyon-trees"]["site"], "site", part=None)
            placed = place(command, path)
            streets = {s for _, (p, _) in served_features("lyon-trees", "identifiant").items() for s in [p["nomvoie"]]}
            before = all_handles(send)
            command("GIS_SHEET", "sheet", part=None, wait=60)
            sheet = drawn(send, [h for h in all_handles(send) if h not in before])
            drawn_by = next(e for e in sheet if e.get("value") == "Open Infra")
            send("select", handles=[drawn_by["handle"]])
            send("run", cmd="ERASE")
            doc = send("query")["document_id"]
            x, y = first_vertex({"points": [drawn_by.get("insertion_point") or drawn_by.get("position")]})
            send("entities_create", protocol=1, document_id=doc, request_id="drawn-by",
                 entities=[{"type": "Text", "value": "C. Gailleton", "position": [x, y], "height": drawn_by.get("height", 2.5), "layer": drawn_by["layer"]}])
            send("entities_create", protocol=1, document_id=doc, request_id="street",
                 entities=[{"type": "Text", "value": "Quai Docteur Gailleton", "position": [x, y - 40], "height": 2.5, "layer": "0"}])
            send("save", path=str(saved))
            told = command("GIS_ISSUE PREVIEW", "preview", part="issue")
            issued = command("GIS_ISSUE RECIPIENT=Gemeente", "issue", part="issue", wait=120)
        print("told before issuing:", told["shown"])
        print("went along:", issued["shown"])
        places = " ".join(issued["shown"].get("gailleton", {}))
        assert "C. Gailleton" in places and "Quai Docteur Gailleton" in places, issued["shown"]
        assert "QUAI DOCTEUR GAILLETON" in streets and "nomvoie" in places, (streets, issued["shown"])
        assert told["shown"].keys() == issued["shown"].keys(), (told["shown"], issued["shown"])
        copy = Path(issued["file"])
        with drawing(root, copy) as (send, command):
            assert inspect_things(command, "copy")["unchanged"] == placed["placed"]
            texts = {e.get("value") for e in drawn(send, all_handles(send))}
            assert {"C. Gailleton", "Quai Docteur Gailleton"} <= texts, texts
        with drawing(root, saved) as (send, command):
            doc = send("query")["document_id"]
            street = next(e["handle"] for e in drawn(send, all_handles(send)) if e.get("value") == "Quai Docteur Gailleton")
            send("xdata_set", protocol=1, document_id=doc, request_id="survey", handles=[street], app="SURVEY", data=[{"code": 1000, "value": "checked_by=gailleton"}])
            leak = root / "hidden.dwg"
            command(f"GIS_ISSUE RECIPIENT=Gemeente FILE={leak}", "hidden", success=False, part=None, wait=120)
            refused = json.loads((root / "OpenCADStudio" / "open-infra" / "api" / "hidden.json").read_text())["message"]
            assert not leak.exists() and "gailleton" in refused and street.upper() in refused.upper(), refused
        print("refused:", refused)
    finally:
        os.environ["USER"] = sender
        replay.close()


SCENARIOS = (sources_in_their_place, source_cancelled, switched_off, things_through_cad_operations, things_undo_redo_journal, things_autocad_proef, things_to_ifc_and_issue, names_in_sight, sections_and_quantities, things_on_the_ground)


if __name__ == "__main__":
    wanted_names = set(sys.argv[1:])
    known = {s.__name__ for s in SCENARIOS}
    if wanted_names - known:
        print("available:", ", ".join(sorted(known)))
        sys.exit(2)
    failed = []
    for scenario in SCENARIOS:
        if wanted_names and scenario.__name__ not in wanted_names:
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
