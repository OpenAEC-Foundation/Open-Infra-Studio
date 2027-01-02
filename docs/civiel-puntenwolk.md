# Point clouds: TIN, profiles, ground filter and 3D meshes

Point clouds used to be shown only (`GIS_POINT_CLOUD`, an attached scan). The Civiel tab now builds with them:

- a **TIN from a point cloud**: the AHN point cloud of the project area (or a selected area), or a file;
- **length profiles and cross sections** whose ground line comes from a strip of points along the axis;
- a **ground filter** for scans without classification;
- **more formats**: E57, PLY, PTS and XYZ, besides LAS/LAZ/COPC;
- a **3D mesh** of an object (a bridge, quay wall or tunnel) inside a closed polyline or a box.

Everything goes through the existing paths: the TIN lands on `OG-TRIANGULATIE` like every terrain, so contours, elevation analysis, earthwork and profiles work on it unchanged.

## Ribbon

On the **Civil design** (Civiel) tab, choose **Terrain from point cloud** (Terrein uit puntenwolk). Open a LAS, LAZ, COPC, E57, PLY, PTS or XYZ file. With the Dutch modules enabled you can also choose **Terrain from AHN points** (Terrein uit AHN-punten). Set the project location in the Netherlands first under **GIS → Location**. **Newest available** is selected: AHN5, or AHN4 where the server does not give AHN5, and the reply says so. Choose AHN5 or AHN4 to read only that edition.

1. Check the coordinate system and the line showing how the points will be placed. The program reads the code from the file or its neighbouring `.prj`. If neither gives a code, the numbers are taken in the project's system, or as drawing coordinates when there is no project location. A file in feet then keeps its true size: its coordinates and heights are converted to metres, but not its position. Set the project location first when it has to lie right on the map. Set a project location before entering a different EPSG code to convert the points.
2. Under **Points**, each class shows its name, number and point count. Ground (2) and Water (9) are selected when available. When both are selected, the terrain follows the bank and uses a median water level for each connected water surface. Click Water once to leave only Ground. When there are no ground points in the area, the program proposes to estimate the ground from the lowest points. You can still choose classes from the file. A file without classes uses the ground filter.
3. For part of the survey, choose **Pick in drawing** and click a closed polyline or circle, or choose **Pick rectangle** in the list and click opposite corners. You can also select an outline before opening the window. Check the selected boundary in the list. Choose **Whole file** or **Project area** to remove the boundary.
4. Set the largest acceptable height difference in metres. The program checks one point per cell, using the estimated surface level for water. The starting values are 0.10 m and 0.5 m cells. Wait for the triangle count. If the terrain would exceed the limit, the window tests larger height differences. You can type the one shown and check the new triangle count. An area of more than 2,000,000 cells gets larger cells; the window shows the size used. If the banks or gaps alone need too many triangles, choose a smaller area, use larger cells or raise the limit under **More settings**. Both `200000` and `200,000` work. The same section shows the maximum gap and the ground filter's slope and window. The maximum gap follows the distance between points. For a survey on a 5 m grid it starts at 6 m. Type a different value to override it. **Reset values** restores the starting numbers.
5. Choose **Create terrain**. The command line reports the result, including where missing measurements left gaps. The view moves to the terrain if it was outside the view. **Cancel** also works while points are being counted. It leaves the drawing unchanged.

To draw contours, choose **Contours** (Hoogtelijnen) and select the terrain. For a line every metre and a major line every five metres, enter `1` and `5`. The major interval must be a whole multiple of the contour interval. Choose **Draw contours**.

The **3D mesh** button (`CIV_MESH`) builds a closed mesh of the points inside a selected closed polyline.

## TIN from a point cloud

```
CIV_TIN BRON=PUNTENWOLK [BESTAND=<las/laz/e57/ply/pts/xyz>] [EPSG:code] [EDITIE=AHN5|AHN4]
        [GEBIED=x,y;x,y | x,y;x,y;x,y;…] [KLASSEN=2;9 | AUTO] [CEL=0.5] [TOL=0.10]
        [MAX=200000] [GAT=<metres>] [HELLING=0.3] [VENSTER=18] [STATUS=B|N] [ID=…]
```

`CIV_TIN BESTAND=<file>` implies `BRON=PUNTENWOLK`.

| Argument | Default | Meaning |
|---|---|---|
| `BESTAND` | (AHN) | A point cloud file. Without it, the AHN COPC tiles of Het Waterschapshuis. |
| `EPSG:code` | what the file states | The coordinate system of the file, when what it states is missing or wrong. The project's own code takes the numbers as they stand. |
| `EDITIE` | the newest available | `AHN5` or `AHN4` reads only that edition. Without the AHN point cloud, for example with `BRON=AHN` or `BESTAND=`, the command refuses `EDITIE` and gives the line that does work. If the server refuses or lacks a tile that the area or the strip touches, the command stops and draws nothing. With `NIEUWSTE` or without `EDITIE` each tile comes from AHN5, or from AHN4 where the server does not give AHN5, and the reply starts by saying so. The source and the credit name the edition the points come from: `AHN5`, `AHN4`, or `AHN4+AHN5` where the points come from both. The server answers HTTP 403 both when it refuses and when a tile is not there. |
| `GEBIED` | selection, else the project area (AHN) or the whole file | Enter two opposite corners or a polygon in project coordinates. You can also select a closed polyline or circle before starting the command. The terrain is cut along that outline. |
| `KLASSEN` | Ground and water, with automatic filtering if ground is missing | A numeric list uses only those ASPRS classes. `AUTO` runs the ground filter. |
| `CEL` | 0.5 m | Thinning cell: one point per cell. |
| `TOL` | 0.10 m | Maximum difference from the retained measurements and estimated water levels, unless the command reaches the triangle limit. |
| `MAX` | 200,000 | Maximum number of triangles in the finished terrain. The window waits for a combination that fits. The typed command can draw a coarser terrain and reports the remaining difference. |
| `GAT` | Automatic, at least 2 m | The program samples retained points and measures the horizontal distance to the nearest neighbour. It uses 1.2 times the median distance, rounded up to the next 0.1 m. A positive gap is at least three cells wide. A triangle that reaches too far from the measurements is left out. Set `GAT=2` for a fixed 2 m gap or `GAT=0` to keep every triangle. |
| `HELLING`, `VENSTER` | 0.3, 18 m | Ground filter: slope still ground, largest window (see below). |

### Choosing points and a boundary

To use only the Ground and Water classes, enter the following command with the path to your scan.

```
CIV_TIN BESTAND="survey.laz" KLASSEN=2;9 GEBIED=0,0;20,0;20,8;8,8;8,20;0,20
```

The command reports how many points it read per class. If the file contains water (9) and unclassified returns (1) but no ground (2), only water contributes. If none of the requested classes supplies usable points, the command leaves the drawing unchanged. Choose another class or use `KLASSEN=AUTO` to estimate the ground from the scan.

If you omit `KLASSEN`, the command uses ground (2) and water (9). When it finds no ground points, it automatically runs the ground filter on the lowest returns and says so in the result. A typed list never triggers that fallback.

The six corners above make an L. The terrain follows the inward corner even when a triangle crosses it. To reach a boundary between measurements, the command reads nearby points up to `GAT` or three cells away, whichever is greater. It interpolates each new edge height on the triangle it cuts. At least three usable points must lie inside or on the outline. Outside points count only as support and do not determine whether the ground filter runs. The result reports incomplete coverage where the data ends or a gap remains. A circle or curved polyline is approximated by short straight edges. A low `MAX` can make these edges longer. If the outline alone needs more triangles than the limit allows, raise `MAX` or simplify the outline.

### How it works

1. **Streaming.** AHN is read as COPC over HTTP range requests, tile by tile (1 km tiles), and only the octree nodes inside the area's box and its support margin are downloaded, at a level of detail of half the cell. A local COPC file is read the same way. Other files are read in one pass. No step holds the whole cloud: points go straight into the cell grid.
2. **Classes.** Noise (ASPRS 7 and 18) is never used, and neither are points that the file marks as withheld. Points of the wanted classes compete for their cell.
3. **Thinning per cell.** Each cell keeps the measured point nearest its centre. At a bank, ground takes precedence over water in the same cell. It also keeps the lowest point of any class when the ground filter may run. When the grid would hold more than 2 million cells, its cell doubles (four cells become one). The area also sets the start cell, so a city fits in memory: for 25 km² the cell becomes about 3.5 m.
4. **Ground filter when needed.** SMRF runs on the lowest points when you give `KLASSEN=AUTO` or when you omit `KLASSEN` and class 2 is absent.
5. **Water.** The terrain estimates each connected water level from at least three water returns. It uses the median and omits isolated water returns without enough neighbours. Two returns belong to the same water when they lie within reach of each other, no measured ground lies between them and the local level does not step more than 0.15 m. So two ditches keep their own levels, and so do both sides of a weir. The reach is 3 m. It grows for a sparse survey and shrinks for a dense one. If the drawn level is still more than 0.15 m off the measurements somewhere, the window and the reply name that place. For a long channel it interpolates between local medians along its longest axis, so a river can slope. It keeps points on both sides of the bank as triangle vertices. The reply gives the level or range of the largest water surface and the largest adjustment to a retained water point. These are estimates from the scan. Where the water has no returns, the gap rule applies. A gap can also mean a building or a gap in the survey.
6. **Thinning by error.** Greedy insertion after Garland & Heckbert (1995) starts with the convex hull, bank points and an 8 × 8 sample. It triangulates them (Delaunay) and adds the point in each triangle with the largest vertical difference. This repeats until all covered points are within `TOL` or the command reaches `MAX`.
7. **Cut and draw.** The command keeps the part of each triangle inside the chosen outline. The resulting TIN is drawn like any terrain: one or more MESH entities on `B-…-OG-TRIANGULATIE-G` (or `N-` with `STATUS=N`), the outline on `OG-GRENS`, object data and the object index. Contours (`CIV_CONTOURS`), elevation analysis (`CIV_ELEVATION_ANALYSIS`), earthwork (`CIV_VOLUME`) and profiles read it like any other TIN.

The answer (`ID=`) holds `driehoeken`, `punten`, `laag`, `hoogte_min`, `hoogte_max`, `bron`, `crs`, `punten_gelezen`, `punten_grond`, `grondfilter`, `klassen`, `cel_m`, `tol_m`, `max_fout_m`, `begrensd`, and for AHN `tegels` and `opgehaald_mb`.

The reply gives the gap used in metres (`gat_m`). For a modelled water surface, `watercorrectie_m` gives the largest adjustment to a retained water point. The terrain error `max_fout_m` is measured after that adjustment. Without a chosen boundary, `open_m2` reports gaps of at least half a square metre in total within the convex hull. With a boundary, `oppervlakte_m2` gives the covered plan area. With a numeric list, `punten_per_klasse` reports the number of returns read in each class before thinning. `punten_grond` or `punten_klassen` gives the number retained inside the area after thinning. `punten` counts the vertices of the final surface, including interpolated edge points.

## Ground filter (SMRF)

For scans without classification: the Simple Morphological Filter of Pingel, Clarke & McBride (2013).

1. **Minimum surface.** The lowest point per cell of 1 m, or the thinning cell if that is larger. A cell more than 1 m below all its neighbours is a low outlier and is left out. Empty cells are filled from their neighbours.
2. **Progressive opening.** The surface is opened (erosion, then dilation) with windows of radius 1, 2, … up to `VENSTER`. A cell that the opening lowers by more than `HELLING × radius` stands on an object and drops out.
3. **Provisional terrain model.** The ground cells, filled again. A point is ground when it lies within `0.5 m + 1.25 × slope` of that model.
4. **Spikes.** A ground point more than 0.4 m above the median of the ground points within about a metre around it is dropped (a point low on a wall, a car roof).

The windows are squares, as in the progressive morphological filter of Zhang et al. (2003); SMRF uses discs. The openings take constant time per cell whatever the window (van Herk 1992; Gil & Werman 1993).

| Value | Used | Source |
|---|---|---|
| Cell | 1 m | Pingel et al. (2013); PDAL `filters.smrf` default |
| Window | 18 m | idem |
| Elevation threshold | 0.5 m | idem |
| Scaling factor | 1.25 | idem |
| Slope | **0.3** (SMRF: 0.15) | Open Infra's choice, so dikes and embankments of about 1:3 stay ground. *Estimate*, tuned on the synthetic test scene. |
| Low outlier | 1 m below every neighbour | *Estimate* |
| Spike | 0.4 m above the neighbours' median | *Estimate* |

Limits:
- Buildings wider than about twice `VENSTER` (large halls) are not removed: raise `VENSTER`.
- Ground steeper than `HELLING` (steep embankments, quay edges) can be taken for an object: raise `HELLING`.
- Points low on a wall, up to the spike limit, can stay.

The cloth simulation filter (CSF, Zhang et al. 2016) was the alternative; SMRF was chosen because it works on the same grid as the thinning and needs no physics simulation.

Unit tests:
- a synthetic scan of 120 × 100 m with a dike (1:4), three buildings, twenty trees and two low outliers: more than 95 % of the ground found and more than 99 % of what is found is ground;
- the unclassified test file of `tests/data/puntenwolk`.

## Profiles from points

```
CIV_LONG_PROFILE AS=<handle> BRON=PUNTENWOLK [STROOK=1] [BESTAND=…] [KLASSEN=2;9|AUTO] [EDITIE=…]
CIV_CROSS_SECTIONS AS=<handle> BRON=PUNTENWOLK [STROOK=1] …
```

The same class choices apply to both profile commands. The reported counts cover the points read from the file or the requested blocks. The ground line comes directly from the selected points. Each station takes the **median height of the ground points within a strip of `STROOK` m** (a disc of that diameter around the station). Where the strip holds no ground points (buildings, water without points) the line breaks, as it does with AHN.

It is a height source next to the TIN and AHN (`Maaiveld::Puntenwolk` in `src/civiel/mod.rs`), so the profile commands use it unchanged. AHN and COPC files are read in blocks of 100 m as the stations ask for them. Other files are read once.

## Formats

`GIS_FILE` (the file button of the GIS tab) and `GIS_RASTER_IMPORT` now read:

| Format | Reader | CRS |
|---|---|---|
| LAS, LAZ, COPC | `las`, `laz` | GeoKeys/WKT in the file |
| E57 | Open Pointcloud Studio (`pointcloud-core`) over the `e57` crate | the file's coordinate metadata (EPSG code or WKT) |
| PLY (ASCII, binary little endian) | `pointcloud-core` | — |
| PTS, XYZ, TXT with bare coordinates | `pointcloud-core` | — |

- **CRS:** without one in the file, a `.prj` beside it is used, else the project's CRS.
- **TXT:** a `.txt` counts as a point cloud only when its first line holds bare numbers (`x y z [i] [r g b]`). A CSV with a header row stays vector data.
- **Import:** the points are written as an indexed scan (`.rcs`) beside the drawing and attached, thinned to at most 30 million.
- **Colours:** the file's RGB, else its classes, else intensity, else height.
- **TIN source:** every format also works as a TIN source (`BESTAND=`).

Crates and licences:
- `e57` (MIT);
- `pointcloud-core` from OpenAEC's [Open Pointcloud Studio](https://github.com/OpenAEC-Foundation/open-pointcloud-studio) (LGPL-3.0-or-later, compatible with GPL-3.0), pinned to commit `b273590`, without its network feature.

## 3D mesh

```
CIV_MESH [GEBIED=x,y;x,y | polygon] [BESTAND=…] [EDITIE=…] [ZMIN=] [ZMAX=] [KLASSEN=6;26|ALLE]
         [VOXEL=] [GAT=1] [MAX=400000] [SOORT=kunstwerk|brug|viaduct|tunnel|sluis|steiger|pijler|landhoofd|kademuur]
         [ZIJDE=BOVEN|MIDDEN|x,y,z] [NAAM=]
```

A mesh of the points inside the selected closed polyline (or `GEBIED`), optionally between `ZMIN` and `ZMAX`. It is 3D, not 2.5D: decks, undersides, walls and piers.

- **Mesher.** The closed mesher of Open Pointcloud Studio (`pointcloud-core::mesh_closed`), used as a library.
  - The points become oriented surface elements.
  - A signed distance to the surface is found at the corners of a voxel lattice.
  - Dual contouring takes the surface out (after Ju et al. 2002).
  - The mesh is closed wherever the scan has data or a gap narrower than `GAT` (at most 3.2 m and 32 voxels).
- **Voxel.** By default twice the point spacing, measured as the median distance to the nearest neighbour, between 0.02 and 0.5 m (the mesher allows 0.005–0.5 m). AHN gives about 0.5 m. When the mesh would exceed `MAX` triangles, the voxel grows (× 1.6) up to 0.5 m.
- **Side.** Which way a surface faces where no scanner position is known:
  - `BOVEN` for data measured from above (the default for AHN);
  - `MIDDEN` faces the middle of the area, right for a tunnel or room seen from inside (the default for files);
  - `x,y,z` faces a point, the scanner side.
- **Output.**
  - MESH entities of at most 100,000 vertices, sent in batches under the host's 64 MB message limit.
  - The layer is the NLCS object of `SOORT` (KW-KUNSTWERK by default, KW-KUNSTWERK_BRUG for `SOORT=brug`, …) at the drawing status.
  - Object data: `mesh`, `naam`, `bron`, `punten`, `driehoeken`, `voxel_m`, `gesloten`, `afwijking_p95_m`. Without `NAAM=` the mesh is named after the middle of its area.
  - The answer adds the number of open edges, pieces, mean and 95 % deviation of the points from the mesh, and the handles.
- **Limits.** At most 600 × 600 m and 12 million points; more are thinned evenly. The mesher runs on two threads.

AHN measures from the air: a bridge from AHN gives its deck, parapets and some of the piers, not its underside. A terrestrial scan (E57) gives the whole object.

## IFC

The IFC 4.3 export (`GIS_IFC` / `CIV_IFC`) takes both:
- a point cloud TIN lies on `OG-TRIANGULATIE`, so it goes out as `IfcGeographicElement` (TERRAIN), like every TIN;
- a mesh lies on its KW layer, so it goes out as `IfcCivilElement`, with its object data as a property set. The MESH entities of one mesh become one object (grouped by the `mesh` object data).

## Tests

- **Unit tests:**
  - cell thinning and coarsening;
  - greedy insertion: a plane, the tolerance, the triangle cap, a gap as a hole;
  - SMRF and the spike filter;
  - LAS, PLY, PTS, XYZ and TXT readers;
  - the unclassified test file end to end (ground filter, TIN within the tolerance, the building a hole);
  - a closed mesh of a scanned box, and the mesh of the test bridge (95 % of its points within 0.15 m);
  - the IFC export of a point cloud TIN and a two-part mesh;
  - argument parsing.
- **Test data:** `tests/data/puntenwolk/maak_testwolk.py` (standard library only) makes `onbewerkt.las`, an unclassified scan of 80 × 60 m (0.6 MB), and `brug.ply`, a footbridge (0.5 MB).
- **End to end:** `tests/e2e/puntenwolk_e2e.py` (port 18811, isolated `XDG_CONFIG_HOME`).
  - Dordrecht: TIN from AHN, contours, analysis, earthwork, a length profile over the TIN and from points, cross sections from points, the mesh of a footbridge.
  - The synthetic site: TIN from the unclassified LAS through the ground filter, contours, PLY import, the mesh of the PLY bridge, the IFC export.
  - Captures in `target/e2e-puntenwolk/`.

## Sources

- ASPRS (2019). *LAS Specification 1.4 – R15*: point classes 2 ground, 6 building, 7 low noise, 9 water, 18 high noise.
- AHN (Actueel Hoogtebestand Nederland), point cloud classification (ahn.nl): 1 other, 2 ground, 6 buildings, 9 water, 26 civil structures.
- AHN point clouds as COPC: Het Waterschapshuis, object storage `hwh-ahn` (CC0). COPC 1.0 specification, copc.io.
- Garland, M. & Heckbert, P. S. (1995). *Fast Polygonal Approximation of Terrains and Height Fields.* Technical report CMU-CS-95-181, Carnegie Mellon University.
- Pingel, T. J., Clarke, K. C. & McBride, W. A. (2013). An improved simple morphological filter for the terrain classification of airborne LIDAR data. *ISPRS Journal of Photogrammetry and Remote Sensing* 77, 21–30.
- PDAL, `filters.smrf` documentation (pdal.io): the default parameters.
- Zhang, K., Chen, S.-C., Whitman, D., Shyu, M.-L., Yan, J. & Zhang, C. (2003). A progressive morphological filter for removing nonground measurements from airborne LIDAR data. *IEEE Transactions on Geoscience and Remote Sensing* 41(4), 872–882.
- Zhang, W., Qi, J., Wan, P., Wang, H., Xie, D., Wang, X. & Yan, G. (2016). An easy-to-use airborne LiDAR data filtering method based on cloth simulation. *Remote Sensing* 8(6), 501.
- van Herk, M. (1992). A fast algorithm for local minimum and maximum filters on rectangular and octagonal kernels. *Pattern Recognition Letters* 13(7), 517–521.
- Gil, J. & Werman, M. (1993). Computing 2-D min, median, and max filters. *IEEE Transactions on Pattern Analysis and Machine Intelligence* 15(5), 504–507.
- Ju, T., Losasso, F., Schaefer, S. & Warren, J. (2002). Dual contouring of Hermite data. *ACM Transactions on Graphics* 21(3), 339–346.
- ASTM E2807-11, *Standard Specification for 3D Imaging Data Exchange, Version 1.0* (E57).
- Turk, G. (1994). *The PLY polygon file format.*

## Open Infra's own choices

None of these is a standard value; they are estimates, set for AHN-like data.

| Value | Default | Reason |
|---|---|---|
| `CEL` | 0.5 m | The cell of the AHN4 DTM on PDOK |
| `TOL` | 0.10 m | About twice AHN's stated stochastic error of 5 cm (ahn.nl, quality description; not re-checked) |
| `MAX` | 200,000 triangles | Keeps the drawing responsive |
| `GAT` | From point spacing, at least 2 m | Leaves larger gaps open |
| `STROOK` | 1 m | About ten AHN ground points per station |
| Mesh voxel | 2 × point spacing | Keeps the 0.6 m deck of the test bridge 2.5 voxels thick; 95 % of its points lie within 6 cm of the mesh |
| Mesh `GAT` | 1 m | Closes gaps between scan lines, keeps doorways |
