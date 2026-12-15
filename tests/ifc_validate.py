import argparse
import collections
import json
import math
import sys

import ifcopenshell
import ifcopenshell.geom
import ifcopenshell.ifcopenshell_wrapper as wrapper
import ifcopenshell.validate


def schema_errors(path, max_errors, parser_messages=()):
    log = ifcopenshell.validate.json_logger()
    ifcopenshell.validate.validate(path, log, express_rules=True)
    for message in parser_messages:
        if message.get("message", "").startswith("Overwriting instance with name #"):
            log.error(message["message"])
    errors = [s for s in log.statements if s.get("level", "ERROR").upper() == "ERROR"]
    kinds = collections.Counter()
    for s in errors:
        msg = str(s.get("message", s))
        kinds[" ".join(msg.split())[:160]] += 1
    for msg, n in kinds.most_common(max_errors):
        print(f"  schema ({n}x): {msg}")
    return len(errors)


def evaluator(settings, curve):
    fn = wrapper.map_shape(settings, getattr(curve, "wrapped_data", curve))
    return wrapper.function_item_evaluator(settings, fn)


def nested(obj, kind):
    for rel in obj.IsNestedBy or []:
        for o in rel.RelatedObjects:
            if o.is_a(kind):
                yield o


def check_alignment(settings, al):
    bad = 0
    rep = {r.RepresentationIdentifier: r.Items[0] for r in al.Representation.Representations}
    horizontal = next(nested(al, "IfcAlignmentHorizontal"), None)
    vertical = next(nested(al, "IfcAlignmentVertical"), None)
    plan = rep.get("FootPrint") or rep.get("Axis")
    if horizontal is not None:
        ev = evaluator(settings, plan)
        s = 0.0
        for seg in [o for o in nested(horizontal, "IfcAlignmentSegment")]:
            dp = seg.DesignParameters
            m = ev.evaluate(s)
            x, y = m[0][3], m[1][3]
            want = dp.StartPoint.Coordinates
            if math.hypot(x - want[0], y - want[1]) > 1e-3:
                print(f"  {al.Name}: horizontal at {s:.3f} m: ({x:.3f}, {y:.3f}), layout ({want[0]:.3f}, {want[1]:.3f})")
                bad += 1
            s += dp.SegmentLength
    if vertical is not None:
        ev = evaluator(settings, rep["Axis"])
        for seg in nested(vertical, "IfcAlignmentSegment"):
            dp = seg.DesignParameters
            for t in (0.0, 0.5, 1.0) if dp.HorizontalLength > 0 else (0.0,):
                u = dp.StartDistAlong + t * dp.HorizontalLength
                x = t * dp.HorizontalLength
                want = dp.StartHeight + dp.StartGradient * x
                if dp.PredefinedType == "PARABOLICARC":
                    want += (dp.EndGradient - dp.StartGradient) / (2.0 * dp.HorizontalLength) * x * x
                z = ev.evaluate(u)[2][3]
                if abs(z - want) > 1e-3:
                    print(f"  {al.Name}: height at {u:.3f} m: {z:.4f}, layout {want:.4f} ({dp.PredefinedType})")
                    bad += 1
    return bad


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("path")
    ap.add_argument("--max-errors", type=int, default=20)
    a = ap.parse_args()
    wrapper.set_log_format_json()
    ifcopenshell.get_log()
    f = ifcopenshell.open(a.path)
    parser_messages = [json.loads(line) for line in ifcopenshell.get_log().splitlines() if line]
    print(f"{a.path}: {f.schema_identifier}, {len(list(f))} instances")
    failures = 0
    if f.schema_identifier != "IFC4X3_ADD2":
        print("  schema identifier is not IFC4X3_ADD2")
        failures += 1
    n = schema_errors(a.path, a.max_errors, parser_messages)
    print(f"schema and EXPRESS rules: {n} error(s)")
    failures += n
    settings = ifcopenshell.geom.settings()
    misfits = 0
    for al in f.by_type("IfcAlignment"):
        misfits += check_alignment(settings, al)
    print(f"alignments: {len(f.by_type('IfcAlignment'))}, {misfits} misfit(s) between geometry and layout")
    failures += misfits
    counts = collections.Counter(e.is_a() for e in f.by_type("IfcProduct"))
    print("products:", ", ".join(f"{k} {v}" for k, v in sorted(counts.items())))
    for mc in f.by_type("IfcMapConversion"):
        print(f"georeference: {mc.TargetCRS.Name}, base point {mc.Eastings:.3f} {mc.Northings:.3f}")
    psets = collections.Counter(p.Name for p in f.by_type("IfcPropertySet"))
    print("property sets:", ", ".join(f"{k} {v}" for k, v in sorted(psets.items())))
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
