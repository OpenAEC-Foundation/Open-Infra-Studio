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
