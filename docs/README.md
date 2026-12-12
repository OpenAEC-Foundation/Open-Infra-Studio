# Open Infra Studio user guide

We want to make Open Infra Studio the world’s best civil engineering design software. Checking a result should be as easy as getting it, even on your first day.

## Check the fill for ten metres of street

Between the 90 m and 100 m marks on the proposed street in Dordrecht, what is the fill volume from the existing ground up to the finished road surface? You can check the answer with two files from the [example project](../examples/dordrecht-3d/). You don’t need to install anything.

1. **Find the street** on the [plan](../examples/dordrecht-3d/dordrecht-3d-plattegrond.png). The cross sections at the top right show the proposed road and the existing ground. Where the finished road surface lies above the existing ground, the area between them is the fill area.
2. **Read the two areas** in the [earthwork table (CSV)](../examples/dordrecht-3d/dordrecht-3d_corridor_ontwerpstraat.csv). The station numbers measure distance along the road. In the Dutch column `Ophogen (m2)`, station `0+090` has 6.74 m² of fill and `0+100` has 8.34 m². The file uses semicolons between columns and commas for decimals.
3. **Check the volume.** Average the two areas and multiply by the distance between them.

   **(6.74 m² + 8.34 m²) ÷ 2 × 10 m = 75.4 m³**

   The fill volume up to the finished road surface is **75.4 m³**. This matches `75,4` in `Ophogen (m3)` at `0+100`. The next column, `Balans (m3)`, tracks the running total of fill minus cut from the start of the street.

**Fill to the corridor subgrade** is a separate volume across the full cross section. Under paved lanes, the calculation follows the bottom of the pavement layers. On unpaved shoulders and side slopes without layers, it follows the finished design surface. The example CSV omits the `Ophogen tot onderkant (m3)` (fill to subgrade) column, so you can’t read that volume from this file.

For your own road, first define the existing ground, alignment and design profile. Then choose the `weg` (road) template and set the lane width and cross slope to suit the project. The [corridor guide](civiel-corridor.md#what-a-corridor-builds) explains how to check quantities against the finished design surface and the corridor subgrade separately.

## Work on your own project

| I want to… | Where to start |
|---|---|
| Set up Open Infra Studio | [Install the GIS and Civiel plugins](../README.md#installing) and [choose the interface language](../README.md#language-and-dutch-modules) |
| Put my project on the map | [Choose coordinates and units](../README.md#coordinate-systems-and-units), then [find a local map service](../README.md#service-browser-wms-wfs-and-tiles-worldwide) |
| Model the existing ground | [Use survey points](../README.md#the-civiel-tab-civil-design) or [build a terrain surface from a point cloud](civiel-puntenwolk.md) |
| Design a road | [Lay out the alignment and profiles](../README.md#the-civiel-tab-civil-design), then [choose a cross section and build the corridor](civiel-corridor.md) |
| Design a site or sewer network | [Set levels and calculate earthworks](civiel-grading.md) or [lay out pipes and manholes](civiel-riolering.md) |
| Share the design | [Produce plan and profile sheets](civiel-bladen.md), [export LandXML](civiel-uitwisseling.md) or [write an IFC 4.3 model](../README.md#ifc-43-export) |
| Understand how GIS and civil design share drawing data | [Read the project model and its current limits](project-model.md) |
