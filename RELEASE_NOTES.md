**New in 2026.53.1 — Open CAD Studio v2026.53**

This version is for Open CAD Studio v2026.53. Do you stay with v2026.52? Then keep [2026.52.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.5).

- **Updating from 2026.53.0:** Open CAD Studio fetches this version by itself shortly after it starts. When the window **Plugins** shows **Restart** ("Opnieuw starten") at Open Infra, click it. Both plugins must then show **v2026.53.1** and **Loaded**.
- **Read "What to do in drawings you already have" below when you use** roads or tracks with an S-shaped transition curve, LandXML, or two imports of the same area.

**Results that were wrong without a word, now repaired**

- **S-shaped transition curves, those that change from left to right or the other way round** (#449). An exported LandXML held a curve that bent one way only: up to 5.7 m off in a curve of 60 m, and its end 28.8 m off after reading it back. It is now right within 0.01 mm in all our tests. The cant of a track and the crossfall of a road stayed on one side over such a curve; both now go through level where the curve changes direction. A curve whose `PI` lies behind its start no longer comes in turned around, and a mirrored curve is read where it is drawn. The program reads every exported transition curve back, and writes nothing when one would lie more than 1 mm off.
- **The IFC of a track has the cant and the speed you gave last** (#442). After `CIV_TRACK AS=…` with another speed or cant the drawing showed the new values and the IFC still got the old ones. A track that begins or ends in a transition curve now has its cant there too (#449). `CIV_TRACK` on a locked layer names that layer and changes nothing, and a line that lies on top of another track no longer takes its marks and labels away.
- **LandXML is read completely, or the answer names what was left out** (#251, #429, #431, #432). Every group of triangles of a surface is read, not only the first: a cut of 167 m³ was 50 m³ in a test. A surface with one point number at two places, or with a triangle that names a point the file does not have, is left out by name. A new version of a surface with the same points and other triangles is read as new. The answer also names a void that the triangles still cover, gaps in an alignment, and the design profile and station equations, which are not read yet.
- **Removing an import leaves what another import also delivered** (#411): two KLIC deliveries, two BGT areas or two files with the same name that overlap. In a test 407 of the 423 elements of a second KLIC delivery were gone. The answer says how many elements stay and which import they belong to now.
- **Updating all sewers leaves an existing sewer as it was measured** (#412). When a manhole was missing, `CIV_SEWER_UPDATE` joined the surveyed pipes on both sides and their levels there were gone. A sewer with existing manholes and pipes only is now left out, and the answer names it. To update it all the same, select it or give `RIOOL=<name>`: the missing manhole comes back as existing, and the pipes keep their levels.
- **`CIV_SIGHT_DISTANCE` says where it could not check the sight** (#328, #329): near the end of the alignment, where there is less road ahead than the required distance. Those stations counted as sufficient. `MAX=` below the required distance is refused.
- **Quantities: what goes around an area is its perimeter, no length** (#436). An area of 20 × 5 m and a line of 30 m on one layer gave a length of 80 m; it is now 30 m, with 50 m in the new column **Perimeter**. A kerb, fence, cable or pipe that happens to close stays a length. The bill of quantities in the drawing names the layers it leaves out, and says that the CSV has them.
- **One erased edge line of a road no longer takes another road out of the quantities** (#427).
- **3D BAG says which buildings have no 3D model** (#437), and draws their outline on the ground. They were left out without a word. Each building has its year, height, volume and roof data under **Properties**. The ceiling of an underpass lies on its own layer and says whether its height was measured or assumed. The answer also says that windows and wall colours are not measured, and how to leave them out: `RAMEN=nee`.
- **`CIV_COMPARE` lists loose lines, blocks, hatches and texts, each with what changed** (#439, #445): "moved 2.00 m (west)", the old and the new text, the old and the new area. They were only counted, and some real changes were called unchanged: a turned block in a drawing in millimetres, or a hatch that got a hole. What moved is one row in place of one removed and one new. A change in its place has its orange mark in view.

**Repaired**

- **"another plugin owns the open undo group"** (#448). A command shortly after the project location was set could be refused with this message: 5 of 20 times in a test with 2026.53.0, and 0 of 20 now. A command waits for the other plugin, at most 30 seconds. When it still cannot go on it writes nothing and says so. One undo takes back one command.
- **An imported zoning plan lies beneath your own work** (#440). Its fills printed over your texts and lines.
- **An alignment keeps the guideline you chose for it** (#425), also when you change it or import its LandXML again, and after you save and open the drawing.
- **Making a sheet set again keeps a note you wrote on a sheet** (#296), and the sheets stay in the PDF register when you switch to another drawing meanwhile. Is the work interrupted halfway? Then the answer says so and names Undo.
- **Two GIS files or services with nearly the same name get a layer of their own** (#152), such as `wegen west.gpkg` and `wegen_west.gpkg`. They landed on one layer.
- **A void that a supplier sends as 0 m between mountains stays empty** (#397). Ground at 0 m in a polder stays ground.

**What to do in drawings you already have.** Opening a drawing moves nothing by itself.

- **Typing a command with a space in it:** start the line with `>`, for example `>GIS_IMPORT_REMOVE LIST`. Most commands in these notes are written without it; the program itself now shows them with it.
- **A road or track with an S-shaped transition curve:**
  1. **Road:** click the axis, type `CIV_CORRIDOR` and give the settings you used before, such as `VERKANTING=`. The road is built from the design profile as it is now. Nothing in the drawing tells you that an old road body still has the wrong crossfall, so do this for every road with such a curve. Then type `CIV_PROFILES_UPDATE`, and calculate the volumes again.
  2. **Track:** the IFC has the right cant at once; export it again. The cant drawn beside the track changes when you give `CIV_TRACK AS=<track>` again with its speed and cant.
  3. **Labels** along the axis stay as they are until you draw them again. They then show two transition curves with the point between them.
  4. **LandXML that an older version exported:** export it again from the drawing, and replace the file you gave to others. Did you import such a file? The line in that drawing is wrong too. Take the original file. When you read such a file again, the answer in most cases names the curve.
- **A track whose speed or cant you changed with `AS=`:** give the same command once more, and export the IFC again.
- **A surface from LandXML:** import the file again and read the answer. Does it name more triangles than before, or a surface that was left out? Then calculate the volumes again.
- **Two imports that overlap, made with 2026.53.0 or older:** import the second one again before you remove the first. Did you remove it already? Import the second one again; it is then complete.
- **3D BAG:** type `CIV_BAG3D` again for the new data and the missing outlines. A building you moved stays where you put it.
- **Sight distance:** type `CIV_SIGHT_DISTANCE` again.
- **The bill of quantities** gets the column Perimeter when it is counted again, and is then 32 mm wider on paper. Look whether something stands close beside it. In the CSV the new column is the last one.
- **A zoning plan that already lies over your work** stays there. Select your own text and lines, type `DRAWORDER` and choose **Front**.
- **An alignment that lost its guideline:** choose it once more with `CIV_DESIGN_CRITERIA`.

**Better**

- **A command you type without the rest asks for it** (#421). `CIV_LANDXML`, `CIV_POINTS_IMPORT`, `CIV_SEWER_IMPORT`, `CIV_KLIC3D` and others open a window to choose the file, `CIV_WATER_LEVEL` asks for the level, and `CIV_JUNCTION` and `CIV_ROUNDABOUT` ask you to click the axes. They answered with a line of syntax.
- **A terrain with breaklines from your survey codes** (#95): `CIV_TIN ROLLEN=GRD:punt;FL:breuklijn;TREE:weg` makes the code FL a breakline and leaves the trees out. `ROLLEN=AUTO` takes the roles from your code table.
- **Faster:** the IFC of a drawing with 100,000 survey points takes 20 s, was 65 s (#435). An alignment, a corridor or a long section in a large drawing keeps the window busy for about a third to half less time (#438). When the height service does not answer, a command stops asking after two questions (#409).
- **A network on which IPv6 does not work no longer makes every fetch wait** (#452). In a test BGT took 4 s, was 83 s.
- **A terrain from AHN may have 275,000 triangles** (#397), was 120,000. Thinning a point cloud keeps the heights where the ground bends.
- **When a map or satellite picture comes back wholly white, black or transparent**, the program says that the supplier sends an empty picture there (#397).

**Known faults, not repaired yet**

They are in 2026.53.0 as well, unless a line says otherwise.

- **The crossfall of a road is wrong at a few places in and beside curves, without a word.** Seen in 2026.53.0 with a lane of 3.25 m, a crossfall of 2.5 %, a superelevation of 4 % and the standard runoff of 30 m. Look at the pavement edges there before you use the heights.
  - **An S-shaped transition curve shorter than twice the runoff** (30 m as standard, so shorter than 60 m). With 40 m between two curves of 200 m, the right edge of the lane lay 10.8 mm below the axis halfway, where it should be 81.3 mm. **What you can do now:** make a copy of the assembly with `CIV_ASSEMBLY NAAM=weg KOPIE=mine`, set `"uitrol": 1` in the file of that copy, and draw the corridor with `PROFIELTYPE=mine`. In the test the edge was then right. Do this only when every curve of the road has a transition curve: a curve without one then gets its superelevation within 1 m.
  - **Two arcs that bend opposite ways, with a straight shorter than twice the runoff between them** (60 m as standard). With 40 m between two arcs of 200 m, the right edge lay 11 mm below the axis halfway, where it should be 81 mm, and the left edge jumped 122 mm in height within 5 m. With 60 m it was right. **What you can do now:** make a copy of the assembly with `CIV_ASSEMBLY NAAM=weg KOPIE=mine`, set `"uitrol"` in the file of that copy to at most half the length of the shortest such straight, and draw the corridor with `PROFIELTYPE=mine`. In the test, 20 made both edges right. Every runoff of that road then gets that short.
  - **A transition curve between two arcs that bend the same way.** From an arc of 400 m over 80 m to an arc of 200 m, the outer edge should stay 130 mm above the axis. It dropped to 44 mm and only came back at the end of the curve. A shorter runoff does not help here, and neither does exploding the axis and joining it again. **What you can do now:** put short arcs in the LandXML file in place of that transition curve, import it, and draw the corridor again. With 8 arcs of 10 m, from 400 m to 200 m, both edges were right, and the axis lay at most 21 mm beside the real curve.
  - **Between two cross sections.** A corridor has a section every 10 m and at the ends of arcs and curves, but not where the superelevation starts, ends or passes through the normal crossfall. Beside a single arc an edge was up to 15 mm wrong there, and with 10 m of straight between two opposite arcs of 200 m up to 122 mm. **What you can do now:** give `FREQUENTIE=1` with `CIV_CORRIDOR`, also when you use one of the other ways here. The runoff is then right to within a metre along the road.
  - **A transition curve that the LandXML file gives in two pieces.** From a straight to 400 m and on to 200 m, the outer edge rose to 130 mm, dropped to 51 mm and rose again. **What you can do now:** give it in the file as one `<Spiral>` and import it again. The heights were then right. Between two arcs that bend the same way, use the short arcs above.
- **Updating the sewers can take measured levels away from an existing sewer.** Three cases are left:
  - **You drew an existing sewer with `CIV_SEWER` and `STATUS=B`.** The program still treats it as new work. An update puts it on the layers for new work, and joins its pipes when a manhole is gone. **What you can do now:** give the status with the update as well, `CIV_SEWER_UPDATE RIOOL=<name> STATUS=B`, and do not erase its manholes.
  - **You dragged the end of a new pipe away from a surveyed manhole.** An update then moves the surveyed manhole and the surveyed pipe along: 3.00 m in our test. The answer says that the manhole moved with its pipe. **What you can do now:** put the end of the pipe back on the manhole before you update. Already updated? Press Ctrl+Z straight after it.
  - **You put a manhole in a surveyed pipe with `INVOEGEN=`.** Both halves become new work, and the answer does not say so. With too little cover both are also laid lower: in a test the levels +3.600 and +3.410 became +3.098 and +2.940. **What you can do now:** press Ctrl+Z straight after it: the surveyed pipe is back with its own levels. Must the manhole stay? Write the measured levels down first.
- **Different products from the library can stand as one line in the quantities.** Products that share one NLCS object are added up, and the line names none of them. Seen in 2026.52.3, 2026.52.4, 2026.52.5 and 2026.53.0: 25.0 m² of clay pavers keiformaat and 12.5 m² of dikformaat became one line of 37.5 m², grass concrete of 100 and of 120 mm became one line of 25.0 m², and a valve of 63 mm and one of 75 mm became one line of 2 pieces. The total is right. **Do not order products on that line.** **What you can do now:** draw a selection window around the objects of one product and type `GIS_QUANTITIES_TABLE`. Do not click them one by one: an object of which you select only the hatch, or one line of a kerb, can be left out. That table has the right figure for that product; write its name beside it, because the table does not. `GIS_QUANTITIES_CSV` always counts the whole drawing.
  - Kerbs and fences of another height are added up as well: 15 m of kerb 150×250 and 10 m of 150×200 became one line of 25.0 m. Seen in 2026.53.0.
  - Designed sewers too, where the NLCS has no layer for the diameter: 30 m of PVC Ø350 and 30 m of Ø450 became "Dwa rioolleiding pvc", 60.0 m. Manholes of Ø800 and Ø1000 always share one line. Seen in 2026.53.0. **What you can do now:** type `CIV_SEWER_EXPORT FORMAAT=CSV`. The file with the pipes gives the diameter and length of each pipe, and the file with the manholes the size of each manhole.
- **`CIV_TIN` with `ROLLEN=` can miss a height conflict on a breakline.** New in this version, because the point roles are (#446). A survey point that lies on a breakline with another height is refused near the origin, but in map coordinates the terrain is made without a word: in a test with a point 10 m too low it ran from 0 to 10 m. **Look at the lowest and highest height in the answer**, and correct such a point in the survey.
- **LandXML:** the answer names these, but the program does not repair them.
  - **The design profile and the station equations of an alignment are not read** (#428). After a station equation the stations in the drawing are not those of the file. The route itself is right. **What you can do now:** draw the long section with `CIV_LONG_PROFILE` and give the design again, for example `CIV_DESIGN_PROFILE PVI=100:10;150:15;200:25`. Without `BOOG=` a point in the middle can get a vertical curve of 50 m. For a station equation, split the alignment in the file at that point and give each part its own start station.
  - **A void that the triangles of the file still cover counts in the volume.** Have it cut out of the triangles themselves in the program that makes the file.
  - **A bloss, a cosine or another transition curve that is not a clothoid is read as a clothoid.**
  - **An export names no coordinate system when the drawing has no project location** (#430). Set it with `GIS_SITE` and export again. The number (`oID`) that an alignment had in the file you imported does not come back.
- **The depths in a KLIC delivery are not used.** In 3D and in sections every depth is assumed. Planned and out-of-use objects lie on the same layers as what is in use; the status is in the object data, and on the label where there is one.
- **Take over GWSW draws a bent sewer straight, and does not say so.** `CIV_SEWER_GWSW` replaces every imported pipe by a straight line from manhole to manhole. In a test of 500 × 500 m in Utrecht, 270 of the 873 imported pipes had a bend. After taking over, 142 pipes lay more than 0.5 m from their real place, 43 more than 2 m and 10 more than 5 m; the largest error was 13.1 m, on a pressure main. **Do not check a design, a clash or a distance against a sewer you took over.** The lines that `GIS_Q_GWSW` draws are in the right place.
  - **What you can do now:** take the sewer over in a copy of your drawing, and keep the drawing with the imported lines for the place. Already taken over? Load the GWSW data in a new drawing with the same project location, and use those lines for the place.
- **Pipes from `GIS_Q_GWSW` lie at height 0 in the drawing.** Properties and `LIST` give elevation 0.0000. That is not their level; the sections do use the right one.
- **`CIV_SEWER` a second time over the same line lays a second sewer on the first one, and says only "connected to" it.** The sewer check then divides the flow over the two pipes, so a pipe that is too small can pass: in a test with 40 l/s the check gave 1 fault before, and 0 with the pipes drawn twice. A sewer export holds the pipes twice as well; the bill of quantities counts them once. **What you can do now:** press Ctrl+Z right after it, once. Did you notice it later? Erase one of the two pipes everywhere they lie on each other, type `CIV_SEWER_UPDATE`, and run the check again.
- **`CIV_SEWER_CHECK` can check another sewer than you asked for when its name has a space.** `RIOOL=GWSW HWA` checks the sewer "GWSW", and nothing says so. In a test that gave 0 errors, where "GWSW HWA" has 17. **Put the name in quotes:** `>CIV_SEWER_CHECK RIOOL="GWSW HWA"`. The names that the program gives to a sewer it takes over from GWSW can have a space.
- **Quantities count egg-shaped sewers from GWSW as round pipes of the same width**, on the layer of the round pipe. Shape, width and height are right in the data of each pipe.
- **In the centre of Utrecht most manholes from GWSW come in twice**, because the data of another municipality holds a copy of them. The text under 2026.52.3 below has a line that takes them out.
- **A last pipe that rises keeps the direction it has in GWSW.** The program cannot tell whether it has settled or was drawn the wrong way. The answer names it, and the check reports the adverse slope. Look at those pipes yourself.
- **In an IFC the body of a sewer pipe that is not round is still round**, with the width as diameter. Do not use that body for a clash check.
- **`GIS_NLCS_REPAIR` stops with "entity Handle(…) is on a locked layer" in a drawing with 3D BAG buildings.** Seen in 2026.53.0. The import locks the layers of its own buildings, and the message does not say which layers it means. **What you can do now:** unlock the three layers whose name begins with `B-XX-OG-BEBOUWING`, and give the command again. It then succeeds.
- **Street names over an aerial photo are almost gone in a PDF.** The BGT import locks their layer, and Open CAD Studio prints a locked layer faded. **Unlock the layer of the street names before you print** (its name ends in `BEBOUWING_STRAATNAAM-T`). They are then black, and still hard to read over dark roofs and water.
- **Quantities can still count a hatched area wrong in a few cases**, without a word:
  - **A ring cut in two, with each half hatched:** 91.11 for 65.97 m². Give both halves a closed outline and erase the two circles.
  - **Two hatches that overlap inside one outline**, or an island hatched as well as the whole around it: the overlap can count twice. Select only the outline and tick **Selected entities only**.
  - **An outline cut by a line, with an island in one part:** the island can stay in the area.
  - **A circle you hatched by selecting it, without its outline:** 0.1% too low.
- **The aerial photo does not go along when you move the drawing or its folder.** Open the drawing in its new place and add the photo again.
- **Two survey points on one spot with different heights: `CIV_TIN` uses one of them and does not say which.** In a test in 2026.53.0 with 10 m and 99 m on one spot, the terrain got the 10. **Compare the numbers in the answer:** "3 points" for "4 selected objects" means that a point was left out. Erase the point that is wrong and make the terrain again.
- **On a drawing sheet a length profile can lie on top of another one, on the screen and in the PDF, and no message says so.** Seen in 2026.53.0: it happens when you placed a length profile just below the road and then create sheets. **What you can do now:** move your own length profile to above the road, clear of the sheet frames (at A1 1:500 they reach about 110 m to each side), select the axis and choose **Create sheets** again. The sheets are redrawn in place. To avoid it, place the length profile above the road, or make the sheets first.
- **Parking bays along a polyline with an arc** follow its corner points, not the arc.

If you come from an older version, read the notes below as well.

**New in 2026.53.0 — Open CAD Studio v2026.53**

**This version is only for Open CAD Studio v2026.53, and that program refuses our earlier versions.** Do you stay with v2026.52? Then keep [2026.52.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.5).

- **After you update Open CAD Studio, the tabs GIS and Civiel (in English: Civil design) are gone at first. Your drawings are intact.** Open CAD Studio fetches the new version by itself, about 136 MB, and puts the tabs back. On a fast line that took half a minute. Leave the program open and do not click **Uninstall** ("Verwijderen") in the window **Plugins**. The new version is there when both plugins show **v2026.53.0** and **Loaded**. Do you see **Restart** ("Opnieuw starten") at Open Infra? Click it. Are the tabs still missing after five minutes? Close the program and start it again.

**Repaired**

- **Sewers from GWSW are no longer all counted as round** (#406). A pipe you take over keeps its shape, width and height. The check counts a rectangular pipe, and an egg-shaped one of 2:3, with its own area: a rectangular pipe of 2000×1000 mm had twice its real capacity. For any other shape it says that velocity and capacity were not checked. GWSW, HydX and CSV give the shape and both sizes, and sections draw it.
- **A settled pipe no longer cuts a sewer in two** (#406). A pipe whose end lies a little higher than its start was turned round, and what comes after it was then checked on its own water only: 33 instead of 100 l/s in a test. It now keeps its direction when the water has no other way, and the check reports the adverse slope. The answer names every pipe that was turned.
- **`BOB=` on a pipe from GWSW does what the answer says** (#406). Before, the pipe kept its measured level. It now becomes a design pipe, and the answer names the measured levels it had. When there is nothing to change, the answer says that and why.
- **A fixed level with `BOB=` no longer makes a sewer pipe dive** (#406). Its other end comes no deeper than without `BOB=`, unless the minimum slope asks for it, and the answer says how much cover is missing.
- **`CIV_KLIC3D` without a file draws the delivery of this drawing** (#420). It took the file this computer had read last, which could be that of another project. It now also knows a delivery you placed with the button. With several deliveries in the drawing, or a file that is gone or holds another delivery, it draws nothing and says why. One exception, seen in 2026.53.0: when an earlier delivery had already drawn everything of the later one, it draws the earlier one and does not mention the later one. The answer starts with the number of the delivery it drew. Give the file with the command to choose: `CIV_KLIC3D "C:\KLIC\delivery.zip"`.
- **KLIC in 3D where no ground height is known** (#420). A cable hung from 0 m NAP there. Now only the part with a known ground is drawn. A text in the drawing marks where the cable stops, and the answer names it. **Do not take such a gap for empty ground.**
- **The bill of quantities no longer leaves out a road when you erased its axis and kept the road body** (#410, #415), except in one rare case that 2026.53.1 repairs (#427).
- **The IFC of a road with a design line has one alignment again** (#414, #418). Every point of the design line came along as an alignment of 3 m.
- **A road keeps the cross section it was drawn with** (#417). With a cross-section type of your own, a junction with that road or drawing the road again was refused on another computer. A junction now also follows the widths you gave with the road, and takes the road body at the crossing, not the one that was drawn last.

**What to do in drawings you already have.** Opening a drawing moves nothing by itself.

- **Typing a command with a space in it:** start the line with `>`, for example `>GIS_IMPORT_REMOVE LIST`. The commands in these notes are written without it. The space bar works as Enter in Open CAD Studio.
- **Do triangles of a road or a terrain lie over your colours or your photo?** Open CAD Studio v2026.53 draws surfaces in plan view in another order. The objects themselves are unchanged. What you draw with this version is right by itself.
  - **A road design:** click the axis, the middle red line, type `CIV_CORRIDOR` and press Enter. This builds the road again from the design as it is now. Did you change the design profile after you drew the road, and must the road stay as it is? Then use the way without our commands, which only changes the order. **Did you give the road its level with `NIVEAU=` or `BOVEN=`, and does the axis have a design profile? Then use that way too.** `CIV_CORRIDOR` would take the levels of the design profile.
  - **An aerial photo with a terrain, without a road design:** place the photo again. Importing the terrain again does not help.
  - **Without our commands:** type `QSELECT`, press Enter, choose the object type **Mesh** ("Maas") and click the button that selects them. Then type `DRAWORDER` and press Enter twice. Objects on a locked layer are skipped.
- **Sewers from GWSW:** an older drawing does not hold the shape of a pipe, nor which pipes were turned. Load the GWSW data and take the sewer over again. The steps are under 2026.52.4 below; they take away what you changed in that sewer yourself.
- **KLIC in 3D:** the first time in an existing drawing, `CIV_KLIC3D` asks for the file, because the program has not kept yet where it is. Give it with the command, such as `CIV_KLIC3D "C:\KLIC\delivery.zip"`, or place the delivery again. Did you use `VERGROOT=` before? Give it again, otherwise the cables come back at their normal size and depth. Draw the 3D again to take out cables that hang from 0 m NAP.
- **IFC of a road with a design line:** export it again.
- **The bill of quantities:** place it again when you erased the axis of a road.
- **A road with a cross-section type of your own:** draw the road body again on the computer that has the type. From then on the drawing holds it.

**Better**

- **Every import says in which coordinate system the data came** (#404): delivered in the system of the drawing, converted and how precisely, or not known and read as that of your project. **"Not known" is worth a look:** the program then cannot tell whether the data lies in its place.
- **Faster in long projects** (#399, #402), measured on 5 km: the IFC takes 6 s (was 11), a terrain from 1.7 million points 17 s (was 24), and updating the profiles with ten sewers 8 s (was 14).
- **Importing survey points is more than twice as fast**, because Open CAD Studio v2026.53 writes our data faster: 20,000 points take about 11 s (was 26 to 29).
- **The view stays where it is when you fetch the only map in the drawing again** (#403). A zoning plan with parts around your project area comes into view.

**Different in Open CAD Studio v2026.53 itself**

- **KLIC in 3D seen from above can show the colour of another cable.** Where objects lie on each other in plan view, Open CAD Studio shows the one that was drawn last, not the highest one. Do not read from the colour which cable lies on top: turn the view, or click the object and look at its layer.
- **When you open a drawing sheet, the tab Indeling (Layout) of Open CAD Studio comes to the front.** Click GIS or Civiel to go back to our buttons.
- **Letters look a little different, and a text can be a few percent narrower or wider than before**, up to 7% on the sheet we measured. Every text on that sheet still fits. In a bill of quantities the longest name now just crosses its column line. The numbers are the same.

**Known faults of 2026.53.0:** see the [page of 2026.53.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.53.0). What is still not repaired stands at the top here.

**New in 2026.52.5 — Open CAD Studio v2026.52**

- **Cross sections and long sections draw the sewers they meet** (#393). Up to v2026.52.4 both left out every sewer, from GWSW and your own, and did not say so. Each sewer now stands at its own invert level, with its system, size, material and level beside it. A sewer whose level is not known is not drawn at a guessed depth: the message and a line under the drawing say how many are missing and why. Manholes are not drawn. A long section that is drawn again keeps every level at its height on the paper, so a design line in it still reads right. **Draw the sections again that you use to judge what lies in the ground**, as described below.
- **The library no longer freezes Open CAD Studio** (#390). That happened when **Area** or **Point info** still waited for a click and you chose **Pick in drawing** or **Insert into drawing**. The library now says that another command is waiting: finish it, or press Esc in the main window, and click the button again.
- **A KLIC delivery drawn by v2026.49.0 or older is replaced when you import it again** (#372). Until now everything was drawn a second time over the old one. What you changed yourself stays, and what the program cannot tell apart stays too and is called uncertain.
- **KLIC in 3D when the height service fails** (#372). Cables were then drawn metres too low, as if the ground lay at 0 m NAP. Such a cable is now not drawn, and the answer names it and says that it is in the delivery. Do not take that for empty ground; import again later. Where the service answers but has no ground height within 80 m inside your project area, that part of the cable is still counted from 0 m NAP. The answer says how many cables: take no levels from the 3D there.
- **A KLIC delivery says what is asked before you dig, and whom to contact** (#405). A red hatched area carried only a code. The answer now names the danger areas first, right after the number of objects drawn, with the operator, the contact details and what is asked. The object data of the area hold the same. To read them, click the red area, click in the first line under **Extended Data** in Properties, press Ctrl+A and Ctrl+C, and paste it in a text editor. You need that when a delivery has more than three different demands, because the answer then names only three. With **Feature attributes (XDATA)** off the area holds no text, and the answer names every demand of the danger areas you import. A delivery that lies wholly outside your project area says so, with the distance; one that lies partly outside does not. No real delivery was at hand for this: it follows the Kadaster's model and its public test delivery, so keep reading the delivery itself.
- **The GIS window shows the whole answer** (#405), and scrolls when it is long. It cut the answer off at the right edge. `GIS_KLIC` opens the page at the KLIC block, and the other button there now says what it does: **Import BGT and cadastre**.
- **BGT in 3D no longer puts objects at 0 m NAP where the ground was not measured** (#375). They stand on the nearest measured ground, up to 80 m away, and the answer says how many. What has no measured ground that near is not drawn, and is named. On a dyke or beside a cutting the nearest ground can be another level than that of the object. The flat objects of `CIV_CITYGML` do the same.
- **Quantities: a building that is also there in 3D counts once** (#373). In a drawing of Dordrecht 2,080 buildings became 1,063. The same goes for every BGT object that is there both flat and in 3D.
- **Quantities: a hatch over a part of an outline counts with that outline** (#373), no longer on top of it. **Areas in drawings you already have can get lower**, down to what is really there: a rectangle of 100 m² with 40 m² of it hatched was 140 and is now 100. **Calculate the quantities again** for a drawing with your own hatches, and place the table again.
- **A swept path follows the arcs of a road, and its button works** (#385). Arcs were cut straight, so a good bend was called not drivable. The button drives the vehicle you last chose in the library along the line you selected or click. **Do not use a swept path along arcs that an earlier version made: erase it and make it again.** The new one does not replace the old one; both are on the layers with `OI-VEEGPAD` in their name.

**What to do in drawings you already have.** Opening a drawing moves nothing by itself.

- **Typing a command with a space in it:** start the line with `>`, for example `>GIS_IMPORT_REMOVE LIST`. The commands in these notes are written without it. The space bar works as Enter in Open CAD Studio, so without the `>` a command does not get what you type after the space. Put a name with a space in quotes, such as `RIOOL="GWSW HWA"`.
- **Cross sections and long sections:** type `CIV_PROFILES_UPDATE`. Sections that meet a sewer are out of date once and are drawn again. What belongs on a layer you locked yourself is drawn on the layer of the frame, and the answer says so. Does the old section already have lines on a layer you locked, then nothing is drawn and the answer asks you to unlock that layer.
  - A sewer that is cut off at the edge of the import area has no level there and is named as missing. Import a larger area to get it.
  - A sewer you took over with **Take over GWSW** is drawn round, also when it is egg-shaped or rectangular, and straight from manhole to manhole. On the import itself shape and place are right.
- **KLIC:** import the delivery again. The steps under 2026.52.3 below for clearing out an old import first are only needed when it was imported with **Feature attributes (XDATA)** off.
  - **The danger areas** get their text when you import the delivery again. They are replaced, not doubled.
  - **3D: give the file of the delivery with the command,** such as `CIV_KLIC3D "C:\KLIC\delivery.zip"`. `CIV_KLIC3D` without a file takes the file that `GIS_KLIC_IMPORT` read last, also when nothing was drawn from it. It does not know the one you placed with the button in the GIS window, so it can draw an earlier delivery. The answer starts with the number of the delivery it drew: check that.
  - **3D, first drawn with v2026.49.0 or older:** `CIV_KLIC3D` can leave old cables beside the new ones, once. The answer then names the command that takes them out, such as `GIS_IMPORT_REMOVE 22G0027001-3D`. That also erases what you changed on those old cables.
  - **"Nothing was drawn"?** Then most of the old elements lie elsewhere than they would now, for example because the project location is different. The answer names the command that takes them out. Import again after that.
- **BGT in 3D:** take a model from v2026.52.3 or older out first, because most of it can stay under the new one, and the quantities then count it twice. Type `GIS_IMPORT_REMOVE LIST`, look for "BGT in 3D", and type `GIS_IMPORT_REMOVE` with the number in front of it. Then type `CIV_BGT3D`. A model made with v2026.52.4 you need not take out: `CIV_BGT3D` replaces what stood at 0 m, or removes and names it when there is no ground for it.
- **Your own pictures and height files with the same file name:** add the first one once more. Both then show their own picture. The answer says that an older map lies under the new one and that you can take it away. That is your other picture: leave it where it is.
- **A design line that stands at the wrong height in a long section:** the text under 2026.52.4 below says how to see it and what to do. A section you draw again with this version keeps the line at its height.
- **A length profile or bill of quantities from an earlier version** does not move or count along by itself. Draw it again for that.
- **The drawing sheet:** make it again with `GIS_SHEET` to get your own layers and all sources on it. Project, subject, number and drawn-by stay as you had them.

**Better**

- **The drawing sheet says what it shows** (#384). Your own layers are in the legend, hidden layers are not, and maps, web services and your own files are among the sources. In an English program the sheet is in English; the names of NLCS groups stay Dutch. The drawing number is open until you give one. When you import more after making the sheet, the program says so once, with the command that makes it again.
- **`GIS_IMPORT_REMOVE` also takes a typed answer** (#405): type the command, and then `LIST`, `FOLDERS` or the number of an import. `GIS_KLIC_IMPORT` without a file name opens the KLIC block in the window.
- **A length profile and a bill of quantities can be read on paper** (#387): black, 2.5 mm, and height labels that stand apart. When the project area grows over them they move below the area, and the command line says so. The bill of quantities counts again after every import. After you draw or erase something yourself it does not.
- **Your own aerial photo or height file goes behind the drawing** (#377), and two files with the same name each keep their own picture.
- **The file buttons in the Civiel tab open files from a folder with a space in its name** (#385).
- **Parking bays may have any width from 1 to 10 m** (#386), and any angle from 30 to 90°. In the Netherlands the message says when a size is not in the table of NEN 2443. Elsewhere it says that depth and aisle come from a Dutch standard: check what applies there.
- **The view stays where it is when you fetch something** (#394). It zoomed out to the whole drawing each time. A file of your own still does that. Is one map image the only object in the drawing, then fetching it again with other settings still goes to the project area. A zoning plan whose parts lie around your project area can stay out of view; Zoom Extents shows it.
- **An aerial photo goes behind the lines, also when you look at another drawing while it loads** (#394).
- **The label of a point stands beside its marker** (#394), no longer on top of it. In a drawing you already have, the labels move when you import that source again.
- **The search field finds "RD 104885 425320"** (#394), as its own example says.
- **The bill of quantities counts the axis of a road once** (#400), also when its road body is drawn. It stood in the bill twice. A cross section type you draw on the sheet with `CIV_ASSEMBLY … PLAATS=` no longer counts as road either.
- **A street name in the BGT no longer stands through itself** (#388), also after **Update BGT**. Import the BGT again to clear it up in a drawing you already have.
- **Drawing the sheets along an alignment again** (`CIV_SHEETS`) is about four times as fast (#392): 24 s became 6 s in a test.
- **Sheets as PDF** (#396): when a file cannot be written, the program says so within seconds, and it no longer reports success while an old PDF is still there.
- **Text in a drawing in feet** could come out about three times too small when a command started while the drawing was still opening (#389).

**Known faults of 2026.52.5:** see the [page of 2026.52.5](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.5). What is still not repaired stands at the top here.

**New in 2026.52.4 — Open CAD Studio v2026.52**

- **KLIC in cross sections: nothing is left out without a word any more** (#366). Earlier versions left out every casing, and every cable and pipe beyond the last measured ground on the right. In a built-up area whole sections could stay empty. **Do not dig or design by a cross section or a 3D model with KLIC that an earlier version made. Draw them again**, as described below.
  - Casings are drawn, as a wider ring. Where the ground was not measured, mostly under a building, a measured height nearby is used, and the answer says for how many crossings.
  - Every ring in a section says "depth assumed", in the drawing itself. The answer says how many crossings have a depth of their own in the delivery that is not used yet.
  - A casing that several networks share takes the deepest of their usual depths. That is still an assumption: do not read it as "nothing above it".
- **KLIC in 3D: right width, and no pipes metres too deep** (#366). The width comes from the delivery, with its unit; a water main of 250 cm was 16 cm wide. A pipe under a building hung from 0 m NAP and now keeps its assumed depth below the ground around it. What lies on or above the ground is drawn at ground level. The answer says which widths and heights were assumed.
- **A second KLIC delivery no longer takes the first one out** (#366). That happened with `.xml` files that you had given another name. The request number now comes from the delivery itself. Precaution areas that an earlier version cut off are cleaned up at the next import, and curves in a route are drawn.
- **Heights from AHN lie in their place** (#370). Where the program reads AHN in cells larger than 0.5 m, a dyke stood too far north and west: 0.25 m with cells of 1 m, 0.5 m with cells of 2 m, and about 1 m with the usual terrain of 5 m. Each height is now the mean of the ground in its own cell. On a dyke the terrain of 5 m was 24 cm off on average and is now 1 cm off. **Make terrains, contours, sections and volumes on slopes and dykes again**, as described below.
- **Sewer check with a pressure or vacuum main** (#364). `CIV_SEWER_CHECK` with a design flow could pass a pipe that is too small when a main from GWSW was in the network. A main now lets through what comes from above, adds nothing of its own, and keeps its direction, also in the exports. **Take such a sewer over from GWSW again**, as described below.
- **Sewer check where a sewer splits or has loops** (#364). What lies above a split was counted again in every branch, so every other pipe in the network was checked on too little. In a town network of 7,446 pipes the flows are now more than twice as high. Every pipe above now counts once. Each branch is still checked on all that comes from above, because how the water divides there is not known; the answer names the manholes. **Run `CIV_SEWER_CHECK` again** for a network that splits anywhere, and look at all its pipes.
- **Drawing a corridor again takes seconds** (#266, #358), where it could take a minute or longer. Sheets, profiles, cross sections and labels are faster too. Drawing the sheets again after you moved an alignment (`CIV_SHEETS`) can still take from half a minute to two minutes. A Civiel command that takes longer than a second shows in the status bar what it is doing.

**What to do in drawings you already have.** Opening a drawing moves nothing by itself.

- **Typing a command with a space in it:** start the line with `>`, for example `>GIS_IMPORT_REMOVE LIST`. The commands below are written without it. The space bar works as Enter in Open CAD Studio, so without the `>` a command does not get what you type after the space. Put a name with a space in quotes, such as `RIOOL="GWSW HWA"`. Did you type `CIV_TIN …` without the `>`? Then a second terrain came over the old one: one Ctrl+Z takes it out.
- **KLIC, in this order:**
  1. **Import the delivery again.** Nothing is drawn twice. Did you last import it with v2026.52.2 or older? Then do it as described under 2026.52.3 below. With v2026.52.3 only the cut-off precaution areas change place; the answer names more objects as updated, because their object data is renewed.
  2. **Cross sections:** type `CIV_PROFILES_UPDATE`. Sections that cross KLIC are out of date once and are drawn again. Look at every section afterwards.
  3. **3D:** type `CIV_KLIC3D` with the file of the delivery behind it, such as `CIV_KLIC3D "C:\KLIC\delivery.zip"`. The new model replaces the old one.
- **Terrain from AHN:** `CIV_INFO` names each terrain with its number, such as `Terrain 1 (AHN4 maaiveld (DTM) every 5 m, 8E)`. Make it again with `CIV_TIN BRON=AHN VERVANGT=8E`, and add `AFSTAND=` if you used your own point distance. Without `VERVANGT=` the new terrain lies over the old one and both count. After that, in this order:
  1. Draw each corridor on that terrain again with `CIV_CORRIDOR` and all its settings. Otherwise the volumes still use the old ground.
  2. Type `CIV_PROFILES_UPDATE`. It draws the profiles and cross sections again and names what else is out of date.
  3. Erase the old volumes, mass haul and contours; those of an earlier version would stay beside the new ones. The mass haul shares its layers with the profiles, so erase it with a window around its own block, not by layer. Then run `CIV_VOLUME`, `CIV_MASS_HAUL` (select the alignment first) and `CIV_CONTOURS` again, and `CIV_VOLUME_TIN` if you had used it. Nothing names the contours or a volume you erased, so think of them yourself.
  4. Draw again what the answer still calls out of date, such as the sheets.
- **Profiles and cross sections straight from AHN:** draw them again with the same command at the same place; the old one is replaced. `CIV_PROFILES_UPDATE` calls them up to date, because it does not ask AHN again.
- **Sewers on AHN:** `CIV_SEWER_CHECK` says beforehand what would move. `CIV_SEWER_UPDATE` then puts the manholes on the new ground and names every pipe whose invert changes, with the old and the new level.
- **Contours in the GIS tab:** run the command again. It replaces what it drew before.
- **BGT in 3D and terrain with an aerial photo:** take the old one out first, because it can stay under the new one.
  1. Type `GIS_IMPORT_REMOVE LIST` and look for "BGT in 3D" and "Terrain with aerial photo" ("Terrein met luchtfoto" in Dutch).
  2. Type `GIS_IMPORT_REMOVE` with the id at the start of that line, for each old one. This also works on locked layers, and the flat BGT stays.
  3. Run the command again. Had you already run it? Then the list shows two lines: remove the one with the older date and run the command once more.
- **Sewers from GWSW:** a sewer that v2026.52.3 or older took over keeps its pressure mains, and pipes without a stated system, as combined sewer. **Did you change that sewer yourself after taking it over**, such as a level or a size? The steps below take those changes away. Keep a copy of the drawing, write the changes down and make them again afterwards. To correct it:
  1. The import locked the layers, and `ERASE` skips what is locked. Type `-LAYER U *`, press Enter and then Esc; this also unlocks layers you locked yourself.
  2. Erase everything of that sewer from GWSW, also the manhole numbers, labels and connection points. Leave the sewers you drew yourself.
  3. Load the GWSW data again and type `CIV_SEWER_GWSW`. Does loading say that objects were in the drawing already? Then something of the old sewer was left: undo, and erase that too.

**Results that were wrong without a word, now repaired**

- **The same command a second time drew everything twice** (#314), so quantities could double: volumes, contours, ponds, catchments, parcels, settlement maps, soil profiles, slope stability, track and turnouts, 3D buildings, CPTs, points files and LandXML. The second result now replaces the first. What you moved or changed yourself stays. In a drawing from an earlier version the old result can stay beside the new one the first time. So erase the old result before you give the command; afterwards the two are hard to tell apart. If `ERASE` leaves it, its layer is locked: type `-LAYER U *`, press Enter and then Esc.
- **A corridor drawn again without its settings became the default road** (#339). The drawing now remembers assembly, widths, targets and stretch. In a drawing from an earlier version only the assembly was kept: give the other settings once more.
- **Finished sheets were replaced by those of another line** (#347) when that line was an offset, a copy, or a second line without a name. Each line now has its own set. A click on a road also finds the alignment it was made for.
- **`GIS_BGT_UPDATE` after you moved the project area** called the previous street removed, put a building you had moved back, and erased your copies (#314). It now leaves both alone. What an earlier version moved to `OI-BGT-REMOVED` by mistake comes back when you update the area where it lies.
- **LandXML in another coordinate system** could land hundreds of kilometres away (#342), and a file in inches was read as metres (#337). Both are converted now, and the message says from which system. `EPSG:code` after the file goes before what the file states.
- **A damaged or incomplete LAS or LAZ** gave part of the terrain (#269). It is now refused.
- **TIFF files** (#351, #368): a GeoTIFF with a rotation of its own was placed straight, and is now refused with the reason. One whose place is that of the cell centres lay half a cell off. In files that store the first pixel in the lowest bit, as some scanners do, heights were wrong. Import such files again.
- **Quantities:** a selection counts only what you selected, also when the command asks for a place (#352). Kinds that cover the same ground, such as parcels and buildings, no longer get one total area (#340). Areas that share one outline, such as flats above each other, count that area once (#364). A block copied exactly onto itself counts once, and a circle drawn as a polyline has its area (#314). Areas with holes from v2026.52.0 lose the area of the hole (#342).
- **An area with a hatch you drew counted twice in the quantities** on layers without an NLCS name, and with an ellipse on every layer; an island in the hatch was added instead of taken off. The outline and its hatch now count once, with the island taken off. A hatch over a part of an outline, or on another layer than its outline, still counts by itself. The few drawings where it still goes wrong are under the known faults below. **Calculate the quantities again** for a drawing with your own hatches, and place the table again.
- **Sewer exports outside the Netherlands** had Dutch coordinates (#341). GWSW and HydX are now refused there, and CSV gives the coordinates of your project.
- **GWSW objects without a stated system**, such as a culvert, were drawn as combined sewer, and a manhole without a size as 1000 mm (#364). They now say "system not given" and "size not given". A DIT sewer is drawn as an infiltration sewer (#341).
- **A new sewer that ends below the existing one** is named, with both levels (#347). A new sewer under a road says on which ground it lies (#339). Two sewers no longer get the same manhole numbers (#352).
- **Gullies and parking bays that stay behind when you make a street wider or narrower** are named (#352). You move them yourself.
- **The border line of a terrain** could run straight across the site (#355). Make the terrain again to correct it.
- **Shapefiles from ArcGIS** lost digits in long numbers, such as parcel 123456789 that became 123456792 (#338). Import the file again and the numbers are put right in place.

**Better**

- **Long profile and Cross sections in the Civiel tab** draw the line you selected. They refused it.
- **Scans and maps** in black and white, with a colour table, or as a `.tif` with a `.tfw` beside it can be placed (#351, #368). So can aerial photos from suppliers that send a few bytes after the picture.
- **A terrain from a point cloud** is made about four times as fast (#269). A scan with low intensities is no longer almost black.
- **Clicks right after each other** all arrive when you place vehicles, benches or parking rows (#339). What a command drew can be undone, also when you did something else meanwhile.
- **Scale and status belong to the drawing** and are back after a restart (#352).
- **Map services that only give GML** can be loaded (#342).
- **The NLCS check** counts reference data on `GIS-` and `OSM-` layers apart, and the base point of a new Dutch drawing lies on its NLCS layer (#364, #340).
- **English sessions:** the product names, materials and sizes of the library are in English, and searching finds both languages (#340, #364). The ribbon tab "Civiel" is called "Civil design".
- **A supplier's server that refuses** is left alone for a while, and the message says until when (#348).
- **A drawing in feet from v2026.52.0** says once how to read its numbers (#294). `GIS_SITE` refuses another coordinate system when the drawing already holds objects.

**Known faults of 2026.52.4:** see the [page of 2026.52.4](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.52.4). What is still not repaired stands at the top here.

**New in 2026.52.3 — Open CAD Studio v2026.52**

- **KLIC deliveries: cables and pipes were missing without a word** (#349). In every earlier version `GIS_KLIC_IMPORT` left out whole kinds of cables, pipes and ducts, and did not say so. In one published test delivery 1,364 of the 2,110 cables and pipes were not drawn. Now every cable, pipe, casing and duct whose place the delivery gives is drawn, also "other" and orphan lines and every stretch of a route. What is not drawn is named in the answer, by kind, with its number and the reason.
  - **Typing a command with a space in it:** start the line with `>`, for example `>GIS_IMPORT_REMOVE LIST`. The commands below are written without it. The space bar works as Enter in Open CAD Studio, so without the `>` a command does not get what you type after the space. Put a name with a space in quotes, such as `RIOOL="GWSW HWA"`.
  - **Drawings you made earlier have the same gaps. Do not dig or design by them.** Import the delivery again. How depends on the version that first drew it:
    - **Ever imported in this drawing with v2026.49.0 or older (before 12 December 2026)? Clear it out first**, also when you imported it again later. Those versions kept no record of what they drew, so importing again would draw every cable a second time, over the old one, and the answer does not say so.
      1. Click an old cable and look at the bottom of the Properties panel. If two cables lie on top of each other, look at both. Is there one without a block **Extended Data**? Then **Feature attributes (XDATA)** was off when you imported. Make a drawing to compare with first. Save your drawing, and save it once more under another name. In that copy, type `-LAYER U *`, press Enter and then Esc, erase everything and import the delivery (step 5). The copy keeps your project location, so every cable comes in the same place as in your own drawing. Save the copy, open your own drawing again and do the next steps there. If the block is there, go on with step 2.
      2. Type `GIS_IMPORT_REMOVE LIST` and look for the lines with the number of the delivery. The first word of such a line is its id: type `GIS_IMPORT_REMOVE` with that id, for each of them. If the list is empty or does not have the delivery, go on with step 3.
      3. An import locks its layers. Type `-LAYER U *`, press Enter and then Esc to unlock them; this also unlocks layers you locked yourself.
      4. Erase what is still there of the delivery, in plan and in 3D. It is on the layers with `-KL-`, `-RI-`, `-ZZ-GRENS-` and `-ZZ-DETAIL1-` in their name. Your own work and other imports, such as sewers from GWSW, can lie on the same layers: to read the number of the delivery, click the object, type `XDATA`, Enter, `L`, Enter, and press F2; it is behind `meldnummer`. If there is no number, the copy of step 1 shows which lines belong to the delivery. Compare the lines, not the labels: a new label can stand elsewhere and say more. Two kinds of old objects look different in the copy. Precaution areas and areas with extra details that were cut off at the edge of your project are whole there: erase the smaller outline and its hatch in your own drawing too. And an old line in the wrong spot (see "not given in RD" below) is not in the copy at all; zoom to the whole drawing to find it. If `ERASE` does nothing, the layer is still locked. Erase labels you moved as well; they come back in their usual place.
      5. Import the same delivery: type `GIS_KLIC`, scroll down to **KLIC delivery**, choose the file with **Browse…** and click **Place delivery in the drawing** (not **OK and import**). Close the window and press F2 in the drawing to read the whole answer.

      Did you already import it again and is everything there twice? The same steps still help.
    - **Only imported with v2026.49.1 or newer?** Open the drawing and import the same delivery once more (`GIS_KLIC`, **KLIC delivery**, **Place delivery in the drawing**). What was missing is added, no cable or pipe is drawn twice, and what you drew or moved yourself stays as it is.
    - The folder watch does not do this for you: it skips a delivery it has read before.
  - **If that drawing also holds the delivery in 3D, remove the old 3D model first**; otherwise it stays under the new one. Type `GIS_IMPORT_REMOVE LIST` and look for the lines with "in 3D" behind the number of the delivery; there can be more than one. The first word of such a line is its id: type `GIS_IMPORT_REMOVE` with that id, for each of them. Then run `CIV_KLIC3D`. Leave the lines without "in 3D" alone, also when there are two for one delivery: together they are your plan. If you cleared out the delivery with the steps above, only `CIV_KLIC3D` is left to do.
  - The answer now says that a delivery is not complete, which operators supplied nothing, how many objects are out of use or only planned, which other deliveries in the same zip were not read, and when a place is not given in RD. Such a place used to be drawn in the wrong spot; if the answer calls old lines uncertain, look at them, unlock the layer that the answer names, and erase them yourself.
  - **Precaution areas can be missing or cut off in a drawing made with v2026.52.1 or v2026.52.2.** Those versions cut them off at the edge of your project, also when the import was not set to cut. Cables outside the project area then stand there without their precaution area. Import the delivery again, as described above.
  - Precaution areas, and areas with extra details, are now drawn whole. One that an earlier version cut off at the edge of your project can stay under the whole one when you import again, with its texts. The answer calls these old pieces uncertain. Precaution areas lie on the layers that end in `ZZ-GRENS-G` (outline) and `ZZ-GRENS-A` (hatch), extra details on those that end in `ZZ-DETAIL1-G` (outline) and `ZZ-DETAIL1-T` (text); the answer names no more than three. Unlock them and erase the old, smaller area. An area that was not cut off can also be there twice, in exactly the same place; erase one of the two. Leave `ZZ-GRENS_WERK` alone: that is the area of your KLIC request.
  - **Look out for orphan lines** (cables and pipes without a known owner). They are now drawn, on the layer of NLCS for them, and NLCS draws them as loose dots 8 mm apart on paper. They are easy to miss; the answer gives their number.
  - A label that you moved yourself keeps its old text, so "out of use" or "planned" does not appear on it. Click the pipe to see its status.
  - "The delivery gives no depth" is only said when that is true.
  - **Not in this version yet:** depths and accuracy from the delivery are not used. **In 3D and in sections the depth is assumed, and in 3D the diameter as well**, also for what lies on or above the ground; the diameter from the delivery is only on the label in plan. Planned and out-of-use objects are on the same layers as what is in use; the status is in the object data, and on the label where there is one. Cabinets, manholes, notes and dimensions are named, not drawn. Layers by status, depth and accuracy follow in a next version.
- **Known fault, repaired in 2026.52.4: cross sections leave out cables, pipes and casings of a KLIC delivery, and KLIC in 3D can lie metres too deep. No message says so.** Earlier versions can have this fault too. **Do not dig or design by the KLIC in a cross section or in 3D. Use the plan, and the delivery itself.**
  - **Cross sections (`CIV_CROSS_SECTIONS`) draw no casings.** In a test none of the nine casings that the sections cross was drawn. They are in the plan.
  - **Cross sections leave out cables and pipes where the ground was not measured.** AHN has holes, mostly under buildings. When there is no measured ground from some point to the right edge of a section, every cable and pipe beyond that point is missing. In a test in a built-up area 3 of 26 crossings with pipes were drawn. The answer counts what it drew and does not say that anything is missing.
    - **How to see it:** the ground line stops before the right edge of the section. Compare every section with the plan, also when the ground line does reach the edge, because of the casings.
    - **What you can do now:** make the sections wider, for example `LINKS=60 RECHTS=60`. In the test all 26 were there then. It only helps when there is measured ground further out on the right, so compare with the plan again.
  - **Nothing in the section says that its depths are assumed**; only the answer of the command does. The depths in the delivery are not used. Write it on the section yourself before you give it to somebody.
  - **KLIC in 3D (`CIV_KLIC3D`) puts a cable at its assumed depth under 0 m NAP where the ground was not measured.** In a test where the ground is at about 3 m above NAP, most of the pipes hung about 3 m too deep. You can see it by a step in the pipe at the edge of a building; where the ground lies near 0 m NAP you see nothing. There is no setting that solves this. Take no heights from the 3D near buildings.
- **Known fault, repaired in 2026.52.4: a second KLIC delivery can take the first one out of the drawing.** It happens when both are `.xml` files that you gave another name, so that the request number is no longer in the name. The answer then starts with `KLIC :` without a number, and says that the source no longer supplies the removed objects. That reason is wrong.
  - **What you can do now:** import the `.zip` as you received it, or keep the name that the Kadaster gave the `.xml` file.
- **Point clouds, terrain and profiles name the right AHN edition** (#346). Where AHN5 has no tile yet the program reads AHN4, but the layer, the file name and the credit still said AHN5. They now say AHN4, or AHN4+AHN5 when both were used. Only the name was wrong here; for a separate fault in AHN heights, see the next point. An older drawing keeps its old name; to see which edition it is, remove the old point cloud first (`GIS_IMPORT_REMOVE LIST`, then `GIS_IMPORT_REMOVE` with its id; one that is not in the list you erase yourself, after unlocking its layer) and load it again; otherwise both stay in the drawing.
- **Known fault, repaired in 2026.52.4: terrain heights from AHN stand too far to the north-west.** Where the program reads AHN in cells larger than 0.5 m, a dyke stands in your drawing north and west of its true place. **Do not take levels on slopes, dykes or banks from the parts named below.** Earlier versions have this fault too, at least from v2026.49.0. Measured in RD against PDOK's own AHN file:

  | Cells | Too far north, and as much too far west | Level on a 1:3 slope, usually | At most |
  |---|---|---|---|
  | 1 m | 0.25 m | 8 cm off | 12 cm |
  | 2 m | 0.5 m | 17 cm off | 24 cm |
  | 5 m | about 1 m | 33 cm off | 47 cm |

  On flat ground you hardly notice it: with cells of 5 m the level is 3 cm off on average.
  - **Not right, cells of 5 m:** a terrain from AHN, unless you chose another point spacing, and everything made from it, such as contours, volumes, profiles and cross sections. **Cells of 2 m:** the terrain with an aerial photo. **Cells of 1 m:** contours in the GIS tab, and what takes its ground straight from AHN in the Civiel tab: profiles, cross sections, sewers, KLIC and BGT in 3D, and boreholes that do not give their own ground level.
  - **Right:** AHN point clouds, and in the GIS tab the spot heights, the height at a point and the profile. These read the cells of 0.5 m.
  - **What you can do now, in a drawing in RD:** make the terrain again with **TIN from AHN: point spacing** at 0.5 m. That terrain is right, and so is what you make from it. It works up to about 120 × 120 m of open ground at a time. For contours in the GIS tab, set **Grid cell** to 0.5 m. KLIC and BGT in 3D have no such setting.
- **Known fault, repaired in 2026.52.4: with a pressure main in the network, the sewer check can pass a pipe that is too small.** It concerns `CIV_SEWER_CHECK` with a design flow (`Q=`, `OPPERVLAK=` or `INWONERS=`) on a sewer taken over from GWSW with `CIV_SEWER_GWSW`. Earlier versions can have this fault too. **Do not rely on "capacity" or on the filling for these networks:**
  - **Networks with a pressure or vacuum main.** The program treats the main as a combined sewer and counts its length as if water ran into it along the way. The gravity pipes before it then get too little flow. Foul or storm water pipes after it get only their own share, without what the main brings. If the file gives levels for the main and it rises, the program also turns it round. Combined pipes after it then get too little flow too.
  - **Networks with a pipe whose system the GWSW file does not state**, such as a culvert. It is treated as a combined sewer too, so foul or storm water pipes after it get too little flow.

  Example, with 40 l/s at the outlet: 60 m of foul sewer, a pressure main of 400 m, then 50 m of foul sewer. Both sewers can carry 15.3 l/s.

  | Pipe | Flow the check uses | Right flow | The check says | Right |
  |---|---|---|---|---|
  | Before the main | 4.7 l/s | 21.8 l/s | large enough | too small |
  | After the main | 3.9 l/s | 40.0 l/s | large enough | too small |

  - **How to see it:** on the sewer that `CIV_SEWER_GWSW` made, the main lies on a layer with `GWA_RIOOLLEIDING` in its name, like a combined sewer. No message tells you so.
  - **What you can do now:** let the program give only the capacities, and work out the flows yourself.
    1. Type `CIV_SEWER_CHECK Q=100000`. Every pipe with a known slope then gets a red text in the drawing, such as `Q 11764.7 > 15.3 l/s`: the last number is its full-pipe capacity. The CSV report that the reply names has the same, as "exceeds the full-pipe capacity 15.3 l/s". Ignore the first number, and ignore a capacity given for the main itself.
    2. For each gravity pipe, add up the length of all gravity pipes that drain through it, its own length included. Count on across the main, but leave out the length of the main itself. Divide by the length of all gravity pipes together and multiply by your flow at the outlet. In the example, before the main: 60 / 110 × 40 = 21.8 l/s. This holds for a network with one outlet. Water that the main brings from outside your drawing comes on top.
    3. A pipe is too small when that flow is larger than its capacity.

    Deleting the main and checking the parts apart is not safe: pipes after the main still get too little flow.
  - **Do not send an export of such a network back to the municipality.** In GWSW, HydX and CSV the main, and a pipe whose system was not stated, leave as a combined sewer.
- **Known fault, repaired in 2026.52.4 for a sewer that splits, not for a settled pipe: the sewer check can also pass a pipe that is too small when the sewer splits, or when a pipe has settled.** It concerns `CIV_SEWER_CHECK` with a design flow, as above, but here without a pressure main.
  - **A sewer that splits or has loops.** What lies upstream of a split is counted again in every branch, so the total is too high and other pipes in the same network get too little flow. The more loops, the larger the error. Example: 100 m of sewer that feeds two pipes of 100 m, with 50 l/s in all. The pipe before the split gets 12.5 l/s and passes; it should get 16.7 l/s, more than the 15.3 l/s it can carry. With three loops one after the other the pipe got 6.4 l/s where 17.7 l/s is right.
  - **A settled pipe in a sewer from GWSW.** When the end of a gravity pipe lies more than 1 mm higher than its start, `CIV_SEWER_GWSW` turns the pipe round and does not say so. What lies before it then no longer reaches the pipes after it. Example, with 40 l/s at the outlet: 60 m, then 50 m that rises 3 cm, then 50 m. The last pipe gets 12.5 l/s and passes; it should get 40 l/s, and it can carry 15.3 l/s.
  - **How to see a turned pipe:** its manholes are in the wrong order in its name, such as K3-K2 instead of K2-K3, and the check says that its slope is too flat.
  - **What you can do now:** let the program give the capacities with `CIV_SEWER_CHECK Q=100000`, as described above, and compare them with flows you worked out yourself. Follow the direction in which the water really runs, and at a split decide yourself how the flow divides.
- **Known fault, not repaired yet: the sewer check counts every pipe as round.** An egg-shaped, rectangular or arched pipe that you took over from GWSW with `CIV_SEWER_GWSW` gets the capacity of a round pipe of its width. **A wide, low pipe that is too small can pass.** Example, 100 m of concrete at 1:500:

  | Pipe, width × height | Right capacity | The check uses |
  |---|---|---|
  | Rectangle, 2000 × 1000 mm | 2,937 l/s | 5,962 l/s |
  | Rectangle, 1000 × 2000 mm | 2,937 l/s | 959 l/s |
  | Egg, 300 × 450 mm | 63 l/s | 39 l/s |

  - An export of such a sewer to GWSW also says round. **Do not send it back to the municipality.**
  - **What you can do now:** look at the shape before you take the sewer over: click the pipe that `GIS_Q_GWSW` or `CIV_SEWER_IMPORT` drew and read `vorm_leiding`, `breedte_leiding` and `hoogte_leiding`. After taking over, that is gone. Work out the capacity of pipes that are not round yourself.
- **Known fault, repaired in 2026.52.4: quantities count an area twice when you drew a hatch in it.** A rectangle of 10 × 10 m with a hatch then gives 2 pieces and 200 m² instead of 1 piece and 100 m². No message says so. It happens on layers without an NLCS name, and with an ellipse also on NLCS layers. A circle with a hatch counts as 2 pieces, with the right area. It is in the window, the CSV file and the table in the drawing. Areas from the BGT and from the library of the Civiel tab count right.
  - **An island in the hatch is added instead of taken off**, on NLCS layers too: a hatch of 10 × 10 m with an island of 4 × 4 m gives 116 m² instead of 84 m². Work out such an area yourself.
  - **What you can do now:** select only the outlines, not the hatches, open **Quantities**, tick **Selected entities only** and click **Calculate**. The figures are then right, except for an area with an island. This does not work for the table in the drawing: `GIS_QUANTITIES_TABLE` counts everything, also with a selection.
  - **Or put the hatches on a layer of their own.** Outline and hatch then each get a row. Use the row of the outline and do not add the two up. The hatch of a circle shows 0 m² there.
- **Known fault, not repaired yet: take over GWSW draws a bent sewer straight, and does not say so.** `CIV_SEWER_GWSW` replaces every imported pipe by a straight line from manhole to manhole. In a test of 500 × 500 m in Utrecht, 270 of the 873 imported pipes had a bend. After taking over, 142 pipes lay more than 0.5 m from their real place, 43 more than 2 m and 10 more than 5 m; the largest error was 13.1 m, on a pressure main. **Do not check a design, a clash or a distance against a sewer you took over.** The lines that `GIS_Q_GWSW` draws are in the right place.
  - **What you can do now:** take the sewer over in a copy of your drawing, and keep the drawing with the imported lines for the place. Already taken over? Load the GWSW data in a new drawing with the same project location, and use those lines for the place.
- **Known fault, not repaired yet: a new invert for a manhole of a sewer from GWSW is not used.** `CIV_SEWER_UPDATE PUTNR=K1 BOB=3.40` answers "manhole K1: invert +3.40", but the pipes you took over with `CIV_SEWER_GWSW` keep the levels they had. **Look at the invert in the drawing after such a change**, and do not go by the answer.
- **Known fault, not repaired yet: in the centre of Utrecht most manholes come in twice.** The sewer data (GWSW) of "Barneveld" holds an old copy of that area, and `GIS_Q_GWSW` draws it on top of Utrecht's own. In a test area of 500 × 500 m that gave 983 points and 292 names too many, so manholes, gullies and pumps are counted far too high. The lengths of the pipes are right. We have only seen it there.
  - **How to see it:** click a manhole and look in the properties under the extended data. The first row, `OPENINFRA`, holds the name of the data set: `…dataset=Barneveld`, where Utrecht's own says `dataset=Utrecht` or `dataset=Utrecht_Aansluitingen`. Make the panel wider if the text is cut off.
  - **What you can do now:** save your drawing, paste this line on the command line and press Enter. It erases only what came from Barneveld and answers with the number of objects. In our test that was 1,275, and everything of Utrecht stayed. One Ctrl+Z brings it back. The sewer layers (`B-XX-RI-…`) are unlocked after it; lock them again if you want. Do this again after you fetch the sewers again.

    ```
    (progn (command "_.-LAYER" "_UNLOCK" "B-XX-RI-*" "") (setq n 0 i 0 s (ssget "_X" '((-3 ("OPENINFRA"))))) (repeat (sslength s) (setq e (ssname s i) i (1+ i)) (if (wcmatch (strcase (vl-prin1-to-string (assoc -3 (entget e '("OPENINFRA"))))) "*DATASET=BARNEVELD*") (progn (entdel e) (setq n (1+ n))))) n)
    ```
- **Known fault, not repaired yet: quantities count egg-shaped sewers from GWSW as round pipes.** `GIS_Q_GWSW` puts a concrete egg of 300 × 450 mm on the layer of a round pipe of 300 mm, and the quantities have no row of their own for it. In a test area "beton 300" gave 87 pieces and 2,406.9 m; in the middle of it 14 of the 41 pipes in that row were egg-shaped. **Do not order pipes on that row.** Click a pipe to see its shape, width and height: those are right in its data.
- **Known fault, repaired in 2026.52.4: some height files (TIFF) come in with wrong heights.** It concerns uncompressed files that store the first pixel in the lowest bit; some scanners and programs write them. No message says so. Heights of 5 to 25 m came in as 0, 40.20 m as 33.05 and 100.30 m as 36.90. Greys in a picture stored that way are wrong too. Other TIFF files are read right.
  - **How to see it:** the answer names the lowest and highest height; compare those with what you expect. `tiffinfo file.tif` says `FillOrder: lsb-to-msb` for such a file.
  - **What you can do now:** let GDAL write the file again, with `gdal_translate in.tif out.tif`, and import the new file. Do not use `tiffcp`: that throws the position away.
- **Known fault, repaired in 2026.52.4: a picture that got its colour table later, with GDAL, comes in almost black.** No message says so.
- **Known fault, not repaired yet: the aerial photo does not go along with the drawing.** The drawing keeps the full path of the photo. After you move the project folder, or save the drawing in another folder, you or the person you send it to can see an empty frame. **DWG with GEODATA** has the same fault. Nothing says so.
  - **What you can do now:** open the drawing in its new place and add the photo again.
- **Known fault, repaired in 2026.52.4: drawing a corridor again can take a minute or longer.** This happens when you draw a corridor (`CIV_CORRIDOR`) over a stretch that already has one. On a street of about 220 m one command took 40 to 98 seconds, and three given one after the other were all ready within 3 minutes. **On a long road it can take far longer:** on an alignment of 1.2 km that had been moved, the command was still busy after more than 20 minutes in one test, when the test was stopped. We have not seen it finish; we expect it can take most of an hour. The program stayed usable meanwhile. A stretch that has no corridor yet is drawn in about 5 seconds. Updating the profiles after you moved an alignment (`CIV_PROFILES_UPDATE`) can be slow too: 24 seconds in the same drawing.
  - **What you can do now:** save your drawing first. On a short street, wait: the corridor comes, also when nothing seems to happen for a few minutes, and you can zoom and pan meanwhile. On a long road, better wait for the next version before you draw a corridor again that is already in the file. Did you draw it just now and do you want it different? Undo it first with Ctrl+Z, and then draw it again. That takes about 5 seconds. Do you also want to move the alignment? Undo the corridor first, then move the alignment, then draw the corridor again: on the road of 1.2 km that took 16 to 17 seconds. If you did something else after the corridor, Ctrl+Z takes that back first. The next version of the plugin draws a corridor again in 5 to 11 seconds in our tests, the long road included, and updates those profiles in about 7.
- **Known fault, repaired in 2026.52.4: Long profile and Cross sections in the Civiel tab refuse the line you selected.** You click the place, and the program asks you to select an alignment first.
  - **What you can do now:** click the line once, not on one of its blue squares. Click in the command line and type `>CIV_LONG_PROFILE PLAATS=101300,442000` or `>CIV_CROSS_SECTIONS PLAATS=101300,441800`, with your own coordinates: the bottom left corner of the profile, or the top left corner of the sections.
- Nothing else changed since v2026.52.2. If you come from an older version, read the notes below as well. In the Plugin Manager, click **Update** once: it renews the GIS and the Civiel plugin together. Then restart Open CAD Studio.

**New in 2026.52.2 — Open CAD Studio v2026.52**

- **3D buildings from the 3D BAG work again** (#333). The 3D BAG moved to a new address on 23 December 2026, and since then `CIV_BAG3D` and `CIV_3DMODEL` got no buildings in any earlier version. Buildings you already have in a drawing are not affected.
- **Building heights in new CityJSON files from the 3D BAG** (#333). Files the 3D BAG published since that day name the ground and roof level differently, so the object data of an imported building had no height. If you imported such a file and need the heights, erase those buildings first and then import the file again; otherwise every building stands there twice. Files from before that day work as they did.
- Nothing else changed since v2026.52.1. If you come from an older version, read the notes of v2026.52.1 below as well. In the Plugin Manager, click **Update** once: it renews the GIS and the Civiel plugin together. Then restart Open CAD Studio.

**New in 2026.52.1 — Open CAD Studio v2026.52**

- **For Open CAD Studio v2026.52** (plugin API 81), the same version as v2026.52.0. In the Plugin Manager, click **Update** once: it renews the GIS and the Civiel plugin together. Then restart Open CAD Studio. Your settings and own servers stay as they are.

**Check these in drawings you already have.** Opening a drawing moves nothing and changes no numbers in it.

- **Positions in Canada, Spain, the United States, Puerto Rico, Guam, American Samoa, Norway and Finland** (#287, #302): data converted from an older national coordinate system to today's now uses the official correction file of the country itself. It used to land up to about 3 m away: 0.2 to 2.2 m in Norway (NGO 1948), about 0.6 m in Finland (KKJ). In Thunder Bay it was 19 m (NAD27), on Guam 300 m (Guam 1963) and in American Samoa 560 m (American Samoa 1962). What you imported earlier stays where it is, so old and new work can lie that far apart. To bring a drawing up to date:
  1. Make sure you still have the file, or can still reach the web service.
  2. Type `GIS_IMPORT_REMOVE` and pick an element of the old import. Only what that import drew goes; an element you moved or reshaped stays, and the reply says how many did. Another layer, colour or line style you gave an imported element is lost, so note those first. If part of the import is still there, pick that too; `GIS_IMPORT_REMOVE LIST` shows what is left, with dates. An import made with v2026.49.0 or older is not on record: erase that one yourself, for example by its layers.
  3. Import the same file or layer again. It now lands in the right place.

  Work you drew on top of the old import does not move along, and a map image has to be loaded again. The first conversion downloads the correction file. Data that already was in the coordinate system of the project is not affected, and neither is the Netherlands.
- **Projects outside the Netherlands placed by coordinates** (#303): `GIS_SITE <lon> <lat>` without an EPSG code used the Dutch system wherever the place was. Sizes are then too large: 1 m per km in Paris, 4 m in Dublin, 9 m in Barcelona. The system that the location window recommended was that of the country next door in Barcelona, Bilbao, Dublin, Annecy and Como, up to 3 m per km off. Type `GIS_LOCATION` to see which system a drawing has. It keeps that system; to change it, start a new drawing with the right one and import again.
- **Totals of quantities can be lower** (#284): holes are taken off an area, a hatch and its outline count once, a survey point, height or sounding counts as one piece, and a manhole is a piece instead of square metres. A project of 300 × 300 m counted 91,312 m² of ground; it is 90,000 m². In older drawings that goes for BGT areas; an area with a hole from another source, such as OpenStreetMap, keeps its old total until you import it again.
- **Quantities of new roads change** (#282): paving was counted as 0 m² and 0 m³ and now has its area and volume. A kerb was counted once for every line it is drawn with and now counts once. Make the lists of a road design again. The quantities list has two new columns at the end, material and volume.
- **Sewers you designed in v2026.52.0** (#282, #309): a new pipe is now laid with less digging. An existing sewer keeps its inverts: `CIV_SEWER_UPDATE` lays a pipe again only when your change or other ground reaches it, and lists every other pipe that moved with its old and new inverts. A pipe that stays with too little cover is named. If you laid a sewer with `STAP=`, give the same `STAP=` when you update it; without it, pipes on uneven ground can move. To lay an old pipe the new way, name it: `CIV_SEWER_UPDATE RIOOL=<name> LEIDING=<pipe>`.
- **Heights from files in feet** (#308): the heights of a CityJSON, CityGML, GeoTIFF, `.asc`, point cloud or survey file in feet were not converted, so in a project in metres they came out 3.28 times too tall. They are now in metres, and when the file does not name its height unit the message says which one was assumed. Import such a file again. A drawing in feet from an earlier version keeps the heights of the file.
- **Ground under sewers, sections and corridors you already have** (#311, #313, #320): what you laid or drew earlier keeps the height source it was made on, also close to the Dutch border. Updating it or drawing it again does not move it to another source, and when that source gives no heights the update is refused and nothing moves. `REFERENTIE=AUTO` chooses a source anew, and the reply names the old and the new one. A sewer that was laid with `MAAIVELD=AHN` where v2026.52.0 used worldwide heights instead is not updated until you do that. If the terrain model a sewer was laid on is no longer in the drawing, the ground can still change; the reply says so. For new work the AHN is chosen when the centre of the project lies in the Netherlands.
- **Sewers taken over from GWSW** (#282, #245): an existing pipe without an invert level in the source got an invented one, marked `bob_van_geschat=ja` or `bob_naar_geschat=ja` in its object data. It now stays unknown. To repair a drawing: unlock the layers, erase that sewer, load the GWSW data again and type `CIV_SEWER_GWSW`. Without erasing it first nothing is added.
- **Point clouds** (#271): since v2026.49.1 an import could end with "OCS did not return the attached point cloud" while the cloud was in the drawing, once for every try. Erase the extra ones. A cloud imported while another UCS was active is in the wrong place: erase it and import it again.
- **Folder names of your PC** (#279): a drawing kept the full path of a file you imported, and printed it on drawing sheets. New imports keep the file name only. To clean an older drawing before you send it, type `GIS_IMPORT_REMOVE FOLDERS` and save. The `.bak` copy next to it still holds the old path.
- **English sessions** (#284, #298): messages and reports are in English; names of NLCS objects, materials and some report files stay Dutch. Numbers use a decimal point. The quantities list is now `quantities.csv` in place of `hoeveelheden.csv`, with English headings and commas between its columns instead of semicolons. Change a script or spreadsheet that reads it.

**Better**

- **Importing again no longer doubles the drawing** (#280): what is still current stays, what changed is replaced, and what you moved or edited is kept. This covers BGT, parcels, KLIC, heights, contours, WFS, OpenStreetMap, map images, zoning plans, drawing sheets and files, also in drawings made with v2026.52.0. When it is not certain that an old object is the same, both stay and the message says so.
- **A height source that does not answer** (#320): a corridor drawn again at such a moment lost its slopes, and the reply said 0 m³ and ok. With half of the ground read, lengths, volumes and slopes came out too small without a word. Such a drawing is now refused and the old one stays as it was; try again later. A LandXML export says which ground line it left out. If a road or plateau you drew earlier misses slopes or shows 0 m³, draw it again.
- **The library window places again** (#280, #315): vehicles and infrastructure objects placed nothing, or an empty object when you placed several quickly after each other. A KLIC delivery has its own button that brings the delivery only.
- **Shapefiles in any code page** (#289): files that name code page 1252 were refused, and street names could come out as `K�nigstra�e`. Import a file with such names again.
- **PDOK aerial photo** (#297): areas such as 58.4 × 81.1 m got no photo.
- **New projects in feet** (#260): lengths, slopes, sizes and heights are calculated in metres, and library objects have their real size. This holds for drawings you start with this version. A drawing in feet from an earlier version still counts one foot as one metre in lengths, areas, volumes and heights: start a new drawing for new work. Give the drawing the same kind of foot as its coordinate system: with ordinary feet in a system in US survey feet, such as New York (EPSG:2263), or the other way round, positions are about 2 ft off.
- **Sewers in stages** (#245): the next street joins the first one at their shared manhole, and measured inverts stay as measured.
- **Roads and terrain** (#282): a junction or corridor drawn again replaces the old one. `CIV_PROFILES_UPDATE CONTROLE` names every corridor, junction, sewer and sheet set that is out of date.
- **Two languages on one drawing** (#307): a road that a colleague redraws with the program in another language keeps its identity, so a comparison no longer shows parts of it as removed and new.
- **Exports** (#268, #274, #298): when you import a GeoPackage or GeoJSON export again, symbol values, holes, draw order and layer styles come back. A hole in an area is written as a hole, so other programs count the right area. An old export is replaced only when the new one is complete.
- **Faster** (#256, #257, #264, #265, #267): downloads run side by side, and removing an import of 12,000 areas or writing it to a GeoPackage takes seconds and took minutes. A BGT download with more than 50,000 objects of one kind is refused; choose a smaller area.
- **An empty picture is named** (#301): when a service answers with a map image without a single visible pixel, the message says so.
- **Location** (#254, #281, #303): the address search finds Paris and London. `GIS_SITE` refuses swapped coordinates, and says how accurate the conversion is or that this is unknown.

**Also changed**

- One Western Australian utilities service left the catalogue, because its terms do not allow this use (#277). What you imported from it stays in your drawing.
- Going back to v2026.52.0: click **Uninstall** in the Plugin Manager on both Open Infra plugins, choose v2026.52.0 in the list that then appears, click **Install** and restart. Your settings stay, and drawings saved with this version open in it. One exception: a project in feet started with this version. v2026.52.0 puts new work in it in the wrong place, so do not continue it there.

**New in 2026.52.0 — Open CAD Studio v2026.52**

- **Requires Open CAD Studio v2026.52** (plugin API 81), the release it is built and tested against; neither the GIS nor the Civiel plugin loads in older versions. For other versions, see the compatibility table in the [README](https://github.com/OpenAEC-Foundation/Open-Infra-Studio#readme). For Open CAD Studio v2026.51, download [Open Infra Studio v2026.51.1](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.51.1).
- Keep the identity of sewer objects through GWSW and back (#239).
- Draw in model space while a sheet is active, and bring the person back to the sheet (#243).
- Know the EPSG and Esri coordinate systems (about 10,700) without a connection, and convert between those the converter supports; a system it cannot convert is refused with the reason (#241).
- Load the Windows plugins without Microsoft's runtime installed (#244).
- Compare the drawing with another version or a returned GWSW file (#242).

**New in 2026.51.1 — Open CAD Studio v2026.51**

- **Loads in Open CAD Studio v2026.51.** That release was built with rustc 1.100.1 and loads only plugins built with the same compiler, so it refused v2026.51.0 (built with 1.99.1) and kept the older plugin. `rust-toolchain.toml` now holds the host's compiler, read from its released binary when a new host is pinned, and a release with another compiler stops before it is built.
- Keep the selected WMS layers and WFS feature type from catalogue to drawing (#230).
- Keep survey heights traceable from the drawing through terrain, sewer design and export (#232).
- Read described survey deliveries as native survey points, only through transformations that can be vouched for (#233).
- Give every object a persistent identity that survives a rename, a copy and a recalculation (#234).
- AGENTS: the pull request rules live in the repository (#225).
- Read the existing ground one way in every tool, as an ordered stack of survey deliveries (#235).
- Write down what we are building, in what order, and when a step is done (#236).
- Remove agent-facing text and code comments, and keep them out (#237).
- Replace a tool's earlier result when it runs again, in one undo step (#238).

**New in 2026.51.0 — Open CAD Studio v2026.51**

- **Requires Open CAD Studio v2026.51** (plugin API 66), the release it is built and tested against; neither the GIS nor the Civiel plugin loads in older versions. For other versions, see the compatibility table in the [README](https://github.com/OpenAEC-Foundation/Open-Infra-Studio#readme). For Open CAD Studio v2026.49, download [Open Infra Studio v2026.49.1](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.49.1).
- docs: explain the design ambition and walk through a street in Dordrecht (#226).
- Publish the Open Infra Studio vision in English and Dutch (#227).
- Keep survey heights and library objects consistent across GIS and civil workflows (#228).
- Extend the Open Infra vision from the area model to structural detailing (#229).
- tests: one integration test program instead of nineteen (#223).

**New in 2026.49.1 — Open CAD Studio v2026.49**

- **Requires Open CAD Studio v2026.49** (plugin API 46), the release it is built and tested against; neither the GIS nor the Civiel plugin loads in older versions. For other versions, see the compatibility table in the [README](https://github.com/OpenAEC-Foundation/Open-Infra-Studio#readme). For Open CAD Studio v2026.48, download [Open Infra Studio v2026.49.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.49.0).
- Follow a new Open CAD Studio release automatically: pin PR, tag and release (#185).
- Ask in a popup before an AHN point cloud or WMS import over its limit (#193).
- fix: the sheet legend lists the drawing's layers in the map window (#190).
- OSM import: current Overpass servers, backoff and a per-server error (#196).
- Browse buttons for path fields; clipboard and links in the GIS workbench (#209).
- Read GML arcs and reversed curves in IMRO and GML imports (#210).
- fix: install the BGT mutation e2e plugins with scripts/install.sh (#212).
- Keep what profiles and cross sections plot out of the map export and quantities (#214).
- fix: start the Open CAD Studio release the plugins are pinned to in e2e tests (#215).
- Export a hatch bounded by elliptic edges as its area (#213).
- docs: add AGENTS.md with the rule for when a test may be written (#216).
- Quick maps pick their resolution from the area (10 cm for a site, not 25) (#197).
- Offer commands, run and status as plugin AI tools (#188).
- Put each import in its own layer group (#143) (#149).
- OSM import: themes from OpenFreeMap vector tiles (#198).
- Services: cap a WMS resolution so the reprojected source fits too (#217).
- fix: one rule for sheet and annotation layers (#191).
- OSM: the map shows a test only for the site, themes and clipping it fetched (#219).
- Restore #188, which the merge of main into #149 dropped (#218).
- Remove an import by its own record: GIS_IMPORT_REMOVE (#143) (#205).
- Fix main's test build: #205's test targets need the write policy (#221).
- Restore a drawing from its Open Infra GeoPackage or GeoJSON export. When importing a GeoPackage, Open Infra reads vector tables that share the first vector table’s coordinate system together. Select tables in other coordinate systems separately (#194).

**New in 2026.49.0 — Open CAD Studio v2026.48, large WMS images and survey code tables**

- **For Open CAD Studio v2026.48** (#181, plugin API 33): both plugins are built against the plugin API and data format of v2026.48. Neither loads in older versions, and a later Open CAD Studio release can need a new Open Infra Studio release: the table under *Installing* in the README lists the download for each version. For Open CAD Studio v2026.47, download [Open Infra Studio v2026.48.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.48.0).
- **Large WMS images after confirmation** (#176): a WMS import above 64 million pixels is no longer blocked. The import page warns that the image can use a lot of memory and offers **Import anyway**. The confirmation applies only to that request: changing the location, size, resolution, format, server or layer clears it. Tile servers (XYZ) keep their limit of 4096 pixels on the long side, and the import page now shows the size after that limit.
- **Server filter in the GIS workbench** (#175): clicking the filter field of the predefined-server list on the WMS/TMS and WFS pages no longer closes the list, so you can type to filter. Picking a server still closes it.
- **Clearer AHN profile errors** (#178): a profile whose sample points get no AHN heights now says so and names water as the likely cause; the ground model (DTM) also has no heights under buildings. The old message wrongly suggested the line was outside the Netherlands. A route without length, such as the same point twice, now asks for two distinct points, for AHN and Terrain Tiles alike. The "Profile:" error prefix follows the language setting.
- **Survey points with a custom code table** (#168, #169, #155 partly): an empty code in a custom code table is skipped with a warning in the command result, and the valid codes are still applied. A symbol no longer gets an empty object record that made the saved DWG unreadable. `CIV_POINTS_IMPORT CODES=JA` now checks before it writes any point that the code table can be read and has at least one code. A table without any code is refused before the import, so it leaves no points behind, and importing again after fixing it does not double them. A code that refers to an invalid NLCS definition is still found only after the points are written (known bug 183).

**New in 2026.48.0 — Open CAD Studio v2026.47, drawing location and import fixes**

- **Requires Open CAD Studio v2026.47 or newer** (#161, plugin API 28). Neither the GIS nor the Civiel plugin loads in older versions. For Open CAD Studio v2026.46, download [Open Infra Studio v2026.47.0](https://github.com/OpenAEC-Foundation/Open-Infra-Studio/releases/tag/v2026.47.0).
- **Commands** (#128): the GIS and Civiel command names are now English. The old names remain aliases. Standalone buttons saved in the Quick Access Toolbar keep working. A menu button you pinned shows its default option after the update. Choose your option again.
- **GEODATA in the drawing itself** (#129, #8): storing the project location now also sets the drawing's GEODATA with the current drawing units. An ordinary save writes that GEODATA into the DWG. If Open CAD Studio refuses the coordinate system, Open Infra still stores the project location, removes any old GEODATA and shows a warning. The project location and GEODATA are one undo step.
- **Existing drawings**: a drawing whose location was set before this release gets GEODATA at the next change of its location. Opening it changes nothing.
- **`GIS_GEODATA`** stays as an export: it writes a copy (DWG or DXF) with GEODATA, for a drawing you do not want to change.
- **GIS workbench** (#130, #131, #147): close and reopen the workbench with its settings and preview kept for each drawing. The fixed controls and messages follow the Dutch or English language setting. GIS and Civiel commands can run immediately after a drawing opens.
- **Sharper aerial photos and continuous WMS maps** (#133, #134): PDOK aerial imports use the 8 cm source resolution where the import size allows. Adjacent WMS tiles share a pixel grid so they meet without gaps. Unavailable parts are reported and left transparent.
- **Imported layers and Undo** (#136, #141): imported layers are locked by default, with a setting under **Localisation → Application**. Undo removes the drawing objects from an import together. Map stacking can take a separate Undo step.
- **WFS object data** (#139): imported features carry their source fields, such as the construction year and identifier of a BAG building, under **Properties → Extended Data**.
- **Drawing sheets and legends** (#142): samples go on the sheet's legend layer and show the colour, lineweight and linetype of the layer they describe. In large drawings the legend can fall back to the standard NLCS pens. Removing the sheet's layers now removes its samples too. When a sheet set is regenerated, Open Infra writes the new model-space part before removing the old one, including on locked sheet layers.
- **Map stacking** (#145): importing another map normally keeps the order of existing rasters and puts the new map above them and behind the vector objects. If the drawing snapshot cannot be read, the import falls back to object order and may reorder rasters that were previously rearranged.
- **Saving imported geometry** (#153, #155 partly): importing an attribute-free GIS file, such as a CSV with only x and y, no longer writes empty object data that makes the saved DWG unreadable. An unnamed plateau, slope or edge line gets a default name. Saving an existing DXF with empty object data as DWG still needs a codec fix.
- **MCP and Flatpak** (#157): the MCP server finds Open CAD Studio windows installed through Flatpak on Linux. If a configured window name matches none of the open windows, the server reports the problem.
- **Point clouds** (#158): files with spaces in the path attach on their GIS layer. Open Infra places the new cloud at the world origin even when the drawing uses a moved coordinate system. A cloud that the host attaches locked can still require manual correction (known bug 177).
- **Decimal values in layer names** (#160): imported names show `0.5m` as a decimal value. Re-importing a map can rename its old `0-5m` layer in place.

**New in 2026.47.0 — Open CAD Studio v2026.46 and safer managed MCP files**

- **Open CAD Studio v2026.46** (#125): both plugins are built against the v2026.46 plugin API (API 23). They do not load in older Open CAD Studio versions. 2026.46.1 was the corresponding build for v2026.45 (#122).
- **MCP server in managed mode** (#103, `OPENAEC_BEHEERD=1`): every file path stays inside the work folder `OPENAEC_MAP`, including through symbolic links, hard links, injected command arguments and files the plugins write beside the drawing. Only the commands of the exposed tools run, and each command stays with the drawing it started on. Plain save sends the checked path to Open CAD Studio. Saving requires Open CAD Studio v2026.46 or newer: from that version the host keeps its check for a file changed on disk and its edit lock when a save names its path. Saving over another existing file is refused.
- **Known limitations**: review follow-ups are recorded in `knownbugs.md` (items 32 to 34).

**New in 2026.46.0 — geotechnics and import/export fixes**

- **Geotechnics** (#100): soil profiles from BRO CPTs and boreholes, circular slope-stability calculations with Bishop or Fellenius, and settlement with Koppejan or Terzaghi. Soil parameters can be changed per unit. The Civiel ribbon and MCP server expose the commands. These are calculation aids, not a stamped design.
- **Profile updates** (#102): replacements are calculated before old profiles are removed. Calculation failures preserve the old geometry; host write failures are reported, with one undo group for recovery.
- **Cross sections** (#107, #116): BGT surfaces, KLIC cables and survey points are also read on large drawings. Their geometry, depth, height and labels are tracked as dependencies, so source changes mark affected sections as stale. A failed source query stops the operation before drawing.
- **NLCS++** (#106, #114): imports retain relation objects without geometry. Export rewrites references within each delivery, including when separate imports share IDs. Fixed symbol layers now map to their own object kinds without deriving fields from the symbol name.
- **HydX export** (#108): manhole and pipe IDs are unique across networks, including duplicate names and names changed by CSV escaping.
- **GeoJSON export** (#119): coordinates contain longitude and latitude only. Project heights remain in a separate property, without presenting NAP as ellipsoidal height. The exporter chooses an unused height-property name so existing attributes and earlier own exports remain exportable.
- **Parcel division** (#105): arcs in plot boundaries and street lines count towards the area and shape. An arc as the longest side also gives a usable division direction when no street is supplied.
- **XML readers** (#109, #111): deeply nested NLCS++, LandXML, KML, GPX, GML, IMRO, BRO, WMS/WFS, QGIS and KLIC-extra XML is handled without overflowing the normal command-thread stack. Excessively deep WMS layer trees are refused.
- **LandXML spirals** (#112): a turn limit and a subdivision budget prevent the reported import hangs. Ordinary S-curves within a full turn remain accepted. Extreme-input limitations remain listed in `knownbugs.md`.
- **Drawing context** (#120): GIS workers and interactive commands retain their originating drawing, project location and script reply across tab changes.
- **MCP over HTTP** (#101): binding outside loopback requires a token. Requests check Host, Origin and JSON content type; loopback detection no longer resolves hostnames twice. External deployments must set `OI_MCP_TOKEN` and any required `OI_MCP_HOSTS` or `OI_MCP_ORIGINS` entries.
- **Known limitations** (#115 and the fixes above): review follow-ups are recorded in `knownbugs.md`.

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
