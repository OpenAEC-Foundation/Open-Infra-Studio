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

`autocad-2025-lines.dwg` is `tests/fixtures/associative/dimassoc-perpendicular.dwg`
of acadrust (commit `5dc5c6c`), written by AutoCAD 2025 as AutoCAD 2013: two
lines and a linear dimension, no data copied from a user or third-party
drawing. Its model space is block record `1F`, where a drawing Open CAD Studio
makes has `15`. `tests/e2e/uitwisseling_e2e.py --height-references` reads two
terrains into it and changes their order, replaces one and restores it:
Open CAD Studio refuses a change that gives an object another owner. Source:
[acadrust](https://github.com/hakanaktt/acadrust). Licence: MPL-2.0.
