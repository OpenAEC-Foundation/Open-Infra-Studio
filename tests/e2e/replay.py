import json
import re
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qsl, quote, unquote, urlencode

FORMS = Path(__file__).resolve().parents[1] / "data" / "forms"
AHEAD_OF_THE_PROGRAM = 1000
CRS84 = "http://www.opengis.net/def/crs/OGC/1.3/CRS84"
EPSG = "http://www.opengis.net/def/crs/EPSG/0/"


def grow(coordinates, e):
    if coordinates and isinstance(coordinates[0], (int, float)):
        x, y = coordinates[0], coordinates[1]
        e[:] = [min(e[0], x), min(e[1], y), max(e[2], x), max(e[3], y)]
    else:
        for c in coordinates or []:
            grow(c, e)
    return e


def extent(coordinates):
    return grow(coordinates, [float("inf"), float("inf"), float("-inf"), float("-inf")])


def meets(e, b):
    return e[0] <= b[2] and e[2] >= b[0] and e[1] <= b[3] and e[3] >= b[1]


def segment_meets(p, q, b):
    enters, leaves = 0.0, 1.0
    for axis in (0, 1):
        step, low, high = q[axis] - p[axis], b[axis] - p[axis], b[axis + 2] - p[axis]
        if step == 0:
            if low > 0 or high < 0:
                return False
        else:
            enters, leaves = max(enters, min(low / step, high / step)), min(leaves, max(low / step, high / step))
    return enters <= leaves


def lines_in(coordinates):
    return [coordinates] if isinstance(coordinates[0][0], (int, float)) else [line for c in coordinates for line in lines_in(c)]


def shape_meets(coordinates, b):
    if isinstance(coordinates[0], (int, float)):
        return meets(extent(coordinates), b)
    segments = [(p, q) for line in lines_in(coordinates) for p, q in zip(line, line[1:])]
    if any(segment_meets(p, q, b) for p, q in segments):
        return True
    if any(line[0] != line[-1] for line in lines_in(coordinates)):
        return False
    crossed = [p for p, q in segments if (p[1] > b[1]) != (q[1] > b[1]) and b[0] < p[0] + (b[1] - p[1]) * (q[0] - p[0]) / (q[1] - p[1])]
    return len(crossed) % 2 == 1


def condition(where):
    if where == "1=1":
        return lambda attributes: True
    if " AND " in where:
        parts = [condition(part) for part in where.split(" AND ")]
        return lambda attributes: all(part(attributes) for part in parts)
    if where.endswith(" IS NULL"):
        return lambda attributes: attributes.get(where.removesuffix(" IS NULL")) is None
    if listed := re.fullmatch(r"(\w+) IN \((.*)\)", where):
        field, values = listed[1], json.loads("[" + listed[2].replace("'", '"') + "]")
        return lambda attributes: attributes.get(field) in values
    field, value = where.split(" > ")
    return lambda attributes: (attributes.get(field) or 0) > float(value)


def numbers(text):
    return [float(n) for n in text.split(",")]


def esri_coordinates(g):
    if "x" in g:
        return [g["x"], g["y"]]
    return g.get("paths") or g.get("rings")


def signed_area(ring):
    return sum(p[0] * q[1] - q[0] * p[1] for p, q in zip(ring, ring[1:] + ring[:1])) / 2


def esri_geometry(g):
    t, c = g["type"], g["coordinates"]
    if t == "Point":
        return {"x": c[0], "y": c[1]}
    if t == "LineString":
        return {"paths": [c]}
    if t == "MultiLineString":
        return {"paths": c}
    polygons = [c] if t == "Polygon" else c
    rings = []
    for polygon in polygons:
        for i, ring in enumerate(polygon):
            clockwise = signed_area(ring) < 0
            rings.append(ring if clockwise == (i == 0) else ring[::-1])
    return {"rings": rings}


class Ogc:
    def __init__(self, recorded, storage):
        self.storage = EPSG + storage.split(":")[1]
        self.records = sorted(({"id": f["id"], "served": f, "lonlat": recorded["lonlat"][f["id"]],
                                "extent": extent(f["geometry"]["coordinates"]),
                                "lonlat_extent": extent(recorded["lonlat"][f["id"]])} for f in recorded["features"]), key=lambda r: r["id"])

    def placed(self, record, crs):
        if crs == self.storage:
            return record["served"]
        return {**record["served"], "geometry": {**record["served"]["geometry"], "coordinates": record["lonlat"]}}

    def answer(self, replay, base, path, query):
        if path.endswith("/conformance"):
            return 200, {"conformsTo": ["http://www.opengis.net/spec/ogcapi-features-1/1.0/conf/core"]}, {}
        if "/collections/" not in path:
            return 404, {}, {}
        rest = path.split("/collections/", 1)[1]
        collection, _, items = rest.partition("/items")
        if not _:
            href = f"{base}/collections/{quote(collection)}/items?f=geojson"
            return 200, {"id": collection, "crs": [CRS84, self.storage], "storageCrs": self.storage,
                         "links": [{"rel": "items", "type": "application/geo+json", "href": href}]}, {}
        crs = query.get("crs", CRS84)
        header = {"Content-Crs": f"<{crs}>"}
        if items.startswith("/"):
            record = next((r for r in self.records if r["id"] == items[1:]), None)
            return (200, self.placed(record, crs), header) if record else (404, {}, {})
        chosen = self.records
        if "bbox" in query:
            b = numbers(query["bbox"])
            bbox_crs = query.get("bbox-crs")
            if bbox_crs == self.storage:
                chosen = [r for r in chosen if meets(r["extent"], b)]
            elif bbox_crs == EPSG + "4326":
                chosen = [r for r in chosen if meets(r["lonlat_extent"], [b[1], b[0], b[3], b[2]])]
            else:
                chosen = [r for r in chosen if meets(r["lonlat_extent"], b)]
        start = int(query.get("startIndex", 0))
        size = min(int(query.get("limit", 10)), replay.cap)
        page = [self.placed(r, crs) for r in chosen[start:start + size]]
        replay.paged()
        body = {"type": "FeatureCollection", "features": page, "numberReturned": len(page), "numberMatched": len(chosen), "links": []}
        if start + len(page) < len(chosen):
            kept = {k: v for k, v in query.items() if k != "startIndex"}
            body["links"] = [{"rel": "next", "type": "application/geo+json", "href": f"{base}{path}?{urlencode(kept)}&startIndex={start + len(page)}"}]
        return 200, body, header


class Arcgis:
    def __init__(self, layer, features):
        self.layer = layer
        self.oid = layer.get("objectIdField") or next(f["name"] for f in layer["fields"] if f["type"] == "esriFieldTypeOID")
        self.records = sorted(({"served": f, "extent": extent(esri_coordinates(f["geometry"]))} for f in features),
                              key=lambda r: r["served"]["attributes"][self.oid])

    @classmethod
    def of(cls, collection, wkid):
        names = sorted({k for f in collection["features"] for k in f["properties"]} - {"OBJECTID"})
        kind = lambda k: "esriFieldTypeDouble" if any(isinstance(f["properties"].get(k), float) for f in collection["features"]) else (
            "esriFieldTypeInteger" if all(isinstance(f["properties"].get(k), (int, type(None))) for f in collection["features"]) else "esriFieldTypeString")
        fields = [{"name": "OBJECTID", "type": "esriFieldTypeOID"}] + [{"name": k, "type": kind(k)} for k in names]
        layer = {"objectIdField": "OBJECTID", "supportedQueryFormats": "JSON, geoJSON", "hasZ": False, "fields": fields,
                 "extent": {"spatialReference": {"wkid": wkid}}}
        features = [{"attributes": {"OBJECTID": i + 1, **f["properties"]}, "geometry": esri_geometry(f["geometry"])}
                    for i, f in enumerate(collection["features"])]
        return cls(layer, features)

    def answer(self, replay, base, path, query):
        if not path.endswith("/query"):
            return 200, {**self.layer, "maxRecordCount": replay.cap, "advancedQueryCapabilities": {"supportsPagination": True, "supportsOrderBy": True}}, {}
        b = numbers(query["geometry"])
        chosen = [r for r in self.records if meets(r["extent"], b)]
        asked = condition(query.get("where", "1=1"))
        chosen = [r for r in chosen if asked(r["served"]["attributes"])]
        if query.get("returnCountOnly") == "true":
            return 200, {"count": len(chosen)}, {}
        offset = int(query.get("resultOffset", 0))
        size = min(int(query.get("resultRecordCount", replay.cap)), replay.cap)
        replay.paged()
        page = [r["served"] for r in chosen[offset:offset + size]]
        return 200, {"features": page, "exceededTransferLimit": offset + size < len(chosen)}, {}


def as_if_proven(form):
    meaning = form["meaning"]
    claims = [c for c, made in (("kind", "kind" in meaning or "kind_from" in meaning), ("identifier", bool(meaning.get("identifier"))), ("status", "status" in meaning), ("start", "start" in meaning)) if made]
    for name, source in meaning.get("properties", {}).items():
        claims.append(f"properties.{name}")
        if "unit" in source and "from" in source:
            claims.append(f"properties.{name}.unit")
        if "datum" in source or "datum_field" in source:
            claims.append(f"properties.{name}.datum")
    claims += [f"relations.{role}" for role in meaning.get("relations", {})]
    return dict(form, meaning=dict(meaning, evidence={c: {"says": "made for this test", "at": "layer"} for c in claims}))


def made_here(form, path, root):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(form))
    hosts = root / "OpenCADStudio" / "open-infra" / "hosts.json"
    hosts.parent.mkdir(parents=True, exist_ok=True)
    known = json.loads(hosts.read_text()) if hosts.exists() else {}
    beginning = "/".join(form["url"].split("/")[:3]) + "/"
    hosts.write_text(json.dumps({**known, f"form:{path.resolve()}": {"made_for": [beginning], "asks": [form["url"]], "hosts": {"127.0.0.1": "this_computer"}}}))
    return path


class Replay:
    def __init__(self, cap=20):
        self.cap, self.silent_page, self.sources, self.pages = cap, None, {}, 0
        replay = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                target, _, raw = self.path.partition("?")
                name, _, path = unquote(target).lstrip("/").partition("/")
                source = replay.sources.get(name)
                status, body, headers = source.answer(replay, f"http://{replay.host}/{name}", "/" + path, dict(parse_qsl(raw, keep_blank_values=True))) if source else (404, {}, {})
                if replay.pages == replay.silent_page:
                    self.connection.recv(1)
                    return
                data = json.dumps(body).encode()
                self.send_response(status)
                for k, v in {"Content-Type": "application/json", "Content-Length": str(len(data)), **headers}.items():
                    self.send_header(k, v)
                self.end_headers()
                self.wfile.write(data)

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.host = f"127.0.0.1:{self.server.server_port}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def paged(self):
        self.pages += 1

    def form(self, form, name, source, folder):
        self.sources[name] = source
        form = dict(form, revision=form["revision"] + AHEAD_OF_THE_PROGRAM)
        form["url"] = f"http://{self.host}/{name}" + ("/arcgis/rest/services/x/FeatureServer" if isinstance(source, Arcgis) else "")
        return made_here(form, folder / f"{form['id']}.json", folder.parent)

    def recorded(self, name, folder, proven=False):
        form = json.loads((FORMS / f"{name}.json").read_text())
        form = as_if_proven(form) if proven else form
        served = json.loads((FORMS / "served" / f"{name}.json").read_text())
        source = Ogc(served, form["request_crs"]) if "lonlat" in served else Arcgis(served["layer"], served["features"])
        return self.form(form, name, source, folder), served

    def close(self):
        self.server.shutdown()
