# Open Infra MCP-server

Met deze MCP-server kan een AI-agent (Claude Code, Claude Desktop of een andere MCP-client) in Open CAD Studio infra- en civiele modellen bouwen. Hij stuurt de twee Open Infra-plugins aan:

- het tabblad **GIS**, met de `GIS_`-commando's;
- het tabblad **Civiel**, met de `CIV_`-commando's.

De server leest het resultaat van elk commando terug. Het is één Python-bestand (`open_infra_mcp.py`, alleen de standaardbibliotheek, Python ≥ 3.8). Het praat via stdio JSON-RPC volgens MCP 2025-06-18.

## Hoe het werkt

- **Vensters:** elk Open CAD Studio-venster meldt zich in `<config>/OpenCADStudio/automation/<sessie>.json` met poort, token en pid. De server vindt die vensters zelf; je hoeft niets in te stellen. Draait Open CAD Studio als flatpak, dan is `<config>` op Linux `~/.var/app/io.github.HakanSeven12.OpenCadStudio/config`; de server kijkt ook daar.
- **Een venster kiezen:** `oi_sessions` met `select` (sessie-id, pid of tekeningnaam), of de omgevingsvariabele `OI_SESSION`. Vindt die geen venster, dan weigert de server de opdracht; hij kiest dan geen ander venster.
- **Commando's:** de server stuurt Open Infra-commando's mét `ID=<naam>`. De plugin schrijft het resultaat naar `<config>/OpenCADStudio/open-infra/api/<naam>.json`, als `{ "ok", "message", "data" }`. De server wacht daarop en geeft `data` terug als `structuredContent` (handles, lengtes, volumes enzovoort).
- **Alternatief via REST:** zet `OI_REST_PORT` en `OCS_API_TOKEN` voor een venster dat met `--http <poort>` is gestart. Die route kent de antwoordmap van de flatpak niet; gebruik voor een flatpak de automatische ontdekking.
- **Coördinaten:** projectcoördinaten in de eenheid van het projectstelsel, in Nederland RD in meters; objectmaten en hoogtes zijn altijd in meters.

## Installeren

Claude Code (`.mcp.json` in je project, of `claude mcp add`):

```json
{
  "mcpServers": {
    "open-infra": {
      "command": "python3",
      "args": ["/pad/naar/Open-Infra/mcp/open_infra_mcp.py"]
    }
  }
}
```

Claude Desktop (`claude_desktop_config.json`): dezelfde regel onder `mcpServers`. Gebruik op Windows `python` en een Windows-pad.

## In de OpenAEC SuperCloud

Daar draait Open CAD Studio met beide plugins als gestreamde desktop (route B van het [SuperCloud-contract](https://github.com/OpenAEC-Foundation/OpenAEC-Blueprint/blob/main/docs/supercloud-koppeling.md)).

- **Transport:** stdio, of streamable HTTP met `--http [host:]poort`. Een POST naar `/mcp` met JSON-RPC en `Content-Type: application/json` krijgt één JSON-antwoord terug. Een ander `Content-Type` krijgt 415.
  - `--http 8765` luistert alleen op 127.0.0.1. Op loopback (127.0.0.1, `::1`, `localhost`) is een token niet verplicht.
  - Op elk ander adres is een token verplicht, van minstens 32 tekens. Zonder token start de server niet. De client stuurt `Authorization: Bearer <token>`:

    ```sh
    export OI_MCP_TOKEN="$(openssl rand -hex 32)"
    python3 open_infra_mcp.py --http 0.0.0.0:8765
    ```

  - Is `OI_MCP_TOKEN` gezet, dan is het token op elk adres verplicht. Een ontbrekend of fout token krijgt 401.
  - De server controleert de `Host` van elke aanvraag. Toegestaan zijn `localhost`, `127.0.0.1`, `::1` en het adres waarop de server luistert. Gebruikt de client een andere naam, bijvoorbeeld de naam van de container, zet die dan in `OI_MCP_HOSTS` (namen gescheiden door komma's). Een andere `Host` krijgt 403.
  - Een aanvraag met een `Origin`-header (uit een browser) krijgt 403, tenzij die origin in `OI_MCP_ORIGINS` staat (bijvoorbeeld `https://cloud.example`). Een gewone MCP-client stuurt geen `Origin`.
- **Eén voorvoegsel:** met `OPENAEC_BEHEERD=1` (of `--prefix infra`) beginnen alle tools met `infra_`. Zo wordt `civ_tin` bijvoorbeeld `infra_civ_tin`. De oude namen blijven werken.
- **Stand en bestanden:**
  - `infra_stand`: wat er open is, de projectlocatie en het model.
  - `infra_open` met een pad in de werkmap: de SuperCloud zet het bestand uit Docs daar neer.
  - `infra_opslaan`: schrijft naar dat pad, en de SuperCloud bewaart het als nieuwe versie.
- **Werkmap:** met `OPENAEC_BEHEERD=1` bereikt de server alleen bestanden in de werkmap `OPENAEC_MAP` (in de SuperCloud `/openaec`). Zonder geldige `OPENAEC_MAP` is geen enkel bestand bereikbaar.
  - Een pad wordt het echte pad in de werkmap, na symbolische links. Een relatief pad is relatief aan de werkmap. Een pad buiten de werkmap weigert de server.
  - De werkmap mag geen symbolische links en geen bestanden met meer dan één harde link bevatten. Zo blijven ook de bestanden die de plugins zelf naast de tekening maken in de werkmap.
  - `GIS_`- en `CIV_`-opdrachten en opslaan zonder pad werken alleen op een tekening die in de werkmap staat. Sla een nieuwe tekening dus eerst op met `infra_opslaan` en een pad.
  - De plugins controleren het ontvangen tekeningspad ook vóór de opdracht start. Native ‘Opslaan als’ kan dat pad wijzigen zonder nieuw documentnummer. Gewoon opslaan stuurt daarom het gecontroleerde pad expliciet mee; een kale `QSAVE` wordt in beheerde modus geweigerd.
  - Opslaan vraagt in deze modus Open CAD Studio v2026.46 of nieuwer. Vanaf die versie houdt de host bij opslaan met een pad de controle op een intussen gewijzigd bestand en op het bewerkingsslot. Een oudere of onbekende versie weigert de server. Opslaan over een ander bestaand bestand weigert de host; de server vraagt geen overschrijven.
  - `oi_command` is in deze modus niet beschikbaar, en tekst in een argument mag geen aanhalingsteken of stuurteken bevatten.
- **Definities:** [`mcp-tools.json`](mcp-tools.json) wordt gemaakt met `--prefix infra --tools-json`. Een test controleert dat het bestand actueel is.
- **Taal:** de plugins nemen `OPENAEC_TAAL` over (`nl` geeft Nederlands, de andere talen geven Engels).
- **arm64:** de release bevat ook `openaec.open-infra-linux-aarch64.so` en `open-infra-civiel-linux-aarch64.zip`.

## Tools

De infra-bibliotheek biedt daarnaast `infra_catalog`, `infra_place`, `infra_inspect` en `infra_update`. Lees [de bibliotheekreferentie](../docs/infra-bibliotheek.md) voor aansluitpunten, parameters, bronconflicten en voorbeelden. `parameters` bevat numerieke waarden met de sleutels uit de catalogus; `path` bevat absolute projectpunten in de eenheid van het projectstelsel.

| Groep | Tools |
|---|---|
| Sessie | `oi_sessions`, `oi_status` (assen, profielen, corridors, terreinen met handles), `oi_command` (elk `GIS_`/`CIV_`-commando of hostcommando) |
| Project en data | `oi_site` (projectlocatie en gebied), `gis_services` (WMS/WFS/tegeldiensten wereldwijd zoeken), `gis_service_load` (een laag daarvan laden), `gis_import` (BGT, BRK, luchtfoto, BAG, NWB, spoor, OSM, AHN, tekenblad …), `nlcs_check`, `quantities`, `bgt_mutation` (NLCS-ontwerp als BGT-mutatie in IMGeo-GML), `ifc_export` (de tekening als IFC 4.3) |
| Landmeten | `civ_points_import` (PNEZD/CSV, optioneel met `datum`), `civ_height_reference` (peil van de selectie bevestigen of corrigeren), `civ_points`, `civ_points_export`, `civ_landxml` |
| Terrein | `civ_tin` (AHN, meetpunten, selectie of laag; status B of N), `civ_contours`, `civ_analysis`, `civ_volume` |
| As en profielen | `civ_alignment` (PI's met boogstralen), `civ_offsets`, `civ_station`, `civ_length_profile`, `civ_design_profile` (PVI's met verticale bogen), `civ_cross_sections` |
| Corridor | `civ_corridor`: sjabloon `weg`, `fietspad`, `snelweg` of `dijk`, met rijstrook, berm, helling, taluds, kruin, verkanting, aansluiting op maaiveld, ontwerp-TIN, kantlijnen, grondverzet per dwarsprofiel |
| 3D-model | `civ_photo_terrain` (AHN met luchtfoto), `civ_bag3d` (3D BAG LoD 1.2/1.3/2.2, stijl mooi of maquette), `civ_bgt3d` (BGT in 3D), `civ_water_level` (waterpeil), `civ_subsurface` (BRO-sonderingen en -boringen als 3D-kolommen met grondsoorten), `civ_klic3d` (KLIC als 3D-buizen), `civ_see_through` (maaiveld doorzichtig), `civ_citygml` (CityGML/CityJSON) |
| Beeld | `oi_view` (aanzicht en visuele stijl), `oi_capture` (PNG terug als afbeelding), `oi_save`, `oi_open` |

## Voorbeeld

```text
oi_site            x=104900 y=425350 width=1200 height=1000 name="Dordrecht binnenstad"
civ_photo_terrain  cell=2
civ_bgt3d          buildings=false
civ_bag3d          lod=2.2
civ_alignment      pis=[[104350,424900],[104800,424950],[105300,424900],[105480,425100]] radii=[200,150] name="Rondweg Zuid"
civ_length_profile axis=<handle>
civ_design_profile axis=<handle> pvis=[[0,1.5],[400,3.0],[800,2.0],[1180,2.5]] curve_length=120
civ_corridor       axis=<handle> assembly=weg sections=true
civ_volume
oi_view            preset=SWISO style=GOURAUDSHADED
oi_capture
```

## Zonder MCP

Elk commando werkt ook rechtstreeks, op de opdrachtregel of via de REST-API van Open CAD Studio. Gebruik argumenten `SLEUTEL=waarde`, punten als `x,y` en lijsten met `;`. Met `ID=<naam>` komt het resultaat in het JSON-bestand. Zie `CIV_HELP` en `GIS_HELP`.
