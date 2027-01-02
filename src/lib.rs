pub mod agent;
mod areas;
pub mod bridge;
pub mod commands;
pub mod civiel;
pub mod emit;
mod first_look;
pub mod geoexport;
pub mod geoimport;
mod georest;
pub mod nlcspp_host;
pub mod hoeveelheden;
pub mod hoogte;
pub mod klic_file;
pub mod klic_map;
mod klic_unrecorded;
pub mod ifc;
pub mod identity;
pub mod compare;
pub mod datum;
pub mod gis;
pub mod import;
pub mod basisdata;
mod discipline;
mod beside;
pub mod bestand;
mod spline;
mod survey;
mod cores;
pub mod plannen;
pub mod bijwerken;
pub mod building_data;
mod by_property;
mod coloured;
pub mod lang;
pub mod localisation;
pub mod library;
pub mod riolering;
mod settings;
pub mod bgt_mutatie;
pub mod planning_commands;
mod pointing;
mod project;
mod quantity_table;
mod quick_hash;
mod words;
mod read_back;
pub mod nlcs;
mod object_data;
mod pen;
pub mod nlcs_check;
pub mod output;
pub mod profielkader;
pub mod tekenblad;
pub mod things;
pub mod typed;
mod parallel;
pub mod xmldoc;
pub mod ui;
pub mod sources;
pub(crate) mod memory;
mod panel;

pub use ocs_plugin_api;

use std::sync::OnceLock;

use ocs_plugin_api::host::{BuiltinPlugin, CommandStep, HostApi, HostNotification, InteractiveCommand, InteractiveInputKind, PreviewWire};
use ocs_plugin_api::manifest::{ApiVersion, PluginManifest};
use ocs_plugin_api::ribbon::{CadModule, IconKind, ModuleEvent, RibbonGroup, RibbonItem, ToolDef};

use gis::site::{Place, Site};

static MANIFEST: PluginManifest = PluginManifest {
    id: "openaec.open-infra",
    name: "Open Infra — GIS",
    version: env!("CARGO_PKG_VERSION"),
    description: "GIS-workbench en NLCS-basisdata voor infra en civiele techniek: projectlocatie, WMS/WFS-servers, OpenStreetMap, BGT, kadaster en KLIC conform NLCS. Nederland (PDOK) en wereldwijd.",
    api_version: ApiVersion::CURRENT,
    ribbon_order: 60,
    xdata_apps: &[bridge::XDATA_APP, building_data::BUILDING_APP, coloured::APP],
    command_prefixes: &["GIS_"],
};

const I_LOCATION: IconKind = IconKind::Svg(include_bytes!("../assets/location.svg"));
const I_AREA: IconKind = IconKind::Svg(include_bytes!("../assets/area.svg"));
const I_MAP: IconKind = IconKind::Svg(include_bytes!("../assets/map.svg"));
const I_LAYERS: IconKind = IconKind::Svg(include_bytes!("../assets/layers.svg"));
const I_VECTOR: IconKind = IconKind::Svg(include_bytes!("../assets/vector.svg"));
const I_GLOBE: IconKind = IconKind::Svg(include_bytes!("../assets/globe.svg"));
const I_POINT: IconKind = IconKind::Svg(include_bytes!("../assets/point.svg"));
const I_SERVER: IconKind = IconKind::Svg(include_bytes!("../assets/server.svg"));
const I_QUICK: IconKind = IconKind::Svg(include_bytes!("../assets/quick.svg"));
const I_PDOK: IconKind = IconKind::Svg(include_bytes!("../assets/pdok.svg"));
const I_BGT: IconKind = IconKind::Svg(include_bytes!("../assets/bgt.svg"));
const I_KADASTER: IconKind = IconKind::Svg(include_bytes!("../assets/kadaster.svg"));
const I_KLIC: IconKind = IconKind::Svg(include_bytes!("../assets/klic.svg"));
const I_SHEET: IconKind = IconKind::Svg(include_bytes!("../assets/sheet.svg"));
const I_IFC: IconKind = IconKind::Svg(include_bytes!("../assets/ifc.svg"));
const I_AHN: IconKind = IconKind::Svg(include_bytes!("../assets/ahn.svg"));
const I_CONTOURS: IconKind = IconKind::Svg(include_bytes!("../assets/hoogtelijnen.svg"));
const I_PROFILE: IconKind = IconKind::Svg(include_bytes!("../assets/profiel.svg"));
const I_CLOUD: IconKind = IconKind::Svg(include_bytes!("../assets/puntenwolk.svg"));
const I_VEHICLE: IconKind = IconKind::Svg(include_bytes!("../assets/vehicle.svg"));
const I_CATALOGUE: IconKind = IconKind::Svg(include_bytes!("../assets/catalogue.svg"));
const I_SWEPT: IconKind = IconKind::Svg(include_bytes!("../assets/swept.svg"));
const I_PARKING: IconKind = IconKind::Svg(include_bytes!("../assets/parkeren.svg"));
const I_FILE: IconKind = IconKind::Svg(include_bytes!("../assets/file.svg"));
const I_CHECK: IconKind = IconKind::Svg(include_bytes!("../assets/nlcs-controle.svg"));
const I_QUANTITIES: IconKind = IconKind::Svg(include_bytes!("../assets/hoeveelheden.svg"));
const I_TABLE: IconKind = IconKind::Svg(include_bytes!("../assets/hoeveelhedenstaat.svg"));
const I_PROPERTY: IconKind = IconKind::Svg(include_bytes!("../assets/eigenschap.svg"));
const I_MUTATION: IconKind = IconKind::Svg(include_bytes!("../assets/bgt-mutatie.svg"));
const I_CPT: IconKind = IconKind::Svg(include_bytes!("../assets/sonderingen.svg"));
const I_SERVICES: IconKind = IconKind::Svg(include_bytes!("../assets/services.svg"));

enum Quick {
    Data(import::Dataset),
    Osm,
}

const QUICK: &[(&str, &str, Quick)] = &[
    ("GIS_US_TOPO", "USGS topografie|USGS topography", Quick::Data(import::Dataset::Raster { server: "w-us-usgs-tnm-topo-3857" })),
    ("GIS_US_ELEVATION", "USGS 3DEP hoogtekaart|USGS 3DEP elevation map", Quick::Data(import::Dataset::Raster { server: "w-us-usgs-3dep-hillshade-3857" })),
    ("GIS_US_BOUNDARIES", "Census bestuurlijke grenzen|Census administrative boundaries", Quick::Data(import::Dataset::Raster { server: "w-us-census-tigerweb-boundaries-3857" })),
    ("GIS_US_SOILS", "NRCS bodemkaart|NRCS soil map", Quick::Data(import::Dataset::Raster { server: "w-us-nrcs-ssurgo-soilmapunits-3857" })),
    ("GIS_Q_AERIAL", "Luchtfoto (PDOK)|Aerial photo (PDOK)", Quick::Data(import::Dataset::Raster { server: "pdok-luchtfoto" })),
    ("GIS_Q_CADASTRE", "Kadastrale kaart (PDOK)|Cadastral map (PDOK)", Quick::Data(import::Dataset::Raster { server: "pdok-kadastralekaart-wms" })),
    ("GIS_Q_AHN", "AHN hoogtekaart (PDOK)|AHN elevation map (PDOK)", Quick::Data(import::Dataset::Raster { server: "pdok-ahn-wms" })),
    ("GIS_Q_OSM_MAP", "OpenStreetMap-kaart (wereld)|OpenStreetMap map (world)", Quick::Data(import::Dataset::Raster { server: "osm-tiles" })),
    ("GIS_Q_SATELLITE", "Sentinel-2 satelliet (wereld)|Sentinel-2 satellite (world)", Quick::Data(import::Dataset::Raster { server: "eox-s2-wms" })),
    ("GIS_Q_BAG", "BAG panden (PDOK)|BAG buildings (PDOK)", Quick::Data(import::Dataset::Wfs { server: "pdok-bag-wfs", typename: "bag:pand", label: None, aci: 30 })),
    ("GIS_Q_PARCELS", "Kadastrale percelen (PDOK)|Cadastral parcels (PDOK)", Quick::Data(import::Dataset::Wfs { server: "pdok-kadastralekaart-wfs", typename: "kadastralekaart:Perceel", label: Some("perceelnummer"), aci: 3 })),
    ("GIS_Q_NWB", "NWB wegvakken (RWS)|NWB road sections (RWS)", Quick::Data(import::Dataset::Wfs { server: "pdok-nwbwegen-wfs", typename: "nwbwegen:wegvakken", label: Some("stt_naam"), aci: 2 })),
    ("GIS_Q_HECTO", "NWB hectometerpunten (RWS)|NWB hectometre posts (RWS)", Quick::Data(import::Dataset::Wfs { server: "pdok-nwbwegen-wfs", typename: "nwbwegen:hectopunten", label: Some("hectomtrng"), aci: 2 })),
    ("GIS_Q_RAIL", "Spoorassen (ProRail)|Rail centrelines (ProRail)", Quick::Data(import::Dataset::Wfs { server: "pdok-spoorwegen-wfs", typename: "spoorwegen:spooras", label: None, aci: 6 })),
    ("GIS_Q_OSM", "OpenStreetMap-vectoren (wereld)|OpenStreetMap vectors (world)", Quick::Osm),
    ("GIS_Q_NATURA2000", "Natura 2000 (PDOK)|Natura 2000 (PDOK)", Quick::Data(import::Dataset::Raster { server: "pdok-natura2000-wms" })),
    ("GIS_Q_GEOMORPHOLOGY", "Geomorfologische kaart (BRO)|Geomorphological map (BRO)", Quick::Data(import::Dataset::Raster { server: "pdok-bro-geomorfologie-wms" })),
    ("GIS_Q_SOIL_MAP", "Bodemkaart (BRO)|Soil map (BRO)", Quick::Data(import::Dataset::Raster { server: "pdok-bro-bodemkaart-wms" })),
    ("GIS_Q_HISGIS", "Minuutplans 1832 (HisGIS)|Cadastral maps 1832 (HisGIS)", Quick::Data(import::Dataset::Raster { server: "hisgis-minuutplans-1832" })),
    ("GIS_Q_TIJDREIS", "Topotijdreis 1900 (Kadaster)|Topotijdreis 1900 (Kadaster)", Quick::Data(import::Dataset::Raster { server: "topotijdreis-1900" })),
];

#[cfg(test)]
mod regional_quick_tests {
    use super::*;
    #[test]
    fn us_ribbon_shortcuts_resolve_to_us_raster_sources() {
        let catalogue=gis::catalog::all();
        let mut checked=0;
        for (command,_,quick) in QUICK.iter().filter(|(c,..)|c.starts_with("GIS_US_")) {
            if let Quick::Data(import::Dataset::Raster{server})=quick {
                let source=catalogue.iter().find(|s|s.id==*server).unwrap_or_else(||panic!("{command}: missing source {server}"));
                assert_eq!(source.country,"US");assert_eq!(source.kind,gis::servers::ServerKind::Wms);checked+=1;
            }else{panic!("{command}: expected raster source")}
        }
        assert_eq!(checked,4);
    }
}

fn ql(label: &'static str) -> &'static str {
    let (nl, en) = label.split_once('|').unwrap_or((label, label));
    lang::tr(nl, en)
}

fn is_raster(q: &Quick) -> bool {
    matches!(q, Quick::Data(import::Dataset::Raster { .. }))
}

fn tool(id: &'static str, label: &'static str, icon: IconKind) -> RibbonItem {
    RibbonItem::LargeTool(ToolDef { id, label, icon, event: ModuleEvent::Command(commands::canonical(id).to_string()) })
}

struct GisModule;

impl CadModule for GisModule {
    fn id(&self) -> &'static str {
        "open_infra_gis"
    }
    fn title(&self) -> &'static str {
        "GIS"
    }
    fn ribbon_groups(&self) -> &[RibbonGroup] {
        static GROUPS: OnceLock<Vec<RibbonGroup>> = OnceLock::new();
        GROUPS.get_or_init(|| {
            use lang::tr;
            let world = |c: &str| matches!(c, "GIS_Q_OSM_MAP" | "GIS_Q_SATELLITE" | "GIS_Q_OSM");
            let quick_nl = |raster: bool| -> Vec<(&'static str, &'static str, IconKind)> {
                QUICK.iter().filter(|(c, _, q)| !world(c) && !c.starts_with("GIS_US_") && is_raster(q) == raster).map(|(c, l, _)| (*c, ql(l), I_QUICK)).collect()
            };
            let quick_world: Vec<(&'static str, &'static str, IconKind)> = QUICK.iter().filter(|(c, ..)| world(c)).map(|(c, l, _)| (*c, ql(l), I_QUICK)).collect();
            let small = |id: &'static str, label: &'static str, icon: IconKind| RibbonItem::LabeledTool(ToolDef { id, label, icon, event: ModuleEvent::Command(commands::canonical(id).to_string()) });
            let menu = |id: &'static str, label: &'static str, icon: IconKind, items: Vec<(&'static str, &'static str, IconKind)>, default: &'static str| RibbonItem::LabeledDropdown { id, label, icon, items, default };
            let mut groups = vec![
                RibbonGroup {
                    title: tr("Locatie", "Location"),
                    tools: vec![
                        tool("GIS_LOCATIE", tr("Geo-locatie", "Geolocation"), I_LOCATION),
                        small("GIS_GEBIED", tr("Gebied", "Area"), I_AREA),
                        small("GIS_PUNT", tr("Punt info", "Point info"), I_POINT),
                        small("GIS_COORD", tr("Coördinaten", "Coordinates"), I_POINT),
                    ],
                },
                RibbonGroup {
                    title: tr("Kaarten & data", "Maps & data"),
                    tools: vec![
                        tool("GIS_SERVICES", tr("Services wereldwijd", "Services worldwide"), I_SERVICES),
                        tool("GIS_KAART", "WMS / TMS", I_MAP),
                        tool("GIS_WFS", "WFS", I_VECTOR),
                        tool("GIS_OSM", "OpenStreetMap", I_GLOBE),
                        RibbonItem::LargeDropdown { id: "GIS_Q_WERELD", label: tr("Snel (wereld)", "Quick (world)"), icon: I_LAYERS, items: quick_world, default: "GIS_Q_OSM_MAP" },
                        RibbonItem::LargeTool(ToolDef {
                            id: "GIS_BESTAND",
                            label: tr("Bestand openen", "Open file"),
                            icon: I_FILE,
                            event: ModuleEvent::PluginFileDialog {
                                command: format!("GIS_FILE {}", civiel::api::CHOSEN_FILE),
                                title: tr("Geodatabestand openen", "Open a geodata file").into(),
                                filter_name: "GeoJSON, Shapefile, GeoPackage, KML/KMZ, GPX, GML, CSV, GeoTIFF, ASC, JPG/PNG + world file, LAS/LAZ, E57, PLY, PTS, XYZ".into(),
                                extensions: gis::files::EXTENSIONS.iter().chain(gis::rasterbestand::EXTENSIONS.iter()).map(|e| e.to_string()).collect(),
                            },
                        }),
                    ],
                },
                RibbonGroup {
                    title: tr("Hoogte", "Elevation"),
                    tools: vec![
                        small("GIS_HOOGTEPUNTEN", tr("Hoogtepunten", "Spot heights"), I_POINT),
                        small("GIS_HOOGTELIJNEN", tr("Hoogtelijnen", "Contours"), I_CONTOURS),
                        small("GIS_PROFIEL", tr("Profiel", "Profile"), I_PROFILE),
                    ],
                },
                RibbonGroup {
                    title: tr("Uitvoer", "Output"),
                    tools: vec![
                        tool("GIS_TEKENBLAD", tr("Tekenblad", "Drawing sheet"), I_SHEET),
                        menu("GIS_MENU_EXPORT", tr("Exporteren", "Export"), I_IFC, vec![
                            ("GIS_IFC", "IFC 4x3", I_IFC),
                            ("GIS_EXPORT_GPKG", "GeoPackage", I_FILE),
                            ("GIS_EXPORT_GEOJSON", "GeoJSON", I_FILE),
                            if settings::things() { ("GIS_DWG_EXPORT", "DWG", I_FILE) } else { ("GIS_GEODATA", tr("DWG met GEODATA", "DWG with GEODATA"), I_LOCATION) },
                        ], "GIS_IFC"),
                        small("GIS_SERVERS", "Servers", I_SERVER),
                        small("GIS_IMPORT_REMOVE", tr("Import verwijderen", "Remove import"), I_LAYERS),
                        small("GIS_PROPERTY", tr("Op eigenschap", "By property"), I_PROPERTY),
                    ],
                },
                RibbonGroup {
                    title: tr("Bibliotheek", "Library"),
                    tools: vec![
                        small("GIS_INFRA_LIBRARY", tr("Infra-objecten", "Infrastructure"), I_CATALOGUE),
                        tool("GIS_VOERTUIGEN", tr("Voertuigen", "Vehicles"), I_VEHICLE),
                        small("GIS_VOERTUIGOVERZICHT", tr("Overzicht", "Catalogue"), I_CATALOGUE),
                        small("GIS_VEEGPAD", tr("Veegpad", "Swept path"), I_SWEPT),
                        small("GIS_PARKEERVAKKEN", tr("Parkeervakken", "Parking bays"), I_PARKING),
                    ],
                },
            ];
            if lang::dutch() {
                groups.insert(
                    3,
                    RibbonGroup {
                        title: tr("Nederland", "Netherlands"),
                        tools: vec![
                            menu(
                                "GIS_NL_BASIS",
                                tr("Basisdata NL", "Dutch base data"),
                                I_BGT,
                                vec![
                                    ("GIS_BGT", tr("BGT · BRK · KLIC (venster)", "BGT · BRK · KLIC (window)"), I_BGT),
                                    ("GIS_Q_BGT", tr("BGT importeren", "Import BGT"), I_BGT),
                                    ("GIS_BGT_UPDATE", tr("BGT bijwerken", "Update BGT"), I_BGT),
                                    ("GIS_Q_BRK", tr("Kadaster importeren", "Import cadastre"), I_KADASTER),
                                    ("GIS_KLIC", tr("KLIC-levering", "KLIC delivery"), I_KLIC),
                                    ("GIS_KLIC_REQUEST", tr("KLIC-aanvraag voorbereiden", "Prepare KLIC request"), I_KLIC),
                                    ("GIS_KLIC_WATCH", tr("KLIC-leveringen automatisch inlezen", "Read KLIC deliveries automatically"), I_KLIC),
                                    ("GIS_Q_GWSW", tr("GWSW-riolering", "GWSW sewers"), I_BGT),
                                    ("GIS_Q_CPT", tr("Sonderingen en boringen (BRO)", "CPTs and boreholes (BRO)"), I_CPT),
                                    ("GIS_AHN", tr("AHN (venster)", "AHN (window)"), I_AHN),
                                    ("GIS_POINT_CLOUD", tr("AHN-puntenwolk", "AHN point cloud"), I_CLOUD),
                                    ("GIS_PLANS", tr("Ruimtelijke plannen", "Spatial plans"), I_LAYERS),
                                    ("GIS_PDOK", tr("PDOK-catalogus", "PDOK catalogue"), I_PDOK),
                                ],
                                "GIS_BGT",
                            ),
                            menu("GIS_NL_KAART", tr("Kaartbeeld NL", "Dutch maps"), I_LAYERS, quick_nl(true), "GIS_Q_AERIAL"),
                            menu("GIS_NL_DATA", tr("Vectordata NL", "Dutch vector data"), I_QUICK, quick_nl(false), "GIS_Q_BAG"),
                            menu(
                                "GIS_NL_NLCS",
                                "NLCS",
                                I_CHECK,
                                vec![
                                    ("GIS_NLCS_CHECK", tr("Controle", "Check"), I_CHECK),
                                    ("GIS_QUANTITIES", tr("Hoeveelheden", "Quantities"), I_QUANTITIES),
                                    ("GIS_QUANTITIES_TABLE", tr("Hoeveelhedenstaat", "Bill of quantities"), I_TABLE),
                                    ("GIS_BGT_MUTATION", tr("BGT-mutatie", "BGT mutation"), I_MUTATION),
                                    ("GIS_NLCSPP_CHECK", tr("NLCS++-controle (netbeheer)", "NLCS++ check (utilities)"), I_CHECK),
                                    ("GIS_NLCSPP_EXPORT", tr("NLCS++-levering (XML)", "NLCS++ delivery (XML)"), I_FILE),
                                ],
                                "GIS_NLCS_CHECK",
                            ),
                        ],
                    },
                );
            }
            if localisation::current()==localisation::Region::UnitedStates {
                let mut tools=vec![small("GIS_US_SERVICES", tr("Services VS", "US services"), I_SERVICES)];
                tools.extend(QUICK.iter().filter(|(c,..)|c.starts_with("GIS_US_")).map(|(c,l,_)|small(c,ql(l),I_MAP)));
                groups.insert(3,RibbonGroup{title:tr("Verenigde Staten","United States"),tools});
            }
            if settings::things() {
                groups.insert(1, RibbonGroup { title: tr("Objecten", "Objects"), tools: vec![tool("GIS_SOURCE", tr("Objecten", "Objects"), I_CATALOGUE), tool("GIS_FORM_DRAFT", sources::window::title(), I_FILE)] });
                groups.insert(2, RibbonGroup { title: tr("Project", "Project"), tools: vec![RibbonItem::LargeTool(ToolDef {
                    id: "GIS_DWG_IMPORT",
                    label: tr("DWG importeren", "Import DWG"),
                    icon: I_FILE,
                    event: ModuleEvent::PluginFileDialog {
                        command: format!("GIS_DWG_IMPORT {}", civiel::api::CHOSEN_FILE),
                        title: tr("DWG of DXF importeren als project", "Import a DWG or DXF as a project").into(),
                        filter_name: "DWG, DXF".into(),
                        extensions: vec!["dwg".into(), "dxf".into()],
                    },
                })] });
            }
            groups
        })
    }
}

struct AreaCmd {
    first: Option<[f64; 2]>,
    site: Site,
    unit_factor: f64,
}

impl InteractiveCommand for AreaCmd {
    fn prompt(&self) -> String {
        if self.first.is_none() { crate::lang::tr("GIS: eerste hoek van het importgebied", "GIS: first corner of the import area").into() } else { crate::lang::tr("GIS: tegenoverliggende hoek", "GIS: opposite corner").into() }
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let Some(a) = self.first else {
            self.first = Some([pt[0], pt[1]]);
            return CommandStep::NeedPoint;
        };
        let b = [pt[0], pt[1]];
        let pa = self.site.from_drawing(a, self.unit_factor);
        let pb = self.site.from_drawing(b, self.unit_factor);
        let unit = self.site.crs_unit_in_metres();
        let w = (pa[0] - pb[0]).abs() * unit;
        let h = (pa[1] - pb[1]).abs() * unit;
        if w < 1.0 || h < 1.0 {
            return CommandStep::Cancel;
        }
        let mut site = self.site.clone();
        let (w, h) = ((w * 10.0).round() / 10.0, (h * 10.0).round() / 10.0);
        let centre = [(pa[0] + pb[0]) / 2.0, (pa[1] + pb[1]) / 2.0];
        bridge::spawn_command(move || match bridge::place(&mut site, Place::Coordinates(centre)).and_then(|()| {
            site.set_size_in_metres(w, h);
            bridge::save_site(&site)
        }) {
            Ok(site) => {
                bridge::info(&crate::lang::tr_format!("Importgebied {} × {} m rond X {:.2} Y {:.2} ({}).", "Import area {} × {} m around X {:.2} Y {:.2} ({}).", w, h, site.origin_e, site.origin_n, site.crs));
                ui::repaint();
            }
            Err(e) => bridge::error(&crate::lang::tr_format!("Gebied niet opgeslagen: {e}", "Area not stored: {e}")),
        });
        CommandStep::Done
    }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let Some(a) = self.first else { return Vec::new() };
        let p = |x: f64, y: f64| [x, y, 0.0];
        vec![PreviewWire::with_color(
            vec![p(a[0], a[1]), p(pt[0], a[1]), p(pt[0], pt[1]), p(a[0], pt[1]), p(a[0], a[1])],
            [0.95, 0.6, 0.15, 1.0],
        )]
    }
}

struct PointCmd {
    site: Site,
    unit_factor: f64,
}

impl InteractiveCommand for PointCmd {
    fn prompt(&self) -> String {
        crate::lang::tr("GIS: wijs een punt aan", "GIS: pick a point").into()
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let p = self.site.from_drawing([pt[0], pt[1]], self.unit_factor);
        let (site, unit) = (self.site.crs.clone(), self.unit_factor);
        bridge::spawn_command(move || {
            let mut lines = vec![format!("{site}: X {:.3}  Y {:.3}", p[0], p[1])];
            if let Ok(ll) = gis::crs::transform(&site, "EPSG:4326", p) {
                lines.push(format!("WGS 84: {:.8} N  {:.8} E", ll[1], ll[0]));
                let utm = gis::crs::utm_code_for(ll[0], ll[1]);
                for other in ["EPSG:28992".to_string(), utm] {
                    if other != site {
                        if let (Ok(q), Some(i)) = (gis::crs::transform(&site, &other, p), gis::crs::known(&other)) {
                            lines.push(format!("{}: X {:.3}  Y {:.3}", i.name, q[0], q[1]));
                        }
                    }
                }
            }
            let _ = unit;
            if let Ok(ll) = gis::crs::transform(&site, "EPSG:4326", p) {
                let spot = gis::terrain::heights_at(ll[0], ll[1]);
                let show = |h: &gis::terrain::SpotHeight| h.height.map(|z| format!("{} m {}", if h.nap { hoogte::nap(z, 2) } else { format!("{z:+.2}") }, h.datum)).unwrap_or_else(|| "—".into());
                let ground = spot.ground.as_ref().map(|h| format!("{} {} {}", h.source, lang::tr("maaiveld", "ground"), show(h)));
                let surface = spot.surface.as_ref().map(|h| {
                    let same = spot.ground.as_ref().is_some_and(|ground| ground.source == h.source);
                    format!("{}{} {}", if same { String::new() } else { format!("{} ", h.source) }, lang::tr("oppervlak", "surface"), show(h))
                });
                lines.extend(Some(ground.into_iter().chain(surface).collect::<Vec<_>>().join(" · ")).filter(|heights| !heights.is_empty()));
                lines.extend(spot.no_answer);
            }
            bridge::info(&lines.join("  |  "));
            ui::send(ui::UiMsg::Picked { point: p, source_crs: site });
        });
        CommandStep::Done
    }
}

struct ProfileCmd {
    route: Vec<[f64; 2]>,
    picking_route: bool,
    site: Site,
}

impl InteractiveCommand for ProfileCmd {
    fn prompt(&self) -> String {
        match (self.picking_route, self.route.len()) {
            (true, 0) => crate::lang::tr("GIS-profiel: beginpunt van de profiellijn", "GIS profile: start of the profile line").into(),
            (true, 1) => crate::lang::tr("GIS-profiel: volgend punt", "GIS profile: next point").into(),
            (true, _) => crate::lang::tr("GIS-profiel: volgend punt [Enter = klaar]", "GIS profile: next point [Enter = done]").into(),
            (false, _) => crate::lang::tr("GIS-profiel: linkeronderhoek van het lengteprofiel", "GIS profile: lower left corner of the long section").into(),
        }
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        if self.picking_route {
            self.route.push([pt[0], pt[1]]);
            return CommandStep::NeedPoint;
        }
        let (site, route, at) = (self.site.clone(), self.route.clone(), [pt[0], pt[1]]);
        bridge::spawn_command(move || {
            bridge::push_info(lang::tr("GIS-profiel: hoogtes langs de lijn ophalen …", "GIS profile: fetching the heights along the line …"));
            let opt = hoogte::settings();
            match hoogte::profile(&site, &route, at, &opt, &|_| {}) {
                Ok(m) => bridge::info(&m),
                Err(e) => bridge::error(&format!("{}: {e}", lang::tr("Profiel", "Profile"))),
            }
        });
        CommandStep::Done
    }
    fn on_enter(&mut self) -> CommandStep {
        if self.picking_route && self.route.len() >= 2 {
            self.picking_route = false;
            CommandStep::NeedPoint
        } else {
            CommandStep::Cancel
        }
    }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let mut pts: Vec<[f64; 3]> = self.route.iter().map(|p| [p[0], p[1], 0.0]).collect();
        if self.picking_route {
            if pts.is_empty() {
                return Vec::new();
            }
            pts.push(pt);
            return vec![PreviewWire::with_color(pts, [0.95, 0.6, 0.15, 1.0])];
        }
        let length: f64 = self.route.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
        let foot = vec![[pt[0], pt[1], 0.0], [pt[0] + length, pt[1], 0.0]];
        vec![PreviewWire::with_color(pts, [0.95, 0.6, 0.15, 1.0]), PreviewWire::with_color(foot, [0.4, 0.8, 1.0, 1.0])]
    }
}

fn selected_route(host: &mut dyn HostApi) -> Result<Option<Vec<[f64; 2]>>, &'static str> {
    use ocs_plugin_api::host::codec::EntityType;
    let sel = host.selection();
    if sel.len() != 1 {
        return Ok(None);
    }
    let doc = host.document();
    let Some(line) = doc.get_entity(sel[0]) else { return Ok(None) };
    let route = match line {
        EntityType::LwPolyline(l) if l.vertices.len() >= 2 => {
            let mut pts: Vec<[f64; 2]> = l.vertices.iter().map(|v| [v.location.x, v.location.y]).collect();
            if l.is_closed {
                pts.push(pts[0]);
            }
            pts
        }
        EntityType::Line(l) => vec![[l.start.x, l.start.y], [l.end.x, l.end.y]],
        _ => return Ok(None),
    };
    if !doc.block_records.get("*Model_Space").is_some_and(|b| b.handle == line.common().owner_handle) {
        return Err(lang::tr("Kies de profiellijn op het tabblad Model.", "Select the profile line on the Model tab."));
    }
    Ok(Some(route))
}

fn ahn_command(host: &mut dyn HostApi, verb: &str, cmd: &str) {
    let Some(site) = require_site(host) else { return };
    let mut opt = hoogte::settings();
    let initial = opt.cloud.clone();
    if verb == "GIS_POINT_CLOUD" {
        if let Err(msg) = choose_points(&mut opt.cloud, &civiel::api::Args::of_a_line(cmd)) {
            bridge::warn(host, &msg);
            bridge::reply(false, &msg);
            return;
        }
    }
    let verb = verb.to_string();
    bridge::tell(host, &format!("[Open Infra] {verb} …"));
    bridge::spawn_command(move || {
        let progress = |_: String| {};
        let result = match verb.as_str() {
            "GIS_SPOT_HEIGHTS" => hoogte::spot_heights(&site, &opt, &progress),
            "GIS_CONTOURS" => hoogte::contour_lines(&site, &opt, &progress),
            _ if ask_point_cloud(&site, &opt, initial) => {
                bridge::push_info(lang::tr("GIS_POINT_CLOUD: kies in het GIS-venster hoe de puntenwolk binnenkomt.", "GIS_POINT_CLOUD: choose in the GIS window how the point cloud comes in."));
                return;
            }
            _ => hoogte::point_cloud(&site, &opt, &progress),
        };
        report_ahn(&verb, result);
    });
}

fn choose_points(cloud: &mut gis::pointcloud::Options, args: &civiel::api::Args) -> Result<(), String> {
    if let Some(classes) = args.str("KLASSEN") {
        cloud.select_classes(classes)?;
    }
    if let Some(edition) = args.str("EDITIE") {
        cloud.edition = gis::pointcloud::AskedEdition::named(Some(edition))?;
    }
    Ok(())
}

fn ask_point_cloud(site: &gis::site::Site, opt: &hoogte::AhnOptions, initial: gis::pointcloud::Options) -> bool {
    let cloud = &opt.cloud;
    let can_ask = cloud.has_selected_classes() && !bridge::scripted() && ui::available();
    let count = || gis::pointcloud::tile_levels(basisdata::rd_bbox(site)?, cloud.edition, &|_| {});
    let Some(plan) = gis::pointcloud::ask_first(can_ask, cloud.spacing, count) else { return false };
    let Some(target) = bridge::target() else { return false };
    let (s, o) = (site.clone(), opt.clone());
    let coarser: ui::Fallback = Box::new(move || {
        std::thread::spawn(move || {
            bridge::with_command_context(target, Some(s.clone()), None, || {
                report_ahn("GIS_POINT_CLOUD", hoogte::point_cloud(&s, &o, &|_| {}));
            });
        });
    });
    ui::ask(ui::UiMsg::AskPointCloud { site: site.clone(), initial, cloud: cloud.clone(), plan }, coarser).is_ok()
}

pub(crate) fn report_ahn(verb: &str, result: Result<String, bridge::ImportError>) {
    match result.map_err(String::from) {
        Ok(m) => bridge::info(&m),
        Err(e) => bridge::error(&format!("{verb}: {e}")),
    }
}

struct TableCmd;

impl InteractiveCommand for TableCmd {
    fn prompt(&self) -> String {
        lang::tr("Hoeveelhedenstaat: linkerbovenhoek van de tabel", "Bill of quantities: top left corner of the table").into()
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let at = [pt[0], pt[1]];
        bridge::spawn_command(move || match quantity_table::place(at) {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("{}: {e}", lang::tr("Hoeveelhedenstaat", "Bill of quantities"))),
        });
        CommandStep::Done
    }
}

fn property_command(cmd: &str) {
    let a = civiel::api::Args::parse(cmd.split_once(char::is_whitespace).map_or("", |(_, rest)| rest));
    let for_the_window = a.is_empty() && !bridge::scripted() || a.str("DO").is_some_and(|told| told.eq_ignore_ascii_case("window"));
    if for_the_window && ui::open(ui::Tab::Property).is_ok() {
        ui::send(ui::UiMsg::Property { property: a.str("PROPERTY").map(str::to_owned), group: a.str("GROUP").map(str::to_owned), only_selected: by_property::only_selected(&a) });
        return bridge::reply(true, lang::tr("Venster Op eigenschap geopend", "Window By property opened"));
    }
    let a = if for_the_window { a.without(&["DO"]) } else { a };
    bridge::spawn_command(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| by_property::command(&a))).unwrap_or_else(|p| Err(panic_text(p.as_ref())));
        match result {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("GIS_PROPERTY: {e}")),
        }
    });
}

fn nlcs_command(host: &mut dyn HostApi, verb: &str) {
    let verb = verb.to_string();
    bridge::tell(host, &format!("[Open Infra] {verb} …"));
    bridge::spawn_command(move || {
        let result = || -> Result<String, String> {
            let t = bridge::target().ok_or(lang::tr("geen tekening actief", "no active drawing"))?;
            let doc = bridge::snapshot()?;
            match verb.as_str() {
                "GIS_QUANTITIES" => {
                    let q = hoeveelheden::compute(&doc, t.unit_factor, None).without_annotation();
                    let path = bridge::beside_drawing(lang::tr("hoeveelheden.csv", "quantities.csv"));
                    let path = output::write(&path, hoeveelheden::csv(&q))?;
                    let looks = q.looks();
                    let rows = hoeveelheden::per_object(&q);
                    let top: Vec<String> = rows.iter().take(6).map(|r| format!("{} ({}) {}", r.object_label(), hoeveelheden::status_label(&r.status), r.told(&looks))).collect();
                    let note = q.notes().map(|n| format!(" — {n}")).unwrap_or_default();
                    Ok(lang::tr_format!("Hoeveelheden van {} objecten in {}: {}{}{note}", "Quantities of {} objects in {}: {}{}{note}", q.entities(), path.display(), top.join("; "), if rows.len() > 6 { " …" } else { "" }))
                }
                _ => {
                    let scale = nlcs_check::drawing_scale(&doc, t.unit_factor);
                    let opt = nlcs_check::Options { unit_factor: t.unit_factor, scale, ..Default::default() };
                    let r = nlcs_check::check(&doc, &opt);
                    if verb == "GIS_NLCS_REPAIR" {
                        return nlcs_check::repair(&doc, &r.repairs());
                    }
                    let path = bridge::beside_drawing(lang::tr("nlcs-controle.md", "nlcs-check.md"));
                    let path = output::write(&path, nlcs_check::markdown(&r, &bridge::drawing_name(), &opt))?;
                    let path = path.display();
                    if !nlcs_check::applies() {
                        return Ok(format!("{}. {}: {path}", nlcs_check::elsewhere(), lang::tr("Rapport", "Report")));
                    }
                    let faults = nlcs_check::counted(r.count(nlcs_check::Severity::Fout), lang::tr("fout", "error"), lang::tr("fouten", "errors"));
                    let warnings = nlcs_check::counted(r.count(nlcs_check::Severity::Waarschuwing), lang::tr("waarschuwing", "warning"), lang::tr("waarschuwingen", "warnings"));
                    let coverage = r.coverage().map(|said| format!("{said} ")).unwrap_or_default();
                    let notes = nlcs_check::counted(r.count(nlcs_check::Severity::Info), lang::tr("melding", "note"), lang::tr("meldingen", "notes"));
                    Ok(lang::tr_format!("NLCS-controle: {} — {faults}, {warnings}, {notes}. {coverage}Rapport: {path}", "NLCS check: {} — {faults}, {warnings}, {notes}. {coverage}Report: {path}", r.outcome()))
                }
            }
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(result)).unwrap_or_else(|p| Err(panic_text(p.as_ref())));
        match result {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("{verb}: {e}")),
        }
    });
}

pub(crate) fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    let msg = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
    format!("{} {msg}", lang::tr("interne fout:", "internal error:"))
}

pub struct OpenInfra;

fn mutation_command(host: &mut dyn HostApi, cmd: &str) {
    if require_site(host).is_none() {
        return;
    }
    let args = civiel::api::Args::parse(cmd.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or(""));
    let flag = |w: &str| args.words.iter().any(|x| x.eq_ignore_ascii_case(w));
    let only = if flag("SELECTIE") || flag("SELECTION") {
        match bridge::selection() {
            Ok(h) if !h.is_empty() => Some(h.into_iter().collect()),
            _ => {
                bridge::warn(host, lang::tr("[Open Infra] GIS_BGT_MUTATION SELECTIE: selecteer eerst de objecten.", "[Open Infra] GIS_BGT_MUTATION SELECTION: select the objects first."));
                bridge::reply(false, lang::tr("niets geselecteerd", "nothing selected"));
                return;
            }
        }
    } else {
        None
    };
    let bronhouder = args.str("BRONHOUDER").unwrap_or("").to_string();
    let as_built = flag("GEREALISEERD");
    bridge::tell(host, lang::tr("[Open Infra] BGT-mutatie maken …", "[Open Infra] Making the BGT change file …"));
    bridge::spawn_command(move || match bgt_mutatie::export(&bronhouder, as_built, only) {
        Ok(m) => bridge::info(&m),
        Err(e) => bridge::error(&format!("GIS_BGT_MUTATION: {e}")),
    });
}

fn ifc_command(host: &mut dyn HostApi, cmd: &str) {
    let args = civiel::api::Args::parse(cmd.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or(""));
    let request = ifc::Request::of(&args);
    bridge::tell(host, lang::tr("[Open Infra] IFC 4x3 exporteren …", "[Open Infra] Exporting IFC 4x3 …"));
    bridge::spawn_command(move || {
        let _ = civiel::api::take();
        match ifc::command("GIS_IFC", request, &|_| {}) {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("GIS_IFC: {e}")),
        }
    });
}

fn exchange_command(host: &mut dyn HostApi, verb: &str, cmd: &str) {
    let given = cmd.split_once(char::is_whitespace).map(|(_, a)| std::path::PathBuf::from(a.trim().trim_matches('"'))).filter(|p| !p.as_os_str().is_empty());
    let import = (verb == "GIS_DWG_IMPORT").then(|| given.clone().zip(bridge::opener(host)));
    if matches!(import, Some(None)) {
        bridge::warn(host, "[Open Infra] GIS_DWG_IMPORT <.dwg | .dxf>");
        bridge::reply(false, "GIS_DWG_IMPORT <.dwg | .dxf>");
        return;
    }
    let verb = verb.to_string();
    bridge::spawn_command(move || {
        let _ = civiel::api::take();
        let done = match import.flatten() {
            Some((path, opener)) => project::import(&path, opener),
            None => project::export(given),
        };
        match done {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("{verb}: {e}")),
        }
    });
}

fn geodata_command(host: &mut dyn HostApi, cmd: &str) {
    let Some(site) = require_site(host) else { return };
    let arg = cmd.split_once(char::is_whitespace).map(|(_, a)| a.trim().trim_matches('"').to_string()).unwrap_or_default();
    bridge::tell(host, &format!("[Open Infra] GEODATA {} …", lang::tr("schrijven", "writing")));
    bridge::spawn_command(move || {
        let run = || -> Result<String, String> {
            let t = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no drawing active"))?;
            let mut doc = bridge::snapshot()?;
            gis::geodata::set_geodata(&mut doc, &site, t.unit_factor)?;
            let path = project::exchange_file(if arg.is_empty() { bridge::beside_drawing("geodata.dwg") } else { std::path::PathBuf::from(&arg) })?;
            let format = project::write(&doc, &path)?;
            civiel::api::note("bestand", path.to_string_lossy().into_owned());
            Ok(format!(
                "{} {} ({}, {} {:.3} {:.3}{}): {}",
                lang::tr("Kopie met GEODATA geschreven", "Copy with GEODATA written"),
                if format == project::Format::Dxf { "DXF" } else { "DWG" },
                site.crs,
                lang::tr("basispunt", "base point"),
                site.origin_e,
                site.origin_n,
                if site.absolute { lang::tr(", absoluut", ", absolute") } else { "" },
                path.display()
            ))
        };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|p| Err(panic_text(p.as_ref()))) {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("GIS_GEODATA: {e}")),
        }
    });
}

fn klic_aanvraag_command(host: &mut dyn HostApi, cmd: &str) {
    let Some(site) = require_site(host) else { return };
    let args = civiel::api::Args::parse(cmd.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or(""));
    let unit = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
    let sel = host.selection();
    let request = || {
        let clear = lang::tr(" Wis de selectie voor het hele projectgebied.", " Clear the selection for the whole project area.");
        let handle = civiel::puntenwolk::outline_handle(&sel, clear)?;
        let to_rd = |p| if site.crs.eq_ignore_ascii_case("EPSG:28992") { Ok(p) } else { gis::crs::transform(&site.crs, "EPSG:28992", p) };
        let Some(h) = handle else {
            let [a, b, c, d] = site.bbox();
            let rd = [[a, b], [c, b], [c, d], [a, d]].into_iter().map(to_rd).collect::<Result<_, _>>()?;
            return gis::klic_aanvraag::request_polygon(rd, 0.0);
        };
        let (pts, inset) = civiel::puntenwolk::request_ring(host.document().get_entity(h), unit)?;
        let rd = pts.iter().map(|&p| to_rd(site.from_drawing(p, unit))).collect::<Result<Vec<_>, _>>()?;
        let length = |p: &[[f64; 2]], i: usize| {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            (a[0] - b[0]).hypot(a[1] - b[1])
        };
        let scale = (0..pts.len()).map(|i| length(&rd, i) / length(&pts, i)).fold(0.0, f64::max);
        gis::klic_aanvraag::request_polygon(rd, inset * scale)
    };
    let (ring, outside) = match request() {
        Ok(ring) => ring,
        Err(e) => {
            bridge::warn(host, &format!("[Open Infra] GIS_KLIC_REQUEST: {e}"));
            bridge::reply(false, &e);
            return;
        }
    };
    bridge::tell(host, &format!(
        "[Open Infra] {} ({}) …",
        lang::tr("KLIC-aanvraag voorbereiden", "Preparing KLIC request"),
        if !sel.is_empty() { lang::tr("geselecteerde omtrek", "selected outline") } else { lang::tr("importgebied van het project", "project import extent") }
    ));
    let path = args.str("PAD").map(std::path::PathBuf::from).unwrap_or_else(|| bridge::beside_drawing("klic-aanvraag.json"));
    let fallback = site.label.clone();
    bridge::spawn_command(move || {
        let a = gis::klic_aanvraag::from_args(&args, ring, &fallback);
        match gis::klic_aanvraag::prepare(a, &path, outside) {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("GIS_KLIC_REQUEST: {e}")),
        }
    });
}

fn nlcspp_command(host: &mut dyn HostApi, verb: &str, cmd: &str) {
    let Some(site) = require_site(host) else { return };
    let rest = cmd.split_once(char::is_whitespace).map(|(_, a)| a.trim()).unwrap_or("");
    let args = civiel::api::Args::parse(rest);
    let verb = verb.to_string();
    let operator = args.str("NETBEHEERDER").and_then(nlcspp::model::operator).unwrap_or("Enexis").to_string();
    let project = nlcspp_host::Project {
        nummer: args.str("PROJECTNUMMER").map(str::to_string).unwrap_or_else(|| site.label.clone()),
        aannemer: args.str("AANNEMER").map(str::to_string).unwrap_or_default(),
        tekeningtype: args.str("TEKENINGTYPE").map(|t| t.replace('_', " ").to_uppercase()).unwrap_or_else(|| "DEFINITIEF ONTWERP".into()),
        volgnummer: args.str("VOLGNUMMER").and_then(|v| v.parse().ok()),
        toelichting: String::new(),
    };
    let path = args.str("PAD").map(str::to_string).or_else(|| (verb == "GIS_NLCSPP_IMPORT").then(|| rest.trim_matches('"').to_string()));
    bridge::tell(host, &format!("[Open Infra] {verb} …"));
    bridge::spawn_command(move || {
        let run = || -> Result<String, String> {
            let t = bridge::target().ok_or(crate::lang::tr("geen tekening actief", "no drawing active"))?;
            if verb == "GIS_NLCSPP_IMPORT" {
                let p = path.filter(|p| !p.is_empty()).ok_or(lang::tr("GIS_NLCSPP_IMPORT <levering.xml>", "GIS_NLCSPP_IMPORT <delivery.xml>"))?;
                return nlcspp_host::import(&site, std::path::Path::new(&p), t.unit_factor);
            }
            let doc = bridge::snapshot()?;
            let (xml, findings, n) = nlcspp_host::delivery(&doc, &site, t.unit_factor, &operator, &project)?;
            if n == 0 {
                return Err(lang::tr("geen NLCS++-objecten in de tekening (lagen *-OI-KL-* of objectdata nlcspp_object)", "no NLCS++ objects in the drawing (layers *-OI-KL-* or object data nlcspp_object)").into());
            }
            let (a, b, c) = nlcspp::check::counts(&findings);
            civiel::api::note("objecten", n);
            civiel::api::note("fouten", a);
            civiel::api::note("waarschuwingen", b);
            civiel::api::note("informerend", c);
            let report = bridge::beside_drawing("nlcspp-controle.md");
            let report = output::write(&report, nlcspp::check::markdown(&findings, &format!("{} ({operator})", bridge::drawing_name()), nlcspp_host::language()))?;
            let summary = lang::tr_format!("NLCS++ ({operator}, V12.1): {n} objecten — {a} fout(en), {b} waarschuwing(en), {c} informerend. Rapport: {}", "NLCS++ ({operator}, V12.1): {n} objects — {a} error(s), {b} warning(s), {c} for information. Report: {}", report.display());
            if verb == "GIS_NLCSPP_CHECK" {
                return Ok(summary);
            }
            let out = path.map(std::path::PathBuf::from).unwrap_or_else(|| bridge::beside_drawing("nlcspp.xml"));
            let out = output::write(&out, xml)?;
            civiel::api::note("bestand", out.to_string_lossy().into_owned());
            Ok(crate::lang::tr_format!("{summary} Levering: {} (met de tekening als DWG, minimaal R2000; Handle = CAD-handle).", "{summary} Delivery: {} (with the drawing as DWG, at least R2000; Handle = CAD handle).", out.display()))
        };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|p| Err(panic_text(p.as_ref()))) {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("{verb}: {e}")),
        }
    });
}

fn hatches_left_out(left_out: &[(String, &str)]) -> String {
    if left_out.is_empty() {
        return String::new();
    }
    let list: Vec<String> = left_out.iter().take(10).map(|(h, why)| format!("{h} ({why})")).collect();
    let more = if left_out.len() > 10 { format!(" {} {}", lang::tr("en", "and"), left_out.len() - 10) } else { String::new() };
    format!(
        " {} {}{more}.",
        lang::tr("Niet geëxporteerd, arcering met ellipsranden die niet na te gaan is:", "Not exported, hatch with elliptic edges that cannot be checked:"),
        list.join(", ")
    )
}

fn kinds_left_out(left_out: &std::collections::BTreeMap<&str, usize>) -> String {
    if left_out.is_empty() {
        return String::new();
    }
    let list: Vec<String> = left_out.iter().map(|(kind, n)| format!("{n} {kind}")).collect();
    format!(
        " {} {}. {}",
        lang::tr("Niet geëxporteerd, want geodata kent deze soorten niet:", "Not exported, as geodata does not have these kinds:"),
        list.join(", "),
        lang::tr("Bewaar daarvoor de tekening zelf.", "Keep the drawing itself for those.")
    )
}

fn unmarked_in_frames(handles: &[String]) -> String {
    if handles.is_empty() {
        return String::new();
    }
    let list = handles.iter().take(10).cloned().collect::<Vec<_>>().join(", ");
    let more = if handles.len() > 10 { format!(" {} {}", lang::tr("en", "and"), handles.len() - 10) } else { String::new() };
    format!(
        " {} {list}{more}. {}",
        lang::tr(
            "Meegeëxporteerd maar in een profielkader zonder profielmerk:",
            "Exported, but in a profile frame without a profile mark:"
        ),
        lang::tr(
            "Is dit profielgrafiek uit een oudere tekening, maak dat profiel dan opnieuw; dan blijft het buiten de export.",
            "If this is profile graphics from an older drawing, make that profile again; then it stays out of the export."
        )
    )
}

fn export_command(host: &mut dyn HostApi, verb: &str, cmd: &str) {
    let Some(site) = require_site(host) else { return };
    let args = civiel::api::Args::parse(cmd.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or(""));
    let flag = |k: &str| args.words.iter().any(|w| w.eq_ignore_ascii_case(k));
    let given = args.words.iter().find(|w| w.contains('.') || w.contains('/') || w.contains('\\')).cloned();
    let ext = if verb == "GIS_EXPORT_GEOJSON" { "geojson" } else { "gpkg" };
    let path = given.map(std::path::PathBuf::from).unwrap_or_else(|| bridge::beside_drawing(&format!("export.{ext}")));
    let everything = flag("ALLES") || flag("ALL");
    let opt = geoexport::Options { selection: None, left_out: Default::default(), layers: args.str("LAGEN").map(str::to_string), annotation: everything, round_trip: true, whole_things: settings::things() && !everything };
    let selection = flag("SELECTIE") || flag("SELECTION");
    let moved_into = args.str("STELSEL").map(str::to_string);
    let command = civiel::api::split(cmd).into_iter().filter(|w| !["STELSEL=", "ID="].iter().any(|key| w.to_uppercase().starts_with(key))).map(|w| civiel::api::quoted(&w)).collect::<Vec<_>>().join(" ");
    bridge::tell(host, &format!("[Open Infra] {} {} …", lang::tr("Exporteren naar", "Exporting to"), path.display()));
    bridge::spawn_command(move || {
        let run = || -> Result<String, String> {
            let t = bridge::target().ok_or(lang::tr("geen tekening actief", "no active drawing"))?;
            let doc = bridge::snapshot()?;
            let mut opt = opt;
            if selection {
                opt.selection = Some(bridge::selection()?.into_iter().collect());
            }
            let mut elsewhere = civiel::herkomst::Elsewhere::find(&doc, &site, t.unit_factor, moved_into.as_deref(), civiel::herkomst::DrawnTogether::read)?;
            let to_convert = elsewhere.to_convert();
            let brought = (!to_convert.is_empty()).then(|| geoexport::brought_into_the_project(&doc, &site, t.unit_factor, to_convert)).transpose()?;
            elsewhere.could_not_be_rebuilt(brought.iter().flat_map(|brought| &brought.not_rebuilt).copied());
            opt.left_out = elsewhere.place_not_known();
            let of_other_systems = elsewhere.told(&doc, &site, t.unit_factor, &command, &|h| doc.get_entity(h).is_some_and(|e| opt.asks_for(e)));
            let doc = brought.as_ref().map_or(&doc, |brought| &brought.doc);
            let geoexport::Report { features: feats, things, hatches_left_out: left_out, kinds_left_out: kinds, unmarked_in_frames: unmarked } = geoexport::features_reporting(doc, &site, t.unit_factor, &opt)?;
            if feats.is_empty() && things.is_empty() {
                return Err(lang::tr("niets om te exporteren (lege tekening, selectie of filter)", "nothing to export (empty drawing, selection or filter)").to_string() + &of_other_systems + &hatches_left_out(&left_out) + &kinds_left_out(&kinds));
            }
            let styles = geoexport::styles(doc, &feats, &things, t.unit_factor);
            let geojson = path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "geojson" | "json"));
            let path = if geojson {
                let mut out = output::create(&path)?;
                geoexport::geojson(&feats, &things, &site, &styles, &mut out).map_err(|e| format!("{}: {e}", path.display()))?;
                out.finish()?
            } else {
                geoexport::geopackage(&feats, &things, &site, &path, &styles)?;
                path
            };
            let (p, l, a) = geoexport::counts(&feats, &things);
            civiel::api::note("punten", p);
            civiel::api::note("lijnen", l);
            civiel::api::note("vlakken", a);
            Ok(format!(
                "{} {}: {p} {}, {l} {}, {a} {} ({}).",
                if geojson { "GeoJSON" } else { "GeoPackage" },
                path.display(),
                lang::tr("punten", "points"),
                lang::tr("lijnen", "lines"),
                lang::tr("vlakken", "areas"),
                if geojson { "WGS 84".to_string() } else { site.crs.clone() }
            ) + &of_other_systems + &hatches_left_out(&left_out) + &kinds_left_out(&kinds) + &unmarked_in_frames(&unmarked))
        };
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(run)).unwrap_or_else(|p| Err(panic_text(p.as_ref()))) {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("GIS_EXPORT: {e}")),
        }
    });
}

fn server_args(cmd: &str) -> Option<(String, Option<String>, Option<f64>)> {
    let words: Vec<String> = civiel::api::split(cmd).into_iter().skip(1).collect();
    let kv = |k: &str| words.iter().find_map(|w| w.split_once('=').filter(|(a, _)| a.eq_ignore_ascii_case(k)).map(|(_, v)| v.to_string()));
    let id = match kv("JAAR").or_else(|| kv("YEAR")) {
        Some(y) => format!("topotijdreis-{y}"),
        None => words.iter().find(|w| !w.contains('='))?.clone(),
    };
    Some((id, kv("LAAG").or_else(|| kv("LAYER")), kv("RES").and_then(|r| r.replace(',', ".").parse::<f64>().ok())))
}

fn server_command(host: &mut dyn HostApi, cmd: &str) {
    let Some((id, layer, res)) = server_args(cmd) else {
        bridge::warn(host, lang::tr("[Open Infra] GIS_Q_SERVER <id> [LAAG=] [RES=] of GIS_Q_SERVER JAAR=<1815–2014>", "[Open Infra] GIS_Q_SERVER <id> [LAYER=] [RES=] or GIS_Q_SERVER YEAR=<1815–2014>"));
        bridge::reply(false, lang::tr("GIS_Q_SERVER <id> [LAAG=] [RES=]", "GIS_Q_SERVER <id> [LAYER=] [RES=]"));
        return;
    };
    let Some(site) = require_site(host) else { return };
    bridge::tell(host, &crate::lang::tr_format!("[Open Infra] {id} ophalen…", "[Open Infra] fetching {id}…"));
    bridge::spawn_command(move || match import::run_server(&site, &id, layer.as_deref(), res, &|_| {}) {
        Ok(m) => bridge::info(&m),
        Err(e) => bridge::error(&format!("GIS_Q_SERVER {id}: {e}")),
    });
}

fn split_crs(rest: &str) -> (&str, Option<String>) {
    let rest = rest.trim();
    match rest.rsplit_once(char::is_whitespace) {
        Some((path, code)) if code.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("CRS=")) => {
            match gis::crs::explicit_code(&code[4..]) {
                Some(code) => (path.trim_end(), Some(code)),
                None => (rest, None),
            }
        }
        Some((path, code)) if gis::crs::is_code(code) => (path.trim_end(), Some(code.to_string())),
        _ => (rest, None),
    }
}

pub(crate) fn path_and_crs(rest: &str) -> (&str, Option<String>) {
    let (path, code) = split_crs(rest);
    (path.trim_matches('"'), code)
}

fn require_site(host: &mut dyn HostApi) -> Option<Site> {
    let s = bridge::site();
    if s.is_none() {
        bridge::warn(host, lang::tr("[Open Infra] Stel eerst de projectlocatie in: GIS → Locatie.", "[Open Infra] Set the project location first: GIS → Location."));
        bridge::reply(false, crate::lang::tr("geen projectlocatie: GIS_SITE eerst", "no project location: GIS_SITE first"));
        let _ = ui::open(ui::Tab::Location);
    }
    s
}

fn require_site_to_read_in(host: &mut dyn HostApi, given: Option<&str>) -> Option<Site> {
    if let Err(e) = import::given_system(given, bridge::site().as_ref()) {
        bridge::warn(host, &format!("[Open Infra] {e}"));
        bridge::reply(false, &e);
        let _ = ui::open(ui::Tab::Location);
        return None;
    }
    require_site(host)
}

fn open(host: &mut dyn HostApi, tab: ui::Tab) {
    if let Err(e) = ui::open(tab) {
        bridge::warn(host, &format!("[Open Infra] {e}"));
    }
}

fn typed_bare(cmd: &str) -> bool {
    !bridge::scripted() && cmd.split_whitespace().nth(1).is_none()
}

fn open_at_klic(host: &mut dyn HostApi) {
    open(host, ui::Tab::Nlcs);
    ui::send(ui::UiMsg::Klic(None));
}

fn quick(host: &mut dyn HostApi, q: &'static Quick, label: &'static str) {
    let Some(site) = require_site(host) else { return };
    bridge::tell(host, &crate::lang::tr_format!("[Open Infra] {label} ophalen…", "[Open Infra] fetching {label}…"));
    bridge::spawn_command(move || {
        let progress = |_: String| {};
        let result = match q {
            Quick::Data(d) => import::run_dataset(&site, d, &progress),
            Quick::Osm => {
                let ids: Vec<&str> = gis::osm::THEMES.iter().filter(|t| t.default_on).map(|t| t.id).collect();
                import::osm(&site, &ids, true, 2.0, true, &progress)
            }
        };
        match result {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("{label}: {e}")),
        }
    });
}

pub(crate) fn site_name_word(a: &str) -> bool {
    a.replace(',', ".").parse::<f64>().is_err() && !a.to_ascii_uppercase().starts_with("EPSG:") && !a.eq_ignore_ascii_case("RELATIEF") && !a.eq_ignore_ascii_case("ABSOLUUT")
}

const RD_NEW: &str = "EPSG:28992";

fn site_command(host: &mut dyn HostApi, cmd: &str) {
    let args: Vec<&str> = cmd.split_whitespace().skip(1).collect();
    let num = |i: usize| args.get(i).and_then(|a| a.replace(',', ".").parse::<f64>().ok());
    let stored = bridge::site();
    let mut site = stored.unwrap_or_else(||Site::for_region(localisation::current()));
    let rd = args.first().is_some_and(|a| a.eq_ignore_ascii_case("RD"));
    let grid = args.first().is_some_and(|a| a.eq_ignore_ascii_case("XY"));
    let at = usize::from(rd || grid);
    let (Some(a), Some(b)) = (num(at), num(at + 1)) else {
        let usage = lang::tr("GIS_SITE <lon> <lat> [breedte] [hoogte] [EPSG:code] of GIS_SITE XY <x> <y> [breedte] [hoogte] EPSG:code of GIS_SITE RD <x> <y> [breedte] [hoogte]", "GIS_SITE <lon> <lat> [width] [height] [EPSG:code] or GIS_SITE XY <x> <y> [width] [height] EPSG:code or GIS_SITE RD <x> <y> [width] [height]");
        bridge::warn(host, &format!("[Open Infra] {usage}"));
        bridge::reply(false, usage);
        return;
    };
    let code = args.iter().find(|a| a.to_ascii_uppercase().starts_with("EPSG:"));
    let projected = grid || !rd && (a.abs() > 180.0 || b.abs() > 90.0);
    if projected && code.is_none_or(|c| gis::crs::is_geographic(c)) {
        let msg = lang::tr_format!("Geef het lokale stelsel: GIS_SITE XY {a} {b} EPSG:<code>.", "Give the local grid: GIS_SITE XY {a} {b} EPSG:<code>.");
        bridge::warn(host, &format!("[Open Infra] {msg}"));
        bridge::reply(false, &msg);
        return;
    }
    let [old_width, old_height] = site.size_in_metres();
    let width = num(at + 2);
    let height = num(at + 3).or(width).unwrap_or(old_height);
    if let Some(code) = code {
        (site.crs, site.crs_chosen) = (code.to_ascii_uppercase(), true);
    } else if rd {
        (site.crs, site.crs_chosen) = (RD_NEW.into(), true);
    }
    let keyword = |k: &str| args.iter().any(|a| a.eq_ignore_ascii_case(k));
    if keyword("RELATIEF") {
        site.absolute = false;
    } else if keyword("ABSOLUUT") {
        site.absolute = true;
    }
    let name: Vec<&str> = args
        .iter()
        .skip(at + 2)
        .filter(|a| site_name_word(a))
        .copied()
        .collect();
    site.label = if !name.is_empty() {
        name.join(" ")
    } else if rd {
        format!("RD {a:.0} {b:.0}")
    } else if projected {
        format!("{} {a} {b}", site.crs)
    } else {
        format!("{b:.5} N {a:.5} E")
    };
    let typed: Vec<String> = args.iter().map(|w| w.to_string()).collect();
    bridge::spawn_command(move || {
        let placed = if projected || rd && site.crs == RD_NEW {
            bridge::place(&mut site, Place::Coordinates([a, b]))
        } else {
            let lon_lat = if rd { gis::crs::transform(RD_NEW, "EPSG:4326", [a, b]) } else { Ok([a, b]) };
            lon_lat.and_then(|[lon, lat]| bridge::place(&mut site, Place::Degrees { lon, lat, country: "" }))
        };
        if let Err(e) = placed {
            return bridge::error(&format!("GIS_SITE: {e}"));
        }
        if let Some(swapped) = swapped_site(&site, &typed, [a, b], rd, projected) {
            return bridge::error(&swapped);
        }
        site.set_size_in_metres(width.unwrap_or(old_width), height);
        save_site_reply(site)
    });
}

fn swapped_site(site: &Site, typed: &[String], [a, b]: [f64; 2], in_rd: bool, projected: bool) -> Option<String> {
    let typed_in = if in_rd { RD_NEW } else { &site.crs };
    let other_way = if in_rd || projected { gis::crs::transform(typed_in, "EPSG:4326", [b, a]).ok()? } else { [b, a] };
    let possible = if in_rd { gis::crs::reaches(typed_in, site.lon, site.lat) } else { gis::crs::comes_near(typed_in, site.lon, site.lat) };
    let swapped = !possible && gis::crs::reaches(typed_in, other_way[0], other_way[1]) || !site.crs_chosen && gis::crs::in_netherlands(other_way[0], other_way[1]);
    let mut meant = typed.to_vec();
    let first = usize::from(in_rd || typed.first().is_some_and(|s| s.eq_ignore_ascii_case("XY")));
    meant.swap(first, first + 1);
    let way_out = if in_rd || projected { String::new() } else {
        let kept: Vec<&str> = typed.iter().map(String::as_str).filter(|w| !w.to_ascii_uppercase().starts_with("EPSG:")).collect();
        format!(". {} GIS_SITE {} EPSG:<code>", lang::tr("Klopt de plek wel, geef dan ook de EPSG-code van het stelsel daar:", "If the place is right, give the EPSG code of the system there as well:"), kept.join(" "))
    };
    swapped.then(|| format!("GIS_SITE {}: {} {}{way_out}", typed.join(" "), lang::tr(
        "de twee getallen lijken verwisseld; niets is veranderd. Bedoeld is waarschijnlijk GIS_SITE",
        "the two numbers look swapped; nothing was changed. You probably mean GIS_SITE"), meant.join(" ")))
}

fn say_with_caution(site: &Site, stored: String) {
    bridge::info(&[Some(stored), site.outside_caution(), site.position_caution(&gis::crs::Placement::current())].into_iter().flatten().collect::<Vec<_>>().join(" "));
}

fn save_site_reply(site: Site) {
    match bridge::save_site(&site) {
        Ok(site) => {
            civiel::api::note_site(Some(&site));
            let [width, height] = site.rounded_size_in_metres();
            say_with_caution(&site, lang::tr_format!("Projectlocatie {}: X {:.2} Y {:.2} ({}), {} × {} m.", "Project location {}: X {:.2} Y {:.2} ({}), {} × {} m.", site.label, site.origin_e, site.origin_n, site.crs, width, height));
            ui::repaint();
        }
        Err(e) => bridge::error(&format!("GIS_SITE: {e}")),
    }
}

fn base_data(host: &mut dyn HostApi, verb: &str, arg: &str) {
    let Some(site) = require_site(host) else { return };
    let verb = verb.to_string();
    let arg = arg.trim().trim_matches('"').to_string();
    bridge::tell(host, &format!("[Open Infra] {verb} …"));
    bridge::spawn_command(move || {
        let progress = |_: String| {};
        let source = match verb.as_str() {
            "GIS_Q_BRK" => "BRK",
            _ => basisdata::BGT_GROUP,
        };
        let result = basisdata::NlcsOptions::for_drawing(source).and_then(|opt| match verb.as_str() {
            "GIS_Q_BGT" => {
                let cols: Vec<&str> = gis::bgt::GROUPS.iter().filter(|g| g.default_on).flat_map(|g| g.collections.iter().copied()).collect();
                basisdata::bgt(&site, &cols, &opt, &progress)
            }
            "GIS_Q_BRK" => basisdata::cadastre(&site, &opt, &progress),
            "GIS_KLIC_IMPORT" => {
                let mut klic = basisdata::KlicOptions::default();
                klic.nlcs.scale = opt.scale;
                basisdata::klic(&site, std::path::Path::new(&arg), &klic)
            }
            _ => {
                let info = tekenblad::SheetInfo { subject: arg.clone(), ..Default::default() };
                tekenblad::draw(&site, &opt, info, tekenblad::source_of_a_small_drawing().as_ref(), None)
            }
        });
        match result {
            Ok(m) => bridge::info(&m),
            Err(e) => bridge::error(&format!("{verb}: {e}")),
        }
    });
}

fn words(cmd: &str) -> Vec<&str> {
    cmd.split_whitespace()
        .skip(1)
        .filter(|a| !(a.contains(',') && a.split(',').all(|n| n.trim().parse::<f64>().is_ok())))
        .collect()
}

fn adopt_geodata(host: &mut dyn HostApi) {
    if bridge::site().is_some() {
        return;
    }
    let tab = host.tab_id();
    if !bridge::first_try_at_geodata(tab) {
        return;
    }
    let Some(target) = bridge::target() else { return };
    std::thread::spawn(move || bridge::with_command_context(target, None, None, || {
        let Some(doc) = bridge::small_drawing() else { return };
        let Some(g) = gis::geodata::GeoLocation::of_drawing(&doc) else { return };
        let unit = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
        match gis::geodata::site_from(&g, unit).and_then(|mut site| {site.region=localisation::Region::at(site.lon,site.lat);bridge::adopt_site(&site).map(|stored| stored.then_some(site))}) {
            Ok(Some(site)) => {
                say_with_caution(&site, format!("{} {} ({}).", lang::tr("Projectlocatie overgenomen uit het GEODATA-object van de tekening:", "Project location taken from the drawing's GEODATA object:"), site.crs, if site.absolute { lang::tr("absoluut", "absolute") } else { lang::tr("relatief", "relative") }));
                ui::repaint();
            }
            Ok(None) => {}
            Err(e) => bridge::info(&e),
        }
    }));
}

fn file_import(host: &mut dyn HostApi, typed: &str, path: &str, crs: Option<String>, survey: Option<String>, columns: Option<[String; 2]>) {
    let Some(site) = require_site_to_read_in(host, crs.as_deref()) else { return };
    if path.is_empty() {
        bridge::warn(host, lang::tr("[Open Infra] GIS_FILE_IMPORT <pad> [EPSG:code] [X=… Y=…] [SURVEY=beschrijving]", "[Open Infra] GIS_FILE_IMPORT <path> [EPSG:code] [X=… Y=…] [SURVEY=description]"));
        return;
    }
    let path = std::path::PathBuf::from(path);
    bridge::tell(host, &format!("[Open Infra] {} {} …", lang::tr("Importeren", "Importing"), path.display()));
    let typed = typed.to_owned();
    bridge::spawn_command(move || match bestand::import_line(&site, &path, crs.as_deref(), survey.as_deref(), columns.as_ref(), &typed, &|_| {}) {
        Ok(m) => bridge::info(&m),
        Err(e) => bridge::error(&format!("{}: {e}", path.display())),
    });
}

fn services_location(args: &civiel::api::Args) -> Result<Option<[f64; 2]>, String> {
    let (lon, lat) = (args.f64("LON")?, args.f64("LAT")?);
    if let (Some(lon), Some(lat)) = (lon, lat) {
        return Ok(Some([lon, lat]));
    }
    if args.words.iter().any(|w| w.eq_ignore_ascii_case("HIER") || w.eq_ignore_ascii_case("HERE")) {
        let s = bridge::site().ok_or(crate::lang::tr("HIER: geen projectlocatie; geef LON= en LAT= of stel eerst GIS_SITE in", "HIER: no project location; give LON= and LAT= or set GIS_SITE first"))?;
        return Ok(Some([s.lon, s.lat]));
    }
    Ok(None)
}

fn services_command(host: &mut dyn HostApi, cmd: &str) {
    let rest = cmd.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or("");
    let args = civiel::api::Args::parse(rest);
    if args.is_empty() {
        open(host, ui::Tab::Services);
        bridge::reply(true, lang::tr("servicebrowser geopend", "service browser opened"));
        return;
    }
    let result = (|| -> Result<String, String> {
        use gis::catalog;
        let mut text: Vec<String> = ["ZOEK", "SEARCH", "Q"].iter().filter_map(|k| args.str(k)).map(str::to_string).collect();
        text.extend(args.words.iter().filter(|w| !w.eq_ignore_ascii_case("HIER") && !w.eq_ignore_ascii_case("HERE")).cloned());
        let mut categories = Vec::new();
        for c in args.str("CATEGORIE").or(args.str("CATEGORY")).unwrap_or("").split([';', ',']).map(|c| catalog::fold(c.trim())).filter(|c| !c.is_empty()) {
            let found = catalog::categories_for(&c);
            if found.is_empty() {
                return Err(crate::lang::tr_format!("onbekende categorie '{c}'; bekend: {}", "unknown category '{c}'; known: {}", catalog::CATEGORIES.iter().map(|c| c.0).collect::<Vec<_>>().join(", ")));
            }
            categories.extend(found.into_iter().map(str::to_string));
        }
        let mut kinds = Vec::new();
        for t in args.str("TYPE").unwrap_or("").split([';', ',']).map(str::trim).filter(|t| !t.is_empty()) {
            kinds.push(match t.to_ascii_uppercase().as_str() {
                "WMS" => gis::servers::ServerKind::Wms,
                "WFS" => gis::servers::ServerKind::Wfs,
                "XYZ" | "TMS" | "TILES" => gis::servers::ServerKind::Xyz,
                other => return Err(crate::lang::tr_format!("TYPE={other}: kies WMS, WFS of XYZ", "TYPE={other}: choose WMS, WFS or XYZ")),
            });
        }
        let at = services_location(&args)?;
        let limit = args.f64("LIMIET")?.or(args.f64("LIMIT")?).unwrap_or(50.0).max(1.0) as usize;
        let all = catalog::all();
        let countries=args.str("LAND").or(args.str("COUNTRY")).unwrap_or("").split([';',',']).map(str::trim).filter(|s|!s.is_empty()).map(str::to_uppercase).collect();
        let hits = catalog::search(&all, &catalog::Query { text: text.join(" "), categories, kinds, at, countries });
        let list: Vec<serde_json::Value> = hits.iter().take(limit).map(|&i| all[i].json(at)).collect();
        civiel::api::note("count", hits.len());
        civiel::api::note("services", list);
        if let Some(p) = at {
            civiel::api::note("location", serde_json::json!({"lon": p[0], "lat": p[1]}));
        }
        let names: Vec<String> = hits.iter().take(5).map(|&i| format!("{} ({}, {})", all[i].name, all[i].kind.label(), all[i].country)).collect();
        Ok(format!("{} {}{}{}", hits.len(), lang::tr("diensten gevonden", "services found"), if names.is_empty() { "" } else { ": " }, names.join("; ")))
    })();
    match result {
        Ok(m) => {
            bridge::tell(host, &format!("[Open Infra] {m}"));
            bridge::reply(true, &m);
        }
        Err(e) => {
            bridge::warn(host, &format!("[Open Infra] GIS_SERVICES: {e}"));
            bridge::reply(false, &e);
        }
    }
}

fn service_load_command(host: &mut dyn HostApi, cmd: &str) {
    let Some(site) = require_site(host) else { return };
    let rest = cmd.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or("");
    let args = civiel::api::Args::parse(rest);
    let id = args.str("DIENST").or(args.str("SERVICE")).or(args.words.first().map(String::as_str)).unwrap_or("").to_string();
    let Some(service) = gis::catalog::all().into_iter().find(|s| s.id.eq_ignore_ascii_case(&id)) else {
        let msg = gis::servers::replacement(&id).unwrap_or_else(|| lang::tr_format!("GIS_SERVICE_LOAD DIENST=<id> [LAAG=<laag>]: onbekende dienst '{id}' (zie GIS_SERVICES)", "GIS_SERVICE_LOAD SERVICE=<id> [LAYER=<layer>]: unknown service '{id}' (see GIS_SERVICES)"));
        bridge::warn(host, &format!("[Open Infra] {msg}"));
        bridge::reply(false, &msg);
        return;
    };
    let layer = args.str("LAAG").or(args.str("LAYER")).map(str::to_string);
    let (res, limit) = match service_load_options(&args) {
        Ok(options) => options,
        Err(e) => {
            bridge::warn(host, &format!("[Open Infra] GIS_SERVICE_LOAD: {e}"));
            bridge::reply(false, &e);
            return;
        }
    };
    bridge::tell(host, &format!("[Open Infra] {} {} …", service.name, lang::tr("laden", "loading")));
    let server = service.to_map_server();
    bridge::spawn_command(move || match import::service_layer(&site, &server, None, None, layer.as_deref(), res, limit, &|_| {}) {
        Ok(m) => bridge::info(&m),
        Err(e) => bridge::error(&format!("GIS_SERVICE_LOAD {}: {e}", server.id)),
    });
}

fn service_load_options(args: &civiel::api::Args) -> Result<(Option<f64>, usize), String> {
    let num = |nl: &str, en: &str| -> Result<Option<f64>, String> { Ok(args.f64(nl)?.or(args.f64(en)?)) };
    let res = num("RESOLUTIE", "RESOLUTION")?.map(|r| r.max(0.02));
    let limit = num("LIMIET", "LIMIT")?.unwrap_or(5000.0).max(1.0) as usize;
    Ok((res, limit))
}

#[cfg(test)]
mod service_load_tests {
    use super::*;

    #[test]
    fn a_service_map_without_a_resolution_picks_it_from_the_area() {
        let options = |rest: &str| service_load_options(&civiel::api::Args::parse(rest)).unwrap();
        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Service><Title>K</Title></Service><Capability>
            <Layer><Title>Root</Title><CRS>EPSG:28992</CRS>
              <Layer><Name>Kadastralekaart</Name><Title>K</Title><MaxScaleDenominator>6001</MaxScaleDenominator></Layer>
            </Layer></Capability></WMS_Capabilities>"#;
        let caps = gis::caps::parse_wms("https://example.org/wms", xml).unwrap();
        let layer = caps.layers.iter().find(|l| l.name == "Kadastralekaart").unwrap();
        let site = Site { width: 213.0, height: 278.0, ..Site::default() };
        let resolution = |rest: &str| import::service_wms_resolution(&site, &caps, layer, options(rest).0);

        assert_eq!(options("DIENST=pdok-kadastralekaart-wms"), (None, 5000));
        assert_eq!(resolution("DIENST=pdok-kadastralekaart-wms"), Ok(0.10));
        assert_eq!(options("DIENST=pdok-kadastralekaart-wms RESOLUTIE=0.25 LIMIET=10"), (Some(0.25), 10));
        assert_eq!(resolution("DIENST=pdok-kadastralekaart-wms RESOLUTION=0,5"), Ok(0.5));
        assert_eq!(options("pdok-kadastralekaart-wms RESOLUTIE=0.001").0, Some(0.02));
        assert!(service_load_options(&civiel::api::Args::parse("RESOLUTIE=fijn")).is_err());
        let large = Site { width: 10_000.0, height: 10_000.0, ..Site::default() };
        assert!(import::service_wms_resolution(&large, &caps, layer, None).is_err());

        let xml = r#"<WMS_Capabilities version="1.3.0" xmlns="http://www.opengis.net/wms"><Service><Title>S2</Title></Service><Capability>
            <Layer><Title>Root</Title><CRS>EPSG:3857</CRS>
              <Layer><Name>s2cloudless</Name><Title>Sentinel-2</Title></Layer>
            </Layer></Capability></WMS_Capabilities>"#;
        let caps = gis::caps::parse_wms("https://example.org/wms", xml).unwrap();
        let layer = caps.layers.iter().find(|l| l.name == "s2cloudless").unwrap();
        let site = Site { width: 3000.0, height: 3000.0, ..Site::default() };
        let res = import::service_wms_resolution(&site, &caps, layer, Some(0.25)).unwrap();
        let size = gis::raster::wms_size(&site, layer, res).unwrap();
        assert!(size.within_limit(), "{res} m/px: {size:?}");
    }
}

fn vehicle_command(host: &mut dyn HostApi, cmd: &str) {
    let args = words(cmd);
    let side = args.iter().any(|a| a.eq_ignore_ascii_case("ZIJ") || a.eq_ignore_ascii_case("SIDE"));
    let id = args.iter().find(|a| !a.eq_ignore_ascii_case("ZIJ") && !a.eq_ignore_ascii_case("SIDE")).copied().unwrap_or("");
    if id.is_empty() {
        open(host, ui::Tab::Library);
        return;
    }
    let Some(v) = library::find(id) else {
        bridge::warn(host, &format!("[Open Infra] {} {id} — {}", lang::tr("onbekend voertuig", "unknown vehicle"), lang::tr("zie GIS_VEHICLES", "see GIS_VEHICLES")));
        return;
    };
    let unit = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
    let view = if side { library::draw::View::Side } else { library::draw::View::Top };
    bridge::start_interactive(host, Box::new(library::place::InsertCmd::new(v, view, unit)));
}

fn import_remove_command(host: &mut dyn HostApi, cmd: &str) {
    match cmd.split_whitespace().nth(1) {
        None => bridge::start_interactive(host, Box::new(ImportPickCmd)),
        Some(word) => import_remove_word(word.to_owned()),
    }
}

fn import_remove_word(word: String) {
    match word {
        word if word.eq_ignore_ascii_case("LIST") || word.eq_ignore_ascii_case("LIJST") => bridge::spawn_command(|| bridge::info(&import_list())),
        word if word.eq_ignore_ascii_case("FOLDERS") || word.eq_ignore_ascii_case("MAPPEN") => bridge::spawn_command(|| match bridge::take_folders_out() {
            Ok(0) => bridge::info(&lang::tr_format!(
                "Open Infra vond in deze tekening geen mapnamen van geïmporteerde bestanden. {}",
                "Open Infra found no folder names of imported files in this drawing. {}",
                linked_files_note(),
            )),
            Ok(n) => bridge::info(&lang::tr_format!(
                "De mapnamen van geïmporteerde bestanden zijn weggehaald (plaatsen: {n}); de bestandsnamen staan er nog. {} Sla de tekening op.",
                "The folder names of imported files were taken out (places: {n}); the file names are still there. {} Save the drawing.",
                linked_files_note(),
            )),
            Err(e) => bridge::error(&format!("{}: {e}", lang::tr("De mapnamen zijn niet weggehaald", "The folder names were not taken out"))),
        }),
        id => bridge::spawn_command(move || {
            let named = |imports: Vec<bridge::ImportRecord>| imports.into_iter().find(|import| import.id.eq_ignore_ascii_case(&id));
            let recorded = bridge::ImportRecord::each().map(|each| named(each.into_iter().flatten().collect()));
            let import = recorded.and_then(|import| import.map_or_else(|| bridge::ImportRecord::without_record().map(named), |import| Ok(Some(import))));
            match import {
                Ok(Some(import)) => import_remove_report(&import),
                Err(why) => bridge::error(&lang::tr_format!("Er is niets verwijderd. {why}", "Nothing was removed. {why}")),
                Ok(None) => bridge::error(&lang::tr_format!(
                    "Geen import {id} in deze tekening; GIS_IMPORT_REMOVE LIST geeft ze.",
                    "No import {id} in this drawing; GIS_IMPORT_REMOVE LIST lists them.",
                )),
            }
        }),
    }
}

fn linked_files_note() -> &'static str {
    lang::tr(
        "Gekoppelde afbeeldingen, puntenwolken en tekeningen houden hun map; anders vindt Open CAD Studio ze niet.",
        "Linked images, point clouds and drawings keep their folder; without it Open CAD Studio cannot find them.",
    )
}

struct ImportPickCmd;

impl InteractiveCommand for ImportPickCmd {
    fn prompt(&self) -> String {
        lang::tr("Import verwijderen: wijs een element van de import aan, of typ LIJST, MAPPEN of het id van een import", "Remove import: pick an element of the import, or type LIST, FOLDERS or the id of an import").into()
    }
    fn input_kind(&self) -> InteractiveInputKind {
        InteractiveInputKind::SingleToken
    }
    fn on_text_input(&mut self, text: &str) -> CommandStep {
        import_remove_word(text.trim().to_owned());
        CommandStep::Done
    }
    fn needs_object_pick(&self) -> bool {
        true
    }
    fn on_point(&mut self, _pt: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_object_pick(&mut self, handle: ocs_plugin_api::host::codec::Handle, _pt: [f64; 3]) -> CommandStep {
        bridge::spawn_command(move || {
            let import = bridge::ImportRecord::each().map(|each| each.into_iter().flatten().find(|import| import.handles().contains(&handle)));
            match import {
                Ok(Some(import)) => import_remove_report(&import),
                Err(why) => bridge::error(&lang::tr_format!("Er is niets verwijderd. {why}", "Nothing was removed. {why}")),
                Ok(None) => bridge::error(lang::tr(
                    "Dit element hoort niet bij een import die Open Infra heeft vastgelegd; er is niets verwijderd.",
                    "This element is not part of an import Open Infra recorded; nothing was removed.",
                )),
            }
        });
        CommandStep::Done
    }
}

fn import_list() -> String {
    let (mut all, mut unread) = (Vec::new(), Vec::new());
    for import in bridge::ImportRecord::each().unwrap_or_else(|why| vec![Err(why)]) {
        match import {
            Ok(import) => all.push(import),
            Err(why) => unread.push(why),
        }
    }
    let unrecorded = bridge::ImportRecord::without_record().unwrap_or_else(|why| {
        unread.retain(|told| *told != why);
        unread.push(lang::tr_format!("Niet nagezocht: elementen zonder vastgelegde import. {why}", "Not looked for: elements without a recorded import. {why}"));
        Vec::new()
    });
    if all.is_empty() && unrecorded.is_empty() && !unread.is_empty() {
        return unread.into_iter().chain(bridge::folders_still_inside()).collect::<Vec<_>>().join("\n");
    }
    if all.is_empty() && unrecorded.is_empty() {
        return std::iter::once(lang::tr("Deze tekening heeft geen imports die Open Infra kan verwijderen.", "This drawing has no imports Open Infra can remove.").to_owned())
            .chain(bridge::folders_still_inside()).collect::<Vec<_>>().join("\n");
    }
    let mut lines = vec![lang::tr("Imports in deze tekening (verwijder er een met GIS_IMPORT_REMOVE <id>):", "Imports in this drawing (remove one with GIS_IMPORT_REMOVE <id>):").to_string()];
    for (import, counted) in all.iter().zip(bridge::counted(&all)) {
        let when = chrono::DateTime::from_timestamp(import.at, 0)
            .map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_default();
        let count = counted.elements;
        let too = match counted.of_another_too {
            0 => String::new(),
            n => lang::tr_format!(", waarvan {n} ook van een andere import", ", {n} of them also of another import"),
        };
        lines.push(lang::tr_format!(
            "{}  {}, {count} elementen{too}, laaggroep {}, {when}",
            "{}  {}, {count} elements{too}, layer group {}, {when}",
            import.id, import.name(), import.group,
        ));
    }
    for import in &unrecorded {
        let count = import.handles().len();
        lines.push(lang::tr_format!(
            "{}  {}, {count} elementen zonder vastgelegde import: getekend met v2026.49.0 of ouder, of door u gekopieerd of geknipt; verwijderen wist ze allemaal, ook wat u eraan hebt veranderd",
            "{}  {}, {count} elements without a recorded import: drawn with v2026.49.0 or older, or copied or cut by you; removing erases them all, also what you changed on them",
            import.id, import.name(),
        ));
    }
    lines.extend(unread);
    lines.extend(bridge::folders_still_inside());
    lines.join("\n")
}

fn import_remove_report(import: &bridge::ImportRecord) {
    match bridge::remove_import(import) {
        Ok(removal) => {
            let count = removal.removed;
            let mut message = lang::tr_format!(
                "Import {} ({}): {count} elementen verwijderd. Ander werk op dezelfde lagen blijft staan.",
                "Import {} ({}): {count} elements removed. Other work on the same layers stays.",
                import.name(), import.id,
            );
            if !removal.handed_over.is_empty() {
                let n: usize = removal.handed_over.values().sum();
                let to = removal.handed_over.keys().cloned().collect::<Vec<_>>().join(", ");
                message.push_str(&lang::tr_format!(
                    " {n} elementen blijven staan omdat een andere import ze ook levert. Ze horen nu bij {to}.",
                    " {n} elements stay because another import has them too. They now belong to {to}.",
                ));
                message.push_str(&bridge::told_of_missing_contact_details(removal.without_contact_details));
            }
            if removal.may_have_been_shared {
                message.push_str(lang::tr(
                    " Deze import is vastgelegd door een oudere versie van Open Infra. Die onthield niet of een andere import dezelfde elementen ook leverde. Had u nog een import van deze plek, importeer die dan opnieuw.",
                    " An older version of Open Infra recorded this import. It did not note whether another import had the same elements too. If you had another import of this place, import that one again.",
                ));
            }
            if !removal.unreadable_imports.is_empty() {
                let which = removal.unreadable_imports.join(", ");
                message.push_str(&lang::tr_format!(
                    " LET OP: wat is vastgelegd over import {which}, is niet te lezen. Elementen die daar ook bij hoorden, kunnen nu gewist zijn. Eén keer ongedaan maken (UNDO) zet alles terug.",
                    " NOTE: what was recorded about import {which} cannot be read. Elements that also belonged to it may be erased now. One undo (UNDO) brings everything back.",
                ));
            }
            if !removal.layers.is_empty() {
                message.push_str(&lang::tr_format!(" Lege lagen verwijderd: {}.", " Empty layers removed: {}.", removal.layers.join(", ")));
            }
            let list = |handles: &[ocs_plugin_api::host::codec::Handle]| {
                let mut shown: Vec<String> = handles.iter().take(10).map(|h| format!("{:X}", u64::from(*h))).collect();
                if handles.len() > 10 {
                    shown.push("…".into());
                }
                shown.join(", ")
            };
            if !removal.changed.is_empty() {
                let (n, which) = (removal.changed.len(), list(&removal.changed));
                message.push_str(&lang::tr_format!(
                    " {n} elementen blijven staan omdat ze sinds de import zijn veranderd (bijvoorbeeld met JOIN met ander werk samengevoegd): {which}. Ze horen niet meer bij de import; verwijder ze zelf als dat de bedoeling is.",
                    " {n} elements stay because they changed since the import (for example joined with other work by JOIN): {which}. They are no longer part of the import; erase them yourself if that is what you want.",
                ));
            }
            if !removal.linked.is_empty() {
                let (n, which) = (removal.linked.len(), list(&removal.linked));
                message.push_str(&lang::tr_format!(
                    " {n} elementen blijven staan omdat Open CAD Studio ander werk mee zou wissen: de knipgrens van een viewport (VPCLIP), of een leader en zijn tekst: {which}. Haal die koppeling weg en voer GIS_IMPORT_REMOVE {} opnieuw uit.",
                    " {n} elements stay because Open CAD Studio would erase other work with them: the clip boundary of a viewport (VPCLIP), or a leader and its text: {which}. Remove that link and run GIS_IMPORT_REMOVE {} again.",
                    import.id,
                ));
            }
            if !removal.refused.is_empty() {
                let (n, which) = (removal.refused.len(), list(&removal.refused));
                message.push_str(&lang::tr_format!(
                    " {n} elementen blijven staan omdat Open CAD Studio ze niet wiste of niet teruggaf: {which}. Ze horen nog bij de import; voer GIS_IMPORT_REMOVE {} opnieuw uit.",
                    " {n} elements stay because Open CAD Studio did not erase them or did not give them back: {which}. They are still part of the import; run GIS_IMPORT_REMOVE {} again.",
                    import.id,
                ));
            }
            bridge::info(&message);
        }
        Err(e) => bridge::error(&format!("{} {}: {e}", lang::tr("Import niet verwijderd", "Import not removed"), import.id)),
    }
}

fn swept_command(host: &mut dyn HostApi, cmd: &str) {
    library::place::swept_command(host, cmd);
}

fn catalogue_command(host: &mut dyn HostApi, cmd: &str) {
    let args = words(cmd);
    let side = args.iter().any(|a| a.eq_ignore_ascii_case("ZIJ") || a.eq_ignore_ascii_case("SIDE"));
    let cat = args.iter().find(|a| !a.eq_ignore_ascii_case("ZIJ") && !a.eq_ignore_ascii_case("SIDE")).map(|a| a.to_ascii_lowercase());
    let list: Vec<&'static library::Vehicle> = library::vehicles().iter().filter(|v| cat.as_deref().is_none_or(|c| v.category == c)).collect();
    if list.is_empty() {
        bridge::warn(host, &format!("[Open Infra] {}", lang::tr("geen voertuigen in die categorie", "no vehicles in that category")));
        return;
    }
    let view = if side { library::draw::View::Side } else { library::draw::View::Top };
    bridge::start_interactive(host, Box::new(library::place::CatalogueCmd { list, view }));
}

impl BuiltinPlugin for OpenInfra {
    fn manifest(&self) -> &'static PluginManifest {
        &MANIFEST
    }

    fn ribbon(&self) -> Box<dyn CadModule> {
        Box::new(GisModule)
    }

    fn on_load(&mut self, host: &mut dyn HostApi) {
        if let Err(e) = agent::Mode::from_env() {
            bridge::warn(host, &format!("[Open Infra] {e}"));
        }
        bridge::listen(notice);
        panel::load(host);
    }

    fn on_notification(&mut self, _command_id: Option<u64>, notification: HostNotification) {
        notice(&notification);
    }

    fn on_notification_with_host(&mut self, host: &mut dyn HostApi, _command_id: Option<u64>, notification: HostNotification) {
        bridge::follow(host, &notification, notice);
        sources::window::notice_of_the_host(host, &notification);
        panel::notify(host, &notification);
        typed::notice(host, &notification);
        answer_held(host);
    }

    fn tools(&self) -> Vec<ocs_plugin_api::host::PluginTool> {
        crate::agent::tools("GIS_")
    }

    fn call_tool(&mut self, host: &mut dyn HostApi, name: &str, arguments: &str) -> Result<String, String> {
        crate::agent::call("GIS_", name, arguments, &mut |line, call| {
            bridge::with_call_writes(call.writes, || self.dispatch_line(host, line, Some(call)));
        })
    }

    fn dispatch(&self, host: &mut dyn HostApi, cmd: &str) -> bool {
        self.dispatch_line(host, cmd, None)
    }
}

fn notice(notification: &HostNotification) {
    things::notice(notification);
    bridge::handle_document_notification(notification);
}

fn answer_held(host: &mut dyn HostApi) {
    while let Some(notification) = bridge::held() {
        panel::notify(host, &notification);
    }
}

impl OpenInfra {
    fn dispatch_line(&self, host: &mut dyn HostApi, cmd: &str, call: Option<&agent::Call>) -> bool {
        let handled = self.run_line(host, cmd, call);
        answer_held(host);
        memory::give_back_when_quiet();
        handled
    }

    fn run_line(&self, host: &mut dyn HostApi, cmd: &str, call: Option<&agent::Call>) -> bool {
        let cmd = commands::normalise(cmd);
        let verb = cmd.split_whitespace().next().unwrap_or("").to_string();
        if !verb.starts_with("GIS_") {
            return false;
        }
        bridge::attach(host);
        let (cmd_owned, reply) = match call {
            Some(c) => (cmd.to_string(), Some(civiel::api::Reply::Job(c.job.clone()))),
            None => {
                let (cmd, id) = bridge::split_id(&cmd);
                (cmd, id.map(civiel::api::Reply::Script))
            }
        };
        let cmd = cmd_owned.as_str();
        bridge::expect_reply(reply);
        if let Err(e) = bridge::require_work_folder() {
            bridge::warn(host, &format!("[Open Infra] {e}"));
            bridge::reply(false, &e);
            return true;
        }
        if let Err(e) = agent::table::refuse_an_unlisted_option(&verb, cmd) {
            bridge::warn(host, &format!("[Open Infra] {e}"));
            bridge::reply(false, &e);
            return true;
        }
        if verb != "GIS_SITE" { adopt_geodata(host); }
        match verb.as_str() {
            "GIS_INFRA_LIBRARY" => { open(host, ui::Tab::Library); ui::send(ui::UiMsg::InfraLibrary); bridge::reply(true, lang::tr("Infra-bibliotheek geopend", "Infra library opened")); }
            "GIS_INFRA_CATALOG" | "GIS_INFRA_PLACE" | "GIS_INFRA_INSPECT" | "GIS_INFRA_UPDATE" => library::infra::commands::dispatch(host, cmd),
            "GIS_SOURCE" if settings::things() && cmd.split_whitespace().nth(1).is_none() => panel::show(host),
            "GIS_FORM_DRAFT" if settings::things() && call.is_none() && typed_bare(cmd) => sources::window::open(host),
            v if v.starts_with("GIS_FORM_") && (settings::things() || v == "GIS_FORM_ALLOW") => sources::forms::command(host, cmd, call.is_none()),
            v if things::handles(v) => things::dispatch(host, cmd),
            "GIS_LOCATION" => open(host, ui::Tab::Location),
            "GIS_WMS" => open(host, ui::Tab::Raster),
            "GIS_WFS" => open(host, ui::Tab::Wfs),
            "GIS_OSM" => open(host, ui::Tab::Osm),
            "GIS_PDOK" => open(host, ui::Tab::Pdok),
            "GIS_LOCALISATION" => open(host,ui::Tab::Localisation),
            "GIS_US_SERVICES" => {open(host,ui::Tab::Services);ui::send(ui::UiMsg::RegionalServices(localisation::Region::UnitedStates));bridge::reply(true,"US services");}
            "GIS_PLANS" => open(host, ui::Tab::Planning),
            "GIS_FILE_IMPORT" | "GIS_RASTER_IMPORT" if typed_bare(cmd) => open(host, ui::Tab::Files),
            "GIS_NLCSPP_IMPORT" if typed_bare(cmd) => typed::ask_for_a_file(host, &typed::FileKind { title: lang::tr("NLCS++-levering openen", "Open an NLCS++ delivery"), kind: "NLCS++", extensions: &["xml"] }, verb.clone()),
            "GIS_PLAN_GML" if typed_bare(cmd) => typed::ask_for_a_file(host, &typed::FileKind { title: lang::tr("Ruimtelijk plan openen", "Open a spatial plan"), kind: "GML", extensions: &["gml", "xml"] }, verb.clone()),
            "GIS_PLAN_SEARCH" | "GIS_PLAN_IMPORT" | "GIS_PLAN_GML" => planning_commands::dispatch(cmd),
            "GIS_SERVERS" => open(host, ui::Tab::Servers),
            "GIS_SERVICES" => services_command(host, cmd),
            "GIS_SERVICE_LOAD" => service_load_command(host, cmd),
            "GIS_COORD" => open(host, ui::Tab::Coords),
            "GIS_BGT" => open(host, ui::Tab::Nlcs),
            "GIS_AHN" => open(host, ui::Tab::Ahn),
            "GIS_NLCS_CHECK" | "GIS_QUANTITIES" => {
                let tab = if verb == "GIS_QUANTITIES" { ui::Tab::Hoeveelheden } else { ui::Tab::Controle };
                if !bridge::scripted() && ui::open(tab).is_ok() {
                    ui::send(ui::UiMsg::Run(tab));
                } else {
                    nlcs_command(host, &verb);
                }
            }
            "GIS_NLCS_REPORT" | "GIS_NLCS_REPAIR" | "GIS_QUANTITIES_CSV" => {
                let v = match verb.as_str() {
                    "GIS_NLCS_REPORT" => "GIS_NLCS_CHECK",
                    "GIS_QUANTITIES_CSV" => "GIS_QUANTITIES",
                    v => v,
                };
                nlcs_command(host, v);
            }
            "GIS_PROPERTY" => property_command(cmd),
            "GIS_QUANTITIES_TABLE" => bridge::start_interactive(host, Box::new(TableCmd)),
            "GIS_BGT_MUTATION" => mutation_command(host, cmd),
            "GIS_IFC" => ifc_command(host, cmd),
            "GIS_NLCSPP_IMPORT" | "GIS_NLCSPP_EXPORT" | "GIS_NLCSPP_CHECK" => nlcspp_command(host, &verb, cmd),
            "GIS_EXPORT" | "GIS_EXPORT_GPKG" | "GIS_EXPORT_GEOJSON" => export_command(host, &verb, cmd),
            "GIS_SPOT_HEIGHTS" | "GIS_CONTOURS" | "GIS_POINT_CLOUD" => ahn_command(host, &verb, cmd),
            "GIS_PROFILE" => {
                let Some(site) = require_site(host) else { return true };
                site.register_crs();
                match selected_route(host) {
                    Ok(Some(route)) => {
                        bridge::tell(host, lang::tr("[Open Infra] Profiel langs de geselecteerde lijn.", "[Open Infra] Profile along the selected line."));
                        bridge::start_interactive(host, Box::new(ProfileCmd { route, picking_route: false, site }));
                    }
                    Ok(None) => bridge::start_interactive(host, Box::new(ProfileCmd { route: Vec::new(), picking_route: true, site })),
                    Err(message) => {
                        bridge::warn(host, message);
                        bridge::reply(false, message);
                    }
                }
            }
            "GIS_SITE" if typed_bare(cmd) => open(host, ui::Tab::Location),
            "GIS_SITE" => site_command(host, cmd),
            "GIS_GEODATA" => geodata_command(host, cmd),
            "GIS_DWG_IMPORT" | "GIS_DWG_EXPORT" if settings::things() => exchange_command(host, &verb, cmd),
            "GIS_KLIC_REQUEST" => klic_aanvraag_command(host, cmd),
            "GIS_KLIC_FOLDER" | "GIS_KLIC_WATCH" => {
                let Some(site) = require_site(host) else { return true };
                let args = civiel::api::Args::parse(cmd.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or(""));
                let dir = args.str("MAP").map(str::to_string).or_else(|| (!args.words.is_empty()).then(|| args.words.join(" "))).map(|d| std::path::PathBuf::from(d.trim_matches('"')));
                let follow = args.str("VOLGEN").map(|v| matches!(v.to_ascii_lowercase().as_str(), "ja" | "yes" | "aan" | "on" | "1" | "true")).or((verb == "GIS_KLIC_WATCH").then_some(true));
                bridge::tell(host, "[Open Infra] GIS_KLIC_FOLDER …");
                bridge::spawn_command(move || match klic_map::command(site, dir, follow) {
                    Ok(m) => bridge::info(&m),
                    Err(e) => bridge::error(&format!("GIS_KLIC_FOLDER: {e}")),
                });
            }
            "GIS_Q_SERVER" => server_command(host, cmd),
            "GIS_Q_BGT" | "GIS_Q_BRK" | "GIS_SHEET" | "GIS_KLIC_IMPORT" => {
                let arg = cmd.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or("");
                match verb.as_str() {
                    "GIS_KLIC_IMPORT" if arg.trim().is_empty() && bridge::scripted() => bridge::reply(false, lang::tr("geef een bestand", "give a file")),
                    "GIS_KLIC_IMPORT" if arg.trim().is_empty() => open_at_klic(host),
                    _ => base_data(host, &verb, arg),
                }
            }
            "GIS_KLIC" => {
                let arg = cmd.split_once(char::is_whitespace).map(|(_, a)| a.trim().trim_matches('"')).unwrap_or("");
                if !arg.is_empty() && nlcspp_host::is_delivery(std::path::Path::new(arg)) {
                    nlcspp_command(host, "GIS_NLCSPP_IMPORT", &format!("GIS_NLCSPP_IMPORT {arg}"));
                } else if arg.is_empty() {
                    open_at_klic(host);
                } else if ui::open(ui::Tab::Nlcs).is_ok() {
                    ui::send(ui::UiMsg::Klic(Some(arg.into())));
                } else {
                    base_data(host, "GIS_KLIC_IMPORT", arg);
                }
            }
            "GIS_AREA" | "GIS_POINT_INFO" => {
                let site = bridge::site().unwrap_or_default();
                site.register_crs();
                let unit_factor = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
                if verb == "GIS_AREA" {
                    bridge::start_interactive(host, Box::new(AreaCmd { first: None, site, unit_factor }));
                } else {
                    bridge::start_interactive(host, Box::new(PointCmd { site, unit_factor }));
                }
            }
            "GIS_VEHICLES" | "GIS_LIBRARY" => open(host, ui::Tab::Library),
            "GIS_FILE" | "GIS_RASTER_IMPORT" => {
                let (rest, last) = split_crs(cmd.split_once(char::is_whitespace).map_or("", |(_, a)| a));
                let (rest, nodata) = rest.rsplit_once('=').and_then(|(left, value)| {
                    let (path, key) = left.trim_end().rsplit_once(char::is_whitespace)?;
                    (key.eq_ignore_ascii_case("NODATA") && !value.contains('"')).then(|| (path.trim_end(), Some(value.trim().to_owned())))
                }).unwrap_or((rest, None));
                let (arg, crs) = path_and_crs(rest);
                let chosen = last.or(crs);
                let kind = gis::files::kind(std::path::Path::new(arg));
                if verb == "GIS_RASTER_IMPORT" && arg.is_empty() {
                    bridge::warn(host, &lang::tr_format!("[Open Infra] GIS_RASTER_IMPORT <bestand> [EPSG:code] [NODATA=getal|none] ({})", "[Open Infra] GIS_RASTER_IMPORT <file> [EPSG:code] [NODATA=number|none] ({})", gis::rasterbestand::EXTENSIONS.join(", ")));
                    bridge::reply(false, crate::lang::tr("geef een bestand", "give a file"));
                } else if verb == "GIS_RASTER_IMPORT" || (!arg.is_empty() && matches!(kind, gis::files::Kind::Raster | gis::files::Kind::PointCloud)) {
                    let Some(site) = require_site_to_read_in(host, chosen.as_deref()) else { return true };
                    let path = std::path::PathBuf::from(arg);
                    bridge::tell(host, &format!("[Open Infra] {} {} …", lang::tr("Importeren", "Importing"), path.display()));
                    bridge::spawn_command(move || match gis::rasterbestand::import_path(&site, &path, chosen.as_deref(), nodata.as_deref(), &|_| {}) {
                        Ok(m) => bridge::info(&m),
                        Err(e) => bridge::error(&format!("{}: {e}", path.display())),
                    });
                } else if !arg.is_empty() && kind == gis::files::Kind::Unknown {
                    bridge::warn(host, &format!("[Open Infra] {} {arg}", lang::tr("Dit bestandstype kan Open Infra niet openen:", "Open Infra cannot open this file type:")));
                } else if arg.is_empty() {
                    open(host, ui::Tab::Files);
                } else if ui::open(ui::Tab::Files).is_ok() {
                    ui::send(ui::UiMsg::File(arg.into(), chosen));
                } else {
                    file_import(host, cmd, arg, chosen, None, None);
                }
            }
            "GIS_BGT_UPDATE" => {
                let Some(site) = require_site(host) else { return true };
                bridge::tell(host, &format!("[Open Infra] {} …", lang::tr("BGT bijwerken", "Updating the BGT")));
                bridge::spawn_command(move || match bijwerken::bgt_update(&site, &basisdata::NlcsOptions::for_map(), &|_| {}) {
                    Ok(m) => bridge::info(&m),
                    Err(e) => bridge::error(&format!("BGT: {e}")),
                });
            }
            "GIS_Q_GWSW" => {
                let Some(site) = require_site(host) else { return true };
                bridge::tell(host, &format!("[Open Infra] GWSW {} …", lang::tr("riolering ophalen", "sewers")));
                bridge::spawn_command(move || {
                    let cols: Vec<&str> = gis::gwsw::COLLECTIONS.iter().map(|(c, _)| *c).collect();
                    match riolering::import(&site, &cols, &|_| {}) {
                        Ok(m) => bridge::info(&m),
                        Err(e) => bridge::error(&format!("GWSW: {e}")),
                    }
                });
            }
            "GIS_Q_CPT" => {
                if require_site(host).is_none() {
                    return true;
                }
                let args = civiel::api::Args::parse(cmd.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or(""));
                let kinds = match civiel::ondergrond::kinds(args.str("BRON")) {
                    Ok(k) => k,
                    Err(e) => {
                        bridge::warn(host, &format!("[Open Infra] GIS_Q_CPT: {e}"));
                        bridge::reply(false, &e);
                        return true;
                    }
                };
                bridge::tell(host, &format!("[Open Infra] {} …", lang::tr("Sonderingen en boringen (BRO) ophalen", "Fetching CPTs and boreholes (BRO)")));
                bridge::spawn_command(move || match civiel::ondergrond::overview(&civiel::settings(), &kinds, &|_| {}) {
                    Ok(m) => bridge::info(&m),
                    Err(e) => bridge::error(&format!("BRO: {e}")),
                });
            }
            "GIS_FILE_IMPORT" => {
                let rest = cmd.split_once(char::is_whitespace).map(|(_, a)| a.trim()).unwrap_or("");
                let args = civiel::api::Args::parse(rest);
                match gis::files::csv_columns(args.str("X"), args.str("Y")) {
                    Ok(Some(columns)) => {
                        let path = args.loose_path().unwrap_or_default();
                        let crs = args.str("CRS").map(str::to_owned).or_else(|| args.words.iter().find(|w| gis::crs::is_code(w)).cloned());
                        let survey = args.str("SURVEY").or_else(|| args.str("MEETPUNTEN")).map(str::to_owned);
                        file_import(host, cmd, &path, crs, survey, Some(columns));
                    }
                    Ok(None) => {
                        let (rest, last) = split_crs(rest);
                        let (rest, survey) = survey::split_option(rest);
                        let (path, crs) = path_and_crs(rest);
                        file_import(host, cmd, path, last.or(crs), survey, None);
                    }
                    Err(why) => {
                        bridge::warn(host, why);
                        bridge::reply(false, why);
                    }
                }
            }
            "GIS_IMPORT_REMOVE" => import_remove_command(host, cmd),
            "GIS_VEHICLE" => vehicle_command(host, cmd),
            "GIS_SWEPT_PATH" => swept_command(host, cmd),
            "GIS_PARKING" => library::parking::command(host, cmd),
            "GIS_VEHICLE_CATALOG" => catalogue_command(host, cmd),
            "GIS_HELP" => {
                let mut help = vec![lang::tr(
                        "[Open Infra] GIS_LOCATION, GIS_AREA, GIS_POINT_INFO, GIS_WMS, GIS_WFS, GIS_OSM, GIS_PDOK, GIS_COORD, GIS_SERVERS; \
                     snel: GIS_Q_AERIAL, GIS_Q_CADASTRE, GIS_Q_AHN, GIS_Q_OSM_MAP, GIS_Q_SATELLITE, GIS_Q_BAG, \
                     GIS_Q_PARCELS, GIS_Q_NWB, GIS_Q_HECTO, GIS_Q_RAIL, GIS_Q_OSM; \
                     GIS_SITE <lon> <lat> [b] [h] [EPSG:code] [RELATIEF] [naam] | GIS_SITE RD <x> <y> [b] [h] [RELATIEF] [naam]; \
                     diensten: GIS_SERVICES (venster) of [ZOEK=<tekst>] [CATEGORIE=kadaster] [TYPE=WMS|WFS|XYZ] [HIER | LON= LAT=] [LIMIET=50], \
                     GIS_SERVICE_LOAD DIENST=<id> [LAAG=<laag>] [RESOLUTIE=m/px] [LIMIET=5000]; \
                     NLCS: GIS_NLCS_CHECK, GIS_NLCS_REPORT, GIS_NLCS_REPAIR, GIS_QUANTITIES, GIS_QUANTITIES_CSV, GIS_QUANTITIES_TABLE, GIS_BGT_MUTATION [BRONHOUDER=G0505] [GEREALISEERD] [SELECTIE]; \
                     eigenschappen: GIS_PROPERTY (venster) | [PROPERTY=<naam> [GROUP=] [MIN=] [MAX=] [IS=a;b] [DO=tell|select|colour|label|table|window] [AT=x,y]] [SELECTIE] | DO=uncolour|unlabel; \
                     IFC 4x3: GIS_IFC [BESTAND=<pad>] [SELECTIE] [TEKST=nee]; \
                     AHN: GIS_AHN (venster), GIS_SPOT_HEIGHTS, GIS_CONTOURS, GIS_PROFILE, GIS_POINT_CLOUD; \
                     NLCS: GIS_BGT (venster), GIS_Q_BGT, GIS_BGT_UPDATE, GIS_Q_BRK, GIS_Q_GWSW, GIS_Q_CPT [BRON=sonderingen|boringen] (BRO), GIS_KLIC [bestand], GIS_KLIC_IMPORT <bestand>, GIS_KLIC_REQUEST [SOORT=orientatie|graaf|calamiteit] [REFERENTIE=] [START=] [EIND=] [WERK=] (voorbereiden, niet indienen), GIS_KLIC_FOLDER [MAP=] [VOLGEN=ja|nee], GIS_KLIC_WATCH, GIS_SHEET [onderwerp]; \
                     Bibliotheek: GIS_VEHICLES (venster), GIS_VEHICLE <id> [ZIJ|SIDE], \
                     GIS_VEHICLE_CATALOG [categorie] [ZIJ|SIDE], \
                     GIS_SWEPT_PATH <id> [interval m] [ACHTERUIT|REVERSE] [KNIK=graden] [PAD=x,y;x,y] (geselecteerde lijn of punten); \
                     GIS_PARKING [HOEK=30..90|LANGS] [KLASSE=openbaar|intensief|nietopenbaar|stalling] [BREEDTE=1..10] [ZIJDE=beide|links|rechts] [LIJN=x,y;x,y] [MET_VEEGPAD=<id>] [VAK=n] [START=1]; \
                     bestanden: GIS_FILE [pad] (venster; vector, raster, puntenwolk), GIS_FILE_IMPORT <pad> [EPSG:code] [X=… Y=…] [SURVEY=beschrijving], \
                     GIS_RASTER_IMPORT <GeoTIFF/ASC/JPG/PNG+world file/LAS/LAZ/E57/PLY/PTS/XYZ> [EPSG:code]; GIS_FILE en GIS_RASTER_IMPORT bij hoogterasters: NODATA=0 om ook nullen weg te laten, NODATA=none om alle getallen te behouden of NODATA=none;-9999 om alleen -9999 weg te laten; \
                     import verwijderen: GIS_IMPORT_REMOVE [<id> | LIST | FOLDERS] (alleen wat die import tekende); scripts: ID=<naam> → <config>/OpenCADStudio/open-infra/api/<naam>.json. Oudere Nederlandse opdrachtnamen werken nog als alias.",
                        "[Open Infra] GIS_LOCATION, GIS_AREA, GIS_POINT_INFO, GIS_WMS, GIS_WFS, GIS_OSM, GIS_PDOK, GIS_COORD, GIS_SERVERS; \
                     quick: GIS_Q_AERIAL, GIS_Q_CADASTRE, GIS_Q_AHN, GIS_Q_OSM_MAP, GIS_Q_SATELLITE, GIS_Q_BAG, \
                     GIS_Q_PARCELS, GIS_Q_NWB, GIS_Q_HECTO, GIS_Q_RAIL, GIS_Q_OSM; \
                     GIS_SITE <lon> <lat> [w] [h] [EPSG:code] [RELATIEF] [name] | GIS_SITE RD <x> <y> [w] [h] [RELATIEF] [name]; \
                     services: GIS_SERVICES (window) or [SEARCH=<text>] [CATEGORY=cadastre] [TYPE=WMS|WFS|XYZ] [HERE | LON= LAT=] [LIMIT=50], \
                     GIS_SERVICE_LOAD SERVICE=<id> [LAYER=<layer>] [RESOLUTION=m/px] [LIMIT=5000]; \
                     NLCS: GIS_NLCS_CHECK, GIS_NLCS_REPORT, GIS_NLCS_REPAIR, GIS_QUANTITIES, GIS_QUANTITIES_CSV, GIS_QUANTITIES_TABLE, GIS_BGT_MUTATION [BRONHOUDER=G0505] [GEREALISEERD] [SELECTION]; \
                     properties: GIS_PROPERTY (window) | [PROPERTY=<name> [GROUP=] [MIN=] [MAX=] [IS=a;b] [DO=tell|select|colour|label|table|window] [AT=x,y]] [SELECTION] | DO=uncolour|unlabel; \
                     IFC 4x3: GIS_IFC [BESTAND=<path>] [SELECTIE] [TEKST=nee]; \
                     AHN: GIS_AHN (window), GIS_SPOT_HEIGHTS, GIS_CONTOURS, GIS_PROFILE, GIS_POINT_CLOUD; \
                     NLCS: GIS_BGT (window), GIS_Q_BGT, GIS_BGT_UPDATE, GIS_Q_BRK, GIS_Q_GWSW, GIS_Q_CPT [BRON=sonderingen|boringen] (BRO), GIS_KLIC [file], GIS_KLIC_IMPORT <file>, GIS_KLIC_REQUEST [SOORT=orientatie|graaf|calamiteit] [REFERENTIE=] [START=] [EIND=] [WERK=] (prepares the request, does not send it), GIS_KLIC_FOLDER [MAP=] [VOLGEN=ja|nee], GIS_KLIC_WATCH, GIS_SHEET [subject]; \
                     Library: GIS_VEHICLES (window), GIS_VEHICLE <id> [ZIJ|SIDE], \
                     GIS_VEHICLE_CATALOG [category] [ZIJ|SIDE], \
                     GIS_SWEPT_PATH <id> [interval m] [ACHTERUIT|REVERSE] [KNIK=degrees] [PAD=x,y;x,y] (selected line or points); \
                     GIS_PARKING [HOEK=30..90|LANGS] [KLASSE=openbaar|intensief|nietopenbaar|stalling] [BREEDTE=1..10] [ZIJDE=beide|links|rechts] [LIJN=x,y;x,y] [MET_VEEGPAD=<id>] [VAK=n] [START=1]; \
                     files: GIS_FILE [path] (window; vector, raster, point cloud), GIS_FILE_IMPORT <path> [EPSG:code] [X=… Y=…] [SURVEY=description], \
                     GIS_RASTER_IMPORT <GeoTIFF/ASC/JPG/PNG+world file/LAS/LAZ/E57/PLY/PTS/XYZ> [EPSG:code]; for height grids with GIS_FILE or GIS_RASTER_IMPORT use NODATA=0 to exclude zeros too, NODATA=none to keep all numbers or NODATA=none;-9999 to exclude only -9999; \
                     remove an import: GIS_IMPORT_REMOVE [<id> | LIST | FOLDERS] (only what that import drew); scripts: ID=<name> → <config>/OpenCADStudio/open-infra/api/<name>.json. Older Dutch command names still work as aliases.",
                    ).to_string()];
                if settings::things() {
                    help.insert(0, lang::tr("Ik heb een webadres. >GIS_FORM_DRAFT ADDRESS=… maakt een voorstel voor een eigen bron. GIS_FORM_KINDS legt de opdrachten uit.", "I have a web address. >GIS_FORM_DRAFT ADDRESS=… starts a form for my own source. GIS_FORM_KINDS explains the commands.").to_string());
                    help.push(lang::tr_format!("[Open Infra] Open Infra Studio {}, IFCX-schema {}", "[Open Infra] Open Infra Studio {}, IFCX schema {}", MANIFEST.version, things::schema::VERSION));
                }
                help.iter().for_each(|line| bridge::tell(host, line));
                bridge::reply(true, &help.join("\n"));
            }
            v => match QUICK.iter().find(|(c, ..)| *c == v) {
                Some((_, label, q)) => quick(host, q, ql(label)),
                None => {
                    bridge::warn(host, &crate::lang::tr_format!("[Open Infra] onbekend commando {v} — zie GIS_HELP", "[Open Infra] unknown command {v} — see GIS_HELP"));
                    bridge::reply(false, &crate::lang::tr_format!("onbekend commando {v}", "unknown command {v}"));
                }
            },
        }
        true
    }
}

#[cfg(test)]
mod gis_worker_tests;

#[cfg(test)]
#[test]
fn released_host_wire_schema() {
    for manifest in [include_str!("../plugin.toml"), include_str!("../civiel/plugin.toml")] {
        let declared = manifest
            .lines()
            .find_map(|line| line.strip_prefix("wire_schema = \""))
            .and_then(|value| value.strip_suffix('"'))
            .unwrap_or_default();
        assert_eq!(ocs_plugin_api::version_info::wire_schema(), declared);
    }
}

#[cfg(test)]
mod line_tests {
    use super::*;

    #[test]
    fn server_layer_names_keep_their_spaces() {
        let (id, layer, res) = server_args("GIS_Q_SERVER usgs-3dep LAAG=\"3DEPElevation:Contour Smoothed 25\" RES=2").unwrap();
        assert_eq!((id.as_str(), layer.as_deref(), res), ("usgs-3dep", Some("3DEPElevation:Contour Smoothed 25"), Some(2.0)));
        assert_eq!(server_args("GIS_Q_SERVER JAAR=1900").unwrap().0, "topotijdreis-1900");
        assert!(server_args("GIS_Q_SERVER").is_none());
    }
}
