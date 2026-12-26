# Exchange: LandXML 1.2 export (and corridors in IFC 4.3)

The Civiel tab reads LandXML (points, surfaces, alignments with their design profile, feature lines and gravity sewers). `CIV_LANDXML_EXPORT` writes the model back out, so it can go to a partner who works in other civil design software. For open BIM there is the IFC 4.3 export (`GIS_IFC` / `CIV_IFC`); this stream adds the corridor's road parts and earthworks to it (see [below](#corridors-in-the-ifc-43-export)).

## The command

| Command | Arguments | Writes |
|---|---|---|
| `CIV_LANDXML_EXPORT` | `[BESTAND=<path>]` (or a path as a word), `[ALLES]`, `[ID=<name>]` | LandXML 1.2 |

- **Ribbon:** Civiel → Points (Punten) → **LandXML export**, beside the LandXML import.
- **What goes out:** with a selection, only the objects that have an entity in it (an alignment, a TIN mesh, survey points, a corridor line, a feature line, a sewer). Without a selection, or with `ALLES`, everything except a [replaced survey](#a-survey-revision).
- **Where it goes:** without a path the file goes beside the drawing: `<drawing>_landxml.xml`. The ribbon button always writes there, because the plugin API has no save dialog.
- **Result:** with `ID=` the JSON result lists the file, the number of points, the surfaces (name, status, points, triangles), the alignments (name, length, start station, segments, ground profile points, PVIs), the corridors (name, feature lines) and the sewers (name, manholes, pipes).

From a script or an agent (MCP tool `civ_landxml_export`):

```
CIV_LANDXML_EXPORT BESTAND=/data/dordrecht.xml ALLES ID=lx
```

## Where the data comes from

The command reads the drawing the way the other civil commands do: through the object index `OPENINFRA/INDEX` and the object data (XDATA `OPENINFRA`) on the entities, so it also works on drawings too large to share whole. All coordinates are converted to project coordinates: metres in the site's coordinate system (RD in the Netherlands), heights in metres NAP. A drawing in millimetres or with relative coordinates gives the same file.

| Object | Found as |
|---|---|
| Survey points | POINTs on `OG-HOOGTEPUNT`, or with a point number in their object data |
| Surfaces | meshes and 3D faces on `OG-TRIANGULATIE`; status B (existing) or N (design) from the layer; one surface per object data record, so two TINs never merge; the name from `terrein` (or `corridor`) |
| Alignments | polylines on `AM-AS` with an alignment name, without offset, design profile or corridor data; the start station from `beginstation` |
| Ground profile | sampled along the alignment every `STAP` m (and at every tangent point) on the [existing ground](#one-existing-ground); with a length profile but no TIN, from AHN; left out with a warning where the surveys along it have different height references |
| Design profile | the PVIs (`pvi`) and curve length (`boog_m`) of the design profile, with the same parabolic curves the drawing shows |
| Corridors | the feature lines of the index entry `corridor`, the design surface by its `corridor` data, the alignment and assembly from the corridor's 3D axis line |
| Feature lines | the 3D polylines of `CIV_FEATURE_LINE`, with their name, and their status from the layer |
| Sewers | the sewers of `CIV_SEWER`; a pipe without an invert at both ends stays out and the message counts it. Pipes fetched from GWSW go out after `CIV_SEWER_GWSW` has taken them over as a sewer; the message says how many were not |

## What the file holds

| LandXML | From |
|---|---|
| `Units/Metric` | metres (also for `diameterUnit`, `widthUnit` and `heightUnit`), square and cubic metres; angles in decimal degrees |
| `CoordinateSystem` | the site's horizontal CRS (`name`, `epsgCode`, `horizontalCoordinateSystemName`) and, when established, `verticalDatum` and `verticalCoordinateSystemName` from the selected heights |
| `Project`, `Application` | the site name; Open Infra and its version |
| `CgPoints/CgPoint` | survey points: name, `code`, "N E Z"; a repeated name gets a suffix (`101-2`), as names must be unique |
| `Surfaces/Surface` | every TIN: `state="existing"` for B, `state="proposed"` for N; `Definition surfType="TIN"` with `Pnts` and `Faces` (counter-clockwise), `area2DSurf`, `elevMin`, `elevMax` |
| `SourceData/Breaklines` | a corridor's feature lines on its design surface |
| `Alignments/Alignment` | `name`, `length`, `staStart`, `state`; `CoordGeom` with `Line` (Start, End) and `Curve` (`rot`, `radius`, `length`, `delta`, `chord`; Start, Center, End, PI), each with its `staStart` |
| `Profile/ProfSurf` | the ground line: station and height pairs |
| `Profile/ProfAlign` | the design: `PVI` at both ends, `ParaCurve length=…` at every PVI with a vertical curve |
| `PlanFeatures/PlanFeature` | per corridor, its feature lines (pavement edge, shoulder, crest, toe and top of slope, axis) as 3D `Line`s; then your own feature lines, each with its `state` |
| `PipeNetworks/PipeNetwork` | per sewer: `Struct` with the centre, ground level (`elevRim`), lowest invert (`elevSump`), the inside size (`CircStruct` or `RectStruct`, or `Connection` when it is not given) and an `Invert` per pipe (`elev`, `flowDir`, `refPipe`); `Pipe` with its manholes in the direction of flow and `CircPipe` with the inside diameter, wall and material; `state` on each. The network type is `sanitary` for foul water, `storm` for storm water and infiltration sewers, `other` for combined sewers. An invert that was estimated is described as such |

Northing comes before easting everywhere, as LandXML requires and as the reader expects. Alignment geometry is written to 6 decimals (so tangency survives), the rest to 4 (0.1 mm).

**Checked:**
- the file validates against the [LandXML 1.2 schema](http://www.landxml.org/schema/LandXML-1.2/LandXML-1.2.xsd);
- read back with `CIV_LANDXML` it gives the same points, the same surfaces (triangle for triangle) and the same alignments (lengths to 1 mm); the unit test `exports_and_reads_back` and the e2e test check this.

## Height references

A survey in the Netherlands can use a local construction datum. Choosing RD
for the project only tells the exporter how to label the horizontal coordinates.
LandXML import keeps the declared height reference on observations and terrain
meshes in the DWG. A terrain built from the observations inherits their common
reference. Terrains built from the AHN raster or AHN point cloud carry NAP.

For a point file, use `CIV_POINTS_IMPORT bank.csv FORMAAT=PENZD DATUM="Pier 7"`
when the surveyor has identified that local zero. Leave `DATUM` out if the
reference is unknown. The declaration applies to that import. It leaves the
coordinates, the project location and other deliveries untouched.

With `CIV_POINT 3,2` the point inherits the reference of the terrain
or elevation service that supplied its height. With `CIV_POINT 3,2,10`
you supply the height yourself. Its reference stays open until you confirm it.
One command can place both kinds. If the ground for a point without a height
is missing, the command places none of them.

### Survey points from GeoJSON

Open the file under **Maps & data → Files**. Leave **Import as** on **GIS
features** to draw the points as map symbols. To use them for terrain,
sections and point exports, choose a survey description. The list only
shows descriptions that fit the file: every feature is one `Point`, every
field the description names is present on every point, and the coordinates
can be in the source coordinate system. Check the source, the height field,
its unit, the reference, where the points will land and the number of
points with and without a height before you import. Matching field names alone cannot tell
you where the file came from or how accurately the points were measured.

The [catalogue](../assets/servers/surveys.json) includes two examples.

| Description | What the height represents |
|---|---|
| `bro-gmw-ground` | [BRO groundwater monitoring wells](https://docs.geostandaarden.nl/bro/cv-im-gmw-20231201/#x6-3-6-4-maaiveldpositie) in the Netherlands. Ground level at the well, in metres relative to NAP. Check the observation method before using it for design. A file without a coordinate system is read as ETRS89 longitude and latitude. |
| `ri-ninigret-2018` | [Ninigret marsh survey](https://services8.arcgis.com/HHb8XkBvFqtzGH36/arcgis/rest/services/TOPO_Post_TLD_ni_MarshElevation_2018_05_pt_2011prj/FeatureServer/0/metadata) in Rhode Island, May 2018. Elevation in metres relative to NAVD88, with GEOID 12B. |

For another supplier, save one description as a JSON file and choose
**Custom description → Browse**. For example, a surveyor who delivers
international feet relative to a local zero and writes `-9999` for
unmeasured heights could use this file.

```json
{
  "version": 1,
  "id": "pier-7-survey",
  "name": "Pier 7 survey",
  "attribution": "Pier 7 field team",
  "identifier": "Station",
  "code": "type",
  "height": {
    "field": "Level",
    "unit": "foot",
    "datum": "Pier 7",
    "missing": [-9999]
  }
}
```

Each feature must be one `Point` with a unique, nonempty identifier.
Use the exact field names. Omit `code` when the survey has no code column.
Only the named height property supplies a height. A third coordinate in
the geometry is ignored. A null value or a listed missing value gives a
point without height. A missing value only matches a value of its own
type: the text `"0"` does not match the number `0`. A measured zero
counts. Use `meter`, `millimeter`, `foot` or `usSurveyFoot` as
appropriate. The importer converts units to metres and keeps the original
attributes and credit on the point in the DWG. It does not convert between
height references.

A DWG keeps at most 32,767 bytes of object data per point. When the
attributes of one point need more, the import stops and names that point.
List the attributes you need in `keep`. The point number, height,
reference and source are always kept.

Add `"default_crs": "EPSG:4258"` when the supplier always delivers in one
coordinate system and its files do not say so. A coordinate system declared
in the file, or chosen in the dialog or the command, comes first. Without
either, GeoJSON is longitude and latitude in WGS 84. When the file declares
a coordinate system the program cannot read, `default_crs` does not apply.
Specify the source EPSG code yourself.

Set `datum` to `"unknown"` if the reference is unknown. A named datum
can include a `system` description and a `datum_field` to check against
every row. Set the project to a projected coordinate system in metres.
For longitude and latitude use GeoJSON order, longitude first. For a
projected file without a usable declaration, specify the source EPSG code.
Always supply the complete survey. A response marked as a partial page or
an invalid observation stops the import before any points are drawn.

The command takes the same description as its last argument.

```text
GIS_FILE_IMPORT wells.geojson SURVEY=bro-gmw-ground
GIS_FILE_IMPORT "pier survey.geojson" EPSG:28992 SURVEY="field team.json"
```

A description that does not fit the file is refused with the first point
that does not fit. A plain `GIS_FILE_IMPORT` of a GeoJSON file names the
catalogue descriptions that fit it in its message.

### Where survey points land

A survey point is only placed when the program can vouch for its position
in the project coordinate system to within 5 cm. A map layer may be a few
decimetres off. A survey point may not.

- The file and the project use the same coordinate system: the
  coordinates are kept.
- Both systems share one geodetic reference frame, such as WGS 84 or
  ETRS89: only the map projections are applied.
- ETRS89 to RD New, or back: NSGI's RDNAPTRANS 2018 procedure with its
  correction grid. The program downloads the grid once from NSGI. Without
  it the position would be several centimetres off, so the import stops
  when the grid cannot be downloaded.
- Another transformation EPSG gives as accurate to 5 cm or better, such as
  OSGB36 to ETRS89 with the OSTN15 grid. A grid is downloaded once from
  cdn.proj.org; when that fails, the import stops.
- Anything else is refused, with the best accuracy that was available. That
  includes WGS 84 to RD and NAD83(2011) to WGS 84. These look alike but
  differ by decimetres up to a metre.
- A geocentric system, such as EPSG:4978, is refused. Its X and Y alone
  do not give a position on the ground.

The message names both coordinate systems, the accuracy available and the
accuracy needed. Ask the surveyor for the points in the project coordinate
system, or choose the coordinate system they were really measured in. Do
not choose another system only to get past the check. Every EPSG and ESRI
coordinate system is built in, so no definition is fetched.

The same rule applies when you put an Open Infra GeoJSON or GeoPackage
export back, in another project or in the same one. Its survey points are
refused when no verified transformation exists. The dialog then offers the
file only as GIS features and says why. Other elements follow the map
transformation.

- A survey point comes back from the exact position the export kept. If
  the point was moved in a GIS editor, or its exact position is missing or
  incomplete, its GeoJSON coordinates count instead, and the check uses
  their system. That is the system the file declares, or longitude and
  latitude in WGS 84 when it declares none. A declaration the program
  cannot read stops the restore.
- A GeoPackage layer that does not name its coordinate system by an EPSG
  code (`srs_id` -1 or 0, or a system of another organisation, such as a
  local grid) cannot bring survey points back. The project coordinate
  system is no proof of where they were measured.
- All survey points are checked before anything is drawn. A correction
  grid that one of them needs is downloaded first, so points and their
  symbols land with the same grid.
- The object data of a restored point holds its new position.
- If you change the project location while the dialog has the file open,
  the dialog checks the restore again before it imports anything. The
  settings you entered for the file stay.

### Confirming or correcting a survey

1. Check the surveyor's report. A correction changes the name of the
   reference only. If the numbers need a transformation, get the heights
   in the required system before comparing them.
2. Select the survey points, or the whole terrain including its boundary.
   The command ignores point symbols, labels and unrelated drawing elements.
   Select one delivery at a time when their declared references disagree.
3. Choose **Civiel → Points → Height reference**. Check the selection and
   current reference, enter the verified name and apply. For locked imports
   you can explicitly allow a temporary unlock for this edit.

A breakline drawn from point codes, on import or with `CIV_CODES_APPLY`,
belongs to the observations it joins. It is corrected or confirmed together
with them, once every one of its observations carries the new reference.
Until then it keeps the old one and a terrain from these points is refused.
The points can be corrected in several steps.

Undo reverses the correction in one step. The first declared reference stays
in the object's data. Rebuild any dependent surfaces or designs that used the
old label. They keep the evidence recorded when they were calculated.

Scripts can set `CIV_HEIGHT_REFERENCE DATUM="Pier 7"` on an undeclared
selection. To correct it, supply the existing name as well, for example
`CIV_HEIGHT_REFERENCE VAN="Pier 7" DATUM=Yard ONTGRENDEL=ja`. The last
option allows temporary unlocking. Omit it to respect all existing locks.
Double a quotation mark inside a quoted name. A survey called `Pier "7"`
therefore takes `VAN="Pier ""7"""`. In the dialog and MCP tools use the
exact name as the surveyor wrote it.

### Using the declared heights

When creating a terrain from points, a measured zero counts and a point with
no elevation contributes nothing. Two different declared references stop a
calculation before drawing the result. Select points or a surface from one
reference or reconcile their heights first. If you add an ordinary 3D
breakline to a referenced survey, the command warns that only part of the
input has a reference. It keeps the known constraint on the resulting terrain
for future calculations. Older drawings without declarations still work.
The software converts linear units to metres. Heights keep their original datum.

Use `CIV_INFO` to diagnose conflicting terrain. It names both references
and still reports the other objects in the drawing. Different names for
the vertical coordinate system can describe the same declared datum.
When the datum is missing from one input, a shared vertical system name
is needed to establish that they agree.

The export uses only the selected data. LandXML can preserve a vertical
reference even when there is no project location. A horizontal alignment
alone contributes no height. Its design profile and corridor geometry count
as undeclared unless they have their own reference. The same rule applies
to `IfcProjectedCRS.VerticalDatum` in georeferenced IFC. A system name alone
does not establish a datum. If declarations conflict or cover only part of
the export, the exporter keeps the coordinates, omits the shared reference
and reports why. An imported GWSW manhole or pipe carries NAP levels in its
properties, also when it has no height for a 3D body. It counts as NAP
beside a terrain on a local zero. If a ground profile would combine conflicting terrains,
LandXML keeps the alignment and reports the omitted profile.

## One existing ground

Every civil tool reads the existing ground the same way. The ground is the
current terrain deliveries of status B: each LandXML surface, `CIV_TIN`,
AHN download, point cloud terrain or city model relief is one delivery. A
copy of a delivery (`COPY`) is a delivery of its own.

The deliveries lie in an order. Where several cover a place, the one on top
gives the height there, exactly; the ones under it give the height where it
does not lie. Nothing is blended, and an overlap never stops a tool.

- Only the deliveries that show where the work reads the ground take part:
  a profile, cross sections, a corridor, sewer, plateau, spot label or
  survey point where it samples, a
  volume under its design, a water drop where it runs. A survey on another
  height reference beside the work does not stop it.
- The deliveries that give the heights a tool uses must have the same height
  reference. That is the only reason the ground can refuse.
- A tool that used more than one delivery says so in order, top first:
  `bestaand maaiveld: Inmeting R1 boven AHN` (`existing ground: … over …`).
- Without a terrain in the drawing the tools use AHN, or the worldwide
  terrain outside the Netherlands.

### The order

Each delivery records its place in its object data, so the order survives
saving and reopening the DWG and every change of it is one undo step:

| Key | Value |
|---|---|
| `oi.terrain.v1.order` | a number; higher lies on top |
| `oi.terrain.v1.origin` | `model` (downloaded from a source of the catalogue, AHN as a point cloud, or a city model relief) or `survey` (everything else) |
| `oi.terrain.v1.date` | the survey date the file states, `YYYY-MM-DD` |
| `oi.terrain.v1.delivered` | the date the file it came in was written, `YYYY-MM-DD` |

A new delivery gets its place when it arrives, by the same rule for every
country and source:

1. A survey lies above a model.
2. Between two of the same kind, the later survey date lies on top when both
   state one. A delivery with a survey date lies above one that states only
   the date its file was written: a file can be written long after its
   survey (an export, a copy of an old survey).
3. Between two that state only the date of their file, the later file lies
   on top; otherwise the one read later.

It goes directly under the lowest delivery that would lie above it by these
rules, else on top. After every change of the order the current deliveries
have distinct numbers, rising in the order shown: when there is no room
between two numbers, or a copy still carries its original's number, all of
them are numbered again, in the order they lie. A delivery without an order
number (from before this rule, or drawn by other CAD) takes its place by the
same rules, with the handle order as its arrival; a terrain from before
origins were recorded is a model when its `bron` is what the importers of
models wrote: `AHN4 maaiveld (DTM) om de 5 m` (or Terrain Tiles),
`AHN4-puntenwolk, klassen 2, cel 0,5 m, tol 0,1 m` (or AHN5, or in English)
or exactly `CityGML`. A survey's `bron` is its file name with its extension,
so a file named `CityGML-survey.xml` stays a survey. 3D faces without
any delivery data form one terrain per layer, read in handle order, also
once their order or a replacement is written on them; `CIV_INFO` says they
carry no delivery data.

LandXML states its dates in three places. The survey date is a surface's
own `Feature` with a `Property` `surveyDate` (as the export writes it), else
the latest `date`, `startTime` or `endTime` of the file's `Survey` and its
`SurveyHeader`. The date the file was written is a surface's `Property`
`deliveryDate`, else the `SurveyHeader`'s `submissionDate`, else the
`date` of the `LandXML` element. The export writes each surface's dates in
a `Feature name="OpenInfra"`, empty (`value=""`) when it came without one;
read back, an empty property means the surface states no such date, and
the file's dates are not taken for it. The export's own `LandXML date` is
the day of the export and says nothing about the survey.

The import result lists, for every current delivery the new one overlaps,
which lies on top and why (`volgorde`: `terrein`, `overlapt`, `boven`,
`reden` = `soort`, `datum`, `meetdatum` (one states a survey date, the other
only the date of its file), `leverdatum`, `later`, `gekozen` or `volgorde`),
and the command that changes it. A city model's relief is one delivery per
file (`Reliëf <file>`), placed and reported like any other.

A LandXML file is converted from the coordinate system it states, and one
that states none is read as the project's own. When the file is wrong or
silent, say the system yourself; the project's own code takes the numbers
as they stand:

```
CIV_LANDXML r1.xml EPSG:28992
```

Say where a new delivery goes when you read it:

```
CIV_LANDXML r1.xml BOVEN="Inmeting R0"
CIV_LANDXML model.xml ONDER=86
CIV_TIN BRON=PUNTEN VERVANGT="Terrein 2"
```

Or change the order afterwards:

```
CIV_TERRAIN_ORDER
CIV_TERRAIN_ORDER TERREIN="Inmeting R0" BOVEN="Inmeting R1"
CIV_TERRAIN_ORDER TERREIN="Inmeting R0" ONDER=86
```

Without arguments `CIV_TERRAIN_ORDER` lists the
current deliveries top first, the superseded ones, and for every two that
overlap the largest height difference and where. A terrain is named by its
name or the handle of any of its objects; an exact name goes first, and two
deliveries with the same name (a copy) need the handle.

Read from the ribbon, a LandXML file that overlaps existing ground asks
first: the default order (it says above or under what), or for each
delivery it overlaps "replaces", "lies above" and "lies under". "Replaces"
is preselected when the name and the extent match, otherwise the default
order. Cancel reads nothing. A script, the command line and the AI tools
never get the dialog: they give `VERVANGT=`, `BOVEN=` or `ONDER=`, or get the
default order.

### A survey revision

A new survey of the same place replaces the old one:

```
CIV_LANDXML r1.xml VERVANGT="Inmeting R0"
CIV_TIN BRON=PUNTEN VERVANGT=86
CIV_TERRAIN_ORDER TERREIN="Inmeting R1" VERVANGT="Inmeting R0"
CIV_TERRAIN_ORDER HERSTEL="Inmeting R0"
```

`VERVANGT=` takes names or handles, several separated with `;`.
`VERVANGT=GEEN` reads in the default order. A delivery can only replace
existing ground it lies over: without overlap it is refused, because it
would only take ground away. The result says how much of the old survey's
area is now without any ground (`zonder_maaiveld_m2`, counted once where
the old surveys overlapped each other), that `BOVEN=` keeps it, which
profiles in the dependency graph sample it (`opnieuw`), and which other
products to make again. When one file brings
several surfaces, each old survey's successor is the highest new one that
lies over it (`opvolger` names them); a design in the same file is never a
successor.

The old survey stays in the drawing. Its meshes and outlines move to the
status V layers (`V-…-OG-TRIANGULATIE-G`, `V-…-OG-GRENS-G`), NLCS
"vervallen". Its object data records `vervangen_door` (the new survey's name)
and `oi.terrain.v1.replaced_by`: the new survey's identity (`oi.id`, see
[Object identity](#object-identity-in-the-ifc-export)), which every one of
its meshes carries, so the link holds when a mesh of it is erased. A
successor that does not carry an identity of its own yet gets it when the
link is written: a copy (it carries its original's) the one an export
would give it, a terrain from before `oi.id` its delivery id, plain 3D
faces a new one. Only the old survey
records the link; what a survey replaced is read from the surveys that
point at it (`CIV_INFO`: `vervangt`, a list), so it can replace any number
of surveys, one by one or at once. No tool reads a replaced survey as ground.
Only the replaced delivery's own objects move: a copy of it stays. The layers are
unlocked for the change, and only those that were locked are locked again.
The objects themselves are changed in place, so a replacement, a restore and
a change of order keep their handles and their identity (`oi.id`): a
superseded survey exported selected keeps its GlobalId.

A terrain a tool draws again under its name is the same delivery: a
grading drawn with `STATUS=B` (`CIV_PLATEAU … STATUS=B SAMENVOEGEN=nee`)
and drawn again keeps its place in the order, the successor it records
(and so stays replaced, on status V), and its identity, so the surveys it
replaced still name it. Drawn on another status it is another delivery.

`HERSTEL=` makes a replaced survey current again at its default place, and
says what lies above and under it. It removes that survey's link only:
whatever else its successor replaced stays replaced. Each of these is one
undo step.

The LandXML and IFC exports leave a replaced survey out. Select it to export
it. When the export would otherwise have taken it, its message names what it
left out.

### A file with existing ground and a design

A LandXML file can hold both (Civil 3D's EG and FG). A surface with
`state="proposed"` is read as a design (status N), whatever the status of the
import; the others are existing ground. Name other designs with
`ONTWERP=<surface>[;…]`. When two surfaces of one file read as existing
ground overlap, the import says so (`eigen_overlap`) and how to read one as
a design; the later one in the file lies on top.

`state` counts for every object, not for surfaces alone. When the drawing
status is set to N, what the file calls existing still becomes status B; with
any other status what it calls proposed becomes N. An object without a `state`
takes the status of the import. `STATUS=N` typed with the command reads the
whole file as a design.

The design profile of an alignment (`ProfAlign`) is drawn with a length
profile when the file brings existing ground. Without it the message gives
the two commands that draw it once the ground is there. A `PlanFeature`
becomes a feature line on `OG-BREUKLIJN`, a `PipeNetwork` a sewer that the
sewer commands know, with the inverts of the file. What the import could not
read is named in its message.

### Reading the same LandXML again

A second import adds nothing. A file replaces only what a file of the same
name drew, and only when at least half of that is still in it. Then a
corrected file changes what it says differently, adds what is new and removes
what it no longer has. The message counts each and names what was left.

For a sewer this goes per manhole and per pipe. Each keeps what the file said
of it, so a manhole you moved or a level you changed stays yours while the
rest of the sewer follows the file. A sewer that is gone from the file stays
in the drawing. A design profile drawn from a file follows the file until you
draw it yourself.

Your own sewers, feature lines, corridor lines and design profiles do not
come in a second time when you read back an export. A sewer of yours that
differs from the file is not changed and not drawn beside it: the message
names the manholes and pipes that differ.

### Profiles on the existing ground

A length profile and cross sections go into the drawing's dependency graph
with how they were drawn: the step, the exaggeration, the scale, the
sections per row, the drawing status and discipline, and for cross
sections their spacing and widths. Their ground is recorded as the heights
the drawing took, at exactly the places it sampled (every step along the
axis and at each tangent point; every step across each section and on the
axis), with the height reference of what gave them. A revision, a change of
the order or a survey that gives another height at one of those places
makes the profile out of date (`CIV_PROFILES_UPDATE CONTROLE`); a survey
that gives none of them does not, and neither does one of another height
reference beside it.

The check also names every corridor, junction, roundabout, sewer, mass haul
diagram, earthwork volume and sheet set that is out of date, with the reason.
For a sewer it compares the ground at the manholes and above each pipe that
lies on a terrain in the drawing over its whole length.
These you draw again with their own command. What an earlier version drew has
no record of its sources: the check compares it with the design profile where it
can, and otherwise says that it was not recorded.

`CIV_PROFILES_UPDATE` draws each out-of-date profile again the same way, at
the same place, all of them in one step: when a layer the frame of one of
them is on, or a layer the earlier one drew on, is locked by hand, the
update is refused, names the layer and changes nothing. An object cut by a
profile whose own layer is locked by hand is drawn on the layer of the frame
instead, in its own colour, and the message says so. A level keeps its
height on the paper: when the frame of a length profile has to reach deeper,
it grows down, so a design profile and what you drew in it still read right. A profile whose axis was erased is taken out with its drawing;
what of it lies on a layer locked by hand stays, and so does its entry in
the graph, so the next update takes it out once the layer is open. An option given to the update (`STAP=`, `OVERHOGING=`,
`DOVERHOGING=`, `OM=`, `LINKS=`, `RECHTS=`, `PERRIJ=`, `SCHAAL=`,
`STATUS=`) applies instead, to everything it draws again. A profile
recorded by an earlier version keeps what that recorded (the layout of
cross sections, the exaggeration in a length profile's frame) and takes the
rest from the current settings. Its ground was recorded another way, so in
a drawing made with an earlier version every profile on a terrain in the
drawing reads as out of date once; after the update it reads as up to date.

`CIV_LONG_PROFILE` or `CIV_CROSS_SECTIONS` given again for an axis is the
designer's own choice of how to draw: it draws with the options given and
the current settings, not with the recorded ones, in place of the earlier
profile and at its place unless another is picked, and records how it drew
this time. Only the update keeps how a profile was drawn.

### Whole terrains

A tool that takes a whole terrain gets the composite as one surface: each
lower delivery clipped by the outline of the ones above it, triangle by
triangle, exactly. Every triangle knows the delivery it comes from, so the
height references are checked for the deliveries that show where the tool
reads:

| Tool | Scope | Checked |
|---|---|---|
| Contours, height analysis, automatic | the selected 3D faces or meshes on any layer, else all current deliveries | all of it |
| Contours, height analysis, `OPPERVLAK=B` (or another status) | the selected faces of that status, else all current deliveries of it | all of it |
| Spot heights at given points | the deliveries that reach those points | the deliveries that give the height at a point |
| Spot heights and slope arrows on a grid | all current deliveries | all of it |
| Water drop | the deliveries under the start points and those water can run onto, on and on (they overlap, or the outline of one lies on the other) | the triangles the drops ran over, both sides of a step included |
| Catchment | the same, from the outlets | all of it |
| Sight lines, settlement map | the area around the axis or load | all of it |
| Volume, grading volume | the deliveries the design overlaps; two selected surveys, of which one may be superseded: the superseded or lower one is the ground | the deliveries that show under the design |

The volume and the grading volume take the composite only within the box
around the design. Where a delivery above covers a lower one, that part of
the lower one is left out whole, not cut away triangle by triangle: a coarse
survey under a fine one adds next to nothing to the time a tool takes.

A water drop runs on where one survey ends on another: down the step to the
lower one, along the edge when the other lies higher, and it stops only at a
pit, flat ground or the outer edge of the ground. A drop let go on such an
edge follows the same rule as one that reaches it.

The height analysis (`CIV_ELEVATION_ANALYSIS`) cuts the composite at the
band heights and draws each band as solid-fill hatches on
`OI-ANALYSE-HOOGTE-<subject>-nn`, one per region with its holes, so it is
filled in plan in AutoCAD and Civil 3D as in Open CAD Studio. A border
between two bands is the contour of that height; a flat triangle exactly at
a band height lies in the band above it. Where a band runs on across the
seam of two deliveries, also across a step in height, it is one region: the
step has no plan area and draws nothing. The legend, on
`OI-ANALYSE-HOOGTE-<subject>-LEGENDA`, names the subject and gives each
band's plan area in m² and its share of the whole. The subject is what was
analysed: `B` (the existing ground), `N` (the design), or a selection of
faces (`B-3F09A2`, the status and a short code of the faces; JSON
`onderwerp`). The drawing keeps a run by its whole subject, a selection by
a SHA-256 of the handles of its faces, so two selections never take each
other's place, even when their short codes are the same. Run again on the
same subject, the analysis replaces the one before it. On another subject
both stay, each on its own layers in its own colours, and the new legend is
placed clear of the other's. An analysis an earlier version drew (as a
SOLID per triangle, or on layers without a subject) does not say what it
was of: an analysis of a terrain whose plan extent and plan area its bands
both match, to within the 1 mm the bands are welded at, replaces it; any
other leaves it and says so (`eerdere_niet_herkend`, the number of its
entities).

Contours, the height analysis, the water tools, the volume and the corridor
say which deliveries showed, in order. A design (status N) has no order: two designs
that overlap under a volume still stop it.

In a drawing too large to share with the plugin, the terrain is read by host
query on the `*-OG-TRIANGULATIE-*` and `*-OG-GRENS-*` layers, so a copy, a
city model relief and the outlines take part; without host queries, the
drawing's object index.

## Object identity in the IFC export

Every object Open Infra draws carries its identity in the XDATA application `OPENINFRA_ID`, as plain strings. Each of its entities has `oi.id=<uuid>`. An object drawn as several entities numbers the later ones with `oi.part=<n>`. A terrain keeps its delivery id as its identity. The drawing itself gets a UUID in `OPENINFRA/DRAWING` at its first IFC export that succeeds.

An IFC product's GlobalId is its object's UUID. A product made from a later part derives its GlobalId from that UUID and the part number. Entities of different objects never share a product. A product exported alone therefore keeps the GlobalId the whole export gives it, for example one tile of a terrain or one of two design surfaces of a road. Entities without an identity of their own that make one product, such as an older terrain without a delivery id or meshes from another program, are one object. Its UUID derives from the drawing's UUID and what groups them. The export stores that UUID on those Open Infra drew, with the handle as the part number. Property sets, relations and the layouts of an alignment derive theirs from the object's UUID and their role. The project, the site and their relations derive theirs from the drawing's UUID. The file name plays no part, so a drawing saved under another name keeps every GlobalId. Only a DWG exported straight from its file, without Open CAD Studio, that has no UUID yet takes one from its file name.

A CAD copy duplicates `OPENINFRA_ID`. The entity with the lowest handle keeps the id. A copy gets an id derived from that id and its own first handle. A copy holds the parts that were copied together and still lie as the original's do, moved and turned as one. Two tiles of a terrain copied one by one to different places are two copies. A copy whose original is erased before the next export continues the original's identity: that is how a drafter moves an object by copying it, and to a receiver the object moved. Once an export has included the copy while its original was still in the drawing, the copy has its own identity. An object without an id derives its id from the drawing's UUID and its handle. This applies to an object drawn before identities existed and to a plain CAD entity. A library object from an older drawing uses its `infra_instance`, and an older terrain its `oi.terrain.v1.id`.

**The id a file gave an object.** An object read from a file that names its objects keeps that name as its source id, `oi.src=<id>` in the same record, and its UUID comes from it: the UUID itself for a `urn:uuid:` IRI (what Open Infra's GWSW export writes) or an IFC GlobalId, else a UUID derived from the name, the same in any drawing. This is one mechanism for every format that names its objects: a GWSW-OroX subject IRI (a relative one against the file's base, and none without), a PDOK GWSW `uri` within its `dataset` ([civiel-riolering.md](civiel-riolering.md)), and the GlobalId Open CAD Studio's IFC import marks each entity with (XDATA `OPENAEC_IFC_SOURCE`, `ifc=<step id>|<class>|<GlobalId>`): an entity with that mark and no `oi.id` takes the GlobalId as its identity, so an IFC that goes out and comes back keeps its GlobalIds. An export that has a place for an id writes the source id back while the object keeps it. A copy is another object: its id derives from the original's as above, and it does not take the source id. An object drawn anew by a command that recomputes it (below) keeps its source id with its identity. A file without ids (LandXML, CSV, HydX, whose `UNI_IDE` is a row number of ten characters at most) gives its objects new identities when they are drawn; a terrain delivery takes a new UUID at every import.

An IFC export stores the identity of every exported object that still depends on a handle: copies, and objects from older drawings. Erasing the original of a copy then no longer changes what was issued. An object on a locked layer gets its identity too: the export opens the layer for it and locks it again, in the same undo step. The export reports how many objects got a persistent identity and asks to save the drawing: closing it without saving loses them, and the next export can give those objects other GlobalIds. It also asks when it issued the drawing's own UUID, from which the project's GlobalIds follow. If Open CAD Studio refuses to store an identity, the export says for how many objects and why: their GlobalId in that file still depends on the handle. Plain CAD entities that Open Infra did not draw are never changed. Their id stays derived from the drawing's UUID and their handle, which a rename does not change.

A road spans the objects of its corridor, and a borehole its strata and the views drawn of it. Neither is one of those objects, so each takes its GlobalId from what names it in this drawing: a road from the drawing's UUID and the corridor's name, a borehole from the drawing's UUID and its BRO id. An export of a selection gives each the GlobalId an export of the whole drawing gives it, and drawing its objects again, erasing some of them or erasing a soil profile drawn of a borehole changes nothing. A corridor drawn again under another name is another road: its `IfcRoad`, road parts and their relations get new GlobalIds. A borehole without a BRO id takes the identity of its stratum.

Each surface of a corridor (the design surface, the subgrade, the formation) gives its own courses and earthworks. They derive their GlobalIds from that surface's identity, and a fill or cut body also from the identity of the ground it lies against. Two surfaces never ask for the same GlobalId, a surface exported alone keeps the GlobalIds of its courses, and a body keeps its GlobalId however many grounds the export holds. Where both surfaces give a road part of one kind, the road has one road part of that kind holding the courses of both.

An export that fails leaves the drawing as it was. It writes the IFC under a temporary name beside the destination. Only when that file is complete does the drawing keep its new UUID, and then the file replaces one already at the destination. The identities the export issued are stored after that. A full disk, a file that cannot be written or a drawing that cannot keep its UUID leaves an IFC already at the destination as it was, and removes the temporary file. Should replacing the file fail after all, the export takes the drawing's new UUID back. Every file Open Infra writes where it was asked, a report or another export, is replaced this way.

A command that recomputes an object removes its entities and draws new ones: `CIV_SEWER_UPDATE`, a sewer length profile drawn again, code linework applied again, the design surface when a grading joins it. A tool run again on the same subject does the same: a corridor on its axis, a plateau, slope or feature line under its name, a design profile, length profile or cross sections of an axis. An axis drawn again under its name and status is changed in place instead, so it keeps its handle too. It replaces what its last run drew in one undo step. The object keeps its identity. Within one command, an object it removes and an object it draws are one object when their object data say so. The whole record may be the same. Otherwise the name must be the same: the record's first field (what it is and its name, such as `riool=…` or `terrein=…`), its role (`rol`, `deel`, `onderdeel`, `oppervlak`) and its own name there (`put`, `van` and `naar`, `lijnnummer`, `puntnummer`, `naam`). A name counts only when exactly one removed object and one drawn object carry it. This holds for an identity stamped when the object was drawn and for one an IFC export issued.

For a sewer this means:

- A moved manhole, an enlarged pipe and every pipe and manhole around them keep their GlobalIds.
- A manhole inserted with `INVOEGEN=` is new. Both halves of the pipe it splits are new as well: no pipe runs between the old two manholes any more, so the old pipe is gone.
- A manhole erased in the drawing is gone. The pipe that joins its two pipes is new.
- A manhole renumbered in its object data before the update keeps its identity, because its entity already carries the new number when the update reads it. A pipe keeps its identity when its `van` and `naar` are renumbered with it.
- Undo brings back the old entities with their identity. Redo brings back the new ones with the same identity.

An object that carries a name shared by other objects, and whose record changed, gets a new identity: several lines of one survey code without a line number, for example.

## Comparing with another version

`CIV_COMPARE MET=<file>` tells what is different in another version of the open drawing, object by object: a DWG or DXF that came back from a colleague, or a GWSW file (`.ttl`, `.orox`) that came back from a sewer specialist. The open drawing does not change; the comparison only reads the other file.

| Command | Arguments | Gives |
|---|---|---|
| `CIV_COMPARE` | `MET=<file>`, `[TEKENEN=nee]`, `[WISSEN=ja]`, `[ID=<name>]` | the differences per object, an overlay, a CSV |

- **Ribbon:** Civiel → Output and 3D (Uitvoer en 3D) → Export (Exporteren) → **Compare with version** (Vergelijken met versie) opens the comparison page in the Open Infra window: the file, a Browse button and whether to draw the overlay. `CIV_COMPARE MET=<file>` typed on the command line opens the same page with the result.
- **An IFC file** is not read: the plugin cannot read an IFC without importing it. Import it into a new drawing with Open CAD Studio's IFC import, save that and compare with it. Each object keeps the GlobalId it had as its identity, so the objects are matched.

**How objects are matched.** By identity (`oi.id`, [above](#object-identity-in-the-ifc-export)), never by name, layer or place: a manhole moved, renamed or put on another layer is the same manhole. An object in only one of the two is new or removed. A GWSW file carries only the manholes and pipes of CIV_SEWER sewers, designed or taken over (`CIV_SEWER_GWSW`); the other objects of the drawing, and GWSW that was only read in, are counted as not compared, not as removed. Against a GWSW file a manhole has the number the export gives it, so a manhole renamed `K1_2` on taking over is still `K1` there, and a network is known by its objects, not by its label. Two drawings in which nothing is the same, not one object and not one plain entity, are not two versions of one drawing: the comparison says so and lists nothing. A base drawing with only topography, in which somebody added a sewer, is a comparison: the sewer is new. Two copies of a drawing from before Open Infra stored a drawing UUID are still versions of one drawing: their library objects and terrains are matched. An object drawn before Open Infra gave its objects an identity is known by its kind, its network or axis and its name instead (a corridor surface by its role as well), so a sewer drawn with an older version is the same sewer after `CIV_SEWER_UPDATE` gives it an identity.

**What counts as a change.** Each object is read as its object data and the shape of its entities, in metres. Each change is told in the designer's words, with units: `diameter 315 → 400 mm`, `material PVC → concrete`, `moved 3.00 m (north)`, `lowest invert +0.97 → +0.84 m`. An object is:

- **changed** when one of its own values changed: what a designer chose (a diameter, a material, a place, a name, a status). A value set where there was none, or cleared, counts too: `fixed invert empty → +0.97 m`, `ground level fixed no → yes`;
- **followed** (meegewijzigd) when only what it computes from other objects changed: a pipe's invert levels, slope and length after its manhole moved, a manhole's lowest invert and depth, the shape of a corridor after its axis changed. An invert follows only when something its level is computed from changed in the same comparison: a manhole's ground level, status or place, the terrain, or a neighbouring pipe's ends, diameter, material, cover, slope or invert. A new label on a neighbour is not such a change. An invert that changed by itself, such as one typed into a returned GWSW file, is the pipe's own change. A changed object lists its followed changes after its own, in grey italic in the window;
- **new**, **removed** or **unchanged**.

Derived objects (labels, profiles, sheets, analyses such as a sight distance or a sewer check) follow their object and are only counted. A sheet is what CIV_SHEETS placed on one layout, including what its viewports show, and is known by its sheet set and number. Sheets alone do not make two drawings versions of one drawing. Plain CAD entities that Open Infra did not draw are only counted as well. They are matched by handle when both drawings keep the same drawing UUID, otherwise by identical geometry, so a moved line then counts as removed and new. The result says which rule it used.

**Tolerances.** A place, a level and a length within 1 mm, a diameter to the whole millimetre and a text regardless of case are the same: GWSW writes millimetres, and a smaller difference is rounding by the file format, not a change. Values the format cannot carry are no change either. Through GWSW only what GWSW carries is compared: of a manhole its number, system, ground level, size, form and whether it exists; of a pipe its ends, system, diameter, material, invert levels and whether it exists. Such a value gone from the returned file counts as cleared; a field the file holds for no object of that kind, such as the form of a manhole or the status in a file from another program, is not compared. A manhole without a form keeps both its width and its length. A ground level that was only estimated is not exported, so it is no change. A rectangular manhole is compared by its centre, form and size, and drawn as that rectangle. Nor is a computed value that a newer version of Open Infra writes where an older one did not.

**What you get.**

- **The window** shows the counts at the top (new, changed, followed, removed, unchanged; derived and plain entities on a line of their own), then the objects that differ, per kind of change and per network or axis. Clicking an object selects it and zooms to it; an object that is not in the open drawing selects its overlay, or nothing.
- **The overlay** shows the objects that differ in the drawing, on tool layers that every comparison replaces, also one that draws nothing: `OI-VERGELIJKING-NIEUW`, `-GEWIJZIGD`, `-MEEGEWIJZIGD`, `-OUD` (the old place of a changed object, with an arrow for a move), `-VERVALLEN` and `-TEKST` (in English `OI-COMPARE-NEW`, `-CHANGED`, `-FOLLOWED`, `-OLD`, `-REMOVED`, `-TEXT`). It is never part of an IFC or GIS export or of the NLCS quantities. `TEKENEN=nee` draws none. The overlay stays in the drawing and is saved with it, until the next comparison or `CIV_COMPARE WISSEN=ja` (Clear overlay on the page) removes it.
- **The CSV** `<drawing>_vergelijking.csv`, beside the drawing, has one row per object that differs, separated by `;`: the change, the network, the kind, the name, its own changes, its followed changes, its `oi.id` and the handles in both versions.
- **With `ID=`**, and for an agent through the plugin's `run` tool, the JSON result holds the same rows (`rijen`) and the counts (`telling`).

```
CIV_COMPARE MET=/data/S1.dwg ID=cmp
CIV_COMPARE MET=/data/riool-retour.orox.ttl TEKENEN=nee ID=cmp
```

## Corridors in the IFC 4.3 export

Main's IFC 4.3 export (`src/ifc/`) maps every object to its IFC class by its NLCS layer and object data. A corridor became an `IfcRoad` holding its design surface as terrain. Now the design surface is split into what it is:

| IFC | What |
|---|---|
| `IfcRoadPart` `CARRIAGEWAY` | holds an `IfcPavement` (`FLEXIBLE`) with an `IfcCourse` `PAVEMENT`: the lanes' top surface |
| `IfcRoadPart` `SOFTSHOULDER` | an `IfcCourse` `PROTECTION`: the shoulders (a dike's crest) |
| `IfcRoadPart` `ROADSIDE` | an `IfcCourse` `PROTECTION`: the slopes |
| `IfcEarthworksFill` `EMBANKMENT` | a closed triangulated body between the design surface and the existing ground, where the design lies higher; `OpenInfra_Earthworks.Volume` (m³) and `Closed` |
| `IfcEarthworksCut` `CUT` | the same where the design lies lower; it voids the existing ground (`IfcRelVoidsElement`) |
| `IfcRelPositions` | the corridor's alignment positions the road |

The corridor's feature lines (asphalt edge, shoulder, toe and top of slope) go into the road too: they are found by running through the design surface, as the corridor gives only its axis line object data. A dike corridor (no lanes) gets its crest, slopes and dike body in the road without road parts.

**How the surface is split:** each triangle by the offset of its centre from the alignment: up to the pavement edge (the widest asphalt feature line) pavement; up to the shoulder edge, shoulder; up to the crest edge (dike), crest; the rest slope.

**How the earthworks are built:** the ground height under every corner of the design surface comes from the existing TIN (status B). Where the design lies above the ground, each triangle is clipped to that part: its top is the design, its bottom the ground, and the two meet where the thickness is zero. Walls close the body along the open border of the corridor. The result is watertight; two parts of a body may touch along a line where the design meets the ground. The volume follows from the faces. Thinner than 0.2 mm counts as no thickness. Cut is the same with ground and design swapped, and is only written when the existing ground is in the file (a cut must void something).

**Checked:** the unit test `a_corridor_becomes_road_parts_and_earthworks` writes `target/ifc-test/corridor.ifc`; `tests/ifc_validate.py` reports no schema or EXPRESS rule errors. The fill volume equals the hand-computed cross-section area times the length. In the Dordrecht e2e test the fill and cut volumes agree with the corridor's own average-end-area volumes within the tolerance of the test (15 %).

## Spirals

The as-spoor stream adds `Seg::Spiral` (a clothoid). The exhaustive matches on `Seg` show the merge where spirals go, and each documents what a spiral needs:

- `uitwisseling::seg_to_project`: move the start point, divide length and radii by the drawing unit;
- `landxml::coord_geom_segment`: `<Spiral length radiusStart radiusEnd rot spiType="clothoid">` with Start, PI, End (radii "INF" for a straight end), which the reader takes;
- IFC: `src/ifc/alignment.rs`, `horizontal()`, has the marked place: an end radius in `HSeg`, kind `CLOTHOID`, and in `mod.rs` an `IFCCLOTHOID` parent curve with the constant and SegmentStart from `alignment::clothoid` (ready and tested, after the ifcopenshell alignment API).

## Validation tools

`tests/e2e/uitwisseling_check.py` checks files offline:

- LandXML against the LandXML 1.2 XSD (lxml);
- IFC with ifcopenshell: the file opens, `ifcopenshell.validate` with EXPRESS rules reports no issues, every body gives geometry, the alignments are read back (segment types, lengths from the layout and from the evaluated curves, start station), the georeferencing, the road parts, courses and earthworks.

```
python3 -m venv target/e2e-uitwisseling/venv
target/e2e-uitwisseling/venv/bin/pip install lxml ifcopenshell pytest
target/e2e-uitwisseling/venv/bin/python tests/e2e/uitwisseling_check.py --landxml file.xml --ifc file.ifc
```

`tests/e2e/uitwisseling_e2e.py` builds a model in Dordrecht in Open CAD Studio (TIN from AHN, survey points, an alignment from PIs with a curve, length and design profile, a corridor) and checks the LandXML export, its round trip, the export of a selection, the IFC export of the corridor, and a drawing in millimetres.

## Limits

- **No spirals yet:** they come with `Seg::Spiral` (see above).
- **No cross sections, superelevation or assembly in LandXML:** the corridor goes out as its surface (with breaklines) and feature lines.
- **The reader** (`CIV_LANDXML`) draws every vertical curve of a design profile with one length and says so when the file has several; it reads a sewer that is not round as round, with its height as the diameter. A manhole without a size and a network of type "other" stay "size not given" and "system not given", also when they go out again. A pipe without a material is read as PVC, above 630 mm as concrete, and one without a wall thickness at its nominal size; the message counts both.
- **Gullies in LandXML:** a gully placed from the library has no connection to a pipe, so it is in the IFC export only.
- **Pavement build-up (IFC):** the assemblies have no layer thicknesses, so the pavement and shoulders are surfaces (the top), not solids. The fill body under them is a solid.
- **Ground under the corridor (IFC):** taken at the corners of the design triangles; ground relief within one triangle is not followed. That is why the IFC volumes differ a little from the corridor's section volumes.

## Sources

- LandXML 1.2 schema: <http://www.landxml.org/schema/LandXML-1.2/LandXML-1.2.xsd>.
- IFC 4.3 ADD2 (ISO 16739-1:2024), buildingSMART: road parts, courses, earthworks, `IfcRelPositions`.
- The clothoid mapping follows the ifcopenshell alignment API (IfcOpenShell, LGPL-3.0-or-later).
- No design values: the exports write what the drawing holds. The colours in the IFC file are only for viewing.
