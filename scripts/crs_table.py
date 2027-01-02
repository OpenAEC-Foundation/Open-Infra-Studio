import argparse
import gzip
import io
import math
import re
import sqlite3
import struct
import sys
import urllib.request
import warnings
import zipfile
from pathlib import Path

import pyproj
from shapely.geometry import LineString, MultiLineString
from shapely.ops import linemerge

AUTHORITIES = ("EPSG", "ESRI")
CHAINS_OF_PUBLISHED_STEPS = (*AUTHORITIES, "PROJ")
DROPPED = ("+type=", "+no_defs", "+towgs84=", "+nadgrids=", "+geoidgrids=", "+geoid_crs=", "+vunits=", "+wktext")
ELLIPSOID_TOKENS = ("+ellps=", "+a=", "+b=", "+rf=", "+f=", "+R=", "+es=", "+e=")
ARCSEC_PER_RAD = 180 * 3600 / math.pi
FORMAT = "1"
EXCLUDED_OPERATIONS = {
    "EPSG:1255": "EPSG warns of a blunder. In northern Algeria it misses EPSG:1253 and 10296 by over 150 m.",
    "EPSG:1812": "In the Gulf of Thailand it misses EPSG:1304 and 1537 by 185 m. Onshore it misses 1304 by 188 m.",
    "EPSG:9142": "In Prizren it misses EPSG:6206 and 3962 followed by inverse 9144 by over 1.6 km.",
    "EPSG:9143": "Uses the same parameters as EPSG:9142 and misses EPSG:9486 and 3962 by over 1.6 km in Pristina.",
    "ESRI:108220": "Uses the shift to Israel 1993 as a shift to WGS 84. In Tel Aviv it misses EPSG:1074 and 8650 by over 80 m.",
}
PREFERRED = [
    (
        "EPSG:6326", "EPSG:6289", ("EPSG:1149", "EPSG:9282"),
        "Dutch suppliers disagree on WGS 84: PDOK's OGC API uses Amersfoort to WGS 84 (4), its WFS takes WGS 84 as ETRS89 "
        "with RDNAPTRANS. Operation (4) approximates the latter, and drawings placed before this table went that way, so WGS 84 "
        "reaches RD as ETRS89 through RDNAPTRANS2018.",
    ),
]

VERSIONS = {
    "EPSG:6140": (0.1, ("EPSG:1193", "EPSG:1194", "EPSG:1195", "EPSG:1196", "EPSG:1197", "EPSG:1198", "EPSG:1365")),
    "EPSG:6258": (0.1, ("EPSG:1407", "EPSG:1412")),
}
FORMER_DATUMS = {
    "EPSG:6125": ("EPSG:6613", 0, "Samboja, now an alias of Gunung Segara"),
    "EPSG:6234": ("EPSG:6197", 0, "Garoua, EPSG:4234 replaced by 4197"),
    "EPSG:6235": ("EPSG:6623", 0, "Guyane Francaise, now an alias of Centre Spatial Guyanais 1967"),
    "EPSG:6291": ("EPSG:6618", 0, "South American Datum 1969, EPSG:4291 replaced by 4618"),
    "EPSG:6635": ("EPSG:6750", 30, "ST87 Ouvea, International 1924 to WGS 84, up to 30 m between 2983 and 3164"),
    "EPSG:6731": ("EPSG:6752", 0, "Viti Levu 1916, now an alias of Viti Levu 1912"),
    "EPSG:6819": ("EPSG:6307", 0, "Nord Sahara 1959 after conversion from the Paris meridian"),
    "ESRI:106228": ("EPSG:6752", 0, "D_Viti_Levu_1916, the Esri alias of EPSG:6731"),
    "ESRI:106256": ("EPSG:1111", 0, "D_Nepal_Nagarkot, the Esri alias of Nepal 1981"),
}
WITHOUT_SWISS_GRID = {"EPSG:1646", "EPSG:1766"}
ENSEMBLES_WORTH_JOINING_METRES = 0.25

BORDERS_OF_THE_UNITED_STATES = "https://www2.census.gov/geo/tiger/TIGER2023/INTERNATIONALBOUNDARY/tl_2023_us_internationalboundary.zip"
BORDER_SIMPLIFIED_DEGREES = 0.002
BORDER_WITHIN_METRES = 300
PACIFIC_OFF_BRITISH_COLUMBIA = [(-140, 54.4), (-140, 47), (-131, 47), (-126, 48), (-125.3, 48.5)]
GULF_OF_MAINE_LINE_OF_1984 = [(-67.2794, 44.1867), (-67.7431, 42.8872), (-67.4681, 42.5189), (-65.6997, 40.4514)]
ATLANTIC_AND_ARCTIC_OFF_CANADA = [(-60, 38), (-40, 38), (-40, 60), (-58, 66), (-58, 84), (-141.0028, 84)]
SEAS_OFF_MEXICO = [(-90, 25.7), (-86, 22), (-86, 14), (-122, 14), (-121.87, 30.54), (-118.6, 31.13), (-117.82, 32.59), (-117.47, 32.53)]


def number(value):
    text = f"{value:.12g}"
    return "0" if text == "-0" else text


def clean(text):
    return re.sub(r"[\t\n\r]+", " ", text or "").strip()


def border_lines(archive):
    with zipfile.ZipFile(io.BytesIO(archive)) as files:
        shapes, records = (files.read(next(n for n in files.namelist() if n.endswith(e))) for e in (".shp", ".dbf"))
    first_record, record_size = struct.unpack("<HH", records[8:12])
    pieces, at, row = {}, 100, 0
    while at < len(shapes):
        size = 2 * struct.unpack(">I", shapes[at + 4:at + 8])[0]
        shape = shapes[at + 8:at + 8 + size]
        parts, points = struct.unpack("<II", shape[36:44])
        starts = [*struct.unpack(f"<{parts}I", shape[44:44 + 4 * parts]), points]
        numbers = struct.unpack(f"<{2 * points}d", shape[44 + 4 * parts:44 + 4 * parts + 16 * points])
        corners = list(zip(numbers[::2], numbers[1::2]))
        neighbour = chr(records[first_record + row * record_size + 1])
        pieces.setdefault(neighbour, []).extend(corners[a:b] for a, b in zip(starts, starts[1:]))
        at, row = at + 8 + size, row + 1
    lines = {}
    for neighbour, parts in pieces.items():
        merged = linemerge(MultiLineString(parts))
        if not isinstance(merged, LineString):
            sys.exit(f"the border {neighbour} is not one line")
        lines[neighbour] = list(merged.simplify(BORDER_SIMPLIFIED_DEGREES).coords)
    return lines


def from_the_west(line):
    return line if line[0][0] < line[-1][0] else line[::-1]


class Table:
    def __init__(self, db):
        self.db = db
        self.units = {(a, c): f for a, c, f in db.execute("select auth_name, code, conv_factor from unit_of_measure")}
        self.angles = {(a, c) for a, c in db.execute("select auth_name, code from unit_of_measure where type = 'angle'")}
        self.extents = {
            (a, c): (w, s, e, n, name)
            for a, c, name, s, n, w, e in db.execute(
                "select auth_name, code, name, south_lat, north_lat, west_lon, east_lon from extent"
            )
        }
        self.usages = {}
        for table, a, c, ea, ec in db.execute(
            "select object_table_name, object_auth_name, object_code, extent_auth_name, extent_code from usage"
        ):
            self.usages.setdefault((table, a, str(c)), []).append((ea, ec))
        self.replacements = {}
        for old, new in db.execute(
            """select superseded_auth_name || ':' || superseded_code, replacement_auth_name || ':' || replacement_code
               from supersession where same_source_target_crs = 1"""
        ):
            self.replacements.setdefault(old, []).append(new)
        self.area_ids = {}
        self.areas = []
        self.lines = []
        self.datums = {}
        self.crs_datum = {}
        self.grids = {}
        self.ops = {}
        self.op_datums = {}

    def area(self, table, auth, code):
        ids = []
        for key in self.usages.get((table, auth, str(code)), []):
            if key not in self.extents or None in self.extents[key][:4]:
                continue
            if key not in self.area_ids:
                self.area_ids[key] = len(self.areas)
                self.areas.append(self.extents[key])
            if self.area_ids[key] not in ids:
                ids.append(self.area_ids[key])
        return ",".join(str(i) for i in ids)

    def unit(self, auth, code, value):
        return None if value is None else value * self.units[(auth, code)]

    def arcseconds(self, auth, code, value):
        if auth == "EPSG" and str(code) == "9110":
            degrees, rest = divmod(round(abs(value) * 1e9), 10**9)
            minutes, seconds = divmod(rest, 10**7)
            return math.copysign(degrees * 3600 + minutes * 60 + seconds / 1e5, value)
        return self.unit(auth, code, value) * ARCSEC_PER_RAD

    def geodetic_datums(self):
        for auth, code, name, a, ua, uc, rf, b, ensemble, deprecated in self.db.execute(
            """select d.auth_name, d.code, d.name, e.semi_major_axis, e.uom_auth_name, e.uom_code, e.inv_flattening,
                      e.semi_minor_axis, d.ensemble_accuracy, d.deprecated
               from geodetic_datum d join ellipsoid e on e.auth_name = d.ellipsoid_auth_name and e.code = d.ellipsoid_code
               where d.auth_name in (?, ?)""",
            AUTHORITIES,
        ):
            a = self.unit(ua, uc, a)
            if not rf:
                b = self.unit(ua, uc, b) if b else a
                rf = 0.0 if abs(a - b) < 1e-9 else a / (a - b)
            key = f"{auth}:{code}"
            self.datums[key] = (a, rf)
            self.lines.append(["D", key, clean(name), number(a), number(rf), number(ensemble) if ensemble else "", "d" if deprecated else ""])
        for auth, code, name, ensemble, deprecated in self.db.execute(
            "select auth_name, code, name, ensemble_accuracy, deprecated from vertical_datum where auth_name in (?, ?)",
            AUTHORITIES,
        ):
            self.lines.append(["V", f"{auth}:{code}", clean(name), number(ensemble) if ensemble else "", "d" if deprecated else ""])

    def versions(self):
        families = {system: (metres, list(members)) for system, (metres, members) in VERSIONS.items()}
        for auth, code, metres, ma, mc in self.db.execute(
            """select m.ensemble_auth_name, m.ensemble_code, d.ensemble_accuracy, m.member_auth_name, m.member_code
               from geodetic_datum_ensemble_member m
               join geodetic_datum d on d.auth_name = m.ensemble_auth_name and d.code = m.ensemble_code
               where d.ensemble_accuracy <= ? order by m.ensemble_code, m.sequence""",
            (ENSEMBLES_WORTH_JOINING_METRES,),
        ):
            families.setdefault(f"{auth}:{code}", (metres, []))[1].append(f"{ma}:{mc}")
        for system, (metres, members) in families.items():
            for datum in (system, *members):
                if datum not in self.datums:
                    sys.exit(f"{datum} is no datum in this database")
                self.lines.append(["S", system, datum, number(metres)])

    def former_datums(self):
        used = {datum for pair in self.ops.values() for datum in pair}
        for former, (current, metres, _) in FORMER_DATUMS.items():
            if former in self.datums and former not in used and current in used:
                self.lines.append(["S", current, former, number(metres)])

    def axes(self, auth, code):
        rows = self.db.execute(
            """select orientation, uom_auth_name, uom_code from axis
               where coordinate_system_auth_name = ? and coordinate_system_code = ? order by coordinate_system_order""",
            (auth, code),
        ).fetchall()
        letters = "".join(r[0][0].lower() for r in rows[:2])
        if not rows:
            return letters, 1.0
        key = (rows[0][1], rows[0][2])
        unit = self.units.get(key) or (math.pi / 180 if key in self.angles else 1.0)
        return letters, unit

    def proj_string(self, auth, code, datum):
        with warnings.catch_warnings():
            warnings.simplefilter("ignore")
            try:
                text = pyproj.CRS.from_authority(auth, str(code)).to_proj4()
            except pyproj.exceptions.CRSError:
                return ""
        if not text or "+proj=pipeline" in text:
            return ""
        tokens = [t for t in text.split() if not t.startswith(DROPPED)]
        if any(t.startswith("+datum=") for t in tokens):
            tokens = [t for t in tokens if not t.startswith("+datum=")]
            if not any(t.startswith(ELLIPSOID_TOKENS) for t in tokens):
                a, rf = self.datums[datum]
                tokens.append(f"+a={number(a)}")
                tokens.append(f"+rf={number(rf)}" if rf else f"+b={number(a)}")
        return " ".join(tokens)

    def crs(self):
        kinds = {"geographic 2D": "g", "geographic 3D": "g3", "geocentric": "x"}
        for auth, code, name, kind, csa, csc, da, dc, deprecated in self.db.execute(
            """select auth_name, code, name, type, coordinate_system_auth_name, coordinate_system_code,
                      datum_auth_name, datum_code, deprecated
               from geodetic_crs where auth_name in (?, ?) and type in ('geographic 2D', 'geographic 3D', 'geocentric')""",
            AUTHORITIES,
        ).fetchall():
            key, datum = f"{auth}:{code}", f"{da}:{dc}"
            if datum not in self.datums:
                continue
            self.crs_datum[key] = datum
            axis, unit = self.axes(csa, csc)
            proj = self.proj_string(auth, code, datum) if kinds[kind] != "x" else ""
            self.lines.append(["C", key, kinds[kind], clean(name), datum, self.area("geodetic_crs", auth, code), axis, number(unit), "d" if deprecated else "", proj])
        for auth, code, name, csa, csc, ga, gc, deprecated in self.db.execute(
            """select auth_name, code, name, coordinate_system_auth_name, coordinate_system_code,
                      geodetic_crs_auth_name, geodetic_crs_code, deprecated
               from projected_crs where auth_name in (?, ?)""",
            AUTHORITIES,
        ).fetchall():
            key = f"{auth}:{code}"
            datum = self.crs_datum.get(f"{ga}:{gc}")
            if not datum:
                continue
            self.crs_datum[key] = datum
            axis, unit = self.axes(csa, csc) if csa else ("", 1.0)
            proj = self.proj_string(auth, code, datum)
            self.lines.append(["C", key, "p", clean(name), datum, self.area("projected_crs", auth, code), axis, number(unit), "d" if deprecated else "", proj])
        for auth, code, name, csa, csc, da, dc, deprecated in self.db.execute(
            """select auth_name, code, name, coordinate_system_auth_name, coordinate_system_code,
                      datum_auth_name, datum_code, deprecated
               from vertical_crs where auth_name in (?, ?)""",
            AUTHORITIES,
        ).fetchall():
            axis, unit = self.axes(csa, csc) if csa else ("u", 1.0)
            self.lines.append(["C", f"{auth}:{code}", "v", clean(name), f"{da}:{dc}" if da else "", self.area("vertical_crs", auth, code), axis, number(unit), "d" if deprecated else "", ""])
        for auth, code, name, ha, hc, va, vc, deprecated in self.db.execute(
            """select auth_name, code, name, horiz_crs_auth_name, horiz_crs_code, vertical_crs_auth_name, vertical_crs_code, deprecated
               from compound_crs where auth_name in (?, ?)""",
            AUTHORITIES,
        ):
            horizontal = f"{ha}:{hc}"
            if horizontal not in self.crs_datum:
                continue
            self.lines.append(["K", f"{auth}:{code}", clean(name), horizontal, f"{va}:{vc}", self.area("compound_crs", auth, code), "d" if deprecated else ""])

    def esri_replacements(self):
        replaced = {f"ESRI:{old}": f"{auth}:{new}" for old, auth, new in self.db.execute(
            """select deprecated_code, replacement_auth_name, replacement_code from deprecation
               where deprecated_auth_name = 'ESRI' and replacement_auth_name = 'EPSG' and table_name in ('geodetic_crs', 'projected_crs')""")}
        for line in self.lines:
            if line[0] == "C" and line[1] in replaced:
                line[4] = self.crs_datum.get(replaced[line[1]], line[4])

    def datum_pair(self, sa, sc, ta, tc):
        source, target = self.crs_datum.get(f"{sa}:{sc}"), self.crs_datum.get(f"{ta}:{tc}")
        if not source or not target or source == target:
            return None
        return source, target

    def add_op(self, table, auth, code, name, pair, accuracy, kind, params):
        key = f"{auth}:{code}"
        if key in EXCLUDED_OPERATIONS:
            return
        self.ops[key] = pair
        accuracy = number(accuracy) if accuracy is not None else ""
        self.lines.append(["O", key, kind, clean(name), pair[0], pair[1], accuracy, self.area(table, auth, code), "", params])

    def helmert(self):
        for row in self.db.execute(
            """select h.auth_name, h.code, h.name, m.name, h.source_crs_auth_name, h.source_crs_code,
                      h.target_crs_auth_name, h.target_crs_code, h.accuracy,
                      h.tx, h.ty, h.tz, h.translation_uom_auth_name, h.translation_uom_code,
                      h.rx, h.ry, h.rz, h.rotation_uom_auth_name, h.rotation_uom_code,
                      h.scale_difference, h.scale_difference_uom_auth_name, h.scale_difference_uom_code,
                      h.px, h.py, h.pz, h.pivot_uom_auth_name, h.pivot_uom_code
               from helmert_transformation_table h
               join coordinate_operation_method m on m.auth_name = h.method_auth_name and m.code = h.method_code
               where h.deprecated = 0 and h.auth_name in (?, ?)""",
            AUTHORITIES,
        ).fetchall():
            auth, code, name, method, sa, sc, ta, tc, accuracy = row[:9]
            if "compound" in method:
                continue
            pair = self.datum_pair(sa, sc, ta, tc)
            if not pair:
                continue
            tx, ty, tz, tua, tuc, rx, ry, rz, rua, ruc, ds, sua, suc, px, py, pz, pua, puc = row[9:]
            translation = [self.unit(tua, tuc, v) for v in (tx, ty, tz)]
            rotation = [self.unit(rua, ruc, v) * ARCSEC_PER_RAD if v is not None else 0.0 for v in (rx, ry, rz)]
            scale = self.unit(sua, suc, ds) * 1e6 if ds is not None else 0.0
            if "Coordinate Frame" in method or "(CF" in method:
                rotation = [-v for v in rotation]
            params = [*translation, *rotation, scale]
            if "Molodensky-Badekas" in method:
                params += [self.unit(pua, puc, v) for v in (px, py, pz)]
            kind = "m" if "full matrix" in method else "h"
            self.add_op("helmert_transformation", auth, code, name, pair, accuracy, kind, " ".join(number(v) for v in params))

    def grid_ops(self):
        alternatives = {
            row[0]: row[1:]
            for row in self.db.execute(
                """select original_grid_name, proj_grid_name, inverse_direction, url, open_license
                   from grid_alternatives where proj_method in ('hgridshift', 'gridshift', 'tinshift') and proj_grid_format in ('GTiff', 'JSON')"""
            )
        }
        for auth, code, name, sa, sc, ta, tc, accuracy, grid in self.db.execute(
            """select auth_name, code, name, source_crs_auth_name, source_crs_code,
                      target_crs_auth_name, target_crs_code, accuracy, grid_name
               from grid_transformation where deprecated = 0 and auth_name in (?, ?) and method_code <> '1137'""",
            AUTHORITIES,
        ).fetchall():
            if grid not in alternatives:
                continue
            pair = self.datum_pair(sa, sc, ta, tc)
            if not pair:
                continue
            file, inverse, url, open_license = alternatives[grid]
            if file.startswith("nl_nsgi_rdtrans"):
                self.add_op("grid_transformation", auth, code, name, pair, accuracy, "r", "")
                continue
            self.grids[file] = (url, open_license)
            self.add_op("grid_transformation", auth, code, name, pair, accuracy, "g", f"{file} {1 if inverse else 0}")

    def other_ops(self):
        meridians = {
            f"{auth}:{code}": self.arcseconds(ua, uc, lon)
            for auth, code, ua, uc, lon in self.db.execute(
                """select d.auth_name, d.code, p.uom_auth_name, p.uom_code, p.longitude
                   from geodetic_datum d join prime_meridian p
                   on d.prime_meridian_auth_name = p.auth_name and d.prime_meridian_code = p.code"""
            )
        }
        for auth, code, name, method, sa, sc, ta, tc, accuracy, v1, u1a, u1c, v2, u2a, u2c in self.db.execute(
            """select auth_name, code, name, method_code, source_crs_auth_name, source_crs_code,
                      target_crs_auth_name, target_crs_code, accuracy,
                      param1_value, param1_uom_auth_name, param1_uom_code, param2_value, param2_uom_auth_name, param2_uom_code
               from other_transformation where deprecated = 0 and auth_name in (?, ?) and method_code in ('9601', '9618', '9619')""",
            AUTHORITIES,
        ).fetchall():
            pair = self.datum_pair(sa, sc, ta, tc)
            if not pair:
                continue
            if str(method) == "9601":
                longitude = self.arcseconds(u1a, u1c, v1) + meridians[pair[1]] - meridians[pair[0]]
                kind, params = ("o", f"0 {number(longitude)}") if abs(longitude) > 1e-8 else ("i", "")
                self.add_op("other_transformation", auth, code, name, pair, 0.0 if accuracy is None else accuracy, kind, params)
            else:
                latitude = self.unit(u1a, u1c, v1) * ARCSEC_PER_RAD
                longitude = self.unit(u2a, u2c, v2) * ARCSEC_PER_RAD
                self.add_op("other_transformation", auth, code, name, pair, accuracy, "o", f"{number(latitude)} {number(longitude)}")

    def all_op_datums(self):
        for auth, code, sa, sc, ta, tc in self.db.execute(
            """select auth_name, code, source_crs_auth_name, source_crs_code, target_crs_auth_name, target_crs_code
               from coordinate_operation_view"""
        ):
            self.op_datums[f"{auth}:{code}"] = (self.crs_datum.get(f"{sa}:{sc}"), self.crs_datum.get(f"{ta}:{tc}"))

    def is_conversion(self, step):
        auth, code = step.split(":", 1)
        return self.db.execute("select 1 from conversion_table where auth_name = ? and code = ?", (auth, code)).fetchone() is not None

    def keeps_datum(self, step):
        if self.is_conversion(step):
            return True
        source, target = self.op_datums.get(step, (None, None))
        return source is not None and source == target

    def chain(self, steps, pair):
        datum, legs = pair[0], []
        for step in steps:
            if step in self.ops:
                source, target = self.ops[step]
                if datum == source:
                    legs.append(step)
                    datum = target
                elif datum == target:
                    legs.append("-" + step)
                    datum = source
                else:
                    return None
            elif not self.keeps_datum(step):
                return None
        return legs if legs and datum == pair[1] else None

    def concatenated(self):
        self.all_op_datums()
        steps = {}
        for oa, oc, sa, sc in self.db.execute(
            """select operation_auth_name, operation_code, step_auth_name, step_code
               from concatenated_operation_step order by operation_auth_name, operation_code, step_number"""
        ):
            steps.setdefault(f"{oa}:{oc}", []).append(f"{sa}:{sc}")
        for auth, code, name, sa, sc, ta, tc, accuracy in self.db.execute(
            """select auth_name, code, name, source_crs_auth_name, source_crs_code, target_crs_auth_name, target_crs_code, accuracy
               from concatenated_operation where deprecated = 0 and auth_name in (?, ?, ?)""",
            CHAINS_OF_PUBLISHED_STEPS,
        ).fetchall():
            pair = self.datum_pair(sa, sc, ta, tc)
            legs = pair and self.chain(steps.get(f"{auth}:{code}", []), pair)
            if legs:
                self.add_op("concatenated_operation", auth, code, name, pair, accuracy, "c", " ".join(legs))

    def superseded(self):
        for line in self.lines:
            if line[0] == "O" and any(new in self.ops for new in self.replacements.get(line[1], [])):
                line[8] = "p" if line[1] in WITHOUT_SWISS_GRID else "s"

    def predecessors(self):
        for line in self.lines:
            file = line[9] if line[0] == "O" and line[2] == "g" else ""
            if file.startswith("us_noaa_") and not file.startswith("us_noaa_nadcon5_") and not line[8]:
                line[8] = "p"

    def aliases(self):
        known = {line[1] for line in self.lines if line[0] in "CK"}
        seen = set()
        for auth, code, alias in self.db.execute(
            """select auth_name, code, alt_name from alias_name
               where table_name in ('geodetic_crs', 'projected_crs', 'compound_crs')
               order by auth_name, code, source"""
        ):
            key = f"{auth}:{code}"
            if key in known and (alias, key) not in seen and "see alias remarks" not in alias:
                seen.add((alias, key))
                self.lines.append(["N", key, clean(alias)])

    def preferred(self):
        operations = {line[1]: (line[4], line[5]) for line in self.lines if line[0] == "O"}
        for first, last, steps, reason in PREFERRED:
            at = first
            for step in steps:
                source, target = operations[step]
                if at not in (source, target):
                    sys.exit(f"{step} does not continue from {at}")
                at = target if source == at else source
            if at != last:
                sys.exit(f"the preferred route from {first} ends at {at}, not {last}")
            self.lines.append(["P", first, last, " ".join(steps), reason])

    def neighbours(self, archive):
        lines = border_lines(archive)
        alaska, canada, mexico = (from_the_west(lines[k]) for k in "ACM")
        for prefix, ring in (
            ("ca_", alaska + PACIFIC_OFF_BRITISH_COLUMBIA + canada + GULF_OF_MAINE_LINE_OF_1984 + ATLANTIC_AND_ARCTIC_OFF_CANADA),
            ("mx_", mexico + SEAS_OFF_MEXICO),
        ):
            self.lines.append(["B", prefix, str(BORDER_WITHIN_METRES), " ".join(f"{number(round(lon, 4))} {number(round(lat, 4))}" for lon, lat in ring)])

    def build(self, borders):
        self.geodetic_datums()
        self.versions()
        self.crs()
        self.esri_replacements()
        self.helmert()
        self.grid_ops()
        self.other_ops()
        self.concatenated()
        self.former_datums()
        self.superseded()
        self.predecessors()
        self.preferred()
        self.aliases()
        self.neighbours(borders)
        for file, (url, open_license) in sorted(self.grids.items()):
            self.lines.append(["F", file, url or "", "1" if open_license else "0"])
        for index, (w, s, e, n, name) in enumerate(self.areas):
            self.lines.append(["A", str(index), number(w), number(s), number(e), number(n), clean(name)])

    def header(self):
        meta = dict(self.db.execute("select key, value from metadata"))
        return [
            f"#{FORMAT}\tEPSG {meta['EPSG.VERSION']}\tESRI {meta['ESRI.VERSION']}\tPROJ {meta['PROJ.VERSION']}",
            f"# EPSG Geodetic Parameter Dataset {meta['EPSG.VERSION']} ({meta['EPSG.DATE']}), © International Association of Oil & Gas Producers (IOGP).",
            "# A subset used under the EPSG Terms of Use, https://epsg.org/terms-of-use.html. Values are unchanged or in a numerically equivalent form.",
            f"# Esri projection engine data, {meta['ESRI.VERSION']} ({meta['ESRI.DATE']}), © Esri, Apache License 2.0, https://github.com/Esri/projection-engine-db-doc.",
            f"# Taken from the database of PROJ {meta['PROJ.VERSION']} (MIT licence, https://proj.org) by scripts/crs_table.py.",
            "# The borders of the United States, simplified from the TIGER/Line files of the U.S. Census Bureau (public domain).",
        ]


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--db", default=str(Path(pyproj.datadir.get_data_dir()) / "proj.db"))
    parser.add_argument("--out", default=str(Path(__file__).resolve().parent.parent / "assets" / "crs" / "crs.tsv.gz"))
    parser.add_argument("--borders", default=BORDERS_OF_THE_UNITED_STATES)
    args = parser.parse_args()
    if args.borders.startswith("https:"):
        with urllib.request.urlopen(args.borders) as answer:
            borders = answer.read()
    else:
        borders = Path(args.borders).read_bytes()
    table = Table(sqlite3.connect(args.db))
    table.build(borders)
    text = "\n".join(table.header() + ["\t".join(line) for line in table.lines]) + "\n"
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    with open(out, "wb") as raw, gzip.GzipFile(fileobj=raw, mode="wb", compresslevel=9, mtime=0, filename="") as zipped:
        zipped.write(text.encode())
    counts = {}
    for line in table.lines:
        counts[line[0]] = counts.get(line[0], 0) + 1
    print(out, len(text), out.stat().st_size, counts, file=sys.stderr)


if __name__ == "__main__":
    main()
