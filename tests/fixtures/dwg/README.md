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
