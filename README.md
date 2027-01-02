# Open Infra Studio — GIS, NLCS and civil design for Open CAD Studio

[Our vision](vision.md) · [Onze visie](vision.nl.md)

[![Release](https://img.shields.io/github/v/release/OpenAEC-Foundation/Open-Infra-Studio?label=release)](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/latest)
[![Open CAD Studio](https://img.shields.io/badge/Open%20CAD%20Studio-v2026.53-2196dc)](https://github.com/HakanSeven12/OpenCADStudio)
[![Plugin API](https://img.shields.io/badge/plugin%20API-108-6db7ed)](https://github.com/HakanSeven12/OpenCADStudio/tree/master/crates/ocs_plugin_api)
[![NLCS](https://img.shields.io/badge/NLCS-5.02-98c379)](https://www.nlcs.nl)
[![Licence](https://img.shields.io/badge/licence-GPL--3.0--only-lightgrey)](LICENSE)

**Our goal is to build the world’s best civil engineering design software.** Ease of use matters as much as accuracy, reliability and speed. Designers in every country should be able to get a trustworthy result quickly on their first project and keep control of the data, calculations and design choices on their most demanding one.

Open Infra Studio brings GIS and civil design into one DWG through two free, open-source plugins for [Open CAD Studio](https://github.com/HakanSeven12/OpenCADStudio). Designing a road? Start with a standard cross section, set the lane width and cross slope, then check cut and fill between sections. You can share the design in open formats such as LandXML and IFC 4.3.

[User guide and worked example](docs/README.md) · [Install the plugins](#installing) · [Scripting and automation](#scripting-api-and-mcp-server) · [Product website](https://open-aec.com/en/open-infra-studio/)

**Worldwide:**

- **GIS workbench**, modelled on the FreeCAD GIS(2BIM) workbench. Set the project location anywhere in the world, in any EPSG or ESRI coordinate system, all built in. Then pull aerial photos, WMS/WFS/XYZ layers and OpenStreetMap straight into the DWG.
- **Civil design (second ribbon tab "Civil design", in Dutch "Civiel")**, after Hakan Seven's FreeCAD Road workbench. It covers:
  - survey points and LandXML;
  - terrain (TIN, contours, height analysis);
  - alignments with stationing;
  - length profiles, design profiles and cross sections;
  - corridors with daylight, earthworks and a mass balance.
- **CityGML and CityJSON import**: 3D city models from anywhere (CityGML 1.0–3.0, CityJSON 1.x/2.0 and CityJSONSeq), reprojected to the project location and streamed object by object, so files of a whole city district load in seconds.
- **IFC 4.3 export**: the whole drawing as IFC4X3_ADD2 for BIM and infra software. Every object gets its IFC class (terrain, buildings, pavements, cables and pipes, boreholes, earthworks …), axes become IfcAlignments with horizontal and vertical layout, georeferenced, with object data as property sets.
- **Scriptable and agent-ready**: every command takes arguments and reports back as JSON. An MCP server ([`mcp/`](mcp/README.md)) lets an AI agent build whole models.

**Plus deep Dutch integration:**

- **Dutch base data to NLCS**: BGT, cadastral map (BRK) and KLIC deliveries on NLCS layers, with object data and a finished drawing sheet. Design changes go back to the BGT as a BGT mutation (IMGeo-GML).
- **AHN heights**: spot heights, contour lines and length profiles from AHN4, and the AHN5 point cloud attached in 3D.
- **3D city and landscape model**: the AHN terrain coloured by the aerial photo, 3D BAG buildings (LoD 1.2–2.2), the whole BGT in 3D, KLIC cables and pipes in 3D under a see-through ground, and the subsurface: BRO cone penetration tests and boreholes as columns of soil layers.

**Regional profiles:** Netherlands, United States and International. Interface language, application defaults and drawing jurisdiction are separate choices under **Localisation** (`GIS_LOCALISATION`). The US profile provides USGS topography/3DEP, Census boundaries and NRCS soil-map shortcuts, plus a regional service filter. Existing civil/library tools still produce NLCS layers; choosing the US profile does not certify US CAD-standard compliance. Use a metric project CRS; drawing units may be metres, international feet or historical US survey feet. See [localisations and international research](docs/localisations.md) for sources, tested services, geodetic requirements and current limits.

[![Open Infra Studio in one minute: watch the video](docs/video/open-infra-poster.jpg)](docs/video/open-infra.mp4)

<sub>Open Infra Studio in one minute (MP4, 64 s): the application and its 3D model, 2D drawings to NLCS, map services in Paris, Cologne and Zurich, historical maps of the Netherlands, KLIC and CPTs under a see-through ground. Click the image to play.</sub>

![Example: existing situation around the Grote Kerk in Dordrecht, A1 1:500](examples/dordrecht-nlcs/dordrecht-grote-kerk-nlcs.png)

<sub>[Example drawing](examples/dordrecht-nlcs): BGT, cadastre and a KLIC delivery around the Grote Kerk in Dordrecht. A1 at 1:500, made with five commands. Available as DWG, PDF and PNG.</sub>

## What makes Open Infra Studio different

1. **GIS and civil design in one CAD drawing.** No export–import between a GIS program and a CAD program: map services, open data, terrain, alignments, corridors and drawing sheets all live in the DWG.
2. **600+ map services in 45 countries, searchable.** A built-in catalogue of checked public WMS, WFS and tile services without API keys. Search by place or theme in several languages (*cadastre*, *kadaster*, *Flurstücke*, *cadastro*), see what covers the place on the map, and load it reprojected into the project's coordinate system.
3. **Any coordinate system.** All of EPSG and ESRI built in, with the transformation that fits the place and how accurate it is; WMS, WFS and tile data are reprojected on the fly.
4. **Open 3D city models from anywhere.** CityGML 1.0–3.0 and CityJSON 1.x/2.0, streamed object by object and filtered to the project area while reading: a 97 MB city tile loads in under two seconds.
5. **Underground in 3D.** KLIC cables and pipes as tubes at their (assumed) depth, BRO cone penetration tests and boreholes as soil columns classified with Robertson (2010), and a see-through ground to look at it all from below.
6. **History at the click of a button.** Every Dutch topographic map since 1815 (Topotijdreis) and the cadastral maps of 1832 (HisGIS) as underlays, next to Natura 2000, the geomorphological map and the soil map.
7. **A full 3D city model in one command.** Terrain coloured by the aerial photo, every building from 3D BAG (roof colours from the photo, walls by year of construction), the whole BGT in 3D, trees, water at its level.
8. **Drawing-standard aware.** Every object lands on its NLCS layer with its source attributes as object data; NLCS check and repair, quantities per object, and design changes back to the BGT as an IMGeo-GML mutation.
9. **Civil design after the FreeCAD Road workbench.** Survey points, LandXML, TIN, alignments with stationing, length, design and cross sections, corridors with daylight and a mass balance.
10. **Agent-ready.** Every command takes arguments and answers in JSON; an MCP server exposes 39 tools, so an AI assistant can build whole models.
11. **International first, Dutch when you need it.** English and Dutch interface following Open CAD Studio's language; the Dutch modules sit in one group and can be switched off.
12. **Open BIM out.** One command writes the drawing as IFC 4.3, with alignments, the georeference and the object data: ready for any IFC 4.3 viewer or BIM tool.
13. **Free and open source (GPL-3.0).** No licence fees, no lock-in, built on the open-source Open CAD Studio.

## At a glance

| | |
|---|---|
| **Coordinate systems** | every EPSG and ESRI code (about 10,700) with about 2,200 datum transformations, built in, offline |
| **Service catalogue** | 611 checked public services (430 WMS, 135 WFS, 46 XYZ) in 45 countries, Europe, Africa and worldwide, searchable by place, theme and coordinate system, plus built-in presets and your own servers |
| **3D city models** | CityGML 1.0–3.0 and CityJSON 1.x/2.0 import, reprojected and filtered to the project area while reading |
| **Historical maps** | Topotijdreis (every Dutch topographic map 1815–2014) and HisGIS 1832 cadastral maps, via map tile caches and XYZ tiles |
| **Map backgrounds** | 5: OpenStreetMap, PDOK BRT (standard and grey), PDOK aerial photo, Sentinel-2 |
| **One-click imports** | 11 OpenStreetMap themes, 11 PDOK datasets, 11 quick buttons |
| **Civil design** | survey points (PNEZD/PENZD/CSV), LandXML 1.x, TIN, alignments, length, design and cross sections, corridors with 4 assemblies, earthworks with a mass balance |
| **File formats** | 24 file formats to open (vector GIS, rasters and height grids, point clouds, survey points, LandXML, CityGML/CityJSON, KLIC), 9 kinds of output files including IFC 4.3, 12 web service and data protocols: see [File formats](#file-formats) |
| **Automation** | arguments and JSON results for every `CIV_` command and the GIS data commands; MCP server with 39 tools |
| **Commands** | 35 `GIS_*` commands for the ribbon, scripts and automation |
| **Code** | about 29,000 lines of Rust, 120 unit tests; Linux, Windows and macOS builds |

**Plus, for the Netherlands:**

| | |
|---|---|
| **NLCS 5.02 built in** | 3,659 objects in 32 main groups, 10 disciplines, 4 drawing statuses, 256 colours |
| **NLCS linetypes** | 543 (107 plain dash patterns, 436 with symbols or text) |
| **BGT → NLCS** | 719 rules from the official NLCS-BGT 5.0 mapping; designs go back to the BGT as IMGeo-GML 2.1.1 |
| **BGT** | 42 PDOK collections in 11 groups, current objects only |
| **KLIC** | 13 IMKL 2.0 themes: electricity (LS/MS/HS), data, gas (LD/HD), water, district heating, sewer, chemicals; areas with an *eis voorzorgsmaatregel* hatched, extra detailinfo marked, and the attachments (letters, conditions, sketches) to open from the window |
| **AHN** | AHN4 DTM/DSM at 0.5 m (PDOK WCS); AHN4/AHN5 point clouds (COPC), only the octree nodes of the project area are downloaded |
| **3D BAG** | every building in LoD 1.2, 1.3 or 2.2, with BAG id, year of construction, heights, floors, homes, volume, wall and roof areas and roof directions as object data; buildings without a model as an outline, underpasses with their clearance and whether it was measured |
| **KLIC in 3D** | cables and pipes as tubes at their (assumed) depth under a see-through ground |
| **BRO subsurface** | cone penetration tests and boreholes as 3D soil columns (Robertson 2010 classification) |

## In Open CAD Studio

![Open CAD Studio with the Open Infra ribbon tab and the example drawing](docs/images/open-cad-studio-open-infra.png)

The ribbon tab **"Open Infra — GIS"** puts the worldwide tools first. Everything that only works in the Netherlands sits in one compact group of menus, and can be switched off (see [Language and Dutch modules](#language-and-dutch-modules)). Labels follow the interface language; the Dutch label is given in brackets.

| Group | Button | What it does |
|---|---|---|
| Location | **Geolocation** (Geo-locatie) | Set the project location. Click it on the map, or search an address, street, place, parcel, `lat, lon` or RD `x y`; worldwide via Nominatim, in the Netherlands also PDOK. Choose the coordinate system (a list of common ones, or any EPSG or ESRI code), draw or type the bounding box, and choose absolute or relative coordinates. The location is stored in the drawing (NOD XRecord `OPENINFRA/SITE`). |
| | **Area** · **Point info** · **Coordinates** | Pick the import area in the drawing, read a point's coordinates, convert coordinates. |
| Maps & data | **Services worldwide** | The service browser: search 600+ WMS, WFS and tile services in 45 countries, see what covers a place, and load a layer (see below). |
| | **WMS / TMS** · **WFS** | Any server: browse its layers or feature types, **Test** on the map, then import as image underlay or as vectors with attributes. Historical maps too: Topotijdreis (every Dutch topographic map 1815–2014, an ArcGIS tile cache in RD) and the HisGIS cadastral maps of 1832. |
| | **OpenStreetMap** | Worldwide themes: buildings, roads, rail, water, civil structures, land use, cables and pipelines, fences, house numbers. Most themes come from OpenFreeMap vector tiles in about a second; land use, cables, pipelines and fences come from the Overpass API (see *OpenStreetMap import* below). |
| | **Quick (world)** ▾ | One click: OpenStreetMap map, Sentinel-2 satellite image, OpenStreetMap vectors. A map image from a quick button, the PDOK catalogue or a script without `RES=` (`GIS_SERVICE_LOAD`: without `RESOLUTIE=`) picks its resolution from the area: the finest of 10 cm, 25 cm, 50 cm, 1 m, 2.5 m … whose image stays within 25 million pixels, also when the server delivers it in another CRS (tiles: never finer than the server's deepest level, measured in the drawing; a level the server turns out not to have is retried up to three levels coarser), and the message names it. A WMS layer that only draws at certain scales (the cadastral map up to 1:6001, 1.68 m/px) gets a request just inside that scale when the next step would pass it (the scale of the request as the server receives it, in its own CRS), and refuses an area too large even then instead of importing an empty image. A list of layers gets a scale at which all of them draw when that fits, else one at which at least one does. The aerial photo keeps its own rule. |
| | **Open file** | GeoJSON, Shapefile, GeoPackage, KML/KMZ, GPX, GML, CSV, GeoTIFF, ASC, JPG/PNG with world file, LAS/LAZ. A [survey description](docs/civiel-uitwisseling.md#survey-points-from-geojson) can turn GeoJSON points into observations for terrain and sections. |
| Elevation | **Spot heights** · **Contours** · **Profile** | Heights from AHN4 in the Netherlands and from Terrain Tiles elsewhere: spot heights in a grid, labelled contour lines, and length profiles with a band of distances and heights. |
| Netherlands | **Dutch base data** ▾ | BGT · BRK · KLIC window, BGT import and update, cadastre, KLIC delivery, GWSW sewers, BRO CPTs and boreholes, the AHN window and point cloud, the PDOK catalogue. |
| | **Dutch maps** ▾ · **Dutch vector data** ▾ | One click: aerial photo, cadastral map, AHN, Natura 2000, geomorphological map, soil map, HisGIS 1832, Topotijdreis; BAG, parcels, NWB roads and hectometre posts, ProRail tracks. |
| | **NLCS** ▾ | NLCS check and repair, quantities, bill of quantities, BGT mutation. |
| Output | **Drawing sheet** (Tekenblad) · Servers | A layout with a window on the import area: frame, title block, legend of the layers used, north arrow, scale bar and coordinate crosses. Manage presets and your own WMS/WFS/XYZ servers. |
| Library | **Infrastructure** · Vehicles · Catalogue · Swept path | 94 parametric infrastructure items on NLCS layers, checked connectors and regeneration of connected objects; design vehicles and swept paths. |

### Layer groups per import

Each import puts its layers in a layer group of its source in Open CAD Studio's Layer Manager, for overview: right-click the group in the tree to turn all its layers on or off, freeze or thaw them, or lock or unlock them in one go, or click it to list only its layers. A group is not a way to remove an import: a layer can hold other work too (drawn by hand, a design such as a corridor, another source), and a layer two sources draw on is in both their groups. To remove an import, use **Remove import** (`GIS_IMPORT_REMOVE`, below).

- **Name:** the source, as the layers are named after it: `BGT` (also *BGT update*, its retired objects and BGT in 3D), `Kadaster`, `KLIC`, `GWSW`, `BRO`, `AHN`, `Tekenblad`. A source named by its data has its kind in front: a WMS map's title (`WMS-Luchtfoto_2025`), an XYZ map (`XYZ-…`), a WFS feature type (`WFS-pand`), a file's name with its extension (`Bestand-wegen.csv`, so `wegen.csv` and `wegen.gpkg` have a group each). Open CAD Studio compares group names without regard to case, so a file `bgt.csv` gets `Bestand-bgt.csv` and never joins the BGT group. A terrain made from AHN or a point cloud joins that source's group. Importing the same source again, also at another project location, fills the same group, because it draws on the same layers.
- **Only its own groups:** Open Infra records in the drawing which groups it made, and only ever adds to those. When the drawing already has a group of that name that someone made, or the name is longer than 60 characters, the import's group ends in a short code of the source (`BGT-1A2B3C`).
- **Undo:** an import and its layer groups are one step: one Ctrl+Z takes back both (Open CAD Studio v2026.48 or later). Only when the import finished while another drawing was active or a command ran does its group follow later, as a step of its own.
- **No spaces:** Open CAD Studio reads group and layer names on its command line word by word. Spaces become `_`, also in the layer names Open Infra makes (`GIS-WMS-LUCHTFOTO_2025`). When a drawing from before layer groups has only the old layer with spaces (`GIS-WMS-LUCHTFOTO 2025`), the import draws on it as before and renames nothing; that layer stays out of the group and the command line says so. A layer name you type for a file import is drawn on exactly as typed; with a space it stays out of the group, and the dialog says so next to the field. Without a space, the layers per value it makes (*One layer per value of*) have no spaces either (`ADRESSEN-HOOFD_STRAAT`) and are in the group too; a value's old layer with spaces from before layer groups (`ADRESSEN-OUDE WEG`) is drawn on as it is and stays out.
- **Busy:** if another drawing is active or a command is running when the import finishes, the command line says so and the group follows as soon as the drawing is active and free again. If the import is undone before then, the group lapses.
- **Not locked:** the drawing sheet and a terrain from an outside source go into their group without being locked, also with *Lock imported layers* on.
- **Locked, and still a layer to build on:** with *Lock imported layers* on, an import locks the layers it draws on, so what it brought in is not edited by accident, and the drawing records which layers it locked. Such a layer can be shared with your own work: an axis read from a LandXML file with `STATUS=N` lies on the layer where `CIV_ALIGNMENT` draws axes and a corridor draws its 3D axis. Open Infra's tools draw there, replace what they drew there before, and lock the layer again. A layer you locked yourself stays yours: a tool that would draw there stops, draws nothing, and names the layer. A drawing from before this record does not say which layers an import locked: there a tool treats every locked layer as one you locked.

### Removing an import

**Remove import** (`GIS_IMPORT_REMOVE`, in *Output*) removes one import and only what it drew. Open Infra records each import in the drawing: per source and per undo step, the elements it drew. Pick an element of the import; or list the imports with `GIS_IMPORT_REMOVE LIST` and give one's id: `GIS_IMPORT_REMOVE 2A3F`. The command removes the elements of that record that are still in the drawing, also from a locked layer, and then each of their layers that is empty afterwards. Work drawn by hand on the same layers, a copy of an imported element, a design and other imports (also of the same source, such as a re-import) stay. It is one undo step.

### Infrastructure library

The infrastructure library covers paving, kerbs, sewers and fittings, drainage, utilities, lighting, green spaces, street furniture, signs, annotations and configurable sections. Connections check system, diameter, direction and socket occupancy. Kerbs can follow a surface edge; dependent objects are regenerated when parameters change. The geometry is custom and schematic, classified using NLCS 5.0.2.

See the [library guide](docs/infra-bibliotheek.md), [complete item inventory](docs/infra-objecten.md) and [DWG/DXF examples](examples/infra-bibliotheek). MCP provides `infra_catalog`, `infra_place`, `infra_inspect` and `infra_update`.

### Language and Dutch modules

- **Language:** English or Dutch. Open Infra Studio follows Open CAD Studio's interface language (`language` in its `settings.json`; with "system" the system locale, as the host does) and falls back to English. A choice made in the workbench (NL / EN in the navigation column) overrides that.
- **Dutch modules on/off:** next to the language choice. Off removes the Netherlands group from the GIS ribbon and the Dutch 3D menu from the Civil design ribbon, for users elsewhere. Both are stored in `<config>/OpenCADStudio/open-infra/settings.json` (`language`, `netherlands`) and take effect after a restart.
- **Icons:** the workbench windows have their own icon in the taskbar (a map pin for GIS, a profile for Civiel).

## Service browser: WMS, WFS and tiles worldwide

The page **Services wereldwijd / Services worldwide** (ribbon button in *Kaarten & data*, command `GIS_SERVICES`) searches one catalogue:
- the 19 built-in presets;
- 611 checked public services without an API key from GIS2BIM's worldwide list ([`assets/servers/world.json`](assets/servers/world.json));
- your own servers.

What it offers:
- **Search** in free text, in Dutch or English, over name, provider, country, region and theme. Theme words work in several languages: *kadaster*, *percelen*, *cadastre*, *parcels*, *Flurstücke* and *cadastro* all find cadastral services; *luchtfoto* / *aerial* / *orthophoto*, *hoogte* / *elevation* / *DEM* and *bodem* / *geology* work the same way. Place names work too, also in other languages (*Bayern*, *Vlaanderen*, *Wenen*).
- **Filter chips** for the 17 categories and for the type (WMS, WFS, XYZ tiles).
- **Op deze locatie / At this location** keeps the services whose coverage contains the centre of the workbench map, or the project location. Pan and zoom the map to a place, or click it, to see what is available there. Local services come first, then national ones, then worldwide ones. Open CAD Studio does not share its view with plugins, so the workbench map stands in for it.
- **Results** are grouped by country. Each shows the name, provider, type, category, coordinate systems (the request CRS first) and licence.
- **A chosen service** fetches its GetCapabilities in the background. The page then lists the layers or feature types, each with its WGS 84 extent and its coordinate systems, and says whether the location lies inside. The map shows the service's coverage (orange) and the layer's extent (green).
- **Combination** in a WMS list draws the preset layers together in one image. Pick an individual layer to inspect it, then choose the combination again to restore the preset. If a layer disappears or the layers share no coordinate system, you can still choose an available layer. A connection without a preset starts on the first layer.
- **Coordinate systems side by side:** the project CRS next to the service's. Each service CRS is marked with how accurately it reaches the project CRS (*exact*, *within about 1 m*, *accuracy unknown*) or *cannot transform*; the request uses the most accurate one, and a line says how the data will reach the project CRS. When none of the service's systems can be transformed, the page warns.
- **Load into the drawing** for the project area, through the same code as the WMS and WFS pages. WMS and tiles become image underlays, reprojected when the server lacks the project CRS. Select an imported WFS object and open **Properties → Extended Data** to see its source attributes, such as `bouwjaar` and `identificatie` for BAG buildings. As with local GIS files, the import stores up to 40 non-empty attributes per feature as `OPENINFRA` XDATA. **Add to my servers** keeps a copy among your own servers. **Open on the WMS/WFS page** gives all the import options.
- **Other service (URL):** open any WMS, WFS or tile URL in the same view.
- **QGIS connections:** on the page *Serverbeheer / Server management*, read a connections file exported from QGIS (Data Source Manager ▸ *Save connections*, for WMS/WMTS, WFS or XYZ tiles), or drop it on the window. A preview lists every connection with its type and address; tick the ones to add and they are stored in one save and appear in the service browser under *QGIS*. Names, addresses and the zoom range of XYZ tiles (`zmin`, `zmax`) come along; `{-y}` (TMS) and `{q}` (quadkey) tile addresses work. Connections that need a password, send their own HTTP headers or referer, invert the axis order, or use tiles Open Infra cannot draw (512 px, elevation tiles, other placeholders) are shown with the reason and are not added. Passwords are never read into Open Infra. Connections already among your servers or the presets are marked and skipped, so importing the same file twice adds nothing.

Coverage is a bounding box in WGS 84 per service. `tools/import_gis2bim_servers.py` takes the state, province or city the coverage text names (German Länder, Austrian and Australian states, Flanders, Wallonia, Brussels, UK nations, Spanish and Italian regions, cities such as Vienna, Prague, Toronto and Cape Town), otherwise the country or region. A box is coarse: it can include a strip of a neighbouring country.

The separate weekly [catalogue health report](docs/kaartcatalogus-gezondheid.md) checks public endpoints and preset layers, saves JSON and Markdown artifacts, and lists failed probes without changing the catalogue. Pull-request tests use fixed offline fixtures.

For scripts and the MCP server (`gis_services`, `gis_service_load`):

```
GIS_SERVICES ZOEK="cadastral parcels" HIER ID=s1          → data.services: id, type, name, provider, country, coverage,
                                                             category, url, default_layer, crs, license, terms, bbox
GIS_SERVICES ZOEK=luchtfoto CATEGORIE=aerial TYPE=WMS LON=16.37 LAT=48.21 LIMIET=10
GIS_SERVICE_LOAD DIENST=w-de-by-ldbv-alkis-parzellarkarte-25832 [LAAG=<layer>] [RESOLUTIE=<m/px>] [LIMIET=5000]
```

Use `LAAG` or `LAYER` with `GIS_SERVICE_LOAD` and `GIS_Q_SERVER` to specify one WFS feature type or a list of WMS layers in drawing order. For example, `GIS_SERVICE_LOAD DIENST=w-de-nw-geobasisnrw-alkis-25832 LAAG=adv_alkis_flurstuecke,adv_alkis_gebaeude` draws parcels first, then buildings. Omitting the option uses the catalogue selection. If the service no longer offers the requested layer or feature type, the command names it and leaves the drawing unchanged.

You can save a connection even when the service is temporarily unavailable. Loading waits for a valid selection. A WFS type saved in Services keeps its exact spelling. For a typed command argument or an older handwritten default, a case-insensitive match works only if it identifies a single type.

Combined WMS maps have a short code at the end of their drawing layer and group names so you can switch them off separately from a map with the same title. The drawing links a fingerprint of the endpoint and ordered layer names to the DWG layer's identifier. Rename that layer, save and reopen the drawing, and the next import follows the new name. You can safely use the old name for your own linework.

You can save several choices from the same service. Use `GIS_SERVICES` to find their IDs. If an older profile gave them the same ID, the first keeps it and the others get unused numeric suffixes. Opening the list leaves the file untouched. The next edit to your server list saves the separate IDs.

## The Civil design tab

A second plugin, `openaec.open-infra-civiel`, adds the ribbon tab **"Civil design"** (in Dutch "Civiel"). It shares the engine and the project location with the GIS tab. Everything goes on NLCS layers.

| Group | Tools | What they do |
|---|---|---|
| Punten (points) | **Punten importeren** (import points) · Punt plaatsen (place point) · [Hoogtereferentie (height reference)](docs/civiel-uitwisseling.md#height-references) · Punten exporteren (export points) · LandXML | PNEZD/PENZD/CSV import detects the separator, decimal comma and north/east order. Points on `OG-HOOGTEPUNT` carry the number, height, code and any declared vertical datum. Clicked points get their ground height from the TIN or AHN. LandXML 1.x brings in points, surfaces and alignments (lines, curves, clothoid spirals). |
| Oppervlak (surface) | **TIN maken** (create TIN) · Hoogtelijnen · Hoogteanalyse (height analysis) · Grondverzet (earthworks) | A TIN (Delaunay, longest-edge filter) from points, 3D lines, contour lines or AHN, as 3D faces on `OG-TRIANGULATIE`: status **B** for existing ground, **N** for a design. Then: exact contours on the TIN; elevation bands as filled areas bounded by those contours, with each band's plan area in the legend; cut and fill between design (N) and existing (B), or against a level. |
| As (alignment) | **As maken** (create alignment) · As verschuiven (offset alignment) · Station / offset | An alignment from a polyline or from points of intersection with curve radii (*by layout*). It gets stationing `0+100` on `AM-KILOMETRERING`, tangent points BB/EB/HP on `AM-TANGENTPUNT` and radius labels. Then: offset lines; station and offset of any point. Station equations come in with a LandXML. Where a station then exists twice, the drawing and the answers say which one: `0+140 R1` before the first equation, `0+140 R2` after it. Type it the same way: `VAN=140R2`. |
| Profielen (profiles) | **Lengteprofiel** (length profile) · Ontwerpprofiel (design profile) · Dwarsprofielen (cross sections) | Length profile over the [existing ground](docs/civiel-uitwisseling.md#one-existing-ground) (the TIN, else AHN), with stationing, heights and an alignment band. Where surveys overlap along the axis, the one on top in the order gives the height, and the profile names them in order. The design profile comes from PVIs or a line drawn in the profile: parabolic vertical curves (crest and sag, with L and R), and grade labels. Cross sections along the alignment in a grid of views. Where a section cuts a KLIC cable, pipe or casing it shows a ring at the usual cover depth per network type, marked *diepte aangenomen* (depth assumed). |
| 3D model | **CityGML/JSON** · **View** ▾ (terrain + aerial photo, see-through ground, water level) · **3D Netherlands** ▾ | Open 3D city models (CityGML, CityJSON) from anywhere; the terrain of any place in the world with its aerial or satellite photo; make the ground transparent to look at cables, pipes and soil columns beneath. The Dutch menu: the whole 3D model in one go, 3D BAG, BGT in 3D, KLIC in 3D, BRO CPTs in 3D, water level. See below. |
| Corridor | **Corridor** | An assembly swept along the alignment and its design profile (or a level). Assemblies: *weg*, *fietspad*, *snelweg*, *dijk* (road, cycle path, motorway, dike); lane and shoulder widths, cross slopes, fill/cut slopes, crest and superelevation in curves (with runoff) are all adjustable. The corridor builds: daylight to the ground; a design TIN (status N); 3D feature lines (asphalt edge, shoulder, toe and crest of slope); cut and fill per section with average-end-area volumes and a mass balance (CSV); optional section views with the design. |
| 3D-model (3D model) | **3D BAG** · Terrein + luchtfoto (terrain + aerial photo) · BGT naar 3D (BGT to 3D) | See below. |

**Grading** (feature lines, plateaus and slopes into one design surface, exact TIN-to-TIN volumes, mass haul): see [docs/civiel-grading.md](docs/civiel-grading.md).

**Geotechnics** (soil profiles from BRO CPTs and boreholes, slope stability with Bishop and Fellenius, settlement of fills with Koppejan or Terzaghi; a calculation aid, not a stamped design): see [docs/geotechnics.md](docs/geotechnics.md).

**Bladen** (sheets, plan production): sheet sets along an alignment with plan and profile in paper-space layouts, a PDF per sheet, and labels that follow their source — see [docs/civiel-bladen.md](docs/civiel-bladen.md).

Corridor parts (kerbs, footways, cycle paths, ditches, pavement layers), your own assemblies as JSON, junctions and roundabouts: see [docs/civiel-corridor.md](docs/civiel-corridor.md).
**Exchange:** `CIV_LANDXML_EXPORT` writes LandXML 1.2 (points, TINs, alignments with ground and design profiles, corridor feature lines), checked against the XSD and read back; see [docs/civiel-uitwisseling.md](docs/civiel-uitwisseling.md). `CIV_COMPARE` tells what another version of the drawing (a DWG or DXF, or a GWSW file that came back) changed, object by object.


Sewer design (group **Riolering**: runs of manholes and pipes with their invert levels, length profile, checks, GWSW-OroX and CSV export) is described in [docs/civiel-riolering.md](docs/civiel-riolering.md).

Clothoids, design criteria checks (ROA, NOA, AASHTO), sight distance and rail (cant, turnouts): see [docs/civiel-as-spoor.md](docs/civiel-as-spoor.md).

The window page **Civiel — instellingen** (settings) holds all settings, and they also apply to the ribbon buttons. Checked on a real road near Dordrecht: the corridor's average-end-area volumes and the independent TIN-to-TIN grid volume agree within 2 %.

Survey codes to linework and symbols, parcels, water drops, catchments and ponds, swept paths in reverse and NEN 2443 parking bays: see [docs/civiel-overig.md](docs/civiel-overig.md).

## 3D city and landscape model

| | |
|---|---|
| **Terrein + luchtfoto** (`CIV_AERIAL_TERRAIN [CEL=] [FOTO=]`) | The ground of the project area as a 3D surface, anywhere in the world. Each cell takes the colour of the photo beneath it, quantised to a palette, with one mesh per colour; gaps (water, under buildings) are filled from their lowest neighbour. Heights: AHN in the Netherlands (cells of 2 m by default), elsewhere the Terrain Tiles mosaic, mostly US-government data (NASA SRTM, USGS 3DEP and GMTED2010, NOAA ETOPO; cells of 10 m by default, 5 m at best). Photo (`FOTO=auto`): the PDOK aerial photo (8 cm) in the Netherlands, the USGS National Map imagery (public domain) in the United States, and Sentinel-2 cloudless by EOX (10 m, the 2016 mosaic under CC BY 4.0) elsewhere. `FOTO=pdok`, `usgs`, `sentinel2` or `sentinel2-2017` … `sentinel2-2025` chooses one; the later Sentinel-2 years are CC BY-NC-SA 4.0 (non-commercial), and the command says so. Tested at Half Dome (Yosemite) and the Matterhorn. |
| **3D BAG** (`CIV_BAG3D`) | Every building from the [3D BAG](https://3dbag.nl) (© 3DBAG by tudelft3d and 3DGI, CC BY 4.0) in LoD 1.2, 1.3 or 2.2. **Properties** shows its data under **Building**. A building without a model is drawn as an outline on the ground. The ceiling of an underpass lies on its own layer and says whether its clearance was measured or assumed. The answer counts the buildings without a model, those that are only a block, and those whose model may be wrong or out of date. `STIJL=mooi` ("nice", the default): crisp planes, each roof in its colour on the aerial photo, walls by year of construction, monuments in stone, windows per storey and a plinth into the ground. The windows and wall colours are made up by Open Infra, not measured: `RAMEN=nee` leaves out the windows, `STIJL=nlcs` both. `STIJL=maquette`: a white architectural model. `STIJL=realistisch` or `nlcs`: two plain colours, or the layer colours. |
| **Waterpeil** (water level, `CIV_WATER_LEVEL PEIL=<m NAP>`) | A water surface at a level over the project area: what floods, and which share of the area lies lower (AHN ground). Again with another level moves the same surface. |
| **KLIC in 3D** (`CIV_KLIC3D [<delivery>] [VERGROOT=1]`) | The cables and pipes of a KLIC delivery as 3D tubes under the AHN ground, in IMKL colours on their NLCS layers, at the usual cover depth per network type (data and low voltage 0.6 m, medium voltage and gas 0.8 m, water 1.0 m, high voltage 1.2 m, gravity sewer 2.0 m; for a casing shared by several networks the deepest of theirs). The diameter comes from the delivery, with its unit; a pipe without a usable one gets an assumed thickness per network type, and the answer says how many. Ducts and cable beds are grey sleeves; appurtenances are short columns. The depth is assumed: depths in the delivery are counted and named in the answer, not used yet. Without a file, the delivery that is in this drawing is used; when there are several, or its file is gone, the command asks for the file. Where no ground height is known within 80 m the cable is not drawn: a text stands there, and the answer names the network operator and theme. `VERGROOT=` thickens the tubes for overview pictures. |
| **Maaiveld doorzichtig** (see-through ground, `CIV_SEE_THROUGH [PCT=70] [ALLES] [UIT]`) | Makes every ground surface (terrain, BGT in 3D, water, TIN) transparent, so cables, pipes and soil columns can be seen beneath it from any angle. Buildings stay solid unless `ALLES` is given; `UIT` makes the ground opaque again. |
| **CityGML/JSON** (`CIV_CITYGML <file> [STIJL=]`) | A 3D city model from a file: CityGML 1.0, 2.0 or 3.0 (`.gml`, `.xml`), IMGeo/BGT GML, CityJSON 1.x/2.0 (`.city.json`) or CityJSONSeq (`.city.jsonl`). The file's coordinate system (EPSG codes, RD + NAP 7415, the German AdV names such as `ETRS89_UTM32*DE_DHHN2016_NH`) is transformed to the project location, and only objects in the project area are kept while reading. Buildings get roof and wall meshes on the NLCS building layers, in the same styles as the 3D BAG (walls by year of construction when the file has it); the highest LoD per object is used. Roads, green, water, bridges, tunnels and land use go to the NLCS layer of their BGT counterpart, relief (TIN) to the triangulation layer. 2D objects (IMGeo) are made 3D like `CIV_BGT3D`: draped on the AHN, water at its level, buildings extruded. Tested with the NRW LoD2 tiles (Cologne, 56–97 MB, 1,600–4,500 buildings in 1–2 s) and 3D BAG CityJSON. |
| **BGT naar 3D** (`CIV_BGT3D`) | The whole BGT of the project area in 3D, on its NLCS layers. Areas are draped on the ground: the edges every 3 m, a grid inside, and holes respected. Buildings and walls are extruded to the AHN surface, water lies at its level, bridges at deck height, lines are draped, and posts and trees become 3D symbols (trees with a round crown). Colours are natural by default (asphalt, paving, grass, water…); `KLEUR=nlcs` uses the layer colours. |

![3D BAG styles: current, mooi and maquette, Grote Kerk and a block by the harbour](docs/images/3d-bag-stijlen.png)

![Dordrecht city centre in 3D: AHN terrain with the aerial photo, the BGT in 3D and 3D BAG LoD 2.2, with a ring road and a dike as corridors](docs/images/dordrecht-3d-model.png)

| The Grote Kerk (3D BAG LoD 2.2) and the harbours | Ring road corridor with its cross sections |
|---|---|
| ![Grote Kerk](docs/images/dordrecht-3d-grote-kerk.png) | ![Corridor](docs/images/dordrecht-corridor.png) |

An agent built this 1.2 × 1.0 km model of Dordrecht city centre through the MCP server. The [model test](tests/e2e/mcp_model.py) also checks that the quantity and NLCS reports run successfully.

- 299,000 photo-coloured terrain cells;
- 18,560 BGT objects (about 480,000 triangles);
- 2,864 buildings in LoD 2.2 (204,000 triangles);
- a 1.2 km ring road and a 0.9 km dike as corridors, with 178 cross sections. Their earthworks from the sections and from the design TIN against the existing ground agree within 1 %.

**Large drawings:**
- Open Infra Studio sends entities in batches of less than 64 MB and draws 3D objects as light MESH entities.
- It keeps an object index in the drawing (`OPENINFRA/INDEX`: terrains, alignments, profiles, corridors, survey points), so the civil commands fetch what they need by handle at any drawing size.
- The NLCS check, quantities, the GeoPackage and GeoJSON export and the copy with GEODATA read the whole drawing, with its layer properties and draw order, at any size.
- **Open CAD Studio v2026.42 and v2026.43** use a fixed 16 MiB view by default. For large drawings such as Dordrecht, set the environment variable `OCS_V4_SNAPSHOT_SEGMENT_SIZE=268435456` before starting Open CAD Studio to use a 256 MiB view.

## Subsurface: CPTs and boreholes from the BRO

The BRO (Basisregistratie Ondergrond, the successor of DINOloket) holds the Dutch cone penetration tests and borehole descriptions as open data (CC0). Open Infra Studio reads them from the public REST services at `publiek.broservices.nl`:
- **CPT** (`sr/cpt/v1`): cone resistance qc, local friction fs and friction ratio Rf per depth, the surface level in m NAP and the end depth.
- **BHR-GT** (`sr/bhrgt/v2`): geotechnical boreholes, with the soil layers described by NEN-EN-ISO 14688 (or NEN 5104 for archive data).

| | |
|---|---|
| **Sonderingen 3D** (`CIV_CPT3D`, Civil design → 3D model) | Every CPT and borehole in the project area becomes a vertical column from its surface level (m NAP) down: 12 sides for a CPT, 8 for a borehole, radius 0.4 m. Each soil layer is its own mesh in a conventional colour: sand yellow, silty sand pale yellow, silt/loam grey-green, clay green, peat brown, gravel orange, made ground grey. Beside each CPT, qc (red, east, 0.1 m per MPa) and Rf (blue, west, 0.25 m per %) are drawn as 3D lines. A plan symbol with the BRO id, surface level and end depth goes with each column. |
| **Sonderingen en boringen (BRO)** (`GIS_Q_CPT`, GIS → BGT · BRK · KLIC) | Only the plan symbols and labels, without fetching the measurements: a quick overview of what has been tested. |

- **Soil type from a CPT:** each sample is classified with Robertson's (2010) soil behaviour type index, Isbt = √((3.47 − log₁₀(qc/pa))² + (log₁₀ Rf + 1.22)²), with pa = 0.1 MPa:

  | Isbt | SBT zone | Soil |
  |---|---|---|
  | > 3.60 | 2 | peat / organic soil |
  | 2.95–3.60 | 3 | clay |
  | 2.60–2.95 | 4 | silt mixtures (silt/loam) |
  | 2.05–2.60 | 5 | sand mixtures (silty sand) |
  | 1.31–2.05 | 6 | sand |
  | < 1.31 | 7 | gravelly to dense sand |

  Consecutive samples of the same class form one layer. Layers thinner than 0.2 m (`MINLAAG=`) join their thicker neighbour. Gaps without measurements (a predrilled top, missing data) stay as layers "onbekend".
- **Boreholes:** the described soil name decides the class by its main noun. For example `zwakSiltigZand` is sand, `kleiigZand` silty sand, `zwakZandigeKleiMetGrind` clay, `mineraalarmVeen` peat. Made ground (`puin`, `beton`…) is grey.
- **Object data:** every layer carries the BRO id, date, surface level (m NAP), end depth, soil type and description, top and bottom of the layer in m NAP, and for CPTs the mean qc and Rf.
- **Layers:** NLCS `MO-ONDERZOEK_SONDERING` and `MO-ONDERZOEK_BORING`: G for the columns and graphs, S for the plan symbol, T for the labels. These are the NLCS objects for site investigation.
- **Arguments:** `BRON=sonderingen|boringen|alles`, `MAX=100` (of each kind, nearest to the centre), `STRAAL=0.4`, `MINLAAG=0.2`, `QC=nee` (no graphs), `LABELS=nee` (no plan symbols). With `ID=` the result lists every column with its layers. The MCP tool is `civ_subsurface`.
- **Large areas:** the BRO answers a search with at most 2000 objects. A larger area is split in four automatically.

## Scripting, API and MCP server

Every `CIV_` command and the GIS data commands take arguments:
- `KEY=value`;
- points `x,y` in project coordinates;
- lists separated by `;`.

With `ID=<name>` the outcome is written to `<config>/OpenCADStudio/open-infra/api/<name>.json`, as `{ok, message, data}` with handles, lengths, volumes and so on. This makes Open Infra Studio drivable from scripts and from Open CAD Studio's REST/automation API. `CIV_HELP` and `GIS_HELP` list the arguments.

```
GIS_SITE RD 104900 425350 1200 1000 Dordrecht binnenstad ID=s1
CIV_ALIGNMENT PI=104350,424900;104800,424950;105300,424900 R=200 NAAM=Rondweg ID=a1     → data.as = handle
CIV_DESIGN_PROFILE AS=<handle> PVI=0:1.5;400:3.0;800:2.0 BOOG=120
CIV_CORRIDOR AS=<handle> SJABLOON=weg RIJSTROOK=3.5 TALUD=3 DWARSPROFIELEN=ja ID=c1
```

An agent connected to Open CAD Studio's own MCP server (`OpenCADStudio --mcp`) reaches these commands through three tools in each plugin: `commands`, `run` and `status`. Read [AI tools of the plugins](docs/ai-tools.md).

The separate [MCP server](mcp/README.md) (`mcp/open_infra_mcp.py`, Python standard library only) offers one tool per command, from `oi_site` to `civ_corridor`, `civ_bag3d` and `oi_capture`. It finds every Open CAD Studio window by itself. The OpenAEC SuperCloud still uses it for its HTTP transport and work-folder guard.

## The workbench window

Every page follows the FreeCAD GIS dialogs:

1. A **map** at the top shows the project location and the bounding box.
2. Grouped settings follow.
3. A fixed action bar holds **OK en importeren**, **Test** and **Annuleren** (Cancel).

You choose the map background in a **Leaflet-style layer switcher** at the top right. Click the map to set the location; Shift+drag draws the bounding box.

| Geographic location | WMS preview (PDOK aerial photo, 8 cm) |
|---|---|
| ![Location page](docs/images/workbench-location.png) | ![WMS page with preview](docs/images/workbench-wms-preview.png) |
| **Server presets**, Netherlands, Flanders and worldwide | **BGT · Kadaster · KLIC** with the BGT preview in NLCS colours |
| ![Server list](docs/images/workbench-servers.png) | ![NLCS page](docs/images/workbench-nlcs.png) |
| **AHN-hoogtes** (AHN heights) with the contour preview (coloured by height) | **AHN5 point cloud** in Open CAD Studio (3D, by class) |
| ![AHN page](docs/images/workbench-ahn.png) | ![AHN5 point cloud](docs/images/ahn-pointcloud.png) |

## Dutch base data to NLCS

The NLCS tables and the official NLCS-BGT 5.0 mapping are built in from [`assets/nlcs`](assets/nlcs): objects, colours, linetypes, statuses, disciplines and main groups. The source is DigiGO / Stichting NLCS, under CC BY 4.0. `tools/nlcs_tables.py` regenerates them from a new NLCS publication.

- **Layers:** every object goes on its NLCS layer `STATUS-DISCIPLINE-HOOFDGROEP-OBJECT-ELEMENT`, e.g. `B-WE-VH-GESLOTENVERHARDING_ASFALT-G` or `B-OI-KL-GAS_LD-G`.
  - The layer gets the NLCS colour, lineweight and linetype for the chosen drawing status (B/N/T/V).
  - Linetypes are defined in paper millimetres, and entities get the linetype scale of the plot scale.
  - Elements: G for lines and areas, S for points, T for texts.
- **BGT:** current objects from the PDOK OGC API (`eind_registratie IS NULL`). Each object is mapped to the most specific NLCS-BGT rule, using function, physical appearance and plus attributes. Street names and house numbers are placed at their BGT rotation.
- **Cadastral map (BRK):** parcel boundaries on `KG-GRENS_PERCEEL`, and parcel numbers at their BRK rotation.
- **KLIC:**
  - IMKL 2.0 deliveries are read in full: what is not drawn is named in the answer, with its kind, its number and the reason.
  - Each theme goes on its KL or RI object.
  - Cables and pipes get labels such as `G-LD Stedin 160 mm PVC`, with duplicates on parallel cables left out.
  - IMKL theme colours can be used instead of the NLCS colours.
  - **Request** (`GIS_KLIC_REQUEST`, Dutch base data → *Prepare KLIC request*): an oriëntatieverzoek, graafmelding or calamiteitenmelding for the selected closed polyline (or the project's import extent). The location's nearest address and BAG id come from the PDOK Locatieserver. The request is checked locally against the Kadaster's rules for the B2B API: polygon (RD, simple, at most 50 points, within the Netherlands, 500 × 500 m or 2500 × 2500 m), required fields per kind, dates, lengths and code lists. It is written as the GIA-POST message `<drawing>_klic-aanvraag.json`, with the findings in `.md`. **Open Infra never sends it.** A KLIC notification is a paid, legal act in your name, and the B2B API needs a Kadaster OAuth client of your own. The requester's details (`klic-aanvrager.json`, written empty on first use) stay in the local config folder, never in the drawing.
  - **Deliveries read in by themselves** (`GIS_KLIC_WATCH`, Dutch base data → *Read KLIC deliveries automatically*): every minute, a new `Levering_*.zip` (or extracted delivery) in the folder is drawn into the drawing the command was given in. The folder defaults to the previous one, else Downloads; `GIS_KLIC_WATCH MAP=<folder>` picks another. `GIS_KLIC_FOLDER [MAP=]` does one pass, and `GIS_KLIC_FOLDER VOLGEN=nee` stops. The drawing remembers which notifications it holds, so nothing is drawn twice.
- **Object data:** each entity carries its source attributes as XDATA `OPENINFRA`, for example BGT `lokaal_id`, function and material, or the KLIC operator, diameter and material.
- **BGT mutation (`GIS_BGT_MUTATION`):** the design on NLCS layers back to the BGT, as IMGeo-GML 2.1.1 with a report beside the drawing.
  - Layers N become plan topography (IMGeo plus-status `plan`); R (or N with `GEREALISEERD`) is as built; V ends the BGT object. BGT objects keep their `lokaal_id`; new ones get `<bronhouder>.<uuid>`.
  - The NLCS-BGT mapping is used backwards. Where a layer stands for several BGT types or functions (asphalt: the BGT classes wegdeel, ondersteunend wegdeel or onbegroeid terreindeel, i.e. road section, auxiliary road section or unvegetated terrain), the type and function come from the object data, else from the BGT object the new surface covers most. What stays ambiguous is listed in the report, not exported.
  - Checks: self-intersections, at most 5000 points, coordinates to the millimetre, ring orientation, overlaps on ground level among the mutation and with BGT objects that stay.
  - The file is valid against the IMGeo 2.1.1 schema. The bronhouder's (the responsible authority's) BGT package reads it and delivers to the LV-BGT as StUF-Geo IMGeo through BRAVO.
- **NLCS++ Netbeheer** (the sector standard of the network operators for cables and pipes, V11–V12.1; crate [`nlcspp`](nlcspp), host-independent):
  - **Read:** an NLCS++ XML of any operator and version (the KLIC file button recognises it, or `GIS_NLCSPP_IMPORT <file>`) is drawn on its NLCS++ layers, with Z, every field as object data.
  - **Layer grammar both ways:** `<Status>-OI-KL-<parts>[-<toestand>]-<G|GV|S>`, e.g. `B-OI-KL-ET_LS_AANSLUITNET_400 V_4x10Cu as10-G`. The positions of attribute values follow the information model, the fixed parts the layers of the operators' DWG templates and the official example deliveries. On the official Enexis example, 594 of 785 objects get exactly the layer of the drawing; the others lie in that drawing on a layer their own XML attributes contradict.
  - **Code lists per operator** (Liander/Alliander, Enexis, Stedin), from their V12.1 XSDs: [`nlcspp/assets`](nlcspp/assets), regenerated with `tools/import_nlcspp.py`.
  - **Check** (Netherlands → NLCS → *NLCS++ check*, `GIS_NLCSPP_CHECK [NETBEHEERDER=]`): the schema rules (required fields, code values, lengths, types, geometry) plus rule R.5 of the operators and whether each object lies on the layer its attributes ask for, as **Fout**, **Waarschuwing** and **Informerend**. On the official examples it finds exactly the code-value errors the operator's XSD finds. The operators' full content rules (Schematron, 39 rules of *Inhoudelijke validaties*) run with `tools/nlcspp_schematron.py` (SaxonC-HE from Python, no Java).
  - **Delivery** (*NLCS++ delivery*, `GIS_NLCSPP_EXPORT [NETBEHEERDER=] [PROJECTNUMMER=] [AANNEMER=] [TEKENINGTYPE=] [VOLGNUMMER=] [PAD=]`): V12.1 XML beside the drawing with the project reference over the project area; `Handle` is the CAD handle of each element and `ID` follows from it, so XML and DWG stay linked. Valid against the operator's XSD (tested with the official examples).
- **Drawing sheet:**
  - The sheet is a layout: paper at 1:1, with a window on the model at the drawing scale. The paper (A3–A0, landscape or portrait) is the smallest that holds the project area at that scale.
  - Given again for the same area, the command updates the sheet that is there. Texts you typed in the title block or the legend, parts you moved and what you added yourself stay. A sheet that an earlier version drew in the model gives way to the layout, and its project, subject, number and names go along.
  - The title block lists the data sources of the objects the window shows.
  - The legend shows the NLCS and NLCS++ layers that have elements in the map area, read from the drawing (also layers drawn before Open CAD Studio was restarted), grouped by main group. Two layers of one object that look different are told apart by status, discipline or line, as in "Gras (bestaand)" and "Gras (nieuw)". An element counts when its geometry reaches into the map area (a symbol: what its block draws there); legend samples of older sheets, and elements of paper space or of block definitions, do not count (in a drawing too large to read whole, a symbol counts by its insertion point, and an element of paper space or a block definition is not told apart). A long name goes on over the next line and is never cut. Layers of one group that look the same on the map share a row that names them all. The legend's samples sit on the legend layer, so the sheet's own layers hold the whole sheet, and show the pen each layer has in the drawing (in a drawing too large to read whole: the NLCS pen, with a note). A long legend closes up its rows; what still does not fit is counted on its last line and in the command result. If the drawing cannot be read, the legend shows the layers drawn in this session, and the command says so.
  - Sheet texts follow the NLCS text classes (T1.8, T2.5, …).

## AHN heights, profiles and point clouds

- **Heights:** AHN4 from the PDOK WCS: DTM (ground level) and DSM (surface), 0.5 m float grids in m NAP. Larger areas are fetched in tiles or at a coarser cell size.
- **Spot heights** go on `OG-HOOGTEPUNT`, with labels such as `+2,43`. **Contour lines** go on `OG-HOOGTELIJN_MINOR/MAJOR` (marching squares on a lightly smoothed grid). Both sit at their real height (Z).
- **Length profile (`GIS_PROFILE`):**
  - Select a polyline or line, or pick points and press Enter. Then pick the lower-left corner of the profile.
  - The profile draws the ground line on `GW-MAAIVELD`, optionally the surface line, and a height grid with NAP labels.
  - The profile band (`AL-PROFIELBALK`) lists distances and heights. The NAP line is drawn when it is in range, and the section line A–A' in plan.
  - The profile breaks where AHN has no ground level (buildings, water).
- **Point cloud (`GIS_POINT_CLOUD`):**
  - The newest AHN edition available, AHN5 or else AHN4, is read per tile and named in the reply. `EDITIE=AHN5` or `EDITIE=AHN4` reads only that edition and stops when the server does not give it.
  - It is read as COPC (Cloud Optimized Point Cloud) from Het Waterschapshuis' 1 km tiles. Only the octree nodes in the import area are downloaded, at the chosen point spacing.
  - The cloud is coloured by class (ground, buildings, water, structures, other), by height or by RGB.
  - It is saved as `.rcs` next to the drawing and attached with POINTCLOUDATTACH.
  - Example: 300 × 250 m at 0.25 m spacing is about 1.4 million points and a 29 MB file.
  - Above 8 million points at the chosen spacing, the import first asks in a popup: the whole area at a coarser spacing that fits (the default), all points at the chosen spacing (which can use a lot of memory), or cancel. The ribbon command counts first and asks in the GIS window too; when that window cannot open, it imports the coarser cloud. A script (`ID=`) is not asked: it gets the coarser cloud, and the reply says so. A WMS image above 64 million pixels (or a source image of that size, when it is reprojected) asks the same way, with the finest whole-centimetre resolution that fits as the default.
- **Punt info** also reports the AHN ground and surface height of the picked point.
- **Point clouds in the civil tools:** a TIN, length profiles and cross sections, a ground filter and 3D meshes from AHN or E57/PLY/PTS/XYZ/LAS files: see [docs/civiel-puntenwolk.md](docs/civiel-puntenwolk.md).

Length profile across the Grotekerksplein: the ground line breaks at the harbour water and the buildings.

![Length profile](docs/images/ahn-profile.png)

## Example drawing

[`examples/dordrecht-3d`](examples/dordrecht-3d) is the city centre of Dordrecht in one drawing: the plan (BGT, cadastre, KLIC) and the 3D model (BGT in 3D, 3D BAG, KLIC in 3D, BRO CPTs, a street design with corridor). It comes as DWG and as IFC 4.3, with the script that builds it.

| Plan | 3D | Beneath the ground |
|---|---|---|
| ![Plan](examples/dordrecht-3d/dordrecht-3d-plattegrond.png) | ![3D model](examples/dordrecht-3d/dordrecht-3d-3d.png) | ![KLIC and CPTs](examples/dordrecht-3d/dordrecht-3d-ondergrond-grote-kerk.png) |

[`examples/dordrecht-nlcs`](examples/dordrecht-nlcs) is the existing situation around the Grote Kerk in Dordrecht. It is 300 × 250 m in RD, on an A1 sheet at 1:500.

| | |
|---|---|
| Entities | 3,439: 1,242 BGT, 1,328 cadastre, 632 KLIC, 237 drawing sheet |
| NLCS layers | 68, with 8 NLCS linetypes |
| With object data (XDATA) | 3,202 |
| Files | DWG (0.7 MB), PDF A1 (1 MB), PNG |

| KLIC delivery around the church, labelled per operator | Legend and title block |
|---|---|
| ![KLIC detail](docs/images/example-klic-detail.png) | ![Legend](docs/images/example-legend.png) ![Title block](docs/images/example-title-block.png) |

It was made in an empty metric drawing with:

```
GIS_SITE RD 104885 425320 300 250 Dordrecht, Grote Kerk
GIS_Q_BGT
GIS_Q_BRK
GIS_KLIC_IMPORT <path>/Levering_21O072584_1.zip
GIS_SHEET Situatie bestaand - BGT, kadaster en kabels en leidingen
```

## IFC 4.3 export

**GIS → Output → IFC 4x3**, **Civil design → 3D model → IFC 4x3**, or `GIS_IFC` / `CIV_IFC [BESTAND=<pad>] [SELECTIE] [TEKST=nee] [STELSEL=<code>]` writes the drawing as IFC 4.3 (IFC4X3_ADD2) beside it, as `<drawing>_IFC4X3.ifc`. The MCP tool is `ifc_export`. Each object becomes the IFC entity of what it is, read from its NLCS layer and its object data:

| In the drawing | In IFC 4.3 |
|---|---|
| Axis (`AM-AS`) with its design profile | `IfcAlignment` with `IfcAlignmentHorizontal` (lines, circular arcs) and `IfcAlignmentVertical` (grades, parabolic curves), the geometry as `IfcCompositeCurve` and `IfcGradientCurve`, a station referent (`Pset_Stationing`), and one for each station equation |
| TIN (`OG-TRIANGULATIE`), terrain with aerial photo (`OG-DTM`), water level | `IfcGeographicElement` TERRAIN: one triangulated surface per layer, the photo colours per triangle (`IfcIndexedColourMap`) |
| 3D BAG, CityGML and BGT buildings (`OG-BEBOUWING`) | `IfcBuilding` per building id, roof and walls as coloured meshes |
| Pavements (`VH`) | `IfcPavement` (asphalt FLEXIBLE, concrete RIGID), kerbs `IfcKerb` |
| Green (`GR`), water (`OG-WATER`, `WH`), unpaved terrain | `IfcGeographicElement` VEGETATION, USERDEFINED, TERRAIN |
| Structures (`KW`), street furniture (`IE`) | `IfcCivilElement`; fences and guard rails `IfcRailing`, walls and retaining walls `IfcWall` |
| Road markings (`VW`) | `IfcSurfaceFeature` on the pavement beneath it |
| KLIC cables and pipes (`KL`) | `IfcCableSegment`, `IfcPipeSegment`; casings `IfcCableCarrierSegment`; appurtenances `IfcCableFitting`, `IfcPipeFitting` |
| Sewers (`RI`) | `IfcPipeSegment`; manholes `IfcDistributionChamberElement` MANHOLE |
| CPTs and boreholes (`MO-ONDERZOEK`) | `IfcBorehole` per BRO id, with an `IfcGeotechnicalStratum` per soil layer |
| Earthworks (`GW`) | excavation `IfcEarthworksCut` (it cuts the existing ground), fill `IfcEarthworksFill` |
| Corridor (feature lines, design surface) | in an `IfcRoad` per corridor |
| Contours, spot heights, survey points, parcels, labels, other lines | `IfcAnnotation` CONTOURLINE, SURVEY, TEXT, USERDEFINED |

- **Georeference:** `IfcProjectedCRS` (the project's EPSG code, NAP heights in RD) and `IfcMapConversion` with the base point. Coordinates are in metres from the base point; the site carries latitude and longitude.
- **Data:**
  - every object gets the property sets `OpenInfra_NLCS` (layer, status, discipline, main group, object, element) and `OpenInfra_ObjectData` (its object data, such as BAG id, year of construction or BRO id);
  - the DWG layers become `IfcPresentationLayerAssignment`, the colours surface and curve styles;
  - the DWG handle goes into `Tag`.
- **Stable ids:** GlobalIds follow from the drawing and the object, so a second export of the same drawing gives the same ids.
- **Not exported:** map images, point clouds, hatches, block references and dimensions. The drawing sheet and the length-profile and cross-section views are drawings, not objects, so they stay out too.

## File formats

Open CAD Studio itself opens and saves the drawing (DWG and DXF, R13 to 2018) and plots it to PDF. Open Infra Studio adds the formats below. Imported files are reprojected to the project location. The coordinate system comes from the file where it has one (GeoJSON `crs`, a `.prj` beside the file, GML `srsName`, LAS/LAZ headers); otherwise the project's is used.

### Files you open

| Kind | Formats | Command |
|---|---|---|
| **Vector GIS** | GeoJSON (`.geojson`, `.json`) · Shapefile (`.shp` with `.dbf`, `.shx`, `.prj`) · GeoPackage (`.gpkg`, all layers, one drawing layer each, or pick one) · KML (`.kml`) · KMZ (`.kmz`) · GPX (`.gpx`) · GML (`.gml`, `.xml`) · CSV, TXT and TSV with coordinate columns (`x`/`y`, `lon`/`lat`) | `GIS_FILE <file>`, or *Maps & data → Files*; attributes become object data |
| **Rasters and height grids** | GeoTIFF (`.tif`, `.tiff`), both images and float32 height grids, placed by themselves or by a world file (`.tfw`, `.wld`) · ASCII grid (`.asc`) · JPEG and PNG (`.jpg`, `.jpeg`, `.png`) with a world file (`.jgw`, `.pgw`, `.wld`) and `.prj` | `GIS_FILE <file>`; images go behind the vectors |
| **Point clouds** | LAS and LAZ (`.las`, `.laz`), CRS from the file | `GIS_FILE <file>`; written to `.rcs` and attached |
| **Survey points** | PNEZD, PENZD, NEZD and ENZD in `.csv`, `.txt`, `.xyz`, `.pnt` or `.asc`; separator, decimal comma and north/east order are detected | `CIV_POINTS_IMPORT` |
| **LandXML** | LandXML 1.x (`.xml`, `.landxml`): points (CgPoints), surfaces (TIN), alignments with lines, arcs and clothoids | `CIV_LANDXML` |
| **3D city models** | CityGML 1.0, 2.0 and 3.0 (`.gml`, `.xml`, `.citygml`) · IMGeo/BGT GML · CityJSON 1.x and 2.0 (`.city.json`, `.json`) · CityJSONSeq (`.city.jsonl`, `.jsonl`) | `CIV_CITYGML <file>` |
| **KLIC delivery** | IMKL 2.0: the delivery as `.zip`, or its GI `.xml` | `GIS_KLIC_IMPORT <file>`, or drop it on the workbench window |

For an ASC or GeoTIFF height grid, check the import message before building a terrain.
It lists up to five excluded values and their cell counts. For more values it gives
the total number of excluded cells and the lowest and highest excluded values. Open Infra reads the file's
empty value and looks for isolated values such as `-9999`. Unmarked zeros stay in the grid.

If zero also means no measurement, run `>GIS_FILE "survey area.asc" NODATA=0` with your own file name.
Use `NODATA=0;-9999` to add both values to the exclusions.
If the file marks real heights as empty, use `NODATA=none` to keep every finite value
or `NODATA=none;-9999` to exclude only `-9999`. The same options work with `GIS_RASTER_IMPORT`.
If you made a terrain from this file, select the new contours and replace the old terrain
with the command in the import message, for example `>CIV_TIN BRON=SELECTIE VERVANGT=C2`.
Use the handle shown for your old terrain in place of `C2`. Without `VERVANGT`, both terrains
can count towards the volume.

### Files it writes

Beside the drawing, unless the command is given a path.

| Output | Format and name | Command |
|---|---|---|
| **Map images** | PNG, in the folder `<drawing>_GIS` | every WMS, tile and raster import |
| **Point cloud** | `.rcs`, attached to the drawing | `GIS_POINT_CLOUD`, LAS/LAZ import |
| **Survey points** | CSV as PENZD (default), PNEZD, NEZD or ENZD: `punten.csv` | `CIV_POINTS_EXPORT` |
| **Mass balance** | CSV per corridor: `corridor_<name>.csv` | `CIV_CORRIDOR` |
| **By property** | Ask the objects of the drawing by what is known of them, old imports and placed objects alike. Opens a window: which objects, which property, which value; then select, colour (with a legend), label or draw a table. As a command: `PROPERTY=Height MIN=15 DO=select`, `PROPERTY="Built in" DO=colour`, `PROPERTY=Homes DO=table`. The answer gives the number, the total (homes, m², m³) or the range, and counts apart what is not known. `DO=tell`: every property there is. `DO=uncolour` gives the own colours back, also after saving; a refresh of an import leaves the colours alone. | `GIS_PROPERTY` |
| **Quantities** | CSV: `quantities.csv` (`hoeveelheden.csv` in Dutch), or a table in the drawing. Double-drawn elements (the same shape on the same layer to the millimetre, either direction, with the same object data) count once and are listed; the window can select the copies. | `GIS_QUANTITIES_CSV`, `GIS_QUANTITIES_TABLE` |
| **NLCS check** | Markdown report: `nlcs-check.md` (`nlcs-controle.md` in Dutch) | `GIS_NLCS_REPORT` |
| **NLCS++ delivery** | V12.1 XML `nlcspp.xml` and the check `nlcspp-controle.md` | `GIS_NLCSPP_EXPORT`, `GIS_NLCSPP_CHECK` |
| **Geodata** | GeoPackage (project CRS; points, lines, areas) or GeoJSON (WGS 84), every element with its layer, NLCS meaning and object data: `export.gpkg`. What a length profile, cross section, design profile or sewer profile draws is a view, not an object in the world: they mark it in its object data (`rol=profiel`), and it stays out, as it does from the quantities. Profile graphics of a drawing made before that mark are exported as before; the message names, by handle, what lies in a profile frame (`AL-PROFIELBALK`) without the mark, so the profile can be made again. Opening such a file in Open Infra puts the drawing back (see below). | `GIS_EXPORT`, Output → Export |
| **Sewer for hydraulic models** | GWSW-HydX: the ten CSV files in `<sewer>_hydx/` | `CIV_SEWER_EXPORT FORMAAT=HYDX` |
| **BGT mutation** | IMGeo-GML 2.1.1 (`bgt-mutatie.gml`) with a Markdown report (`bgt-mutatie.md`) | `GIS_BGT_MUTATION` |
| **DWG with GEODATA** | The drawing itself carries the project location as its GEODATA object (CRS, base point, north) from the moment the location is set, so a plain save opens georeferenced in AutoCAD, Civil 3D and BricsCAD. This command also writes a copy (`<drawing>_geodata.dwg`, or `.dxf`) with that object, as GEOGRAPHICLOCATION writes it, for a drawing you do not want to change. Checked with ezdxf. | `GIS_GEODATA [<path.dwg\|path.dxf>]`, Output → Export |
| **KLIC request** | The Kadaster's GIA-POST message (`<drawing>_klic-aanvraag.json`, a next one `-2`) and the local check (`.md`); not sent | `GIS_KLIC_REQUEST` |
| **IFC 4.3** | IFC4X3_ADD2: `<drawing>_IFC4X3.ifc` (see [IFC 4.3 export](#ifc-43-export)) | `GIS_IFC`, `CIV_IFC` |
| **Command results** | JSON per call: `<config>/OpenCADStudio/open-infra/api/<ID>.json` | any `CIV_` or GIS data command with `ID=<name>` |

GeoJSON writes longitude and latitude only. Current project heights in metres stay in one feature attribute: a number for a point, an array for a line, or an array per ring for a polygon. The order follows the geometry positions. The collection member `openaec:project_z_property` names that attribute. The default is `openaec:project_z`; if object data already uses it, the exporter chooses the first unused numbered name for the whole file. Existing object attributes remain intact. These are project heights (NAP when the project uses NAP), without a vertical datum transformation. The existing reader imports XY geometry; earlier height attributes remain available as object data after import and re-export. GeoPackage keeps its original project coordinates and heights.

**Back from geodata.** An export carries a marker (GeoPackage metadata, or the GeoJSON member `openinfra`) with the format version, the project CRS, the style of each layer and the definitions of the linetypes used. Besides the geometry it writes what GIS cannot hold: text height and angle (`teksthoogte`, `teksthoek`), and in one JSON field `cad_extra` the element's own colour, linetype and lineweight when not ByLayer, the exact shape of arcs, circles, ellipses, polylines with bulges or widths, texts (with an MTEXT's background mask), symbols and hatches (pattern, island style, double pattern), and any object data whose name an export field takes. Under `rest` it writes whatever else an element holds that its geometry and these fields do not give back, such as the attribute values of a symbol, a spline, a thickness, a transparency and the data other programs attached to it. The message of the export names the kinds that geodata does not have, such as dimensions and meshes. Opening the file with *Maps & data → Files* or `GIS_FILE_IMPORT` recognises it, also an export from before the marker by its `laag`, `cad_type` and `cad_handle` fields when they fit every element (otherwise it is read as plain GIS data, as before), and puts every element back on its own layer with that layer's style (else the NLCS style of its name), as the kind it was, with its object data: every field the export did not make itself. The restore is one undo step, including the linetypes and survey symbol blocks it adds. A layer the drawing already has keeps its style; where that differs from the export, the restored elements carry the exported style themselves and the message names the layer. A symbol whose block the drawing lacks becomes a small circle with the block name and the attribute values in its object data. Restored into a project in another CRS, the exact shapes are approximated and the message says so: arcs and circles pass through their transformed points, ellipses and splines become polylines, sizes and angles follow the local scale and rotation. An element whose geometry was edited elsewhere comes back at its edited coordinates, rebuilt from them; the export keeps a check of each geometry (`xy_controle`) to tell. An edited arc or circle stays one only while its points still lie on one circle, a hole added to anything but a hatch comes back as its own element that stays part of its area, so the next export writes one area with a hole, and a moved text keeps its alignment. Elements come back in the drawing's draw order, also one set with DRAWORDER or HATCHTOBACK (`volgorde`). `GIS_FILE_IMPORT <file> EPSG:code` with an explicit CRS reads the file as plain GIS data in that CRS. The import page can still do a plain GIS import instead; that leaves out the fields made only for the restore (`cad_extra`, a text's `teksthoogte` and `teksthoek`), so they take none of the 40 object attributes, and keeps the object data the export set apart under its own name where that is free again. An edited spline comes back as a polyline; heights in a GeoJSON export come back from its height attribute. NLCS++ deliveries carry none of these round-trip fields.

Import keeps at most 40 object attributes. A text longer than 254 bytes is stored in numbered pieces (`name#1/3=`, `name#2/3=`, …), as DWG and DXF require, and read back as one text. One element holds about 15,000 characters of object data; what does not fit is left out whole, longest text first, and the message names it.

### Web services and data APIs

| Protocol | Formats | Used for |
|---|---|---|
| **WMS 1.1.1 and 1.3.0** | PNG and JPEG maps, XML capabilities | map images from any server in the catalogue |
| **XYZ / TMS tiles** | PNG and JPEG; WMTS REST endpoints as a tile template | OpenStreetMap, aerial photos, HisGIS |
| **Map tile caches** | `…/MapServer` with `tileInfo` | Topotijdreis |
| **WFS 1.1.0 and 2.0.0** | GML and GeoJSON, with paging | vector layers from any server in the catalogue |
| **OGC API Features** | GeoJSON | BGT and GWSW sewers (PDOK) |
| **WCS** | GeoTIFF float32 | AHN height grids |
| **COPC over HTTP** | LAZ 1.4 (COPC), only the octree nodes of the area | AHN4/AHN5 point clouds |
| **3D BAG API** | CityJSON 2.0 | 3D buildings |
| **BRO REST** | IMBRO XML | CPTs (CPT) and boreholes (BHR-GT) |
| **Vector tiles (MVT)** | OpenFreeMap z14 tiles, OpenMapTiles schema | OpenStreetMap themes |
| **Overpass API** | OSM JSON | OpenStreetMap land use, cables, pipelines and fences, and the other themes when the tiles are unavailable |
| **Geocoding** | PDOK Locatieserver and Nominatim (JSON) | address and place search |
| **PROJ grid CDN** (cdn.proj.org) | GeoTIFF correction grids, triangle files (JSON) of Norway and Finland | the most accurate datum transformation where it needs a grid |

### Not yet

The file dialog recognises JPEG 2000 (`.jp2`), E57 and PLY, but cannot read them yet. There is no export to LandXML, GeoJSON, Shapefile or GeoPackage, and no IFC import. Convert such files first, or [open an issue](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/issues).

## Commands

For the command line, scripts and automation:

| Purpose | Commands |
|---|---|
| Workbench pages | `GIS_LOCATION`, `GIS_WMS`, `GIS_WFS`, `GIS_SERVICES`, `GIS_OSM`, `GIS_PDOK`, `GIS_BGT`, `GIS_COORD`, `GIS_SERVERS` |
| Service catalogue | `GIS_SERVICES [ZOEK=<text>] [CATEGORIE=<c>] [TYPE=WMS\|WFS\|XYZ] [HIER \| LON= LAT=] [LIMIET=50]`, `GIS_SERVICE_LOAD DIENST=<id> [LAAG=<layer>]` |
| In the drawing | `GIS_AREA` (pick the import area), `GIS_POINT_INFO` (point info) |
| Location | `GIS_SITE RD <x> <y> [width] [height] [name]`, `GIS_SITE <lon> <lat> [width] [height] [EPSG:code] [name]`, `GIS_GEODATA [<path>]` (a copy with AutoCAD GEODATA) |
| Map images | `GIS_Q_AERIAL`, `GIS_Q_CADASTRE`, `GIS_Q_AHN`, `GIS_Q_OSM_MAP`, `GIS_Q_SATELLITE`, `GIS_Q_NATURA2000`, `GIS_Q_GEOMORPHOLOGY`, `GIS_Q_SOIL_MAP`, `GIS_Q_HISGIS`, `GIS_Q_TIJDREIS`; any server of the catalogue: `GIS_Q_SERVER <id> [LAAG=] [RES=m/px]`, Topotijdreis of any year: `GIS_Q_SERVER JAAR=1850` |
| Vector data | `GIS_Q_BAG`, `GIS_Q_PARCELS`, `GIS_Q_NWB`, `GIS_Q_HECTO`, `GIS_Q_RAIL`, `GIS_Q_OSM` |
| NLCS base data | `GIS_Q_BGT`, `GIS_Q_BRK`, `GIS_Q_CPT [BRON=]` (BRO CPTs and boreholes in plan), `GIS_KLIC [file]` (opens the page), `GIS_KLIC_IMPORT <file>`, `GIS_KLIC_REQUEST [SOORT=orientatie\|graaf\|calamiteit] [REFERENTIE=] [START=yyyy-mm-dd] [EIND=] [WERK=proefsleuvenGraven,…] [OMSCHRIJVING=] [PAD=]`, `GIS_KLIC_FOLDER [MAP=] [VOLGEN=ja\|nee]`, `GIS_KLIC_WATCH [MAP=]`, `GIS_SHEET [subject]` |
| AHN | `GIS_AHN` (page), `GIS_SPOT_HEIGHTS`, `GIS_CONTOURS`, `GIS_PROFILE`, `GIS_POINT_CLOUD` |
| NLCS | `GIS_NLCS_CHECK`, `GIS_NLCS_REPORT`, `GIS_NLCS_REPAIR`, `GIS_QUANTITIES`, `GIS_QUANTITIES_CSV`, `GIS_QUANTITIES_TABLE`, `GIS_PROPERTY`, `GIS_BGT_MUTATION [BRONHOUDER=G0505] [GEREALISEERD] [SELECTIE]` |
| IFC 4.3 | `GIS_IFC`, `CIV_IFC` `[BESTAND=<pad>] [SELECTIE] [TEKST=nee] [STELSEL=<code>]` |
| Civil design tab | `CIV_POINTS_IMPORT`, `CIV_POINT`, `CIV_POINTS_EXPORT`, `CIV_LANDXML`, `CIV_TIN`, `CIV_TERRAIN_ORDER`, `CIV_CONTOURS`, `CIV_ELEVATION_ANALYSIS`, `CIV_VOLUME`, `CIV_ALIGNMENT`, `CIV_ALIGNMENT_OFFSET`, `CIV_STATION`, `CIV_LONG_PROFILE`, `CIV_DESIGN_PROFILE`, `CIV_CROSS_SECTIONS`, `CIV_CORRIDOR`, `CIV_BAG3D`, `CIV_AERIAL_TERRAIN`, `CIV_BGT3D`, `CIV_WATER_LEVEL`, `CIV_CITYGML`, `CIV_KLIC3D`, `CIV_SEE_THROUGH`, `CIV_CPT3D`, `CIV_3DMODEL`, `CIV_INFO`, `CIV_SETTINGS` |
| Imports | `GIS_IMPORT_REMOVE` (pick an element of the import), `GIS_IMPORT_REMOVE LIST`, `GIS_IMPORT_REMOVE <id>`: removes only what that import drew. `GIS_IMPORT_REMOVE FOLDERS` takes the folder names of a PC out of an older drawing |
| Help | `GIS_HELP`, `CIV_HELP` |

Command names are English. The older Dutch names of the same commands keep working as aliases, so existing scripts, macros and agents run unchanged; [`src/commands.rs`](src/commands.rs) lists every alias with the command it runs.

## Coordinate systems and units

- **Every EPSG and ESRI code is built in**, with its name, area of use, units and axes, and the datum transformations between them. No internet is needed to place data. See [every coordinate system](docs/internationaal.md#every-coordinate-system).
- The address search proposes the national grid for the country it finds; the list shows the common ones, and any other code can be typed.
- **How accurate:** every conversion knows how accurate it is: *exact*, *within about 1 m*, or *accuracy unknown*. The services page shows it before you load anything.
- **RD accuracy:** ETRS89 ↔ RD New follows NSGI's 2018 procedure, exact once its grid is downloaded. WGS 84 ↔ RD New is within about 1 m: what a web service calls WGS 84 is usually ETRS89 or another national system, rounded off, and WGS 84 itself is only defined to about 2 m. For survey work, use data that is in RD or ETRS89; PDOK, BGT, BRK and KLIC all supply it that way.
- **Units:** `INSUNITS` sets the drawing units: metres (default for civil drawings), mm or cm.
  - **Absolute:** CRS coordinates go straight into the drawing, as is usual in Dutch infra work.
  - **Relative:** the base point becomes 0,0.
- **Map images** are saved next to the drawing in `<name>_GIS/`.

## OpenStreetMap import

The GIS workbench page **OpenStreetMap** and `GIS_Q_OSM` import OpenStreetMap themes, each theme on its own layer. The reply names the servers the data came from.

| Themes | Source |
|---|---|
| Buildings, roads and paths (with street names), rail, water (with names), structures (bridges, tunnels, culverts), house numbers | [OpenFreeMap](https://openfreemap.org) vector tiles: z14, OpenMapTiles schema, a CDN without a query queue. The build is read from the TileJSON and is at most about a week old. |
| Land use, cables and pipelines, fences and retaining walls | The Overpass API. Cables, pipelines, fences and retaining walls are not in the OpenMapTiles schema; its land use holds only a fixed list of classes, so a landfill, for example, would be missing. |

If the tiles cannot be fetched, every theme comes from Overpass. A theme also comes from Overpass when the tiles cannot give it whole. Tiles cut off everything that reaches beyond them; with **Clip to the import area** on, that cut lies outside the import area and does not matter. With it off, one more ring of tiles is fetched, and a theme with a feature in the import area that still reaches beyond those tiles comes from Overpass, which returns whole ways. In practice, roads usually do; buildings rarely do. The same holds for water when a water area is cut off and its name label was not found in the tiles. Overpass is tried on the main instance (overpass-api.de), then on its two servers by name (z and lz4), then on VK Maps (maps.mail.ru). Retries use exponential backoff and honour `Retry-After`. If every server fails, the error names each server and what went wrong there.

**Precision of the tiles.** A z14 tile has 4096 units per side. One unit is 0.6 m × cos(latitude), which is 0.37 m in the Netherlands. Measured against Overpass around RD 107200, 447600 (south of Utrecht, 3362 buildings, 30 Nov 2026):

- 3351 buildings matched one to one.
- The 10 missing buildings were mapped after the tile build.
- Building vertices lie a median of 0.09 m from the Overpass outline. The 99th percentile is 0.29 m and the largest distance is 2.7 m.
- The Hausdorff distance per building has a median of 0.19 m and a 99th percentile of 0.44 m.
- Road length in the area is 73.0 km from the tiles and 72.3 km from Overpass.

**How the tiles are converted:**

- Tiles overlap by a buffer. An area that a tile holds whole, buffer included, is taken as it is, once.
- Every other feature is clipped to its own tile. Areas that a tile border cuts are joined again by dissolving the border edges their pieces share, so all 11 border-crossing buildings in the test area came back as single outlines. This also joins an area that crosses one border several times (a U shape), and keeps holes, such as an island in a lake, with their exterior. The schema has no OSM id per building, so the join uses geometry only. If a seam inside the tiles cannot be closed, the theme comes from Overpass.
- Line pieces of a road are joined by feature id where they meet on the border, in whichever direction each tile stores them.
- The tiles merge consecutive roads of one class into a single line. The import splits these lines again by street name, using the shared segments of the `transportation_name` layer. This names 92 % of the named road length and gave no wrong names on named roads. An unnamed stretch between two stretches of the same street takes that street's name.
- Lakes and rivers take the name of their `water_name` label, matched by feature id. Labels reach a whole tile beyond their own, so the label of a lake whose label point lies in a neighbouring tile is still found.
- Only features whose geometry reaches into the import area are kept, not those whose bounding box merely overlaps it.
- Swimming pools and the sea are left out, as Overpass's `natural=water` leaves them out.
- Building parts (`building:part`) are in the tiles' building layer and cannot be told apart from buildings.

## Architecture

```
src/gis/          host-free engine: crs (EPSG table, proj4rs projections), shiftgrid (PROJ grids), site,
                  servers, catalog (service search), caps (WMS/WFS GetCapabilities),
                  geocode, raster (GetMap/XYZ + reprojection), wfs, osm (themes, Overpass), openfreemap + mvt
                  (OpenStreetMap vector tiles), vector (GeoJSON + clipping),
                  ogcapi (OGC API Features), bgt (PDOK BGT), klic + imkl (KLIC delivery, IMKL),
                  ahn (WCS height grids, contours, profiles), pointcloud (COPC over HTTP, .rcs writer),
                  bro (BRO CPTs and boreholes, soil classification)
src/nlcs.rs       NLCS 5.02 tables, layer names and styles, BGT/KLIC → NLCS mapping
src/basisdata.rs  BGT, cadastre and KLIC drawn conform NLCS, with object data
src/tekenblad.rs  NLCS drawing sheet: frame, title block, legend, north arrow, scale bar
src/hoogte.rs     AHN spot heights, contour lines, length profiles and point clouds in the drawing
src/emit.rs       engine output → DWG entities (LWPOLYLINE, TEXT, CIRCLE, IMAGE)
src/bridge.rs     host requests from worker/window threads, NLCS layers and linetypes, site in the DWG
src/import.rs     import flows shared by the window and the ribbon quick buttons
src/ui/           workbench window (egui), runs in the plugin process beside the CAD window
src/lib.rs        the GIS plugin's manifest, ribbon, commands (GIS_*), click interaction (Gebied, Punt info)
src/civiel/       civil engine: landmeten (points), terrein (TIN, contours, analysis, earthwork),
                  as_profiel (alignments, profiles, sections), corridor, landxml, model3d (3D BAG,
                  photo terrain, BGT in 3D), ondergrond (BRO columns), api (arguments, JSON results)
src/gis/bag3d.rs  3D BAG client (CityJSON 2.0), rasterbestand.rs (GeoTIFF, ASC, world files, LAS/LAZ)
gis/              the GIS plugin's entry points, on the shared engine
civiel/           the Civiel plugin: its ribbon tab and CIV_ commands, on the shared engine
mcp/              MCP server for AI agents
```

The repository is a Cargo workspace: the root crate `open-infra` is the engine, and the two plugins, `open-infra-gis` in `gis/` and `open-infra-civiel` in `civiel/`, link it. `cargo build` builds the engine once and both plugins; `scripts/install.sh` also installs them. To try a change in Open CAD Studio, `scripts/install.sh try` builds and installs plugins that run close to release speed and build again much sooner after an edit. Releases and speed measurements use the release profile.

Open CAD Studio runs plugins out-of-process and has no dialog API for plugins, so the plugin opens its own window. Network work runs on worker threads, so the CAD window stays responsive and the plugin call timeout is never reached.

## Installing

Choose the Open Infra Studio download that matches your Open CAD Studio version. Open CAD Studio checks the plugin API and the format of the data exchanged with the plugin.

| Open CAD Studio | Open Infra Studio download |
| --- | --- |
| v2026.53 (API 108) | [v2026.53.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.5) |
| v2026.52 (API 81) | [v2026.52.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.5) |
| v2026.51 (API 66) | [v2026.51.1](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.51.1) |
| v2026.49 (API 46) | [v2026.49.1](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.49.1) |
| v2026.48 (API 33) | [v2026.49.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.49.0) |
| v2026.47 (API 28) | [v2026.48.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.48.0) |
| v2026.46 (API 23) | [v2026.47.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.47.0) |
| v2026.45 (API 16) | [v2026.46.1](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.46.1) |
| v2026.44 | [v2026.46.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.46.0) or v2026.45.1–v2026.45.4 |
| v2026.43 | Windows: [v2026.44.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.44.5) (GIS DLL and Civiel ZIP). Linux and macOS: [v2026.45.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.45.0). |
| v2026.42 | [v2026.44.2](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.44.2) or earlier |

To install the GIS plugin, open the **Plugin Manager** (`PLUGINS`), select **Open Infra Studio**, and pick the release from the table. If Open Infra Studio is missing from the list, choose *Add a repository* and enter `OpenAEC-Foundation/Open-Infra-Studio`.

Or install by hand:
1. Download `openaec.open-infra-<platform>` and `plugin.toml` from the release.
2. Put them in `<config>/OpenCADStudio/plugins/openaec.open-infra/`.
3. Restart Open CAD Studio.

The Civiel plugin comes as `open-infra-civiel-<platform>.zip` in the same release: unzip it into `<config>/OpenCADStudio/plugins/` (it holds the folder `openaec.open-infra-civiel`) and restart. `<config>` is `%APPDATA%` on Windows, `~/.config` on Linux and `~/Library/Application Support` on macOS.

Release numbers follow Open CAD Studio's calendar numbering. Each Open Infra release is pinned to the latest Open CAD Studio release available when it is built.

## Building

```bash
./scripts/install.sh      # build both plugins and install them into ~/.config/OpenCADStudio/plugins/
./scripts/version.sh      # set both plugins to JJJJ.W.N: this ISO week, the next free number (the release refuses a tag that differs)
cargo test --lib -p open-infra   # engine tests (CRS, clipping, NLCS, TIN, alignments, corridor, 3D BAG, …)
cargo test --test it locaties::                          # location test set, offline
python3 tests/e2e/ocs_e2e.py                        # end-to-end in Open CAD Studio: import, edit, save, reopen
python3 tests/e2e/service_layers.py                 # offline WMS and WFS import and DWG reopen using OCS_BIN and OCS_BUNDLED_PLUGINS_DIR
```

For repeated clean builds, `./scripts/build.sh --locked -p open-infra-gis` uses `sccache` when it is available on `PATH`. This also applies to `--release`; opt out with `RUSTC_WRAPPER= ./scripts/build.sh --release`. An explicit `RUSTC_WRAPPER` value, including an empty value, takes precedence. See the [local compiler-cache measurements](docs/lokale-compiler-cache.md) for the measured benefit, first-fill cost and scope.

The test set in [`tests/`](tests) covers 16 locations: Dutch cities, a polder, the Vaalserberg, the Wadden, and cities across the border and worldwide. It also covers 30 places around the Dutch border, real BGT attributes and a KLIC delivery. It found and fixed several problems:
- the coordinate system for Antwerp and Aachen;
- search results in the wrong town;
- units of mm drawings;
- AHN5 gaps;
- one IMKL colour.

`Cargo.toml` and `civiel/Cargo.toml` pin `ocs_plugin_api` to the Open CAD Studio v2026.53 release tag. `scripts/check_host_api.py` checks that this is a released host and that the rest of the build matches it.

A new Open CAD Studio release needs no one to notice it. Every hour the `host-pin` workflow looks for one and opens a draft pull request, made with `scripts/pin_host.py`. That pull request moves the pin, `Cargo.lock`, `api_version` and the wire-schema hash, sets the next version and adds release notes. Its text says what to check in the new host before it is marked ready, and shows the failure if the plugins do not build or pass their tests against it. Until it merges, `main` stays on its own host and can still release for it. The build runs in a job without write access or secrets and hands over only the allow-listed files it may change; a second job checks them on a fresh checkout and opens the pull request. When a new version reaches `main` (from this pull request or a release pull request), `release-tag.yml` tags it, and that tag starts the release as a tag pushed by hand does. Both workflows use the repository secret `HOST_PIN_TOKEN`, because a pull request or tag made with `GITHUB_TOKEN` starts no workflows. Without it, `host-pin` pushes the branch and opens an issue instead of the pull request, and `release-tag` fails with a message instead of tagging.

For development against a local Open CAD Studio checkout, add a `.cargo/config.toml` (not committed):

```toml
[patch."https://github.com/HakanSeven12/OpenCADStudio"]
ocs_plugin_api = { path = "../OpenCADStudio/crates/ocs_plugin_api" }
```

## Platforms

- **Linux** (X11/Wayland) and **Windows**: everything works.
- **macOS**: the GIS workbench uses the plugin runner’s main thread. The Civiel workbench is available on Linux and Windows.

## Data sources and licences

- PDOK, Kadaster, Rijkswaterstaat and ProRail: open data (BGT CC0, BRK CC BY 4.0). The outline of the Netherlands in the program is the national border of the BRK, simplified to 100 m. The outline of the United States is the nation file of the US Census Bureau (cartographic boundaries 2023, public domain), simplified to 1 km and widened over sea. The outlines of France, Great Britain, Belgium, Switzerland with Liechtenstein, and Germany with Denmark come from Natural Earth (1:10m, public domain), simplified to 200 m and widened by 0.1 degree over sea, no further than the nearest coast is theirs. Credit the source; the title block does this for the imports.
- AHN (Actueel Hoogtebestand Nederland): open data (CC0). Height grids come via the PDOK WCS, point clouds from Het Waterschapshuis' object storage.
- NLCS tables and symbols, the NLCS-BGT mapping and the NLCS-GWSW mapping: DigiGO / Stichting NLCS, CC BY 4.0 (see [`assets/nlcs/NOTICE.md`](assets/nlcs/NOTICE.md)).
- OpenStreetMap: © OpenStreetMap contributors (ODbL), via Overpass, Nominatim and the OSM tile server. Follow their usage policies (light, interactive use).
- OpenFreeMap: "OpenFreeMap © OpenMapTiles Data from OpenStreetMap". The OpenStreetMap import adds this attribution to its result message.
- Sentinel-2 cloudless by EOX: the 2016 mosaic CC BY 4.0 (the default of the terrain photo); later years CC BY-NC-SA 4.0 (non-commercial, only when chosen).
- USGS The National Map imagery: public domain (US terrain photo). Terrain Tiles on AWS (NASA SRTM, USGS 3DEP and GMTED2010, NOAA ETOPO): open data.
- NLCS++ Netbeheer: schemas, information model, DWG templates and example deliveries of mijnaansluiting.nl, Apache-2.0 (see [`nlcspp/assets/NOTICE`](nlcspp/assets/NOTICE) and [`tests/fixtures/nlcspp`](tests/fixtures/nlcspp)); the content rules of *Inhoudelijke validaties* (Keronic, Apache-2.0) are fetched by `tools/nlcspp_schematron.py`, not shipped.
- GWSW-HydX column codes as in the test set of `nens/hydxlib` (Stichting RIONED, GWSW-Hyd).
- © 3DBAG by tudelft3d and 3DGI, CC BY 4.0 (docs.3dbag.nl/en/copyright).
- Aerial photos: Beeldmateriaal.nl via PDOK, CC BY 4.0.
- Every source form in [`assets/forms`](assets/forms) keeps a few of the supplier's own values as proof that it reads them right. Those values stay the supplier's and under the supplier's licence, which the form records under `terms` with the page it stands on. For some that is a share-alike licence: [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/) for São Paulo (GeoSampa), Córdoba in Argentina (IDECOR), the Dutch water authorities and Sopó in Colombia (Alcaldía de Sopó, Cundinamarca); [ODbL 1.0](https://opendatacommons.org/licenses/odbl/1-0/) for Paris, Rennes Métropole and the benches of Métropole de Lyon.
- The parish corners kept as proof in [`lisbon-parish.json`](assets/forms/lisbon-parish.json): Fonte: Direção-Geral do Território (DGT), CAOP, a selection of 60 corners, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- BRO cone penetration tests and boreholes (Basisregistratie Ondergrond, TNO): open data (CC0), via publiek.broservices.nl.

Licence: GPL-3.0-only ([LICENSE](LICENSE)), the same as the Open CAD Studio plugin API.
