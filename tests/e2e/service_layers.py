"""Exercise catalogue defaults in Open CAD Studio, without internet.

Replay a small WMS on loopback in an isolated profile. Its first layer is
land use, while the NRW catalogue entry promises parcels then buildings.
The advertised order is deliberately different from the drawing order.
The WFS offers roads first and has retired a former building type.
Set OCS_BIN and OCS_BUNDLED_PLUGINS_DIR as in infra_objects.py.
"""
import json
import os
import struct
import tempfile
import threading
import zlib
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

from infra_objects import drawing

ROOT = Path(__file__).resolve().parents[2]
CAPS = b"""<WMS_Capabilities version="1.3.0">
<Capability><Layer>
  <Layer><Name>land</Name><Title>Land use</Title><CRS>EPSG:25832</CRS></Layer>
  <Layer><Name>adv_alkis_gebaeude</Name><Title>Buildings</Title><CRS>EPSG:3857</CRS></Layer>
  <Layer><Name>adv_alkis_flurstuecke</Name><Title>Parcels</Title><CRS>EPSG:3857 EPSG:25832</CRS></Layer>
  <Layer><Name>other</Name><CRS>EPSG:28992</CRS></Layer>
  <Layer><Name>stadt:Gr&#252;n 1</Name><Title>Green space</Title><CRS>EPSG:25832</CRS></Layer>
  <Layer><Name>overview</Name><Title>Parcels + Buildings</Title><CRS>EPSG:25832</CRS></Layer>
  <Layer><Name>east</Name><CRS>EPSG:32632 EPSG:4326</CRS></Layer>
  <Layer><Name>west</Name><CRS>epsg:32632 CRS:84</CRS></Layer>
  <Layer><Name>north</Name><CRS>https://crs.example.test/defs/World/4326 EPSG:25832</CRS></Layer>
  <Layer><Name>south</Name><CRS>https://crs.example.test/defs/world/4326 EPSG:25832</CRS></Layer>
  <Layer><Name>lonlat</Name><CRS>CRS:84</CRS></Layer>
  <Layer><Name>latlon</Name><CRS>EPSG:4326</CRS></Layer>
  <Layer><Name>mercator</Name><CRS>EPSG:900913</CRS></Layer>
</Layer></Capability></WMS_Capabilities>"""
WFS = b"""<WFS_Capabilities version="2.0.0"><FeatureTypeList>
  <FeatureType><Name>test:road</Name><DefaultCRS>EPSG:25832</DefaultCRS></FeatureType>
  <FeatureType><Name>test:building</Name><DefaultCRS>EPSG:25832</DefaultCRS></FeatureType>
</FeatureTypeList></WFS_Capabilities>"""


def tile(width, height):
    """Tiny grayscale PNG. Reprojection changes the requested dimensions."""
    assert 0 < width <= 16 and 0 < height <= 16

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

    header = struct.pack(">IIBBBBB", width, height, 8, 0, 0, 0, 0)
    pixels = zlib.compress((b"\x00" + b"\x80" * width) * height)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", pixels) + chunk(b"IEND", b"")


class Service(BaseHTTPRequestHandler):
    def do_GET(self):
        query = parse_qs(urlsplit(self.path).query, keep_blank_values=True)
        if query["REQUEST"] == ["GetCapabilities"]:
            content = WFS if query["SERVICE"] == ["WFS"] else CAPS
            mime = "text/xml"
        elif query["REQUEST"] == ["GetFeature"]:
            self.server.types.extend(query["TYPENAMES"])
            x0, y0, x1, y1 = map(float, query["BBOX"][0].split(",")[:4])
            ring = [[x0, y0], [x0, y1], [x1, y1], [x1, y0], [x0, y0]]
            building = {"type": "Feature", "properties": {"id": "B12"},
                        "geometry": {"type": "Polygon", "coordinates": [ring]}}
            content = json.dumps({"type": "FeatureCollection", "features": [building]}).encode()
            mime = "application/json"
        else:
            self.server.maps.append(query)
            content, mime = tile(int(query["WIDTH"][0]), int(query["HEIGHT"][0])), "image/png"
        self.send_response(200)
        self.send_header("Content-Type", mime)
        self.send_header("Content-Length", str(len(content)))
        self.end_headers()
        self.wfile.write(content)

    def log_message(self, *args):
        pass


def check(root, server):
    catalogue = json.loads((ROOT / "assets/servers/world.json").read_text(encoding="utf-8"))
    nrw = next(s for s in catalogue if s["id"] == "w-de-nw-geobasisnrw-alkis-25832")
    config = root / "OpenCADStudio" / "open-infra"
    config.mkdir(parents=True)
    local = dict(id="fixture-nrw", name="NRW", kind="wms", region="DE",
                 url=f"http://127.0.0.1:{server.server_port}/maps", default_layer=nrw["default_layer"])
    bare = dict(local, id="bare", default_layer="")
    stale = dict(local, id="stale", default_layer="land,missing")
    vector = dict(local, id="buildings", kind="wfs", default_layer="old:building")
    saved = dict(vector, id="saved", default_layer="TEST:BUILDING")
    exact = dict(vector, id="chosen", default_layer="test:Building", exact_layer=True)
    city = dict(local, id="city", url=local["url"].replace("/maps", "/city"))
    # Older versions gave two choices from the same service the same ID.
    # A third preset already owns the first available-looking suffix.
    second = dict(local, default_layer="land")
    reserved = dict(local, id="fixture-nrw-2", default_layer="other")
    profile = json.dumps([local, second, reserved, bare, stale, vector, saved, exact, city])
    (config / "servers.json").write_text(profile, encoding="utf-8")
    path = root / "site.dwg"
    with drawing(root) as (send, run):
        run("GIS_SITE 6.95697 50.94130 1 1 EPSG:25832", "location")
        run("GIS_SERVICES SEARCH=fixture-nrw", "options")
        result = json.loads((config / "api/options.json").read_text(encoding="utf-8"))
        options = {s["default_layer"]: s["id"] for s in result["data"]["services"]}
        assert options[nrw["default_layer"]] == "fixture-nrw" and options["other"] == "fixture-nrw-2"
        assert len(set(options.values())) == 3, options
        for idx, cmd in enumerate(("GIS_SERVICE_LOAD DIENST=fixture-nrw RESOLUTIE=1",
                                   "GIS_Q_SERVER fixture-nrw RES=1")):
            server.maps.clear()
            run(cmd, f"combined{idx}")
            request, = server.maps
            assert request["LAYERS"] == ["adv_alkis_flurstuecke,adv_alkis_gebaeude"], request
            # Only the parcels support the project CRS. Both support 3857.
            assert request["CRS"] == ["EPSG:3857"], request
            run(cmd + " LAAG=land", f"single{idx}")
            assert server.maps[-1]["LAYERS"] == ["land"], server.maps
            before = send("query")["entities"]
            assert len(before) == 2 * (idx + 1), before
            server.maps.clear()
            for n, names in enumerate(("adv_alkis_flurstuecke,missing", "unknown", "land,other", "land,,land")):
                key = f"invalid{idx}_{n}"
                run(cmd + " LAAG=" + names, key, success=False)
                result = json.loads((config / "api" / (key + ".json")).read_text(encoding="utf-8"))
                assert names.split(",")[-1] in result["message"], result
            assert not server.maps and send("query")["entities"] == before
        run("GIS_SERVICE_LOAD DIENST=stale", "stale", success=False)
        assert not server.maps and send("query")["entities"] == before
        run('GIS_SERVICE_LOAD DIENST=stale LAAG="stadt:Grün 1, land" RESOLUTION=1', "override")
        run("GIS_Q_SERVER bare RES=1", "fallback")
        run(f"GIS_SERVICE_LOAD SERVICE={options['land']} RESOLUTION=1", "second")
        run(f"GIS_Q_SERVER {options['land']} RES=1", "quick-second")
        assert [q["LAYERS"] for q in server.maps] == [["stadt:Grün 1,land"], ["land"], ["land"], ["land"]], server.maps
        before = send("query")["entities"]
        run("GIS_SERVICE_LOAD DIENST=buildings", "retired", success=False)
        run("GIS_Q_SERVER buildings LAAG=test:removed", "missing", success=False)
        # A saved choice vanished, but a different type remains whose
        # name differs only in case. A scripted load must not substitute it.
        run("GIS_Q_SERVER chosen", "quick_case", success=False)
        run("GIS_SERVICE_LOAD DIENST=chosen", "service_case", success=False)
        assert not server.types and send("query")["entities"] == before
        run("GIS_Q_SERVER buildings LAYER=test:building", "building")
        run("GIS_Q_SERVER saved", "saved")
        assert server.types == ["test:building", "test:building"], server.types
        run("GIS_Q_SERVER bare LAAG=overview RES=1", "standalone")
        assert not send("save", path=str(path)).get("dropped_on_save")
    with drawing(root, path) as (send, run):
        run("GIS_Q_SERVER city RES=1", "city")
        # The same transformation does not guarantee a common WMS identifier.
        server.maps.clear()
        run("GIS_Q_SERVER bare LAAG=lonlat,latlon RES=1", "no_common", success=False)
        assert not server.maps
        for choice, code in (("east,west", "EPSG:32632"), ("mercator", "EPSG:900913"),
                             ("lonlat", "CRS:84"), ("latlon", "EPSG:4326")):
            run(f"GIS_Q_SERVER bare LAAG={choice} RES=1", code.replace(":", "_"))
            assert server.maps[-1]["CRS"] == [code], server.maps[-1]
        # WMS 1.3.0 requests the same site in opposite axis orders.
        for request, (x, y) in zip(server.maps[-2:], [(6.95697, 50.94130), (50.94130, 6.95697)]):
            x0, y0, x1, y1 = map(float, request["BBOX"][0].split(","))
            assert x0 < x < x1 and y0 < y < y1, request
        assert not send("save", path=str(path)).get("dropped_on_save")
    with drawing(root, path) as (send, run):
        layers = [e["layer"] for e in send("query")["entities"]]
        assert layers.count("GIS-BUILDING") == 2, layers
        assert len(layers) == 16 and len(set(layers)) == 10, layers
        # Standalone map, two imports of the same combination and a
        # separate service with the same advertised names and titles.
        same_title = [l for l in layers if "PARCELS" in l and "BUILDINGS" in l]
        assert same_title.count("GIS-WMS-PARCELS_+_BUILDINGS") == 1, layers
        assert len(same_title) == 4 and len(set(same_title)) == 3, layers
        # A saved DWG must recognise its own combination the next time.
        original = next(l for l in same_title if same_title.count(l) == 2)
        run("GIS_Q_SERVER fixture-nrw RES=1", "reload")
        repeated = [e["layer"] for e in send("query")["entities"]]
        assert repeated.count(original) == 3 and set(repeated) == set(layers), repeated
        # A drafter renames the map and reuses the old name for linework.
        # Reloading should follow the original layer through a DWG save.
        send("run", cmd=f"RENAME LAYER {original} NRW-BASEMAP")
        send("run", cmd=f"-LAYER M {original} ")
        send("run", cmd="LINE 1,1 2,2 ")
        send("run", cmd="-LAYER S 0 ")
        assert not send("save", path=str(path)).get("dropped_on_save")
    with drawing(root, path) as (send, run):
        def verify_layers(expected):
            rows = send("query")["entities"]
            on_old_layer = [e["type"] for e in rows if e["layer"] == original]
            assert on_old_layer == ["Line"], (expected, on_old_layer)
            assert sum(e["layer"] == "NRW-BASEMAP" for e in rows) == expected, rows

        verify_layers(3)
        run("GIS_Q_SERVER fixture-nrw RES=1", "renamed")
        verify_layers(4)
        # After deletion, even the suggested name is already in use.
        send("run", cmd="-LAYER UNLOCK NRW-BASEMAP ")
        send("run", cmd="LAYDEL NRW-BASEMAP")
        verify_layers(0)
        before = {e["layer"] for e in send("query")["entities"]}
        run("GIS_SERVICE_LOAD DIENST=fixture-nrw RESOLUTIE=1", "replacement")
        verify_layers(0)
        replacement, = {e["layer"] for e in send("query")["entities"]} - before
        run("GIS_Q_SERVER fixture-nrw RES=1", "after_deletion")
        assert sum(e["layer"] == replacement for e in send("query")["entities"]) == 2
        # An EPSG authority is case-insensitive. A URI path is not.
        run("GIS_SITE 6.95697 50.94130 1 1 EPSG:3857", "mercatorSite")
        run("GIS_Q_SERVER bare LAAG=north,south RES=1", "uri")
        assert server.maps[-1]["CRS"] == ["EPSG:25832"], server.maps[-1]
    assert (config / "servers.json").read_text(encoding="utf-8") == profile
    print("WMS combinations, individual choices and WFS feature types survived reopening.")


if __name__ == "__main__":
    os.environ["NO_PROXY"] = os.environ["no_proxy"] = "127.0.0.1"
    with HTTPServer(("127.0.0.1", 0), Service) as server, tempfile.TemporaryDirectory() as work:
        server.maps = []
        server.types = []
        worker = threading.Thread(target=server.serve_forever)
        worker.start()
        try:
            check(Path(work), server)
        finally:
            server.shutdown()
            worker.join()
