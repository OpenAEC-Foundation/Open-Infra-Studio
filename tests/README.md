# Testset Open Infra

Drie lagen tests. De locaties en hun verwachtingen staan in [`data/locaties.json`](data/locaties.json):

- Nederland: Dordrecht, Amsterdam, Utrecht, de Maasvlakte, een polder bij Lelystad, de Vaalserberg, Terschelling en Loppersum.
- Over de grens: Antwerpen, Aken, Londen, Zürich, Parijs, New York en Sydney.
- De Noordzee: overal leeg.
- 30 grenspunten rond Nederland.

## 1. Offline (ook in CI)

De integratietests van de engine staan in `tests/it/` en vormen samen één testprogramma (`cargo test --test it`); één onderwerp draai je met `cargo test --test it <bestand>::`. Een nieuw testbestand komt in `tests/it/` met een `mod`-regel in `tests/it/main.rs`. Alleen een test die iets voor het hele proces verandert (een omgevingsvariabele, de host waaraan de bridge hangt) blijft een eigen bestand in `tests/`, zoals `gis_library_workers.rs`.

```bash
cargo test --lib            # eenheidstests van de engine
cargo test --test it locaties::  # locatieset zonder netwerk
```

| Test | Wat |
|---|---|
| `stelsel_per_locatie` | Het voorgestelde coördinatenstelsel per locatie, op land (zoeken) en op positie (klik op de kaart). |
| `stelselkeuze_rond_de_grens` | 30 plaatsen rond de Nederlandse grens: Kerkrade RD, Aken UTM 32, Hulst RD, Antwerpen Lambert 72, Baarle-Nassau, Lille, enzovoort. |
| `transformatie_heen_en_terug` | Heen en terug binnen 1 cm, en de schaal van het stelsel. |
| `projectlocatie_in_de_tekening` | Het importgebied in de tekening: absoluut en relatief, meters en mm. |
| `bgt_kenmerken_naar_nlcs` | 121 echte BGT-kenmerkcombinaties ([`data/bgt-kenmerken.json`](data/bgt-kenmerken.json)). Elk object moet op een geldige NLCS-laag landen. |
| `klic_levering_naar_nlcs_en_imkl` | De KLIC-voorbeeldlevering van GIS2BIM: NLCS-objecten, IMKL-kleuren, ligging en labels. Wordt overgeslagen als de levering er niet is (`OPEN_INFRA_KLIC=<zip>`). |
| `hoogtelijnen_en_profiel_op_een_dijk` | Een kunstmatige dijk met een gat. Gecontroleerd: de ligging van de hoogtelijnen en de profielstations. |
| `tekenblad_kiest_het_formaat` | A3–A0 bij 1:500 en 1:1000. |
| `nap_notatie` | `+2,43`, `-6,10`. |

## 2. Online: data ophalen per locatie

```bash
cargo test --test it -- --ignored --nocapture locaties::
LOCATIES=dordrecht,vaals cargo test --test it -- --ignored --nocapture locaties::
```

Per locatie worden deze bronnen getest:
- zoeken (PDOK en Nominatim);
- OSM-kaartbeeld en PDOK-luchtfoto;
- BGT: actueel, binnen het gebied, alles NLCS;
- BRK;
- OpenStreetMap;
- AHN-hoogtes, binnen het verwachte NAP-bereik, en hoogtelijnen;
- AHN-profiel;
- AHN-puntenwolk, met een `.rcs`-bestand;
- het formaat van het tekenblad.

Buiten Nederland moeten BGT, BRK en AHN leeg blijven of netjes weigeren, zonder te crashen.

Het rapport staat in `target/locatietest/rapport.md`, met een matrix locatie × bron, en in `rapport.json`. Een overbelaste openbare dienst (Overpass, Nominatim) telt als waarschuwing ⚠, niet als fout ✘.

In GitHub Actions draait deze test elke maandag. Hij is ook op verzoek te starten (*Actions → test → Run workflow*); het rapport is een artifact.

## 3. End-to-end in Open CAD Studio

De offline proef voor hoogtes gebruikt een eigen tijdelijke tekening.
Zet `OCS_BIN` op de executable en `OCS_BUNDLED_PLUGINS_DIR` op de map
met de twee pluginmappen voor GIS en Civiel.

```bash
python3 tests/e2e/uitwisseling_e2e.py --height-references
python3 tests/e2e/uitwisseling_e2e.py --survey-sources
```

Met `--ahn` erbij draaien ook de rioolstappen die AHN ophalen bij PDOK.
Die hebben internet nodig.

```bash
python3 tests/e2e/uitwisseling_e2e.py --height-references --ahn
```

De proef volgt meetpunten, breuklijnen, terrein en riolering door een
DWG heen. Ze controleert ook de uitwisseling met LandXML, IFC, GWSW en
CSV. Bij drie metingen met dezelfde bestandsnaam en bij een gekopieerd
terrein controleert ze welke oppervlakken de volumeberekening gebruikt,
ook als het terrein uit meer dan één mesh bestaat.

Het bestaand maaiveld als geordende stapel heeft een eigen reeks
gevallen, elk in een eigen tekening, die allemaal gemeld worden voor de
eerste fout: een model onder een gedetailleerde meting; twee
aangrenzende metingen met een overlapstrook (`STAP=1` en `STAP=0.5`,
`CIV_INFO` toont de strook); een revisie in beide inleesvolgordes, met en
zonder meetdatum, met `CIV_TERRAIN_ORDER`, `U` en opslaan en heropenen;
vervangen (geweigerd zonder overlap, het deel zonder maaiveld, terugzetten
in een keten); `CIV_PROFILES_UPDATE` bij een onleesbaar maaiveld; het
teken van `CIV_VOLUME` voor en na vervangen; `CIV_TIN VERVANGT=` met een
`;`-lijst; de kaart van `CIV_VOLUME_TIN` als één gevuld vlak per gebied, met grenzen en oppervlakken die met de hand bekend zijn, na opslaan en heropenen, en vervangen bij opnieuw draaien, ook in een tekening van vóór de vlakken (`tests/fixtures/dwg/volume-map-3e01768.dwg`), terwijl een kaart tegen een peil ernaast blijft zonder dat legenda of samenvatting op die van het ontwerp ligt; en een LandXML-bestand met bestaand en ontwerp. Daarna de
gevallen van review-ronde 1 van #235: één terrein dat er twee na elkaar
vervangt en een kopie met een eigen opvolger, elk apart terug te zetten;
acht tegelijk vervangen; het deel zonder maaiveld bij twee vervangen
metingen van één vlak; een terrein onder een kopie en zestig keer
verschuiven in hetzelfde gat; een tekening van vóór de herkomst
(`tests/fixtures/dwg/ahn-under-survey-7e3d794.dwg`) met AHN onder de
meting; meetdatum en bestandsdatum over een export heen; volume,
hoogtelabel, waterdruppel, stroomgebied en profielen die alleen de
leveringen controleren waar ze het maaiveld lezen; een druppel die over
een naad doorloopt; een LandXML-bestand met bestaand, ontwerp en revisie;
ontwerp naar N bij `STATUS=T`; losse 3D-vlakken per status, hoogtelijnen
van een vlak op laag 0 en `OPPERVLAK=B` bij een geselecteerd ontwerp; en
de corridor die zijn leveringen noemt. Daarna de gevallen van ronde 2: een
revisie die naar de identiteit van zijn opvolger wijst, ook bij losse
vlakken, een kopie als opvolger en na opslaan en heropenen; een export
zonder meetdatum die dat zegt; een meting waarvan de bestandsnaam begint
als de bron van een model (`tests/fixtures/dwg/survey-names-7e3d794.dwg`);
een druppel die op een naad begint en een trede af valt op een meting met
een ander hoogtestelsel; en profielen die verouderd zijn als het maaiveld
verandert op de plekken waar ze het lazen, en opnieuw getekend worden
zoals ze getekend waren. De hoogteanalyse heeft een eigen geval: vlakken
per gebied met oppervlakken die met de hand bekend zijn, na opslaan en heropenen,
in een tekening van een eerdere versie, een analyse van één meting die
naast die van het hele maaiveld blijft met een legenda die er niet op ligt,
en twee analyses die tegelijk starten en er één laten. Met `--ahn` komt AHN na een meting
eronder te liggen, en een CityGML-reliëf erboven en onder de meting.

Het lintvenster dat bij het inlezen van een overlappend LandXML-bestand
vraagt (`CIV_LANDXML <pad> VRAAG=JA`) is niet getest: `--serve` kent geen
bewerking om een venster van een plugin te beantwoorden.

De tweede proef leest dezelfde vier punten in meters en in feet met twee
verschillende bronbeschrijvingen. Ze vergelijkt een gemeten nul met een
ontbrekende hoogte, ook na opnieuw openen van de DWG en uitwisseling via
GeoJSON en GeoPackage. Een fout in de laatste meting moet de tekening leeg
laten. Daarna controleert ze waar meetpunten landen. Een Nederlands punt
in ETRS89 en een punt in Rhode Island in WGS 84 moeten binnen een millimeter
van de officiële waarde van NSGI en van PROJ liggen. Een levering in een
ander referentiestelsel zonder gecontroleerde omzetting moet worden
geweigerd en niets tekenen. Dat geldt ook voor een export die in een
ander project wordt teruggezet, voor een GeoPackage-laag zonder
coördinatenstelsel en voor een punt dat in een GIS-programma is verplaatst:
dan tellen zijn nieuwe lengte en breedte. Een DWG uit `eedbfcc`
(`tests/fixtures/dwg`), van vóór het referentiestelsel in de projectlocatie,
mag het referentiestelsel van RD niet overnemen. Beide proeven werken zonder internet. Met
`--online` erbij haalt de tweede proef ook het RD-correctiegrid bij NSGI en
EPSG-definities bij epsg.io op. Dan controleert ze ook dat een tekening
het referentiestelsel van haar projectstelsel bewaart, zodat een import na
opnieuw openen zonder internet werkt.

```bash
python3 tests/e2e/uitwisseling_e2e.py --survey-sources --online
```

`tests/e2e/infra_objects.py` controleert de identiteit van objecten in
een eigen tijdelijke tekening, zonder internet. Drie scenario's gaan over
GWSW en lezen de export als RDF met `rdflib` (`pip install rdflib`): twee
exports onder een andere naam zijn gelijk, na een grotere diameter
verschillen alleen die leiding en de hoogtes die ze verschuift, en een
gekopieerde leiding krijgt een eigen subject; een ontwerp dat als GWSW
terugkomt in een nieuwe tekening staat op de N-lagen, houdt na overnemen
elke `oi.id`, IFC-GlobalId en elk GWSW-subject, en twee keer inlezen
voegt niets toe; en een bestand van een andere partij met bestaande,
ontworpen en niet benoemde objecten komt op de juiste lagen terug en
houdt zijn IRI's.

```bash
python3 tests/e2e/infra_objects.py gwsw_keeps_its_subjects gwsw_return_keeps_identity foreign_gwsw_keeps_its_iris
```

`compared_versions` is de proef van `CIV_COMPARE`: een riool en een weg
gaan de deur uit, de rioolspecialist verplaatst een put 3 m, maakt een
leiding 400 beton en sluit een nieuwe streng aan. De vergelijking met de
teruggekomen DWG en met de teruggekomen GWSW noemt per object wat er
veranderde (`diameter 315 → 400 mm`, `verplaatst 3,00 m`) en houdt dat
apart van de hoogtes die alleen volgen. De overlay wordt bij de volgende
vergelijking vervangen en staat in geen IFC en geen hoeveelheid. Dezelfde
tekening na opslaan en heropenen, of na alles weg en terug schuiven,
geeft geen wijziging, en een andere tekening deelt geen object.

```bash
python3 tests/e2e/infra_objects.py compared_versions
```

De online proef hieronder opent een venster en haalt gegevens op.

```bash
./scripts/install.sh                       # plugin installeren
python3 tests/e2e/ocs_e2e.py               # Dordrecht, Vaals, Lelystad, Londen
python3 tests/e2e/ocs_e2e.py --snel        # alleen Dordrecht
```

Het script start Open CAD Studio met een lege tekening en de REST-koppeling (`OpenCADStudio start.dwg --http <poort>`), met de geïnstalleerde plugin. Pad naar de executable: `--ocs` of `OCS_BIN`.

Er verschijnt dus een venster. Zonder venster verwerkt Open CAD Studio de achtergrondverzoeken van een plugin alleen tijdens een plugin-commando, waardoor imports stil blijven staan. Daarom draait deze test niet in CI.

| Scenario | Wat |
|---|---|
| importeren | Projectlocatie (`GIS_SITE`) en de imports: BGT, kadaster, AHN-hoogtelijnen en -punten, of OSM buiten Nederland. Daarna een tekenblad. Gecontroleerd: NLCS-lagen, elementen binnen het importgebied en XDATA. |
| bewerken | Een BGT-object verplaatsen (de XDATA blijft), het naar een andere laag zetten en een laag leegmaken. Ongedaan maken en opnieuw. Een hele import in één stap ongedaan maken. Opnieuw importeren. |
| opslaan | Opslaan en een kopie heropenen: gelijke elementen, lagen en XDATA. |
| eenheden | Een mm-tekening (`data/leeg-mm.dwg`): alles is 1000 × zo groot. |
| relatief | `GIS_SITE … RELATIEF`: het basispunt ligt op 0,0. |
| verhuizen | Een tweede locatie in dezelfde tekening. |

Het rapport staat in `target/e2e/rapport.md`; de tekeningen staan in `target/e2e/`.

## 4. Groot model via de MCP-server

```bash
python3 tests/e2e/mcp_model.py --venster <pid of tekeningnaam>
```

Dit bouwt in een lege metrische tekening hetzelfde als een AI-agent via de MCP-server zou doen. Het bevat:

- **Dordrecht-binnenstad in 3D (1,2 × 1 km):**
  - AHN-terrein met de luchtfoto (299.000 cellen);
  - de BGT in 3D (18.560 objecten);
  - de 3D BAG in LoD 2.2 (2.864 panden).
- **Civiel:**
  - een bestaand terrein (TIN);
  - een rondweg met lengteprofiel, ontwerpprofiel en corridor met 127 dwarsprofielen;
  - een dijk als corridor op kruinhoogte;
  - grondverzet.
- **Controle:** modelinfo, hoeveelheden en NLCS-controle.
- **Beelden:** in `target/e2e/mcp/`.

Na de vensterkeuze telt de test 22 stappen, of 19 met `--zonder-3d`. Als het maken van de hoeveelhedenstaat of het NLCS-rapport mislukt, faalt de test. De bevindingen over de tekening zelf staan in het NLCS-rapport.

Vanaf Open CAD Studio v2026.44 groeit de gedeelde weergave mee met de tekening. Beide rapporten zijn op v2026.49 met de standaardinstellingen gecontroleerd. Zet voor v2026.42 en v2026.43 de omgevingsvariabele `OCS_V4_SNAPSHOT_SEGMENT_SIZE=268435456` vóór het starten van Open CAD Studio. Daarmee krijgt de weergave 256 MiB ruimte in plaats van 16 MiB.

Het grondverzet uit de dwarsprofielen en uit TIN tegen TIN verschilt in dit model minder dan 1 %.

## 5. Alle knoppen van de vensters

`tests/e2e/ui_knoppen.py` klikt in een echte Open CAD Studio elke knop van de vensters GIS en Civiel aan en meldt wat er gebeurde: een melding, een andere pagina, een gesloten venster, een veranderd beeld, of niets. In keuzelijsten kiest het een andere optie; houdt die geen knoppen aan, dan zet het de oude terug. Vinkjes gaan aan en weer uit.

De plugins worden daarvoor gebouwd met de feature `ui-test`: die zet de egui-vensters op de toegankelijkheidsbus (AT-SPI). Open CAD Studio draait in een eigen D-Bus-sessie met een eigen toegankelijkheidsbus en een eigen configuratiemap. Je bureaubladinstellingen en je geïnstalleerde plugins blijven dus zoals ze zijn.

```sh
CARGO_TARGET_DIR=target/ui-test cargo build --release -p open-infra --features ui-test
CARGO_TARGET_DIR=target/ui-test cargo build --release -p open-infra-civiel --features ui-test
python3 tests/e2e/ui_knoppen.py                 # beide vensters; --venster gis|civiel, --pagina <naam>
```

Het rapport staat in `target/e2e/ui/knoppen.md`. Nodig: `wmctrl`, `python3-xlib` en de AT-SPI-bindings (`gir1.2-atspi-2.0`).

Met `--profile ui-test` in plaats van `--release` komen er regelnummers in backtraces; de test neemt die build als die er is. De toegankelijkheidslaag van de testbuild (accesskit) kan het GIS-venster af en toe laten vastlopen: alle host-aanvragen zijn dan beantwoord, maar het venster reageert niet meer. Gewone builds hebben die laag niet. De test merkt het (het venster wisselt niet meer van pagina), herstart Open CAD Studio en doet die pagina opnieuw. Om zo'n geval te onderzoeken: met `OI_BRIDGE_TRACE=1` schrijft de plugin elke host-aanvraag naar `open-infra/bridge-trace.log` in de testconfiguratie, en mag gdb zich aan het pluginproces koppelen.

`tests/e2e/ui_wereld.py` is een scenario zoals een gebruiker het doet: een plaatsnaam typen in het zoekveld van het GIS-venster (met echte toetsaanslagen; alleen als het testvenster de focus heeft), op Zoeken klikken, de plaats kiezen, OK, en dan `CIV_AERIAL_TERRAIN` met een 3D-beeld. Standaard Half Dome (Verenigde Staten: USGS-luchtfoto); `--plaats Matterhorn --verwacht sentinel --hoogte 3900:4500` voor de Alpen. Rapport en beeld: `target/e2e/ui/wereld.md` en `wereld-3d.png`.

## 5b. Proefsleuf, NLCS++ en afhankelijkheden

- `tests/e2e/proefsleuf_e2e.py`: BGT en de KLIC-voorbeeldlevering in Dordrecht, een as over een echte laagspanningskabel, meetpunten, dwarsprofielen die BGT-vlakken, kabels en meetpunten snijden, de afhankelijkheidsgraaf (`CIV_PROFILES_UPDATE` na een nieuwe TIN) en een GeoPackage.
- `tests/e2e/nlcspp_e2e.py`: de officiële Enexis-voorbeeldlevering in, controleren, als V12.1 weer uit, en (met `xmlschema`) tegen de XSD van Enexis.
- `tests/it/nlcspp.rs` en `tests/test_nlcspp_xsd.py` (zonder Open CAD Studio): de officiële voorbeelden als golden files: alle objecten gelezen, de laaggrammatica tegen de lagen van de voorbeeldtekeningen, de geschreven V12.1 geldig tegen de XSD's en dezelfde keuzelijstfouten als de XSD.

## 6. BGT-mutatie

`tests/e2e/bgt_mutatie_e2e.py` importeert de BGT rond de Grote Kerk en maakt een ontwerp: een wegdeel krijgt nieuw asfalt (oud object op V, nieuw vlak op R), een tweede wegdeel is gewijzigd (R) en een fietspad is gepland (N). `GIS_BGT_MUTATION` moet dan 2 nieuwe, 1 gewijzigd en 1 beëindigd object geven. Met `--xsd` wordt de GML ook getoetst aan het IMGeo 2.1.1-schema (lxml).

```sh
cargo build --release -p open-infra && cargo build --release -p open-infra-civiel
python3 tests/e2e/bgt_mutatie_e2e.py --xsd
```

## 7. IFC 4.3-export

De unit-tests van `src/ifc` exporteren een voorbeeldtekening met van alles één:
- een as met ontwerpprofiel, een TIN, een fototerrein en een 3D BAG-pand;
- KLIC, een sondering met twee lagen, verharding met markering, een ontgraving en een corridor;
- teksten en een kaartbeeld.

Ze schrijven `target/ifc-test/voorbeeld.ifc`. `tests/ifc_validate.py` toetst dat bestand met IfcOpenShell:
- aan het schema IFC4X3_ADD2 en de EXPRESS-regels;
- de as-geometrie: de geometriekernel rekent de horizontale en verticale curve uit, en de punten moeten op de segmenten liggen.

In CI worden bij iedere pull request en push naar `main` negen vaste exports gecontroleerd: dit gemengde model, drie opgeslagen DWG-voorbeelden en vijf synthetische grensgevallen. De controle toetst ook een eigen IDS-contract, aantallen, klassen, georeferentie en de millimeterconversie. De IFC-bestanden en het JSON-rapport worden als artifact bewaard. Er is geen live validatiedienst nodig. Zie [IFC 4.3-validatie](../docs/ifc43-validatie.md) voor de voorbeelden, reproduceerbare commando's en de grenzen van de claim.

`tests/it/ifc_dwg.rs` exporteert een echte tekening rechtstreeks uit de DWG, zonder Open CAD Studio. De projectlocatie komt uit de tekening.

```sh
cargo test --lib -p open-infra ifc
pip install ifcopenshell pytest
python3 tests/ifc_validate.py target/ifc-test/voorbeeld.ifc
cargo test --release --test it -- --ignored --nocapture ifc_dwg::
OI_IFC_DWG=docs/video/bron/data/dordrecht-showcase.dwg cargo test --release --test it -- --ignored --nocapture ifc_dwg::
python3 tests/ifc_validate.py target/ifc-test/dordrecht-showcase.ifc
```

## Wat de testset tot nu toe vond

In de plugin, opgelost:
- **Coördinatenstelsel op positie:** Antwerpen, Gent, Brugge, Aken, Kleve, Emmerich en Gronau kregen RD, Lille Lambert 72 en de Noordzee RD. Nu worden grove landsgrenzen voor NL en BE gebruikt.
- **Zoeken:** "Grote Kerk Dordrecht" gaf een straat in Hoorn, "Utrecht Centraal" een busstation in Breda. Nu staan treffers met alle zoekwoorden voorop, en als die er niet zijn wordt in de laatst genoemde plaats gezocht.
- **mm- en cm-tekeningen:** de plugin las INSUNITS niet, want Open CAD Studio geeft die niet als systeemvariabele. Daardoor kwam alles in meters. Nu komt de eenheid uit de tekeningkop.
- **AHN-puntenwolk:** AHN5 is nog niet compleet (bijvoorbeeld bij Loppersum). Een ontbrekende tegel komt nu uit AHN4.
- **AHN buiten Nederland:** gaf een kale WCS-fout. Nu volgt vooraf een duidelijke melding.
- **IMKL-kleuren:** "buisleiding gevaarlijke inhoud" had de kleur van petrochemie; "wees" en "overig" ontbraken. Ze volgen nu de PMKL-handreiking 3.0.

Met de knoppentest gevonden en opgelost:
- **Annuleren** op het locatiescherm deed niets zichtbaars. Nu draait het de wijzigingen terug en sluit het venster, zoals in de FreeCAD-dialogen.
- **Zoeken** met een leeg zoekveld deed niets. De knop staat nu uit tot er iets getypt is.
- **GIS_SITE** nam RD-coördinaten zonder het woord `RD` aan als lengte- en breedtegraad. Nu volgt een melding.

Met het grote model gevonden en opgelost in de plugin:
- **Berichtgrens van 64 MB:** elementen gaan nu in delen van hoogstens ~12 MB naar de host. 3D-objecten zijn lichte MESH-elementen; een POLYFACE-hoekpunt is een volledig record.
- **Hele tekening opvragen:** een snapshot boven 64 MB legt de plugin stil. De civiele commando's lezen nu via een objectindex in de tekening (`OPENINFRA/INDEX`) en per handle. De eenheid staat in `OPENINFRA/UNITS`, zodat de plugin bij het openen van een grote tekening niets groots opvraagt.
- **Gedeelde weergave:** die wordt na het lezen weer gesloten; anders publiceert de host hem na elke wijziging opnieuw.
- **Strepen op water:** de gaten in AHN worden per aaneengesloten gebied vlak gevuld, onder de laagste oever.

In Open CAD Studio (host), nog open. Gemeld bij Open CAD Studio, samengevat onder [RFC #2331](https://github.com/HakanSeven12/OpenCADStudio/issues/2331#issuecomment-6505337895):
- **v2026.43:** plugins krijgen geen INSUNITS en geen tekeningextents (alleen CLAYER, SNAPANG en CTAB) ([#2333](https://github.com/HakanSeven12/OpenCADStudio/issues/2333)). Ook is er geen opvraging per laag of type ([#2335](https://github.com/HakanSeven12/OpenCADStudio/issues/2335)).
- **Ongedaan maken:** een import van de plugin is niet ongedaan te maken. Elementen die een plugin op de achtergrond toevoegt komen niet in de ongedaan-maakstap. ([#2336](https://github.com/HakanSeven12/OpenCADStudio/issues/2336))
- **Zonder venster** (`--http` zonder tekening) verwerkt Open CAD Studio de achtergrondverzoeken van een plugin alleen tijdens een plugin-commando. ([#2337](https://github.com/HakanSeven12/OpenCADStudio/issues/2337))
- **REST:** de routes `/save` en `/undo` nemen geen `document_id` mee in de GUI-modus. De test gebruikt daarom `QSAVE` en `U`. ([#2338](https://github.com/HakanSeven12/OpenCADStudio/issues/2338))
- **Plugin Manager:** installeert per repository één plugin; de Civiel-plugin moet met de hand uit de zip. ([#2339](https://github.com/HakanSeven12/OpenCADStudio/issues/2339))

Gedrag om te beslissen:
- **Opnieuw importeren** in hetzelfde gebied voegt alles nogmaals toe (dubbele elementen).

