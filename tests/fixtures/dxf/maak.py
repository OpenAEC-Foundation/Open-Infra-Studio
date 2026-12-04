"""Writes elliptic_hatches.dxf with ezdxf, as a CAD program writes hatches
whose boundaries have elliptic and circular edges.

    uv run --with ezdxf python tests/fixtures/dxf/maak.py
"""

import math
from pathlib import Path

import ezdxf

doc = ezdxf.new("R2018")
msp = doc.modelspace()
rectangle = [(0, 0), (10, 0), (10, 10), (0, 10)]


def hatch(layer, **attribs):
    return msp.add_hatch(dxfattribs={"layer": layer, **attribs})


# Bounded by one full ellipse: centre (10, 20), semi-axes 6 and 3.
hatch("ELLIPS").paths.add_edge_path(flags=1).add_ellipse(center=(10, 20), major_axis=(6, 0), ratio=0.5, start_angle=0, end_angle=360)

# Half an ellipse closed by its major axis: centre (40, 20), semi-axes 4 and 2.
edges = hatch("HALF").paths.add_edge_path(flags=1)
edges.add_ellipse(center=(40, 20), major_axis=(4, 0), ratio=0.5, start_angle=0, end_angle=180)
edges.add_line((36, 20), (44, 20))

# Two regions of one hatch: a 10 x 10 square and, beside it, an ellipse.
h = hatch("DISJUNCT")
h.paths.add_polyline_path([(x + 100, y) for x, y in rectangle], is_closed=True, flags=1)
h.paths.add_edge_path(flags=1).add_ellipse(center=(130, 5), major_axis=(4, 0), ratio=0.5)

# Ignore style: the square filled across its elliptic island.
h = hatch("IGNORE")
h.dxf.hatch_style = 2
h.paths.add_polyline_path([(x + 200, y) for x, y in rectangle], is_closed=True, flags=1)
h.paths.add_edge_path(flags=0).add_ellipse(center=(205, 5), major_axis=(3, 0), ratio=0.5)

# On a plane tilted 60° about the X axis: the full ellipse seen half as high.
tilt = math.radians(60)
hatch("TILTED", extrusion=(0, -math.sin(tilt), math.cos(tilt))).paths.add_edge_path(flags=1).add_ellipse(center=(300, 0), major_axis=(6, 0), ratio=0.5)

# A quarter circle from 315° through 0° to 45°, closed by its chord.
edges = hatch("BOOG").paths.add_edge_path(flags=1)
edges.add_arc(center=(400, 0), radius=5, start_angle=315, end_angle=45, ccw=True)
c = 5 / math.sqrt(2)
edges.add_line((400 + c, c), (400 + c, -c))

# The lower half of an ellipse closed by its major axis: centre (500, 0),
# semi-axes 6 and 3. The arc's ends meet the line up to rounding.
edges = hatch("LOWER").paths.add_edge_path(flags=1)
edges.add_ellipse(center=(500, 0), major_axis=(6, 0), ratio=0.5, start_angle=180, end_angle=360)
edges.add_line((506, 0), (494, 0))

# A 10 x 10 square on a vertical plane: no area in plan.
hatch("VERTICAL", extrusion=(0, -1, 0)).paths.add_polyline_path([(x + 600, y) for x, y in rectangle], is_closed=True, flags=1)

doc.saveas(Path(__file__).with_name("elliptic_hatches.dxf"))
