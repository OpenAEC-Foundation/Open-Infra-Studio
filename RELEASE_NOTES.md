**New in 2026.53.5 — Open CAD Studio v2026.53**

**⚠ Before you dig: did you prepare a KLIC request from an outline that you drew? Then the request can be smaller than your outline, or lie beside it.**

`GIS_KLIC_REQUEST` (**Prepare KLIC request**, in Dutch "KLIC-aanvraag voorbereiden") left out the arcs of a polyline that you selected as outline, in 2026.53.4 and, according to their code, in all older versions. It went straight from corner to corner. Cables and pipes beside those arcs can then be missing from the delivery. Of a round outline of 314 m², the request held 200 m².

- **Did you already submit a request from an outline that you drew? Compare the place and the size of the requested area with your drawing, whatever shape your outline has.** Is a part missing? Request that part as well, and do not dig there until you have that delivery. You find the area in the file `…_klic-aanvraag.json`, beside your drawing, or in `<config>/OpenCADStudio/open-infra` when the drawing was not saved. It stands under `graafPolygoon` or, for an orientation request, `orientatiePolygoon`. The pairs under `coordinates` are the corners, X and Y in RD metres. In a drawing in full RD coordinates in metres you can draw it with `PLINE`: type the pairs as `X,Y`, leave out the last one, which repeats the first, and end with `C`. **Did you prepare another request in the same drawing later?** Then that file was replaced and shows the later one. Compare with what you submitted, or with the area of the delivery you got.
- **Was your outline a circle?** Then the request went just inside it: for a radius of 10 m by 2 cm, for 100 m by 21 cm. **Was it straight on all sides and closed with `C`?** Then the request is right, unless the outline was mirrored in another program. Then it can lie in another place, with the right size: in our test 180 m away. You see that when you draw the request.
- **Was your outline not closed with `C`, also when its last point lay on the first one? Was it an old-style 2D polyline, a spline or a round outline of only two arcs? Or did you select more than one object?** Then the request holds the import area of your project and not your outline. Check that your whole outline lies inside that area. In our test 1,100 of the 1,600 m² of a trench that ran past it were missing.
- **Do you have a prepared request that you did not submit yet?** Update first, and prepare it again.
- **From this version on, the request holds the whole outline, to the millimetre.** Along arcs it goes just outside it. The answer gives the requested area in m², the number of points and how far it goes outside at most: 2 cm for a rectangle of 60 × 20 m with rounded corners.
- **An outline that the command cannot use is refused,** with the reason: an open line, a spline, more than one object, or more than 49 corners. The Kadaster allows 50 points, and the first one counts twice. You still get the import area of your project when nothing is selected.

**This version also repairs terrains, slopes, roads, sewers and files from other coordinate systems that were wrong without a word. Some of them have to be made again; the list stands right below.**

This version is for Open CAD Studio v2026.53. Do you stay with v2026.52? Then keep [2026.52.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.5).

- **Updating:** open the window **Plugins** ("Plug-ins" on the start screen) and click **Update to v2026.53.5** ("Bijwerken naar v2026.53.5") at one of the two Open Infra plugins. Both are updated. Then click **Restart** ("Opnieuw starten"). The update is complete when that button is gone and both show **v2026.53.5** and **Loaded** ("Geladen"). Do you put the files in place by hand? Then Open CAD Studio shows **Hash changed** in red for both. Click **Re-approve** at each of them and restart.

**Make these again**

Opening a drawing changes nothing by itself. Did you make one of these with 2026.53.4 or older? Then the number in your drawing or report can be wrong.

- **Terrains from contours with arcs, smoothed contours or mirrored contours.** Make the terrain again from the original lines, and then the volume. Name the old terrain with it: `CIV_TIN VERVANGT=<number>`; `CIV_INFO` gives that number. Otherwise the old one stays, and the volume can count both. **For mirrored contours, and for a design surface, `VERVANGT=` is refused: erase the old terrain first,** and then give `CIV_TIN`. One click takes the whole terrain. Of a round mound with two contours of four arcs, the volume was 1,267 m³ where 1,990 m³ is right: only the corner points counted. Smoothed 3D contours (`PEDIT`, Spline) gave up to 6 % too much in our tests. A mirrored contour lay on the wrong side.
- **Feature lines, slopes and plateaus along smoothed or mirrored lines, and slopes along an old-style 2D polyline with an elevation of its own.** Give `CIV_FEATURE_LINE`, `CIV_SLOPE` or `CIV_PLATEAU` again from the original line; the new one replaces the old one. In one test a plateau took 4,901 m³ of fill where 2,527 m³ is right.
- **Terrains and meshes from a point cloud inside an outline.** An old-style 2D polyline as outline was ignored by `CIV_POINT_CLOUD_TIN`, and `CIV_MESH` cut straight through the arcs. Erase the old terrain or mesh first, and then give the command again with the outline selected. `VERVANGT=` does not work with `CIV_POINT_CLOUD_TIN`.
- **A design profile that you read with `CIV_DESIGN_PROFILE LIJN=` in a long section you had moved with `MOVE`.** Its stations and levels can be wrong, and nothing in the drawing shows it. Did you ever do that? Draw a new line in the section, click it and give `CIV_DESIGN_PROFILE`, or click the alignment and give the points with `PVI=`. Do not move the old line and do not read it again. Then make the corridor and the exports again. In one test the stations 50 and 150 had become 150 and 250.
- **Roads with curves.** Build the road body again when it has opposite bends close together, a transition curve between two bends of the same direction, or a transition curve in pieces. The crossfall is now continuous. The program cannot name these roads for you. Did you use one of the ways round from our page: a copy of the assembly with another `"uitrol"` in its file, `FREQUENTIE=1`, or short arcs in place of a transition curve? Undo it first: use your ordinary assembly again, leave `FREQUENTIE=` out, and read the original LandXML.
- **Sewers from GWSW.** Read GWSW again with `GIS_Q_GWSW` and give `CIV_SEWER_GWSW` again. Pipes with bends were drawn straight; now they follow their bends, and with them length, slope and cover. Levels, diameters and what you drew by hand stay. One exception: a pipe you divided with a manhole while it was straight stays straight. The answer names it with both lengths and says how to get its bends.
- **The sewer check on sewers from GWSW.** Give `CIV_SEWER_CHECK` again. Pipes that the source calls "round with material" get a capacity now. In our test that were 22 of 43 pipes.
- **IFC files with GWSW pipes cut off at the edge of the area.** Their height at the cut is not known, and the file guessed it. Now they get no 3D body. Enlarge the area, import again and export again.
- **GeoJSON and GeoPackage files** that you exported from a drawing with a LandXML from another coordinate system. Export them again: every part is now converted from its own system. Was the LandXML read in 2026.53.3 or older? Then the answer names the file; take it out with `GIS_IMPORT_REMOVE` and import it again.
- **Slope stability along a line that runs past the edge of the ground, or with a station or load outside it.** Give `CIV_SLOPE_STABILITY` again. A station or load outside is now refused, and the section covers only the part with ground.

**Files that landed in the wrong place: remove the import and read the file in again**

Keep the code your file states. `GIS_IMPORT_REMOVE LIST` names the imports, `GIS_IMPORT_REMOVE <id>` takes one out. What you drew on top of it stays where it is, so check that too.

- **Kosovo,** a file in EPSG:6316: about 1.6 km off in every project in KOSOVAREF01, and in the south (seen at Prizren and Dragash) also in a UTM project.
- **Thailand,** Indian 1975: 188 m near Bangkok.
- **Jordan,** a file in JTM in a project on the Palestine 1923 grid: about 73 m near Amman.
- **Saba** up to 124 m, **Sint Eustatius** up to 114 m, **Bonaire** up to 1.1 m.
- **Brazil,** a file that states EPSG:29182 (SAD69): 69 m. Did you give it EPSG:29192, as our page said? That was right; you need do nothing.
- **Twenty-seven older codes in other countries,** among them in Cameroon, Nepal, Fiji, French Guiana and New Caledonia. They had no conversion and the answer said "accuracy unknown".
- **A file that gives only the name of its system, without a number.** It could be read as another system of the same name: New York Long Island landed 306 km away.
- **A LAS, LAZ or COPC file for which the answer said that its coordinate system is not known, although the file does state it** (#523). It was read as if it were in the system of your project, and heights in feet as metres. This happened when the system stood in the second or a later extended record of the file.

Is no conversion known? Then the answer says before drawing that the place can be hundreds of metres off.

**New**

- **A window for terrain from a point cloud or AHN** (#208). Choose the classes, a boundary and how precise the terrain must be; the window calculates first and draws only when it fits. Gaps are named with their area. A second window makes contours.
- **A window for slope stability.** `CIV_SLOPE_STABILITY` without options opens it: pick a line, fill in the soil layers and the water, calculate and draw. Values from the NEN 9997-1 table stay marked as an estimate until you have checked them. The factor has three decimals and is rounded down.
- **LandXML keeps the design profile** with its curve lengths, and **station equations** (#428). Where a station exists twice, the drawing says `0+140 R1` and `0+140 R2`, and you can type it that way.
- **Labels of a design profile follow it.** Change the profile, and the heights at its points change along. Texts you moved by hand stay where you put them.
- **The marks of an alignment stand at round stations,** also when it starts at 0+105. For one you already have: click it and give `CIV_ALIGNMENT` again.

**Also repaired**

- **Two survey points on one spot with different heights:** `CIV_TIN` now stops when they differ more than 5 cm, names them, and gives you the choice: highest, lowest or average.
- **`CIV_TIN` reads splines, old-style 2D polylines, loose arcs and circles,** and says how many lines at height 0 it left out and how to include them.
- **A long section stays where you move it,** also that of a sewer. The commands used its old place. In a section that you moved, `LIJN=` refuses a design line that does not fit it, and the answer says how to go on.
- **A corridor stops where the design profile stops,** and the answer says from where to where. It went on with the last slope.
- **Two alignments of one name in a LandXML** (#529): the one in your drawing stays, and the new ones come beside it.
- **`GIS_SITE` refuses `RELATIEF` as the first location of a drawing that already holds work at project coordinates.** What you read after that landed in the wrong place.
- **A GeoPackage of ours keeps the transition curves and station equations** of an alignment, also in a project in another system.
- **Contours stop with a message when there would be more than 2,000 levels.** The highest ones were left out without a word.
- **`CIV_COMPARE` no longer says that a pressure main changed** when GWSW calls it `Leidingsegment`. The HydX export names pressure and vacuum mains.
- **The legend of a drawing sheet** shows BGT points without a symbol of their own as the cross they are on the map, in every drawing.

**What to do in drawings you already have**

- **Labels of a design profile that show old heights:** give `CIV_LABELS_UPDATE`. Did an older version remove them? Give it again and the labels at the points come back. For the slopes: click the alignment and give `CIV_LABELS SOORT=hellingen`.
- **A long section that you moved, with a design from `PVI=` that stands at the old place:** its levels are right. Click the alignment, give `CIV_LONG_PROFILE`, with `BRON=` only if you gave it the first time, and then `CIV_LABELS_UPDATE`. The line comes to the section. The long section of a sewer that went back to its old place: move it again. Give `CIV_SEWER_PROFILE` once before you use `CIV_SEWER_GWSW`, because that command still uses the old place. Does the section show only part of the sewer? Then give the same `VAN=` and `NAAR=` with it.
- **An alignment with station equations that was read by an older version:** import the LandXML again.
- **A drawing in which `RELATIEF` already went wrong** is not repaired by itself. The steps are on the [page of 2026.53.4](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.4).
- **Do you come from 2026.53.3 or older?** Then read on the [page of 2026.53.4](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.4) too what to calculate again and what to do in your drawings.

**Known faults, not repaired yet**

They are in 2026.53.4 as well. What most people meet first stands at the top.

- **Undo does not take back a project location completely.** Seen in 2026.53.4: after `GIS_SITE` and one undo, the program still uses that location, also for a KLIC request and in LandXML, IFC and GeoJSON files. **What you can do now:** save the drawing, close it and open it again before you export or prepare a request. In our test the location was then gone.
- **Pasting a command that an answer gives you, such as `>CIV_SLOPE LIJN=327 TALUD=1:2`, often puts it in the drawing as text.** Seen in Open CAD Studio v2026.53. **What you can do now:** copy the command without the `>`, press Esc, click in the command line and press Ctrl+V. It runs at once. A command of one word, such as `CIV_TIN`, you type yourself, and then press Enter.

**Imports, maps and buildings**

- **A point cloud stays behind when you pass on only the drawing,** and so do the pictures of a drawing that you do not send together with its folder `<name>_GIS`. **What you can do now:** save the drawing first and fetch the photo or cloud after that, and pass on the folder together with the drawing.
- **Street names over an aerial photo are almost gone in a PDF.** The BGT import locks their layer, and Open CAD Studio prints a locked layer faded. **Unlock the layer of the street names before you print** (its name ends in `BEBOUWING_STRAATNAAM-T25`, in a drawing from an older version in `BEBOUWING_STRAATNAAM-T`). They are then black, and still hard to read over dark roofs and water.
- **`GIS_NLCS_REPAIR` stops with "entity Handle(…) is on a locked layer" in a drawing with 3D BAG buildings.** Seen in 2026.53.0 and 2026.53.2. The import locks the layers of its own buildings, and the message does not say which layers it means. **What you can do now:** unlock the three layers whose name begins with `B-XX-OG-BEBOUWING`, and give the command again. It then succeeds.
- **The depths in a KLIC delivery are not used.** In 3D and in sections every depth is assumed. Planned and out-of-use objects lie on the same layers as what is in use; the status is in the object data, and on the label where there is one.
- **In South Africa a drawing in one of the national systems, such as `EPSG:2048`, is turned half a circle, and no message says so.** That system counts towards the south and the west. Seen in 2026.53.0 and 2026.53.1: a point 100 m to the north came 100 m lower in the drawing, and a point 100 m to the east came 100 m to the left. Distances and areas are right, but north is at the bottom. **What you can do now:** give the project location in the UTM zone of your area, `EPSG:32734` for the Western Cape. In our test north was then at the top. UTM lengths differ a little from lengths on the ground, by a few centimetres in 100 m.

**Quantities**

- **Quantities can still count a hatched area wrong in a few cases**, without a word:
  - **A ring cut in two, with each half hatched:** 91.11 for 65.97 m². Give both halves a closed outline and erase the two circles.
  - **Two hatches that overlap inside one outline**, or an island hatched as well as the whole around it: the overlap can count twice. Select only the outline and tick **Selected entities only**.
  - **An outline cut by a line, with an island in one part:** the island can stay in the area.
  - **A circle you hatched by selecting it, without its outline:** 0.1% too low.

**Terrain, alignments and earthworks**

- **On a drawing sheet a length profile can lie on top of another one, on the screen and in the PDF, and no message says so.** Seen in 2026.53.0: it happens when you placed a length profile just below the road and then create sheets. **What you can do now:** move your own length profile to above the road, clear of the sheet frames (at A1 1:500 they reach about 110 m to each side), select the axis and choose **Create sheets** again. The sheets are redrawn in place. To avoid it, place the length profile above the road, or make the sheets first.
- **LandXML:** the answer names these, but the program does not repair them.
  - **A void that the triangles of the file still cover counts in the volume.** Have it cut out of the triangles themselves in the program that makes the file.
  - **A bloss, a cosine or another transition curve that is not a clothoid is read as a clothoid.**
  - **An export names no coordinate system when the drawing has no project location** (#430). Do all your files come from one coordinate system? Then set the location with `GIS_SITE` and export again. Do they come from different systems? Then set the location in a new drawing **before** the first import.
- **Parking bays along a polyline with an arc** follow its corner points, not the arc.

**Sewers**

- **When you mark a whole sewer for removal and draw a new one on the same manholes, the manholes stay marked too.** The bill then counts them as to be removed, and none as new. **What you can do now:** set each manhole that stays back to existing, such as `CIV_SEWER_UPDATE RIOOL=West PUTNR=P102 STATUS=B`. `STATUS=N` only works when the old sewer had been drawn as new.
- **Pipes from `GIS_Q_GWSW` lie at height 0 in the drawing.** Properties and `LIST` give elevation 0.0000. That is not their level; the sections do use the right one.
- **A last pipe that rises keeps the direction it has in GWSW.** The program cannot tell whether it has settled or was drawn the wrong way. The answer names it, and the check reports the adverse slope. Look at those pipes yourself.
- **In an IFC the body of a sewer pipe that is not round is still round**, with the width as diameter. Do not use that body for a clash check.

**If you come from 2026.52: what else is different since 2026.53.0**

**This version is only for Open CAD Studio v2026.53, and that program refuses our earlier versions.** Do you stay with v2026.52? Then keep [2026.52.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.5).

- **After you update Open CAD Studio, the tabs GIS and Civiel (in English: Civil design) are gone at first. Your drawings are intact.** Open CAD Studio fetches the new version by itself, about 136 MB, and puts the tabs back. On a fast line that took half a minute. Leave the program open and do not click **Uninstall** ("Verwijderen") in the window **Plugins**. The new version is there when both plugins show **v2026.53.1** or newer, and **Loaded**. Do you see **Restart** ("Opnieuw starten") at Open Infra? Click it. Are the tabs still missing after five minutes? Close the program and start it again.

- **KLIC in 3D where no ground height is known** (#420). A cable hung from 0 m NAP there. Now only the part with a known ground is drawn. A text in the drawing marks where the cable stops, and the answer names it. **Do not take such a gap for empty ground.**
- **`CIV_KLIC3D` without a file draws the delivery of this drawing** (#420). It took the file this computer had read last, which could be that of another project. It now also knows a delivery you placed with the button. With several deliveries in the drawing, or a file that is gone or holds another delivery, it draws nothing and says why. One exception, seen in 2026.53.0: when an earlier delivery had already drawn everything of the later one, it draws the earlier one and does not mention the later one. The answer starts with the number of the delivery it drew. Give the file with the command to choose: `CIV_KLIC3D "C:\KLIC\delivery.zip"`.
- **Every import says in which coordinate system the data came** (#404): delivered in the system of the drawing, converted and how precisely, or not known and read as that of your project. **"Not known" is worth a look:** the program then cannot tell whether the data lies in its place.

**What to do in drawings you made with 2026.52 or older.** Opening a drawing moves nothing by itself.

- **Typing a command with a space in it:** start the line with `>`, for example `>GIS_IMPORT_REMOVE LIST`. The commands in these notes are written without it. The space bar works as Enter in Open CAD Studio.
- **Do triangles of a road or a terrain lie over your colours or your photo?** Open CAD Studio v2026.53 draws surfaces in plan view in another order. The objects themselves are unchanged. What you draw with this version is right by itself.
  - **A road design:** click the axis, the middle red line, type `CIV_CORRIDOR` and press Enter. This builds the road again from the design as it is now. Did you change the design profile after you drew the road, and must the road stay as it is? Then use the way without our commands, which only changes the order. **Did you give the road its level with `NIVEAU=` or `BOVEN=`, and does the axis have a design profile? Then use that way too.** `CIV_CORRIDOR` would take the levels of the design profile.
  - **An aerial photo with a terrain, without a road design:** place the photo again. Importing the terrain again does not help.
  - **Without our commands:** type `QSELECT`, press Enter, choose the object type **Mesh** ("Maas") and click the button that selects them. Then type `DRAWORDER` and press Enter twice. Objects on a locked layer are skipped.
- **Sewers from GWSW:** an older drawing does not hold the shape of a pipe, nor which pipes were turned. Load the GWSW data and take the sewer over again. The steps are on the [page of 2026.52.4](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.4); they take away what you changed in that sewer yourself.
- **KLIC in 3D:** the first time in an existing drawing, `CIV_KLIC3D` asks for the file, because the program has not kept yet where it is. Give it with the command, such as `CIV_KLIC3D "C:\KLIC\delivery.zip"`, or place the delivery again. Did you use `VERGROOT=` before? Give it again, otherwise the cables come back at their normal size and depth. Draw the 3D again to take out cables that hang from 0 m NAP.
- **IFC of a road with a design line:** export it again.
- **The bill of quantities:** place it again when you erased the axis of a road.
- **A road with a cross-section type of your own:** draw the road body again on the computer that has the type. From then on the drawing holds it.

**Different in Open CAD Studio v2026.53 itself**

- **KLIC in 3D seen from above can show the colour of another cable.** Where objects lie on each other in plan view, Open CAD Studio shows the one that was drawn last, not the highest one. Do not read from the colour which cable lies on top: turn the view, or click the object and look at its layer.
- **When you open a drawing sheet, the tab Indeling (Layout) of Open CAD Studio comes to the front.** Click GIS or Civiel to go back to our buttons.
- **Letters look a little different, and a text can be a few percent narrower or wider than before**, up to 7% on the sheet we measured. Every text on that sheet still fits. In a bill of quantities the longest name now just crosses its column line. The numbers are the same.

**Notes of earlier versions**

Do you come from an older version? Read the page of every version after the one you have, and first what it says about drawings you already have.

- [2026.53.4](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.4): slopes with water, long design profiles, the real drawing sheet, Dutch imports in NLCS. **It says what to calculate again from 2026.53.3 or older.**
- [2026.53.3](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.3): the sewer check with a part to be removed, the BGT as NLCS symbols, egg-shaped sewers from GWSW, terrains from point clouds.
- [2026.53.2](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.2): drawing sheets at their stated size, sewers with a part to be removed, commands you give twice, files without a coordinate system, and repairs on Windows. **It says what to do again in drawings from 2026.53.1 or older.**
- [2026.53.1](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.1): S-shaped transition curves, LandXML, overlapping imports and the quantities. **It says what to do again in drawings from 2026.53.0 or older.**
- [2026.53.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.0): sewers from GWSW that are not round, the settled pipe, roads and the bill of quantities, and what became faster.
- [2026.52.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.5): sewers in cross sections and long sections, KLIC in 3D when the height service fails, and swept paths.
- [2026.52.4](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.4): **KLIC in sections and in 3D, heights from AHN and the sewer check gave wrong results before this version.** It says what to do again.
- [2026.52.3](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.3): **what an older KLIC import can lack.** Read it before you use such a drawing.
- [2026.52.2](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.2): buildings from the 3D BAG.
- [2026.52.1](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.1): what to check in drawings you already have, such as positions in Canada, Spain, the United States, Norway and Finland.
- [2026.52.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.0)
- [2026.51.1](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.51.1)
- [2026.51.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.51.0)
- [2026.49.1](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.49.1)
- [2026.49.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.49.0): large WMS images and survey code tables.
- [2026.48.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.48.0): the English command names, the location of a drawing and imports.
- [2026.47.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.47.0): MCP files.
- [2026.46.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.46.0): geotechnics, imports and exports.

Open Infra Studio — open-source GIS and civil design for **Open CAD Studio v2026.53** (plugin API 108), for infrastructure and civil engineering anywhere in the world. It is a free alternative to commercial civil-CAD and desktop-GIS suites: project location and coordinate systems worldwide, web map services and OpenStreetMap, and civil design from survey points and TIN to alignments, corridors and earthworks, all scriptable and agent-ready. Plus deep integration with Dutch base data (BGT, BRK, KLIC, AHN, 3D BAG) and the NLCS drawing standard. Two plugins: the **GIS** ribbon tab and the **Civiel** (civil) ribbon tab.

**Installing**

1. Update Open CAD Studio to [v2026.53](https://github.com/HakanSeven12/OpenCADStudio/releases/tag/v2026.53) or a newer version with the same plugin compatibility.
2. **GIS plugin:** in Open CAD Studio, run `PLUGINS` (Plugin Manager), pick **Open Infra Studio** from the list (or choose *Add a repository* and enter `OpenAEC-Foundation/Open-Infra-Studio`), pick this release and click *Install*. By hand: put `openaec.open-infra-<platform>` and `plugin.toml` from this release in `<config>/OpenCADStudio/plugins/openaec.open-infra/`.
3. **Civiel plugin:** unzip `open-infra-civiel-<platform>.zip` into `<config>/OpenCADStudio/plugins/`. That gives the folder `openaec.open-infra-civiel` with its library and `plugin.toml`.
4. Restart Open CAD Studio. The ribbon shows the tabs **GIS** and **Civiel**.

`<config>` is `%APPDATA%` on Windows, `~/.config` on Linux and `~/Library/Application Support` on macOS.

The libraries are signed: Authenticode with a timestamp on Windows (publisher Impertio Studio B.V.), Developer ID and notarized by Apple on macOS, and a detached OpenPGP signature of the OpenAEC Foundation (`.asc`) per Linux file. Check those with `gpg --verify <file>.asc <file>` against `openaec-signing-public-key.asc` (fingerprint `13F6D414ADEE4ED4CD09AC60601D86C93C504D29`).

**Versions up to 2026.45.4:** their notes are on the [page of 2026.45.4](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.45.4).

Data: PDOK, Kadaster, Rijkswaterstaat and ProRail (open data). © OpenStreetMap contributors (ODbL). Sentinel-2 cloudless by EOX (CC BY-NC-SA 4.0).
