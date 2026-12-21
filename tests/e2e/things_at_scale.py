import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from infra_objects import drawing
from replay import FORMS, Arcgis, Replay, extent
from things_objects import THINGS, settings

LYON_AREA = "831000,6503000,862000,6538000,EPSG:2154"
HOST = "https://github.com/HakanSeven12/OpenCADStudio/releases/download/v2026.51/OpenCADStudio-v2026.51-linux-x86_64.AppImage"
REPO = Path(__file__).resolve().parents[2]
WORK = REPO / "target" / "things-at-scale"
PLUGINS = {"openaec.open-infra": (REPO / "plugin.toml", "libopen_infra.so"),
           "openaec.open-infra-civiel": (REPO / "civiel" / "plugin.toml", "libopen_infra_civiel.so")}
TARGETS = {"place_s": 60, "open_and_reconcile_s": 10, "edit_s": 0.5, "file_mb": 60}


def synthetic(n):
    sample = json.loads((THINGS / "lyon-trees.geojson").read_text())["features"]
    side = int(n ** 0.5) + 1
    features = []
    for i in range(n):
        f = json.loads(json.dumps(sample[i % len(sample)]))
        x, y = f["geometry"]["coordinates"][:2]
        f["geometry"]["coordinates"] = [x + (i // len(sample)) % side * 200.0, y + (i // len(sample)) // side * 200.0]
        f["properties"]["identifiant"] = 1_000_000 + i
        features.append(f)
    return features


def host():
    if os.environ.get("OCS_BIN"):
        return
    WORK.mkdir(parents=True, exist_ok=True)
    image = WORK / HOST.rsplit("/", 1)[1]
    if not image.exists():
        urllib.request.urlretrieve(HOST, image)
        image.chmod(0o755)
    program = WORK / "squashfs-root" / "usr" / "bin" / "OpenCADStudio"
    if not program.exists():
        subprocess.run([str(image), "--appimage-extract"], cwd=WORK, check=True, stdout=subprocess.DEVNULL)
    os.environ["OCS_BIN"] = str(program)


def plugins(profile):
    if os.environ.get("OCS_BUNDLED_PLUGINS_DIR"):
        return
    bundle = WORK / f"plugins-{profile}"
    for folder, (manifest, library) in PLUGINS.items():
        built = REPO / "target" / profile / library
        if not built.exists():
            sys.exit(f"{built} is missing: cargo build --{profile} --locked -p open-infra, then -p open-infra-civiel")
        (bundle / folder).mkdir(parents=True, exist_ok=True)
        shutil.copy(manifest, bundle / folder / "plugin.toml")
        shutil.copy(built, bundle / folder / library)
    os.environ["OCS_BUNDLED_PLUGINS_DIR"] = str(bundle)


def machine():
    memory = dict(line.split(":", 1) for line in Path("/proc/meminfo").read_text().splitlines())
    return {"cpus": os.cpu_count(), "load": os.getloadavg()[0], "mem_available_gb": round(int(memory["MemAvailable"].split()[0]) / 1e6, 1),
            "busy_builds": subprocess.run(["pgrep", "-c", "-x", "rustc"], capture_output=True, text=True).stdout.strip()}


def peak_mb(root):
    total = 0
    for proc in Path("/proc").iterdir():
        try:
            if f"HOME={root}".encode() not in (proc / "environ").read_bytes().split(b"\0"):
                continue
            status = dict(line.split(":", 1) for line in (proc / "status").read_text().splitlines() if ":" in line)
        except (OSError, ValueError):
            continue
        total += int(status.get("VmHWM", "0 kB").split()[0])
    return round(total / 1024)


def timed(step):
    t = time.perf_counter()
    value = step()
    return value, round(time.perf_counter() - t, 3)


def at_window_pace(root, send, line, name, wait):
    result = root / "OpenCADStudio" / "open-infra" / "api" / (name + ".json")
    started = time.perf_counter()
    send("run", cmd=f"{line} ID={name}")
    while not result.exists():
        if time.perf_counter() - started > wait:
            raise TimeoutError(line)
        time.sleep(0.1)
        send("query")
    reply = json.loads(result.read_text())
    assert reply["ok"], reply
    return reply["data"]["things"], round(time.perf_counter() - started, 3)


def measure(root, n, source):
    os.environ.setdefault("OIS_THINGS", "1")
    settings(root)
    replay = Replay(cap=2000)
    saved = root / f"things-{n}.dwg"
    out = {"source": source, "profile": os.environ.get("OIS_PROFILE", "?"), **machine()}
    wait = max(120, n / 200)
    if source == "lyon":
        form, area = FORMS / "lyon-trees.json", LYON_AREA
    else:
        features = synthetic(n)
        collection = {"type": "FeatureCollection", "features": features}
        e = extent([f["geometry"]["coordinates"] for f in features])
        area = f"{e[0] - 10},{e[1] - 10},{e[2] + 10},{e[3] + 10},EPSG:2154"
        tree = json.loads((FORMS / "lyon-trees.json").read_text())
        tree.update(technique="arcgis_layer", layers=[{"name": "0"}])
        tree.pop("request_crs")
        form = replay.form(tree, "synthetic", Arcgis.of(collection, 2154), root / "forms")
    with drawing(root) as (send, command):
        command("GIS_SITE 4.87 45.72 1000 1000 EPSG:2154", "site", part=None)
        placed, out["place_s"] = at_window_pace(root, send, f"GIS_SOURCE FORM={form} AREA={area}", "place", wait)
        out["n"] = placed["placed"]
        assert source == "lyon" or placed["placed"] == n, placed
        out["place_inside_ms"] = placed["timings"]
        _, out["save_s"] = timed(lambda: send("save", path=str(saved)))
    replay.close()
    out["file_mb"] = round(saved.stat().st_size / 1e6, 2)
    with drawing(root) as (send, command):
        _, out["open_s"] = timed(lambda: send("open", path=str(saved)))
        report, out["reconcile_s"] = timed(lambda: command("GIS_THINGS_INSPECT DETAIL=counts", "inspect", part="things", wait=wait))
        out["open_and_reconcile_s"] = round(out["open_s"] + out["reconcile_s"], 3)
        out["inspect_inside_ms"] = report["timings"]
        assert (report["count"], report["unchanged"], report["checkpoint"]) == (out["n"],) * 3, {k: report[k] for k in ("count", "unchanged", "checkpoint", "counts")}
        sources = sorted(t["record"]["origin"]["source"] for t in command("GIS_THINGS_INSPECT", "all", part="things", wait=wait)["things"][:: max(1, out["n"] // 5)])[:5]
        things = [command(f"GIS_THINGS_INSPECT SOURCE={s}", f"one{k}", part="things", wait=wait)["things"][0]["id"] for k, s in enumerate(sources)]
        edits = []
        for k, thing in enumerate(things):
            line = f"GIS_THINGS_EDIT THING={thing} PROPERTY=species VALUE=Malus{k} LAYER=designed"
            edited, seconds = timed(lambda line=line, name=f"edit{k}": command(line, name, part="things"))
            assert edited["views"] == 1, edited
            edits.append(seconds)
        out["edit_s"], out["edit_median_s"] = max(edits), sorted(edits)[len(edits) // 2]
        _, out["edit_bound_s"] = timed(lambda: command(f"GIS_THINGS_EDIT THING={thing} PROPERTY=crown_diameter VALUE=9 LAYER=designed", "bound", part="things"))
        send("save", path=str(saved))
        issued, out["issue_s"] = timed(lambda: command("GIS_ISSUE RECIPIENT=Gemeente IFC=ja", "issue", part="issue", wait=wait * 4))
        out["memory_peak_mb"] = peak_mb(root)
        out["issued_mb"] = round(issued["bytes"] / 1e6, 2)
        out["ifc_mb"] = round(Path(issued["ifc"]["file"]).stat().st_size / 1e6, 2)
        out["ifc_summary"] = issued["ifc"]["summary"]
        assert issued["things"] == out["n"], issued
    os.environ["OIS_THINGS"] = "0"
    copy = Path(issued["file"])
    with drawing(root) as (send, command):
        _, out["copy_open_switch_off_s"] = timed(lambda: send("open", path=str(copy)))
        out["copy_entities_switch_off"] = send("query")["count"]
        send("save", path=str(root / "copy-saved.dwg"))
    os.environ["OIS_THINGS"] = "1"
    with drawing(root, root / "copy-saved.dwg") as (send, command):
        report = command("GIS_THINGS_INSPECT DETAIL=counts", "copy", part="things", wait=wait)
        out["copy_things_after_switch_off_save"] = report["count"]
        assert report["count"] == out["n"] and report["changes"] == 0, {k: report[k] for k in ("count", "unchanged", "changes")}
    out["missed"] = [k for k, limit in TARGETS.items() if out[k] > limit]
    return out


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Place, save, reopen, reconcile and edit N trees; time each step against the P1 targets.")
    parser.add_argument("n", type=int, nargs="+")
    parser.add_argument("--lyon", action="store_true", help="place the real Lyon street trees of the whole metropole through their form (about 110,000; N only names the run)")
    parser.add_argument("--profile", default="release", choices=["release", "debug"], help="which build of the plugins to bundle when OCS_BUNDLED_PLUGINS_DIR is not set")
    args = parser.parse_args()
    host()
    plugins(args.profile)
    os.environ.setdefault("OIS_PROFILE", args.profile)
    results = []
    for n in args.n:
        with tempfile.TemporaryDirectory() as work:
            results.append(measure(Path(work), n, "lyon" if args.lyon else "synthetic"))
            print(json.dumps(results[-1]), flush=True)
    sys.exit(1 if any(r["missed"] for r in results) else 0)
