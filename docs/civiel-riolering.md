# Sewer design (Riolering)

The Civiel tab's group **Riolering** (Sewers) designs free-flow sewer networks for Dutch practice: manholes and pipes from a polyline, invert levels (BOB, *binnenonderkant buis*) computed from the minimum cover and slope over the ground, NLCS layers and labels, a length profile, checks, and exchange through GWSW-OroX, CSV and IFC.

The design works anywhere a TIN or a height source is available. Three parts lean on Dutch data and say so below: the GWSW import and takeover (Dutch municipal sewer data), the KLIC crossing check (Dutch cable and pipe deliveries) and the design values (Dutch guidance).

![A DWA run of six manholes along the KLIC sample in Dordrecht, with the check markers (orange: KLIC crossings of unknown depth, red: clashes)](images/riolering-plan.png)

## Commands

All commands take `KEY=value` arguments and `ID=<name>` for a JSON result in `<config>/OpenCADStudio/open-infra/api/<name>.json`. Coordinates are project coordinates (RD in the Netherlands). `CIV_SEWER_HELP` lists the arguments.

| Command | Ribbon | What it does |
|---|---|---|
| `CIV_SEWER` | Riool ontwerpen (Design sewer) | A run of manholes and pipes, from a polyline (`LIJN=<handle>` or the selection), points (`PUNTEN=x,y;x,y;…`) or picked points (the ribbon button without a selection: upstream first, Enter ends). |
| `CIV_SEWER_UPDATE` | Bijwerken (Update) | Reads the network back from the drawing, applies edits and recomputes it. |
| `CIV_SEWER_PROFILE` | Lengteprofiel (Length profile) | The length profile of a run. |
| `CIV_SEWER_CHECK` | Toetsen (Check) | Cover, slope, manhole spacing, capacity and velocity, crossings with KLIC and with other sewers. |
| `CIV_SEWER_EXPORT` | Exporteren (Export) | GWSW-OroX (`FORMAAT=GWSW`, the default for a project in the Netherlands), HydX (`FORMAAT=HYDX`) or two CSV tables (`FORMAAT=CSV`, the default for a sewer and a project elsewhere). |
| `CIV_SEWER_IMPORT <file.orox.ttl>` | GWSW-bestand (GWSW file), Dutch modules only | Reads a GWSW-OroX file and draws it the way `GIS_Q_GWSW` draws the PDOK service. |
| `CIV_SEWER_GWSW` | GWSW overnemen (Take over GWSW), Dutch modules only | Turns GWSW pipes and manholes in the drawing into an editable network. A system or a manhole size that the source leaves out stays "not given", also in the exports, until `CIV_SEWER_UPDATE` gives it. |

Quote names containing spaces, for example `CIV_SEWER_UPDATE RIOOL="GWSW HWA" STATUS=V`. Update, profile, check and export reject stray words before acting. For a stray word after `RIOOL=`, the reply gives the complete quoted command if the longer name exists or lists the available names. Write units in the form the command accepts, for example `Q=40` (L/s), `OPPERVLAK=1.25ha`, `VERHANG=4‰` and `PUT=800` (mm).

### `CIV_SEWER` arguments

| Argument | Meaning | Default |
|---|---|---|
| `STELSEL=` | `DWA` (foul), `HWA` (storm), `GWA` (combined), `ITR` (infiltration) | `DWA` |
| `DIAMETER=` | nominal size in mm: the outside diameter for plastics (PVC 315), the inside for concrete and vitrified clay (beton 300) | DWA 250, others 315 |
| `MATERIAAL=` | `beton`, `PVC`, `PP`, `PE`, `gres` | PVC up to 630, concrete above |
| `DEKKING=` | minimum cover in m, from ground level to the outside top of the pipe (the wall included) | 0.80 |
| `VERHANG=` | minimum slope: `1:250`, in per mille (`4` = 4 ‰) or as a fraction (`0,004`) | 1 : DN |
| `BOB=` | invert level at the first manhole in metres, or `AUTO`. For a design run that starts at a manhole that is already there it is not used, and the reply says so | automatic |
| `PUT=` | inner manhole size in mm: `1000` round, `800x1000` rectangular | by pipe size |
| `PUTNR=` | first manhole number with its prefix: `P101` → P101, P102 …; `DWA-008` keeps the zeros | `P<n>01` |
| `NAAM=` | network name | `Riool <n>` (`Sewer <n>`) |
| `OMKEREN=ja` | the flow runs against the polyline's direction | no |
| `MAAIVELD=` | ground source: `AUTO` (existing TIN, else AHN or the worldwide terrain), `ONTWERP` (design TIN first), `AHN` | `AUTO` |

`STATUS=` sets the NLCS drawing status. A design defaults to **N** (new work). With `STATUS=B`, the manholes and pipes of an existing sewer get `bestaand=ja` and start on **B** with their labels. The command keeps them in place and never joins existing pipes. Its levels are calculated, so they count as estimates (`≈` on the plan and in the length profile) until a measured one is given with `PUTNR=` and `BOB=`, or with `BOB=` for the start of a new existing run. The same applies to a sewer drawn at B by an earlier version. The drawing changes only when it is updated. `LABELS=nee` leaves out the labels.

A run whose last (or first) point lies in a manhole of another network joins that network: the manhole is reused, and the pipes that were there keep their inverts unless the new run arrives lower than they start. This is how a network taken over from GWSW is extended.

### `CIV_SEWER_UPDATE`

Without arguments it picks up what was changed in the drawing:
- a manhole moved (its circle), or a pipe end dragged: the manhole follows. An existing manhole stays when the end of a design pipe was dragged: the pipe goes back to it, and the reply says so;
- a pipe copied to another place while the original is still there, or a manhole number that is there twice: the sewer is not updated, and the reply names the copy. Erase it and draw the new run with `CIV_SEWER`;
- When you erase a manhole with one incoming and one outgoing design pipe, the update joins the pipes only if their statuses match. Otherwise the manhole comes back and both pipes keep their status. Existing pipes are never joined. A manhole beside one comes back with the status its number label still shows; without that label it comes back as existing when all its pipes are, and otherwise as new work, and the reply says so. The number label also holds the system, the size, the measured ground level and the GWSW id with the name and network of the source, so the manhole gets those back. In a drawing of an earlier version, or without the label, it has no size ("size not given", until you give it with `PUT=`), its ground level is read from the terrain (`MAAIVELD=` gives it the measured one again) and it gets a new GWSW id; the reply says so;
- a pipe deleted: the network loses it;
- a bend added to a pipe, moved or taken out: the pipe keeps the line you drew, its length, slope and cover count along that line, and the reply names it with its old and new length. When one of its manholes moves, the end goes along, the bends stay where they are and the reply names the pipe, also when that turns it by more than 45° there. When the pipe is moved or turned with both its manholes, the bends go along, also when the pipe itself stayed behind on a locked layer, and also when one of the two was then moved a little further: the reply names that pipe. A turn by less than about 2° (5° for a pipe of 5 m) about one of its own manholes looks the same as one manhole moved sideways: then the neighbouring manholes decide, and without them the bends stay;
- edited object data on a pipe or manhole (diameter, material, levels).

A sewer of existing manholes and pipes only is not updated. The reply names it, those changed in the drawing first, also when only a pipe was erased and its labels are still there; select it or give `RIOOL=<name>` to update it all the same.

When a selected line or a route given with `PUNTEN=` repeats a connection in the same system and status, `CIV_SEWER` leaves the network unchanged. If you extended the line, the reply gives a command for each missing stretch, starting or ending at a shared manhole. An existing sewer and its replacement can share a route. Another system can use the same trench, and a branch can share a manhole.

For a temporary pipe or one marked for removal, retain `STATUS=T` or `STATUS=V` in the suggested route update. This selects only the matching pipes. For a repeated design, the reply gives one command such as `CIV_SEWER_UPDATE RIOOL="Sewer 1" TRAJECT=DWA:1;2;3 DIAMETER=315`. This changes the two DWA design pipes between manholes 1, 2 and 3. Only the named design pipes receive the requested properties. The network calculation can also change automatic inverts on other branches or systems that share a manhole. The reply lists the old and new inverts at both ends of every pipe on the route that moves and of up to 20 others, and counts the rest. Existing pipes keep their measured inverts. The numbers in `TRAJECT=` are manhole names. The command checks every connection before applying any changes. The reply lists any supplied values that the update leaves out, including manhole edits and reversal of the route.

Edits by argument (`RIOOL=<name>` when the drawing holds several networks):
- one manhole, `PUTNR=P103`: `BOB=` (fixed invert of the pipe that starts there, `AUTO` frees it; refused at a manhole where no gravity pipe starts, unless an existing pipe with an estimated or unknown invert ends there), `MAAIVELD=` (fixed ground level, `AUTO` frees it), `PUT=` (size);
- one pipe, `LEIDING=P103-P104` (a sequence number such as `LEIDING=4` takes precedence over a manhole with the same number): `DIAMETER=`, `MATERIAAL=`, `VERHANG=`, `DEKKING=`, `STELSEL=`;
- When you give `PUTNR=` with `DIAMETER=`, `MATERIAAL=`, `VERHANG=` or `DEKKING=`, also select a pipe with `LEIDING=`. For example, `CIV_SEWER_UPDATE RIOOL=West PUTNR=P102 PUT=1000 LEIDING=2 DIAMETER=315` changes the size of P102 and the diameter of pipe 2. With only a manhole number, the reply lists the connected pipes and gives a command for each. Changing these pipe properties turns an existing pipe into a design pipe. With only a pipe number, `BOB=` and `MAAIVELD=` require a manhole number. Set any pipe-wide `STATUS=`, `STELSEL=` or `PUT=` separately with `LEIDING=` alone. In either case the entire update is refused until the selection is complete.
- With `LEIDING=1 PUT=1000`, only design manholes at the ends of pipe 1 get the new size. The reply counts skipped manholes at those ends only. Use `PUTNR=` to change one manhole.
- With `LEIDING=1 STELSEL=HWA`, only the manholes at the ends of pipe 1 can follow it to HWA. A design manhole keeps its system and layer if another pipe there still carries a different system. An existing manhole keeps any system recorded in the source. Pipes and manholes marked for removal do not take part. The reply names the manholes that changed. Use `PUTNR=` to set a manhole's system explicitly.
- one design run, `RIOOL=<name> TRAJECT=DWA:P101;P102;P103`, with `DIAMETER=`, `MATERIAAL=`, `VERHANG=` or `DEKKING=`
- Without `PUTNR=`, `LEIDING=`, `TRAJECT=` or `INVOEGEN=`, pipe properties apply to design pipes and `PUT=` to design manholes. The update skips existing objects and those marked for removal, even if they started as designs. The reply counts each skipped object once. Use `LEIDING=<number>` or `PUTNR=<name>` to edit one explicitly.
- an existing pipe that gets another property or another `BOB=` becomes a design pipe, and the answer names it with its measured inverts. After `BOB=` the other end keeps the level it had, measured or estimated, or the level at which it meets an existing pipe, when the pipe still falls towards it, also after a next `BOB=`; otherwise the pipe is laid by the design rules. A design pipe that starts at the same manhole is laid from the new level too, also with `LEIDING=`, and the answer names it;
- an estimated or unknown invert of an existing pipe is replaced by `BOB=` and the pipe stays existing. It counts as measured when only one pipe can be meant: the one that starts at the manhole, or the only one that ends there when none starts. Where more pipes can be meant they get the level as an estimate, and the reply names them. `PUTNR=` with `LEIDING=` says at which pipe it was measured; the others then stay as they are;
- `INVOEGEN=x,y` splits the nearest pipe and inserts a new manhole. When several pipes are equally close, choose one by number with `LEIDING=`. The point must lie along the selected pipe. Use `PUTNR=` to give the new manhole an unused number and `PUT=` to set its size. Both parts of an existing pipe stay existing and keep the measured inverts at their outer ends. By default the invert at the new manhole is estimated between them.
- With `INVOEGEN=`, `BOB=` and `MAAIVELD=` set the invert and ground level at the new manhole. For a pipe marked for removal, insert without `BOB=` first. Then give `PUTNR=` for the new manhole and `LEIDING=` for the outgoing part, for example `CIV_SEWER_UPDATE RIOOL=West PUTNR=Extra LEIDING=Extra-P103 BOB=1.55`.
- To change the diameter, material, slope, cover or system, insert the manhole first. Then give a separate update with `LEIDING=` for each part you want to change. The command refuses pipe properties and `STATUS=` during insertion.
- Mark a pipe for removal with `CIV_SEWER_UPDATE RIOOL=West LEIDING=P101-P102 STATUS=V`. Its labels and flow arrow follow it. Its manholes and the next pipe retain their status. The existing pipe stays in place and keeps its measured inverts. When its replacement starts at the same manhole, setting the invert with `PUTNR=` and `BOB=` changes the replacement and keeps the inverts of the pipe marked for removal, even if it was drawn as a design. To edit that pipe explicitly, include its sequence number with `LEIDING=`. Run `CIV_SEWER_UPDATE RIOOL=West LEIDING=P101-P102 STATUS=B` to keep that existing pipe, or undo the change in one step.
- Use `PUTNR=P102 STATUS=V` for one manhole and its labels. To change the whole sewer, give `RIOOL=West STATUS=V` without a pipe or manhole. Use a single selector for a status change. If a pipe name matches several pipes, the command leaves all of them unchanged and lists the choices with their sequence numbers and statuses. Use one of those numbers for any edit, including diameter and invert changes. That number stays with the pipe when its status changes or an earlier pipe is erased, including after saving and reopening. The command refuses a change that would give two pipes in the same system between the same manholes the same status.
- Omit `STATUS=` to retain each drawing status. Omit `LABELS=` to keep the current label setting. With `TRAJECT=`, `STATUS=T` or `STATUS=V` only selects which design pipes to update. Existing pipes marked for removal remain protected.
- `STATUS=B` makes the design pipes and manholes existing. `STATUS=N` makes what became existing through `STATUS=B` a design again (`bestaand_door_status=ja`); pipes taken over from a source or with a measured invert stay existing. With more than one sewer in the drawing both need a name or a selection;
- `REFERENTIE=AUTO|ONTWERP|AHN`: the ground source. A sewer that is already in the drawing keeps the source it was laid on, also when the centre of the project lies on the other side of the border; `REFERENTIE=AUTO` and `REFERENTIE=AHN` choose anew. `REFERENTIE=ONTWERP` adds the design and keeps the source where there is no design, unless the sewer was set to AHN. When the ground becomes another one the reply names both. When the height source cannot be read, no other source takes its place. A length profile is then not drawn, and a sewer is not updated when the ground is unknown at a manhole, along a design pipe or along a length profile that would be redrawn; the check goes on without that ground and says so.

A pipe marked for removal no longer sets the invert of the next pipe. If no other pipe feeds that manhole, the downstream pipe retains its drawn levels until it is laid again. If you draw a replacement first and then mark the old pipe for removal, the next design pipe can rise to the replacement’s level. The reply lists any such move.

In an older drawing, a design pipe can still start at the level set by a pipe marked for removal. A plain `CIV_SEWER_UPDATE` keeps the drawn levels. If the active supply and the ground allow a higher start, the reply gives commands to recalculate by pipe number. The preview shows both ends of each pipe that would move by more than 2 mm after all those commands. A steeper pipe can start higher and end lower, so check the downstream levels too. To keep the low starts instead, run the first group of commands, one per pipe. Each selects both the pipe and its starting manhole, for example `CIV_SEWER_UPDATE RIOOL=West LEIDING=5 PUTNR=P102 BOB=0.7605`. This preserves existing pipes at the junction. The fixed invert belongs to the manhole, so it also sets the starts of other design gravity pipes there. The reply warns when their levels would change.

A pipe is laid again only when the update reaches it: it is named, one of its properties changes, the fixed invert of the manhole it starts at changes, its length changes, the ground under it differs from the ground it was laid on, or the pipe it takes its level from arrives at another level. Every other pipe keeps its inverts, also in a drawing made with an earlier version. The reply lists the selected pipes whose saved inverts change and up to 20 others. For the remaining pipes it gives the count and the smallest and largest signed level changes. It gives the pipe number, both manholes and the old and new levels at each end. The data in `bob_verschoven` lists every changed pipe, with `volgnummer` identifying the pipe even when several run between the same manholes. `LEIDING=P101-P102` without anything else lays that pipe again by the current rules. `PUTNR=` and `LEIDING=` always apply to one sewer.

Another `STAP=` than the pipe was laid with is not other ground: the ground is compared at the places where the cover was taken when the pipe was laid (`dekking_gelegd`: the cover at both ends, the least cover and the number of parts; it changes only when the pipe is laid again, while `dekking_berekend` is the cover in the ground of the last update). A pipe that is kept while the ground now leaves less than its required cover, for instance over a dip between those places, is named in the reply and by `CIV_PROFILES_UPDATE CONTROLE` with both numbers; `LEIDING=` lays it again. A sewer of v2026.52.0 or earlier does not hold the number of parts; it is compared at the default step and at the `STAP=` of the update. If it was laid with another step, give that same `STAP=` at every update, else its pipes can move on uneven ground; the reply lists them. That holds until a pipe is laid again.

When one of several sewers refuses the change, none is redrawn; a sewer whose ground cannot be read is passed over with a note. Each network is redrawn, its length profile is redrawn in its place, and old check markers are removed (run the check again). The update is one undo step.

### Ground levels and their reference

Every update samples the current terrain at the current manhole positions. Moving a manhole outside a survey removes the sample from its old location. If nearby terrain supplies an estimate, the plan and profile mark the value with `≈`. The update reports the sampling distance in metres. The drawing keeps that distance in `maaiveld_schatting_m` and the API returns it on the manhole. A level fixed with `MAAIVELD=` stays fixed until you choose `AUTO`.

Where the terrain in the drawing has no height, AHN or the worldwide terrain fills the gap. It does so only when its reference agrees with the terrain this network actually lies on. A survey with a local zero elsewhere in the drawing does not stop it. A survey with a local zero under the network does, and the result says so. A length profile decides this for the run it draws, together with the levels the network was calculated with. Where that rules out AHN, the ground line has a gap.

The network inherits its height reference from the levels used in the design. Replacing the terrain allows a fully calculated network to be recalculated on a new basis. Existing fixed levels still constrain the calculation. A manually entered value carries no declaration of its own. If only some heights have a declared reference, the command warns and retains that information for later checks. Conflicting declarations stop the calculation. The software does not convert levels between vertical datums.

### `CIV_SEWER_PROFILE`

`RIOOL=`, `VAN=` and `NAAR=` (manhole numbers; default: the longest run through the network), `PLAATS=x,y` (lower-left corner of the graph). Without `PLAATS=` the profile goes in the row of views below the project, or where the network's previous profile was. `STAP=` (ground sample distance) and `OVERHOGING=` (vertical exaggeration, default 10) are the general settings.

The reply names pipes marked for removal that the profile shows or leaves out. Use `VAN=` and `NAAR=` to choose another route.

![Length profile of the DWA run](images/riolering-profiel.png)

The profile draws, after the alignment's length profile:
- the ground line (`GW-MAAIVELD`), broken where the source has no height;
- each pipe as a double line, invert and inside crown, on its pipe layer;
- each manhole as a shaft at its true width, from its bottom to the ground;
- a height grid in metres;
- a band (`AL-PROFIELBALK`) with the manhole numbers, ground levels, BOB in and out (two values where they differ), distance, length and slope, size and material.

### `CIV_SEWER_CHECK`

The check leaves out pipes marked for removal (`STATUS=V`) and manholes connected only to those pipes. If the symbol at a junction was erased, the check keeps the junction where the pipes meet, even when a branch is marked for removal. Where remaining pipes meet at a manhole marked for removal, the check assumes flow through it and warns about the conflicting status. Use `CIV_SEWER_UPDATE RIOOL=West PUTNR=P102 STATUS=N` for a new manhole or `STATUS=B` for an existing one. The reply names the exclusions and the JSON lists them under `te_verwijderen`. The check looks within the named network for a route that rejoins the old run downstream. A combined sewer needs routes for both foul water and stormwater. If either route discharges elsewhere, verify the outlet separately. If the check cannot trace all the water back to the run, downstream flows may be too low. This includes a side sewer that loses its outlet when the replacement bypasses its manhole. The check warns about this and about sewers where no pipes remain.

Check crossings with KLIC utilities and other pipes separately for pipes marked for removal. They may still be in the ground during construction.

The check uses the saved pipe levels. It flags estimated manhole levels and places a marker at the first missing sample on each pipe with gaps in its ground coverage. Minimum cover uses the available samples. The CSV and JSON reports state how many samples were missing. A profile or check stops if the saved levels conflict with the ground it actually samples. The previous report, markers and profile stay in place.

`RIOOL=` (default: all networks), and the design flow:
- `Q=` in l/s at the outlet; or
- `OPPERVLAK=` (connected paved area, m², or ha with `ha`) × `REGEN=` (l/s/ha, default 60); and/or
- `INWONERS=` × 12 l/h (dry weather peak).

The flow is spread over the pipes in proportion to the pipe length upstream of each pipe. A pressure or vacuum main lets through what comes from above, also when an overflow leaves the same pump pit, and adds no length of its own. Water runs on into a pipe of the same system or one that receives it: a combined sewer receives foul and storm water, an infiltration sewer storm water, and foul and storm water never mix. Every pipe above counts once, also where branches come together again. Where a sewer splits, each branch is checked on all that comes from above, because how the water divides there is not known; the answer names the manholes. Systems that run into each other in a network share the flow over their outlets; a system that stands apart gets the whole flow, as a network of its own would. Pipes of two systems that cross are checked like pipes of two networks. Other arguments: `PUTAFSTAND=` (maximum spacing), `VRIJ=` (clearance), `RUWHEID=` (wall roughness in mm for every pipe).

What it checks:

| Check | Severity | How |
|---|---|---|
| Cover | error | ground minus the outside top of the pipe, along the whole pipe, against the pipe's minimum |
| Slope | error | flatter than the pipe's minimum, or adverse. Not for a pressure or vacuum main, which may rise and gets no full-pipe velocity or capacity either. |
| Manhole spacing | error | pipe longer than the maximum |
| Capacity | error | design flow above the full-pipe capacity (Prandtl-Colebrook). A rectangular pipe and an egg-shaped one of 2:3 are calculated with their own area and wetted perimeter. Any other shape gets a warning that its velocity and capacity have not been checked. A pipe taken over from GWSW whose system is not given, and one that does not flow by gravity, gets a warning that its design flow has not been checked. |
| Velocity | warning | full-pipe velocity below 0.6 m/s (self-cleansing) or above 4 m/s (3 m/s for concrete) |
| KLIC | error or warning | a plan crossing with a cable or pipe of a KLIC delivery (object data `bron=KLIC`, or an NLCS `KL` layer). With a known level the vertical clearance is checked (error below 0.20 m); without one, a warning with the sewer's invert at the crossing. A cable or pipe above the sewer needs its `diameter` too (`110 mm`, `11 cm`, `110 PVC`); if it is missing or cannot be used, the crossing is a warning instead of passing. |
| Other sewers | error or warning | a plan crossing with a pipe of another network or an imported GWSW pipe with its BOB. Error below 0.15 m clearance, outside to outside. A GWSW pipe clipped at the edge of the import area gives a warning: its inverts are those at its manholes, not where it was clipped. |

If the crossing utility uses a different vertical datum, the check marks
that crossing in orange and names both references in the CSV. The API
returns `null` for `vrije_ruimte` and `ok`. Cover, slope, capacity and
other crossings remain available. A conflict between the saved sewer and
the current ground affects the whole comparison. In that case the existing
report and markers stay in place until the ground or design is corrected.

KLIC is Dutch data. A KLIC delivery (IMKL 2.0) rarely carries depths, and `GIS_KLIC_IMPORT` draws it in plan, so most crossings come out as warnings. A level is taken from a 3D line (a vertex off zero) or from object data `diepte`, `diepte_m`, `diepteTovMaaiveld`, `dekking` (below ground) or `diepte_nap`, `hoogte_nap` (absolute). The same check works on any cable or pipe on an NLCS `KL` layer, Dutch or not.

Results:
- markers in the drawing: a circle with a short text on `OI-RIOOLTOETS` (errors, red) or `OI-RIOOLTOETS-LET-OP` (warnings, orange), with the finding as object data;
- a CSV report beside the drawing, `riooltoets_<name>.csv`;
- with `ID=`, the JSON: findings, the hydraulics per pipe (inner diameter, roughness, slope, full-pipe velocity and capacity, design flow, filling ratio, smallest cover) and every crossing with its clearance.

### `CIV_SEWER_EXPORT`

`RIOOL=` (default: all networks), `FORMAAT=GWSW|HYDX|CSV`, `PAD=` (default beside the drawing).

The Dutch GWSW and HydX exports expect NAP. A conflicting declared reference stops the export before any files are written. A drawing with undeclared heights remains usable with a warning to check those levels. These exports transform horizontal coordinates to RD (EPSG:28992) when a project CRS is available. A sewer that lies outside the Netherlands is refused, as RD has no meaning there; `FORMAAT=CSV` gives its coordinates in the CRS of the project.

- **GWSW-OroX** (`<name>.orox.ttl`): RDF Turtle on the GWSW ontology of Stichting RIONED, version **1.7** (namespace `http://data.gwsw.nl/1.7/totaal/`), after the official example dataset `GwswDataset__Voorbeeldstelsel_v1.7.orox.ttl` and the handbook *GWSW.orox Opbouw dataset* (apps.gwsw.nl/doc). It holds:
  - one `Vuilwaterstelsel` / `Hemelwaterstelsel` / `GemengdStelsel` / `Infiltratiestelsel` per network and system, with its `rdfs:label`;
  - each manhole as `gwsw:Inspectieput` with `BreedtePut`, `LengtePut`, `DiameterPut` (round), `HoogtePut` (ground to bottom, when 0.5–4 m), `VormPut`, a `Putorientatie` with its `Punt` (GML, RD) and a `Maaiveldorientatie` with the `Maaiveldhoogte`;
  - each pipe as `gwsw:Vuilwaterriool` / `Hemelwaterriool` / `GemengdRiool` / `Infiltratieriool` with `BreedteLeiding` and `HoogteLeiding` (the nominal size), `VormLeiding Rond`, `MateriaalLeiding` (`Beton`, `PVC`, `PE`, `Polypropyleen`, `Gres`), `LengteLeiding`, and a `Leidingorientatie` with its `Lijn` and its `BeginpuntLeiding` / `EindpuntLeiding`, which connect to the manholes' orientations and carry `BobBeginpuntLeiding` / `BobEindpuntLeiding`;
  - on every manhole and pipe its `StatusFunctioneren`: `InOntwerp` for a design, `InGebruik` for an existing object;
  - for design pipes also `Inwinning` → `WijzeVanInwinning Plan_Ontwerp` on both BOBs, and `Schatting` on each BOB of an existing pipe that was estimated (`bob_van_geschat`, `bob_naar_geschat`);
  - objects belong to their system through `gwsw:isPartOf`.
  The export omits both `Maaiveldhoogte` and the derived `HoogtePut` where the ground level is an estimate, and at an existing manhole whose level comes from the terrain, until `MAAIVELD=` gives it (`maaiveld_vervangen=ja`). `HoogtePut` is also left out where the lowest invert is an estimate.

  **Subjects.** Every subject comes from the identity of what it describes, never from its place in the file or the file's name: a manhole or pipe is `<urn:uuid:…>` with its `oi.id` (the UUID behind its IFC GlobalId, so the GWSW subject and the GlobalId name the same object); its parts (orientation, `Punt`, `Lijn`, pipe ends, levels, values, status) are `urn:uuid:` UUIDs derived from the object's UUID and the part's class; a network is `urn:uuid:` derived from the drawing's UUID and the network's name and system. An object read from another party's GWSW keeps the IRI that file gave it, and so does its network, each object its own: two networks of one system in one CIV_SEWER network stay two. A network that has only a label (a PDOK `stelsel`, a blank node) is `urn:uuid:` derived from the drawing's UUID and that label with its delivery. A network's GWSW class comes from its own pipes, else its manholes. The first export that needs the drawing's UUID issues it and asks to save the drawing, since the network subjects depend on it: Open Infra does not rename another party's objects. The parts of such an object get Open Infra's own subjects. A copy made in the drawing is another object and gets its own subject. An export issues the identities it uses (like `CIV_IFC`), so a second export after a change differs from the first only in what changed: after a larger diameter, the triples of that pipe and the levels it moves.

  An OroX file written before this version named its subjects by position (`:Inspectieput_1`) under a namespace from the file name (`http://sparql.gwsw.nl/bim/<file>#`). Those IRIs are not linked to the drawing's objects: read back, such a file counts as another party's file, its objects keep those IRIs from then on, and the drawing they were exported from does not know them. Export again from that drawing to get subjects that follow its objects.
- **GWSW-HydX** writes a directory of tables. It leaves `MVD_NIV` empty in the same cases. `STA_OBJ` says `ACT` for an existing object and `ONT` for a design (GWSW `StatusObjectColl`). An estimated invert, or an estimated `KNP_BOK`, is named in `ALG_TOE`. HydX has no type or system for a pressure main, a vacuum main or a drain, and none for the kind of pipe a source gave (a culvert, an overflow pipe): `ALG_TOE` names kind and system then, and the reply names the pressure and vacuum mains, which `VRB_TYP` can only call a closed pipe (`GSL`). HydX has no place for a persistent id: `UNI_IDE` is the file's own row number, ten characters at most, made from the names.
- **CSV** writes `<name>_putten.csv` (manhole, system, X, Y, ground level, size, lowest BOB, depth) and `<name>_leidingen.csv` (pipe, from, to, system, material, nominal, inner diameter, wall, length, BOB from and to, slope, smallest cover, the design rules, and whether each invert is an estimate). X and Y are in RD, or in the project CRS for a sewer outside the Netherlands; the column names say which. Both tables use semicolons and a decimal comma. The added height reference column stays empty when no common reference is known for that network. The manhole table gives the distance in metres to the ground used for an estimated ground level (blank when no estimate was used), whether the ground level comes from the terrain, and whether the lowest invert is an estimate.

The estimate distance runs to the ground sample itself, even when another
manhole depends on the same sample. Estimates supply no evidence of pipe
cover. The pipe table keeps the smallest calculated cover separate from
the required cover. A blank calculated value means there was no usable
sample or an older drawing did not store the result. Run `CIV_SEWER_UPDATE`
with the relevant terrain available to recalculate it.

The IFC property `OpenInfra_Sewer.GroundEstimateDistanceMetres` carries the same distance. The IFC file can only declare a single vertical datum when the exported heights agree.

**Reading back.** `CIV_SEWER_IMPORT` reads an OroX file of any GWSW version (1.5, 1.6, 1.7) into the properties of the PDOK GWSW service (`beheerleiding`, `beheerput`: `naam`, `type`, `stelseltype`, `beginpunt`, `eindpunt`, `bob_beginpunt_leiding`, `bob_eindpunt_leiding`, `breedte_leiding`, `materiaal_leiding`, `maaiveldhoogte`, `breedte_put` …), and draws them through the same function as `GIS_Q_GWSW`. A file exported by `CIV_SEWER_EXPORT` comes back on the same NLCS objects, with its levels. Besides those properties it keeps:
- the subject IRI of each manhole and pipe as the id its file gave it (`oi.src`, next to `oi.id` in the identity record, see [project-model.md](project-model.md)). The object's UUID comes from that IRI: the UUID itself for a `urn:uuid:` IRI, so a file exported by Open Infra brings back the identity and GlobalId each object had; one derived from the IRI otherwise, the same in any drawing. A relative IRI counts against the file's `@base` / `BASE`; without one it names nothing outside its file, so the object gets a new identity. A PDOK GWSW object (`GIS_Q_GWSW`) keeps its `uri` the same way, taken within its `dataset`, since PDOK's `uri` is unique only there;
- for a pipe, the identities of the manholes at its ends (`beginpunt_id`, `eindpunt_id`), from the IRIs the file connects it to or PDOK's `uri_b` / `uri_e`;
- the IRI of its network (`stelsel_uri`), and what the file states: `status_functioneren`, for a pipe `wijze_van_inwinning` and per end `wijze_inwinning_bob_begin` / `wijze_inwinning_bob_eind`, and the conclusion `ontwerp=ja|nee`.

Design or existing, in this order, whether or not levels are given: the object's own `StatusFunctioneren` (`InOntwerp` and `InAanleg` are design, `InGebruik` and `BuitenGebruik` existing); for a pipe without one, how its BOBs were obtained (`Plan_Ontwerp` is design, any other way is measured, so existing); a manhole without one follows its pipes (design when every pipe that states it is design, existing when one is existing). Design is drawn at status **N**, whatever `STATUS=` says; the rest at the status asked for (B). An object that states nothing is existing, and the result says how many (`status_onbekend` in the JSON).

An object whose identity is in the drawing already is not drawn again, so two objects never share one identity. The one exception is the source line of a pipe that was taken over straight while the source has bends: it stays beside that pipe until `CIV_SEWER_GWSW` has put the bends in (`zonder_hun_bochten` in the JSON counts them). An object without an IRI gets its identity from its network, type, name and place in the file, so it is recognised too when the file is read again. Reading the same file twice adds nothing the second time and says so (an error when nothing is new, else the count, `al_aanwezig` in the JSON); the same holds for an object taken over meanwhile, and for the overlap of two `GIS_Q_GWSW` areas. Only an object's drawn geometry counts: a manhole whose symbol was erased is drawn again, and the label left behind is kept, not doubled. Manholes and gullies are drawn with the symbol that the NLCS-GWSW mapping gives their type, at the scale of the drawing. A manhole or gully that an earlier version drew as a circle gets its symbol when it is read again, unless it was changed. Two municipal datasets sometimes hold the same object (same type, name and place): it is drawn once, from the dataset that says the most about it. A pipe cut off at the project boundary is marked with the line it was cut to (`afgeknipt`: its vertices, bulges, widths, elevation and object data). It is completed when a larger area or the file brings more of it and the drawn line is still that line (`aangevuld` in the JSON): the cut piece is replaced by the longer one, with the same identity. A pipe whose line was changed, moved to another layer or taken over meanwhile, or that was drawn without that mark, is left as it is, and the result says how many (`niet_aangevuld`). To read a file again, erase its objects or undo the earlier import first. Comparing a new delivery of the same objects with what is in the drawing is not done here.

**IFC.** The IFC 4.3 export (`CIV_IFC`) writes each pipe as an `IfcPipeSegment` with a hollow tube (`IfcSweptDiskSolid`) at its real height (the axis at BOB + half the inner diameter) and each round manhole as an `IfcDistributionChamberElement` (MANHOLE) with a shaft from its bottom to the ground. A GWSW pipe clipped at the edge of the import area gets no tube: its inverts are those at its manholes and the height where it was clipped is not known. The reply counts those pipes. The property set `OpenInfra_Sewer` carries `InvertLevelStart`, `InvertLevelEnd`, `NominalDiameter`, `InnerDiameter`, `WallThickness`, `Material`, `Length`, `Slope`, `System`, `FromManhole`, `ToManhole`, and for manholes `ManholeNumber`, `GroundLevel`, `BottomLevel`, `Depth`, `ManholeSize`; an estimated level has `InvertLevelStartEstimated`, `InvertLevelEndEstimated` or `BottomLevelEstimated` beside it; all object data also goes along in `OpenInfra_ObjectData`. Imported GWSW pipes and manholes with their levels get the same bodies. Labels are annotations; the flow arrows are symbols.

### `CIV_SEWER_GWSW` (Dutch data)

Takes the GWSW pipes and manholes in the drawing (the selected ones, else all), drawn by `GIS_Q_GWSW` or `CIV_SEWER_IMPORT`, over as CIV_SEWER networks, one per system and source network (the network's IRI, else the delivery and `stelsel`), so two networks of one system stay two (`NAAM=` names them). Networks that share a manhole are one CIV_SEWER network, as a new run ending in another network's manhole joins it: the manhole is drawn once and each object keeps the network its file gave it in the export. A manhole number that is in that CIV_SEWER network already gets a suffix (`_2` …, reported); while it keeps that name, the GWSW export gives it the number its file gave it (`bron_naam`):
- a pipe ends in the manhole its file identifies (`beginpunt_id` / `eindpunt_id`). Where the file gives no identity, a manhole with another number is out, and of the number (`beginpunt` / `eindpunt`), the place (within a metre, and counted double where the pipe ends exactly on the manhole) and the source network more must agree than differ. Two manholes with that number that fit equally well stop the takeover before anything changes. Where none fits, the pipe gets a new node; a new node is shared by the pipes that name the same manhole identity, or the same number in the same source network, or end in the same point of it, and those pipes become one network. Circles on the same point with the same number and network, not given different identities by the file, are one manhole: the one taken over before is kept and the others are replaced;
- a manhole taken over before counts too, so a street can be taken over today and the next one later: a pipe that ends in it joins that network, which keeps its name and its choice of ground levels. Its length profile is drawn again at the same place and vertical scale (`OVERHOGING=` changes the scale); when its run is gone, it shows the longest run and the command says so;
- a pipe runs as it does in the source, with its bends, and its length is the length of that line. The reply counts the pipes with bends. When the source states another length (more than 1 % or 0.5 m), the line counts and the reply gives both;
- a pipe that an earlier version took over straight gets its bends when you read the source again and take it over again: reading draws the source line beside it, and `CIV_SEWER_GWSW` puts its bends in the pipe that is there. Everything else you changed on that pipe stays. Length and slope change, so run `CIV_SEWER_CHECK` again. A pipe that has bends already, or joins other manholes now, stays as it is, and the reply names it. So does a pipe that runs through a manhole you inserted: the parts stay and the whole pipe does not come back beside them. Parts that are still straight, because an earlier version took the pipe over, do not get the bends: the reply names them with both lengths and says how to bring the bends back. The parts record which source pipe they stand for, so a second pipe between the same two manholes does come in. Parts made by an earlier version do not record it: when the source has more than one pipe between those manholes, none of them is taken over, their source lines stay in the drawing and the reply names them. When you erased one half, the whole pipe is not drawn over the other half, and the reply names what is there;
- a pipe the import area cut off is skipped and reported: enlarge the area and import again to get the whole pipe;
- a manhole keeps the system its file gave it, and so its layer; a manhole whose file names no system (PDOK) takes the system of its pipe;
- a pipe that rises from begin to end is turned, so pipes point downstream. It keeps the direction of the source where the water from above would have no way out otherwise, as with a settled pipe: the check then reports its adverse slope. A pipe whose end lies above the top of its start is never taken for a settled one and is turned. When a later part of the sewer is taken over, the existing pipes that rise are judged again with it. The answer names both kinds. A turned pipe stays recorded (`omgedraaid=ja`) and the check names it. A pressure or vacuum main always keeps the direction of the source;
- a pipe that is not round keeps its shape, width and height (`vorm`, `diameter`, `hoogte_leiding`), on the plan, in the check and in the exports;
- each object stays what the import read (`ontwerp`): an existing one keeps its measured BOB and ground level (`bestaand=ja`, status B), never recomputed; an existing pipe without BOB stays existing and its BOB stays unknown (`?` on the plan, empty in the exports), and the message says how many there are;
- an existing pipe with one BOB keeps it, and the other end stays unknown; a design pipe gets what is missing calculated by the design rules;
- design pipes without a BOB get one by the design rules (reported);
- every manhole and pipe keeps its identity (`oi.id`, with the IRI its file gave it) and so its IFC GlobalId, and its network (`stelsel_uri`: the network's IRI, or `[delivery] label` for a network without one): a design exported as GWSW, read into another drawing and taken over, gives the same GlobalIds in `CIV_IFC` and the same subjects in the next GWSW export;
- the GWSW entities and their manhole labels are replaced.

To see what a GWSW file that came back changed before taking it over, compare it with the drawing: `CIV_COMPARE MET=<file>.ttl` ([civiel-uitwisseling.md](civiel-uitwisseling.md#comparing-with-another-version)).

A new run that ends in one of these manholes joins the network. It is computed from its own ground and rules, and warned when it arrives below the invert of the existing outgoing pipe. A design taken over is a design like any other: joining it, or `CIV_SEWER_UPDATE`, lays a pipe again by the design rules when the change reaches it, and otherwise keeps the levels the file gave.

## How the invert levels are computed

The network is a graph of manholes and pipes pointing downstream. The design pipes are computed in flow order (each after the pipes that flow into its upstream manhole); existing pipes, and pressure and vacuum mains with both levels, keep their levels. For each pipe:

1. The ground is sampled every `STAP=` m (default 1 m) along the pipe, and at both manholes. A manhole where the source has no height takes the mean ground in a ring of 0.5–3 m around it, else the nearest sample along its pipes (reported as an estimate).
2. The highest allowed start is the lowest of:
   - the ground at the upstream manhole minus the minimum cover minus the pipe's height (inner diameter plus one wall);
   - the BOB of each pipe flowing in, lowered by the difference in inner diameter when this pipe is larger (crown on crown);
   - a fixed BOB at the manhole (`BOB=`), which overrides and is warned about when it is too shallow or above an incoming pipe.

   When an existing pipe flows in without a known BOB, the result names the pipe and the manhole: whether the water can flow on is then not checked.
3. The pipe is laid with the least digging: the start and the slope for which the pipe lies closest to its minimum cover over its whole length, never above it at any sample, never above the highest allowed start and never flatter than the minimum slope. Depth counts squared, as a deeper trench is also wider. So where the ground falls steeply the pipe follows it at minimum cover; one low point close to the upstream manhole lowers the start, instead of making the whole pipe steep; and a small change in the ground gives a small change in the levels. With a fixed BOB the start stays where it is. The slope is then the smallest one that keeps the minimum cover at every sample, but it never takes the end below the level it would have without `BOB=`, unless the minimum slope alone does. Cover that is still missing is reported.
4. The end level follows from the slope and the length.

A loop of design pipes is refused.

## Layers, labels and object data

The layers are those the GWSW import (`src/gis/gwsw.rs`) chooses, from the system, material and size, at the drawing status (B for an existing object):

| What | NLCS object (element) | Example |
|---|---|---|
| Pipe | `<SYS>_RIOOLLEIDING_<MAT>_<DN>` (G), else `…_<MAT>`, else `<SYS>_RIOOLLEIDING` | `N-WE-RI-DWA_RIOOLLEIDING_PVC_250-G` |
| Manhole, true size | `<SYS>_RIOOLPUT_INSPECTIEPUT` (G) | `N-WE-RI-DWA_RIOOLPUT_INSPECTIEPUT-G` |
| Manhole number | `<SYS>_PUTNUMMER` (T) | `P101` |
| Ground level | `<SYS>_PUTDEKSELNIVEAU` (T) | `mv +2,89` |
| BOB at both pipe ends | `<SYS>_BOB` (T) | `BOB +1,85` |
| Size, material, length, slope | the pipe object (T) | `PVC Ø250  L=33,24 m  i=1:250` |
| Flow direction | `<SYS>_STROMINGSRICHTING` (G) | an arrow halfway |

Every entity of a network carries the object data (XDATA `OPENINFRA`) `riool=<name>` and `rol=put|leiding|label`. Manholes and pipes carry the whole design, so later commands rebuild the network from the drawing alone:
- manhole: `put`, `stelsel`, `x`, `y` (project coordinates), `maaiveld`, `maaiveld_vast`, `maaiveld_vervangen`, `bob_vast`, `bob_laagst`, `bob_laagst_geschat`, `diepte`, `afmeting`, `vorm`, `type`, `bestaand`, `referentie`, `bron_naam` (the number a GWSW file gave it, when the takeover added a suffix);
- pipe: `leiding`, `van`, `naar`, `stelsel`, `type` (GWSW class), `diameter`, `materiaal`, `wanddikte`, `binnendiameter`, `bob_van`, `bob_naar`, `lengte`, `verhang`, `dekking_van`, `dekking_naar`, `dekking_min`, `verhang_min`, `verhang_auto`, `bestaand`, `bob_van_geschat`, `bob_naar_geschat`, `bob_naar_gemeten` (a design pipe that keeps the level of its end: `ja` when that level was measured, `nee` when it was estimated);
- both, when existing only because of `STATUS=B`: `bestaand_door_status`;
- both, when taken over from GWSW: `stelsel_uri` (the source network's IRI, or `[delivery] label`).

Each manhole and pipe is one object with its identity (XDATA `OPENINFRA_ID`, `oi.id`, and `oi.src` when a file named it); see [project-model.md](project-model.md).

The networks are also listed in the object index (`OPENINFRA/INDEX`, kind `riool`), and their profiles under `rioolprofiel`.

## Design values and their sources

Each value is cited; a value that could not be checked in its source is marked as an estimate. Municipal requirements often differ from the national guidance: set them with the arguments.

| Value | Used | Source |
|---|---|---|
| Minimum cover | 0.80 m to the outside top of the pipe | Stichting RIONED, *Module Riolering voor het HBO* (v2, 2009), §5.2.1 "Minimale dekking": a minimum cover of 0.8 m applies in the Netherlands (frost, traffic). Municipalities ask more: Rotterdam 1.10 m (*PvE Water – Vrijverval riolering*, 2024, §3.1), Veenendaal 1.10 m (handbook ch. 31, rule 561), Amersfoort 1.35 m. The HBO module advises 1.20–1.40 m at upstream ends for house connections (ch. 6). |
| Minimum slope | i = 1/D, D the nominal size in mm (DN 250 → 1:250) | RIONED HBO module §5.2.1 and §5.3.2: a rule of thumb for about constant bed shear stress. Veenendaal uses 1:200 / 1:400 / 1:800 for DWA by distance from the end (rules 596–600). |
| Default diameter | DWA 250, HWA and GWA 315 (PVC) | RIONED HBO module §5.2.1: 300 mm usual for storm and combined sewers, 250 mm for foul sewers; Veenendaal rules 556–559: HWA 300 inside (concrete) or 315 outside (plastic), DWA 250 outside. |
| Maximum manhole spacing | 70 m up to DN 800, 100 m above | RIONED HBO module ch. 6 (sewer runs); Rotterdam (§3.2) and Veenendaal (rule 572) use 75 m, Amersfoort 80 m. The reason is the reach of cleaning and inspection. |
| Default manhole size | round, inside 800 up to DN 400, 1000 up to 600, 1250 up to 800, 1500 up to 1000, 1750 up to 1250, 2000 above | Rotterdam, *PvE Vrijverval riolering*, tabel 2 (manhole size against the largest pipe; the smaller of its two values per size). Concrete manholes are at least 800 × 800 inside (Amersfoort, Veenendaal rules 640–641). |
| Wall roughness k | PVC, PE 0.4 mm; vitrified clay 0.5 mm; concrete 3.0 mm; PP 0.4 mm (estimate, as PE) | RIONED HBO module tabel 5.5 ("first indication"). Other sources: Wavin *Handboek straatriolering* (2017) k_b 1.5 mm non-plastic, 0.4 / 0.25 mm plastic; DWA-A 110 k_b 0.25–1.50 (seen in a secondary source only). |
| Rain intensity | 60 l/s/ha over the paved area | RIONED HBO module §5.2.2 (90 l/s/ha is sometimes used in sloping areas). Many municipalities now design with *bui 08* (return period 2 years, RIONED kennisbank) and a climate factor (Veenendaal rule 552: +13 %); the tool takes `Q=` for such a flow. |
| Dry weather flow | 12 l/h per inhabitant (peak) | RIONED HBO module §5.2.2. |
| Self-cleansing velocity | 0.60 m/s at full pipe | RIONED HBO module §5.2.1. |
| Maximum velocity | 4 m/s; 3 m/s for concrete | RIONED HBO module §5.2.1 (4 m/s for DWA; 2–3 m/s for concrete carrying sand). |
| Kinematic viscosity | 1.31 × 10⁻⁶ m²/s | water at 10 °C (physical constant). |
| Crossing clearance, sewers | 0.15 m outside to outside | RIONED HBO module ch. 6 (0.10–0.15 m); Veenendaal rule 564 (0.15 m); Amersfoort asks 0.30 m. |
| Crossing clearance, cables and pipes | 0.20 m | De Ronde Venen, *Handboek kabels en leidingen*, art. 2.1.2 (lokaleregelgeving.overheid.nl, CVDR728013). NEN 7171-1 could not be checked (not public). |
| PVC wall (NEN-EN 1401, SN 8) | 160 × 4.7, 200 × 5.9, 250 × 7.3, 315 × 9.2, 400 × 11.7, 500 × 14.6 mm; other sizes OD/34 (estimate) | Wavin SN8 PVC pipe sheet (BENOR, NEN-EN 1401 sizes). |
| Concrete wall (NEN-EN 1916) | 300/55, 400/55, 500/70, 600/85, 700/95, 800/105, 900/110, 1000/125, 1250/154, 1500/187 mm, interpolated; 250/50 (estimate) | Martens, *Maru betonbuizen*, table "Vormgeving en afmetingen" (one manufacturer; others differ by a few mm). |
| PP and PE wall | OD/33 | estimate (not found). |
| Vitrified clay wall | DN/12 + 10 mm | estimate (not found). |

Sources:
- Stichting RIONED, *Module Riolering voor het HBO*, v2, March 2009: <https://www.riool.net/media/cgtfrx5t/module-riolering-voor-het-hbo.pdf>
- Gemeente Rotterdam, *PvE Water – Technische eisen Vrijverval riolering*, 11 October 2024: <https://www.rotterdam.nl/media/2020>
- Gemeente Veenendaal, handbook ch. 31 *Riolering* (13 June 2022): <https://repository.officiele-overheidspublicaties.nl/externebijlagen/exb-2022-43987/currentitem>
- Gemeente Amersfoort, *Ontwerp- en uitvoeringsvoorschriften riolering*: <https://amersfoort.nl/sites/default/files/Ontwerp-%20en%20uitvoeringsvoorschriften%20riolering_1.pdf>
- Gemeente De Ronde Venen, art. 2.1.2: <https://lokaleregelgeving.overheid.nl/CVDR728013/1>
- Wavin, *Handboek straatriolering*, 2017: <https://mediahub.wavin.com/m/4ae4d1aace0917a1/original/Handboek-straatriolering.pdf>; SN8 PVC sheet: <https://mediahub.wavin.com/m/3ad0f874549e81e7/original/SN8-PVC-buis-tuyau-BENOR.pdf>
- Martens, *Maru betonbuizen*: <https://martensgroep.eu/nl/file-download/download/public/9610>
- GWSW 1.7: <https://data.gwsw.nl/>; example dataset <https://apps.gwsw.nl/doc/GwswDataset__Voorbeeldstelsel_v1.7.orox.ttl>; handbook *GWSW.orox Opbouw dataset* <https://apps.gwsw.nl/doc/GWSW.orox%20Opbouw%20dataset.pdf>; PDOK GWSW service <https://api.pdok.nl/rioned/beheer-stedelijk-watersystemen-gwsw/ogc/v1>

The full-pipe velocity is Prandtl-Colebrook (Colebrook-White):

v = −2 log₁₀( k / (3.71 D) + 2.51 ν / (D √(2 g D I)) ) · √(2 g D I),  Q = v · π D² / 4

with D the inner diameter, I the slope, k the wall roughness, ν the kinematic viscosity and g = 9.81 m/s².

## Limits

- One network per name; manholes are inspection manholes (no pumps, overflows or pressure mains).
- A polyline's arcs become straight pipes between the vertices.
- The cover counts from the ground level of the chosen source; AHN has no ground under buildings and water, so a pipe through a building is only checked at the samples that have ground.
- Rectangular manholes get no 3D body in IFC (round ones do).
- KLIC deliveries usually have no depths: their crossings are warnings until a depth is known.
- The GWSW `BreedteLeiding` is written as the nominal size, as municipal GWSW data does (PVC 250 with a wall of 7 mm).

## Tests

- `cargo test --lib -- riool gwsw ifc`: the BOB rules (flat ground, falling ground, a bump, crown matching, a fixed BOB, a branch joining existing pipes, a loop refused, paths), Prandtl-Colebrook, the argument parsing and design-value tables, the NLCS objects, the GWSW-OroX round trip (writer and reader, also another GWSW version and layout), and the IFC mapping of a designed sewer.
- `python3 tests/e2e/riolering_e2e.py --port 18812`: in Open CAD Studio, on a copy of `examples/dordrecht-nlcs` with `GIS_SITE RD 104885 425320 200 150 Dordrecht` and AHN as ground: a DWA run of six manholes, its profile, a crossing HWA run, a 3D test cable on a KLIC layer, the check, an update after moving a manhole and enlarging a pipe, the GWSW and CSV export, reading the OroX back into a new drawing as design, taking it over with its levels and extending it with a new run.
- `python3 tests/e2e/infra_objects.py gwsw_keeps_its_subjects gwsw_return_keeps_identity foreign_gwsw_keeps_its_iris` (needs `rdflib`): the exports read as RDF and compared as sets of triples. Two exports under other names are equal; after a larger diameter only that pipe and the levels it moves differ; a pipe copied in place gets its own subject. A design exported, read into a new drawing (N layers) and taken over keeps every `oi.id`, IFC GlobalId and GWSW subject; reading it twice adds nothing. Another party's file: existing, design and unstated objects on their layers, counted, and its IRIs kept in the next export.
