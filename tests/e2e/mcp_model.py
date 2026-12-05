#!/usr/bin/env python3
"""Large model test through the MCP server of Open CAD Studio, as an AI agent
would build it.

Starts `OpenCADStudio --mcp` (stdio), picks a running Open CAD Studio window
with both Open Infra plugins (session id or drawing name: --venster) and
builds in an empty metric drawing with the plugins' AI tools (`commands`,
`run`, `status`; see docs/ai-tools.md), called with `ocs_execute` and
`op: plugin_call`:

  A. the 3D model of Dordrecht city centre (1.2 x 1.0 km): AHN terrain with
     the aerial photo, the BGT in 3D, 3D BAG LoD 2.2;
  B. civil work: existing ground (TIN), a ring road (alignment by PIs with
     curves, length and design profile, corridor with cross sections) and a
     dike (corridor at a fixed crest level), earthwork design against
     existing ground;
  C. checks: model info, quantities, NLCS check (these two need the shared
     view: start Open CAD Studio with OCS_V4_SNAPSHOT_SEGMENT_SIZE=268435456
     for a drawing this size);
  D. captures (overview, Grote Kerk, ring road, plan) in target/e2e/mcp/,
     with Open CAD Studio's own tools.

    python3 tests/e2e/mcp_model.py --venster dordrecht-mega [--ocs <OpenCADStudio>]
"""

import argparse
import base64
import json
import os
import subprocess
import sys
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from ocs_e2e import default_ocs  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
OUT = ROOT / "target" / "e2e" / "mcp"
PLUGIN = {"GIS_": "openaec.open-infra", "CIV_": "openaec.open-infra-civiel"}


class Client:
    """An MCP client of `OpenCADStudio --mcp` over stdio."""

    def __init__(self, binary):
        self.p = subprocess.Popen([binary, "--mcp"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.n = 0
        self.session = None
        self.rpc("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "mcp_model", "version": "1"}})
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
        self.p.stdin.flush()

    def rpc(self, method, params=None):
        self.n += 1
        self.p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": method, "params": params or {}}) + "\n")
        self.p.stdin.flush()
        reply = json.loads(self.p.stdout.readline())
        if "error" in reply:
            raise RuntimeError(f"{method}: {reply['error']}")
        return reply["result"]

    def tool(self, name, args):
        """One tool call: (ok, structuredContent, content)."""
        if self.session:
            args = dict(args, ocs_session_id=self.session)
        r = self.rpc("tools/call", {"name": name, "arguments": args})
        return not r.get("isError"), r.get("structuredContent") or {}, r.get("content") or []

    def use(self, window):
        """Choose the window: its session id or part of its drawing's name."""
        ok, out, content = self.tool("ocs_sessions", {"launch_if_none": False})
        live = out.get("result") or []
        if window:
            live = [s for s in live if s.get("session_id") == window
                    or any(window.lower() in str(d.get(k) or "").lower() for d in s.get("documents") or [] for k in ("path", "name", "title"))]
        if not ok or not live:
            raise SystemExit(f"geen Open CAD Studio-venster{f' {window!r}' if window else ''}: {_text(content) or out}")
        self.session = live[0]["session_id"]
        print(f"venster {self.session}", flush=True)

    def execute(self, request):
        """One ocs_execute request; each carries its own request_id."""
        for _ in range(5):
            ok, out, content = self.tool("ocs_execute", {"request": dict(request, request_id="mcp-model-" + uuid.uuid4().hex)})
            # Open CAD Studio v2026.48 sends the revision it read last along;
            # a job that changed the drawing since makes it stale. Nothing
            # ran: read the state and send it again.
            if "stale_state" not in json.dumps(out) + _text(content):
                break
            self.tool("ocs_read", {"op": "state"})
        return ok, out, content

    def plugin(self, command, tool, arguments):
        """A plugin's AI tool, through ocs_execute: (ok, the tool's answer)."""
        ok, out, content = self.execute({"op": "plugin_call", "plugin": PLUGIN[command[:4]], "tool": tool, "arguments": arguments})
        answer = _plugin_result(out)
        if not ok or answer is None:
            return False, {"message": _text(content) or json.dumps(out)[:400]}
        return True, answer

    def run(self, command, args=None, timeout=1800):
        """Run one command with the run tool and wait for its job with the
        status tool: (ok, data)."""
        t0 = time.time()
        ok, job = self.plugin(command, "run", {"command": command, "args": args or {}})
        while ok and job.get("state") == "running" and time.time() - t0 < timeout:
            time.sleep(1)
            ok, job = self.plugin(command, "status", {"job": job["job"]})
        ok = ok and job.get("state") == "done"
        print(("OK   " if ok else "FOUT ") + f"{command} ({time.time() - t0:.1f} s): " + str(job.get("message") or job.get("state"))[:240], flush=True)
        return ok, job.get("data") or {}

    def host(self, cmd):
        ok, out, content = self.execute({"op": "run", "cmd": cmd})
        if not ok:
            print(f"FOUT {cmd}: {_text(content)[:240]}", flush=True)
        return ok

    def view(self, preset, style):
        return all([self.host(f"-VIEW {preset}"), self.host(f"VSCURRENT {style}"), self.host("ZOOM EXTENTS")])

    def capture(self, image, bounds=None):
        args = {"max_dimension": 1600}
        if bounds:
            args.update(view="region", bounds=bounds)
        ok, out, content = self.tool("ocs_capture", args)
        data = next((c["data"] for c in content if c.get("type") == "image"), None)
        if ok and data:
            image.write_bytes(base64.b64decode(data))
        ok = ok and data is not None
        print(("OK   " if ok else "FOUT ") + f"beeld {image.name}" + ("" if ok else f": {_text(content)[:240]}"), flush=True)
        return ok


def _text(content):
    return "\n".join(c.get("text", "") for c in content if c.get("type") == "text")


def _plugin_result(value):
    """The tool's answer inside the response of plugin_call
    ({"plugin", "tool", "result"})."""
    if isinstance(value, dict):
        if "plugin" in value and "tool" in value and "result" in value:
            return value["result"]
        value = list(value.values())
    if isinstance(value, list):
        for v in value:
            found = _plugin_result(v)
            if found is not None:
                return found
    return None


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--venster", help="session id or drawing name of the Open CAD Studio window")
    ap.add_argument("--ocs", default=os.environ.get("OCS_BIN"), help="Open CAD Studio (AppImage or binary) for --mcp")
    ap.add_argument("--zonder-3d", action="store_true", help="skip part A")
    a = ap.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    c = Client(a.ocs or default_ocs())
    c.use(a.venster)
    results = []

    def step(name, ok):
        results.append((name, ok))
        return ok

    def run(command, args=None):
        ok, data = c.run(command, args)
        step(command, ok)
        return data

    t0 = time.time()
    run("GIS_SITE", {"rd": True, "x": 104900, "y": 425350, "width": 1200, "height": 1000, "name": "Dordrecht binnenstad"})
    if not a.zonder_3d:
        run("CIV_AERIAL_TERRAIN", {"cell": 2})
        run("CIV_BGT3D", {"buildings": False})
        run("CIV_BAG3D", {"lod": "2.2"})
    run("CIV_TIN", {"source": "AHN", "spacing": 5})
    road = run("CIV_ALIGNMENT", {"pis": [[104350, 424900], [104800, 424950], [105300, 424900], [105480, 425100]], "radii": [200, 150], "name": "Rondweg Zuid"})
    run("CIV_LONG_PROFILE", {"axis": road.get("as")})
    run("CIV_DESIGN_PROFILE", {"axis": road.get("as"), "pvis": [[0, 1.5], [400, 3.0], [800, 2.0], [road.get("lengte_m", 1180), 2.5]], "curve_length": 120})
    run("CIV_CORRIDOR", {"axis": road.get("as"), "assembly": "weg", "frequency": 10, "sections": True})
    dike = run("CIV_ALIGNMENT", {"pis": [[104330, 424900], [104360, 425500], [104450, 425830]], "radii": [300], "name": "Dijk West"})
    run("CIV_LONG_PROFILE", {"axis": dike.get("as")})
    run("CIV_CORRIDOR", {"axis": dike.get("as"), "assembly": "dijk", "level": 5.0, "crest_half_width": 3.0, "fill_slope": 3, "frequency": 20, "sections": True})
    run("CIV_VOLUME", {"cell": 1})
    run("CIV_INFO")
    # These two need the shared view of a large drawing (see above); they do not count.
    c.run("GIS_QUANTITIES_CSV")
    c.run("GIS_NLCS_REPORT")
    step("view", c.view("SWISO", "GOURAUDSHADED"))
    step("capture", c.capture(OUT / "overzicht.png"))
    step("capture", c.capture(OUT / "grote-kerk.png", [104700, 425200, 105050, 425450]))
    step("capture", c.capture(OUT / "rondweg.png", [104300, 424800, 105550, 425200]))
    step("view", c.view("TOP", "WIREFRAME2D"))
    step("capture", c.capture(OUT / "boven.png"))
    failed = [n for n, ok in results if not ok]
    print(f"\n{len(results) - len(failed)}/{len(results)} stappen goed in {time.time() - t0:.0f} s; beelden in {OUT}")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
