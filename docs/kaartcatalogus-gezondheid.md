# Weekly check of supplied sources

The **kaartcatalogus** workflow runs on main at 04:23 UTC on Wednesdays or by manual dispatch. The repository variable `OIS_WEEKLY_SOURCES` must be `1`. The job never runs on a pull request.

The program reads the forms built into the plugin and the service presets, including the world catalogue. It also checks the built-in BGT, 3D BAG and AHN addresses. It leaves local sources, drawings, credentials and form stamps alone. A form supplies its saved sample area. A service uses a small area around its coverage centre, with a fixed sample for built-in presets.

## What one request can establish

The check asks for one feature, a small image, a tile or a bounded file header. When the protocol needs a separate discovery request, the report identifies the narrower check. For example, a WFS without a default layer gets a layer check, WMTS gets a layer check, WCS gets a coverage description and an ArcGIS tile cache gets a grid check. Socrata gets one record because the geometry column is learned from a separate request. A successful response does not establish that the full import works.

Up to eight hosts run in parallel. Requests to one host run one at a time, at least one second between starts, including redirects. The program checks each redirect against the source address and any destinations named in follows. The job skips other hosts, private addresses and HTTPS downgrades. Sources sharing redirect destinations run serially. It waits up to 30 seconds per request and does not retry. File headers use a range of 4 KiB. A response too large to check within 2 MiB is listed as unchecked. A refusal stops further requests to that host.

## Reading the list

The workflow summary and the artifact `kaartcatalogus-rapport` give one result per entry. The artifact includes `rapport.md` and `history.json` and is retained for 90 days.

- A missing source or layer, a server error, a refused connection, a timeout, an unreadable result or a conflicting coordinate system warrants investigation. A field absent from one object is a note only.
- An empty area, a refusal such as HTTP 403 or 429, and an excluded or skipped service give no verdict. Check refusals separately from a permitted machine.
- Two failures in consecutive UTC calendar weeks put a source on one shared issue. Reruns in the same week count once. Missing weeks cannot confirm a new failure.
- Once listed, the source stays on the issue until a successful check. A missed check leaves the original date and last known symptom intact. The weekly report shows the current observation. The issue closes when all listed sources work again and can reopen later.
- The workflow saves its report before updating the issue. It uses the most recent saved results from this workflow on main, including runs where publishing the issue failed.

## Running a small check

Use a comma-separated selection of supplied IDs, prefixed with `form/`, `map/` or `builtin/`. A selection runs serially and stops on the first refusal. Use `SOURCES=plan` to print the proposed requests offline.

```bash
SOURCES=form/nl-bag-pand,map/pdok-luchtfoto OIS_THINGS=1 cargo test --locked -p open-infra --lib -- --ignored --exact gis::http::weekly::weekly_sources --nocapture
python3 tools/check_map_services.py
```

The local report reads `target/catalogue-health/rows.json` without fetching prior results or publishing an issue. The [first catalogue survey](reports/kaartcatalogus-2026-11-02.md) used the earlier capabilities-based method.
