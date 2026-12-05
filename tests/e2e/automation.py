"""The automation exchange with a running Open CAD Studio window, for the
end-to-end scripts and examples that drive their own window.

Every Open CAD Studio window runs an automation endpoint and describes it in
<config>/OpenCADStudio/automation/<session>.json (port, token, pid): one JSON
line in, one reply out, over TCP on 127.0.0.1. A window started with
`--http <port>` also has a REST API; `Ocs(rest=(port, token))` uses that.

An Open Infra command carrying ID=<id> writes its answer
({"ok", "message", "data"}) to <config>/OpenCADStudio/open-infra/api/<id>.json;
`Ocs.run` sends the command and waits for that file.

Set XDG_CONFIG_HOME before the first call when the window has its own config
folder: the folders are read from it on each call.
"""

import glob
import json
import os
import socket
import sys
import time
import urllib.error
import urllib.request
import uuid


def config_dir():
    if sys.platform == "win32":
        return os.environ.get("APPDATA", os.path.expanduser("~"))
    if sys.platform == "darwin":
        return os.path.expanduser("~/Library/Application Support")
    return os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config")


def results_dir():
    """Where the Open Infra plugins write their answers."""
    return os.path.join(config_dir(), "OpenCADStudio", "open-infra", "api")


class OcsError(Exception):
    pass


def _alive(pid):
    if not pid or sys.platform == "win32":
        return True
    try:
        os.kill(int(pid), 0)
        return True
    except OSError:
        return False


def _exchange(desc, request, timeout=120):
    req = dict(request, token=desc["token"], session_id=desc["session_id"], protocol=1)
    with socket.create_connection(("127.0.0.1", int(desc["port"])), timeout=timeout) as s:
        s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        s.settimeout(timeout)
        s.sendall((json.dumps(req) + "\n").encode())
        buf = b""
        while True:
            chunk = s.recv(1 << 16)
            if not chunk:
                break
            buf += chunk
    if not buf.strip():
        raise OcsError("geen antwoord van Open CAD Studio")
    return json.loads(buf)


def rest(port, token, path, body=None, timeout=120):
    """One REST call to a window started with --http <port>."""
    req = urllib.request.Request(
        f"http://127.0.0.1:{port}/api/v1{path}",
        data=None if body is None else json.dumps(body).encode(),
        method="POST" if body is not None else "GET",
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout) as r:
            return json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        try:
            return json.loads(e.read())
        except ValueError:
            return {"ok": False, "error": f"HTTP {e.code}"}


def _document(st):
    """The path or name of a window's current drawing, from its state."""
    docs = st.get("documents") or []
    cur = next((x for x in docs if x.get("id") == st.get("document_id")), {}) if isinstance(docs, list) else {}
    return cur.get("path") or cur.get("name") or cur.get("title")


def sessions():
    """Live windows, newest first: their descriptor, document and drawing."""
    paths = sorted(glob.glob(os.path.join(config_dir(), "OpenCADStudio", "automation", "*.json")), key=os.path.getmtime, reverse=True)
    out = []
    for p in paths:
        try:
            with open(p) as f:
                d = json.load(f)
        except (OSError, ValueError):
            continue
        if not d.get("port") or not d.get("token") or not _alive(d.get("pid")):
            continue
        try:
            st = _exchange(d, {"op": "state"}, timeout=3)
        except (OSError, ValueError, OcsError):
            continue
        if "document_id" in st:
            out.append(dict(d, document_id=st["document_id"], document=_document(st)))
    return out


class Ocs:
    """One Open CAD Studio window: the newest, or the one `pick` names."""

    def __init__(self, rest=None):
        self.rest = rest  # (port, token) of a window started with --http
        self.session = None

    def pick(self, select=None):
        """Choose the window (session id, pid, port or part of the drawing name)."""
        live = sessions()
        if select:
            live = [s for s in live if select in (s["session_id"], str(s.get("pid")), str(s["port"]))
                    or (s.get("document") and select.lower() in str(s["document"]).lower())]
        if not live:
            raise OcsError(f"geen Open CAD Studio-venster{f' {select!r}' if select else ''}")
        self.session = live[0]
        return self.session

    def request(self, op, body=None, timeout=120):
        """One automation operation (state, run, capture, save, open, …)."""
        body = dict(body or {})
        if self.rest:
            port, token = self.rest
            return rest(port, token, "/state" if op == "state" else f"/{op}", None if op == "state" else body, timeout)
        if op != "state":
            body.setdefault("request_id", "e2e-" + uuid.uuid4().hex)
        return _exchange(self.session or self.pick(), dict(body, op=op), timeout)

    def document_id(self):
        # While a drawing loads the window may not answer at once.
        for _ in range(60):
            d = self.request("state").get("document_id")
            if d is not None:
                return d
            time.sleep(1)
        raise OcsError("Open CAD Studio geeft geen actieve tekening")

    def host(self, cmd):
        """A host command (no Open Infra answer to wait for)."""
        r = self.request("run", {"cmd": cmd, "document_id": self.document_id()})
        if r.get("ok") is False:
            raise OcsError(f"{cmd}: {r.get('error')}")
        return r

    def run(self, cmd, timeout=900):
        """An Open Infra command; waits for its JSON answer."""
        rid = "e2e" + uuid.uuid4().hex[:12]
        r = self.request("run", {"cmd": f"{cmd} ID={rid}", "document_id": self.document_id()})
        # A busy window answers "still running"; the command goes on and
        # its result file comes when it is done.
        busy = "may continue" in str(r.get("error") or "") or r.get("status") in ("pending", "running", "accepted")
        if r.get("ok") is False and not busy:
            raise OcsError(f"{cmd.split()[0]}: {r.get('error')}")
        path = os.path.join(results_dir(), rid + ".json")
        t0 = time.time()
        while time.time() - t0 < timeout:
            if os.path.exists(path):
                with open(path) as f:
                    out = json.load(f)
                try:
                    os.remove(path)
                except OSError:
                    pass
                out["seconds"] = round(time.time() - t0, 1)
                return out
            time.sleep(0.25)
        raise OcsError(f"{cmd.split()[0]}: geen antwoord binnen {timeout} s (draait het nog? zie de opdrachtregel)")


OCS = Ocs()
