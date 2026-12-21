import argparse
import collections
import json
import math
import sys

import ifcopenshell
import ifcopenshell.geom
import ifcopenshell.ifcopenshell_wrapper as wrapper
import ifcopenshell.util.element
import ifcopenshell.util.shape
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


def bodies(f):
    settings = ifcopenshell.geom.settings()
    settings.set("use-world-coords", True)
    empty, things = 0, []
    for p in f.by_type("IfcProduct"):
        reps = p.Representation.Representations if p.Representation else []
        if not any(r.RepresentationIdentifier == "Body" for r in reps):
            shape = None
        else:
            try:
                shape = ifcopenshell.geom.create_shape(settings, p)
            except RuntimeError as error:
                print(f"  {p.is_a()} {p.GlobalId} {p.Name}: body without geometry ({error})")
                empty += 1
                continue
        psets = ifcopenshell.util.element.get_psets(p)
        source = psets.get("OpenInfra_Source")
        if source is None:
            continue
        thing = {"class": p.is_a(), "guid": p.GlobalId, "name": p.Name, "object_type": p.ObjectType,
                 "predefined": getattr(p, "PredefinedType", None), "source": source, "psets": sorted(psets),
                 "values": next((v for k, v in psets.items() if k != "OpenInfra_Source"), {}),
                 "plan": sorted({(r.RepresentationIdentifier, r.ContextOfItems.ContextType, r.ContextOfItems.ParentContext.CoordinateSpaceDimension
                                  if r.ContextOfItems.is_a("IfcGeometricRepresentationSubContext") else r.ContextOfItems.CoordinateSpaceDimension)
                                 for r in reps if r.RepresentationIdentifier != "Body"})}
        kind = ifcopenshell.util.element.get_type(p)
        standing = [m.MappedRepresentation for m in (kind.RepresentationMaps or []) if m.MappedRepresentation.RepresentationIdentifier == "Body"] if kind else []
        if standing:
            z = ifcopenshell.geom.create_shape(settings, standing[0]).verts[2::3]
            thing["type_body"] = {"bottom": min(z), "top": max(z)}
        if shape is not None:
            z = shape.geometry.verts[2::3]
            thing["body"] = {"bottom": min(z), "top": max(z), "volume": ifcopenshell.util.shape.get_volume(shape.geometry),
                             "voids": sum(len(i.SweptArea.InnerCurves) for r in reps for i in r.Items
                                          if i.is_a("IfcExtrudedAreaSolid") and i.SweptArea.is_a("IfcArbitraryProfileDefWithVoids"))}
        things.append(thing)
    return empty, things


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("path")
    ap.add_argument("--max-errors", type=int, default=20)
    ap.add_argument("--things", help="write the things with their bodies to this JSON file")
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
    empty, things = bodies(f)
    print(f"bodies: {empty} without geometry; things: {len(things)}")
    failures += empty
    if a.things:
        with open(a.things, "w", encoding="utf-8") as out:
            json.dump(things, out)
    psets = collections.Counter(p.Name for p in f.by_type("IfcPropertySet"))
    print("property sets:", ", ".join(f"{k} {v}" for k, v in sorted(psets.items())))
    sys.exit(1 if failures else 0)


if __name__ == "__main__":
    main()
