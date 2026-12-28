# Open Infra outside the Netherlands, GIS files and the vehicle library

What the branch `internationaal-voertuigen` adds. Every part works anywhere in the world; the Dutch parts (NLCS, BGT, KLIC, AHN, GWSW) stay as they were.

## Interface language

Dutch or English. The choice is `language` in `<config>/OpenCADStudio/open-infra/settings.json` (`"nl"` or `"en"`). Without that setting, the system locale decides: `nl*` gives Dutch, anything else English.

The workbench window has a switch under the navigation. It takes effect at the next start of Open CAD Studio, because the ribbon is built when the plugin loads.

## Web services in 52 countries

The server lists on the raster and WFS pages hold 600 extra presets:
- 426 WMS, 131 WFS and 43 XYZ tile services;
- from national, regional and city geoportals in 52 countries, plus pan-European and worldwide sources.

Each one answered GetCapabilities and a sample request when the list was checked, and none needs an API key.

A filter at the top of the list finds a country, region or name.

The list comes from the checked web service catalogue of GIS2BIM (branch `worldwide-servers`). `tools/import_gis2bim_servers.py` rebuilds `assets/servers/world.json` from it.

## Heights everywhere

Spot heights, contour lines and length profiles work at any location:

| Where | Source | Grid | Reference |
|---|---|---|---|
| Netherlands | AHN4 (PDOK WCS) | RD, 0.5 m | NAP |
| Elsewhere | [Terrain Tiles](https://registry.opendata.aws/terrain-tiles/) (AWS Open Data) | the site's CRS (UTM when the site is in degrees), 5 m or coarser | about mean sea level |

The Terrain Tiles combine SRTM, GMTED and ETOPO1 with finer national models where those were open, such as USGS 3DEP and Austria. They need no API key.

Outside the Netherlands the contour interval is at least 1 m: finer intervals on 30 m data only draw noise. The AHN point cloud stays Netherlands only.

`gis::terrain::Source` chooses the source and gives the grid, the profile stations, the label, the attribution and the height reference.

## GIS files (issue #7)

**GIS-bestand / GIS file** in the ribbon opens a file dialog, then the workbench page. These formats are read:

| Format | CRS from |
|---|---|
| GeoJSON | the `crs` member, otherwise WGS 84 (RFC 7946) |
| Shapefile (`.shp` + `.dbf` + `.prj`) | the `.prj`: EPSG authority, or any EPSG or ESRI name in the built-in table (RD_New, ETRS_1989_UTM_Zone_32N, ...) |
| GeoPackage | `gpkg_spatial_ref_sys`; a layer choice when there are several |
| KML, KMZ | WGS 84 |
| GPX | WGS 84 (waypoints, routes, tracks) |
| CSV / TXT | `lon/lat` columns → WGS 84; `x/y`, `easting/northing`, `x_rd/y_rd` → the site's CRS (check it) |

Options:
- each feature's attributes go on its entities as XDATA `OPENINFRA` (up to 40);
- one layer per value of an attribute;
- labels from an attribute;
- text height and colour;
- clipping to the import area.

Commands: `GIS_FILE [path]` (window) and `GIS_FILE_IMPORT <path> [EPSG:code] [SURVEY=description]` (straight in).

## GWSW sewers (issue #6)

`GIS_Q_GWSW` fetches the GWSW collections from the PDOK OGC API (`beheer-stedelijk-watersystemen-gwsw`, CC0): pipes, connection pipes, manholes, structures, pumps and connection points.

Each object goes on the most specific NLCS RI object, chosen in this order:
1. what NLCS has for the object itself, such as a culvert, a casing pipe or a pressure main;
2. the system (GWA, HWA, DWA, ITR, PERSLEIDING, DRAINAGE), from the GWSW type or the system type;
3. the material;
4. the diameter.

An object whose system the source does not state goes on an `OVERIG` object, and its object data says "system not given". A manhole without a size is drawn as a 1.0 m circle and says "size not given".

An example layer is `B-XX-RI-GWA_RIOOLLEIDING_BETON_600-G`.

Manholes carry their name on the PUTNUMMER object, and every object carries its GWSW attributes as XDATA. Not every municipality publishes its network.

## Updating the BGT (issue #11)

`GIS_BGT_UPDATE`, also in the "BGT · BRK · KLIC" menu, brings the BGT in the drawing up to date instead of importing it again. It fetches the current BGT for the collections that are in the drawing and compares object by object on `lokaal_id` from the object data:

| Case | What happens |
|---|---|
| New object | drawn |
| Changed object (other geometry, to the millimetre) | its entities are removed and it is drawn again |
| Object in the import area that is no longer in the BGT | moved to `OI-BGT-VERVALLEN` / `OI-BGT-REMOVED`, never deleted |
| Object outside the import area | left alone: the BGT was not asked about it |
| Object on that layer that is in the BGT after all | drawn again on its own layer |
| Object you moved, reshaped, recoloured, copied or put on another layer | left as it is; the message counts these, and how many of them differ in the BGT by now. Erase one and update again to get the BGT's version |
| Drawing work without Open Infra object data | left alone |

The message gives the counts. Cadastre and KLIC can follow the same way.

## GEODATA (issue #8)

**Reading.** A drawing from other CAD programs with a geographic location (GEOGRAPHICLOCATION, GEOMAP) and no Open Infra site takes its site from the GEODATA object:
- **CRS:** from the MapGuide XML or the WKT;
- **absolute or relative:** absolute when the design point equals the reference point.

**Writing.** Every time the project location is stored (`GIS_SITE`, the location window, `GIS_AREA`, the KLIC area, the project region), Open Infra also sets the drawing's GEODATA object through the plugin API (`set_geo_location`, Open CAD Studio v2026.46): the CRS as its EPSG code, the reference point at the base point, the design point at 0,0 (relative) or at the base point in drawing units (absolute), and north along drawing +Y. Open CAD Studio takes the drawing units from INSUNITS when it creates the object. The `OPENINFRA/SITE` record and GEODATA are one undo step.

The record stays leading. When Open CAD Studio refuses the CRS (not in its EPSG registry), the location is still stored and one error line warns that GEODATA could not be updated. A drawing whose location was set before this, with only the record, gets GEODATA at the next change of the location; opening it changes nothing, so a drawing is never marked as changed just by opening it. `GIS_GEODATA` remains as an export of a copy with GEODATA.

Removing the project location is not a command. When updating it, Open Infra removes the previous GEODATA before creating the new object, within the same undo group. This makes the host take the current INSUNITS again and prevents an old location from remaining when a new CRS is refused. The SITE record stays stored even if the GEODATA update fails; the error line warns that other CAD programs may read an old location or none.

## Every coordinate system

Every coordinate system of the EPSG Geodetic Parameter Dataset and of Esri's projection engine is built in (`assets/crs/crs.tsv.gz`, 0.4 MB): about 10,700 horizontal, vertical and compound systems with their names, areas of use, units and axis order, the geodetic and vertical datums, and about 2,200 datum transformations with their area of use, accuracy and parameters. Nothing is fetched to know a code; epsg.io is no longer used. `scripts/crs_table.py` writes the file again from the database PROJ ships (`pip install pyproj`, then `python scripts/crs_table.py`).

**Choosing the transformation.** As PROJ does: for each point the transformations whose area of use holds it, the most accurate first; directly between the two datums when one exists, otherwise through one other datum. Without any, the coordinates keep their latitude and longitude ("ballpark") and the accuracy is unknown. Heights are not converted between vertical datums; the table only names them.

**Grids.** Where the best transformation needs a correction grid (OSTN15 in Great Britain, NADCON in the United States, NTv2 in Canada, Australia, Germany, Spain and others), Open Infra downloads it once from PROJ's official CDN (cdn.proj.org) into `<config>/OpenCADStudio/open-infra/proj-grids/` and keeps it. Open Infra reads these GeoTIFF grids itself, one tile at a time as points need it, so even Baden-Württemberg's 73 MB grid costs little memory. Until a grid is there, or where a point falls outside it, the next best transformation is used with its own accuracy, and the message says so. The French grid `gr3df97a` is of a kind that is not read yet; its Helmert alternative is used. On both sides of the borders of the United States each country's own grids are used, also where the neighbour's grid runs on; the table holds that border, from the U.S. Census Bureau.

Norway (NGO 1948) and Finland (KKJ) publish triangles instead of a grid. Those files come from the same CDN and are used in the same way.

**How accurate.** Every conversion knows its accuracy: *exact* (the same datum, or a transformation defined as exact, such as NSGI's procedure with its grid), *within about* the accuracy EPSG gives, or *unknown*. When WGS 84 is one side, the message adds that WGS 84 itself is only defined to about 2 m: data a web service calls WGS 84 is usually a national system rounded off, and which one cannot be told from the file. Survey points ask for 5 cm (`crs::SURVEY_GRADE`) and are refused otherwise, with the accuracy that was available.

**What cannot be converted.** Geocentric systems give no position with two coordinates. Small-scale world projections of Esri (Eckert, Winkel, Natural Earth and others, about 50 systems) and the modified Krovak of S-JTSK/05 (EPSG:5224, 5225, 5515, 5516) have no projection in `proj4rs` yet.

**Licence and attribution.** The EPSG data is © International Association of Oil & Gas Producers (IOGP), used under the [EPSG Terms of Use](https://epsg.org/terms-of-use.html): a subset, with values unchanged or in a numerically equivalent form. The Esri data is © Esri under the Apache License 2.0. The table was taken from the database of [PROJ](https://proj.org) (MIT licence); its header names the versions (EPSG v12.029, ArcGIS Pro 3.6, PROJ 9.8.1). Grids keep the licence of their producer; the table marks which ones PROJ lists as openly licensed.

## RD New with NSGI's 2018 procedure (issue #5)

Every transformation between ETRS89 and RD New (EPSG:28992) follows NSGI's ETRS89 ↔ RD procedure of 2018, implementation variant 1 (`src/gis/rdnap.rs`); WGS 84 ↔ RD New uses EPSG's "Amersfoort to WGS 84 (4)", within about 1 m:
1. a seven-parameter step at a fixed height, with the parameters for each direction;
2. the `rdcorr2018` correction grid;
3. the RD double stereographic projection.

The `nlgeo2018` quasi-geoid gives NAP heights.

The grids are not part of the plugin:
- The first time a drawing works in RD, Open Infra downloads NSGI's official package once (about 7 MB) and keeps the two unchanged grid files with a NOTICE in `<config>/OpenCADStudio/open-infra/rdnap2018/`.
- Until the download is done, the correction is 0, as the procedure prescribes outside the grid. That gives the seven-parameter result, at most about 0.25 m off.

Checked against NSGI's self-validation set (`Z001_ETRS89andRDNAP.txt`, 10,000 points) with `NSGI_GRIDS=… NSGI_Z001=… cargo test --lib rdnap -- --ignored`:
- **Inside the grid area (Netherlands + EEZ, 7,959 points):** all within 0.0010 m and 1e-8°, in both directions and for NAP.
- **Outside the grid area (2,041 points):** the forward direction is all within tolerance. The inverse misses 1e-8° for 239 points more than about 750 km from Amersfoort, as NSGI's documentation says it will.

Open points:
- **Licence:** NSGI's documentation calls the grids CC BY 4.0, while `license.txt` in the package says CC BY-ND 4.0. That is why the grids are downloaded rather than shipped.
- **The name RDNAPTRANS™** may only be used after NSGI's written consent, which needs 100 % from their validation service in both directions. This branch does not use the name.

## Vehicle library

**Voertuigen / Vehicles** in the ribbon opens the library:
- search by name or standard;
- filter by category and region;
- see the vehicle in plan or side view;
- insert it into the drawing.

Each vehicle becomes a block, `OI_<ID>_TOP` or `OI_<ID>_SIDE`:
- **block geometry:** on layer 0, ByBlock;
- **inserts:** on `OI-VOERTUIGEN` / `OI-VEHICLES`, with the dimensions, standard and source as XDATA;
- **base point:** the centre of the front; the vehicle drives along +X.

| Command | What |
|---|---|
| `GIS_VEHICLE \| GIS_VEHICLE <id> [ZIJ\|SIDE]` | pick the front, then the driving direction (Enter: east). A side view picked to the left is mirrored. |
| `GIS_VEHICLE_CATALOG \| GIS_VEHICLE_CATALOG [category] [ZIJ\|SIDE]` | a catalogue sheet: rows per category, with names and dimensions |
| `GIS_VEHICLES \| GIS_VEHICLES` | the window |

The data is `assets/library/vehicles.json`. Each vehicle has:
- its units (tractor and semitrailer, bus and rear section, ...), each with its length and width;
- per unit, its axles with their positions, track, twin tyres and steering;
- the coupling points between units;
- the standard and the source page;
- which values were estimated.

## Swept paths

`GIS_SWEPT_PATH <id> [interval]` drives a vehicle along a selected polyline, or along picked points ended with Enter:
- the steer axle follows the line;
- each rear axle and each trailer follows as a tractrix (the low-speed model of swept-path software).

Drawn:

| Layer | What |
|---|---|
| `OI-VEEGPAD` / `OI-SWEPT-PATH` | the traces of every unit's body corners |
| `OI-VEEGPAD-WIELEN` / `-WHEELS` | the outer wheel edges |
| `OI-VEEGPAD-VOERTUIG` / `-VEHICLE` | the vehicle every interval (default 10 m); each unit is its own block (`OI_<ID>_U<n>_TOP`), so they turn apart |

The message gives the largest steering angle and the smallest outer radius. It warns when the path is tighter than the vehicle's design turning radius.

## Tests

- `cargo test --lib` covers the engine:
  - vehicle data and drawings, swept paths;
  - Terrain Tiles decoding;
  - every file format, using `tests/data/gisbestanden`, made by `maak.py`;
  - GWSW → NLCS mapping;
  - GEODATA definitions.
- `python3 tests/e2e/bibliotheek_e2e.py` runs its own Open CAD Studio with an isolated configuration folder. In Zürich it imports the six file formats, inserts vehicles and a catalogue, and draws contour lines and spot heights.
