# DWG test input

`mercator-site-2026-12-14.dwg` is an empty drawing with only a project
location, saved by Open Infra at commit `eedbfcc` in Open CAD Studio 2026.51
with `GIS_SITE -71.66 41.36 200 200 EPSG:3395 Marsh`. Its SITE record keeps
the definition of EPSG:3395 but not yet its reference frame (`crs_frame`,
added in the next commit). `tests/e2e/uitwisseling_e2e.py --survey-sources`
reopens it to check that a drawing saved before that field never takes the
reference frame of the default RD location. Source: OpenAEC Foundation,
Open Infra Studio, 2026. Licence: GPL-3.0-only, like
[LICENSE](../../../LICENSE).

`ahn-under-survey-7e3d794.dwg` was saved by Open Infra at commit `7e3d794`
(before terrain deliveries had an origin or an order) in Open CAD Studio
2026.51: `GIS_SITE RD 104885 425320 200 150 Dordrecht`, a synthetic LandXML
survey `Inmeting` (x 0–40 m, y −10–10 m from the site, 10.00 m NAP), then
`CIV_TIN BRON=AHN AFSTAND=5` over the site (`Terrein 1`, AHN4 heights of
Dordrecht). Neither terrain records where its heights come from.
`tests/e2e/uitwisseling_e2e.py --height-references` reopens it to check that
the AHN terrain of such a drawing still lies under the survey. AHN4: Actueel
Hoogtebestand Nederland, CC0. Source: OpenAEC Foundation, Open Infra Studio,
2026. Licence: GPL-3.0-only, like [LICENSE](../../../LICENSE).

`redraw-before-runs-7e3d794.dwg` was saved by Open Infra at commit `7e3d794`
(before a tool kept what each run drew) in Open CAD Studio 2026.51:
`GIS_SITE RD 155000 463000 100 100 Pier`, a flat LandXML ground of 60 by
30 m at 10 m, the axis `Weg` (`PI=5,15;55,15`, on B as then) with its length
profile, a design profile at 10.5 m and `CIV_CORRIDOR SJABLOON=weg
FREQUENTIE=10 DWARSPROFIELEN=ja`; the plateaus `A` (`10,2;20,2;20,8;10,8`)
and `B` (`24,2;34,2;34,8;24,8`) at 11 m in the design surface, `C`
(`40,22;50,22;50,28;40,28`) with `SAMENVOEGEN=nee`, and the feature line `K`
(`5,27;30,27;30,29`). `tests/e2e/infra_objects.py corridor_drawn_again
grading_drawn_again` reopens it to check that each tool run again replaces
what it drew there, or says what it cannot know. Source: OpenAEC Foundation,
Open Infra Studio, 2026. Licence: GPL-3.0-only, like
[LICENSE](../../../LICENSE).

`survey-names-7e3d794.dwg` was saved by Open Infra at commit `7e3d794` in
Open CAD Studio 2026.51: `GIS_SITE RD 155060 463030 300 200 Proef`, then
three synthetic LandXML surveys of the same 40 × 20 m plot, NAP, read in this
order from files named `earlier.xml` (`Eerder`, 1.00 m),
`CityGML-site-survey.xml` (`Stad`, 2.00 m) and `AHN4-puntenwolk-meting.xml`
(`Wolk`, 3.00 m). Their `bron` is the file name, as that version wrote it,
and they record no origin. `tests/e2e/uitwisseling_e2e.py
--height-references` reopens it to check that all three stay surveys, the
last read on top. Source: OpenAEC Foundation, Open Infra Studio, 2026.
Licence: GPL-3.0-only, like [LICENSE](../../../LICENSE).

`elevation-analysis-3ebb37b.dwg` was saved by Open Infra at commit `3ebb37b`
in Open CAD Studio 2026.51: `GIS_SITE RD 155060 463030 300 200 Proef`, the
three synthetic LandXML surveys of the elevation analysis case in
`tests/e2e/uitwisseling_e2e.py` (`Helling`, `Put` and `Bovenop`), then
`CIV_ELEVATION_ANALYSIS BANDEN=4`, which that version drew as a SOLID per
triangle with a legend on the band layers and no record of its run.
`tests/e2e/uitwisseling_e2e.py --height-references` reopens it to check that
the analysis run again replaces it. Source: OpenAEC Foundation, Open Infra
Studio, 2026. Licence: GPL-3.0-only, like [LICENSE](../../../LICENSE).

`volume-map-3e01768.dwg` was saved by Open Infra at commit `3e01768` in Open
CAD Studio 2026.51: `GIS_SITE RD 155060 463030 300 200 Proef`, the synthetic
LandXML surveys `Grof` (two triangles at +1) and `Ontwerp` (a design rising
from +2 to +4 over x and y 10-30) of the coarse-survey case in
`tests/e2e/uitwisseling_e2e.py`, then `CIV_VOLUME_TIN BANDEN=6`, which that
version drew as a MESH per band, with its legend and title on the band
layers and no record of its run. `tests/e2e/uitwisseling_e2e.py
--height-references` reopens it to check that the volume run again replaces
the map and its summary. Source: OpenAEC Foundation, Open Infra Studio, 2026.
Licence: GPL-3.0-only, like [LICENSE](../../../LICENSE).

`autocad-2025-lines.dwg` is `tests/fixtures/associative/dimassoc-perpendicular.dwg`
of acadrust (commit `5dc5c6c`), written by AutoCAD 2025 as AutoCAD 2013: two
lines and a linear dimension, no data copied from a user or third-party
drawing. Its model space is block record `1F`, where a drawing Open CAD Studio
makes has `15`. `tests/e2e/uitwisseling_e2e.py --height-references` reads two
terrains into it and changes their order, replaces one and restores it:
Open CAD Studio refuses a change that gives an object another owner. Source:
[acadrust](https://github.com/hakanaktt/acadrust). Licence: MPL-2.0.

`things-packed-d4d62ce.dwg` was written by the code of Open Infra at commit
`d4d62ce` as AutoCAD 2018, the last commit that packed the record of a thing
in binary extended data (`OPENINFRA_THING`): an invented tree with every kind
of value and an owner, a sewer pipe with supplied and corrected inverts in
three vertical datums, a building of two areas with a courtyard, and a
journal of an import and an edit. `tests/it/things_dwg.rs` reads it to check
that such a drawing keeps every thing and value. Source: OpenAEC Foundation,
Open Infra Studio, 2026. Licence: GPL-3.0-only, like
[LICENSE](../../../LICENSE).

`address-as-id-d942d5db1.dwg` was written by Open CAD Studio with the code of Open
Infra at commit `d942d5db1`, the last one that kept an e-mail address as the
number of an object: two invented manholes from a GeoJSON file whose ids are
addresses of invented people, one with a telephone number in its material.
`tests/e2e/things_update.py` reopens it to check that placing and updating
still recognise both, and that no address leaves it in an export. Source:
OpenAEC Foundation, Open Infra Studio, 2026. Licence: GPL-3.0-only, like
[LICENSE](../../../LICENSE).
