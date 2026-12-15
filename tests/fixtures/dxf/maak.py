import math
from pathlib import Path

import ezdxf

doc = ezdxf.new("R2018")
msp = doc.modelspace()
rectangle = [(0, 0), (10, 0), (10, 10), (0, 10)]


def hatch(layer, **attribs):
    return msp.add_hatch(dxfattribs={"layer": layer, **attribs})


hatch("ELLIPS").paths.add_edge_path(flags=1).add_ellipse(center=(10, 20), major_axis=(6, 0), ratio=0.5, start_angle=0, end_angle=360)

edges = hatch("HALF").paths.add_edge_path(flags=1)
edges.add_ellipse(center=(40, 20), major_axis=(4, 0), ratio=0.5, start_angle=0, end_angle=180)
edges.add_line((36, 20), (44, 20))

edges = hatch("LOWER").paths.add_edge_path(flags=1)
edges.add_ellipse(center=(500, 0), major_axis=(6, 0), ratio=0.5, start_angle=180, end_angle=360)
edges.add_line((506, 0), (494, 0))

tilt = math.radians(60)
hatch("TILTED", extrusion=(0, -math.sin(tilt), math.cos(tilt))).paths.add_edge_path(flags=1).add_ellipse(center=(300, 0), major_axis=(6, 0), ratio=0.5)

h = hatch("DISJUNCT")
h.paths.add_polyline_path([(x + 100, y) for x, y in rectangle], is_closed=True, flags=1)
h.paths.add_edge_path(flags=1).add_ellipse(center=(130, 5), major_axis=(4, 0), ratio=0.5)

hatch("VERTICAL", extrusion=(0, -1, 0)).paths.add_edge_path(flags=1).add_ellipse(center=(600, 0), major_axis=(6, 0), ratio=0.5)

doc.saveas(Path(__file__).with_name("elliptic_hatches.dxf"))
