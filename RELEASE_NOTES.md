**New in 2026.53.4 — Open CAD Studio v2026.53**

**This version repairs several results that were wrong without a word. Some of them have to be calculated again; the list stands right below.**

This version is for Open CAD Studio v2026.53. Do you stay with v2026.52? Then keep [2026.52.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.5).

- **Updating:** open the window **Plugins** ("Plug-ins" on the start screen) and click **Update to v2026.53.4** ("Bijwerken naar v2026.53.4") at one of the two Open Infra plugins. Both are updated. Then click **Restart** ("Opnieuw starten"). The update is complete when that button is gone and both show **v2026.53.4** and **Loaded** ("Geladen"). Do you put the files in place by hand? Then Open CAD Studio shows **Hash changed** in red for both. Click **Re-approve** at each of them and restart.

**Calculate these again**

Opening a drawing changes nothing by itself. Did you make one of these with 2026.53.3 or older? Then the number in your drawing or report can be wrong.

- **Slope stability with water standing against the slope.** Give `CIV_SLOPE_STABILITY` again. The old factor was too high for a slip away from the water: for a dike with water on one side it was 1.59, and it is 1.52 now. For a slip towards the water it was too low: 0.48 where 0.85 is right, for a slope of 8 m with 3 m of water against it. One water level for a whole dike, such as `FREATISCH=5`, still puts water on both sides; the answer now says so, and gives the command for water on one side. In one test the factor went from 1.85 to 1.31.
- **Slope stability over a hole in the terrain,** for example where a house was left out of a scan. Give `CIV_SLOPE_STABILITY` again. The answer and the drawn section now name each hole. Close it before you rely on the factor. For a terrain from a scan, make it again with `CIV_TIN`, also if you made it with another command: `CIV_TIN BESTAND="<the same file>" GAT=0 VERVANGT=<number of the old terrain>`. `CIV_INFO` gives that number. Add the area, classes and system you gave then (`GEBIED=`, `KLASSEN=`, `CRS=`), and select the boundary again if you had selected one. Without them the new terrain can cover another area or use other points. Leave out `BOVEN=` and `ONDER=`: they do not go together with `VERVANGT=`. With a house on the crest of a dike the factor was 1.51 where 1.11 is right.
- **Other slopes with layers.** Give `CIV_SLOPE_STABILITY` again. For the same slip circle the old factor was often too low: on 96 dikes with an interrupted soft layer by more than 1 % in 67 of them, and by 3.5 % in the worst one; on another dike by 4 %. But the new search also finds worse circles than before, so the new factor can be lower as well as higher.
- **Quantities from survey points with breaklines** (#506), so a terrain made with `CIV_TIN` and `ROLLEN=` or `CODETABEL=`. Make the terrain again and then the volume. A shot on a breakline could lose its height: 2.68 m³ where 5.33 is right. Name the old terrain with `VERVANGT=<number>` (`CIV_INFO` gives the number), otherwise both stay in the drawing. That is for existing ground. For a design surface, made with `STATUS=N`, `VERVANGT=` is refused: erase the old one first and then make it again.
- **Roads with a design profile of more than about 14 points.** The points at the end were lost when you gave them, and the corridor then went on at the last slope. In our test 17 of 31 points were left and the end of the road lay 15 m too high. This version does not use such a profile any more: the corridor, the labels, the sheets and the exports name it, with two commands. The sure way is to give `CIV_DESIGN_PROFILE` again with all points. No longer have them? Use the command with `LIJN=`: it reads the heights back from the line in the long section. That only works when the line lies inside its frame, and it gives many heights along the line in place of your own points. After that make the corridor again and give `CIV_LABELS_UPDATE`. Then select the alignment, give `CIV_LABELS SOORT=pvi;hellingen`, and export again. Without `CIV_LABELS_UPDATE` the old labels stay beside the new ones. Without `SOORT=` the labels along the alignment are made again too, and those you moved by hand go back.
- **Tracks with a cant per curve** (`VERKANTING=` with a list) **and many curves.** The end of a long list was lost in the same way. In our test with 70 curves the IFC file gave the last one 1 mm where 119 mm is right. This version names such a track and leaves its cant out of the IFC file. Give `CIV_TRACK AS=<track> VERKANTING=` again with one value per curve, and export again.
- **Terrains and profiles from a LAS or LAZ file in which the supplier marked points as withheld.** Those rejected points counted. Make them again from the file. The answer now says when such points were left out.
- **A terrain for which you asked `EDITIE=AHN5`.** When AHN5 was refused you got AHN4, and only the last sentence of the answer said so. Now you get the edition you ask for, or nothing.

**Also repaired**

- **`GIS_NLCS_REPAIR` leaves correct layers alone.** It gave symbols, texts and hatches the pen of the lines. In a correct drawing of another NLCS program it spoiled 6 layers. **Did you run it on such a drawing? Run it again:** it then puts those layers right.
- **The same survey gives the same terrain wherever it lies** (#506), also without breaklines. Making an existing terrain again can therefore change its volume a little.
- **LandXML export no longer puts one coordinate system on parts that came from another** (#430). The file then states no system, and the answer names each part and what to do. An alignment keeps its number (`oID`). Parts that you imported with an older version are not recognised: import the alignment again, and for points and surfaces erase them first.
- **A second LandXML with an alignment of the same name no longer replaces the first one** when the `oID` shows that it is another. Both stay, and the answer names the earlier one and says how to replace it. In a LandXML export the second one then gets another name, such as `AX (2)`, and loses its `oID`. **Is an alignment gone from a drawing you already have?** Give the one that is there another name first, `CIV_ALIGNMENT AS=<number> NAAM=AX-west`, and then read the file of the missing one again.
- **Sewers:** an update now gives both ends of every pipe whose levels change. A plain `CIV_SEWER_UPDATE` names new pipes that still lie at the level of a removed one, with the command that puts them right. A diameter, material, slope or cover with only a manhole number is refused; it did nothing before, and the answer said it had.
- **Options that did nothing are refused** in `GIS_CONTOURS`, `GIS_SPOT_HEIGHTS`, `GIS_POINT_CLOUD` and a few others, with a command that does work. Answers now name the source of surface heights and the OpenStreetMap server.
- **A slope of a section with sloping soil layers is calculated in under a second.** In one test it took more than half a minute.

**New: Dutch imports follow NLCS more closely**

- **A new drawing gets the discipline `WE`** (roads and water) where it was `XX`. The title block stays on `XX` and KLIC on `OI`. A drawing you already have keeps the discipline it has. Herb-rich grass gets its own layer.
- **Sewers from GWSW come with the official symbols,** and a manhole or gully that two datasets both hold is drawn once. In the street we tried, 31 of 67 stood there twice, also in the quantities.

**New: a real drawing sheet**

- **`GIS_SHEET` makes a layout:** paper at 1:1 with a window on your map at scale, a frame, a legend and a title block. They no longer stand in the model. The paper is the smallest that holds the area and the tables beside it, A3 to A0. A bill of quantities beside a small area can therefore give a large sheet.
- **Given again, it brings the same sheet up to date.** What you typed, moved or added yourself stays. The sheet does not follow the drawing by itself: give the command again after a change.
- **Two sheets next to each other no longer print through each other.**
- **The legend and the bill of quantities use ordinary words,** and no name is cut. What looks the same shares one row.
- **The bill of quantities, a table and a long profile are one group each:** one click selects them, and a new one takes a free place beside the map. Texts, dimensions and leaders no longer count as work.
- **The long profile of `GIS_PROFILE` chooses a vertical scale that fits the ground.** It was always 10 times.

**What to do in drawings you already have**

- **A sheet of an older version** stays as it is until you give `GIS_SHEET` again. It then becomes a layout, on the same tab if there was one. Project, subject, number and names go along. Parts you changed yourself stay in the model, and the answer says how many. One `U` brings the old sheet back. The command takes the sheet at the project location. Is there a second sheet? Set its location with `GIS_SITE` and give `GIS_SHEET` again.
- **A bill of quantities** gets the new names and loses the code column when it is counted again, also after an import. Its corner stays where it was, unless it would lie over the map or another table.
- **Sewers from GWSW:** read them again. The circles become symbols and the doubles go. What you changed by hand stays, and the answer names it. Did you already turn them into an editable sewer, and did that give two loose sewers? Erase both, read the sewers again and give `CIV_SEWER_GWSW` once more.
- **Does a colleague still use 2026.53.3 or older?** A drawing with a long design profile of this version can be opened and saved there, and nothing is lost. But do not export it there, because LandXML and IFC then lack the design profile without a word, and do not give `CIV_LABELS_UPDATE` there, because it removes the height labels. Let your colleague update first.
- **Results of slope stability from 2026.52.3 or older** are not replaced by a new calculation. The answer names them, so that you can erase them.
- **Do you come from 2026.53.2 or older?** Then read the same part on the [page of 2026.53.3](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.3) too.

**Known faults, not repaired yet**

They are in 2026.53.3 as well, unless a line says otherwise. What most people meet first stands at the top.

- **Slope stability: a station or a load that lies outside is accepted without a word.** Seen in 2026.53.3. `STATION=500` on an alignment of 20 m calculates at the end of the alignment, and the title says 0+500. `BELASTING=10:45:50` on a section of 40 m adds nothing to the factor, and the drawing says "q = 10.0 kPa". Check that the station lies on the alignment and the load on the section.
- **Slope stability along a line that runs past the edge of the ground: the drawn section is wrong.** Soil is drawn outside the frame. The factor was right in our tests with soil you type in. Seen in 2026.53.3. Keep the line within the ground, and count the distances of a load and of the water line from the start of that line.
- **Pasting a command that an answer gives you, such as `>CIV_SLOPE LIJN=327 TALUD=1:2`, often puts it in the drawing as text.** Seen in Open CAD Studio v2026.53. **What you can do now:** copy the command without the `>`, press Esc, click in the command line and press Ctrl+V. It runs at once. A command of one word, such as `CIV_TIN`, you type yourself, and then press Enter.

**Imports, maps and buildings**

- **A LAS, LAZ or COPC file can land in the wrong place when its coordinate system stands in the second or a later extended record** (#523). Seen in 2026.53.3. The answer then says that the system of the file is unknown and uses the one of your project. **What you can do now:** give the system yourself with the same command: `CRS=EPSG:<code>`.
- **`GIS_EXPORT` can put parts from another coordinate system in the wrong place,** in GeoJSON and in GeoPackage, and does not say so. Seen in 2026.53.3. It happens when you read a LandXML before the project location is set, and the location you set later is in another system than the file. In our test with zone 33 in a zone 32 project that was 417 km. **What you can do now:** set the location in a new drawing first and then read the files. Exporting only those parts from the same drawing does not help.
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

- **Two survey points on one spot with different heights: `CIV_TIN` uses one of them and does not say which.** Seen in 2026.53.0 and 2026.53.1: with 10 m and 99 m on one spot, the terrain got the point that came first in the file. When that was the 99, the volume was 396,667 m³ where 100,000 is right. **Compare the numbers in the answer:** "3 points" for "4 selected objects" means that a point was left out. **What you can do now:** the survey points lie on a locked layer, and a point there is not erased. So first unlock that layer, for example with `-LAYER`, `U`, `B-XX-OG-HOOGTEPUNT-S` and Enter. Then erase the point that is wrong, and make the terrain again with the number of the old one: `CIV_TIN BRON=PUNTEN VERVANGT=BB`. `CIV_INFO` gives that number, at the end behind the name of the terrain. In our test the volume was then right.
- **`CIV_TIN` from selected lines leaves out contours at height 0 that come from another program or from an older version of ours.** For contours of ours the answer now counts the lines it skipped and says why: import the height file or the heights again, and the zero lines are used too. For lines of another program it says nothing. **How to see it:** the height 0.00 is missing in the answer. **What you can do now:** put those lines 1 mm higher. Unlock their layer, select them, give `MOVE` from `0,0,0` to `0,0,0.001`, and make the terrain again. Is there a terrain from these contours already? Then add `VERVANGT=` with the number that `CIV_INFO` gives.
- **`CIV_TIN` does not read contours drawn as old-style 2D polylines or as splines.** Seen in 2026.53.1. Select them together with lines that it does read, and they are left out without a word. Some drawings from other programs have them. **How to see it:** `LIST` names the kind of line. **What you can do now, for old-style 2D polylines:** give `EXPLODE` on them and then make the terrain; in our test all 60 points were then in it. For a contour at height 0, first give the `MOVE` of the line above. For splines we have no way around it yet.
- **On a drawing sheet a length profile can lie on top of another one, on the screen and in the PDF, and no message says so.** Seen in 2026.53.0: it happens when you placed a length profile just below the road and then create sheets. **What you can do now:** move your own length profile to above the road, clear of the sheet frames (at A1 1:500 they reach about 110 m to each side), select the axis and choose **Create sheets** again. The sheets are redrawn in place. To avoid it, place the length profile above the road, or make the sheets first.
- **LandXML:** the answer names these, but the program does not repair them.
  - **The design profile and the station equations of an alignment are not read** (#428). After a station equation the stations in the drawing are not those of the file. The route itself is right. **What you can do now:** draw the long section with `CIV_LONG_PROFILE` and give the design again, for example `CIV_DESIGN_PROFILE PVI=100:10;150:15;200:25`. Without `BOOG=` a point in the middle can get a vertical curve of 50 m. For a station equation, split the alignment in the file at that point and give each part its own start station.
  - **A void that the triangles of the file still cover counts in the volume.** Have it cut out of the triangles themselves in the program that makes the file.
  - **A bloss, a cosine or another transition curve that is not a clothoid is read as a clothoid.**
  - **An export names no coordinate system when the drawing has no project location** (#430). Do all your files come from one coordinate system? Then set the location with `GIS_SITE` and export again. Do they come from different systems? Then set the location in a new drawing **before** the first import.
- **A LandXML with two alignments of one name and no `oID`: the first one in the file takes the place of the one in your drawing, and gets its design profile** (#529). Seen in this version. That can be the wrong one. Give the alignments in the file different names before you read it.
- **A corridor goes on past the end of the design profile, without a word.** Seen in 2026.53.3: the profile ended at 0+200 on +10.00 and the road ran down to +2.00 at 0+400. Let the design profile run from the beginning to the end of the alignment.
- **Labels at the points of a design profile keep the old heights after you change the profile.** Seen in 2026.53.3. `CIV_LABELS_UPDATE` removes them and makes no new ones. **What you can do now:** erase the labels and give `CIV_LABELS AS=<alignment> SOORT=pvi` again.
- **Parking bays along a polyline with an arc** follow its corner points, not the arc.

**Roads with curves**

- **The crossfall of a road is wrong at a few places in and beside curves, without a word.** Seen in 2026.53.0 with a lane of 3.25 m, a crossfall of 2.5 %, a superelevation of 4 % and the standard runoff of 30 m. Check the pavement edges there first.
  - **An S-shaped transition curve shorter than twice the runoff** (30 m as standard, so shorter than 60 m). With 40 m between two curves of 200 m, the right edge lay 11 mm below the axis halfway instead of 81 mm. **What you can do now:** make a copy of the assembly with `CIV_ASSEMBLY NAAM=weg KOPIE=mine`, set `"uitrol": 1` in the file of that copy, and draw the corridor with `PROFIELTYPE=mine`. The edge was then right. Do this only when every curve of the road has a transition curve: one without it then gets its superelevation within 1 m.
  - **Two arcs that bend opposite ways, with a straight shorter than twice the runoff between them** (60 m as standard). With 40 m between two arcs of 200 m, the right edge lay 11 mm below the axis halfway instead of 81 mm, and the left edge jumped 122 mm within 5 m. With 60 m it was right. **What you can do now:** make a copy of the assembly with `CIV_ASSEMBLY NAAM=weg KOPIE=mine`, set `"uitrol"` in the file of that copy to at most half the length of the shortest such straight, and draw the corridor with `PROFIELTYPE=mine`. In the test, 20 made both edges right. Every runoff of that road then gets that short.
  - **A transition curve between two arcs that bend the same way.** From an arc of 400 m over 80 m to an arc of 200 m, the outer edge should stay 130 mm above the axis. It dropped to 44 mm until the end of the curve. A shorter runoff does not help, nor does exploding and joining the axis. **What you can do now:** put short arcs in the LandXML file in place of that transition curve, import it, and draw the corridor again. With 8 arcs of 10 m, from 400 m to 200 m, both edges were right, and the axis lay at most 21 mm beside the real curve.
  - **Between two cross sections.** A corridor has a section every 10 m and at the ends of arcs and curves, but not where the superelevation starts, ends or passes through the normal crossfall. Beside a single arc an edge was up to 15 mm wrong there, and with 10 m of straight between two opposite arcs of 200 m up to 122 mm. **What you can do now:** give `FREQUENTIE=1` with `CIV_CORRIDOR`, also with the other ways here. The runoff is then right to within a metre.
  - **A transition curve that the LandXML file gives in two pieces.** From a straight to 400 m and on to 200 m, the outer edge rose to 130 mm, dropped to 51 mm and rose again. **What you can do now:** give it in the file as one `<Spiral>` and import it again. The heights were then right. Between two arcs that bend the same way, use the short arcs above.

**Sewers**

- **When you mark a whole sewer for removal and draw a new one on the same manholes, the manholes stay marked too.** The bill then counts them as to be removed, and none as new. **What you can do now:** set each manhole that stays back, such as `>CIV_SEWER_UPDATE RIOOL=West PUTNR=P102 STATUS=B` for an existing one, or `STATUS=N` for a new one.
- **Take over GWSW draws a bent sewer straight, and does not say so.** `CIV_SEWER_GWSW` replaces every imported pipe by a straight line from manhole to manhole. In a test of 500 × 500 m in Utrecht, 270 of the 873 imported pipes had a bend. After taking over, 142 pipes lay more than 0.5 m from their real place, 43 more than 2 m and 10 more than 5 m; the largest error was 13.1 m, on a pressure main. **Do not check a design, a clash or a distance against a sewer you took over.** The lines that `GIS_Q_GWSW` draws are in the right place.
  - **What you can do now:** take the sewer over in a copy of your drawing, and keep the drawing with the imported lines for the place. Already taken over? Load the GWSW data in a new drawing with the same project location, and use those lines for the place.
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
