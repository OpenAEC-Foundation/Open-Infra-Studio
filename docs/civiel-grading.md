# Grading: feature lines, plateaus, slopes, exact earthwork and mass haul

The **Grondwerk / Grading** group on the Civiel tab adds the tools to design a site's ground: 3D feature lines, building plot plateaus and slopes that run out to the existing ground, one design surface for all of them ("bouwrijp maken"), exact cut and fill between two TINs, and the mass haul diagram of a corridor.

Everything works on drawings in metres, millimetres or centimetres, at any location: the existing ground is the current terrain of status B in the drawing (`CIV_TIN`, LandXML), otherwise the height source of the project (AHN in the Netherlands, worldwide terrain elsewhere). Only the surveys under a grading take part; where they overlap, the one on top in the order gives the height, and only different height references among them stop it (see [one existing ground](civiel-uitwisseling.md#one-existing-ground)). Every command takes `KEY=value` arguments and `ID=<name>` (see the main README); `CIV_HELP GRADING` lists them on the command line.

## Ribbon

| Button | Command | From the ribbon |
|---|---|---|
| **Kantlijn / Feature line** | `CIV_FEATURE_LINE` | The selected (poly)line becomes a feature line on the ground, with points where the grade of the ground changes. |
| **Plateau** | `CIV_PLATEAU` | The selected closed polyline becomes a plateau at the level of the settings (Civiel settings, *peil*), or at the heights of a selected feature line. |
| **Talud / Slope** | `CIV_SLOPE` | Select a line, then click the side: a slope to the ground. |
| **Hoogtepunt / Height point** | `CIV_FEATURE_LINE_POINT` | Select a feature line, then click points on it: each becomes a height point (height interpolated). Enter ends. |
| **Grondverzet TIN / Volume TIN** | `CIV_VOLUME_TIN` | Exact cut and fill of the design against the existing ground, with the map. |
| **Grondbalans / Mass haul** | `CIV_MASS_HAUL` | The mass haul diagram of the selected axis. |

There is no dialog API for plugins, so the values that need typing (levels, grades, falls) go in as command arguments.

The MCP server offers the same as `civ_feature_line`, `civ_feature_line_edit`, `civ_plateau`, `civ_slope`, `civ_volume_tin` and `civ_mass_haul`.

## Feature lines (`CIV_FEATURE_LINE`)

A 3D polyline on `N-…-OG-BREUKLIJN-G` (status N unless `STATUS=` is given), with object data `kantlijn`, `bron`, `punten`, `lengte_m`, `z_min`, `z_max` and `hellingen` (grade per segment, %). Labels on `…-OG-BREUKLIJN-T`: the level at each corner and the grade of each segment with an arrow down the slope (on lines of more than 30 points only the ends get a level).

| Argument | Meaning |
|---|---|
| `LIJN=<handle>` / `PUNTEN=x,y[,z];…` | The line: one in the drawing (line, polyline with arcs, 3D polyline), or points in project coordinates. Without either: the selection. |
| `HOOGTE=MAAIVELD` (default) / `ONTWERP` / `EIGEN` | Heights from the existing ground, from the design surface (N), or the line's own heights. |
| `TUSSENPUNTEN=ja` or `=<m>` | With a surface: sample every `STAP` (or the given) metres and keep the points where the grade changes by more than 5 mm (corners always stay). |
| `START=<m> HELLING=<%>;<%>;…` | A start level and a grade per segment (rising along the line > 0; the last grade repeats). |
| `PEILEN=<m>;;<m>` or `PEILEN=<n>:<m>;…` | Fixed levels at corners (empty = interpolate; or corner number from 1 and level). Corners in between follow linearly by length; before the first and after the last fixed level the line stays level. |
| `GESLOTEN=ja`, `NAAM=` | Close the line; its name (default `Kantlijn n`). |

### Edits (the line keeps its handle)

| Command | What it does |
|---|---|
| `CIV_FEATURE_LINE_LEVEL KANTLIJN=<h> PUNT=<n>` or `BIJ=x,y` `Z=<m>` | One corner (by number from 1, or the corner nearest to a point) to a level. |
| `CIV_FEATURE_LINE_RAISE KANTLIJN=<h> DZ=<m>` | Everything up (or down with a negative value). |
| `CIV_FEATURE_LINE_POINT KANTLIJN=<h> BIJ=x,y [Z=<m>]` | A height point on the line at the foot of `x,y`, at `Z` or interpolated. On a corner it sets that corner's level. |
| `CIV_FEATURE_LINE_GRADE KANTLIJN=<h> VAN=<n> TOT=<n> [HELLING=<%>]` | Constant grade between two corners: from the first at the given grade, or straight between the two levels. |

Use the original line or the feature line itself to revise the feature line and its labels in the same status. A design feature line can share a source and name with an existing feature line. It keeps its name, handle and omitted settings. For example, after `CIV_FEATURE_LINE LIJN=97 PEILEN=4;4;4`, `CIV_FEATURE_LINE LIJN=97 PEILEN=5;5;5` raises the same three corners. Use a separate source line for another feature line. Repeating the same points with `PUNTEN=` also revises the feature line. Give its `NAAM=` if the points moved. When you reverse the points and change only `START=`, the grades run in reverse order with opposite signs. If you give only `HELLING=`, the level at the new first point becomes the start level.

The labels are redrawn after each edit, and the object data gets `bewerkt=` with the last change. If the host refuses the change in place, the line is drawn anew and the JSON returns its new handle.

## Plateaus (`CIV_PLATEAU`)

A plot at a level with an optional fall, sloping to the existing ground: a cut slope where the plateau edge lies below the ground, a fill slope where it lies above.

| Argument | Meaning |
|---|---|
| `LIJN=` / `PUNTEN=` / selection | The closed outline (a polyline, a closed feature line, or three or more points). |
| `PEIL=<m>` | The level at the reference point. Without it a feature line keeps its own heights. |
| `AFSCHOT=<%> RICHTING=<N…NW or degrees>` (or `AFSCHOT=<%>;<dir>`) | Fall of the plateau, downhill towards the compass direction (N, NO/NE, O/E, ZO/SE, Z/S, ZW/SW, W, NW, or degrees clockwise from north). |
| `PEILPUNT=x,y` | Where `PEIL` applies (default: the centroid of the outline). |
| `TALUD_AF=1:n`, `TALUD_OP=1:n`, `TALUD=1:n` | Cut and fill slopes (`TALUD` sets both); `1:2,5`, `2.5` and `1:2.5` all work. |
| `REIKWIJDTE=<m>` | How far a slope may search for the ground (default 50 m). |
| `STAP=<m>` | Spacing of the slope lines along the edge (default 1 m). |
| `NAAM=`, `SAMENVOEGEN=nee` | Name (default `Plateau n`); keep the surface apart instead of joining the design surface. |

What it draws:
- the plateau edge as a feature line on `OG-BREUKLIJN` (not again when the outline already was a feature line);
- the daylight line: the toe of fill slopes on `GW-TALUD_TEEN`, the crest of cut slopes on `GW-TALUD_KRUIN`;
- slope hatching from the top of the slope down, alternating long (`GW-TALUDARCERING_LANG`) and one-third (`GW-TALUDARCERING_KORT`) lines every 2.5 mm on paper;
- the name and level at the reference point, and an arrow with the fall on `GW-HOOGTE_AFWERKHOOGTE-T`;
- its triangles in the combined design surface (below).

The JSON gives the plateau and slope areas, the daylight length, the number of slope lines that found no ground (`zonder_aansluiting`), and the plateau's own cut and fill against the ground (exact on a TIN, on a 0.5 m grid over AHN).

### How the slopes are built

Every point of a slope belongs to the nearest point of the edge, and the slope runs square to the edge from there. At an outside corner the slopes form a cone (a fan of slope lines every 10°); at an inside corner the slopes of both sides meet on the line where both edges are equally far away, so nothing overlaps and nothing needs cleaning up. Each slope line runs at the cut or fill slope (chosen at its start) until it meets the ground, found every 0.25 m and interpolated in between. The plateau inside the edge is triangulated with the same edge points, so plateau and slopes share their edges.

## Slopes (`CIV_SLOPE`)

A slope from an open (or closed) line on one side:

| Argument | Meaning |
|---|---|
| `LIJN=` / `PUNTEN=` / selection | The edge. A feature line or 3D line keeps its heights. You can set `RANDPEIL=<m>` on a grading edge or a 2D line. On another grading’s edge, the current edge heights take precedence over a remembered level. Give `RANDPEIL=` again to override them. A 2D line otherwise follows the ground at its corners. |
| `ZIJDE=RECHTS` / `LINKS` | Looking along the line. A new slope defaults to the right. When one slope exists, omitting the side revises it. When both sides have slopes, choose one by side or name. To move a named slope to the free side, give its `NAAM=`, the new `ZIJDE=` and `WISSEL=ja`. |
| `NAAR=MAAIVELD` (default) | To the ground, with `TALUD_AF` / `TALUD_OP` (or `TALUD`). |
| `NAAR=AFSTAND BREEDTE=<m> TALUD=1:n [RICHTING=OP]` | Over a fixed width, down (default) or up. |
| `NAAR=PEIL PEIL=<m> TALUD=1:n` | To a level, up or down as needed. |

## One design surface ("bouwrijp maken")

All gradings join one design surface: meshes on `N-…-OG-TRIANGULATIE-G` with object data `terrein=Bouwrijp`, `deel=kern|ophoging|ontgraving` (plateau, fill slope, cut slope) and the names of the gradings in it. Every new grading is laid over the existing surface exactly (both triangulations are cut into convex pieces); where they overlap:

| New \ existing | Plateau | Fill slope | Cut slope |
|---|---|---|---|
| **Plateau** | the new one | the highest | the lowest |
| **Fill slope** | the highest | the highest | the new one |
| **Cut slope** | the lowest | the new one | the lowest |

So a fill slope only raises what it runs over and a cut slope only lowers it: the fill slope of a higher plot runs onto a lower neighbour until it is below that plot's level. The result has no T-junctions, so its contours (`CIV_CONTOURS OPPERVLAK=N`), height analysis (`CIV_ELEVATION_ANALYSIS OPPERVLAK=N`) and volumes work as on any TIN. The object index keeps the surface under `bouwrijp` and `tin`/`N`. With `SAMENVOEGEN=nee` a grading becomes a surface of its own.

Run `CIV_PLATEAU` or `CIV_SLOPE` again on the original line or the grading’s own edge to change it. The command keeps the name and omitted settings within the same status. If the source moves and the plateau had an explicit level point, give `PEILPUNT=x,y` again so the fall starts at the intended location. For example, after `CIV_PLATEAU LIJN=97 PEIL=5 TALUD=1:2 NAAM=Kavel`, run `CIV_PLATEAU LIJN=97 PEIL=4` to lower Kavel with the same slopes. The reply names the grading it revised.

Each line has room for one plateau and one slope per side in the same status. A different name on an occupied line or side is refused. For two objects on the same outline, draw two separate polylines. If the first object came from `PUNTEN=`, link it to the first polyline using its `NAAM=` and `LIJN=`, then use the other polyline for the second object. A copied edge in a different place is a separate source. Start a stepped slope on the toe or crest of the previous slope. After changing the upper slope, run the lower slope command again on that toe or crest. If the boundary splits into several lines, identify the lower slope by name. You can switch between the original line, its edge and `PUNTEN=` with the same vertices. The comparison uses plan coordinates within 0.000001 m. If the points moved, give the same `NAAM=` to revise a grading. Older drawings have no source handle. The command checks the whole edge in plan and warns when settings are missing. If several old gradings share the edge, choose by name. The others still contribute to the surface.

A plateau or slope drawn again with the same `NAAM=` and status replaces the earlier one, in one undo step: its lines, hatching, texts and triangles. It keeps its identity. In the design surface it takes the earlier one's place in the order. The drawing keeps each grading's own triangles (XRecord `OPENINFRA/GRADINGS`), and the surface is laid again from them. The result is the same as when the gradings had been drawn so from the start. Drawn again with `SAMENVOEGEN=nee`, its own surface is replaced and the design surface stays as it was; one that was in the design surface leaves it. A grading of the same name on another status is another grading: an existing plateau `P` (`STATUS=B`) and a design plateau `P` (status N) both stay, and drawing one again leaves the other as it is, also when the existing one was replaced by a later survey and moved to V. The design surface is the design's: a grading on another status than N is always a surface of its own and never joins it.

A feature line changed in place (`CIV_FEATURE_LINE_LEVEL`, `_RAISE`, `_POINT`, `_GRADE`) keeps its labels as the edit made them: drawn again under its name, it replaces the line and those labels.

A grading or feature line drawn before this version is found by its name, and a grading by its status too, and replaced the same way; what a run of this version drew under another status or name is never taken. Its triangles in a design surface from before this version are not kept apart from the others: where the earlier one lay outside the new one, they stay in the design surface. The result says so (`ontwerp_niet_vervangen`) and how to put it right: erase the design surface (terrain `Bouwrijp`) and draw its gradings again.

## Exact earthwork between two TINs (`CIV_VOLUME BASIS=TIN`, `CIV_VOLUME_TIN`)

The grid and exact methods use the same selection, and each replaces its own earlier result for that selection. With an existing surface
(B) and a design surface (N), select either to narrow that side of the
comparison. If both deliveries are on existing-ground layers and there is
no design surface, select the delivery to use as the design. The other
supplies the ground. With two overlapping existing surveys selected, the
superseded one, else the lower one in the [order](civiel-uitwisseling.md#the-order),
is the ground and the result says so: the sign stays the same when the newer
survey [replaces](civiel-uitwisseling.md#a-survey-revision) the older one.
`GROND=<handle>` names the ground yourself: any mesh of that delivery will
do, and the selection is then the design. Use it to swap the two, or to pick
a pair out of three surveys of the same area. Otherwise the ground side is
the existing ground as one surface: where surveys overlap under the design,
the one on top counts, and the result names them in order. Only surveys
under the design take part. A replaced survey takes part only when it is
selected. Two overlapping designs still stop the comparison. Each new terrain
keeps its own identity when you save and reopen the DWG, even when
two surveyors both sent a file called `survey.xml`. Two different declared
height references stop the comparison. A partly declared comparison carries
a warning. See [height references](civiel-uitwisseling.md#height-references).

Inside one triangle of each TIN both surfaces are planes, so the height difference is linear over every convex piece where two triangles overlap. The command overlays the design and the existing ground (status B), splits each piece where the design crosses the ground, and integrates exactly (area × difference at the centroid): the prismoidal volume, whatever the two triangulations look like. Only the part where both surfaces exist counts.

| Argument | Meaning |
|---|---|
| `ONTWERP=` | Default: the selected faces, else the whole design surface (N), else the level. `BOUWRIJP`: only the combined grading surface. `PEIL` (or `PEIL=<m>`): a level. |
| `LOSFACTOR=` | Bulking: loose m³ per m³ in situ (default 1). |
| `VERDICHTING=` | Compaction: loose m³ needed per m³ of compacted fill (default 1). |
| `BANDEN=`, `KAART=nee` | Colour bands of the map (half cut, half fill; default from the settings), or no map. |
| `VERGELIJK=ja` | Also the grid volume at `CEL` metres, for comparison. |

The balance is in loose m³: `cut × LOSFACTOR − fill × VERDICHTING` (surplus > 0, shortage < 0). Both factors are project values from the soil investigation; Open Infra has no defaults other than 1.

The map lies in plan: cut bands from yellow to red on `OI-GRONDVERZET-<subject>-AF-nn`, fill bands from cyan to blue on `OI-GRONDVERZET-<subject>-OP-nn`, each region of a band one solid-fill hatch with its holes, so it is filled in plan in AutoCAD and Civil 3D as in Open CAD Studio. A border between two bands lies exactly where the difference in height is the band limit (a nice step: 1, 2 or 5 × 10ⁿ m); where the ground steps from one survey to another, the border follows the step, and a band on both sides of it is one region. Differences under 1 mm stay uncoloured. A band's layer holds its regions only, so a quantity statement gives each band's area per layer. The legend, on `OI-GRONDVERZET-<subject>-LEGENDA`, gives each band's area and volume; the summary above the design the totals, factors and balance. The subject is what was compared, as the command resolved it from the selection: which design (the design surface, a level, the site grading, or the selected faces) against which ground (the whole existing ground, or the faces that served as the ground: a selected survey, the lower of two selected surveys, or one named with `GROND=`). The drawing keeps a run by its whole subject: the selected faces of each side by a SHA-256 of their handles. Its layer name is a short label of it (JSON `onderwerp`): `N` (the design surface), `PEIL` (a level), `BOUWRIJP` (the site grading), a selected design (`N-3F09A2`, or `B-…` for the upper of two surveys), followed by `-G<handle>` for a ground named with `GROND=` or `-G<code>` for another ground than the whole existing ground. Run again on the same subject, the volume replaces the map and summary of the run before. On another subject both stay, and the new legend and summary are placed clear of the other's: a map on one selected survey never replaces the map on the whole ground. A map an earlier version drew (as a mesh per band, or on layers without a subject) does not say what it was of: the design against the whole existing ground replaces it; any other subject leaves it and says so (`eerdere_niet_herkend`, the number of its entities). JSON: `afgraven_m3`, `ophogen_m3`, `afgraven_m2`, `ophogen_m2`, `overlap_m2`, `afgraven_los_m3`, `ophogen_nodig_m3`, `balans_m3`, `banden` (per band its area, volume, layer and `gebieden`, the number of regions), `open_randen` (outlines of the map that did not close: 0 on any sound pair of surfaces) and, with `VERGELIJK`, `raster_afgraven_m3` / `raster_ophogen_m3`.

If several design surfaces overlap in plan (for example a corridor running through the grading surface), `ONTWERP=N` counts both; use `ONTWERP=BOUWRIJP` or select the faces.

## Mass haul (`CIV_MASS_HAUL`)

The cumulative volume along an axis: every interval adds the reused cut times the factor and subtracts the fill. Made again for the same axis with the same factors and source, the diagram replaces the earlier one in its place; with other factors it is drawn beside it. The diagram follows the classical mass diagram method (see Sources):
- the **mass line** rises in cut and falls in fill;
- **balance points** are where it crosses the balance line (zero): between two of them cut and fill balance;
- the area between the mass line and the balance line is the **haul** (m³ × distance), shaded forward (cut moved ahead) and back;
- **average haul** = haul / volume moved;
- with a **free haul distance** the chord of that length is drawn in every loop (the loop is exactly that wide there). Material above the chord moves within the free haul distance; the rest moves further, and its **overhaul** is volume × the distance beyond the free haul distance;
- what remains at the end is a **surplus** (to take away, together with cut that cannot be reused) or a **shortage** (to bring in).

Open Infra computes the haul by sweeping the levels of the mass line: at every level the line splits into closed intervals, and each moves that slice of volume over its width. That is exact for the loops and gives the free haul and overhaul of any shape of loop, also loops with several peaks.

| Argument | Meaning |
|---|---|
| `AS=<handle>` / selection | The axis. |
| `BRON=AUTO` (default) / `CORRIDOR` / `TIN`, `CSV=<path>` | The section volumes of the corridor on this axis, as the corridor keeps them in the drawing (NOD XRecord `OPENINFRA/SECTIONS`, per run, by the axis's handle): the latest run over the whole axis, else its runs over station ranges in order. Another axis of the same name, a corridor drawn again or one erased does not count. Or measured again on the TINs: design (N) against the ground every `FREQUENTIE` m, across the run of design next to the axis (at most `BREEDTE` m, default 100), average end areas. `AUTO` uses the corridor when the axis has one. A corridor drawn by a version before it kept its section volumes in the drawing is refused, by `AUTO` and `CORRIDOR` alike, with the command that draws it again (`CIV_CORRIDOR AS=<axis>`): the source is never switched silently. `CSV=<path>` reads a section list instead (the `corridor_<axis>.csv` a corridor writes, or your own in its columns). |
| `FACTOR=` | m³ of compacted fill from one m³ of reused cut (shrinkage < 1, swell > 1); default 1. |
| `HERGEBRUIK=<%>` | Share of the cut that is suitable as fill (default 100 %); the rest counts as surplus. |
| `VRIJ=<m>` | Free haul distance (default 0: no free haul analysis). |
| `PLAATS=x,y` | Lower-left corner of the graph; default below the project, after earlier profiles. |

The graph is drawn like a length profile: horizontally at the drawing scale with stations, vertically in m³ with a grid, a band with stations and the mass at them, the mass line on `OI-GRONDBALANS-MASSALIJN`, the balance line and points on `OI-GRONDBALANS-BALANS`, free haul chords on `OI-GRONDBALANS-VRIJ`, and the haul shaded on `OI-GRONDBALANS-VOORUIT` / `-TERUG`. The title and three lines of totals sit above it.

JSON (`ID=`): `stations` (per station: cut, fill, reused, waste, mass), `balanspunten`, `lussen` (per loop: direction, volume, free haul chord), `verplaatst_m3`, `transport_m3km`, `gemiddelde_afstand_m`, `binnen_vrij_m3`, `bovenmatig_m3`, `bovenmatig_m3km`, `overschot_m3`, `tekort_m3`, `eindmassa_m3`, `csv`. The same list goes beside the drawing as `<drawing>_grondbalans_<axis>.csv` (`…_<axis>_<axis handle>.csv` when another axis has the same name).

## Values and their sources

| Value | Where it comes from |
|---|---|
| Cut slope 1:2 and fill slope 1:3 when none is given | The defaults of the corridor's `weg` template in Open Infra. **Estimate**: a starting value, not a standard; take the slopes from the geotechnical advice. |
| Bulking, compaction and reuse factors | None built in (1 and 100 %); project values from the soil investigation. |
| Free haul distance | None built in (0); a contract value. |
| Reach 50 m, slope lines every 1 m, fans every 10°, ground searched every 0.25 m, 5 mm grade-break tolerance, hatching every 2.5 mm on paper | Calculation and drawing settings, not design values. |
| Mass diagram method: cumulative ordinate, balance points, haul as the area under the mass line, average haul = haul / volume | NDDOT Construction Conference 2011, *Earthwork and Mass Diagrams* ([UGPTI DOTSC](https://www.ugpti.org/dotsc/engcenter/downloads/2011-03_EarthworkAndMassDiagrams.pdf)). |
| Free haul chord: a chord of the free haul length parallel to the balance line, touching the mass line; material above it is free haul | The usual "gradient point" construction of mass haul diagrams, as described in road design software documentation. |

## Checks

- Unit tests (`cargo test --lib`): exact TIN volumes of a box, a pyramid (a²h/3 on RD-sized coordinates) and tilted planes, also triangulated differently; feature line heights and edits; draping with grade breaks; a square plateau whose volume matches plateau + prisms + corner cone exactly; an L-shaped plateau against a fine numerical integral of the distance field (within 0.2 %); slopes to a width and a level; two plateaus joined without overlaps or T-junctions; mass haul of a triangular loop with free haul and overhaul in closed form; balance points, reuse and factor; reading a section list.
- End to end in Open CAD Studio: `tests/e2e/grading_e2e.py` (a polder in the Dordtse Biesbosch with AHN).

## Limits

- Feature lines are 3D polylines: no arcs in 3D (arcs of a 2D polyline become chords of at most 5°).
- A slope line is in cut or fill from its start; where an edge crosses the ground the slope switches between neighbouring lines, so the surface there has a short crease.
- With a fall, the slopes of two edges meet on the line of equal distance; their heights there differ slightly when the edges have different heights, which gives a vertical step of a few millimetres in the TIN.
- Where a fill slope meets a cut slope of another grading, the newest wins, which can leave a step: no feasible slope connects them.
- Removing a grading from the design surface is not built in: undo, or draw the gradings again.
- A design surface made before the gradings' own triangles were kept cannot be laid again. A grading drawn again there is laid over the surface as a new one, and the earlier triangles stay below it.
