**New in 2026.53.3 — Open CAD Studio v2026.53**

This version is for Open CAD Studio v2026.53. Do you stay with v2026.52? Then keep [2026.52.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.5).

- **Updating:** open the window **Plugins** ("Plug-ins" on the start screen) and click **Update to v2026.53.3** ("Bijwerken naar v2026.53.3") at one of the two Open Infra plugins. Both are updated. Then click **Restart** ("Opnieuw starten"). The update is complete when that button is gone and both show **v2026.53.3** and **Loaded** ("Geladen").
- **Did you check a sewer that has a pipe to be removed?** Check it again with this version. See the first line below.
- **Read "What to do in drawings you already have" below when you use** the BGT, egg-shaped sewers from GWSW, or a new sewer on the manholes of an old one.

**Results that were wrong without a word, now repaired**

- **`CIV_SEWER_CHECK` no longer lets a pipe that is to be removed carry water** (#493, #496, #499). A new pipe that was too small could pass, because the old one beside it took half. In our test a new pipe of PVC 200 can carry 23.8 l/s. With 35 l/s it passed the check before; now it gives an error. The answer lists the pipes it left out. It also warns when a pipe that stays loses its way out, and names manholes that are still marked for removal while water passes through them.
- **A new sewer on the manholes of a larger old one gets the right depth** (#493). The old pipes no longer push the new ones down.
- **Erasing the manhole between a pipe that stays and a pipe to be removed no longer joins the two** (#493). The manhole comes back, and the answer names both pipes. Before, 50 m of removal or of new work could disappear from the quantities.
- **A sewer command changes only what you name** (#493, #496, #499).
  - A name that fits two pipes is asked for, with the number of each.
  - `STELSEL=` or `PUT=` with one pipe no longer changes the manholes at the other end of the sewer.
  - A property for the whole sewer leaves pipes that are to be removed as they are.
  - A sewer name with a space but without quotes is refused, with the right command in the answer. `RIOOL=GWSW HWA STATUS=V` marked the sewer "GWSW" before.
- **A terrain from a point cloud keeps to the area and the classes you give** (#494, asked for in #208). It is cut on the line of your boundary, and `KLASSEN=` uses only the classes you type. Without `KLASSEN=` it takes ground and water. With `KLASSEN=` the answer gives the number of points in each class.
- **Egg-shaped sewers from GWSW get layers of their own** (#487), and the bill of quantities no longer counts them as round. A square or rectangular pipe no longer gets a round diameter in its layer. This holds for sewers you fetch from now on.
- **Coordinates you type in the location search are read the way you mean them** (#487). For `52.09, 5.12` the search shows a row for each way the numbers can be read, with the coordinate system, and you choose. Numbers with `X` and `Y` are now always read in a grid, no longer as degrees: `X 4 Y 51` offered latitude 4 and longitude 51. It also reads a decimal comma, thousands with a point, and degrees with minutes and seconds.

**New**

- **The BGT draws lampposts, trees, gullies and other points as NLCS symbols** (#491, asked for in #247), 95 kinds. The legend of a drawing sheet shows each kind that is on the map once. Lampposts, gullies and trees come only when you tick **Street assets** ("Inrichtingselementen") and **Vegetation features** ("Vegetatieobjecten") in the BGT window (`GIS_BGT`). Both are off by default, and the short command `GIS_Q_BGT` does not fetch them. Street names and house numbers have the text height that NLCS gives them, and their own text style. That style uses the font `NLCS-ISO.ttf`, which you install yourself.
- **The map window remembers its scale** (#491) for the BGT, cadastral maps and KLIC. A drawing keeps its own BGT scale when you update it or make a sheet, also on another computer.
- **AHN point clouds leave out the points that the supplier marks as noise** (#487). The answer gives the number and the command that brings them in; the AHN window has a checkbox.
- **A CSV with column names of its own can be imported** (#495): name the columns with `X=` and `Y=`. Do the points turn out to be longitude and latitude, and do they land far from your project? Then the answer gives the command that puts them right.
- **`INVOEGEN=` of `CIV_SEWER_UPDATE` takes the level and the ground level of the new manhole** (#499), with `BOB=` and `MAAIVELD=`.

**What to do in drawings you already have.** Opening a drawing moves nothing by itself.

- **BGT:** fetch it again for the same area from the BGT window (`GIS_BGT`), with the boxes ticked for what is in the drawing. The circles then become symbols, and the street names and house numbers move from layers ending in `-T` to layers ending in `-T25` and `-T18`. What you changed yourself stays as it is, on its old layer. Had you switched off or coloured an old layer? Then set that again on the new one.
- **Egg-shaped sewers from GWSW** stay on the round layers in a drawing you already have, also when you fetch the GWSW data again. Remove the import and fetch again: `>GIS_IMPORT_REMOVE LIST` gives its number, then give `>GIS_IMPORT_REMOVE <number>` and `>GIS_Q_GWSW`. For a sewer you took over, first give `>CIV_SEWER_UPDATE RIOOL=<name>`; that sewer stays when you remove the import. In our test five pipes of together 148.97 m then moved from round 300 to egg-shaped 300x450 in the bill, a few pipes without a clear size went to a layer without a size, and the total length stayed the same. An imported pipe that you only put on another layer comes back on its standard layer. An imported pipe that you moved stays where you put it and is not drawn a second time; an egg-shaped one also stays on its round layer and counts as round.
- **A new sewer drawn on the manholes of a larger old one** keeps its levels until you lay it again. Give `>CIV_SEWER_UPDATE RIOOL=<name> LEIDING=P102-P103`, with your own sewer name and manholes. The answer refuses and gives the number of the old pipe (V) and of the new one (N). Then give the command with the number of the new pipe, such as `LEIDING=5`. Start with the highest new pipe that lies too deep: the new pipes below it move along, and the answer names them. In our test the start of the pipe went from 0.760 to 1.027. The old pipes and a level you gave yourself stay as they are. The command without `LEIDING=` does not repair this, although it answers that the sewer was updated.
- **Do you come from 2026.53.1 or older?** Then read the same part on the [page of 2026.53.2](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.2) too: about drawing sheets, aerial photos, terrains with cells at -9999 m, and plateaus, slopes and pipes that lie in the drawing twice.

**Known faults, not repaired yet**

They are in 2026.53.2 as well, unless a line says otherwise. What most people meet first stands at the top.

**Imports, maps and buildings**

- **A point cloud stays behind when you pass on only the drawing,** and so do the pictures of a drawing that you do not send together with its folder `<name>_GIS`. **What you can do now:** save the drawing first and fetch the photo or cloud after that, and pass on the folder together with the drawing.
- **Two drawing sheets of areas close to each other print through each other.** The PDF of one sheet then also shows the frame, the legend and the title block of the other one across the map. Seen in 2026.53.2 with two areas about 230 m apart, on A1 at 1:500; such a sheet covers about 420 × 297 m. **What you can do now:** make the PDF of the first sheet. Then give `>GIS_IMPORT_REMOVE LIST`, and `>GIS_IMPORT_REMOVE` with the number of that first sheet. The first sheet is then gone from the drawing. Make the PDF of the second sheet after that.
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

- **Two survey points on one spot with different heights: `CIV_TIN` uses one of them and does not say which.** Seen in 2026.53.0 and 2026.53.1: with 10 m and 99 m on one spot, the terrain got the point that came first in the file. When that was the 99, the volume was 396,667 m³ where 100,000 is right. **Compare the numbers in the answer:** "3 points" for "4 selected objects" means that a point was left out. **What you can do now:** the survey points lie on a locked layer, and a point there is not erased. So first unlock that layer, for example with `-LAYER`, `U`, `B-XX-OG-HOOGTEPUNT-S` and Enter. Then erase the point that is wrong, and make the terrain again with the number of the old one: `CIV_TIN BRON=PUNTEN VERVANGT=BB`. `CIV_INFO` gives that number, at the end behind the name of the terrain. In our test the volume was then right.
- **`CIV_TIN` from selected lines leaves out contours at height 0 that come from another program or from an older version of ours.** For contours of ours the answer now counts the lines it skipped and says why: import the height file or the heights again, and the zero lines are used too. For lines of another program it says nothing. **How to see it:** the height 0.00 is missing in the answer. **What you can do now:** put those lines 1 mm higher. Unlock their layer, select them, give `MOVE` from `0,0,0` to `0,0,0.001`, and make the terrain again. Is there a terrain from these contours already? Then add `VERVANGT=` with the number that `CIV_INFO` gives.
- **`CIV_TIN` does not read contours drawn as old-style 2D polylines or as splines.** Seen in 2026.53.1. Select them together with lines that it does read, and they are left out without a word. Some drawings from other programs have them. **How to see it:** `LIST` names the kind of line. **What you can do now, for old-style 2D polylines:** give `EXPLODE` on them and then make the terrain; in our test all 60 points were then in it. For a contour at height 0, first give the `MOVE` of the line above. For splines we have no way around it yet.
- **On a drawing sheet a length profile can lie on top of another one, on the screen and in the PDF, and no message says so.** Seen in 2026.53.0: it happens when you placed a length profile just below the road and then create sheets. **What you can do now:** move your own length profile to above the road, clear of the sheet frames (at A1 1:500 they reach about 110 m to each side), select the axis and choose **Create sheets** again. The sheets are redrawn in place. To avoid it, place the length profile above the road, or make the sheets first.
- **LandXML:** the answer names these, but the program does not repair them.
  - **The design profile and the station equations of an alignment are not read** (#428). After a station equation the stations in the drawing are not those of the file. The route itself is right. **What you can do now:** draw the long section with `CIV_LONG_PROFILE` and give the design again, for example `CIV_DESIGN_PROFILE PVI=100:10;150:15;200:25`. Without `BOOG=` a point in the middle can get a vertical curve of 50 m. For a station equation, split the alignment in the file at that point and give each part its own start station.
  - **A void that the triangles of the file still cover counts in the volume.** Have it cut out of the triangles themselves in the program that makes the file.
  - **A bloss, a cosine or another transition curve that is not a clothoid is read as a clothoid.**
  - **An export names no coordinate system when the drawing has no project location** (#430). Set it with `GIS_SITE` and export again. The number (`oID`) that an alignment had in the file you imported does not come back.
- **Parking bays along a polyline with an arc** follow its corner points, not the arc.

**Roads with curves**

- **The crossfall of a road is wrong at a few places in and beside curves, without a word.** Seen in 2026.53.0 with a lane of 3.25 m, a crossfall of 2.5 %, a superelevation of 4 % and the standard runoff of 30 m. Check the pavement edges there first.
  - **An S-shaped transition curve shorter than twice the runoff** (30 m as standard, so shorter than 60 m). With 40 m between two curves of 200 m, the right edge lay 11 mm below the axis halfway instead of 81 mm. **What you can do now:** make a copy of the assembly with `CIV_ASSEMBLY NAAM=weg KOPIE=mine`, set `"uitrol": 1` in the file of that copy, and draw the corridor with `PROFIELTYPE=mine`. The edge was then right. Do this only when every curve of the road has a transition curve: one without it then gets its superelevation within 1 m.
  - **Two arcs that bend opposite ways, with a straight shorter than twice the runoff between them** (60 m as standard). With 40 m between two arcs of 200 m, the right edge lay 11 mm below the axis halfway instead of 81 mm, and the left edge jumped 122 mm within 5 m. With 60 m it was right. **What you can do now:** make a copy of the assembly with `CIV_ASSEMBLY NAAM=weg KOPIE=mine`, set `"uitrol"` in the file of that copy to at most half the length of the shortest such straight, and draw the corridor with `PROFIELTYPE=mine`. In the test, 20 made both edges right. Every runoff of that road then gets that short.
  - **A transition curve between two arcs that bend the same way.** From an arc of 400 m over 80 m to an arc of 200 m, the outer edge should stay 130 mm above the axis. It dropped to 44 mm until the end of the curve. A shorter runoff does not help, nor does exploding and joining the axis. **What you can do now:** put short arcs in the LandXML file in place of that transition curve, import it, and draw the corridor again. With 8 arcs of 10 m, from 400 m to 200 m, both edges were right, and the axis lay at most 21 mm beside the real curve.
  - **Between two cross sections.** A corridor has a section every 10 m and at the ends of arcs and curves, but not where the superelevation starts, ends or passes through the normal crossfall. Beside a single arc an edge was up to 15 mm wrong there, and with 10 m of straight between two opposite arcs of 200 m up to 122 mm. **What you can do now:** give `FREQUENTIE=1` with `CIV_CORRIDOR`, also with the other ways here. The runoff is then right to within a metre.
  - **A transition curve that the LandXML file gives in two pieces.** From a straight to 400 m and on to 200 m, the outer edge rose to 130 mm, dropped to 51 mm and rose again. **What you can do now:** give it in the file as one `<Spiral>` and import it again. The heights were then right. Between two arcs that bend the same way, use the short arcs above.

**Sewers**

- **`CIV_SEWER_UPDATE` with `PUTNR=` and a diameter says that the sewer was updated, and the pipes stay as they were.** Seen in 2026.53.2 and in this version. We gave `>CIV_SEWER_UPDATE RIOOL=West PUTNR=P102 DIAMETER=315` in a sewer of PVC 250; both pipes were still 250 afterwards. The same goes for `MATERIAAL=`, `VERHANG=` and `DEKKING=`. **What you can do now:** name the pipe instead of the manhole: `>CIV_SEWER_UPDATE RIOOL=West LEIDING=2 DIAMETER=315`. In our test that pipe then became 315 and the other one stayed 250.
- **When you mark a whole sewer for removal and draw a new one on the same manholes, the manholes stay marked too.** The bill then counts them as to be removed, and none as new. **What you can do now:** set each manhole that stays back, such as `>CIV_SEWER_UPDATE RIOOL=West PUTNR=P102 STATUS=B` for an existing one, or `STATUS=N` for a new one.
- **Take over GWSW draws a bent sewer straight, and does not say so.** `CIV_SEWER_GWSW` replaces every imported pipe by a straight line from manhole to manhole. In a test of 500 × 500 m in Utrecht, 270 of the 873 imported pipes had a bend. After taking over, 142 pipes lay more than 0.5 m from their real place, 43 more than 2 m and 10 more than 5 m; the largest error was 13.1 m, on a pressure main. **Do not check a design, a clash or a distance against a sewer you took over.** The lines that `GIS_Q_GWSW` draws are in the right place.
  - **What you can do now:** take the sewer over in a copy of your drawing, and keep the drawing with the imported lines for the place. Already taken over? Load the GWSW data in a new drawing with the same project location, and use those lines for the place.
- **Pipes from `GIS_Q_GWSW` lie at height 0 in the drawing.** Properties and `LIST` give elevation 0.0000. That is not their level; the sections do use the right one.
- **A last pipe that rises keeps the direction it has in GWSW.** The program cannot tell whether it has settled or was drawn the wrong way. The answer names it, and the check reports the adverse slope. Look at those pipes yourself.
- **In an IFC the body of a sewer pipe that is not round is still round**, with the width as diameter. Do not use that body for a clash check.
- **In the centre of Utrecht most manholes from GWSW come in twice**, because the data of another municipality holds a copy of them. The [page of 2026.52.3](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.3) has a line that takes them out.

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
