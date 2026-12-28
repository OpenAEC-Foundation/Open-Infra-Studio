import argparse
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
KINDS = ROOT / "assets" / "kinds"
SPACE = "openaec::infra::"
SHAPE_CHANGED_IN_THE_DRAWING = {"dataType": "Enum", "enumRestrictions": {"options": ["edited"]}}
QUANTITY_KINDS = {"length": "Length", "area": "Area", "angle": "Plane angle"}
QUANTITIES_WITHOUT_AN_IFCX_NAME = ("number", "flow")
UNIT_KINDS = {"W": "Power"}
SAME_NUMBER_AS_WITHOUT_A_UNIT = ("Power",)


def optional(definition):
    return {**definition, "optional": True}


def array_of(definition):
    return {"dataType": "Array", "arrayRestrictions": {"value": definition}}


def object_of(**values):
    return {"dataType": "Object", "objectRestrictions": {"values": values}}


STRING = {"dataType": "String"}
REAL = {"dataType": "Real"}
ELEVATION = object_of(value={**REAL, "quantityKind": "Length"}, datum=optional(STRING))
TABLE = array_of(array_of(object_of(number=optional(REAL), text=optional(STRING))))


def definition_of(prop):
    kind = prop.get("type", "number")
    if kind == "term":
        return {"dataType": "Enum", "enumRestrictions": {"options": list(prop["terms"])}}
    if kind == "text":
        return STRING
    if kind == "table":
        return TABLE
    if kind != "number":
        raise ValueError(f"no definition for a property of type {kind}")
    quantity = prop["quantity"]
    if quantity == "elevation":
        return ELEVATION
    if quantity in QUANTITIES_WITHOUT_AN_IFCX_NAME:
        return {**REAL, "quantityKind": UNIT_KINDS[prop["unit"]]} if "unit" in prop else REAL
    return {**REAL, "quantityKind": QUANTITY_KINDS[quantity]}


def options(definition):
    return definition.get("enumRestrictions", {}).get("options")


def together(older, newer):
    if older == newer:
        return older
    if options(older) and options(newer):
        added = [term for term in options(newer) if term not in options(older)]
        return {"dataType": "Enum", "enumRestrictions": {"options": options(older) + added}}
    if older == REAL and newer in [{**REAL, "quantityKind": kind} for kind in SAME_NUMBER_AS_WITHOUT_A_UNIT]:
        return newer
    return None


def accepts_all_of(new, old):
    return new == old or bool(options(new) and options(old) and set(options(old)) <= set(options(new)))


def from_kinds(folder):
    kinds = sorted((json.loads(path.read_text(encoding="utf-8")) for path in folder.glob("*.json")), key=lambda k: (k["kind"], k["revision"]))
    found, contradictions = {}, []
    for kind in kinds:
        space = f"{SPACE}{kind['kind']}::"
        if "shape" in kind["properties"]:
            contradictions.append(f"{space}shape is a property of the kind and the mark of a changed shape")
        found[space + "shape"] = SHAPE_CHANGED_IN_THE_DRAWING
        for name, prop in kind["properties"].items():
            new = definition_of(prop)
            old = found.get(space + name, new)
            joined = together(old, new)
            if joined is None:
                contradictions.append(f"{space}{name} in version {kind['revision']}: {json.dumps(new)}, earlier {json.dumps(old)}")
            else:
                found[space + name] = joined
    return found, contradictions


def difference(name, old, new):
    if options(old) and options(new):
        added = [term for term in options(new) if term not in options(old)]
        gone = [term for term in options(old) if term not in options(new)]
        return f"{name}: added {added}, gone {gone}" if added or gone else f"{name}: other order"
    return f"{name}: {json.dumps(old)} becomes {json.dumps(new)}"


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("part", type=Path, help="parts/Open-Infra-Studio.ifcx in a checkout of ifcx-schema")
    parser.add_argument("--check", action="store_true", help="report only, exit code 1 when the part is behind the kinds")
    args = parser.parse_args()
    generated, contradictions = from_kinds(KINDS)
    document = json.loads(args.part.read_text(encoding="utf-8"))
    kept = document["schemas"]
    present = {name: d["value"] for name, d in kept.items() if name.startswith(SPACE) and "::" in name.removeprefix(SPACE)}
    added = [name for name in generated if name not in present]
    changed = [name for name in generated if name in present and present[name] != generated[name]]
    refused = [f"{name} has no kind file" for name in present if name not in generated]
    refused += [difference(name, present[name], generated[name]) for name in changed if not accepts_all_of(generated[name], present[name])]
    print(f"{len(generated)} definitions from {len(list(KINDS.glob('*.json')))} kind files; {len(added)} new, {len(changed)} changed, {len(present) - len(changed)} as they were")
    for name in changed:
        print("changed:", difference(name, present[name], generated[name]))
    for line in contradictions:
        print("versions contradict:", line)
    for line in refused:
        print("would make existing files invalid:", line)
    if contradictions or refused:
        return 1
    if args.check:
        return int(bool(added or changed))
    document["schemas"] = dict(sorted({**kept, **{name: {"value": value} for name, value in generated.items()}}.items()))
    args.part.write_text(json.dumps(document, ensure_ascii=False, indent=2) + "\n", encoding="utf-8", newline="\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
