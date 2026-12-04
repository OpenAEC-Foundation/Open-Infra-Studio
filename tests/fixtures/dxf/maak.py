"""Writes elliptic_hatches.dxf with ezdxf, as a CAD program writes a hatch
whose boundary has elliptic edges.

    uv run --with ezdxf python tests/fixtures/dxf/maak.py
"""

from pathlib import Path

import ezdxf

doc = ezdxf.new("R2018")
msp = doc.modelspace()

# Bounded by one full ellipse: centre (10, 20), semi-axes 6 and 3.
full = msp.add_hatch(dxfattribs={"layer": "ELLIPS"})
full.paths.add_edge_path(flags=1).add_ellipse(center=(10, 20), major_axis=(6, 0), ratio=0.5, start_angle=0, end_angle=360)

# Half an ellipse closed by its major axis: centre (40, 20), semi-axes 4 and 2.
half = msp.add_hatch(dxfattribs={"layer": "HALF"})
edges = half.paths.add_edge_path(flags=1)
edges.add_ellipse(center=(40, 20), major_axis=(4, 0), ratio=0.5, start_angle=0, end_angle=180)
edges.add_line((36, 20), (44, 20))

doc.saveas(Path(__file__).with_name("elliptic_hatches.dxf"))
