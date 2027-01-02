import copy
import json
import math
import shutil
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from infra_objects import FIXTURES, drawing, fields
from replay import made_here
from things_objects import (AREAS, FORMS, Arcgis, Ogc, Replay, as_if_proven, all_handles, area_text, by_source, drawn, extent, handles, ifc_things, inner, localized,
                            inspect_things, originals_by_source, path_length, place, points, rows_of, run_on, served_features, settings, things_on, value, xy)


def promised(form, **meaning):
    form = copy.deepcopy(form)
    form["meaning"].update(meaning)
    form["meaning"].setdefault("evidence", {}).update({claim: {"says": "made for this test", "at": "layer"} for claim in meaning})
    return form


def snapshot(send, command):
    report = inspect_things(command, "snap")
    entities = sorted((json.dumps(e, sort_keys=True) for e in drawn(send, all_handles(send))))
    return {"things": sorted(json.dumps({k: t[k] for k in ("id", "rev", "record", "findings")}, sort_keys=True) for t in report["things"]),
            "entities": entities, "journal": len(report["journal"]), "deliveries": sorted(json.dumps(d, sort_keys=True) for d in report["deliveries"])}


def differs(a, b):
    for k in a:
        if a[k] != b[k]:
            if isinstance(a[k], list):
                only_a = [x for x in a[k] if x not in b[k]][:2]
                only_b = [x for x in b[k] if x not in a[k]][:2]
                return f"{k}: {len(a[k])} vs {len(b[k])}; before {only_a}; after {only_b}"
            return f"{k}: {a[k]} vs {b[k]}"
    return None


def lyon_v2(served, picks, d_new):
    v2 = copy.deepcopy(served)
    by_ident = {str(f["properties"]["identifiant"]): f for f in v2["features"]}
    a, b, c, e, f, g, i, j = (by_ident[picks[k]] for k in "abcefgij")
    if "k" in picks:
        k = by_ident[picks["k"]]
        k["geometry"]["coordinates"] = [k["geometry"]["coordinates"][0] + 1.0, k["geometry"]["coordinates"][1]]
        lon, la = v2["lonlat"][k["id"]]
        v2["lonlat"][k["id"]] = [lon + 1.0 / (111320 * math.cos(math.radians(45.75))), la]
    i["properties"]["essence"] = "Celtis australis"
    j["properties"]["hauteurtotale_m"] = j["properties"]["hauteurtotale_m"] + 4
    a["properties"]["hauteurtotale_m"] = a["properties"]["hauteurtotale_m"] + 3
    f["properties"]["hauteurtotale_m"] = f["properties"]["hauteurtotale_m"] + 2
    lat = math.radians(45.75)
    b["geometry"]["coordinates"] = [b["geometry"]["coordinates"][0] + 1.5, b["geometry"]["coordinates"][1]]
    lon, la = v2["lonlat"][b["id"]]
    v2["lonlat"][b["id"]] = [lon + 1.5 / (111320 * math.cos(lat)), la]
    e["properties"].update(genre="Souche", codegenre=1)
    v2["features"] = [x for x in v2["features"] if x not in (c, g)]
    new = copy.deepcopy(a)
    new["id"] = "abr_arbres_alignement.abrarbre.999999"
    new["properties"]["identifiant"] = 999999
    new["properties"]["hauteurtotale_m"] = 11
    new["geometry"]["coordinates"] = [a["geometry"]["coordinates"][0] + d_new[0], a["geometry"]["coordinates"][1] + d_new[1]]
    lon, la = v2["lonlat"][a["id"]]
    v2["lonlat"][new["id"]] = [lon + d_new[0] / (111320 * math.cos(lat)), la + d_new[1] / 111320]
    v2["features"].append(new)
    return v2


def center(send, thing):
    return drawn(send, handles(thing))[0]["center"][:2]


def rotated(ring, k):
    open_ = ring[:-1]
    open_ = open_[k:] + open_[:k]
    return open_ + [open_[0]]


def ifcx_content(send, handle):
    return json.loads("".join(fields(send, handle, "IFCX")))


def noted_by_another_program(send, handle, note):
    content = ifcx_content(send, handle)
    content["attributes"]["another::program::note"] = note
    words = json.dumps(content, ensure_ascii=False)
    pieces = [{"code": 1000, "value": words[i:i + 200]} for i in range(0, len(words), 200)]
    send("xdata_set", protocol=1, document_id=send("query")["document_id"], request_id="note", handles=[handle], app="IFCX", data=pieces)


def lyon_updated_from_the_source(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        recorded = json.loads((FORMS / "lyon-trees.json").read_text())
        served = json.loads((FORMS / "served" / "lyon-trees.json").read_text())
        form = promised(recorded, identity="stable_across_deliveries", complete="yes")
        path = replay.form(form, "lyon", Ogc(served, form["request_crs"]), root / "forms")
        saved = root / "lyon.dwg"
        with drawing(root) as (send, command):
            command(AREAS["lyon-trees"]["site"], "site", part=None)
            placed = place(command, path)
            trees = originals_by_source(inspect_things(command, "trees"))
            tall = sorted(s for s, t in trees.items() if (value(t, "height") or {}).get("type") == "number")
            picks = dict(zip("abcefghijk", tall[:10]))
            a, f, g, h = (trees[picks[k]] for k in "afgh")
            ha = value(a, "height")["value"]
            hf = value(f, "height")["value"]
            command(f"GIS_THINGS_EDIT THING={a['id']} PROPERTY=height VALUE=14 LAYER=corrected", "edit_a", part="things")
            command(f"GIS_THINGS_EDIT THING={f['id']} PROPERTY=height VALUE={hf + 2:g} LAYER=corrected", "edit_f", part="things")
            command(f"GIS_THINGS_EDIT THING={g['id']} PROPERTY=species VALUE=Quercus LAYER=designed", "edit_g", part="things")
            command(f"GIS_THINGS_EDIT THING={h['id']} PROPERTY=species VALUE=Tilia LAYER=corrected", "edit_h", part="things")
            send("select", handles=handles(h))
            send("run", cmd="ERASE")
            b_before = center(send, trees[picks["b"]])
            run_on(send, handles(trees[picks["k"]]), "MOVE 0,0 0,3 ")
            k_by_hand = center(send, trees[picks["k"]])
            label_b, = [e for e in drawn(send, trees[picks["b"]]["views"]) if e["layer"].startswith("TREE")]
            i_label, = drawn(send, trees[picks["i"]]["views"])
            run_on(send, [i_label["handle"]], "MOVE 0,0 5,5 ")
            i_label, = drawn(send, trees[picks["i"]]["views"])
            jx, jy = center(send, trees[picks["j"]])
            hj = value(trees[picks["j"]], "height")["value"]
            line = f"LINE={xy([jx - 12, jy])};{xy([jx + 12, jy])} WIDTH=2"
            live = command(f"GIS_THINGS_SECTION {line}", "section_a", part="things")
            frozen = command(f"GIS_THINGS_SECTION {line}", "section_b", part="things")
            command(f"GIS_THINGS_VIEW VIEW={frozen['name']} FROZEN=yes", "freeze", part="things")
            assert by_source(live)[0][picks["j"]][0]["top"] == hj
            frozen_before = drawn(send, frozen["entities"])
            command("GIS_THINGS_QUANTITIES", "quantities", part="things")
            shape_b, = handles(trees[picks["b"]])
            noted_by_another_program(send, shape_b, "root damage")
            replay.sources["lyon"] = Ogc(lyon_v2(served, picks, (4.0, 3.0)), form["request_crs"])
            before = snapshot(send, command)
            looked = command("GIS_UPDATE", "look", part="things", wait=120)
            print(looked["says"])
            assert not (d := differs(before, snapshot(send, command))), ("looking changes nothing", d)
            assert (looked["new"], looked["changed"], looked["gone"], looked["own"]) == (1, 6, 2, 4), {k: looked[k] for k in ("new", "changed", "gone", "own")}
            items = {i["source"]: i for g_ in looked["forms"] for i in g_["items"]}
            assert items[picks["e"]]["what"] == "left_out" and items[picks["h"]]["what"] == "erased", items
            assert items[picks["b"]]["moved"] == {"how": "by", "metres": items[picks["b"]]["moved"]["metres"]} and abs(items[picks["b"]]["moved"]["metres"] - 1.5) < 0.002, items[picks["b"]]
            conflict, = items[picks["a"]]["conflicts"]
            assert conflict["needed"] and "14" in conflict["says"], conflict
            moved_by_hand, = items[picks["k"]]["conflicts"]
            assert moved_by_hand["property"] == "shape" and items[picks["k"]]["own"], items[picks["k"]]
            loose, = items[picks["f"]]["conflicts"]
            assert not loose["needed"], loose
            took = command("GIS_UPDATE TAKE=alle LET_GO=ja", "take", part="things", wait=120)
            print(took["says"])
            assert (took["new"], took["changed"], took["gone"], took["asked"]) == (1, 6, 1, 1), took
            assert center(send, trees[picks["b"]]) != b_before and ifcx_content(send, shape_b)["attributes"].get("another::program::note") == "root damage", "a tree that moves keeps the note of another program"
            followed = {v.get("name"): v for v in took["followed"]}
            assert by_source(followed[live["name"]])[0][picks["j"]][0]["top"] == hj + 4, followed[live["name"]].get("drawn")
            frozen_after = drawn(send, frozen["entities"])
            key = lambda e: json.dumps(e, sort_keys=True)
            assert frozen["name"] not in followed and sorted(map(key, frozen_after)) == sorted(map(key, frozen_before)), ("a frozen section stays as it was", frozen["name"], len(frozen_before), len(frozen_after), [e for e in frozen_before if e not in frozen_after][:3], [e for e in frozen_after if e not in frozen_before][:3])
            sources = {s for r in rows_of(followed["quantities"] if "quantities" in followed else next(v for v in took["followed"] if "rows" in v), "tree") for s in r["sources"]}
            assert "999999" in sources and picks["c"] not in sources and picks["g"] in sources, sorted(sources)[:5]
            after = snapshot(send, command)
            send("run", cmd="U")
            undone = snapshot(send, command)
            assert not (d := differs(before, undone)), d
            send("run", cmd="REDO")
            assert not (d := differs(after, snapshot(send, command))), d
            now = originals_by_source(inspect_things(command, "now"))
            layers = lambda t: {l: v["value"] for l, v in t["record"]["properties"]["height"]}
            assert layers(now[picks["a"]]) == {"supplied": ha + 3, "corrected": 14}, layers(now[picks["a"]])
            assert layers(now[picks["f"]]) == {"supplied": hf + 2}, layers(now[picks["f"]])
            assert picks["c"] not in now and picks["g"] in now and "999999" in now, sorted(now)[:5]
            moved = center(send, now[picks["b"]])
            label_b_now, = [e for e in drawn(send, now[picks["b"]]["views"]) if e["layer"].startswith("TREE")]
            pos = lambda e: (e.get("insertion_point") or e.get("position"))[:2]
            assert abs(pos(label_b_now)[0] - pos(label_b)[0] - 1.5) < 0.002, ("an unmoved label follows its tree", pos(label_b), pos(label_b_now))
            i_now, = [e for e in drawn(send, now[picks["i"]]["views"]) if e["layer"].startswith("TREE")]
            assert i_now["value"] == "Celtis australis" and pos(i_now) == pos(i_label), ("a label moved by hand keeps its place and gets the new text", i_label, i_now)
            assert abs(moved[0] - b_before[0] - 1.5) < 0.002 and abs(moved[1] - b_before[1]) < 0.002, (b_before, moved)
            assert center(send, now[picks["k"]]) == k_by_hand and "shape_edited" in [f_["what"] for f_ in now[picks["k"]]["findings"]], ("a tree moved by hand stays where the person put it, and the question stays", now[picks["k"]]["findings"])
            assert now[picks["a"]]["id"] == a["id"] and now[picks["b"]]["rev"] > trees[picks["b"]]["rev"]
            changes = command("GIS_CHANGES", "changes", part="things")
            gone_q = next(q for q in changes["questions"] if q["question"] == "gone")
            assert any(code == "redraw" for code, _ in gone_q["answers"]), gone_q["answers"]
            back = command(f"GIS_CHANGES QUESTION=gone ANSWER=redraw THING={h['id']}", "redraw", part="things")
            again = originals_by_source(inspect_things(command, "again"))[picks["h"]]
            plan_labels = [e for e in drawn(send, again["views"]) if e["layer"].startswith("TREE")]
            assert [e["value"] for e in plan_labels] == ["Tilia"], plan_labels
            assert again["id"] == h["id"] and {l: v["value"] for l, v in again["record"]["properties"]["species"]}["corrected"] == "Tilia", again["record"]
            shown = command(f"GIS_THING THING={a['id']}", "show", part="things")
            assert [h_["says"].split(": ")[-1] for h_ in shown["history"]][0] == localized("placed from the source", "geplaatst uit de bron"), shown["history"]
            send("save", path=str(saved))
            final = snapshot(send, command)
        with drawing(root, saved) as (send, command):
            reopened = inspect_things(command, "reopened")
            assert (reopened["count"], reopened["unchanged"]) == (len(now) + 1, len(now)), ("the question about the tree moved by hand stays open", {k: reopened[k] for k in ("count", "unchanged")})
            assert snapshot(send, command)["things"] == final["things"]
            again = command("GIS_UPDATE", "again", part="things", wait=120)
            assert (again["new"], again["changed"]) == (0, 0) and again["gone"] == 1, again
            redrawn = command(f"GIS_THINGS_VIEW VIEW={live['name']}", "redraw_a", part="things")["redrawn"][0]
            assert by_source(redrawn)[0][picks["j"]][0]["top"] == hj + 4, "the section drawn again from the reopened drawing says the same"
            rows = command("GIS_THINGS_QUANTITIES", "quantities_again", part="things")
            counted = {s_ for r in rows_of(rows, "tree") for s_ in r["sources"]}
            assert "999999" in counted and picks["c"] not in counted and len(counted) == reopened["count"], (len(counted), reopened["count"])
            command(f"GIS_IFC BESTAND={root / 'lyon.ifc'}", "ifc", part=None, wait=120)
        ifc, _ = ifc_things(root / "lyon.ifc")
        sources = {s for f_, s in ifc}
        assert "999999" in sources and picks["c"] not in sources and picks["h"] in sources and len(ifc) == reopened["count"], (len(ifc), reopened["count"])
        v = lambda s_: ifc[("lyon-trees@1009", s_)]["values"]
        assert (v(picks["a"])["height"], v(picks["j"])["height"], v(picks["i"])["species"], v("999999")["height"], v(picks["h"])["species"]) == (14, hj + 4, "Celtis australis", 11, "Tilia"), [v(picks[k]) for k in "aj"]
        print("lyon: plan, section, quantities and IFC agree after reopening")
    finally:
        replay.close()


def buildings_updated_from_the_source(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        area = AREAS["invented-buildings"]
        recorded = json.loads((FORMS / "invented-buildings.json").read_text())
        served = json.loads((FORMS / "served" / "invented-buildings.json").read_text())
        form = promised(recorded, identity="stable_across_deliveries", complete="yes")
        path = replay.form(form, "buildings", Arcgis(served["layer"], served["features"]), root / "forms")
        box = inner(extent([c for _, c in served_features("invented-buildings", "structure_no").values()]))
        saved = root / "buildings.dwg"
        with drawing(root) as (send, command):
            send("run", cmd=f"INSUNITS {area['insunits']}")
            command(area["site"], "site", part=None)
            placed = place(command, path, area=area_text(box, area["area"]))
            buildings = originals_by_source(inspect_things(command, "buildings"))
            ids = sorted(s for s in buildings if s != "500304")
            outline, gone, unreadable = ids[0], ids[1], ids[2]
            v2 = copy.deepcopy(served)
            by = {str(f["attributes"]["structure_no"]): f for f in v2["features"]}
            ring = by[outline]["geometry"]["rings"][0]
            ring[1] = [ring[1][0] + 3.0, ring[1][1] + 2.0]
            flat = by[unreadable]["geometry"]["rings"][0]
            x0, x1 = max(min(p[0] for p in flat), box[0]), min(max(p[0] for p in flat), box[2])
            y0 = min(max(sum(p[1] for p in flat) / len(flat), box[1]), box[3])
            by[unreadable]["geometry"]["rings"] = [[[x0, y0], [(x0 + x1) / 2, y0], [x1, y0], [x0, y0]]]
            court = by["500304"]["geometry"]["rings"]
            by["500304"]["geometry"]["rings"] = [rotated(court[0], 5), rotated(court[1], 2)]
            v2["features"] = [f for f in v2["features"] if f is not by[gone]]
            replay.sources["buildings"] = Arcgis(v2["layer"], v2["features"])
            before = snapshot(send, command)
            looked = command("GIS_UPDATE", "look", part="things", wait=120)
            print(looked["says"])
            items = {i["source"]: i for g_ in looked["forms"] for i in g_["items"]}
            assert (looked["new"], looked["changed"], looked["gone"]) == (0, 1, 1), looked["says"]
            assert items[outline]["moved"]["how"] == "reshaped" and "500304" not in items and unreadable not in items, items
            assert any(unreadable in n for n in looked["notes"]), ("a building still delivered with an unreadable outline is not gone", looked["notes"])
            took = command("GIS_UPDATE TAKE=alle", "take", part="things", wait=120)
            print(took["says"])
            after = snapshot(send, command)
            send("run", cmd="U")
            assert not (d := differs(before, snapshot(send, command))), d
            send("run", cmd="REDO")
            assert not differs(after, snapshot(send, command))
            now = originals_by_source(inspect_things(command, "now"))
            assert gone not in now and outline in now and "500304" in now and unreadable in now
            assert sorted((p["ring"] or {}).get("ring") for p in now["500304"]["parts"]) == ["hole", "outer"]
            send("save", path=str(saved))
            final = snapshot(send, command)
        with drawing(root, saved) as (send, command):
            assert snapshot(send, command)["things"] == final["things"]
            command(f"GIS_IFC BESTAND={root / 'buildings.ifc'}", "ifc", part=None, wait=120)
            ifc, _ = ifc_things(root / "buildings.ifc")
            sources = {s_ for _, s_ in ifc}
            assert gone not in sources and outline in sources and "500304" in sources and unreadable in sources and len(ifc) == placed["placed"] - 1, len(ifc)
            assert ifc[("invented-buildings@1001", "500304")]["body"]["voids"] >= 1
            replay.sources["buildings"] = Arcgis(v2["layer"], v2["features"][1:])
            capped = json.loads(path.read_text())
            capped["limits"] = {**capped.get("limits", {}), "max_objects": 10}
            made_here(capped, root / "capped" / "buildings.json", root)
            short = command(f"GIS_UPDATE FORM={root / 'capped' / 'buildings.json'}", "short", part="things", wait=120)
            print("incomplete answer:", short["says"])
            assert short["gone"] == 0 and any(localized("not complete", "niet compleet") in n for n in short["notes"]), short["notes"]
            by[unreadable]["attributes"]["top_above_ground_ft"] = 0
            replay.sources["buildings"] = Arcgis(v2["layer"], v2["features"])
            filtered = json.loads(path.read_text())
            filtered["layers"] = [{"name": "0", "filter": [{"field": "top_above_ground_ft", "op": ">", "value": 1}]}]
            made_here(filtered, root / "filtered" / "buildings.json", root)
            low = command(f"GIS_UPDATE FORM={root / 'filtered' / 'buildings.json'}", "filtered", part="things", wait=120)
            assert low["gone"] == 0, ("a building still delivered, outside the filter and unreadable, is not gone", low["says"])
    finally:
        replay.close()


def pipes_updated_without_lasting_identifiers(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        area = AREAS["invented-sewer-pipes"]
        recorded = as_if_proven(json.loads((FORMS / "invented-sewer-pipes.json").read_text()))
        served = json.loads((FORMS / "served" / "invented-sewer-pipes.json").read_text())
        path = replay.form(recorded, "pipes", Arcgis(served["layer"], served["features"]), root / "forms")
        box = inner(extent([c for _, c in served_features("invented-sewer-pipes", "id").values()]))
        saved = root / "pipes.dwg"
        with drawing(root) as (send, command):
            command(area["site"], "site", part=None)
            placed = place(command, path, area=area_text(box, area["area"]))
            pipes = originals_by_source(inspect_things(command, "pipes"))
            attrs = {s: a for s, (a, _) in served_features("invented-sewer-pipes", "id").items()}
            sentinel = sorted(s for s in pipes if attrs[s]["invert_level_upstream"] in (-99.9, -99.89999))[0]
            mine = sorted(s for s in pipes if attrs[s]["size_height"] == "225" and s != sentinel)[0]
            gone = sorted(s for s in pipes if s not in (sentinel, mine))[0]
            command(f"GIS_THINGS_EDIT THING={pipes[mine]['id']} PROPERTY=diameter VALUE=0.3 LAYER=corrected", "edit", part="things")
            v2 = copy.deepcopy(served)
            by = {f["attributes"]["id"]: f for f in v2["features"]}
            by[sentinel]["attributes"]["invert_level_upstream"] = 1.23
            by[mine]["attributes"]["size_height"] = "150"
            v2["features"] = [f for f in v2["features"] if f is not by[gone]]
            replay.sources["pipes"] = Arcgis(v2["layer"], v2["features"])
            looked = command("GIS_UPDATE", "look", part="things", wait=120)
            print(looked["says"])
            items = {i["source"]: i for g_ in looked["forms"] for i in g_["items"]}
            assert (looked["new"], looked["changed"], looked["gone"]) == (0, 2, 0), looked["says"]
            conflict, = items[mine]["conflicts"]
            assert conflict["needed"] and all(d in conflict["says"] for d in localized(("0.15", "0.3"), ("0,15", "0,3"))), conflict
            took = command("GIS_UPDATE TAKE=alle", "take", part="things", wait=120)
            print(took["says"])
            now = originals_by_source(inspect_things(command, "now"))
            got = {l: v["value"] for l, v in now[sentinel]["record"]["properties"]["invert_start"]}["supplied"]
            assert abs(got["metres"] - 1.23) < 1e-9, got
            d = {l: v["value"] for l, v in now[mine]["record"]["properties"]["diameter"]}
            assert d == {"supplied": 0.15, "corrected": 0.3}, d
            send("save", path=str(saved))
        with drawing(root, saved) as (send, command):
            again = command("GIS_UPDATE", "again", part="things", wait=120)
            assert (again["new"], again["changed"], again["gone"]) == (0, 0, 0)
            command(f"GIS_IFC BESTAND={root / 'pipes.ifc'}", "ifc", part=None, wait=120)
        ifc, _ = ifc_things(root / "pipes.ifc")
        values = {s_: t["values"] for (_, s_), t in ifc.items()}
        assert abs(values[sentinel]["invert_start"] - 1.23) < 1e-9 and values[mine]["diameter"] == 0.3 and gone in values, (values[sentinel], values[mine])
    finally:
        replay.close()


def overlapping_deliveries_updated_once(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        recorded = json.loads((FORMS / "lyon-trees.json").read_text())
        served = json.loads((FORMS / "served" / "lyon-trees.json").read_text())
        form = promised(recorded, identity="stable_across_deliveries", complete="yes")
        path = replay.form(form, "lyon", Ogc(served, form["request_crs"]), root / "forms")
        with drawing(root) as (send, command):
            site = command(AREAS["lyon-trees"]["site"], "site", part=None)["projectlocatie"]
            x, y = site["x"], site["y"]
            xs = sorted(f["geometry"]["coordinates"][0] for f in served["features"] if abs(f["geometry"]["coordinates"][0] - x) < 100 and abs(f["geometry"]["coordinates"][1] - y) < 100)
            m = xs[len(xs) // 2]
            west = place(command, path, "west", area=area_text([x - 100, y - 100, m + 15, y + 100], "EPSG:2154"))
            east = place(command, path, "east", area=area_text([m - 15, y - 100, x + 100, y + 100], "EPSG:2154"))
            assert east["already"] > 0
            trees = originals_by_source(inspect_things(command, "trees"))
            both = sorted(s_ for s_, t in trees.items() if abs(center(send, t)[0] - m) < 15 and (value(t, "height") or {}).get("type") == "number")
            assert len(both) >= 3, both
            v2 = copy.deepcopy(served)
            for f in v2["features"]:
                if str(f["properties"]["identifiant"]) in both[:2]:
                    f["properties"]["hauteurtotale_m"] += 1
            v2["features"] = [f for f in v2["features"] if str(f["properties"]["identifiant"]) != both[2]]
            replay.sources["lyon"] = Ogc(v2, form["request_crs"])
            looked = command("GIS_UPDATE", "look", part="things", wait=120)
            print(looked["says"])
            assert (looked["new"], looked["changed"], looked["gone"]) == (0, 2, 1), looked["says"]
            took = command("GIS_UPDATE TAKE=alle", "take", part="things", wait=120)
            print(took["says"])
            now = originals_by_source(inspect_things(command, "now"))
            assert [now[s_]["rev"] - trees[s_]["rev"] for s_ in both[:2]] == [1, 1] and both[2] not in now
            assert len(inspect_things(command, "deliveries")["deliveries"]) == 3
    finally:
        replay.close()


class Locked(Ogc):
    def answer(self, replay, base, path, query):
        return 401, {}, {"Retry-After": "1"}


def refused_when_the_source_can_no_longer_answer(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        recorded = json.loads((FORMS / "lyon-trees.json").read_text())
        served = json.loads((FORMS / "served" / "lyon-trees.json").read_text())
        form = promised(recorded, identity="stable_across_deliveries", complete="yes")
        path = replay.form(form, "lyon", Ogc(served, form["request_crs"]), root / "forms")
        with drawing(root) as (send, command):
            command(AREAS["lyon-trees"]["site"], "site", part=None)
            place(command, path)
            before = snapshot(send, command)
            renamed = copy.deepcopy(served)
            for f in renamed["features"]:
                f["properties"]["hauteur_m"] = f["properties"].pop("hauteurtotale_m")
            shifted = copy.deepcopy(served)
            for f in shifted["features"]:
                x, y = f["geometry"]["coordinates"]
                f["geometry"]["coordinates"] = [x + 300.0, y]
            moved_far = copy.deepcopy(shifted)
            for f in moved_far["features"]:
                lon, lat = moved_far["lonlat"][f["id"]]
                moved_far["lonlat"][f["id"]] = [lon + 300.0 / (111320 * math.cos(math.radians(lat))), lat]
            cases = {"axis or system": Ogc(shifted, form["request_crs"]), "everything far away": Ogc(moved_far, form["request_crs"]), "address gone": None, "login asked": Locked(served, form["request_crs"]), "other fields": Ogc(renamed, form["request_crs"])}
            for name, source in cases.items():
                if source is None:
                    replay.sources.pop("lyon", None)
                else:
                    replay.sources["lyon"] = source
                command("GIS_UPDATE", name.replace(" ", "_"), success=False, part=None, wait=120)
                message = json.loads((root / "OpenCADStudio" / "open-infra" / "api" / (name.replace(" ", "_") + ".json")).read_text())["message"]
                assert message.count(localized("Nothing was updated.", "Er is niets bijgewerkt.")) == 1 and snapshot(send, command) == before, (name, message)
                if isinstance(source, Locked):
                    time.sleep(1.5)
            moved = copy.deepcopy(served)
            pick = sorted(originals_by_source(inspect_things(command, "trees")))[0]
            first = next(f for f in moved["features"] if str(f["properties"]["identifiant"]) == pick)
            first["geometry"]["coordinates"] = [first["geometry"]["coordinates"][0] + 1.5, first["geometry"]["coordinates"][1]]
            lon, lat = moved["lonlat"][first["id"]]
            moved["lonlat"][first["id"]] = [lon + 1.5 / (111320 * math.cos(math.radians(lat))), lat]
            replay.sources["lyon"] = Ogc(moved, form["request_crs"])
            assert command("GIS_UPDATE", "look_in_2154", part="things", wait=120)["changed"] == 1
            command(AREAS["lyon-trees"]["site"].replace("EPSG:2154", "EPSG:3857"), "site_3857", success=False, part=None)
            assert snapshot(send, command) == before, "a drawing with objects keeps its coordinate system"
    finally:
        replay.close()


def two_forms_updated_each_from_its_own_delivery(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        area = AREAS["invented-buildings"]
        recorded = json.loads((FORMS / "invented-buildings.json").read_text())
        served = json.loads((FORMS / "served" / "invented-buildings.json").read_text())
        north = promised(recorded, identity="stable_across_deliveries", complete="yes")
        north.update(id="north-buildings", attribution="North")
        south = copy.deepcopy(north)
        south.update(id="south-buildings", attribution="South", layers=[{"name": "7"}])
        box = inner(extent([c for _, c in served_features("invented-buildings", "structure_no").values()]))
        paths = {name: replay.form(f, name, Arcgis(served["layer"], served["features"]), root / "forms") for name, f in (("north", north), ("south", south))}
        saved = root / "two.dwg"
        with drawing(root) as (send, command):
            send("run", cmd=f"INSUNITS {area['insunits']}")
            command(area["site"], "site", part=None)
            for name, path in paths.items():
                place(command, path, name, area=area_text(box, area["area"]))
            pick = sorted(s for s in originals_by_source(inspect_things(command, "placed")) if s != "500304")[0]
            v2 = copy.deepcopy(served)
            next(f for f in v2["features"] if str(f["attributes"]["structure_no"]) == pick)["attributes"]["top_above_ground_ft"] += 10
            for name in paths:
                replay.sources[name] = Arcgis(v2["layer"], v2["features"])
            assert command("GIS_UPDATE", "look", part="things", wait=120)["changed"] == 2
            command("GIS_UPDATE TAKE=all", "take", part="things", wait=120)
            send("save", path=str(saved))
        with drawing(root, saved) as (send, command):
            again = command("GIS_UPDATE", "again", part="things", wait=120)
            assert (again["new"], again["changed"], again["gone"]) == (0, 0, 0), again["says"]
            command(f"GIS_IFC BESTAND={root / 'two.ifc'}", "ifc", part=None, wait=120)
            next(f for f in v2["features"] if str(f["attributes"]["structure_no"]) == pick)["attributes"]["top_above_ground_ft"] += 10
            replay.sources["north"] = Arcgis(v2["layer"], v2["features"])
            replay.sources.pop("south")
            one_down = command("GIS_UPDATE", "south_gone", part="things", wait=120)
            assert one_down["changed"] == 1 and any("south" in n for n in one_down["notes"]), ("one form whose source is gone does not stop the update of the other", one_down["says"])
        ifc, _ = ifc_things(root / "two.ifc")
        credit = {f.split("@")[0]: t["source"].get("Attribution", "").split(" · ")[0] for (f, s), t in ifc.items() if s == pick}
        assert credit == {"north-buildings": "North", "south-buildings": "South"}, credit
    finally:
        replay.close()


EDGES = {
    "form": 1, "id": "invented-road-edges", "revision": 1, "name": {"en": "Invented road edges"}, "provider": "Open Infra Studio tests", "subject": "roads",
    "attribution": "Invented test data", "use_answered_by": "the tester who invented this data", "technique": "arcgis_layer",
    "url": "https://example.invalid/arcgis/rest/services/Invented/FeatureServer", "layers": [{"name": "0"}], "delivery": "objects",
    "meaning": {"kind": "road_edge", "identifier": ["edge_id"], "identity": "stable_across_deliveries", "complete": "yes",
                "evidence": {c: {"says": "made for this test", "at": "layer"} for c in ("kind", "identifier", "identity", "complete", "geometry")}},
}


def edges(lines):
    return Arcgis.of({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"edge_id": i + 1}, "geometry": {"type": "LineString", "coordinates": line}} for i, line in enumerate(lines)]}, 2154)


def lines_updated_stay_cut_at_the_area(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        with drawing(root) as (send, command):
            site = command(AREAS["lyon-trees"]["site"], "site", part=None)["projectlocatie"]
            x, y = site["x"], site["y"]
            path = replay.form(EDGES, "edges", edges([[[x - 10, y + 5], [x + 20, y + 5]]]), root / "forms")
            place(command, path, area=area_text([x, y, x + 10, y + 10], "EPSG:2154"))
            replay.sources["edges"] = edges([[[x - 10, y + 6], [x + 20, y + 6]], [[x + 5, y - 10], [x + 5, y + 20]]])
            command("GIS_UPDATE", "look", part="things", wait=120)
            command("GIS_UPDATE TAKE=all", "take", part="things", wait=120)
            now = originals_by_source(inspect_things(command, "now"))
            lengths = {s: round(sum(path_length(points(e)) for e in drawn(send, handles(t))), 6) for s, t in now.items()}
            assert lengths == {"1": 10.0, "2": 10.0}, ("a line taken from the source is cut at the area as when it was placed", lengths)
            replay.sources["edges"] = edges([[[x - 10, y + 7], [x + 20, y + 7]], [[x + 8, y + 13], [x + 13, y + 8]]])
            command("GIS_UPDATE", "one_outside", part="things", wait=120)
            command("GIS_UPDATE TAKE=all", "take_one_outside", part="things", wait=120)
            replay.sources["edges"] = edges([[[x - 10, y + 8], [x + 20, y + 8]], [[x + 8, y + 13], [x + 13, y + 8]]])
            command(f"GIS_UPDATE AREA={area_text([x, y, x + 2, y + 10], 'EPSG:2154')}", "narrow", part="things", wait=120)
            command("GIS_UPDATE TAKE=all", "take_narrow", part="things", wait=120)
            send("save", path=str(root / "edges.dwg"))
        with drawing(root, root / "edges.dwg") as (send, command):
            now = originals_by_source(inspect_things(command, "reopened"))
            first = [points(e) for e in drawn(send, handles(now["1"]))]
            lengths = {s: round(sum(path_length(points(e)) for e in drawn(send, handles(t))), 6) for s, t in now.items()}
            assert lengths == {"1": 10.0, "2": 10.0} and abs(first[0][0][1] - (y + 8)) < 1e-6, ("a line now outside the area stops nothing, and a narrower look keeps the area it was placed with", lengths, first)
    finally:
        replay.close()


def placements_keep_their_own_area(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        saved = root / "two.dwg"
        with drawing(root) as (send, command):
            site = command(AREAS["lyon-trees"]["site"], "site", part=None)["projectlocatie"]
            x, y = site["x"], site["y"]
            path = replay.form(EDGES, "edges", edges([[[x - 2, y + 3], [x + 8, y + 3]], [[x + 12, y + 7], [x + 22, y + 7]]]), root / "forms")
            place(command, path, "first", area=area_text([x, y, x + 10, y + 10], "EPSG:2154"))
            place(command, path, "second", area=area_text([x + 10, y, x + 20, y + 10], "EPSG:2154"))
            replay.sources["edges"] = edges([[[x - 2, y + 4], [x + 8, y + 4]], [[x + 12, y + 8], [x + 22, y + 8]]])
            command("GIS_UPDATE", "look", part="things", wait=120)
            command("GIS_UPDATE TAKE=all", "take", part="things", wait=120)
            send("save", path=str(saved))
        with drawing(root, saved) as (send, command):
            replay.sources["edges"] = edges([[[x - 2, y + 4], [x + 16, y + 4]], [[x + 12, y + 8], [x + 22, y + 8]]])
            command("GIS_UPDATE", "longer", part="things", wait=120)
            command("GIS_UPDATE TAKE=all", "take_longer", part="things", wait=120)
            now = originals_by_source(inspect_things(command, "now"))
            lengths = {s: round(sum(path_length(points(e)) for e in drawn(send, handles(t))), 6) for s, t in now.items()}
            assert lengths == {"1": 10.0, "2": 8.0}, ("an edge taken over together with one of another placement stays cut at its own area", lengths)
    finally:
        replay.close()


def a_property_taken_while_the_shape_stays(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        form = copy.deepcopy(EDGES)
        form["meaning"] = {**form["meaning"], "properties": {"edge": {"from": "edge_type", "map": {"carriageway": "carriageway", "shoulder": "shoulder"}}},
                           "evidence": {**form["meaning"]["evidence"], "properties.edge": {"says": "made for this test", "at": "layer"}}}
        typed = lambda edge, line: Arcgis.of({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"edge_id": 1, "edge_type": edge}, "geometry": {"type": "LineString", "coordinates": line}}]}, 2154)
        saved = root / "typed.dwg"
        with drawing(root) as (send, command):
            site = command(AREAS["lyon-trees"]["site"], "site", part=None)["projectlocatie"]
            x, y = site["x"], site["y"]
            path = replay.form(form, "edges", typed("carriageway", [[x + 7, y + 10], [x + 10, y + 7]]), root / "forms")
            place(command, path, area=area_text([x, y, x + 10, y + 10], "EPSG:2154"))
            before = [points(e) for e in drawn(send, handles(originals_by_source(inspect_things(command, "placed"))["1"]))]
            replay.sources["edges"] = typed("shoulder", [[x + 8, y + 13], [x + 13, y + 8]])
            looked = command("GIS_UPDATE", "look", part="things", wait=120)
            assert looked["changed"] == 1, ("a changed property stays on offer when the new shape falls outside the area", looked["says"])
            command("GIS_UPDATE TAKE=property:edge", "take", part="things", wait=120)
            send("save", path=str(saved))
        with drawing(root, saved) as (send, command):
            edge = originals_by_source(inspect_things(command, "reopened"))["1"]
            values = {layer: v["value"] for layer, v in edge["record"]["properties"]["edge"]}
            assert values == {"supplied": "shoulder"} and [points(e) for e in drawn(send, handles(edge))] == before, ("a property is taken while a new shape outside the area leaves the shape as it is", values)
    finally:
        replay.close()


def trees_moved_over_the_edge_are_followed(root):
    things_on()
    settings(root)
    served = json.loads((FORMS / "served" / "lyon-trees.json").read_text())
    recorded = promised(json.loads((FORMS / "lyon-trees.json").read_text()), identity="stable_across_deliveries", complete="yes")
    asked_by_place = (recorded, lambda trees: Ogc(trees, recorded["request_crs"]), 60.0)
    asked_by_identifier = ({**recorded, "technique": "arcgis_layer", "layers": [{"name": "0"}]}, lambda trees: Arcgis.of(trees, 2154), 3000.0)
    for name, (form, source, metres) in {"place": asked_by_place, "identifier": asked_by_identifier}.items():
        replay = Replay()
        try:
            saved = root / f"{name}.dwg"
            with drawing(root) as (send, command):
                site = command(AREAS["lyon-trees"]["site"], "site", part=None)["projectlocatie"]
                place(command, replay.form(form, "lyon", source(served), root / name))
                trees = originals_by_source(inspect_things(command, "placed"))
                moved, gone, beside = sorted(trees)[:3]
                later = copy.deepcopy(served)
                by = {str(f["properties"]["identifiant"]): f for f in later["features"]}
                planted = copy.deepcopy(by[beside])
                planted["id"], planted["properties"]["identifiant"] = "abr_arbres_alignement.abrarbre.999999", 999999
                later["features"] = [f for f in later["features"] if f is not by[gone]] + [planted]
                for tree, beyond in ((by[moved], metres), (planted, 30.0)):
                    x, y = tree["geometry"]["coordinates"]
                    lon, lat = served["lonlat"][by[beside]["id"] if tree is planted else tree["id"]]
                    east = site["x"] + 100 + beyond
                    tree["geometry"]["coordinates"] = [east, y]
                    later["lonlat"][tree["id"]] = [lon + (east - x) / (111320 * math.cos(math.radians(45.75))), lat]
                replay.sources["lyon"] = source(later)
                looked = command("GIS_UPDATE", "look", part="things", wait=120)
                items = {i["source"]: i["what"] for g in looked["forms"] for i in g["items"]}
                assert items == {moved: "changed", gone: "gone"}, (name, "a tree that moved out of the area is changed, only the one the supplier no longer has is gone, and a new one outside is not offered", items, looked["says"])
                command("GIS_UPDATE TAKE=all", "take", part="things", wait=120)
                send("save", path=str(saved))
            with drawing(root, saved) as (send, command):
                now = originals_by_source(inspect_things(command, "reopened"))
                assert set(now) == set(trees) - {gone}, (name, set(now) ^ set(trees))
                at = center(send, now[moved])
                assert math.dist(at, by[moved]["geometry"]["coordinates"]) < 0.002, (name, "the tree stands where the supplier has it now", at)
                again = command("GIS_UPDATE", "again", part="things", wait=120)
                assert (again["new"], again["changed"], again["gone"]) == (0, 0, 0), (name, "a tree outside its area stays followed", again["says"])
        finally:
            replay.close()


class RefusesOneObject(Arcgis):
    def answer(self, replay, base, path, query):
        return (503, {}, {}) if " IN (" in query.get("where", "") else super().answer(replay, base, path, query)


@contextmanager
def three_trees_asked_by_identifier(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        recorded = promised(json.loads((FORMS / "lyon-trees.json").read_text()), identity="stable_across_deliveries", complete="yes")
        form = {**recorded, "technique": "arcgis_layer", "layers": [{"name": "0"}]}
        served = json.loads((FORMS / "served" / "lyon-trees.json").read_text())
        trees = [f for f in served["features"] if isinstance(f["properties"]["hauteurtotale_m"], (int, float)) and f["properties"]["hauteurtotale_m"] > 0][:3]
        with drawing(root) as (send, command):
            site = command(AREAS["lyon-trees"]["site"], "site", part=None)["projectlocatie"]
            for i, tree in enumerate(trees):
                tree["properties"]["identifiant"] = i + 1
                tree["geometry"]["coordinates"] = [site["x"] + 20.0 * i, site["y"]]
            source = lambda features, kind=Arcgis: kind.of({"type": "FeatureCollection", "features": features}, 2154)
            place(command, replay.form(form, "trees", source(trees), root / "forms"))
            assert set(originals_by_source(inspect_things(command, "placed"))) == {"1", "2", "3"}

            def look(name, line="GIS_UPDATE"):
                looked = command(line, name, part="things", wait=180)
                return {i["source"]: i["what"] for g in looked["forms"] for i in g["items"]}, looked["says"]
            yield replay, form, trees, source, look, send, command
    finally:
        replay.close()


def moved_east(tree, metres):
    x, y = tree["geometry"]["coordinates"]
    return {**tree, "geometry": {"type": "Point", "coordinates": [x + metres, y]}}


def a_failed_question_calls_no_tree_gone(root):
    with three_trees_asked_by_identifier(root) as (replay, form, trees, source, look, send, command):
        later = [moved_east(trees[0], 3000.0), *trees[1:]]
        replay.sources["trees"] = source(later, RefusesOneObject)
        items, says = look("failed")
        assert items == {} and localized("looking outside the area failed", "zoeken buiten het gebied lukte niet") in says, ("a supplier that does not answer has not said that a tree is gone", items, says)
        replay.sources["trees"] = source(later)
        items, says = look("answered")
        assert items == {"1": "changed"}, ("the tree is followed as soon as the supplier answers", items, says)


def a_tree_is_followed_after_its_identifier_field_was_renamed(root):
    with three_trees_asked_by_identifier(root) as (replay, form, trees, source, look, send, command):
        renamed = [{**t, "properties": {("tree_number" if k == "identifiant" else k): v for k, v in t["properties"].items()}} for t in (moved_east(trees[0], 3000.0), trees[1])]
        path = replay.form(promised({**form, "revision": form["revision"] + 1}, identifier=["tree_number"]), "trees", source(renamed), root / "renamed")
        items, says = look("renamed", f"GIS_UPDATE FORM={path}")
        assert items == {"1": "changed", "3": "gone"}, ("a tree is looked for by the identifier in the drawing, whatever the supplier calls the field now", items, says)


def two_of_three_trees_moved_far(root):
    with three_trees_asked_by_identifier(root) as (replay, form, trees, source, look, send, command):
        taller = copy.deepcopy(trees[2])
        taller["properties"]["hauteurtotale_m"] += 4
        later = [moved_east(trees[0], 3000.0), moved_east(trees[1], 3000.0), taller]
        replay.sources["trees"] = source(later)
        items, says = look("moved")
        assert items == {"1": "changed", "2": "changed", "3": "changed"}, ("trees that moved far do not make the update refuse the whole form", items, says)
        command("GIS_UPDATE TAKE=all", "take", part="things", wait=180)
        now = originals_by_source(inspect_things(command, "now"))
        assert value(now["3"], "height")["value"] == taller["properties"]["hauteurtotale_m"], now["3"]["record"]
        assert all(math.dist(center(send, now[str(i + 1)]), t["geometry"]["coordinates"]) < 0.002 for i, t in enumerate(later)), "each tree stands where the supplier has it now"


def an_identifier_is_asked_for_with_the_values_the_drawing_keeps(root):
    with three_trees_asked_by_identifier(root) as (replay, form, trees, source, look, send, command):
        parcels = [{**t, "properties": {**t["properties"], "district": "610003", "number": number}} for t, number in zip(trees, ("527/2", "528", "529/1"))]
        in_parts = promised({**form, "id": "parcels"}, identifier=["district", "number"])
        place(command, replay.form(in_parts, "parcels", source(parcels), root / "parcels"), "parcels")
        replay.sources["parcels"] = source([moved_east(parcels[0], 3000.0), parcels[1]])
        items, says = look("slash", "GIS_UPDATE FORM=parcels")
        assert items == {"610003/527/2": "changed", "610003/529/1": "gone"}, ("a number with a slash is asked for as the supplier writes it", items, says)

        lettered = [{**t, "properties": {**t["properties"], "identifiant": number}} for t, number in zip(trees, ("1", "A2", "3"))]
        place(command, replay.form({**form, "id": "lettered"}, "lettered", source(lettered), root / "lettered"), "lettered")
        replay.sources["lettered"] = source([moved_east(trees[0], 3000.0), trees[2]])
        items, says = look("number", "GIS_UPDATE FORM=lettered")
        assert items == {"1": "changed"} and localized("cannot be asked for by identifier", "niet op kenmerk op te vragen") in says and "A2" in says, ("a number the supplier's field can no longer hold is not gone, and the others are still asked for", items, says)


def every_tree_shifted_is_told_from_trees_that_moved(root):
    with three_trees_asked_by_identifier(root) as (replay, form, trees, source, look, send, command):
        def tree(number, east, north):
            x, y = trees[0]["geometry"]["coordinates"]
            return {**trees[0], "properties": {**trees[0]["properties"], "identifiant": number}, "geometry": {"type": "Point", "coordinates": [x + east, y + north]}}
        here_now = [tree(100 + i, 5.0 * i, 10.0) for i in range(4)]
        few = localized("With so few it cannot be told", "Bij zo weinig is niet te zien")

        replay.sources["trees"] = source([moved_east(t, 3000.0 + 0.01 * i) for i, t in enumerate(trees)] + here_now)
        command("GIS_UPDATE", "shifted", part="things", wait=180, success=False)
        said = json.loads((root / "OpenCADStudio/open-infra/api/shifted.json").read_text(encoding="utf-8"))["message"]
        assert localized("probably in another coordinate system", "waarschijnlijk in een ander stelsel") in said, said

        replay.sources["trees"] = source([tree(1, 3000.0, 0.0), tree(2, -1500.0, 700.0), tree(3, 40.0, 2500.0)] + here_now)
        items, says = look("each")
        assert {k: items.get(k) for k in "123"} == dict.fromkeys("123", "changed") and few not in says, ("trees that each went their own way moved", items, says)

        replay.sources["trees"] = source([moved_east(t, 3000.0) for t in trees[:2]] + here_now)
        items, says = look("two")
        assert {k: items.get(k) for k in "123"} == {"1": "changed", "2": "changed", "3": "gone"} and few in says, ("with two trees the update says that it cannot tell", items, says)


def table_count(send):
    said = localized("things counted from the drawing", "objecten geteld uit de tekening")
    counts = [int(t.split()[0]) for e in drawn(send, all_handles(send)) if e["layer"] == "QUANTITIES" for t in [str(e.get("text") or e.get("value") or "")] if said in t]
    assert len(counts) == 1, counts
    return counts[0]


def trees_counted(command, label):
    return len({s for r in rows_of(command("GIS_THINGS_QUANTITIES", label, part="things"), "tree") for s in r["sources"]})


def a_drawn_table_counts_a_tree_gone_at_the_source(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        recorded = json.loads((FORMS / "lyon-trees.json").read_text())
        served = json.loads((FORMS / "served" / "lyon-trees.json").read_text())
        form = promised(recorded, identity="stable_across_deliveries", complete="yes")
        path = replay.form(form, "lyon", Ogc(served, form["request_crs"]), root / "forms")
        with drawing(root) as (send, command):
            command(AREAS["lyon-trees"]["site"], "site", part=None)
            place(command, path)
            trees = originals_by_source(inspect_things(command, "placed"))
            gone = sorted(trees)[0]
            x, y = center(send, trees[gone])
            command(f"GIS_THINGS_SECTION LINE={xy([x - 12, y])};{xy([x + 12, y])} WIDTH=2", "section", part="things")
            command(f"GIS_THINGS_QUANTITIES AT={x + 200},{y} SCALE=100", "table", part="things")
            before = table_count(send)
            fewer = copy.deepcopy(served)
            fewer["features"] = [f for f in fewer["features"] if str(f["properties"]["identifiant"]) != gone]
            replay.sources["lyon"] = Ogc(fewer, form["request_crs"])
            looked = command("GIS_UPDATE", "look", part="things", wait=120)
            assert looked["gone"] == 1 and looked["changed"] == 0, looked["says"]
            command("GIS_UPDATE TAKE=all", "take", part="things", wait=120)
            taken = table_count(send)
            run_on(send, None, "U")
            undone = table_count(send)
            run_on(send, None, "REDO")
            assert (taken, undone, table_count(send)) == (before - 1, before, before - 1) and taken == trees_counted(command, "now"), ("the drawn table counts the tree gone, also after undo and redo", taken, undone, before)
    finally:
        replay.close()


class ByLayer(Arcgis):
    def __init__(self, layers):
        self.layers = layers

    def answer(self, replay, base, path, query):
        return self.layers[path.split("/FeatureServer/")[1].split("/")[0]].answer(replay, base, path, query)


def erased_object_drawn_again_as_what_it_was(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        form = copy.deepcopy(EDGES)
        form["layers"].append({"name": "1", "meaning": {**form["meaning"], "identifier": ["kerb_id"]}})
        with drawing(root) as (send, command):
            site = command(AREAS["lyon-trees"]["site"], "site", part=None)["projectlocatie"]
            x, y = site["x"], site["y"]
            kerbs = Arcgis.of({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"edge_id": 700, "kerb_id": 7}, "geometry": {"type": "LineString", "coordinates": [[x + 1, y + 5], [x + 4, y + 5]]}}]}, 2154)
            path = replay.form(form, "edges", ByLayer({"0": edges([[[x + 1, y + 1], [x + 4, y + 1]]]), "1": kerbs}), root / "forms")
            place(command, path, area=area_text([x, y, x + 10, y + 10], "EPSG:2154"))
            kerb = originals_by_source(inspect_things(command, "placed"))["7"]
            run_on(send, handles(kerb), "ERASE")
            command(f"GIS_CHANGES QUESTION=gone ANSWER=redraw THING={kerb['id']}", "redraw", part="things")
            back = {t["id"]: t["record"] for t in inspect_things(command, "back")["things"] if t.get("record")}[kerb["id"]]
            assert (back["kind"], back["origin"]["layer"], back["origin"]["source"]) == (kerb["record"]["kind"], "1", "7"), ("an erased object is drawn again from its own layer", back["origin"])
    finally:
        replay.close()


class AllPipes(Arcgis):
    def answer(self, replay, base, path, query):
        return super().answer(replay, base, path, {**query, "where": "1=1"})


def a_row_that_lost_its_position_is_not_gone(root):
    things_on()
    settings(root)
    rows = {str(n): (4.833777 + n / 10_000, 45.751498) for n in range(1, 5)}
    table = root / "trees.csv"

    def supplied(rows):
        table.write_text("id,longitude,latitude\n" + "".join(f"{tree},{x},{y}\n" for tree, (x, y) in rows))
    form = promised({"form": 1, "id": "own-trees", "revision": 1, "name": {"en": "Own trees"}, "attribution": "Invented test data", "subject": "vegetation", "technique": "file", "url": table.name, "own_file": True,
                     "crs": "EPSG:4326", "layers": [{"name": "trees"}], "delivery": "objects", "meaning": {}}, kind="tree", identifier=["id"], status={"all": "existing"}, identity="stable_across_deliveries", complete="yes")
    path = root / "own-trees.json"
    path.write_text(json.dumps(form))
    supplied(rows.items())
    with drawing(root) as (send, command):
        command(AREAS["lyon-trees"]["site"], "site", part=None)
        place(command, path)

        def updated(name, rows):
            supplied(rows)
            looked = command(f"GIS_UPDATE FORM={path}", name, part="things", wait=180)
            command(f"GIS_UPDATE FORM={path} TAKE=all", f"take-{name}", part="things", wait=180)
            return {i["source"]: i["what"] for g in looked["forms"] for i in g["items"]}, set(originals_by_source(inspect_things(command, f"after-{name}")))
        rest = [(tree, at) for tree, at in rows.items() if tree in "34"]
        found = updated("unplaced", [("1", ("", rows["1"][1])), ("2", rows["2"]), *rest])
        assert found == ({}, set("1234")), ("a row that is still in the file keeps its object, also without a position", found)
        found = updated("unnamed", [("", ("", "")), ("2", rows["2"]), *rest])
        assert found == ({}, set("1234")), ("a row without a position and without an identifier may be any object", found)
        found = updated("removed", [("1", rows["1"]), *rest])
        assert found == ({"2": "gone"}, set("134")), ("a row that is taken out of the file is gone", found)


def an_older_drawing_with_an_address_as_id_keeps_its_objects(root):
    things_on()
    settings(root)
    old = root / "old.dwg"
    shutil.copyfile(FIXTURES / "address-as-id-d942d5db1.dwg", old)
    table, path, exported = root / "manholes.geojson", root / "own-manholes.json", root / "out.geojson"

    def supplied(moved):
        table.write_text(json.dumps({"type": "FeatureCollection", "crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:EPSG::28992"}}, "features": [
            {"type": "Feature", "id": who, "properties": {"material": material}, "geometry": {"type": "Point", "coordinates": [x, 425000]}}
            for who, material, x in (("person1@example.org", "call 06-12345678", 105000), ("person2@example.org", "concrete", 105005 + moved))]}))
    path.write_text(json.dumps(promised({"form": 1, "id": "own-manholes", "revision": 1, "name": {"en": "Own manholes"}, "attribution": "Invented test data", "subject": "utilities", "technique": "file", "url": table.name,
                                         "own_file": True, "crs": "EPSG:28992", "layers": [{"name": "manholes"}], "delivery": "objects",
                                         "meaning": {"properties": {"material": {"from": "material"}}, "evidence": {"properties.material": {"says": "made for this test", "at": "layer"}}}},
                                        kind="manhole", status={"all": "existing"})))
    supplied(0)
    with drawing(root, old) as (send, command):
        before = {t["id"] for t in inspect_things(command, "before")["things"]}
        place(command, path)
        assert {t["id"] for t in inspect_things(command, "again")["things"]} == before, "an object that stands there is not placed a second time"
        supplied(1)
        command(f"GIS_UPDATE FORM={path}", "look", part="things")
        command(f"GIS_UPDATE FORM={path} TAKE=all", "take", part="things")
        after = inspect_things(command, "after")["things"]
        assert {t["id"] for t in after} == before, "a moved object stays the same object"
        command(f"GIS_EXPORT_GEOJSON {exported}", "export", part=None)
    assert "@example.org" not in json.dumps(after) + exported.read_text(), "no address leaves the drawing"


def pipe(pid, a, b, up, down):
    return {"type": "Feature", "geometry": {"type": "LineString", "coordinates": [a, b]}, "properties": {
        "WwPipeID": pid, "ServiceStatus": "In Service", "Type": "Gravity", "DiameterDescription": "225", "Construction": "PVC", "UpstreamInvert": 10.0,
        "DownstreamInvert": 9.8, "LocationCertainty": "Accurate", "UpstreamFeature": "WwAccess", "UpstreamFeatureID": up, "DownstreamFeature": "WwAccess", "DownstreamFeatureID": down}}


def pipe_links_updated_from_the_source(root):
    things_on()
    settings(root)
    replay = Replay()
    try:
        form = json.loads((FORMS / "christchurch-wastewater-pipes.json").read_text())
        saved = root / "links.dwg"
        with drawing(root) as (send, command):
            site = command("GIS_SITE 172.63 -43.53 400 400 EPSG:2193", "site", part=None)["projectlocatie"]
            x, y = site["x"], site["y"]
            served = lambda up: AllPipes.of({"type": "FeatureCollection", "features": [pipe(70001, [x, y], [x + 30, y], up, 5002)]}, 2193)
            path = replay.form(form, "pipes", served(5001), root / "forms")
            place(command, path, area=area_text([x - 20, y - 20, x + 80, y + 20], "EPSG:2193"))
            replay.sources["pipes"] = served(5009)
            looked = command("GIS_UPDATE", "look", part="things", wait=120)
            assert looked["changed"] == 1, ("a supplier's new pipe-to-manhole link is a change", looked["says"])
            command("GIS_UPDATE TAKE=all", "take", part="things", wait=120)
            send("save", path=str(saved))
        with drawing(root, saved) as (send, command):
            links = originals_by_source(inspect_things(command, "reopened"))["70001"]["record"]["relations"]
            assert sorted((role, t["to"]) for role, t in links) == [("from", "5009"), ("to", "5002")], links
    finally:
        replay.close()


SCENARIOS = (lyon_updated_from_the_source, buildings_updated_from_the_source, pipes_updated_without_lasting_identifiers, overlapping_deliveries_updated_once, refused_when_the_source_can_no_longer_answer,
             two_forms_updated_each_from_its_own_delivery, lines_updated_stay_cut_at_the_area, placements_keep_their_own_area, a_property_taken_while_the_shape_stays, trees_moved_over_the_edge_are_followed, a_failed_question_calls_no_tree_gone,
             a_tree_is_followed_after_its_identifier_field_was_renamed, two_of_three_trees_moved_far, an_identifier_is_asked_for_with_the_values_the_drawing_keeps,
             every_tree_shifted_is_told_from_trees_that_moved, erased_object_drawn_again_as_what_it_was, pipe_links_updated_from_the_source,
             a_drawn_table_counts_a_tree_gone_at_the_source, a_row_that_lost_its_position_is_not_gone, an_older_drawing_with_an_address_as_id_keeps_its_objects)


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
