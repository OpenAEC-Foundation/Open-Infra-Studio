import argparse
import itertools
import re
import sqlite3
import sys
import warnings
from collections import defaultdict
from multiprocessing import Pool
from pathlib import Path

import pyproj
from pyproj.transformer import TransformerGroup

SHORT = {
    5709: "NAP", 5703: "NAVD88", 7968: "NGVD29", 5711: "AHD", 5720: "NGF-IGN69", 5701: "ODN", 5710: "TAW", 7837: "DHHN2016",
    5728: "LN02", 5729: "LHN95", 6695: "JGD2011", 7839: "NZVD2016", 3855: "EGM2008", 5773: "EGM96", 5782: "Alicante",
    5621: "EVRF2007", 6647: "CGVD2013", 5713: "CGVD28", 5714: "MSL", 9279: "SA LLD",
}
HEIGHTS_UP = """
    SELECT v.code, v.name, v.datum_code, u.conv_factor FROM vertical_crs v
    JOIN axis a ON a.coordinate_system_code = v.coordinate_system_code AND a.coordinate_system_auth_name = v.coordinate_system_auth_name
    JOIN unit_of_measure u ON u.code = a.uom_code AND u.auth_name = a.uom_auth_name
    WHERE v.auth_name = 'EPSG' AND a.orientation = 'up' AND v.deprecated = 0
"""
WRITTEN = """
    SELECT v.code, v.name FROM vertical_crs v WHERE v.auth_name = 'EPSG'
    UNION SELECT v.code, d.name FROM vertical_crs v JOIN vertical_datum d ON d.code = v.datum_code AND d.auth_name = v.datum_auth_name WHERE v.auth_name = 'EPSG'
    UNION SELECT v.code, a.alt_name FROM vertical_crs v JOIN alias_name a ON a.table_name = 'vertical_crs' AND a.auth_name = 'EPSG' AND a.code = v.code WHERE v.auth_name = 'EPSG'
    UNION SELECT v.code, a.alt_name FROM vertical_crs v JOIN alias_name a ON a.table_name = 'vertical_datum' AND a.auth_name = v.datum_auth_name AND a.code = v.datum_code WHERE v.auth_name = 'EPSG'
"""
WATER_LEVELS = {5714, 5829, 5868, 5869, 5870, 5871, 5872, 5874}
NAMES_NO_DATUM = {"Baltic", "Baltic Sea", "British Vertical Datum", "IGN 1988", "Kronstadt", "National Elevation Network", "Ordnance Datum", "PWD", "Yellow Sea"}
POSITION_ONLY = {"noop", "axisswap", "unitconvert", "push", "pop"}


def number(value):
    return f"{value:.10g}"


def database():
    return sqlite3.connect(Path(pyproj.datadir.get_data_dir()) / "proj.db")


def folded(name):
    return "".join(c for c in name.lower() if c.isalnum())


def written_names(known):
    datum_of = {system: code for code, _, others in known if code not in WATER_LEVELS for system in (code, *others)}
    taken = {folded(name) for name in (*(name for _, name, _ in known), *NAMES_NO_DATUM)}
    whose, words = defaultdict(set), {}
    for system, name in sorted(database().execute(WRITTEN)):
        plain = re.sub(r"[ _]height$", "", re.sub(r"[ _]*\((m|ft|ftUS)\)$", "", name)).replace("_", " ")
        key = folded(plain)
        if system in datum_of and "/" not in plain and len(key) > 2 and not key.isdigit() and key not in taken:
            whose[key].add(datum_of[system])
            words[key] = plain
    names = defaultdict(list)
    for key, codes in sorted(whose.items()):
        if len(codes) == 1:
            names[codes.pop()].append(words[key])
    return names


def datums():
    db = database()
    by_datum = defaultdict(list)
    for code, name, datum, factor in db.execute(HEIGHTS_UP):
        by_datum[datum].append((factor != 1.0, code, name))
    for systems in by_datum.values():
        (_, code, name), *others = sorted(systems)
        yield code, SHORT.get(code) or re.sub(r" height( \(.*\))?$", "", name), sorted(other for _, other, _ in others)


def bounds(code):
    area = pyproj.CRS.from_epsg(code).area_of_use
    return area.bounds if area else (-180.0, -90.0, 180.0, 90.0)


def overlap(a, b):
    def runs(box):
        return [(box[0], box[2])] if box[0] <= box[2] else [(box[0], 180.0), (-180.0, box[2])]

    return a[1] <= b[3] and b[1] <= a[3] and any(p[0] <= q[1] and q[0] <= p[1] for p in runs(a) for q in runs(b))


def term(step):
    words = step.split()
    sign = "-" if words[0] == "inv" else "+"
    values = dict(w.split("=", 1) for w in words if "=" in w)
    if values["proj"] in POSITION_ONLY:
        return ""
    if values["proj"] == "geogoffset" and set(values) <= {"proj", "dh", "ellps"}:
        return f"{sign}offset {number(float(values['dh']))}"
    if values["proj"] == "vertoffset":
        return f"{sign}slope " + " ".join(number(float(values[k])) for k in ("lat_0", "lon_0", "dh", "slope_lat", "slope_lon"))
    if values["proj"] == "vgridshift" and "," not in values["grids"] and values.get("multiplier") == "1":
        return f"{sign}grid {values['grids']}"
    return None


def published(pair):
    source, target = pair
    pyproj.network.set_network_enabled(True)
    warnings.simplefilter("ignore")
    try:
        found = TransformerGroup(f"EPSG:{source}", f"EPSG:{target}", allow_ballpark=False).transformers
    except pyproj.exceptions.ProjError:
        return []
    lines = []
    for op in found:
        steps = [term(s.strip()) for s in re.split(r"\bstep\b", op.definition) if s.strip() != "proj=pipeline"]
        if None in steps or op.area_of_use is None:
            continue
        area = " ".join(number(v) for v in op.area_of_use.bounds)
        accuracy = op.accuracy if op.accuracy >= 0 else None
        lines.append((accuracy is None, accuracy or 0.0, f"V\t{source}\t{target}\t{'' if accuracy is None else number(accuracy)}\t{area}\t{';'.join(filter(None, steps))}"))
    return [line for _, _, line in sorted(lines)]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("out", type=Path)
    parser.add_argument("--jobs", type=int, default=6)
    options = parser.parse_args()
    known = sorted(datums())
    names = [name.lower() for _, name, _ in known]
    if len(names) != len(set(names)):
        sys.exit(f"two datums share a name: {sorted({n for n in names if names.count(n) > 1})}")
    areas = {code: bounds(code) for code, _, _ in known}
    pairs = [p for p in itertools.combinations(areas, 2) if overlap(areas[p[0]], areas[p[1]])]
    with Pool(options.jobs) as pool:
        conversions = [line for lines in pool.imap(published, pairs, chunksize=16) for line in lines]
    written = written_names(known)
    datum_lines = [f"D\t{code}\t{name}\t{' '.join(map(str, others))}\t{'|'.join(written[code])}" for code, name, others in known]
    options.out.write_text("\n".join(datum_lines + conversions) + "\n")


if __name__ == "__main__":
    main()
