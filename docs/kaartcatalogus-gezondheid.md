# Weekly check of supplied sources

The **kaartcatalogus** workflow runs on main at 04:23 UTC on Wednesdays or by manual dispatch. The repository variable `OIS_WEEKLY_SOURCES` must be `1`. The job never runs on a pull request.

The program reads the forms built into the plugin and the service presets, including the world catalogue. It leaves local sources, drawings, credentials and form stamps alone. A form supplies its saved sample area. A service uses a small area around its coverage centre, with a fixed sample for built-in presets.

## What one request can establish

The check asks for one feature, a small image, a tile or a bounded file header. When the protocol needs a separate discovery request, the report identifies the narrower check. For example, a WFS without a default layer gets a layer check, WMTS gets a layer check, WCS gets a coverage description and an ArcGIS tile cache gets a grid check. Socrata gets one record because the geometry column is learned from a separate request. A successful response does not establish that the full import works.

Up to eight hosts run in parallel. Requests to one host run one at a time, at least one second between starts, including redirects. The client follows same-host redirects, disallows HTTPS downgrades and skips redirects outside the supplier. It does not retry. A refusal stops further requests to that host.

## Reading the list

The workflow summary and the artifact `kaartcatalogus-rapport` give one result per entry. The artifact includes `rapport.md` and `history.json` and is retained for 90 days.

- A missing source, server error, timeout, unreadable result or changed fields or coordinate system warrants investigation. A field missing in one sample may be optional.
- An empty area, a refusal from the runner or an excluded service does not count towards a failure streak. Check refusals separately from a permitted machine.
- The check compares with the latest successful run from the preceding UTC calendar week. A rerun in the same week cannot count as a second week. A missing week breaks the streak.
- One issue lists repeated failures with the first date, source and symptom. The workflow updates that issue, closes it when there are no repeated failures and reopens it when needed. No entries are removed automatically.

## Running a small check

Use a comma-separated selection of supplied IDs, prefixed with `form/` or `map/`. A selection runs serially and stops on the first refusal. Use `SOURCES=plan` to print the proposed requests offline.

```bash
SOURCES=form/nl-bag-pand,map/pdok-luchtfoto OIS_THINGS=1 cargo test --locked -p open-infra --lib -- --ignored --exact gis::http::weekly::weekly_sources
python3 tools/check_map_services.py
```

The local report reads `target/catalogue-health/rows.json` without fetching prior results or publishing an issue. The [first catalogue survey](reports/kaartcatalogus-2026-11-02.md) used the earlier capabilities-based method.
