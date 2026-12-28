# One project across Open Infra Studio

These are engineering decisions for the [product vision](../vision.md).
They apply to GIS, civil design, quantities, drawings, exchange and automation.
The first implementation reads existing drawings. Project history, alternatives
and controlled publication are design commitments. Their storage is still open.

## What belongs to a project

Keep the original delivery, the accepted existing situation, the design and
the issued result distinct. Each answers a different question.

| Record | What it preserves | Who can change the next version |
| --- | --- | --- |
| Delivery | What the surveyor, provider, file or other drawing supplied, when, under which terms and in which units and reference systems | The supplier can deliver another revision. Keep the original available. |
| Existing situation | Which deliveries and local corrections the team accepted, including conflicts and unknowns | A project member can propose a correction or accept a delivery. |
| Design alternative | One normal drawing and the exact revision of the existing situation it uses, plus the designer's decisions | A designer can assess and accept a newer baseline independently for each drawing. |
| Issue | What went to a recipient, with the inputs, rules and versions needed to explain it | A later issue supersedes the earlier one. Both remain reproducible. |

A standalone drawing stays usable on its own. In a project a designer can
compare alternatives without mixing their objects in one model space. Marking
a tree for removal in alternative B changes B alone. Correcting its surveyed
position creates a proposed revision of the existing situation. Show the
consequences for A and B before either accepts it. An ordinary CAD erase
cannot by itself record a project-wide correction.

Recompute dependent results from their recorded inputs. If a referenced
survey disappears or a calculation fails, keep the last accepted result
identifiable and show that it is out of date. A regenerated table or a file
beside a drawing cannot silently determine which design was issued.

## How a new source reaches existing tools

1. A reader handles the file or service protocol. The catalogue describes
   coverage, terms, attribution, fields, units, coordinate systems, height
   reference, revision identifiers and the meaning of any missing values.
2. The mapping declares what the data can supply. A map image can serve as
   background. A height observation can support terrain calculations once
   its units and datum are known. A pipe with one known invert can appear
   in plan while its slope remains unknown.
3. Each consumer states what it needs. It obtains the same object kind,
   status, evidence, current geometry and applicable measurement rule as the
   other consumers. The local drawing standard maps that meaning to a
   presentation. Project location, interface language and drawing units
   remain independent choices.
4. A source using a supported protocol and meaning should require a checked
   catalogue entry and a sample. A new protocol gets one reusable reader.
   A new calculation should also work on compatible data already in drawings.

To check an extension, swap the source for one with different field names,
units and layers. Confirm the same physical result and the same missing
values. Record any changes required outside the reader or calculation.

## What the first implementation covers

The existing `OPENINFRA` record mixes supplier fields and application data.
Opening a drawing leaves it intact. The compatibility rules below apply to
the tested workflows. They are deliberately narrower than the project model.

**Reading a drawing.** The first GIS command can run while the plugin
looks for the project location in GEODATA. Open CAD Studio shares one
temporary file per tab. Within a plugin process, readers of the same
tab take turns opening, copying and closing that view, including when
another drawing replaces the first. Each reader then processes its own
copy. If a view is unavailable, the next request tries again immediately.

**Survey observations.** Point file import uses the selected layout first.
In automatic mode the positions of recognised easting and northing headers
determine both the coordinate order and the presence of a point number.
In `N,X,Y,Z,code`, the X and Y pair identifies N as the number. In
`N,X,Z,code`, N is the northing. A blank number in a tab-separated file
still occupies its column.
Only files without a recognised header need a guess from the data rows.

[The point reader](../src/object_data.rs) recognises
a CAD point carrying a point number and numeric X and Y, or a supported
legacy survey layer. An insert with the same number is a symbol. Use current
geometry at drawing precision. An XY observation drawn at zero with no
recorded height has unknown elevation. With a blank point number, the
survey layer and the recorded X and Y identify the observation. A bare
CAD point on that layer retains its geometric zero. A measured zero is valid.
On a survey layer the importer records the source (`bron`) and X and Y even
when the number is blank. Such a point follows its drawing height when
moved to zero. An older unnumbered point with X and Y but no source
retains its recorded height at display zero.
Explicitly selected ordinary CAD points keep their coordinates.

Terrain, survey labels, sections, point files and LandXML share this
interpretation. GeoJSON, GeoPackage and IFC can carry an XY observation
without giving it a measured Z. New GeoJSON and GeoPackage drawing exports
set the optional `punt_z_optioneel` flag in their v1 metadata. A user can
then supply a measured zero or clear a height in a GIS editor. An explicit
zero supersedes even a recorded height below half a millimetre. Older v1
files still use the observation record to identify placeholder zeroes.
Native CAD tools still see the display coordinate. A legacy record
identical to a genuine survey record is
indistinguishable from it. Existing 3D-only NLCS++ export still uses the
display coordinate.

**Height references.** A LandXML reference or an explicit declaration
when importing a point file travels with the observation
and each terrain mesh in `OPENINFRA` XDATA as `oi.height.v1.datum` and
`oi.height.v1.system`. Both fields are optional. When only some inputs have
a declaration, the derived surface stores the known constraint separately
in `oi.height.v1.input.datum` and `oi.height.v1.input.system`. This prevents
subsequent calculations with a conflicting datum while leaving the surface's
own reference undeclared. An explicit correction on selected survey points
or a complete terrain keeps the first known names in `oi.height.v1.prior.datum`
and `oi.height.v1.prior.system`. They document the earlier declaration and
do not enter calculations. A new point's drawing
cross carries `oi.survey.v1.marker=cross` so window selection excludes
the arms of the symbol when building a terrain. Existing unmarked lines
keep their ordinary CAD meaning. These additions do not rewrite old
drawings. Missing evidence stays unknown, including for a drawing with
a known horizontal CRS. See [height references](civiel-uitwisseling.md#height-references)
for the selection and exchange rules.

Sewer networks keep the calculated reference on each manhole and pipe.
When GWSW supplies a fixed ground or invert level, its original declaration
also travels on the corresponding object in `oi.height.v1.fixed.datum` and
`oi.height.v1.fixed.system`. A redesign uses the current samples and any
remaining fixed values. An override has no declared reference, so removing
it can restore a fully declared result without relabelling an old drawing.
The [sewer checks](civiel-riolering.md#civ_sewer_check) compare a saved
network against the terrain and the pipes it actually crosses.

A sewer that takes all its levels from a road design has no reference of its
own: `oi.height.v1.follows=ground` says it stands in the reference of the
ground under that design.

**Library objects.** [The library reader](../src/library/infra/host.rs)
checks the version, item, instance, part and shape. A primary also needs a
valid placement, unit and quantity. Quantities use the current geometry
for measurable lengths and areas. The editor, quantities and IFC share
this interpretation. Rendered edges of a pipe remain drawing geometry
and produce no additional pipe products in IFC. After EXPLODE, a line
from an edge retains that role when its endpoints match a segment of that
numbered edge reconstructed from a primary record with the same instance
and item. A move, rotation, reflection or uniform scaling must account for
the whole axis. Each complete copy can establish its own position even
when the copies share a record, a route loops back to its start or the
segments occur out of order. An incomplete axis can
only establish the original location. Reusing an ID on another route
leaves loose lines measurable. With the same identifiers and coincident
geometry, a drawing alone cannot establish where a fragment came from.
Exploded axis fragments are ordinary CAD lines. Their length includes
the slope, whereas an intact library pipe uses its plan length.
Fragments cannot be edited as complete placements. Isolated
supplier fields such as `infra_primary` cannot turn an ordinary line into
a library placement.

The primary defines the object. A recognised layer for the same object
and element supplies the effective status and discipline. A custom layer
keeps the stored role. Regeneration preserves each part's layer, custom
attributes and other applications' records. It checks the previous geometry
and refuses ambiguous or incomplete replacements. Changing a secondary
layer alone has no authority over the primary. A final snapshot cannot
tell a rename from a move to an identically named destination.

After a CAD edit the inspector reports the measured size. If the primary
shape has changed it keeps the original parameters visible with a warning
and withholds the old connectors and boundary. Connecting to a stale
position is blocked. When only a tee's branch changes, its through ports
remain usable. Inspection, connection and regeneration match parts by
instance, catalogue item and part number. Regeneration checks the hatch
plane as well as its boundary.
Placement and update validate connections within the affected network,
so a conflicting link elsewhere leaves independent work available.
Curve comparisons use the same millimetre grid as duplicate detection.
They discard floating-point noise before rounding so that an edge exactly
halfway between grid lines rounds the same way after a rotation. Reversing
the direction of a segment preserves its shape. These comparisons cannot
establish the history of edits below that precision.

Axes, existing terrain meshes, sheets, source-specific updates and several
other workflows still depend on local naming conventions. New project data
will need a versioned namespace separate from arbitrary supplier attributes.
There is no new project file or automatic conversion.

## Identity and recovery before writing project history

Keep identity through a rename or revision. A new project started from a
copy needs independent identities and issue history. The filename, path,
handle and content hash cannot decide intent. Where it is ambiguous, ask
once when the distinction matters. Assign persistent identity when an
object is first referenced or issued. A copied object has a new identity
and may retain a reference to its origin.

Open Infra stores an object's identity in XDATA `OPENINFRA_ID` when it
draws the object, and when an IFC or GWSW export first issues it. A copy
keeps a reference to its origin in `oi.from` once it is issued. An object
read from a file that names it (a GWSW IRI, an IFC GlobalId) keeps that
name in `oi.src`, and its UUID follows from it. See
[object identity in the IFC export](civiel-uitwisseling.md#object-identity-in-the-ifc-export).

The following checks concern [Open CAD Studio v2026.49, API 46](https://github.com/HakanSeven12/OpenCADStudio/tree/b261dd3cec12fae011c9560deeac9fa09ecbc1a7).

| Evidence | Consequence |
| --- | --- |
| In a running host a file copy reopened with the same handles and XDATA. CAD COPY produced a new handle with the same fields. EXPLODE copied the original quantity fields onto both resulting lines. | Check the entity and its role before using its fields. A copied identifier alone cannot identify a unique object. |
| In the host a 10 m pressure pipe moved to a custom layer or its removal layer retained its layer and handles through a change to 12 m, undo, redo and reopening. A native move and a duplicated placement each prevented automatic replacement. | This verifies a particular replacement operation. A mixed write still needs its own recovery proof. |
| Scaling the reopened pipe by 1.5 produced 18 m in the exported quantity table and the inspector. Connecting a valve at the old end failed. Undo restored 12 m and the same valve connected at the correct coordinates. | Check both a refused connection and a successful one after recovery. |
| The [host transaction implementation](https://github.com/HakanSeven12/OpenCADStudio/blob/b261dd3cec12fae011c9560deeac9fa09ecbc1a7/src/app/plugin_host/entities.rs) handles replacements. The [import bridge](../src/bridge.rs) groups edits for undo and can leave earlier edits in place when a later request fails. | Grouping commands does not establish recovery after failure or a crash. |

Before enabling persistent project writes, demonstrate the following with
real drawings on the supported host.

- Interrupt each step that adds, replaces or deletes entities and changes
  project records. Reopen, undo and redo. Verify which complete revision
  is authoritative after each interruption. Never present a partial update
  as complete.
- Test Save As, file copy, CAD copy, paste into another drawing, WBLOCK,
  EXPLODE and a round trip through another editor. Check both object
  identities and the published IFC identifiers. IFC identifiers follow
  the object identity, not the filename. Save As and CAD copy are checked.
- Move a referenced drawing, disconnect it and restore it. Verify the
  exact accepted revision, including when a colleague created another one
  concurrently. Prove that the host exposes enough information for a
  reference before choosing reference or copy.
- Open a newer record in a previous release. Demonstrate that unsupported
  data survives editing, or keep the affected edit unavailable. Keep older
  drawings editable without a mandatory conversion.

## Repeat the drawing checks

Run the [survey](../tests/it/landxml_import.rs),
[GIS exchange](../tests/it/gis_export_roundtrip.rs),
[library](../tests/it/infra.rs) and
[section](../tests/it/doorsnede_grote_tekening.rs) scenarios together.

```sh
cargo test --locked -p open-infra --test it -- landxml_import:: gis_export_roundtrip:: infra:: doorsnede_grote_tekening::
```

The tests write and read actual files and check calculations. The separate
[host scenario](../tests/e2e/infra_objects.py) uses a temporary profile,
two layer conventions, a DWG revision, undo, redo and process restarts.
It checks the quantity report and IFC after exploding and moving pipe
edges, copying and mirroring a bend, moving a loop, rotating a pipe at
map coordinates and reusing a placement ID. It also checks the connectors
of a partially moved tee, an unrelated pipe edge copied into the shipped
catalogue and a vertically moved hatch.

In the shipped connection example, the first report must match the list
of placements. The test adds a line and makes the host's temporary folder
unavailable for one report. After restoring the folder and erasing the
line, it checks that the original report returns immediately and again
after reopening the drawing in the same tab. It then edits the two
independent networks.

The identity scenarios check IFC GlobalIds. A drawing saved under another
name keeps them, the project and site included. Two drawings with the same
file name share none. A copied pipe gets its own, and the original keeps
its own. A placed pipe stores its identity, and a fresh host reads it back.
In the shipped connection example, the first export issues the identities
of its pipes and their copy, and leaves a plain line untouched. A second
export gives the same file apart from its time. After renaming the file
and erasing the original pipe, the copy keeps its GlobalId. A sewer from before identities existed, on locked layers, gets its identities at the first export, with the layers locked again, and keeps them through a recalculation after reopening. A road exported whole, or only one of its parts, has one GlobalId, and each course made from one of its surfaces keeps its GlobalId when that surface is exported alone. An export to a destination that cannot be written, or that fails on a full disk after it opened its file, leaves the drawing unchanged and an IFC already at the destination intact, with nothing left beside it. A scenario name the runner does not know fails the run.

On Linux, point `OCS_BIN` at the matching Open CAD Studio executable and
`OCS_BUNDLED_PLUGINS_DIR` at a directory containing the unpacked GIS
plugin folder. Run it from the repository root.

```sh
python3 tests/e2e/infra_objects.py
python3 tests/e2e/infra_objects.py copied_pipe drawing_from_before_ids   # only these scenarios
```
