mod terrain;

use std::sync::{Mutex, OnceLock};

use ocs_plugin_api::dialog::{DialogControl, DialogDef, DialogResponse, DialogValue};
use ocs_plugin_api::host::{BuiltinPlugin, CommandStep, HostApi, InteractiveCommand, InteractiveInputKind, PreviewWire};
use ocs_plugin_api::manifest::{ApiVersion, PluginManifest};
use ocs_plugin_api::ribbon::{CadModule, IconKind, ModuleEvent, RibbonGroup, RibbonItem, ToolDef};

use open_infra::civiel::api::{self, Args};
use open_infra::civiel::heights::HeightSelection;
use open_infra::civiel::stationing::Spot;
use open_infra::civiel::{self, as_profiel, corridor, landmeten, landxml, riool, terrein};
use open_infra::klic_file::KlicFile;
use open_infra::lang::tr;
use open_infra::typed::FileKind;
use open_infra::{bridge, ui};
use open_infra::civiel::{grading, massa};

static MANIFEST: PluginManifest = PluginManifest {
    id: "openaec.open-infra-civiel",
    name: "Open Infra — Civiel",
    version: env!("CARGO_PKG_VERSION"),
    description: "Civiele ontwerptools: meetpunten, terrein (TIN), assen met stationering, lengte-, ontwerp- en dwarsprofielen, grondverzet. Op NLCS-lagen.",
    api_version: ApiVersion::CURRENT,
    ribbon_order: 61,
    xdata_apps: &[bridge::XDATA_APP, open_infra::building_data::BUILDING_APP],
    command_prefixes: &["CIV_"],
};

macro_rules! icon {
    ($f:literal) => {
        IconKind::Svg(include_bytes!(concat!("../../assets/", $f)))
    };
}

const I_POINTS: IconKind = icon!("meetpunten.svg");
const I_EXPORT: IconKind = icon!("punten-export.svg");
const I_PLACE: IconKind = icon!("punt-plaatsen.svg");
const I_LANDXML: IconKind = icon!("landxml.svg");
const I_TIN: IconKind = icon!("tin.svg");
const I_CONTOURS: IconKind = icon!("hoogtelijnen.svg");
const I_ANALYSIS: IconKind = icon!("hoogteanalyse.svg");
const I_VOLUME: IconKind = icon!("grondverzet.svg");
const I_AXIS: IconKind = icon!("as.svg");
const I_OFFSET: IconKind = icon!("as-verschuiven.svg");
const I_STATION: IconKind = icon!("station.svg");
const I_PROFILE: IconKind = icon!("profiel.svg");
const I_DESIGN: IconKind = icon!("ontwerpprofiel.svg");
const I_SECTIONS: IconKind = icon!("dwarsprofielen.svg");
const I_SETTINGS: IconKind = icon!("instellingen.svg");
const I_CORRIDOR: IconKind = icon!("corridor.svg");
const I_INFO: IconKind = icon!("info.svg");
const I_BAG3D: IconKind = icon!("bag3d.svg");
const I_PHOTO: IconKind = icon!("fototerrein.svg");
const I_BGT3D: IconKind = icon!("bgt3d.svg");
const I_WATER: IconKind = icon!("waterpeil.svg");
const I_CLOUD_TIN: IconKind = icon!("puntenwolk-tin.svg");
const I_MESH: IconKind = icon!("mesh.svg");
const I_CITYGML: IconKind = icon!("citygml.svg");
const I_IFC: IconKind = icon!("ifc.svg");
const I_KLIC3D: IconKind = icon!("klic3d.svg");
const I_SEE: IconKind = icon!("doorzicht.svg");
const I_CPT: IconKind = icon!("sonderingen.svg");
const I_FEATURE: IconKind = icon!("kantlijn.svg");
const I_PLATEAU: IconKind = icon!("plateau.svg");
const I_SLOPE: IconKind = icon!("talud.svg");
const I_VOLUME_TIN: IconKind = icon!("grondverzet-tin.svg");
const I_MASS_HAUL: IconKind = icon!("grondbalans.svg");
const I_SHEETS: IconKind = icon!("bladen.svg");
const I_SHEETS_PDF: IconKind = icon!("bladen-pdf.svg");
const I_LABELS: IconKind = icon!("labels.svg");
const I_LABELS_UPDATE: IconKind = icon!("labels-bijwerken.svg");
const I_ASSEMBLY: IconKind = icon!("profieltype.svg");
const I_JUNCTION: IconKind = icon!("kruispunt.svg");
const I_ROUNDABOUT: IconKind = icon!("rotonde.svg");
const I_CODES: IconKind = icon!("codes.svg");
const I_PARCELS: IconKind = icon!("percelen.svg");
const I_PARCEL_INFO: IconKind = icon!("perceel-info.svg");
const I_DROP: IconKind = icon!("waterdruppel.svg");
const I_CATCHMENT: IconKind = icon!("stroomgebied.svg");
const I_PONDS: IconKind = icon!("plassen.svg");
const I_LANDXML_EXPORT: IconKind = icon!("landxml-export.svg");
const I_COMPARE: IconKind = icon!("vergelijken.svg");
const I_RIOOL: IconKind = icon!("riool.svg");
const I_RIOOL_PROFIEL: IconKind = icon!("riool-profiel.svg");
const I_RIOOL_TOETS: IconKind = icon!("riool-toets.svg");
const I_RIOOL_BIJWERKEN: IconKind = icon!("riool-bijwerken.svg");
const I_RIOOL_EXPORT: IconKind = icon!("riool-export.svg");
const I_RIOOL_GWSW: IconKind = icon!("riool-gwsw.svg");
const I_CRITERIA: IconKind = icon!("ontwerpcriteria.svg");
const I_CHECK: IconKind = icon!("as-toets.svg");
const I_SIGHT: IconKind = icon!("zicht.svg");
const I_RAIL: IconKind = icon!("spoor.svg");
const I_TURNOUT: IconKind = icon!("wissel.svg");
const I_SOIL_PROFILE: IconKind = icon!("grondprofiel.svg");
const I_STABILITY: IconKind = icon!("stabiliteit.svg");
const I_SETTLEMENT: IconKind = icon!("zetting.svg");

fn command(id: &'static str) -> ModuleEvent {
    ModuleEvent::Command(open_infra::commands::canonical(id).to_string())
}

fn large(id: &'static str, label: &'static str, icon: IconKind) -> RibbonItem {
    RibbonItem::LargeTool(ToolDef { id, label, icon, event: command(id) })
}

fn small(id: &'static str, label: &'static str, icon: IconKind) -> RibbonItem {
    RibbonItem::LabeledTool(ToolDef { id, label, icon, event: command(id) })
}

fn file_of(verb: &str) -> Option<FileKind<'static>> {
    let (title, kind, extensions): (_, _, &[&str]) = match verb {
        "CIV_POINTS_IMPORT" => (tr("Puntenbestand openen", "Open a point file"), tr("Puntenbestand (PNEZD, PENZD, CSV)", "Point file (PNEZD, PENZD, CSV)"), &["csv", "txt", "xyz", "pnt", "asc"]),
        "CIV_LANDXML" => (tr("LandXML openen", "Open LandXML"), "LandXML", &["xml", "landxml"]),
        "CIV_POINT_CLOUD_FILE" | "CIV_MESH" => (
            tr("Puntenwolk openen", "Open a point cloud"),
            tr("Puntenwolk (LAS, LAZ, E57, PLY, PTS, XYZ)", "Point cloud (LAS, LAZ, E57, PLY, PTS, XYZ)"),
            &["las", "laz", "e57", "ply", "pts", "xyz", "txt"],
        ),
        "CIV_CITYGML" => (tr("CityGML of CityJSON openen", "Open CityGML or CityJSON"), "CityGML / CityJSON", &["gml", "xml", "citygml", "json", "jsonl"]),
        "CIV_SEWER_IMPORT" => (tr("GWSW-OroX openen", "Open GWSW-OroX"), "GWSW-OroX (Turtle)", &["ttl"]),
        "CIV_KLIC3D" => (tr("KLIC-levering openen", "Open a KLIC delivery"), tr("KLIC-levering (zip, xml)", "KLIC delivery (zip, xml)"), &["zip", "xml"]),
        _ => return None,
    };
    Some(FileKind { title, kind, extensions })
}

fn line_for_a_chosen_file(verb: &str) -> String {
    if verb == "CIV_LANDXML" { format!("{verb} VRAAG=JA") } else { verb.to_string() }
}

fn choose_file(host: &mut dyn HostApi, verb: &str) -> Result<(), String> {
    let wanted = file_of(verb).ok_or_else(|| tr("geef een bestand", "give a file").to_string())?;
    open_infra::typed::ask_for_a_file(host, &wanted, line_for_a_chosen_file(verb));
    Ok(())
}

fn file_tool(id: &'static str, label: &'static str, icon: IconKind, big: bool) -> RibbonItem {
    let verb = open_infra::commands::canonical(id);
    let wanted = file_of(verb).expect("a file button has a kind of file");
    let t = ToolDef {
        id,
        label,
        icon,
        event: ModuleEvent::PluginFileDialog {
            command: format!("{} {}", line_for_a_chosen_file(verb), api::CHOSEN_FILE),
            title: wanted.title.into(),
            filter_name: wanted.kind.into(),
            extensions: wanted.extensions.iter().map(|e| e.to_string()).collect(),
        },
    };
    if big { RibbonItem::LargeTool(t) } else { RibbonItem::LabeledTool(t) }
}

fn terrain_tools() -> Vec<RibbonItem> {
    use open_infra::lang::{dutch, tr};
    let mut tools = vec![
        large("CIV_TIN", tr("TIN maken", "Create TIN"), I_TIN),
        file_tool("CIV_PUNTENWOLK_BESTAND", terrain::title(), I_CLOUD_TIN, false),
    ];
    if dutch() {
        tools.push(small("CIV_MESH", tr("3D-mesh", "3D mesh"), I_MESH));
    } else {
        tools.push(file_tool("CIV_MESH", tr("3D-mesh", "3D mesh"), I_MESH, false));
    }
    tools.push(RibbonItem::LabeledDropdown {
        id: "CIV_MENU_ANALYSE",
        label: tr("Analyse", "Analysis"),
        icon: I_ANALYSIS,
        items: vec![
            ("CIV_CONTOURS", tr("Hoogtelijnen", "Contours"), I_CONTOURS),
            ("CIV_ELEVATION_ANALYSIS", tr("Hoogteanalyse", "Elevation analysis"), I_ANALYSIS),
            ("CIV_VOLUME", tr("Grondverzet", "Earthworks"), I_VOLUME),
        ],
        default: "CIV_CONTOURS",
    });
    tools.push(RibbonItem::LabeledDropdown {
        id: "CIV_MENU_WATER",
        label: tr("Water", "Water"),
        icon: I_CATCHMENT,
        items: vec![
            ("CIV_CATCHMENT", tr("Stroomgebied", "Catchment"), I_CATCHMENT),
            ("CIV_WATER_DROP", tr("Waterdruppel", "Water drop"), I_DROP),
            ("CIV_PONDS", tr("Plassen", "Ponds"), I_PONDS),
        ],
        default: "CIV_CATCHMENT",
    });
    tools
}

fn geotechnics_menu() -> RibbonItem {
    let mut items = vec![
        ("CIV_SLOPE_STABILITY", tr("Taludstabiliteit", "Slope stability"), I_STABILITY),
        ("CIV_SETTLEMENT", tr("Zetting ophoging", "Fill settlement"), I_SETTLEMENT),
        ("CIV_SOIL_UNITS", tr("Grondsoorten", "Soil units"), I_SOIL_PROFILE),
    ];
    if open_infra::lang::dutch() {
        items.insert(0, ("CIV_SOIL_PROFILE", tr("Grondprofiel (BRO)", "Soil profile (BRO)"), I_SOIL_PROFILE));
    }
    RibbonItem::LabeledDropdown { id: "CIV_MENU_GEOTECHNIEK", label: tr("Geotechniek", "Geotechnics"), icon: I_STABILITY, items, default: "CIV_SLOPE_STABILITY" }
}

struct CivielModule;

impl CadModule for CivielModule {
    fn id(&self) -> &'static str {
        "open_infra_civiel"
    }
    fn title(&self) -> &'static str {
        tr("Civiel", "Civil design")
    }
    fn ribbon_groups(&self) -> &[RibbonGroup] {
        static GROUPS: OnceLock<Vec<RibbonGroup>> = OnceLock::new();
        GROUPS.get_or_init(|| {
            use open_infra::lang::dutch;
            let menu = |id: &'static str, label: &'static str, icon: IconKind, items: Vec<(&'static str, &'static str, IconKind)>, default: &'static str| RibbonItem::LabeledDropdown { id, label, icon, items, default };
            let mut groups = vec![
                RibbonGroup {
                    title: tr("Punten", "Points"),
                    tools: vec![
                        file_tool("CIV_PUNTEN_IMPORT", tr("Punten importeren", "Import points"), I_POINTS, true),
                        file_tool("CIV_LANDXML", "LandXML", I_LANDXML, false),
                        menu("CIV_MENU_PUNTEN", tr("Punten", "Points"), I_PLACE, vec![
                            ("CIV_POINT", tr("Punt plaatsen", "Place point"), I_PLACE),
                            ("CIV_HEIGHT_REFERENCE", tr("Hoogtereferentie", "Height reference"), I_ANALYSIS),
                            ("CIV_POINTS_EXPORT", tr("Punten exporteren", "Export points"), I_EXPORT),
                            ("CIV_CODES_APPLY", tr("Codes toepassen", "Apply codes"), I_CODES),
                        ], "CIV_POINT"),
                        menu("CIV_MENU_PERCELEN", tr("Percelen", "Parcels"), I_PARCELS, vec![
                            ("CIV_PARCELS", tr("Percelen verdelen", "Divide parcels"), I_PARCELS),
                            ("CIV_PARCEL_INFO", tr("Perceelinfo", "Parcel info"), I_PARCEL_INFO),
                        ], "CIV_PARCELS"),
                    ],
                },
                RibbonGroup { title: tr("Terrein", "Terrain"), tools: terrain_tools() },
                RibbonGroup {
                    title: tr("As en profiel", "Alignment and profile"),
                    tools: vec![
                        large("CIV_AS", tr("As maken", "Create alignment"), I_AXIS),
                        menu("CIV_MENU_AS", tr("As", "Alignment"), I_OFFSET, vec![
                            ("CIV_ALIGNMENT_OFFSET", tr("As verschuiven", "Offset alignment"), I_OFFSET),
                            ("CIV_STATION", tr("Station / offset", "Station / offset"), I_STATION),
                            ("CIV_ALIGNMENT_CHECK", tr("As toetsen", "Check alignment"), I_CHECK),
                            ("CIV_DESIGN_CRITERIA", tr("Ontwerpcriteria", "Design criteria"), I_CRITERIA),
                            ("CIV_SIGHT_DISTANCE", tr("Zichtafstand", "Sight distance"), I_SIGHT),
                        ], "CIV_ALIGNMENT_OFFSET"),
                        small("CIV_LENGTEPROFIEL", tr("Lengteprofiel", "Long section"), I_PROFILE),
                        small("CIV_ONTWERPPROFIEL", tr("Ontwerpprofiel", "Design profile"), I_DESIGN),
                        small("CIV_DWARSPROFIELEN", tr("Dwarsprofielen", "Cross sections"), I_SECTIONS),
                        menu("CIV_MENU_SPOOR", tr("Spoor", "Rail"), I_RAIL, vec![
                            ("CIV_TRACK", tr("Spooras", "Track"), I_RAIL),
                            ("CIV_TURNOUT", tr("Wissel", "Turnout"), I_TURNOUT),
                        ], "CIV_TRACK"),
                    ],
                },
                RibbonGroup {
                    title: "Corridor",
                    tools: vec![
                        large("CIV_CORRIDOR", "Corridor", I_CORRIDOR),
                        small("CIV_PROFIELTYPEN", tr("Profieltypen", "Assemblies"), I_ASSEMBLY),
                        menu("CIV_MENU_KRUISPUNT", tr("Kruispunten", "Junctions"), I_JUNCTION, vec![
                            ("CIV_JUNCTION", tr("Kruispunt", "Junction"), I_JUNCTION),
                            ("CIV_ROUNDABOUT", tr("Rotonde", "Roundabout"), I_ROUNDABOUT),
                        ], "CIV_JUNCTION"),
                    ],
                },
                RibbonGroup {
                    title: tr("Grondwerk", "Grading"),
                    tools: vec![
                        large("CIV_KANTLIJN", tr("Kantlijn", "Feature line"), I_FEATURE),
                        menu("CIV_MENU_VORM", tr("Vormgeven", "Shape"), I_PLATEAU, vec![
                            ("CIV_PLATEAU", tr("Plateau", "Plateau"), I_PLATEAU),
                            ("CIV_SLOPE", tr("Talud", "Slope"), I_SLOPE),
                            ("CIV_FEATURE_LINE_POINT", tr("Hoogtepunt", "Height point"), I_PLACE),
                        ], "CIV_PLATEAU"),
                        menu("CIV_MENU_VOLUME", tr("Volumes", "Volumes"), I_VOLUME_TIN, vec![
                            ("CIV_VOLUME_TIN", tr("Grondverzet TIN", "Volume TIN"), I_VOLUME_TIN),
                            ("CIV_MASS_HAUL", tr("Grondbalans", "Mass haul"), I_MASS_HAUL),
                        ], "CIV_VOLUME_TIN"),
                        geotechnics_menu(),
                    ],
                },
                RibbonGroup { title: tr("Riolering", "Sewers"), tools: riool_tools() },
                RibbonGroup {
                    title: tr("Uitvoer en 3D", "Output and 3D"),
                    tools: vec![
                        large("CIV_BLADEN", tr("Bladen maken", "Create sheets"), I_SHEETS),
                        menu("CIV_MENU_BLADEN", tr("Bladen", "Sheets"), I_SHEETS_PDF, vec![
                            ("CIV_SHEETS_PDF", tr("Bladen naar PDF", "Sheets to PDF"), I_SHEETS_PDF),
                            ("CIV_LABELS", "Labels", I_LABELS),
                            ("CIV_LABELS_UPDATE", tr("Labels bijwerken", "Update labels"), I_LABELS_UPDATE),
                            ("CIV_PROFILES_UPDATE", tr("Profielen bijwerken", "Update profiles"), I_LABELS_UPDATE),
                        ], "CIV_SHEETS_PDF"),
                        file_tool("CIV_CITYGML", "CityGML/JSON", I_CITYGML, false),
                        menu("CIV_MENU_WEERGAVE", tr("Weergave", "View"), I_PHOTO, vec![
                            ("CIV_AERIAL_TERRAIN", tr("Terrein + luchtfoto", "Terrain + aerial photo"), I_PHOTO),
                            ("CIV_SEE_THROUGH", tr("Maaiveld doorzichtig", "See-through ground"), I_SEE),
                            ("CIV_WATER_LEVEL", tr("Waterpeil", "Water level"), I_WATER),
                        ], "CIV_AERIAL_TERRAIN"),
                        menu("CIV_MENU_EXPORT", tr("Exporteren", "Export"), I_IFC, vec![
                            ("CIV_IFC", "IFC 4x3", I_IFC),
                            ("CIV_LANDXML_EXPORT", "LandXML", I_LANDXML_EXPORT),
                            ("CIV_COMPARE", tr("Vergelijken met versie", "Compare with version"), I_COMPARE),
                        ], "CIV_IFC"),
                        menu("CIV_MENU_INSTELLINGEN", tr("Instellingen", "Settings"), I_SETTINGS, vec![
                            ("CIV_SETTINGS", tr("Instellingen", "Settings"), I_SETTINGS),
                            ("CIV_INFO", tr("Modelinfo", "Model info"), I_INFO),
                        ], "CIV_SETTINGS"),
                    ],
                },
            ];
            if dutch() {
                groups.push(RibbonGroup {
                    title: tr("Nederland", "Netherlands"),
                    tools: vec![RibbonItem::LabeledDropdown {
                        id: "CIV_NL_3D",
                        label: tr("3D-basisdata", "3D base data"),
                        icon: I_BAG3D,
                        items: vec![
                            ("CIV_3DMODEL", tr("3D-model (alles)", "3D model (all)"), I_BAG3D),
                            ("CIV_BAG3D", "3D BAG", I_BAG3D),
                            ("CIV_BGT3D", tr("BGT naar 3D", "BGT to 3D"), I_BGT3D),
                            ("CIV_KLIC3D", tr("KLIC in 3D", "KLIC in 3D"), I_KLIC3D),
                            ("CIV_CPT3D", tr("Sonderingen 3D (BRO)", "CPTs in 3D (BRO)"), I_CPT),
                            ("CIV_POINT_CLOUD_TIN", tr("Terrein uit AHN-punten", "Terrain from AHN points"), I_CLOUD_TIN),
                        ],
                        default: "CIV_BAG3D",
                    }],
                });
            }
            groups
        })
    }
}

fn job(host: &mut dyn HostApi, label: &str, id: Option<api::Reply>, f: impl FnOnce(&dyn Fn(String)) -> Result<String, String> + Send + 'static) {
    let Some(target) = bridge::target() else {
        if let Some(id) = id {
            api::write(&id, false, &format!("{label}: {}", tr("geen tekening actief", "no active drawing")), Default::default());
        }
        return;
    };
    let site = bridge::site();
    let selected = host.selection();
    let f = move |progress: &dyn Fn(String)| bridge::with_selection_at_the_start(Some(selected), || f(progress));
    bridge::tell(host, &format!("[Open Infra] {label} …"));
    let label = label.to_string();
    std::thread::spawn(move || bridge::with_command_context(target, site, None, || {
        let (r, data) = bridge::with_signs_of_life(&label, |progress| api::run(&label, || f(progress)));
        match &r {
            Ok(m) => bridge::info(m),
            Err(e) => bridge::error(&format!("{label}: {e}")),
        }
        api::warning(&data).into_iter().for_each(bridge::push_info);
        if let Some(id) = id {
            match r {
                Ok(m) => api::write(&id, true, &m, data),
                Err(e) => api::write(&id, false, &format!("{label}: {e}"), data),
            }
        }
    }));
}

fn job_after_pick(label: &'static str, f: impl FnOnce(&dyn Fn(String)) -> Result<String, String> + Send + 'static) {
    bridge::spawn_command(move || match bridge::as_one_step(label, || bridge::with_signs_of_life(label, f)) {
        Ok(m) => bridge::info(&m),
        Err(e) => bridge::error(&format!("{label}: {e}")),
    });
}

fn refuse(host: &mut dyn HostApi, id: Option<api::Reply>, label: &str, e: String) {
    bridge::warn(host, &format!("[Open Infra] {label}: {e}"));
    if let Some(id) = id {
        api::write(&id, false, &format!("{label}: {e}"), Default::default());
    }
}

fn geotechnics_help() -> &'static str {
    tr("[Open Infra — Geotechniek] CIV_SOIL_PROFILE [LIJN=|AS=] [BRON=sonderingen|boringen|alles] [STRAAL=50] [MAX=30] [MINLAAG=0.3] [NAAM=] [GROND=] [PLAATS=x,y]; \
     CIV_SLOPE_STABILITY [LIJN= | AS= STATION=] [LINKS=] [RECHTS=] [FREATISCH=<m NAP>|x:z;x:z] [BELASTING=kPa:van:tot] [METHODE=bishop|fellenius] [OPPERVLAK=AUTO|B|N] [MINDIEPTE=0.5] [VERLENG=links:rechts] [NAAM=] [PLAATS=]; \
     CIV_SETTLEMENT [GEBIED=x,y;… HOOGTE=m | ONTWERP=ja [GEBIED=]] [GAMMA=18] [TIJD=30 (jaar)] [CEL=] [PUNT=x,y] [METHODE=koppejan|terzaghi] [FREATISCH=<m NAP>|GRONDWATER=<m onder maaiveld, 1>] [MARGE=5] [BANDEN=]; \
     grond: [LAGEN=bovenkant:code;… [BASIS=]] [MODEL=<grondmodel>] [GROND=code:g=,gsat=,c=,phi=,cp=,cs=,cr=,rr=,ca=,cc=,e0=,cv=,pop=;…] [BRON=] [STRAAL=]; CIV_SOIL_UNITS (NEN 9997-1 tabel 2.b). \
     Rekenhulpmiddel, geen gewaarmerkt ontwerp.", "[Open Infra — Geotechnics] CIV_SOIL_PROFILE [LIJN=|AS=] [BRON=sonderingen|boringen|alles] [STRAAL=50] [MAX=30] [MINLAAG=0.3] [NAAM=] [GROND=] [PLAATS=x,y]; \
     CIV_SLOPE_STABILITY [LIJN= | AS= STATION=] [LINKS=] [RECHTS=] [FREATISCH=<m NAP>|x:z;x:z] [BELASTING=kPa:van:tot] [METHODE=bishop|fellenius] [OPPERVLAK=AUTO|B|N] [MINDIEPTE=0.5] [VERLENG=left:right] [NAAM=] [PLAATS=]; \
     CIV_SETTLEMENT [GEBIED=x,y;… HOOGTE=m | ONTWERP=ja [GEBIED=]] [GAMMA=18] [TIJD=30 (years)] [CEL=] [PUNT=x,y] [METHODE=koppejan|terzaghi] [FREATISCH=<m NAP>|GRONDWATER=<m below ground, 1>] [MARGE=5] [BANDEN=]; \
     soil: [LAGEN=top:code;… [BASIS=]] [MODEL=<soil model>] [GROND=code:g=,gsat=,c=,phi=,cp=,cs=,cr=,rr=,ca=,cc=,e0=,cv=,pop=;…] [BRON=] [STRAAL=]; CIV_SOIL_UNITS (NEN 9997-1 table 2.b). \
     A calculation aid, not a stamped design.")
}

fn soil_args(args: &Args, radius: f64) -> Result<civiel::geotechnics::SoilArgs, String> {
    use civiel::geotechnics::{model, soil, SoilArgs, SoilChoice};
    let choice = match args.str("LAGEN") {
        Some(l) => SoilChoice::Layers(model::parse_layers(l)?, args.f64("BASIS")?),
        None => SoilChoice::Model(args.str("MODEL").map(str::to_string)),
    };
    Ok(SoilArgs {
        choice,
        overrides: soil::parse_overrides(args.str("GROND").unwrap_or(""))?,
        kinds: civiel::ondergrond::kinds(args.str("BRON"))?,
        radius: args.f64("STRAAL")?.unwrap_or(radius).clamp(1.0, 1000.0),
        min_layer: args.f64("MINLAAG")?.unwrap_or(0.3).clamp(0.0, 5.0),
    })
}

fn run_geotechnics(host: &mut dyn HostApi, verb: &str, args: &Args, id: Option<api::Reply>) -> Result<(), String> {
    use civiel::geotechnics::{map, profile, section, settlement, stability};
    let base = civiel::settings();
    let soil_keys = ["LAGEN", "BASIS", "MODEL", "GROND", "BRON", "STRAAL", "MINLAAG"];
    let own = |extra: &[&'static str]| -> Vec<&'static str> { soil_keys.iter().copied().chain(extra.iter().copied()).collect() };
    let at = place_arg(args)?;
    match verb {
        "CIV_SOIL_UNITS" => {
            args.apply(&base, &[])?;
            job(host, tr("Grondsoorten", "Soil units"), id, |_| civiel::geotechnics::list_units());
        }
        "CIV_SOIL_PROFILE" => {
            let o = args.apply(&base, &own(&["LIJN", "AS", "MAX", "NAAM", "PLAATS"]))?;
            let line = args.handle("LIJN")?.or(args.handle("AS")?);
            if line.is_none() && host.selection().len() != 1 {
                return Err(tr("selecteer eerst één lijn of as, of geef LIJN=<handle>", "select one line or alignment first, or give LIJN=<handle>").into());
            }
            let soil = soil_args(args, 50.0)?;
            let req = profile::Request {
                line,
                kinds: soil.kinds.clone(),
                radius: soil.radius,
                max: args.f64("MAX")?.map(|m| m.clamp(1.0, 200.0) as usize).unwrap_or(30),
                min_layer: soil.min_layer,
                name: args.str("NAAM").map(str::to_string),
                soil,
                at,
            };
            job(host, tr("Grondprofiel", "Soil profile"), id, move |p| profile::soil_profile(&o, req, p));
        }
        "CIV_SLOPE_STABILITY" => {
            let o = args.apply(&base, &own(&["LIJN", "AS", "STATION", "FREATISCH", "BELASTING", "METHODE", "OPPERVLAK", "MINDIEPTE", "VERLENG", "NAAM", "PLAATS"]))?;
            let place = match (args.handle("AS")?, args.station("STATION")?) {
                (axis, Some(st)) => section::Place::Axis { axis, station: st, left: o.left, right: o.right },
                (Some(_), None) => return Err(tr("AS= vraagt ook STATION=<m>", "AS= needs STATION=<m> too").into()),
                (None, None) => {
                    let line = args.handle("LIJN")?;
                    if line.is_none() && host.selection().len() != 1 {
                        return Err(tr("selecteer eerst één lijn dwars over het talud, of geef LIJN=<handle> of AS=<handle> STATION=<m>", "select one line across the slope first, or give LIJN=<handle> or AS=<handle> STATION=<m>").into());
                    }
                    section::Place::Line(line)
                }
            };
            let phreatic = match args.str("FREATISCH") {
                None => section::Phreatic::Auto,
                Some(v) if v.contains(':') => section::Phreatic::Points(args.pairs("FREATISCH")?.unwrap_or_default()),
                Some(_) => section::Phreatic::Level(args.f64("FREATISCH")?.unwrap_or(0.0)),
            };
            let load = match args.str("BELASTING") {
                None => None,
                Some(v) => {
                    let p: Vec<f64> = v.split(':').map(|t| t.trim().replace(',', ".").parse::<f64>()).collect::<Result<_, _>>().map_err(|_| tr("BELASTING: kPa:van:tot, bijv. 13:2:6", "BELASTING: kPa:from:to, e.g. 13:2:6").to_string())?;
                    if p.len() != 3 || p[0] < 0.0 {
                        return Err(tr("BELASTING: kPa:van:tot, bijv. 13:2:6", "BELASTING: kPa:from:to, e.g. 13:2:6").into());
                    }
                    Some(stability::Load { q: p[0], from: p[1], to: p[2] })
                }
            };
            let method = match args.str("METHODE") {
                None => stability::Method::Bishop,
                Some(m) => stability::Method::parse(m).ok_or(tr("METHODE: bishop of fellenius", "METHODE: bishop or fellenius"))?,
            };
            let surface = match args.str("OPPERVLAK").map(|s| s.to_ascii_uppercase()) {
                None => section::Surface::Auto,
                Some(s) if s == "AUTO" => section::Surface::Auto,
                Some(s) if s == "B" || s == "BESTAAND" => section::Surface::Existing,
                Some(s) if s == "N" || s == "ONTWERP" => section::Surface::Design,
                Some(_) => return Err(tr("OPPERVLAK: AUTO, B (bestaand) of N (ontwerp)", "OPPERVLAK: AUTO, B (existing) or N (design)").into()),
            };
            let extend = match args.pairs("VERLENG")?.as_deref() {
                None => [0.0; 2],
                Some(&[(l, r)]) if [l, r].iter().all(|v| (0.0..=500.0).contains(v)) => [l, r],
                _ => return Err(tr("VERLENG=links:rechts in meter (0 tot 500)", "VERLENG=left:right in metres (0 to 500)").into()),
            };
            let req = section::Request {
                extend,
                place,
                phreatic,
                load,
                method,
                surface,
                soil: soil_args(args, 50.0)?,
                min_depth: args.f64("MINDIEPTE")?.unwrap_or(0.5).clamp(0.05, 20.0),
                at,
                name: args.str("NAAM").map(str::to_string),
            };
            job(host, tr("Taludstabiliteit", "Slope stability"), id, move |p| section::stability_command(&o, req, p));
        }
        "CIV_SETTLEMENT" => {
            let o = args.apply(&base, &own(&["GEBIED", "HOOGTE", "ONTWERP", "GAMMA", "TIJD", "PUNT", "METHODE", "FREATISCH", "GRONDWATER", "MARGE"]))?;
            let area = args.points("GEBIED")?;
            let design = args.str("ONTWERP").is_some_and(|v| !matches!(v.to_ascii_lowercase().as_str(), "nee" | "no" | "0" | "false"));
            let fill = match (area, args.f64("HOOGTE")?) {
                (Some(a), Some(h)) if !design => {
                    if a.len() < 3 {
                        return Err(tr("GEBIED: minstens drie punten x,y;x,y;x,y", "GEBIED: at least three points x,y;x,y;x,y").into());
                    }
                    if h <= 0.0 {
                        return Err(tr("HOOGTE: de dikte van de ophoging (m), > 0", "HOOGTE: the fill thickness (m), > 0").into());
                    }
                    map::Fill::Area(a, h)
                }
                (None, Some(_)) => return Err(tr("HOOGTE= vraagt GEBIED=x,y;x,y;…", "HOOGTE= needs GEBIED=x,y;x,y;…").into()),
                (a, _) => map::Fill::Design(a.filter(|a| a.len() >= 3)),
            };
            let method = match args.str("METHODE") {
                None => settlement::Method::Koppejan,
                Some(m) => settlement::Method::parse(m).ok_or(tr("METHODE: koppejan of terzaghi", "METHODE: koppejan or terzaghi"))?,
            };
            let water = match (args.f64("FREATISCH")?, args.f64("GRONDWATER")?) {
                (Some(z), _) => map::Water::Level(z),
                (None, Some(d)) => map::Water::Depth(d.max(0.0)),
                (None, None) => map::Water::Depth(1.0),
            };
            let point = match args.points("PUNT")? {
                Some(p) if !p.is_empty() => Some(p[0]),
                _ => None,
            };
            let req = map::Request {
                fill,
                gamma: args.f64("GAMMA")?.unwrap_or(18.0).clamp(1.0, 30.0),
                years: args.f64("TIJD")?.unwrap_or(30.0).clamp(0.01, 1000.0),
                cell: args.f64("CEL")?,
                point,
                method,
                water,
                soil: soil_args(args, 50.0)?,
                margin: args.f64("MARGE")?.unwrap_or(5.0),
                bands: o.bands,
            };
            job(host, tr("Zetting", "Settlement"), id, move |p| map::settlement_command(&o, req, p));
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn selected_axis(host: &mut dyn HostApi) -> Option<Result<(as_profiel::Alignment, ocs_plugin_api::host::codec::Handle), String>> {
    as_profiel::axis_among(&host.selection())
}

struct ReferenceDialog {
    tab: u64,
    handles: Vec<ocs_plugin_api::host::codec::Handle>,
    description: String,
    previous: String,
}

struct ReferenceEdit {
    handles: Vec<ocs_plugin_api::host::codec::Handle>,
    previous: Option<String>,
    datum: String,
    unlock: bool,
}

static SUBMITTED_REFERENCE: Mutex<Option<(u64, ReferenceEdit)>> = Mutex::new(None);

impl InteractiveCommand for ReferenceDialog {
    fn prompt(&self) -> String {
        tr("Hoogtereferentie", "Height reference").into()
    }

    fn on_point(&mut self, _: [f64; 3]) -> CommandStep { CommandStep::Done }

    fn modal_dialog(&self) -> Option<DialogDef> {
        Some(DialogDef::new(self.prompt()).width(470.0)
            .with_control(DialogControl::InfoText { text: self.description.clone(), align_h: None })
            .with_control(DialogControl::Text {
                id: "datum".into(), label: tr("Peil volgens de meting", "Survey reference").into(), default: self.previous.clone(),
            })
            .with_control(DialogControl::Checkbox {
                id: "unlock".into(), label: tr("Vergrendelde lagen tijdelijk vrijgeven", "Temporarily unlock affected layers").into(), default: false,
            })
            .with_control(DialogControl::InfoText {
                text: tr("Controleer het peil bij de bron. De hoogtewaarden blijven gelijk.",
                    "Check the reference with the source. Elevations stay unchanged.").into(),
                align_h: None,
            })
            .submit_label(tr("Toepassen", "Apply")).cancel_label(tr("Annuleren", "Cancel")))
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        if let DialogResponse::Submitted(mut values) = response {
            if let Some(DialogValue::Text(datum)) = values.remove("datum") {
                let edit = ReferenceEdit {
                    handles: std::mem::take(&mut self.handles),
                    previous: Some(self.previous.clone()),
                    datum,
                    unlock: values.get("unlock") == Some(&DialogValue::Bool(true)),
                };
                *SUBMITTED_REFERENCE.lock().unwrap() = Some((self.tab, edit));
                return CommandStep::Dispatch("CIV_HEIGHT_REFERENCE APPLY".into());
            }
        }
        CommandStep::Done
    }
}

struct ImportDialog {
    tab: u64,
    file: String,
    opt: civiel::CivielOptions,
    design: Vec<String>,
    candidates: Vec<landxml::Candidate>,
}

type Submitted = (u64, String, civiel::CivielOptions, civiel::levering::Choice, Vec<String>);
static SUBMITTED_IMPORT: Mutex<Option<Submitted>> = Mutex::new(None);

impl ImportDialog {
    fn answers(&self) -> (Vec<(String, civiel::levering::Choice)>, usize) {
        use civiel::levering::Choice;
        let side = |above: bool| if above { tr("boven", "above") } else { tr("onder", "under") };
        let default = self
            .candidates
            .iter()
            .map(|c| match c.incoming.as_slice() {
                [(_, above), rest @ ..] if rest.iter().all(|(_, a)| a == above) => format!("{} {}", side(*above), c.label),
                all => all.iter().map(|(name, above)| format!("{name} {} {}", side(*above), c.label)).collect::<Vec<_>>().join(", "),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut out = vec![(format!("{} ({default})", tr("Standaardvolgorde", "Default order")), Choice::Default)];
        let mut preselect = 0;
        for c in &self.candidates {
            if c.alike && preselect == 0 {
                preselect = out.len();
            }
            out.push((format!("{} {}", tr("Vervangt", "Replaces"), c.label), Choice::Replaces(c.handle.clone())));
            out.push((format!("{} {}", tr("Ligt boven", "Lies above"), c.label), Choice::Above(c.handle.clone())));
            out.push((format!("{} {}", tr("Ligt onder", "Lies under"), c.label), Choice::Below(c.handle.clone())));
        }
        (out, preselect)
    }
}

impl InteractiveCommand for ImportDialog {
    fn prompt(&self) -> String {
        tr("LandXML inlezen", "Import LandXML").into()
    }

    fn on_point(&mut self, _: [f64; 3]) -> CommandStep { CommandStep::Done }

    fn modal_dialog(&self) -> Option<DialogDef> {
        let (answers, default_index) = self.answers();
        let options = answers.into_iter().map(|(label, _)| label).collect();
        let name = std::path::Path::new(&self.file).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Some(DialogDef::new(self.prompt()).width(560.0)
            .with_control(DialogControl::InfoText {
                text: format!("{name}: {}", tr(
                    "dit terrein overlapt bestaand maaiveld in de tekening. Waar het overlapt geeft het bovenste terrein de hoogte. Een revisie vervangt de oude meting: die blijft in de tekening, op de V-lagen, en telt niet meer mee.",
                    "this terrain overlaps existing ground in the drawing. Where they overlap, the terrain on top gives the height. A revision replaces the old survey: it stays in the drawing, on the V layers, and no longer counts.",
                )),
                align_h: None,
            })
            .with_control(DialogControl::Choice { id: "plaats".into(), label: tr("Plaats", "Place").into(), options, default_index })
            .submit_label(tr("Inlezen", "Import")).cancel_label(tr("Annuleren", "Cancel")))
    }

    fn on_dialog_response(&mut self, response: DialogResponse) -> CommandStep {
        if let DialogResponse::Submitted(values) = response {
            let (answers, preselect) = self.answers();
            let index = match values.get("plaats") {
                Some(DialogValue::Choice { index, .. }) => *index,
                _ => preselect,
            };
            let Some((_, choice)) = answers.into_iter().nth(index) else { return CommandStep::Done };
            *SUBMITTED_IMPORT.lock().unwrap() = Some((self.tab, std::mem::take(&mut self.file), self.opt.clone(), choice, std::mem::take(&mut self.design)));
            return CommandStep::Dispatch("CIV_LANDXML APPLY".into());
        }
        CommandStep::Done
    }
}

struct PlaceCmd { placer: std::sync::Arc<Mutex<Option<landmeten::Placer>>> }

impl InteractiveCommand for PlaceCmd {
    fn prompt(&self) -> String {
        tr("Civiel: plaats een punt [Enter = klaar]", "Civil: place a point [Enter = done]").into()
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let placer = self.placer.clone();
        job_after_pick(tr("Punt plaatsen", "Place point"), move |_| {
            let mut guard = placer.lock().unwrap();
            if guard.is_none() {
                *guard = Some(landmeten::Placer::new(&civiel::settings())?);
            }
            guard.as_mut().unwrap().place([pt[0], pt[1]])
        });
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Done
    }
}

struct StationCmd {
    axis: as_profiel::Alignment,
    f: f64,
}

impl InteractiveCommand for StationCmd {
    fn prompt(&self) -> String {
        tr("Civiel: punt voor station en offset [Enter = klaar]", "Civil: point for station and offset [Enter = done]").into()
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let mut text = as_profiel::station_offset_text(&self.axis, [pt[0], pt[1]], self.f);
        if self.axis.equations.of_another_line {
            text.push_str(&format!(". {}", civiel::stationing::not_used(&self.axis.name)));
        }
        bridge::spawn_command(move || bridge::info(&text));
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Done
    }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let (s, _) = self.axis.station_offset([pt[0], pt[1]]);
        let (foot, _) = self.axis.at(s);
        vec![PreviewWire::with_color(vec![[foot[0], foot[1], 0.0], pt], [0.95, 0.6, 0.15, 1.0])]
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    LengthProfile,
    CrossSections,
}

struct PlaceViewCmd {
    what: Place,
    size: [f64; 2],
}

impl InteractiveCommand for PlaceViewCmd {
    fn prompt(&self) -> String {
        match self.what {
            Place::LengthProfile => tr("Civiel: linkeronderhoek van het lengteprofiel", "Civil: bottom left corner of the long section").into(),
            Place::CrossSections => tr("Civiel: linkerbovenhoek van de dwarsprofielen", "Civil: top left corner of the cross sections").into(),
        }
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let (what, at) = (self.what, [pt[0], pt[1]]);
        match what {
            Place::LengthProfile => job_after_pick(tr("Lengteprofiel", "Long section"), move |p| as_profiel::length_profile(&civiel::settings(), None, Some(at), p)),
            Place::CrossSections => job_after_pick(tr("Dwarsprofielen", "Cross sections"), move |p| as_profiel::cross_sections(&civiel::settings(), None, Some(at), p)),
        }
        CommandStep::Done
    }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let [w, h] = self.size;
        let (x0, y0) = (pt[0], pt[1]);
        let y1 = if self.what == Place::LengthProfile { y0 + h } else { y0 - h };
        vec![PreviewWire::with_color(vec![[x0, y0, 0.0], [x0 + w, y0, 0.0], [x0 + w, y1, 0.0], [x0, y1, 0.0], [x0, y0, 0.0]], [0.4, 0.8, 1.0, 1.0])]
    }
}

struct SlopeSideCmd {
    line: Vec<[f64; 3]>,
    handle: ocs_plugin_api::host::codec::Handle,
}

impl InteractiveCommand for SlopeSideCmd {
    fn prompt(&self) -> String {
        tr("Grondwerk: klik aan de kant waar het talud komt", "Grading: click the side the slope goes to").into()
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let mut best = (f64::MAX, 1.0);
        for w in self.line.windows(2) {
            let (a, b) = (w[0], w[1]);
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let l2 = (dx * dx + dy * dy).max(1e-24);
            let t = (((pt[0] - a[0]) * dx + (pt[1] - a[1]) * dy) / l2).clamp(0.0, 1.0);
            let d = (a[0] + dx * t - pt[0]).hypot(a[1] + dy * t - pt[1]);
            if d < best.0 {
                best = (d, if dx * (pt[1] - a[1]) - dy * (pt[0] - a[0]) > 0.0 { -1.0 } else { 1.0 });
            }
        }
        let (side, h) = (best.1, self.handle);
        job_after_pick(tr("Talud", "Slope"), move |p| {
            let o = grading::design_options(&civiel::settings(), false);
            let args = Args::of(&[("ZIJDE", if side > 0.0 { "RECHTS" } else { "LINKS" }.into())]);
            draw_slope(o, grading::Source::Handle(h), args, p)
        });
        CommandStep::Done
    }
}

struct WaterLevelCmd;

impl InteractiveCommand for WaterLevelCmd {
    fn prompt(&self) -> String {
        tr("Waterpeil: typ het peil in m NAP, bijv. 2,5", "Water level: type the level in m NAP, e.g. 2.5").into()
    }
    fn input_kind(&self) -> InteractiveInputKind {
        InteractiveInputKind::SingleToken
    }
    fn on_point(&mut self, _: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_text_input(&mut self, text: &str) -> CommandStep {
        match text.trim().replace(',', ".").parse::<f64>() {
            Ok(level) if level.is_finite() => CommandStep::Dispatch(format!("CIV_WATER_LEVEL PEIL={level}")),
            _ => {
                bridge::push_error(tr(&format!("'{text}' is geen getal"), &format!("'{text}' is not a number")));
                CommandStep::NeedPoint
            }
        }
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Cancel
    }
}

#[derive(Clone, Copy)]
enum Meeting {
    Junction,
    Roundabout,
}

struct PickRoads {
    meeting: Meeting,
    picked: Vec<String>,
}

impl PickRoads {
    const FEWEST_ARMS: usize = 2;

    fn line(&self) -> Option<String> {
        match (self.meeting, self.picked.as_slice()) {
            (Meeting::Junction, [main, side]) => Some(format!("CIV_JUNCTION HOOFD={main} ZIJ={side}")),
            (Meeting::Roundabout, arms) if arms.len() >= Self::FEWEST_ARMS => Some(format!("CIV_ROUNDABOUT ASSEN={}", arms.join(";"))),
            _ => None,
        }
    }
}

impl InteractiveCommand for PickRoads {
    fn prompt(&self) -> String {
        match (self.meeting, self.picked.len()) {
            (Meeting::Junction, 0) => tr("Kruispunt: wijs de as van de hoofdweg aan", "Junction: pick the axis of the main road"),
            (Meeting::Junction, _) => tr("Kruispunt: wijs de as van de zijweg aan", "Junction: pick the axis of the side road"),
            (Meeting::Roundabout, 0) => tr("Rotonde: wijs de as van de eerste weg aan", "Roundabout: pick the axis of the first road"),
            (Meeting::Roundabout, 1) => tr("Rotonde: wijs de as aan die de eerste kruist", "Roundabout: pick the axis that crosses the first one"),
            (Meeting::Roundabout, _) => tr("Rotonde: wijs nog een as aan [Enter = klaar]", "Roundabout: pick another axis [Enter = done]"),
        }
        .into()
    }
    fn needs_object_pick(&self) -> bool {
        true
    }
    fn on_point(&mut self, _: [f64; 3]) -> CommandStep {
        CommandStep::NeedPoint
    }
    fn on_object_pick(&mut self, handle: ocs_plugin_api::host::codec::Handle, _: [f64; 3]) -> CommandStep {
        let road = bridge::partial_document(&[handle], 1).and_then(|doc| as_profiel::axis(&doc, Some(handle)));
        let picked = match road {
            Ok((_, axis, _)) => api::handle_text(axis),
            Err(why) => {
                bridge::push_error(&why);
                return CommandStep::NeedPoint;
            }
        };
        if self.picked.contains(&picked) {
            bridge::push_error(tr("die as is al gekozen", "that axis is already chosen"));
            return CommandStep::NeedPoint;
        }
        self.picked.push(picked);
        match (self.meeting, self.line()) {
            (Meeting::Junction, Some(line)) => CommandStep::Dispatch(line),
            _ => CommandStep::NeedPoint,
        }
    }
    fn on_enter(&mut self) -> CommandStep {
        self.line().map_or(CommandStep::Cancel, CommandStep::Dispatch)
    }
}

struct HeightPointCmd {
    handle: ocs_plugin_api::host::codec::Handle,
}

impl InteractiveCommand for HeightPointCmd {
    fn prompt(&self) -> String {
        tr("Grondwerk: klik een hoogtepunt op de kantlijn [Enter = klaar]", "Grading: click a height point on the feature line [Enter = done]").into()
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let h = self.handle;
        job_after_pick(tr("Hoogtepunt", "Height point"), move |_| {
            let o = civiel::settings();
            let at = civiel::Ctx::new(&o)?.from_drawing([pt[0], pt[1]]);
            grading::edit_feature(&o, Some(h), grading::EditArgs::Insert { at, z: None })
        });
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Done
    }
}

struct DropCmd {
    cell: f64,
    drops: std::sync::Arc<Mutex<Option<civiel::hydrologie::DropSession>>>,
}

impl InteractiveCommand for DropCmd {
    fn prompt(&self) -> String {
        open_infra::lang::tr("Civiel: startpunt van de waterdruppel [Enter = klaar]", "Civil: start of the water drop [Enter = done]").into()
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let cell = self.cell;
        let drops = self.drops.clone();
        job_after_pick(tr("Waterdruppel", "Water drop"), move |p| {
            let mut guard = drops.lock().unwrap();
            if guard.is_none() {
                *guard = Some(civiel::hydrologie::DropSession::new(&civiel::settings(), cell, p)?);
            }
            guard.as_mut().unwrap().run(&[[pt[0], pt[1]]])
        });
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        CommandStep::Done
    }
}

const DEFAULT_CUT: f64 = 2.0;
const DEFAULT_FILL: f64 = 3.0;

fn grading_source(args: &Args, key: &str) -> Result<grading::Source, String> {
    if let Some(h) = args.handle(key)?.or(args.handle("LIJN")?) {
        return Ok(grading::Source::Handle(h));
    }
    if let Some(p) = args.str("PUNTEN") {
        let pts = p
            .split(';')
            .filter(|t| !t.trim().is_empty())
            .map(|t| {
                let c: Result<Vec<f64>, String> = t.split(',').map(grading::number).collect();
                match c {
                    Ok(c) if c.len() == 2 || c.len() == 3 => Ok(c),
                    _ => Err(format!("PUNTEN: {} '{t}'", tr("verwacht x,y of x,y,z, kreeg", "expected x,y or x,y,z, got"))),
                }
            })
            .collect::<Result<Vec<_>, String>>()?;
        return Ok(grading::Source::Points(pts));
    }
    Ok(grading::Source::Selection)
}

fn yes(v: Option<&str>) -> Option<bool> {
    v.map(|v| matches!(v.to_ascii_lowercase().as_str(), "ja" | "yes" | "1" | "true" | "aan" | "on"))
}

fn draw_feature(mut o: civiel::CivielOptions, source: grading::Source, given: Args, scripted: bool, progress: &dyn Fn(String)) -> Result<String, String> {
    let input = grading::prepare(&mut o, source, given, grading::LineUse::Feature)?;
    let args = &input.args;
    let surface = match args.str("OPPERVLAK").or(args.str("HOOGTE")).map(|s| s.to_ascii_uppercase()) {
        Some(s) if s == "N" || s == "ONTWERP" => 'N',
        _ => 'B',
    };
    let heights = if let Some(start) = args.f64("START")? {
        grading::Heights::Grades { start, grades: args.list("HELLING")?.unwrap_or_default() }
    } else if let Some(p) = args.str("PEILEN") {
        grading::Heights::Levels(p.to_string())
    } else if matches!(args.str("HOOGTE").map(|s| s.to_ascii_uppercase()).as_deref(), Some("EIGEN" | "LIJN" | "OWN")) {
        grading::Heights::Own
    } else {
        grading::Heights::Surface(surface)
    };
    let step = match args.str("TUSSENPUNTEN") {
        Some(v) if grading::number(v).is_ok() => grading::number(v)?,
        v => if yes(v).unwrap_or(!scripted) { o.step } else { 0.0 },
    };
    let req = grading::FeatureRequest { heights, step };
    grading::feature_line(&o, input, req, progress)
}

fn draw_plateau(mut o: civiel::CivielOptions, source: grading::Source, given: Args, default_level: Option<f64>, progress: &dyn Fn(String)) -> Result<String, String> {
    let input = grading::prepare(&mut o, source, given, grading::LineUse::Plateau)?;
    let args = &input.args;
    let ratio = |k: &str| args.str(k).map(grading::parse_ratio).transpose();
    let fall = grading::plateau_fall(args)?;
    let both = ratio("TALUD")?;
    let req = grading::PlateauRequest {
        level: args.f64("PEIL")?,
        default_level,
        fall,
        reference: args.points("PEILPUNT")?.and_then(|p| p.first().copied()),
        cut: ratio("TALUD_AF")?.or(both).unwrap_or(DEFAULT_CUT),
        fill: ratio("TALUD_OP")?.or(both).unwrap_or(DEFAULT_FILL),
        reach: args.f64("REIKWIJDTE")?.unwrap_or(50.0).max(1.0),
        step: args.f64("STAP")?.unwrap_or(1.0).max(0.05),
        join: yes(args.str("SAMENVOEGEN")).unwrap_or(true),
    };
    grading::plateau(&o, input, req, progress)
}

fn draw_slope(mut o: civiel::CivielOptions, source: grading::Source, given: Args, progress: &dyn Fn(String)) -> Result<String, String> {
    let input = grading::prepare(&mut o, source, given, grading::LineUse::Slope)?;
    let args = &input.args;
    let ratio = |k: &str| args.str(k).map(grading::parse_ratio).transpose();
    let side = args.str("ZIJDE").map(grading::slope_side).transpose()?.unwrap_or(1.0);
    let n = ratio("TALUD")?;
    let width = args.f64("BREEDTE")?.or(args.f64("AFSTAND")?);
    let to = match args.str("NAAR").map(|s| s.to_ascii_uppercase()) {
        Some(s) if s == "AFSTAND" || s == "BREEDTE" || (s.is_empty() && width.is_some()) => grading::SlopeTo::Width {
            width: width.ok_or("NAAR=AFSTAND: BREEDTE=<m>")?,
            n: n.unwrap_or(DEFAULT_FILL),
            up: matches!(args.str("RICHTING").map(|s| s.to_ascii_uppercase()).as_deref(), Some("OP" | "UP")),
        },
        Some(s) if s == "PEIL" => grading::SlopeTo::Level { z: args.f64("PEIL")?.ok_or("NAAR=PEIL: PEIL=<m>")?, n: n.unwrap_or(DEFAULT_FILL) },
        None if width.is_some() => grading::SlopeTo::Width { width: width.unwrap(), n: n.unwrap_or(DEFAULT_FILL), up: matches!(args.str("RICHTING").map(|s| s.to_ascii_uppercase()).as_deref(), Some("OP" | "UP")) },
        None | Some(_) => grading::SlopeTo::Ground {
            cut: ratio("TALUD_AF")?.or(n).unwrap_or(DEFAULT_CUT),
            fill: ratio("TALUD_OP")?.or(n).unwrap_or(DEFAULT_FILL),
            reach: args.f64("REIKWIJDTE")?.unwrap_or(50.0).max(1.0),
        },
    };
    let req = grading::SlopeRequest {
        side,
        to,
        level: args.f64("RANDPEIL")?,
        step: args.f64("STAP")?.unwrap_or(1.0).max(0.05),
        join: yes(args.str("SAMENVOEGEN")).unwrap_or(true),
    };
    grading::slope(&o, input, req, progress)
}

fn run_grading(host: &mut dyn HostApi, verb: &str, args: &Args, id: Option<api::Reply>) -> Result<bool, String> {
    let scripted = !args.is_empty() || id.is_some();
    let base = civiel::settings();
    let keep_status = args.str("STATUS").is_some();
    match verb {
        "CIV_FEATURE_LINE" => {
            let o = grading::design_options(&args.apply(&base, &["LIJN", "PUNTEN", "HOOGTE", "OPPERVLAK", "START", "HELLING", "PEILEN", "TUSSENPUNTEN", "NAAM", "GESLOTEN"])?, keep_status);
            let source = grading_source(args, "LIJN")?;
            let args = args.clone();
            job(host, tr("Kantlijn", "Feature line"), id, move |p| draw_feature(o, source, args, scripted, p));
        }
        "CIV_FEATURE_LINE_LEVEL" | "CIV_FEATURE_LINE_RAISE" | "CIV_FEATURE_LINE_POINT" | "CIV_FEATURE_LINE_GRADE" => {
            let o = args.apply(&base, &["KANTLIJN", "LIJN", "PUNT", "BIJ", "Z", "DZ", "VAN", "TOT", "HELLING"])?;
            let h = args.handle("KANTLIJN")?.or(args.handle("LIJN")?);
            let at = args.points("BIJ")?.and_then(|p| p.first().copied());
            let z = args.f64("Z")?.or(args.f64("PEIL")?);
            let edit = match verb {
                "CIV_FEATURE_LINE_LEVEL" => grading::EditArgs::Level { corner: args.f64("PUNT")?.map(|v| v as usize), near: at, z: z.ok_or("CIV_FEATURE_LINE_LEVEL KANTLIJN=<handle> PUNT=<n> | BIJ=x,y Z=<m>")? },
                "CIV_FEATURE_LINE_RAISE" => grading::EditArgs::Raise(args.f64("DZ")?.ok_or(tr("CIV_FEATURE_LINE_RAISE KANTLIJN=<handle> DZ=<m> (< 0 omlaag)", "CIV_FEATURE_LINE_RAISE KANTLIJN=<handle> DZ=<m> (< 0 down)"))?),
                "CIV_FEATURE_LINE_POINT" => match at {
                    Some(at) => grading::EditArgs::Insert { at, z },
                    None => {
                        let sel = host.selection();
                        let Some(handle) = h.or(sel.first().copied().filter(|_| sel.len() == 1)) else {
                            return Err(tr("selecteer eerst één kantlijn, of geef KANTLIJN=<handle> BIJ=x,y [Z=]", "select one feature line first, or give KANTLIJN=<handle> BIJ=x,y [Z=]").into());
                        };
                        bridge::start_interactive(host, Box::new(HeightPointCmd { handle }));
                        return Ok(true);
                    }
                },
                _ => grading::EditArgs::Grade {
                    from: args.f64("VAN")?.ok_or("CIV_FEATURE_LINE_GRADE KANTLIJN=<handle> VAN=<n> TOT=<n> [HELLING=%]")? as usize,
                    to: args.f64("TOT")?.ok_or("CIV_FEATURE_LINE_GRADE KANTLIJN=<handle> VAN=<n> TOT=<n> [HELLING=%]")? as usize,
                    grade: args.f64("HELLING")?,
                },
            };
            job(host, tr("Kantlijn bewerken", "Edit feature line"), id, move |_| grading::edit_feature(&o, h, edit));
        }
        "CIV_PLATEAU" => {
            let o = grading::design_options(&args.apply(&base, &["LIJN", "PUNTEN", "AFSCHOT", "RICHTING", "PEILPUNT", "TALUD", "TALUD_AF", "TALUD_OP", "REIKWIJDTE", "NAAM", "SAMENVOEGEN"])?, keep_status);
            let source = grading_source(args, "LIJN")?;
            let args = args.clone();
            job(host, tr("Plateau", "Plateau"), id, move |p| draw_plateau(o, source, args, (!scripted).then_some(base.level), p));
        }
        "CIV_SLOPE" => {
            let o = grading::design_options(&args.apply(&base, &["LIJN", "PUNTEN", "ZIJDE", "WISSEL", "NAAR", "TALUD", "TALUD_AF", "TALUD_OP", "BREEDTE", "RICHTING", "RANDPEIL", "REIKWIJDTE", "NAAM", "SAMENVOEGEN"])?, keep_status);
            let source = grading_source(args, "LIJN")?;
            if !scripted {
                let sel = host.selection();
                let e = (sel.len() == 1).then(|| bridge::entities(&sel).ok()).flatten().and_then(|v| v.into_iter().next().flatten());
                let Some(line) = e.as_ref().and_then(grading::line_of) else {
                    return Err(tr("selecteer eerst één lijn of kantlijn voor het talud", "select one line or feature line for the slope first").into());
                };
                bridge::start_interactive(host, Box::new(SlopeSideCmd { line: line.pts, handle: sel[0] }));
                return Ok(true);
            }
            let args = args.clone();
            job(host, tr("Talud", "Slope"), id, move |p| draw_slope(o, source, args, p));
        }
        "CIV_VOLUME_TIN" | "CIV_VOLUME" if verb == "CIV_VOLUME_TIN" || args.str("BASIS").is_some_and(|b| b.eq_ignore_ascii_case("TIN")) => {
            let o = args.apply(&base, &["BASIS", "ONTWERP", "GROND", "LOSFACTOR", "VERDICHTING", "VERGELIJK", "KAART"])?;
            let design = match args.str("ONTWERP").map(|s| s.to_ascii_uppercase()) {
                Some(s) if s == "PEIL" => grading::DesignPick::Level,
                Some(s) if s == "BOUWRIJP" || s == "GRADING" => grading::DesignPick::Bouwrijp,
                _ if args.str("PEIL").is_some() => grading::DesignPick::Level,
                _ => grading::DesignPick::Auto,
            };
            let req = grading::VolumeRequest {
                design,
                ground: args.handle("GROND")?,
                loose: args.f64("LOSFACTOR")?.unwrap_or(1.0).max(0.01),
                compaction: args.f64("VERDICHTING")?.unwrap_or(1.0).max(0.01),
                bands: if yes(args.str("KAART")) == Some(false) { 0 } else { o.bands.max(2) },
                compare: yes(args.str("VERGELIJK")).unwrap_or(false),
            };
            job(host, tr("Grondverzet TIN", "Volume TIN"), id, move |p| grading::volume_tin(&o, req, p));
        }
        "CIV_MASS_HAUL" => {
            let o = args.apply(&base, &["AS", "BRON", "CSV", "FACTOR", "HERGEBRUIK", "VRIJ", "BREEDTE", "PLAATS"])?;
            let from = match (args.str("CSV"), args.str("BRON").map(|s| s.to_ascii_uppercase())) {
                (Some(p), _) => massa::VolumeSource::Csv(p.into()),
                (None, Some(b)) if b == "CORRIDOR" => massa::VolumeSource::Corridor,
                (None, Some(b)) if b == "TIN" => massa::VolumeSource::Tin,
                (None, None) => massa::VolumeSource::Auto,
                (None, Some(b)) if b == "AUTO" => massa::VolumeSource::Auto,
                (None, Some(_)) => return Err(tr("BRON: AUTO, CORRIDOR of TIN (of CSV=<pad>)", "BRON: AUTO, CORRIDOR or TIN (or CSV=<path>)").into()),
            };
            let at = match args.points("PLAATS")? {
                Some(p) if !p.is_empty() => Some(civiel::Ctx::new(&base)?.to_drawing(p[0])),
                _ => None,
            };
            let req = massa::Request {
                axis: args.handle("AS")?,
                from,
                factor: args.f64("FACTOR")?.unwrap_or(1.0).max(0.0),
                reuse: (args.f64("HERGEBRUIK")?.unwrap_or(100.0) / 100.0).clamp(0.0, 1.0),
                free: args.f64("VRIJ")?.unwrap_or(0.0).max(0.0),
                every: o.corridor_every,
                reach: args.f64("BREEDTE")?.unwrap_or(100.0).max(1.0),
                at,
            };
            job(host, tr("Grondbalans", "Mass haul"), id, move |p| massa::mass_haul_diagram(&o, req, p));
        }
        "CIV_HELP" if args.words.first().is_some_and(|w| w.eq_ignore_ascii_case("GRADING") || w.eq_ignore_ascii_case("GRONDWERK")) => bridge::tell(host, tr(
            "[Open Infra — Grondwerk] Op dezelfde lijn herzie je de kantlijn, het plateau of het talud aan dezelfde kant. Naam en weggelaten instellingen blijven behouden. CIV_FEATURE_LINE [LIJN=|PUNTEN=x,y[,z];…] [HOOGTE=MAAIVELD|ONTWERP|EIGEN] [START= HELLING=%;%] [PEILEN=z;;z | n:z;…] [TUSSENPUNTEN=ja|<m>] [NAAM=];              CIV_FEATURE_LINE_LEVEL KANTLIJN= PUNT=|BIJ=x,y Z=; CIV_FEATURE_LINE_RAISE KANTLIJN= DZ=; CIV_FEATURE_LINE_POINT KANTLIJN= BIJ=x,y [Z=]; CIV_FEATURE_LINE_GRADE KANTLIJN= VAN= TOT= [HELLING=%];              CIV_PLATEAU [LIJN=|PUNTEN=] PEIL= [AFSCHOT=% RICHTING=N|O|Z|W|…] [PEILPUNT=x,y] [TALUD_AF=1:n] [TALUD_OP=1:n] [REIKWIJDTE=] [SAMENVOEGEN=nee];              CIV_SLOPE [LIJN=|PUNTEN=] [ZIJDE=LINKS|RECHTS] [NAAM= WISSEL=ja] [NAAR=MAAIVELD|AFSTAND|PEIL] [TALUD=1:n] [BREEDTE=] [PEIL=] [RICHTING=OP|AF] [RANDPEIL=];              CIV_VOLUME BASIS=TIN (of CIV_VOLUME_TIN) [ONTWERP=BOUWRIJP|PEIL] [GROND=<handle>] [LOSFACTOR=] [VERDICHTING=] [BANDEN=] [KAART=nee] [VERGELIJK=ja];              CIV_MASS_HAUL [AS=] [BRON=AUTO|CORRIDOR|TIN] [CSV=] [FACTOR=] [HERGEBRUIK=%] [VRIJ=m] [FREQUENTIE=] [PLAATS=x,y].",
            "[Open Infra — Grading] Reusing a line revises its feature line, plateau or slope on that side. The name and omitted settings stay the same. CIV_FEATURE_LINE [LIJN=|PUNTEN=x,y[,z];…] [HOOGTE=MAAIVELD|ONTWERP|EIGEN] [START= HELLING=%;%] [PEILEN=z;;z | n:z;…] [TUSSENPUNTEN=ja|<m>] [NAAM=];              CIV_FEATURE_LINE_LEVEL KANTLIJN= PUNT=|BIJ=x,y Z=; CIV_FEATURE_LINE_RAISE KANTLIJN= DZ=; CIV_FEATURE_LINE_POINT KANTLIJN= BIJ=x,y [Z=]; CIV_FEATURE_LINE_GRADE KANTLIJN= VAN= TOT= [HELLING=%];              CIV_PLATEAU [LIJN=|PUNTEN=] PEIL= [AFSCHOT=% RICHTING=N|E|S|W|…] [PEILPUNT=x,y] [TALUD_AF=1:n] [TALUD_OP=1:n] [REIKWIJDTE=] [SAMENVOEGEN=nee];              CIV_SLOPE [LIJN=|PUNTEN=] [ZIJDE=LINKS|RECHTS] [NAAM= WISSEL=ja] [NAAR=MAAIVELD|AFSTAND|PEIL] [TALUD=1:n] [BREEDTE=] [PEIL=] [RICHTING=OP|AF] [RANDPEIL=];              CIV_VOLUME BASIS=TIN (or CIV_VOLUME_TIN) [ONTWERP=BOUWRIJP|PEIL] [GROND=<handle>] [LOSFACTOR=] [VERDICHTING=] [BANDEN=] [KAART=nee] [VERGELIJK=ja];              CIV_MASS_HAUL [AS=] [BRON=AUTO|CORRIDOR|TIN] [CSV=] [FACTOR=] [HERGEBRUIK=%] [VRIJ=m] [FREQUENTIE=] [PLAATS=x,y].",
        )),
        _ => return Ok(false),
    }
    Ok(true)
}

struct OutletCmd {
    points: Vec<[f64; 2]>,
    req: Option<civiel::hydrologie::CatchmentRequest>,
}

impl InteractiveCommand for OutletCmd {
    fn prompt(&self) -> String {
        let (first, next) = (
            open_infra::lang::tr("Civiel: afvoerpunt (kolk, put, duiker)", "Civil: outlet (gully, manhole, culvert)"),
            open_infra::lang::tr("Civiel: volgend afvoerpunt [Enter = berekenen]", "Civil: next outlet [Enter = compute]"),
        );
        if self.points.is_empty() { first.into() } else { next.into() }
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        self.points.push([pt[0], pt[1]]);
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        let Some(mut req) = self.req.take() else { return CommandStep::Cancel };
        if self.points.is_empty() {
            return CommandStep::Cancel;
        }
        req.outlets.points = std::mem::take(&mut self.points);
        job_after_pick(tr("Stroomgebied", "Catchment"), move |p| {
            bridge::push_info(tr("Stroomgebied berekenen …", "Computing the catchment …"));
            civiel::hydrologie::catchment(&civiel::settings(), req, p)
        });
        CommandStep::Done
    }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        self.points
            .iter()
            .chain(std::iter::once(&[pt[0], pt[1]]))
            .map(|p| {
                let r = 1.0;
                let ring: Vec<[f64; 3]> = (0..=16).map(|k| {
                    let a = k as f64 / 16.0 * std::f64::consts::TAU;
                    [p[0] + r * a.cos(), p[1] + r * a.sin(), 0.0]
                }).collect();
                PreviewWire::with_color(ring, [0.4, 0.8, 1.0, 1.0])
            })
            .collect()
    }
}

fn catchment_request(args: &Args, ponds_only: bool) -> Result<civiel::hydrologie::CatchmentRequest, String> {
    let yes = |k: &str, default: bool| match args.str(k).map(|v| v.to_ascii_lowercase()) {
        None => Ok(default),
        Some(v) if matches!(v.as_str(), "ja" | "1" | "true" | "aan") => Ok(true),
        Some(v) if matches!(v.as_str(), "nee" | "0" | "false" | "uit") => Ok(false),
        Some(_) => Err(format!("{k}: {}", open_infra::lang::tr("ja of nee", "ja (yes) or nee (no)"))),
    };
    let points = match args.points("PUNTEN")? {
        Some(p) => p.into_iter().map(to_drawing).collect::<Result<Vec<_>, _>>()?,
        None => Vec::new(),
    };
    let layers = args.str("LAAG").map(|l| l.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
    Ok(civiel::hydrologie::CatchmentRequest {
        source: args.str("BRON").map(str::to_string),
        cell: args.f64("CEL")?.unwrap_or(1.0).max(0.25),
        outlets: if ponds_only { Default::default() } else { civiel::hydrologie::Outlets { points, layers } },
        snap: args.f64("SNAP")?.unwrap_or(2.0).max(0.0),
        ponds: ponds_only || yes("PLASSEN", true)?,
        min_depth: args.f64("MINDIEPTE")?.unwrap_or(0.05).max(0.0),
        min_area: args.f64("MINOPP")?.unwrap_or(2.0).max(0.0),
    })
}

fn riool_tools() -> Vec<RibbonItem> {
    use open_infra::lang::tr;
    let mut items = vec![
        ("CIV_SEWER_PROFILE", tr("Lengteprofiel", "Length profile"), I_RIOOL_PROFIEL),
        ("CIV_SEWER_CHECK", tr("Toetsen", "Check"), I_RIOOL_TOETS),
        ("CIV_SEWER_UPDATE", tr("Bijwerken", "Update"), I_RIOOL_BIJWERKEN),
        ("CIV_SEWER_EXPORT", tr("Exporteren", "Export"), I_RIOOL_EXPORT),
    ];
    if open_infra::lang::dutch() {
        items.push(("CIV_SEWER_GWSW", tr("GWSW overnemen", "Take over GWSW"), I_RIOOL_GWSW));
    }
    let mut tools = vec![
        large("CIV_RIOOL", tr("Riool ontwerpen", "Design sewer"), I_RIOOL),
        RibbonItem::LabeledDropdown { id: "CIV_MENU_RIOOL", label: tr("Riool", "Sewer"), icon: I_RIOOL_TOETS, items, default: "CIV_SEWER_CHECK" },
    ];
    if open_infra::lang::dutch() {
        tools.push(file_tool("CIV_RIOOL_IMPORT", tr("GWSW-bestand", "GWSW file"), I_RIOOL_GWSW, false));
    }
    tools
}

struct RioolCmd {
    pts: Vec<[f64; 2]>,
    design: riool::Ontwerp,
    opt: civiel::CivielOptions,
}

impl InteractiveCommand for RioolCmd {
    fn prompt(&self) -> String {
        use open_infra::lang::tr;
        if self.pts.is_empty() {
            tr("Riolering: eerste put (bovenstrooms)", "Sewers: first manhole (upstream)").into()
        } else {
            format!("{} {} [{}]", tr("Riolering: put", "Sewers: manhole"), self.pts.len() + 1, tr("Enter = klaar", "Enter = done"))
        }
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        match riool::next_manhole(&self.opt, &self.pts, [pt[0], pt[1]]) {
            Ok(()) => self.pts.push([pt[0], pt[1]]),
            Err(why) => bridge::push_error(&format!("{}: {why}", open_infra::lang::tr("Riolering", "Sewers"))),
        }
        CommandStep::NeedPoint
    }
    fn on_enter(&mut self) -> CommandStep {
        if self.pts.len() >= 2 {
            let (pts, design, opt) = (std::mem::take(&mut self.pts), self.design.clone(), self.opt.clone());
            let label = open_infra::lang::tr("Riool ontwerpen", "Design sewer");
            job_after_pick(label, move |p| {
                bridge::push_info(&format!("{label} …"));
                bridge::as_one_step(label, || riool::ontwerp(&opt, riool::Invoer::Punten(pts), design, p))
            });
        }
        CommandStep::Done
    }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        if self.pts.is_empty() {
            return Vec::new();
        }
        let mut line: Vec<[f64; 3]> = self.pts.iter().map(|p| [p[0], p[1], 0.0]).collect();
        line.push(pt);
        vec![PreviewWire::with_color(line, [0.75, 0.35, 0.85, 1.0])]
    }
}

fn criteria_choice(args: &Args) -> Result<Option<civiel::ontwerpcriteria::Choice>, String> {
    match (args.str("RICHTLIJN"), args.str("CATEGORIE"), args.f64("V")?) {
        (None, None, None) => Ok(None),
        (Some(g), Some(c), Some(v)) => Ok(Some(civiel::ontwerpcriteria::Choice { guideline: g.to_ascii_lowercase(), category: c.to_ascii_lowercase(), v })),
        _ => Err(tr("geef RICHTLIJN=, CATEGORIE= en V= samen (CIV_DESIGN_CRITERIA toont ze)", "give RICHTLIJN=, CATEGORIE= and V= together (CIV_DESIGN_CRITERIA lists them)").into()),
    }
}

fn layout_input(args: &Args, unit: f64) -> Result<as_profiel::AxisInput, String> {
    let corners = args.points("PI")?.map(|pis| pis.into_iter().map(to_drawing).collect::<Result<Vec<[f64; 2]>, _>>()).transpose()?;
    let radii: Vec<f64> = args.list("R")?.unwrap_or_default().into_iter().map(|r| r * unit).collect();
    let transitions = match (args.list("LS")?, args.list("A")?) {
        (None, None) => Vec::new(),
        (Some(_), Some(_)) => return Err(tr("geef per boog LS= (lengte overgangsboog) óf A= (clothoïdeparameter), niet beide", "give LS= (transition length) or A= (clothoid parameter) per curve, not both").into()),
        (Some(ls), None) => ls.into_iter().map(|l| as_profiel::Transition::Length(l * unit)).collect(),
        (None, Some(a)) => a.into_iter().map(|a| as_profiel::Transition::Parameter(a * unit)).collect(),
    };
    Ok(as_profiel::AxisInput { line: args.handle("AS")?, corners, radii, transitions })
}

struct TurnoutCmd {
    axis: as_profiel::Alignment,
    handle: ocs_plugin_api::host::codec::Handle,
    f: f64,
}

impl InteractiveCommand for TurnoutCmd {
    fn prompt(&self) -> String {
        tr("Civiel: klik het wisselbegin, aan de kant van het afbuigende spoor (wissel 1:9)", "Civil: click the turnout start, on the side of the diverging track (turnout 1:9)").into()
    }
    fn on_point(&mut self, pt: [f64; 3]) -> CommandStep {
        let (s, off) = self.axis.station_offset([pt[0], pt[1]]);
        let (h, st) = (self.handle, Spot::FromStart(s / self.f));
        job_after_pick(tr("Wissel", "Turnout"), move |_| civiel::spoor::turnout(&civiel::settings(), Some(h), st, "1:9", off < 0.0, true, 50.0, None));
        CommandStep::Done
    }
    fn on_cursor_move(&mut self, pt: [f64; 3]) -> Vec<PreviewWire> {
        let (s, _) = self.axis.station_offset([pt[0], pt[1]]);
        let (foot, _) = self.axis.at(s);
        vec![PreviewWire::with_color(vec![[foot[0], foot[1], 0.0], pt], [0.95, 0.6, 0.15, 1.0])]
    }
}

fn open_settings(host: &mut dyn HostApi) {
    if let Err(e) = ui::open(ui::Tab::Civiel) {
        bridge::warn(host, &format!("[Open Infra] {e}"));
    }
}

struct OpenInfraCiviel;

impl BuiltinPlugin for OpenInfraCiviel {
    fn manifest(&self) -> &'static PluginManifest {
        &MANIFEST
    }

    fn ribbon(&self) -> Box<dyn CadModule> {
        ui::set_product(ui::Product::Civiel);
        Box::new(CivielModule)
    }

    fn declarations(&self) -> Option<&'static str> {
        Some(open_infra::building_data::declaration())
    }

    fn on_notification(&mut self, _command_id: Option<u64>, notification: ocs_plugin_api::host::HostNotification) {
        bridge::handle_document_notification(&notification);
    }

    fn on_notification_with_host(&mut self, host: &mut dyn HostApi, _command_id: Option<u64>, notification: ocs_plugin_api::host::HostNotification) {
        bridge::follow(host, &notification, bridge::handle_document_notification);
    }

    fn on_load(&mut self, host: &mut dyn HostApi) {
        if let Err(e) = open_infra::agent::Mode::from_env() {
            bridge::warn(host, &format!("[Open Infra] {e}"));
        }
    }

    fn tools(&self) -> Vec<ocs_plugin_api::host::PluginTool> {
        open_infra::agent::tools("CIV_")
    }

    fn call_tool(&mut self, host: &mut dyn HostApi, name: &str, arguments: &str) -> Result<String, String> {
        open_infra::agent::call("CIV_", name, arguments, &mut |line, call| {
            bridge::with_call_writes(call.writes, || dispatch_line(host, line, Some(call)));
        })
    }

    fn dispatch(&self, host: &mut dyn HostApi, cmd: &str) -> bool {
        dispatch_line(host, cmd, None)
    }
}

fn dispatch_line(host: &mut dyn HostApi, cmd: &str, call: Option<&open_infra::agent::Call>) -> bool {
    let cmd = open_infra::commands::normalise(cmd);
    if !cmd.starts_with("CIV_") {
        return false;
    }
    ui::set_product(ui::Product::Civiel);
    bridge::attach(host);
    let args = Args::of_a_line(&cmd);
    let id = match call {
        Some(c) => Some(api::Reply::Job(c.job.clone())),
        None => args.id().map(api::Reply::Script),
    };
    if let Err(e) = run(host, &cmd, &args, id.clone()) {
        refuse(host, id, cmd.split_whitespace().next().unwrap_or_default(), e);
    }
    true
}

fn bag_style(args: &Args) -> Result<civiel::model3d::BagStyle, String> {
    use civiel::model3d::BagStyle;
    match args.str("STIJL") {
        Some(s) => BagStyle::parse(s).ok_or_else(|| tr("STIJL: mooi, maquette, realistisch of nlcs", "STIJL: mooi, maquette, realistisch or nlcs").to_string()),
        None => Ok(match args.str("KLEUR") {
            None => BagStyle::Mooi,
            Some(_) => if realistic(args)? { BagStyle::Realistisch } else { BagStyle::Nlcs },
        }),
    }
}

fn realistic(args: &Args) -> Result<bool, String> {
    match args.str("KLEUR").map(|s| s.to_ascii_lowercase()) {
        None => Ok(true),
        Some(k) if k.starts_with("real") || k == "foto" || k == "natuurlijk" => Ok(true),
        Some(k) if k == "nlcs" || k == "laag" => Ok(false),
        Some(_) => Err(tr("KLEUR: realistisch of nlcs", "KLEUR: realistisch or nlcs").into()),
    }
}

fn civiel_lod(l: &str) -> Result<open_infra::gis::bag3d::Lod, String> {
    open_infra::gis::bag3d::Lod::parse(l).ok_or_else(|| "LOD: 1.2, 1.3 of 2.2".to_string())
}

fn to_drawing(p: [f64; 2]) -> Result<[f64; 2], String> {
    Ok(civiel::Ctx::new(&civiel::settings())?.to_drawing(p))
}

fn place_arg(args: &Args) -> Result<Option<[f64; 2]>, String> {
    match args.points("PLAATS")? {
        Some(p) if !p.is_empty() => Ok(Some(to_drawing(p[0])?)),
        _ => Ok(None),
    }
}

fn corridor_request(o: &civiel::CivielOptions, args: &Args, redraw: corridor::Redraw) -> Result<corridor::Request, String> {
    let assembly = args.str("PROFIELTYPE").unwrap_or(&o.assembly);
    let found = corridor::type_for(o, args, assembly, &redraw)?;
    Ok(corridor::Request {
        axis: args.handle("AS")?,
        assembly: found.assembly.clone().with_args(args)?,
        found,
        grade: match (args.f64("NIVEAU")?, args.f64("BOVEN")?) {
            (Some(z), _) => Some(corridor::Grade::Level(z)),
            (None, Some(dz)) => Some(corridor::Grade::AboveGround(dz)),
            _ => None,
        },
        every: o.corridor_every,
        views: match args.str("DWARSPROFIELEN") {
            Some(v) if v.contains(',') => place_arg(&Args::parse(&format!("PLAATS={v}")))?,
            Some(v) if matches!(v.to_ascii_lowercase().as_str(), "ja" | "yes" | "1" | "true") => Some([f64::NAN, f64::NAN]),
            None if o.corridor_views => Some([f64::NAN, f64::NAN]),
            _ => None,
        },
        from: args.station("VAN")?,
        to: args.station("TOT")?,
        targets: named_handles(args, "DOELEN")?,
        natural: realistic(args)?,
        drawn_with: corridor::drawn_with(args, assembly),
        redraw,
    })
}

fn named_handles(args: &Args, key: &str) -> Result<Vec<(String, ocs_plugin_api::host::codec::Handle)>, String> {
    let Some(v) = args.str(key) else { return Ok(Vec::new()) };
    v.split(';')
        .filter(|t| !t.trim().is_empty())
        .map(|t| {
            let (n, h) = t.split_once(':').ok_or_else(|| format!("{key}: {} '{t}'", open_infra::lang::tr("verwacht naam:handle, kreeg", "expected name:handle, got")))?;
            Ok((n.trim().to_lowercase(), api::parse_handle(h)?))
        })
        .collect()
}

fn run(host: &mut dyn HostApi, cmd: &str, args: &Args, id: Option<api::Reply>) -> Result<(), String> {
    bridge::require_work_folder()?;
    let verb = cmd.split_whitespace().next().unwrap_or_default();
    let unit = bridge::target().map(|t| t.unit_factor).unwrap_or(1.0);
    let scripted = !args.is_empty() || id.is_some();
    let base = civiel::settings();
    let opt = |own: &[&str]| args.apply(&base, own);
    let unexpected = |words: &[String]| format!("{} «{}».", tr("Onverwacht argument:", "Unexpected argument:"), words.join(" "));
    let cloud_options = |own: &[&str], source: Option<&civiel::puntenwolk::Invoer>| {
        civiel::puntenwolk::Invoer::refuse_an_unused_edition(verb, args, source)?;
        match source {
            Some(civiel::puntenwolk::Invoer::Bestand(file)) => args.file_options(&base, &file.to_string_lossy(), own),
            _ if !args.words.is_empty() => Err(unexpected(&args.words)),
            _ => opt(own),
        }
    };
    let keeping_profile_scale = |own: &[&str]| -> Result<_, String> {
        let o = opt(own)?;
        let exaggeration = args.str("OVERHOGING").map(|_| o.exaggeration);
        Ok((o, exaggeration))
    };
    let path = || args.words.iter().find(|w| !open_infra::gis::crs::is_code(w) && (!w.contains(',') || std::path::Path::new(w).exists())).cloned();
    if matches!(verb, "CIV_POINTS_IMPORT" | "CIV_SEWER_IMPORT" | "CIV_KLIC3D") && args.words.len() > 1 {
        return Err(unexpected(&args.words[1..]));
    }
    if run_grading(host, verb, args, id.clone())? {
        return Ok(());
    }
    match verb {
        "CIV_TERRAIN_ORDER" => {
            let label = tr("Terreinvolgorde", "Terrain order");
            let get = |k: &str| args.str(k).map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
            let usage = tr(
                "CIV_TERRAIN_ORDER [TERREIN=<terrein> BOVEN=<terrein> | ONDER=<terrein> | VERVANGT=<terrein>[;…]] | HERSTEL=<terrein> (een terrein: naam of handle)",
                "CIV_TERRAIN_ORDER [TERREIN=<terrain> BOVEN=<terrain> (above) | ONDER=<terrain> (under) | VERVANGT=<terrain>[;…] (replaces)] | HERSTEL=<terrain> (restore; a terrain: name or handle)",
            );
            opt(&["TERREIN", "BOVEN", "ONDER", "VERVANGT", "HERSTEL"])?;
            match (get("TERREIN"), get("BOVEN"), get("ONDER"), get("VERVANGT"), get("HERSTEL")) {
                (None, None, None, None, None) => job(host, label, id, move |_| civiel::levering::listing()),
                (None, None, None, None, Some(old)) => job(host, label, id, move |_| civiel::levering::restore(&old)),
                (Some(t), Some(o), None, None, None) => job(host, label, id, move |_| civiel::levering::reorder(&t, &o, true)),
                (Some(t), None, Some(o), None, None) => job(host, label, id, move |_| civiel::levering::reorder(&t, &o, false)),
                (Some(t), None, None, Some(old), None) => job(host, label, id, move |_| civiel::levering::revise(&t, &old)),
                _ => return Err(usage.into()),
            }
        }
        "CIV_HEIGHT_REFERENCE" => {
            if !scripted {
                let handles = host.selection();
                let selected = HeightSelection::read(&handles)?;
                let dialog = ReferenceDialog {
                    tab: host.tab_id(), handles, description: selected.description(), previous: selected.name().into(),
                };
                bridge::start_interactive(host, Box::new(dialog));
                return Ok(());
            }
            let edit = if args.words == ["APPLY"] && id.is_none() {
                SUBMITTED_REFERENCE.lock().unwrap().take().filter(|(tab, _)| *tab == host.tab_id())
                    .ok_or(tr("selecteer de meting opnieuw", "select the survey again"))?.1
            } else {
                opt(&["DATUM", "DATUM_HEX", "VAN", "VAN_HEX", "ONTGRENDEL"])?;
                ReferenceEdit {
                    handles: host.selection(),
                    previous: args.datum_name("VAN")?,
                    datum: args.datum_name("DATUM")?.ok_or("CIV_HEIGHT_REFERENCE DATUM=… [VAN=…]")?,
                    unlock: yes(args.str("ONTGRENDEL")).unwrap_or(false),
                }
            };
            job(host, tr("Hoogtereferentie", "Height reference"), id, move |_| {
                HeightSelection::update(&edit.handles, edit.previous.as_deref(), &edit.datum, edit.unlock)
            });
        }
        "CIV_POINTS_IMPORT" | "CIV_LANDXML" | "CIV_CITYGML" | "CIV_POINT_CLOUD_FILE" | "CIV_SEWER_IMPORT" if !scripted => choose_file(host, verb)?,
        "CIV_LANDXML" if args.words == ["APPLY"] && id.is_none() => {
            let (file, o, choice, design) = SUBMITTED_IMPORT.lock().unwrap().take().filter(|(tab, ..)| *tab == host.tab_id())
                .map(|(_, file, o, choice, design)| (file, o, choice, design))
                .ok_or(tr("kies het bestand opnieuw", "choose the file again"))?;
            job(host, "LandXML", id, move |p| landxml::import(std::path::Path::new(&file), &o, &choice, &design, p));
        }
        "CIV_POINTS_IMPORT" | "CIV_LANDXML" => {
            let Some(file) = path() else {
                return Err(tr(&format!("geef een bestand: {verb} <pad> (of kies via de knop in het lint)"), &format!("give a file: {verb} <path> (or choose one with the ribbon button)")).to_string());
            };
            if verb == "CIV_LANDXML" {
                let o = args.file_options(&base, &file, &["CODES", "CODETABEL", "VERVANGT", "BOVEN", "ONDER", "ONTWERP", "VRAAG"])?;
                let choice = civiel::levering::Choice::from_args(args.str("VERVANGT"), args.str("BOVEN"), args.str("ONDER"))?;
                let design: Vec<String> = args.str("ONTWERP").map(|v| v.split(';').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()).unwrap_or_default();
                let ribbon = args.str("VRAAG").is_some_and(|v| v.eq_ignore_ascii_case("JA")) && id.is_none();
                let said = ["VERVANGT", "BOVEN", "ONDER"].iter().any(|k| args.str(k).is_some());
                if ribbon && !said {
                    let candidates = landxml::revision_candidates(std::path::Path::new(&file), &o);
                    if !candidates.is_empty() {
                        let tab = host.tab_id();
                        bridge::start_interactive(host, Box::new(ImportDialog { tab, file, opt: o, design, candidates }));
                        return Ok(());
                    }
                }
                job(host, "LandXML", id, move |p| landxml::import(std::path::Path::new(&file), &o, &choice, &design, p));
            } else {
                let o = opt(&["CODES", "CODETABEL", "DATUM", "DATUM_HEX"])?;
                let reference = args.datum_name("DATUM")?.as_deref().map(civiel::heights::HeightReference::declared).transpose()?.unwrap_or_default();
                let table = args.str("CODETABEL").map(std::path::PathBuf::from);
                let codes = match args.str("CODES").map(|v| v.to_ascii_lowercase()) {
                    Some(v) if matches!(v.as_str(), "ja" | "1" | "true" | "aan") => Some(landmeten::CodeOptions { table }),
                    None if table.is_some() => Some(landmeten::CodeOptions { table }),
                    _ => None,
                };
                job(host, tr("Punten importeren", "Import points"), id, move |_| landmeten::import_referenced(std::path::Path::new(&file), &o, codes, &reference));
            }
        }
        "CIV_POINTS_EXPORT" => {
            let o = opt(&["PAD"])?;
            let file = args.str("PAD").map(std::path::PathBuf::from);
            job(host, tr("Punten exporteren", "Export points"), id, move |_| landmeten::export(&o, file));
        }
        "CIV_POINT" => {
            let coords = args.coords()?;
            if coords.is_empty() {
                bridge::start_interactive(host, Box::new(PlaceCmd { placer: Default::default() }));
                return Ok(());
            }
            let o = opt(&["NR", "CODE"])?;
            let (nr, code) = (args.str("NR").map(str::to_string), args.str("CODE").unwrap_or("").to_string());
            let pts: Vec<([f64; 2], Option<f64>)> = coords.iter().map(|c| Ok((to_drawing([c[0], c[1]])?, c.get(2).copied()))).collect::<Result<_, String>>()?;
            job(host, tr("Punten plaatsen", "Place points"), id, move |_| {
                let mut placer = landmeten::Placer::new(&o)?;
                if pts.iter().any(|(_, z)| z.is_none()) {
                    placer.prepare()?;
                }
                let mut lines = Vec::new();
                for (i, (at, z)) in pts.into_iter().enumerate() {
                    let name = nr.as_ref().map(|n| if i == 0 { n.clone() } else { format!("{n}.{i}") });
                    lines.push(placer.place_with(at, z, name, code.clone())?);
                }
                api::note("punten", lines.len());
                Ok(lines.join(" "))
            });
        }
        "CIV_TIN" => {
            let mut own = vec!["BRON", "LAAG", "ROLLEN", "CODETABEL", "VERVANGT", "BOVEN", "ONDER"];
            own.extend(civiel::puntenwolk::TinVraag::ARGS);
            own.extend(terrein::HeightOptions::KEYS);
            own.extend(["LARGE", "GROOT", "RESOLUTION", "RESOLUTIE"]);
            let resolution = if open_infra::sources::heights::any_form() { open_infra::sources::image::resolution(args)? } else { None };
            let large = open_infra::sources::image::large(args);
            let choice = civiel::levering::Choice::from_args(args.str("VERVANGT"), args.str("BOVEN"), args.str("ONDER"))?;
            let source = match args.str("BRON").map(|s| s.to_ascii_uppercase()) {
                Some(b) if open_infra::sources::heights::any_form() && !["AHN", "SELECTIE", "PUNTEN", "AUTO", "PUNTENWOLK", "WOLK"].contains(&b.as_str()) => {
                    let named = args.str("BRON").unwrap_or_default();
                    let (form, layer) = named.split_once('#').map_or((named, None), |(f, l)| (f, Some(l.to_string())));
                    let form = open_infra::sources::heights::named(form)?.ok_or_else(|| format!("BRON={named}: AHN, SELECTIE, PUNTEN, PUNTENWOLK, AUTO, {}", tr("een hoogteformulier (id of bestand) of LAAG=<laagnaam>", "a height form (id or file) or LAAG=<layer name>")))?;
                    terrein::TinSource::Form(Box::new(terrein::Heights { form, layer, area: None, of: None, resolution }))
                }
                None | Some(_) if args.str("LAAG").is_some() => terrein::TinSource::Layer(args.str("LAAG").unwrap().to_string()),
                None if args.str("BESTAND").is_some() => terrein::TinSource::Puntenwolk(civiel::puntenwolk::TinVraag::from_args(args)?),
                None => terrein::TinSource::Auto,
                Some(b) => match b.as_str() {
                    "AHN" => terrein::TinSource::Ahn,
                    "SELECTIE" => terrein::TinSource::Selection,
                    "PUNTEN" => terrein::TinSource::Points,
                    "AUTO" => terrein::TinSource::Auto,
                    "PUNTENWOLK" | "WOLK" => terrein::TinSource::Puntenwolk(civiel::puntenwolk::TinVraag::from_args(args)?),
                    _ => return Err(tr("BRON: AHN, SELECTIE, PUNTEN, PUNTENWOLK of AUTO (of LAAG=<laagnaam>)", "BRON: AHN, SELECTIE, PUNTEN, PUNTENWOLK or AUTO (or LAAG=<layer name>)").into()),
                },
            };
            let cloud = match &source {
                terrein::TinSource::Puntenwolk(cloud) => Some(&cloud.invoer),
                _ => None,
            };
            let mut o = cloud_options(&own, cloud)?;
            o.ahn_spacing = resolution.unwrap_or(o.ahn_spacing);
            let source = source.with_roles(args.str("ROLLEN"), args.str("CODETABEL"))?;
            let heights = terrein::HeightOptions::from_args(args, &source)?;
            job(host, tr("TIN maken", "Create TIN"), id, move |p| terrein::create_with_heights(&o, source, large, &choice, &heights, p));
        }
        "CIV_CONTOURS" if !scripted => terrain::contours(host, base)?,
        "CIV_POINT_CLOUD_TIN" if !scripted => terrain::open(host, base, None)?,
        "CIV_POINT_CLOUD_FILE" if id.is_none() && cmd.contains(api::CHOSEN_FILE) => {
            terrain::open(host, base, args.words.first().cloned())?;
        }
        "CIV_CONTOURS" | "CIV_ELEVATION_ANALYSIS" => {
            let o = opt(&["OPPERVLAK"])?;
            let which = match args.str("OPPERVLAK").map(|s| s.to_ascii_uppercase()) {
                None => terrein::Surface::Auto,
                Some(s) if s == "B" || s == "BESTAAND" => terrein::Surface::Status('B'),
                Some(s) if s == "N" || s == "ONTWERP" => terrein::Surface::Status('N'),
                Some(_) => return Err(tr("OPPERVLAK: B (bestaand) of N (ontwerp)", "OPPERVLAK: B (existing) or N (design)").into()),
            };
            if verb == "CIV_CONTOURS" {
                job(host, tr("Hoogtelijnen", "Contours"), id, move |p| terrein::contours(&o, which, p));
            } else {
                job(host, tr("Hoogteanalyse", "Elevation analysis"), id, move |_| civiel::hoogteanalyse::analysis(&o, which));
            }
        }
        "CIV_VOLUME" => {
            let o = opt(&["ONTWERP", "GROND"])?;
            let design = match args.str("ONTWERP").map(|s| s.to_ascii_uppercase()) {
                Some(s) if s == "PEIL" => terrein::Design::Level,
                _ if args.str("PEIL").is_some() => terrein::Design::Level,
                _ => terrein::Design::Auto,
            };
            let ground = args.handle("GROND")?;
            job(host, tr("Grondverzet", "Earthwork"), id, move |p| terrein::volume(&o, design, ground, p));
        }
        "CIV_ALIGNMENT" => {
            let o = opt(&["AS", "PI", "R", "NAAM", "BEGIN", "LS", "A"])?;
            let status = args.str("STATUS").is_some().then_some(o.nlcs.status);
            let input = layout_input(args, unit)?;
            let (name, start) = (args.str("NAAM").map(str::to_string), args.f64("BEGIN")?);
            job(host, tr("As maken", "Create alignment"), id, move |_| as_profiel::create(&o, input, name, start, status));
        }
        "CIV_ALIGNMENT_OFFSET" => {
            let o = opt(&["AS"])?;
            let h = args.handle("AS")?;
            job(host, tr("As verschuiven", "Offset alignment"), id, move |_| as_profiel::offsets(&o, h));
        }
        "CIV_DESIGN_PROFILE" => {
            let o = opt(&["AS", "PVI", "LIJN"])?;
            let (axis, line, pvi) = (args.handle("AS")?, args.handle("LIJN")?, args.heights_at_stations("PVI")?);
            job(host, tr("Ontwerpprofiel", "Design profile"), id, move |_| as_profiel::design_profile(&o, line, axis, pvi));
        }
        "CIV_STATION" if scripted => {
            let o = opt(&["AS"])?;
            let doc = civiel::Ctx::new(&o)?;
            let h = args.handle("AS")?;
            let coords = args.coords()?;
            let pts: Vec<[f64; 2]> = coords.iter().map(|c| doc.to_drawing([c[0], c[1]])).collect();
            job(host, "Station / offset", id, move |_| {
                let snap = civiel::document(&[], &h.into_iter().collect::<Vec<_>>())?;
                let (al, _, _) = as_profiel::axis(&snap, h)?;
                let f = doc.f;
                let mut rows = Vec::new();
                let mut texts = Vec::new();
                for p in pts {
                    let (s, off) = al.station_offset(p);
                    rows.push(al.stationing(f).beside(serde_json::json!({"station": al.start + s / f, "offset_m": off / f}), &[("station", s / f)]));
                    texts.push(as_profiel::station_offset_text(&al, p, f));
                }
                api::note("punten", rows);
                Ok(texts.join(" | "))
            });
        }
        "CIV_LONG_PROFILE" | "CIV_CROSS_SECTIONS" if scripted => {
            let mut own = vec!["AS", "PLAATS"];
            own.extend(civiel::puntenwolk::Grondbron::ARGS);
            let cloud = civiel::puntenwolk::Grondbron::from_args(args)?;
            let mut o = cloud_options(&own, cloud.as_ref().map(|g| &g.invoer))?;
            o.puntenwolk = cloud;
            o.grond = civiel::GivenGround::from_args(args);
            let (h, at) = (args.handle("AS")?, place_arg(args)?);
            if verb == "CIV_LONG_PROFILE" {
                job(host, tr("Lengteprofiel", "Long section"), id, move |p| as_profiel::length_profile(&o, h, at, p));
            } else {
                job(host, tr("Dwarsprofielen", "Cross sections"), id, move |p| as_profiel::cross_sections(&o, h, at, p));
            }
        }
        "CIV_STATION" | "CIV_LONG_PROFILE" | "CIV_CROSS_SECTIONS" => {
            let Some(axis) = selected_axis(host) else {
                return Err(tr("selecteer eerst één as (polylijn, lijn of boog) en kies dan de opdracht, of geef AS=<handle>", "first select one axis (polyline, line or arc) and then choose the command, or give AS=<handle>").into());
            };
            let (axis, _) = axis?;
            match verb {
                "CIV_STATION" => bridge::start_interactive(host, Box::new(StationCmd { axis, f: unit })),
                "CIV_LONG_PROFILE" => {
                    let k = base.nlcs.scale / 1000.0 * unit;
                    bridge::start_interactive(host, Box::new(PlaceViewCmd { what: Place::LengthProfile, size: [axis.length(), 80.0 * k] }));
                }
                _ => {
                    let (w, h) = as_profiel::sections_extent(&axis, &base, unit);
                    bridge::start_interactive(host, Box::new(PlaceViewCmd { what: Place::CrossSections, size: [w, h] }));
                }
            }
        }
        "CIV_CORRIDOR" => {
            let mut own = vec!["AS", "NIVEAU", "BOVEN", "DWARSPROFIELEN", "PROFIELTYPE", "VAN", "TOT", "DOELEN", "KLEUR"];
            own.extend(corridor::Assembly::ARGS);
            let o = opt(&own)?;
            let given = args.clone();
            if given.handle("AS")?.is_none() && !scripted && selected_axis(host).is_none() {
                return Err(open_infra::lang::tr("selecteer eerst de as (met ontwerpprofiel) of geef AS=<handle>", "select the alignment (with a design profile) first, or give AS=<handle>").into());
            }
            job(host, "Corridor", id, move |p| {
                let earlier = corridor::as_drawn(&o, &given)?;
                let o = earlier.args.apply(&o, &own)?;
                let drawn = corridor_request(&o, &earlier.args, earlier.redraw.clone()).and_then(|request| corridor::corridor(&o, request, p));
                drawn.map(|m| earlier.drawn(m)).map_err(|e| earlier.failed(e))
            });
        }
        "CIV_ASSEMBLIES" => {
            opt(&[])?;
            job(host, open_infra::lang::tr("Profieltypen", "Assemblies"), id, |_| civiel::profieltype::list_command());
        }
        "CIV_ASSEMBLY" => {
            let o = opt(&["NAAM", "KOPIE", "PLAATS"])?;
            let name = args.str("NAAM").map(str::to_string).or_else(|| args.words.first().cloned()).ok_or_else(|| {
                open_infra::lang::tr("geef NAAM=<profieltype> (CIV_ASSEMBLIES geeft de lijst)", "give NAAM=<assembly> (CIV_ASSEMBLIES lists them)").to_string()
            })?;
            let copy = args.str("KOPIE").map(str::to_string);
            let at = place_arg(args)?;
            job(host, open_infra::lang::tr("Profieltype", "Assembly"), id, move |_| civiel::profieltype::show(&o, &name, copy.as_deref(), at));
        }
        "CIV_JUNCTION" if !scripted && host.selection().len() < 2 => bridge::start_interactive(host, Box::new(PickRoads { meeting: Meeting::Junction, picked: Vec::new() })),
        "CIV_JUNCTION" => {
            let o = opt(&["HOOFD", "ZIJ", "R", "PROFIELTYPE", "PROFIELTYPE_HOOFD", "PROFIELTYPE_ZIJ", "NIVEAU", "NAAM", "KLEUR"])?;
            let (main, side) = match (args.handle("HOOFD")?, args.handle("ZIJ")?) {
                (Some(m), Some(s)) => (m, s),
                _ if !scripted => {
                    let sel = host.selection();
                    if sel.len() != 2 {
                        return Err(open_infra::lang::tr("selecteer de hoofdweg en de zijweg (twee assen), of geef HOOFD=<handle> ZIJ=<handle>", "select the main road and the side road (two alignments), or give HOOFD=<handle> ZIJ=<handle>").into());
                    }
                    (sel[0], sel[1])
                }
                _ => return Err(open_infra::lang::tr("geef HOOFD=<handle> en ZIJ=<handle> (de assen)", "give HOOFD=<handle> and ZIJ=<handle> (the alignments)").into()),
            };
            let both = args.str("PROFIELTYPE").map(str::to_string);
            let req = civiel::kruispunt::JunctionRequest {
                main,
                side,
                main_asm: args.str("PROFIELTYPE_HOOFD").map(str::to_string).or(both.clone()),
                side_asm: args.str("PROFIELTYPE_ZIJ").map(str::to_string).or(both),
                radii: args.list("R")?.unwrap_or_default(),
                level: args.f64("NIVEAU")?,
                name: args.str("NAAM").map(str::to_string),
                auto_order: !scripted,
                natural: realistic(args)?,
            };
            job(host, open_infra::lang::tr("Kruispunt", "Junction"), id, move |p| civiel::kruispunt::junction(&o, req, p));
        }
        "CIV_ROUNDABOUT" if !scripted && host.selection().len() < 2 => bridge::start_interactive(host, Box::new(PickRoads { meeting: Meeting::Roundabout, picked: Vec::new() })),
        "CIV_ROUNDABOUT" => {
            let o = opt(&["ASSEN", "MIDDEN", "TYPE", "D", "RIJBAAN", "OVERRIJDBAAR", "IN", "UIT", "INBREEDTE", "UITBREEDTE", "MIDDENGELEIDER", "LENGTE", "AANSLUITING", "HELLING", "PROFIELTYPE", "NIVEAU", "NAAM", "KLEUR"])?;
            let axes = match args.str("ASSEN") {
                Some(list) => list.split(';').filter(|t| !t.trim().is_empty()).map(api::parse_handle).collect::<Result<Vec<_>, _>>()?,
                None if !scripted => host.selection(),
                None => Vec::new(),
            };
            let built_up = match args.str("TYPE").map(|t| t.to_ascii_lowercase()) {
                None => true,
                Some(t) if t.starts_with("binnen") || t == "bibeko" || t == "urban" => true,
                Some(t) if t.starts_with("buiten") || t == "bubeko" || t == "rural" => false,
                Some(_) => return Err(open_infra::lang::tr("TYPE: binnen (bebouwde kom) of buiten", "TYPE: binnen (built-up area) or buiten (rural)").into()),
            };
            let mut dims = civiel::kruispunt::RoundDims::crow(built_up);
            if let Some(d) = args.f64("D")? {
                let w = dims.r_out - dims.r_in;
                dims.r_out = d / 2.0;
                dims.r_in = dims.r_out - w;
            }
            if let Some(w) = args.f64("RIJBAAN")? {
                dims.r_in = dims.r_out - w;
            }
            for (key, field) in [
                ("OVERRIJDBAAR", &mut dims.apron),
                ("IN", &mut dims.r_entry),
                ("UIT", &mut dims.r_exit),
                ("INBREEDTE", &mut dims.entry_w),
                ("UITBREEDTE", &mut dims.exit_w),
                ("MIDDENGELEIDER", &mut dims.split_w),
                ("LENGTE", &mut dims.split_l),
                ("AANSLUITING", &mut dims.taper),
            ] {
                if let Some(v) = args.f64(key)? {
                    *field = v;
                }
            }
            if let Some(h) = args.f64("HELLING")? {
                dims.slope = h / 100.0;
            }
            if dims.r_in <= dims.apron + 1.0 || dims.r_out <= dims.r_in {
                return Err(open_infra::lang::tr("de maten passen niet: D, RIJBAAN en OVERRIJDBAAR", "the dimensions do not fit: D, RIJBAAN and OVERRIJDBAAR").into());
            }
            let centre = match args.points("MIDDEN")? {
                Some(p) if !p.is_empty() => Some(to_drawing(p[0])?),
                _ => None,
            };
            let req = civiel::kruispunt::RoundaboutRequest {
                axes,
                centre,
                dims,
                asm: args.str("PROFIELTYPE").map(str::to_string),
                level: args.f64("NIVEAU")?,
                name: args.str("NAAM").map(str::to_string),
                natural: realistic(args)?,
            };
            job(host, open_infra::lang::tr("Rotonde", "Roundabout"), id, move |p| civiel::kruispunt::roundabout(&o, req, p));
        }
        "CIV_BAG3D" => {
            let o = opt(&["LOD", "MAX", "KLEUR", "STIJL", "RAMEN"])?;
            let real = bag_style(args)?;
            let windows = !matches!(args.str("RAMEN").map(|s| s.to_ascii_lowercase()).as_deref(), Some("nee" | "no" | "0" | "false" | "uit"));
            let lod = match args.str("LOD") {
                Some(l) => civiel_lod(l)?,
                None => open_infra::gis::bag3d::Lod::L22,
            };
            let max = args.f64("MAX")?.map(|m| m as usize).unwrap_or(25_000);
            let wanted = civiel::model3d::Buildings { lod, max, style: real, with_windows: windows };
            job(host, "3D BAG", id, move |p| civiel::model3d::bag3d(&o, wanted, p));
        }
        "CIV_SEE_THROUGH" => {
            let off = args.words.iter().any(|w| w.eq_ignore_ascii_case("UIT") || w.eq_ignore_ascii_case("OFF"));
            let all = args.words.iter().any(|w| w.eq_ignore_ascii_case("ALLES"));
            let pct = if off { 0.0 } else { args.f64("PCT")?.unwrap_or(70.0) };
            job(host, tr("Maaiveld doorzichtig", "See through ground"), id, move |_| civiel::model3d::see_through(pct, all));
        }
        "CIV_KLIC3D" => {
            let file = match path().map(|path| KlicFile::from(std::path::PathBuf::from(path))).map_or_else(KlicFile::of_the_drawing, Ok) {
                Err(why) if !scripted => {
                    bridge::tell(host, &format!("[Open Infra] {why}"));
                    return choose_file(host, verb);
                }
                found => found?,
            };
            let o = opt(&["VERGROOT"])?;
            let scale = args.f64("VERGROOT")?.unwrap_or(1.0).clamp(0.2, 20.0);
            job(host, "KLIC in 3D", id, move |p| civiel::model3d::klic3d(&o, &file, scale, p));
        }
        "CIV_CITYGML" => {
            let Some(file) = path() else {
                return Err(tr("geef een bestand: CIV_CITYGML <pad> [EPSG:code] [STIJL=mooi|maquette|nlcs] (of kies via de knop in het lint)", "give a file: CIV_CITYGML <path> [EPSG:code] [STIJL=mooi|maquette|nlcs] (or choose one with the ribbon button)").into());
            };
            let o = args.file_options(&base, &file, &["STIJL", "KLEUR"])?;
            let style = bag_style(args)?;
            job(host, "CityGML", id, move |p| civiel::model3d::citygml(&o, std::path::Path::new(&file), style, p));
        }
        "CIV_AERIAL_TERRAIN" => {
            let o = opt(&["FOTO"])?;
            let cell = args.f64("CEL")?;
            let foto = args.str("FOTO").map(str::to_string);
            job(host, tr("Terrein met luchtfoto", "Terrain with aerial photo"), id, move |p| civiel::model3d::photo_terrain(&o, cell, foto.as_deref(), p));
        }
        "CIV_WATER_LEVEL" if !scripted => bridge::start_interactive(host, Box::new(WaterLevelCmd)),
        "CIV_WATER_LEVEL" => {
            let o = opt(&["PEIL"])?;
            let level = args.f64("PEIL")?.or(args.words.first().and_then(|w| w.replace(',', ".").parse().ok())).ok_or(tr("CIV_WATER_LEVEL PEIL=<m NAP>, bijv. PEIL=2,5", "CIV_WATER_LEVEL PEIL=<m NAP>, e.g. PEIL=2.5"))?;
            job(host, tr("Waterpeil", "Water level"), id, move |p| civiel::model3d::water_level(&o, level, p));
        }
        "CIV_BGT3D" => {
            let o = opt(&["GROEPEN", "PANDEN", "KLEUR"])?;
            let real = realistic(args)?;
            let groups: Vec<String> = match args.str("GROEPEN") {
                Some(g) => g.split([';', ',']).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
                None => civiel::model3d::default_groups().into_iter().map(str::to_string).collect(),
            };
            let panden = !matches!(args.str("PANDEN").map(|s| s.to_ascii_lowercase()).as_deref(), Some("nee" | "no" | "0" | "false"));
            job(host, tr("BGT naar 3D", "BGT to 3D"), id, move |p| civiel::model3d::bgt3d(&o, &civiel::model3d::Bgt3d::of(&groups, panden, real)?, p));
        }
        "CIV_3DMODEL" => {
            let o = opt(&["LOD", "MAX", "KLEUR", "STIJL", "RAMEN"])?;
            let real = bag_style(args)?;
            let windows = !matches!(args.str("RAMEN").map(|s| s.to_ascii_lowercase()).as_deref(), Some("nee" | "no" | "0" | "false" | "uit"));
            let lod = match args.str("LOD") {
                Some(l) => civiel_lod(l)?,
                None => open_infra::gis::bag3d::Lod::L22,
            };
            let max = args.f64("MAX")?.map(|m| m as usize).unwrap_or(25_000);
            let cell = args.f64("CEL")?;
            let buildings = civiel::model3d::Buildings { lod, max, style: real, with_windows: windows };
            job(host, tr("3D-model", "3D model"), id, move |p| {
                let groups: Vec<String> = civiel::model3d::default_groups().into_iter().map(str::to_string).collect();
                let bgt = civiel::model3d::Bgt3d::of(&groups, false, real != civiel::model3d::BagStyle::Nlcs)?;
                civiel::model3d::everything(&o, cell, bgt, buildings, p)
            });
        }
        "CIV_CODES_APPLY" => {
            let o = opt(&["CODETABEL"])?;
            let table = args.str("CODETABEL").map(std::path::PathBuf::from);
            job(host, open_infra::lang::tr("Codes toepassen", "Apply codes"), id, move |_| landmeten::apply_in_drawing(&o, landmeten::CodeOptions { table }));
        }
        "CIV_PARCELS" => {
            use civiel::percelen::{Direction, Remainder, Request, Sizing};
            let mut o = opt(&["KAVEL", "STRAAT", "N", "OPP", "FRONT", "RICHTING", "REST", "PREFIX", "START"])?;
            if args.str("STATUS").is_none() {
                o.nlcs.status = open_infra::nlcs::Status::N;
            }
            let rest = match args.str("REST").map(|v| v.to_ascii_lowercase()) {
                None => Remainder::Last,
                Some(v) if v == "laatste" || v == "last" => Remainder::Last,
                Some(v) if v == "apart" || v == "eigen" || v == "own" => Remainder::Own,
                Some(v) if v == "verdelen" || v == "spread" => Remainder::Spread,
                Some(_) => return Err(open_infra::lang::tr("REST: laatste, apart of verdelen", "REST: laatste (last), apart (own) or verdelen (spread)").into()),
            };
            let (n, area, front) = (args.f64("N")?, args.f64("OPP")?, args.f64("FRONT")?);
            let sizing = match (n, area, front) {
                (Some(n), _, _) => Sizing::Equal((n.round() as usize).clamp(1, 10_000)),
                (None, None, None) => Sizing::Equal(2),
                (None, a, w) => Sizing::Min { area: a, front: w, rest },
            };
            let direction = match (args.f64("RICHTING")?, args.handle("STRAAT")?) {
                (Some(deg), _) => Direction::Angle(deg),
                (None, Some(h)) => Direction::Street(Some(h)),
                (None, None) => Direction::Street(None),
            };
            let plot = args.handle("KAVEL")?;
            if plot.is_none() && host.selection().is_empty() {
                return Err(open_infra::lang::tr(
                    "selecteer het perceel (gesloten polylijn) en eventueel de straatlijn, of geef KAVEL=<handle> [STRAAT=<handle>] N=|OPP=|FRONT=",
                    "select the plot (closed polyline) and optionally the street line, or give KAVEL=<handle> [STRAAT=<handle>] N=|OPP=|FRONT=",
                )
                .into());
            }
            let req = Request {
                plot,
                direction,
                sizing,
                prefix: args.str("PREFIX").unwrap_or("P").to_string(),
                first: args.f64("START")?.map(|v| v.max(0.0) as usize).unwrap_or(1),
                reply: id.clone(),
            };
            job(host, open_infra::lang::tr("Percelen", "Parcels"), id, move |_| civiel::percelen::parcels(&o, req));
        }
        "CIV_PARCEL_INFO" => {
            let o = opt(&["PERCEEL", "STRAAT"])?;
            let hs = args.str("PERCEEL").map(|v| v.split(';').filter(|t| !t.trim().is_empty()).map(api::parse_handle).collect::<Result<Vec<_>, _>>()).transpose()?.unwrap_or_default();
            let street = args.handle("STRAAT")?;
            job(host, open_infra::lang::tr("Perceelinfo", "Parcel info"), id, move |_| civiel::percelen::info(&o, hs, street));
        }
        "CIV_WATER_DROP" => {
            let o = opt(&["PUNTEN"])?;
            let cell = args.f64("CEL")?.unwrap_or(1.0).max(0.25);
            let mut pts: Vec<[f64; 2]> = args.points("PUNTEN")?.unwrap_or_default();
            pts.extend(args.coords()?.into_iter().map(|c| [c[0], c[1]]));
            if pts.is_empty() {
                bridge::start_interactive(host, Box::new(DropCmd { cell, drops: Default::default() }));
                return Ok(());
            }
            let pts: Vec<[f64; 2]> = pts.into_iter().map(to_drawing).collect::<Result<_, _>>()?;
            job(host, open_infra::lang::tr("Waterdruppel", "Water drop"), id, move |p| civiel::hydrologie::DropSession::new(&o, cell, p)?.run(&pts));
        }
        "CIV_CATCHMENT" | "CIV_PONDS" => {
            let o = opt(&["PUNTEN", "LAAG", "BRON", "SNAP", "PLASSEN", "MINDIEPTE", "MINOPP"])?;
            let ponds_only = verb == "CIV_PONDS";
            let req = catchment_request(args, ponds_only)?;
            if !ponds_only && req.outlets.points.is_empty() && req.outlets.layers.is_empty() {
                if scripted && id.is_some() {
                    return Err(open_infra::lang::tr("geef afvoerpunten: PUNTEN=x,y;… of LAAG=<laag>, bijv. LAAG=*KOLK*", "give outlets: PUNTEN=x,y;… or LAAG=<layer>, e.g. LAAG=*KOLK*").into());
                }
                bridge::start_interactive(host, Box::new(OutletCmd { points: Vec::new(), req: Some(req) }));
                return Ok(());
            }
            let label = if ponds_only { open_infra::lang::tr("Plassen", "Ponds") } else { open_infra::lang::tr("Stroomgebied", "Catchment") };
            job(host, label, id, move |p| civiel::hydrologie::catchment(&o, req, p));
        }
        "CIV_POINT_CLOUD_TIN" | "CIV_POINT_CLOUD_FILE" => {
            let mut v = civiel::puntenwolk::TinVraag::from_args(args)?;
            if let (None, Some(loose)) = (args.str("BESTAND"), args.loose_path()) {
                v.invoer = civiel::puntenwolk::Invoer::file(&loose)?;
            } else if verb == "CIV_POINT_CLOUD_FILE" && args.str("BESTAND").is_none() {
                return Err(open_infra::lang::tr("geef een puntenwolkbestand: CIV_POINT_CLOUD_FILE <pad> (of kies via de knop in het lint)", "give a point cloud file: CIV_POINT_CLOUD_FILE <path> (or pick one with the ribbon button)").into());
            }
            let o = cloud_options(civiel::puntenwolk::TinVraag::ARGS, Some(&v.invoer))?;
            job(host, open_infra::lang::tr("TIN uit puntenwolk", "TIN from point cloud"), id, move |p| terrein::create(&o, terrein::TinSource::Puntenwolk(v), false, &civiel::levering::Choice::Default, p));
        }
        "CIV_MESH" => {
            let mut v = civiel::mesh::MeshVraag::from_args(args)?;
            if let (None, Some(loose)) = (args.str("BESTAND"), args.loose_path()) {
                v.invoer = civiel::puntenwolk::Invoer::file(&loose)?;
            }
            let o = cloud_options(civiel::mesh::MeshVraag::ARGS, Some(&v.invoer))?;
            job(host, open_infra::lang::tr("3D-mesh", "3D mesh"), id, move |p| civiel::mesh::create(&o, &v, p));
        }
        "CIV_LANDXML_EXPORT" => {
            let o = opt(&["BESTAND", "PAD", "ALLES", "STELSEL"])?;
            let moved_into = args.str("STELSEL").map(str::to_string);
            let file = args.str("BESTAND").or(args.str("PAD")).map(str::to_string).or_else(|| args.words.iter().find(|w| !w.eq_ignore_ascii_case("ALLES") && !w.eq_ignore_ascii_case("ALL")).cloned());
            let all = args.words.iter().any(|w| w.eq_ignore_ascii_case("ALLES") || w.eq_ignore_ascii_case("ALL"))
                || args.str("ALLES").is_some_and(|v| !matches!(v.to_ascii_lowercase().as_str(), "nee" | "no" | "0" | "false"));
            let path = file.map(std::path::PathBuf::from);
            job(host, "LandXML export", id, move |p| landxml::export(&o, path, all, moved_into.as_deref(), p));
        }
        "CIV_CPT3D" => {
            let o = opt(&["BRON", "MAX", "STRAAL", "QC", "MINLAAG"])?;
            let off = |k: &str| matches!(args.str(k).map(|s| s.to_ascii_lowercase()).as_deref(), Some("nee" | "no" | "0" | "false" | "uit"));
            let req = civiel::ondergrond::Request {
                kinds: civiel::ondergrond::kinds(args.str("BRON"))?,
                max: args.f64("MAX")?.map(|m| m.max(1.0) as usize).unwrap_or(100),
                radius: args.f64("STRAAL")?.unwrap_or(0.4).clamp(0.05, 5.0),
                min_layer: args.f64("MINLAAG")?.unwrap_or(0.2).clamp(0.0, 5.0),
                graphs: !off("QC"),
                labels: o.point_labels,
            };
            job(host, tr("Sonderingen 3D", "CPTs 3D"), id, move |p| civiel::ondergrond::columns(&o, &req, p));
        }
        "CIV_SOIL_PROFILE" | "CIV_SLOPE_STABILITY" | "CIV_SETTLEMENT" | "CIV_SOIL_UNITS" => run_geotechnics(host, verb, args, id)?,
        "CIV_IFC" => {
            opt(&["BESTAND", "PAD", "TEKST", "STELSEL"])?;
            let request = open_infra::ifc::Request::of(args);
            job(host, "IFC 4x3", id, move |p| open_infra::ifc::command("CIV_IFC", request, p));
        }
        "CIV_SHEETS" => {
            use open_infra::lang::tr;
            let o = args.without(&["FORMAAT", "SCHAAL"]).apply(&base, &["AS", "VSCHAAL", "OVERLAP", "PROJECT", "ONDERWERP", "NUMMER"])?;
            let paper = match args.str("FORMAAT") {
                Some(p) => civiel::bladen::Paper::parse(p).ok_or(tr("FORMAAT: A0, A1, A2 of A3", "FORMAAT: A0, A1, A2 or A3"))?,
                None => civiel::bladen::Paper::parse("A1").expect("A1"),
            };
            let scale = match args.str("SCHAAL") {
                Some(s) => civiel::bladen::parse_scale(s).ok_or(tr("SCHAAL: bijv. 1:1000 of 500", "SCHAAL: e.g. 1:1000 or 500"))?,
                None => base.nlcs.scale,
            };
            let exaggeration = match args.str("VSCHAAL") {
                Some(v) if v.contains([':', '/']) => scale / civiel::bladen::parse_scale(v).ok_or(tr("VSCHAAL: bijv. 10 of 1:100", "VSCHAAL: e.g. 10 or 1:100"))?,
                Some(_) => args.f64("VSCHAAL")?.unwrap_or(base.exaggeration),
                None => base.exaggeration,
            };
            let axis_h = args.handle("AS")?;
            if axis_h.is_none() && !scripted && selected_axis(host).is_none() {
                return Err(tr("selecteer eerst één as, of geef AS=<handle>", "select one alignment first, or give AS=<handle>").into());
            }
            let req = civiel::bladen::Request {
                axis: axis_h,
                paper,
                scale,
                exaggeration,
                overlap: args.f64("OVERLAP")?,
                project: args.str("PROJECT").map(str::to_string),
                subject: args.str("ONDERWERP").map(str::to_string),
                number: args.str("NUMMER").map(str::to_string),
            };
            job(host, tr("Bladen", "Sheets"), id, move |p| civiel::bladen::create(&o, req, p));
        }
        "CIV_SHEETS_PDF" => {
            opt(&["AS", "NAAM", "MAP"])?;
            let (h, name, dir) = (args.handle("AS")?, args.str("NAAM").map(str::to_string), args.str("MAP").map(std::path::PathBuf::from));
            job(host, "PDF", id, move |p| civiel::bladen::pdf(name, h, dir, p));
        }
        "CIV_LABELS" => {
            use open_infra::lang::tr;
            let o = opt(&["AS", "SOORT", "PUNTEN", "RASTER", "OPPERVLAK"])?;
            let kinds = match args.str("SOORT") {
                Some(k) => civiel::labels::Kind::list(k)?,
                None => Vec::new(),
            };
            let points: Vec<[f64; 2]> = args.points("PUNTEN")?.unwrap_or_default().into_iter().map(to_drawing).collect::<Result<_, _>>()?;
            let surface = match args.str("OPPERVLAK").map(|s| s.to_ascii_uppercase()) {
                None => 'B',
                Some(s) if s == "B" || s == "BESTAAND" => 'B',
                Some(s) if s == "N" || s == "ONTWERP" => 'N',
                Some(_) => return Err(tr("OPPERVLAK: B (bestaand) of N (ontwerp)", "OPPERVLAK: B (existing) or N (design)").into()),
            };
            let req = civiel::labels::Request { kinds, axis: args.handle("AS")?, points, grid: args.f64("RASTER")?, surface };
            job(host, "Labels", id, move |p| civiel::labels::create(&o, req, p));
        }
        "CIV_PROFILES_UPDATE" => {
            let o = opt(&["CONTROLE"])?;
            let only = args.words.iter().any(|w| w.eq_ignore_ascii_case("CONTROLE") || w.eq_ignore_ascii_case("CHECK"));
            let given: Vec<String> = args.keys().map(str::to_owned).collect();
            job(host, tr("Bijwerken", "Update"), id, move |p| civiel::graaf::update(&o, &given, only, p));
        }
        "CIV_LABELS_UPDATE" => {
            let o = opt(&[])?;
            job(host, open_infra::lang::tr("Labels bijwerken", "Update labels"), id, move |p| civiel::labels::update(&o, p));
        }
        "CIV_SEWER" => {
            use open_infra::lang::tr;
            let mut o = opt(riool::ONTWERP_ARGS)?;
            if args.str("STATUS").is_none() {
                o.nlcs.status = open_infra::nlcs::Status::N;
            }
            let design = riool::Ontwerp::from_args(args)?;
            let input = match (args.points("PUNTEN")?, args.handle("LIJN")?) {
                (Some(p), _) => riool::Invoer::Project(p),
                (None, Some(h)) => riool::Invoer::Lijn(Some(h)),
                (None, None) if host.selection().len() == 1 => riool::Invoer::Lijn(None),
                (None, None) => {
                    bridge::start_interactive(host, Box::new(RioolCmd { pts: Vec::new(), design, opt: o }));
                    return Ok(());
                }
            };
            job(host, tr("Riool ontwerpen", "Design sewer"), id, move |p| riool::ontwerp(&o, input, design, p));
        }
        "CIV_SEWER_UPDATE" | "CIV_SEWER_PROFILE" | "CIV_SEWER_CHECK" | "CIV_SEWER_EXPORT" if !args.words.is_empty() => {
            let args = args.clone();
            let line = cmd.to_owned();
            job(host, verb, id, move |_| riool::unexpected_words(&line, &args));
        }
        "CIV_SEWER_UPDATE" => {
            let (mut o, exaggeration) = keeping_profile_scale(riool::BIJWERKEN_ARGS)?;
            if args.str("STATUS").is_none() {
                o.nlcs.status = open_infra::nlcs::Status::N;
            }
            let w = riool::Wijziging::from_args(args)?;
            let naam = args.str("RIOOL").map(str::to_string);
            job(host, open_infra::lang::tr("Riool bijwerken", "Update sewer"), id, move |p| riool::bijwerken(&o, naam, w, exaggeration, p));
        }
        "CIV_SEWER_PROFILE" => {
            let o = opt(&["RIOOL", "VAN", "NAAR", "PLAATS"])?;
            let (naam, van, naar) = (args.str("RIOOL").map(str::to_string), args.str("VAN").map(str::to_string), args.str("NAAR").map(str::to_string));
            let at = place_arg(args)?;
            job(host, open_infra::lang::tr("Lengteprofiel riool", "Sewer length profile"), id, move |p| riool::profiel(&o, naam, van, naar, at, p));
        }
        "CIV_SEWER_CHECK" => {
            let o = opt(riool::TOETS_ARGS)?;
            let t = riool::Toets::from_args(args)?;
            let naam = args.str("RIOOL").map(str::to_string);
            job(host, open_infra::lang::tr("Riooltoets", "Sewer check"), id, move |p| riool::toets(&o, naam, t, p));
        }
        "CIV_SEWER_EXPORT" => {
            let o = args.without(&["FORMAAT"]).apply(&base, &["RIOOL", "PAD"])?;
            let formaat = args.str("FORMAAT").map(|f| riool::Formaat::parse(f).ok_or(open_infra::lang::tr("FORMAAT: GWSW, HYDX of CSV", "FORMAAT: GWSW, HYDX or CSV"))).transpose()?;
            let (naam, pad) = (args.str("RIOOL").map(str::to_string), args.str("PAD").map(std::path::PathBuf::from));
            job(host, open_infra::lang::tr("Riool exporteren", "Export sewer"), id, move |_| riool::export(&o, naam, formaat, pad));
        }
        "CIV_SEWER_IMPORT" => {
            let Some(file) = path() else {
                return Err(open_infra::lang::tr("geef een bestand: CIV_SEWER_IMPORT <pad.orox.ttl> (of kies via de knop in het lint)", "give a file: CIV_SEWER_IMPORT <path.orox.ttl> (or pick one with the ribbon button)").into());
            };
            let o = opt(&[])?;
            job(host, open_infra::lang::tr("GWSW-bestand", "GWSW file"), id, move |_| riool::import(&o, std::path::Path::new(&file)));
        }
        "CIV_SEWER_GWSW" => {
            let (o, exaggeration) = keeping_profile_scale(&["NAAM"])?;
            let naam = args.str("NAAM").map(str::to_string);
            job(host, open_infra::lang::tr("GWSW overnemen", "Take over GWSW"), id, move |p| riool::van_gwsw(&o, naam, exaggeration, p));
        }
        "CIV_COMPARE" => {
            let o = opt(&["MET", "TEKENEN", "WISSEN"])?;
            let yes = |k: &str, default: bool| match args.str(k).map(|v| v.trim().to_ascii_lowercase()) {
                None => Ok(default),
                Some(v) if matches!(v.as_str(), "ja" | "1" | "true" | "aan") => Ok(true),
                Some(v) if matches!(v.as_str(), "nee" | "0" | "false" | "uit") => Ok(false),
                Some(_) => Err(format!("{k}: {}", tr("ja of nee", "ja (yes) or nee (no)"))),
            };
            let label = tr("Vergelijken", "Compare");
            if yes("WISSEN", false)? {
                job(host, label, id, move |_| civiel::compare::clear().map(|n| format!("{} {n} {}", tr("Vergelijking gewist:", "Comparison cleared:"), tr("elementen", "entities"))));
                return Ok(());
            }
            let draw = yes("TEKENEN", true)?;
            let Some(file) = args.str("MET").map(str::to_string).or_else(path) else {
                if !scripted && open_infra::ui::open(open_infra::ui::Tab::Compare).is_ok() {
                    return Ok(());
                }
                return Err(tr("geef de andere versie: CIV_COMPARE MET=<tekening | GWSW .ttl>", "give the other version: CIV_COMPARE MET=<drawing | GWSW .ttl>").into());
            };
            if id.is_none() && open_infra::ui::open(open_infra::ui::Tab::Compare).is_ok() {
                open_infra::ui::send(open_infra::ui::UiMsg::Compare { path: std::path::PathBuf::from(&file), draw });
                return Ok(());
            }
            job(host, label, id, move |p| {
                let outcome = civiel::compare::run(&o, std::path::Path::new(&file), draw, p)?;
                civiel::compare::note(&outcome);
                Ok(civiel::compare::message(&outcome))
            });
        }
        "CIV_SEWER_HELP" => bridge::tell(
            host,
            tr("[Open Infra — Riolering] CIV_SEWER [LIJN=<handle> | PUNTEN=x,y;x,y;… | selectie | klikken] [STELSEL=DWA|HWA|GWA|ITR] [DIAMETER=mm] [MATERIAAL=beton|PVC|PP|PE|gres] \
             [DEKKING=m] [VERHANG=1:250|4 (‰)] [BOB=m NAP|AUTO] [PUT=800|800x1000] [PUTNR=P101] [NAAM=] [OMKEREN=ja] [MAAIVELD=AUTO|ONTWERP|AHN]; \
             CIV_SEWER_UPDATE [RIOOL=] [PUTNR= BOB=|MAAIVELD=|PUT=] [LEIDING=P101-P102 | TRAJECT=DWA:P101;P102;P103] [DIAMETER=|MATERIAAL=|VERHANG=|DEKKING=|STELSEL=]; \
             CIV_SEWER_UPDATE [RIOOL=] INVOEGEN=x,y [LEIDING=2] [PUTNR=P105] [PUT=1000] [BOB=m] [MAAIVELD=m]. BOB= en MAAIVELD= gelden voor de nieuwe put. Geef bij een te verwijderen leiding BOB= achteraf met PUTNR= en LEIDING=. \
             CIV_SEWER_UPDATE RIOOL=West [LEIDING=P101-P102 | PUTNR=P102] STATUS=V (te verwijderen) of STATUS=B (bestaand). Zonder LEIDING= of PUTNR= geldt dit voor het hele riool. \
             CIV_SEWER_PROFILE [RIOOL=] [VAN=] [NAAR=] [PLAATS=x,y]; CIV_SEWER_CHECK [RIOOL=] [Q=l/s | OPPERVLAK=m² of ha [REGEN=l/s/ha] | INWONERS=] [PUTAFSTAND=] [VRIJ=] [RUWHEID=mm]; \
             CIV_SEWER_EXPORT [RIOOL=] [FORMAAT=GWSW|CSV|HYDX] [PAD=]; CIV_SEWER_IMPORT <pad.orox.ttl>; CIV_SEWER_GWSW [NAAM=].", "[Open Infra — Sewers] CIV_SEWER [LIJN=<handle> | PUNTEN=x,y;x,y;… | selection | clicks] [STELSEL=DWA|HWA|GWA|ITR] [DIAMETER=mm] [MATERIAAL=beton|PVC|PP|PE|gres] \
             [DEKKING=m] [VERHANG=1:250|4 (‰)] [BOB=m NAP|AUTO] [PUT=800|800x1000] [PUTNR=P101] [NAAM=] [OMKEREN=ja] [MAAIVELD=AUTO|ONTWERP|AHN]; \
             CIV_SEWER_UPDATE [RIOOL=] [PUTNR= BOB=|MAAIVELD=|PUT=] [LEIDING=P101-P102 | TRAJECT=DWA:P101;P102;P103] [DIAMETER=|MATERIAAL=|VERHANG=|DEKKING=|STELSEL=]; \
             CIV_SEWER_UPDATE [RIOOL=] INVOEGEN=x,y [LEIDING=2] [PUTNR=P105] [PUT=1000] [BOB=m] [MAAIVELD=m]. BOB= and MAAIVELD= apply to the new manhole. For a pipe marked for removal, set BOB= afterwards with PUTNR= and LEIDING=. \
             CIV_SEWER_UPDATE RIOOL=West [LEIDING=P101-P102 | PUTNR=P102] STATUS=V (to be removed) or STATUS=B (existing). Omit LEIDING= and PUTNR= to change the whole sewer. \
             CIV_SEWER_PROFILE [RIOOL=] [VAN=] [NAAR=] [PLAATS=x,y]; CIV_SEWER_CHECK [RIOOL=] [Q=l/s | OPPERVLAK=m² or ha [REGEN=l/s/ha] | INWONERS=] [PUTAFSTAND=] [VRIJ=] [RUWHEID=mm]; \
             CIV_SEWER_EXPORT [RIOOL=] [FORMAAT=GWSW|CSV|HYDX] [PAD=]; CIV_SEWER_IMPORT <path.orox.ttl>; CIV_SEWER_GWSW [NAAM=]."),
        ),
        "CIV_DESIGN_CRITERIA" => {
            let o = opt(&["RICHTLIJN", "CATEGORIE", "V", "AS"])?;
            let _ = o;
            let (choice, h) = (criteria_choice(args)?, args.handle("AS")?);
            job(host, tr("Ontwerpcriteria", "Design criteria"), id, move |_| civiel::ontwerpcriteria::criteria(choice, h));
        }
        "CIV_ALIGNMENT_CHECK" => {
            let o = opt(&["AS", "RICHTLIJN", "CATEGORIE", "V", "VERKANTING"])?;
            let (choice, h, e) = (criteria_choice(args)?, args.handle("AS")?, args.f64("VERKANTING")?);
            job(host, tr("As toetsen", "Check alignment"), id, move |_| civiel::ontwerpcriteria::check(&o, h, choice, e));
        }
        "CIV_SIGHT_DISTANCE" => {
            let o = opt(&["AS", "RICHTLIJN", "CATEGORIE", "V", "NODIG", "OOG", "OBJECT", "RIJLIJN", "VRIJ", "MAX", "RICHTING", "LAGEN", "PLAATS"])?;
            let (fw, bw) = match args.str("RICHTING").map(|s| s.to_ascii_lowercase()) {
                None => (true, false),
                Some(r) if r == "heen" || r == "op" || r == "forward" => (true, false),
                Some(r) if r == "terug" || r == "af" || r == "back" => (false, true),
                Some(r) if r == "beide" || r == "both" => (true, true),
                Some(_) => return Err(tr("RICHTING: heen, terug of beide", "RICHTING: heen (along), terug (against) or beide (both)").into()),
            };
            let layers: Vec<String> = match args.str("LAGEN") {
                Some(l) => l.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
                None => vec!["-OG-BEBOUWING".to_string()],
            };
            let req = civiel::zicht::SightRequest {
                axis: args.handle("AS")?,
                choice: criteria_choice(args)?,
                need: args.f64("NODIG")?,
                eye: args.f64("OOG")?,
                object: args.f64("OBJECT")?,
                every: args.f64("OM")?.unwrap_or(10.0),
                lane: args.f64("RIJLIJN")?.unwrap_or(1.75),
                clear: args.f64("VRIJ")?.unwrap_or(5.0),
                max: args.f64("MAX")?,
                forward: fw,
                backward: bw,
                layers,
                at: place_arg(args)?,
            };
            job(host, tr("Zichtafstand", "Sight distance"), id, move |p| civiel::zicht::sight(&o, req, p));
        }
        "CIV_TRACK" => {
            let o = opt(&["AS", "PI", "R", "LS", "A", "NAAM", "BEGIN", "V", "VMIN", "VERKANTING", "SPOREN", "SPOORAFSTAND", "PLAATS"])?;
            let input = layout_input(args, unit)?;
            let calculated = args.str("VERKANTING").is_some_and(|cant| cant.eq_ignore_ascii_case("AUTO"));
            let req = civiel::spoor::RailRequest {
                input,
                name: args.str("NAAM").map(str::to_string),
                start: args.f64("BEGIN")?,
                v: args.f64("V")?,
                vmin: args.f64("VMIN")?,
                cant: if calculated { Some(Vec::new()) } else { args.list("VERKANTING")? },
                status: args.str("STATUS").is_some().then_some(o.nlcs.status),
                tracks: args.f64("SPOREN")?.map(|n| n.clamp(1.0, 8.0) as usize),
                distance: args.f64("SPOORAFSTAND")?,
                diagram: place_arg(args)?,
            };
            job(host, tr("Spooras", "Track"), id, move |_| civiel::spoor::track(&o, req));
        }
        "CIV_TURNOUT" if scripted => {
            let o = opt(&["AS", "STATION", "TYPE", "ZIJDE", "RICHTING", "LENGTE", "NAAM"])?;
            let st = args.station("STATION")?.map(Spot::Typed).ok_or_else(|| tr("geef STATION=<m> van het wisselbegin", "give STATION=<m> of the turnout start").to_string())?;
            let kind = args.str("TYPE").unwrap_or("1:9").to_string();
            let left = !matches!(args.str("ZIJDE").map(|s| s.to_ascii_lowercase()).as_deref(), Some("rechts" | "right" | "r"));
            let forward = !matches!(args.str("RICHTING").map(|s| s.to_ascii_lowercase()).as_deref(), Some("af" | "terug" | "back"));
            let (h, extra, name) = (args.handle("AS")?, args.f64("LENGTE")?.unwrap_or(50.0), args.str("NAAM").map(str::to_string));
            job(host, tr("Wissel", "Turnout"), id, move |_| civiel::spoor::turnout(&o, h, st, &kind, left, forward, extra, name));
        }
        "CIV_TURNOUT" => {
            let Some(axis) = selected_axis(host) else {
                return Err(tr("selecteer eerst één spooras en kies dan Wissel, of geef AS= STATION= TYPE= ZIJDE=", "select one track first, then Turnout, or give AS= STATION= TYPE= ZIJDE=").into());
            };
            let (axis, handle) = axis?;
            bridge::start_interactive(host, Box::new(TurnoutCmd { axis, handle, f: unit }));
        }
        "CIV_INFO" => {
            opt(&[])?;
            job(host, tr("Modelinfo", "Model info"), id, |_| civiel::info());
        }
        "CIV_SETTINGS" => open_settings(host),
        "CIV_HELP" if args.words.first().is_some_and(|w| w.eq_ignore_ascii_case("GEOTECHNIEK") || w.eq_ignore_ascii_case("GEOTECHNICS")) => bridge::tell(host, geotechnics_help()),
        "CIV_HELP" => {
            bridge::tell(host, open_infra::lang::tr(
                "[Open Infra — Civiel] Puntenwolk: CIV_TIN BRON=PUNTENWOLK [BESTAND=las/laz/e57/ply/pts/xyz] [EPSG:code] [EDITIE=AHN5|AHN4] [GEBIED=x,y;x,y] [KLASSEN=2;9|AUTO] [CEL=0.5] [TOL=0.10] [MAX=200000] [GAT=<meter>] [HELLING=0.3] [VENSTER=18]; \
                 GEBIED knipt het terrein langs de omtrek. Zonder GAT bepaalt de puntafstand de opening (minstens 2 m). GAT=0 vult alle openingen. KLASSEN=2;9 gebruikt alleen 2 en 9. AUTO kiest het grondfilter. Zonder KLASSEN neemt het grondfilter over als klasse 2 ontbreekt. \
                 CIV_LONG_PROFILE / CIV_CROSS_SECTIONS AS= BRON=PUNTENWOLK [STROOK=1] [BESTAND=] [KLASSEN=]; CIV_PROFILES_UPDATE [CONTROLE] (profielen van een gewijzigde as of maaiveld opnieuw); \
                 CIV_MESH [GEBIED=x,y;x,y] [BESTAND=] [ZMIN=] [ZMAX=] [KLASSEN=] [VOXEL=] [GAT=1] [MAX=400000] [SOORT=kunstwerk|brug|viaduct|tunnel|sluis|steiger|pijler|landhoofd|kademuur] [ZIJDE=BOVEN|MIDDEN|x,y,z] [NAAM=].",
                "[Open Infra — Civil] Point clouds: CIV_TIN BRON=PUNTENWOLK [BESTAND=las/laz/e57/ply/pts/xyz] [EPSG:code] [EDITIE=AHN5|AHN4] [GEBIED=x,y;x,y] [KLASSEN=2;9|AUTO] [CEL=0.5] [TOL=0.10] [MAX=200000] [GAT=<metres>] [HELLING=0.3] [VENSTER=18]; \
                 GEBIED cuts the terrain at the boundary. Without GAT, point spacing determines the gap (at least 2 m). GAT=0 fills all gaps. KLASSEN=2;9 uses only 2 and 9. AUTO runs the ground filter. Omit KLASSEN to use the filter when class 2 is missing. \
                 CIV_LONG_PROFILE / CIV_CROSS_SECTIONS AS= BRON=PUNTENWOLK [STROOK=1] [BESTAND=] [KLASSEN=]; \
                 CIV_MESH [GEBIED=x,y;x,y] [BESTAND=] [ZMIN=] [ZMAX=] [KLASSEN=] [VOXEL=] [GAT=1] [MAX=400000] [SOORT=kunstwerk|brug|viaduct|tunnel|sluis|steiger|pijler|landhoofd|kademuur] [ZIJDE=BOVEN|MIDDEN|x,y,z] [NAAM=].",
            ));
            bridge::tell(host, tr("[Open Infra — Civiel] Lint: selectie en klikken; scripts: argumenten SLEUTEL=waarde, coördinaten x,y in het projectstelsel, ID=<naam> schrijft <config>/api/<naam>.json. \
             CIV_POINTS_IMPORT <pad> [FORMAAT=] [DATUM=], CIV_HEIGHT_REFERENCE DATUM= [VAN=] [ONTGRENDEL=ja], CIV_POINT x,y[,z] [NR=] [CODE=], CIV_POINTS_EXPORT [PAD=], CIV_LANDXML <pad> [EPSG:code] [VERVANGT=<terrein>[;…]|GEEN | BOVEN=<terrein> | ONDER=<terrein>] [ONTWERP=<oppervlak>[;…]]; \
             CIV_TIN [BRON=AHN|PUNTEN|SELECTIE] [ROLLEN=AUTO|GRD:punt;FL:breuklijn;TREE:weg] [CODETABEL=] [LAAG=] [STATUS=B|N] [AFSTAND=] [MAXRIBBE=] [VERVANGT=<terrein>[;…]|GEEN | BOVEN=<terrein> | ONDER=<terrein>]; CIV_TERRAIN_ORDER [TERREIN=<terrein> BOVEN=|ONDER=|VERVANGT=<terrein>] | HERSTEL=<terrein>; CIV_CONTOURS / CIV_ELEVATION_ANALYSIS [OPPERVLAK=B|N]; CIV_VOLUME [ONTWERP=PEIL] [PEIL=] [CEL=]; \
             CIV_ALIGNMENT [AS=<handle>] [PI=x,y;x,y;…] [R=r;…] [LS=l;…|A=a;…] [NAAM=] [BEGIN=]; CIV_ALIGNMENT_OFFSET AS= VERSCHUIVING=-3.5;3.5; CIV_STATION AS= x,y; \
             CIV_LONG_PROFILE AS= [PLAATS=x,y] [BRON=TIN|AHN|AUTO]; CIV_DESIGN_PROFILE AS= PVI=station:hoogte;… [BOOG=]; CIV_CROSS_SECTIONS AS= [PLAATS=] [BRON=TIN|AHN|AUTO] [OM=] [LINKS=] [RECHTS=]; \
             3D: CIV_BAG3D [LOD=1.2|1.3|2.2] [MAX=] [STIJL=mooi|maquette|realistisch|nlcs] [RAMEN=nee], CIV_AERIAL_TERRAIN [CEL=2|10] [FOTO=auto|pdok|usgs|sentinel2|sentinel2-<jaar>] (wereldwijd: AHN of Terrain Tiles met luchtfoto), CIV_BGT3D [GROEPEN=wegen;terrein;water;gebouwen;kunstwerken;scheidingen;spoor;inrichting;vegetatie] [PANDEN=nee], CIV_3DMODEL (alles), CIV_WATER_LEVEL PEIL=<m NAP>, CIV_CITYGML <pad> [EPSG:code] [STIJL=], CIV_KLIC3D [<levering>] [VERGROOT=], CIV_SEE_THROUGH [PCT=70] [ALLES] [UIT], CIV_CPT3D [BRON=sonderingen|boringen|alles] [MAX=100] [STRAAL=0.4] [MINLAAG=0.2] [QC=nee] [LABELS=nee] (BRO: kolommen met grondsoorten); \
             CIV_CORRIDOR AS= [PROFIELTYPE=<naam>|<pad.json>] [NIVEAU=|BOVEN=] [VAN=] [TOT=] [DOELEN=naam:handle;…] [RIJSTROOK=] [BERM=] [HELLING=] [TALUD=] [INGRAVING=] [KRUIN=] [VERKANTING=] [FREQUENTIE=] [DWARSPROFIELEN=ja|x,y] [KLEUR=nlcs]; \
             CIV_ASSEMBLIES, CIV_ASSEMBLY NAAM= [KOPIE=] [PLAATS=x,y]; CIV_JUNCTION HOOFD= ZIJ= [R=8;…] [PROFIELTYPE=] [NIVEAU=]; \
             CIV_ROUNDABOUT ASSEN=h;h [MIDDEN=x,y] [TYPE=binnen|buiten] [D=] [RIJBAAN=] [OVERRIJDBAAR=] [IN=] [UIT=] [INBREEDTE=] [UITBREEDTE=] [MIDDENGELEIDER=] [LENGTE=] [HELLING=] [PROFIELTYPE=] [NIVEAU=]; CIV_IFC [BESTAND=<pad>] [SELECTIE] [TEKST=nee] (IFC 4x3); CIV_LANDXML_EXPORT [BESTAND=<pad>] [ALLES]; CIV_COMPARE MET=<pad.dwg|.dxf|GWSW .ttl> [TEKENEN=nee] | WISSEN=ja; CIV_INFO; \
             codes: CIV_POINTS_IMPORT <pad> CODES=JA [CODETABEL=], CIV_CODES_APPLY [CODETABEL=]; percelen: CIV_PARCELS KAVEL= [STRAAT=|RICHTING=graden] N=|OPP=|FRONT= [REST=laatste|apart|verdelen] [PREFIX=P] [START=1], CIV_PARCEL_INFO [PERCEEL=h;h] [STRAAT=]; \
             water: CIV_WATER_DROP x,y | PUNTEN=x,y;… [CEL=1], CIV_CATCHMENT PUNTEN=x,y;… | LAAG=*KOLK* [BRON=TIN|AHN] [CEL=1] [SNAP=2] [PLASSEN=ja] [MINDIEPTE=0.05] [MINOPP=2], CIV_PONDS [BRON=] [CEL=] [MINDIEPTE=] [MINOPP=]; \
             CIV_DESIGN_CRITERIA [RICHTLIJN=roa|noa|crow|aashto CATEGORIE= V=] [AS=]; CIV_ALIGNMENT_CHECK AS= [RICHTLIJN= CATEGORIE= V=] [VERKANTING=%]; \
             CIV_SIGHT_DISTANCE AS= [RICHTLIJN= CATEGORIE= V=|NODIG=] [OOG=] [OBJECT=] [OM=10] [RIJLIJN=1.75] [VRIJ=5] [MAX=] [RICHTING=heen|terug|beide] [LAGEN=-OG-BEBOUWING;…] [PLAATS=]; \
             CIV_TRACK AS=|PI= R= [LS=|A=] V= [VMIN=] [VERKANTING=mm;…|AUTO] [SPOREN=] [SPOORAFSTAND=] [NAAM=] [PLAATS=]; CIV_TURNOUT AS= STATION= [TYPE=1:9|1:12|1:15|…] [ZIJDE=links|rechts] [RICHTING=op|af] [LENGTE=]. Oudere Nederlandse opdrachtnamen werken nog als alias.", "[Open Infra — Civil] Ribbon: selection and clicks; scripts: arguments KEY=value, coordinates x,y in the project system, ID=<name> writes <config>/api/<name>.json. \
             CIV_POINTS_IMPORT <path> [FORMAAT=] [DATUM=], CIV_HEIGHT_REFERENCE DATUM= [VAN=] [ONTGRENDEL=ja], CIV_POINT x,y[,z] [NR=] [CODE=], CIV_POINTS_EXPORT [PAD=], CIV_LANDXML <path> [EPSG:code] [VERVANGT=<terrain>[;…]|GEEN | BOVEN=<terrain> | ONDER=<terrain>] [ONTWERP=<surface>[;…]]; \
             CIV_TIN [BRON=AHN|PUNTEN|SELECTIE] [ROLLEN=AUTO|GRD:point;FL:breakline;TREE:omit] [CODETABEL=] [LAAG=] [STATUS=B|N] [AFSTAND=] [MAXRIBBE=] [VERVANGT=<terrain>[;…]|GEEN | BOVEN=<terrain> | ONDER=<terrain>]; CIV_TERRAIN_ORDER [TERREIN=<terrain> BOVEN=|ONDER=|VERVANGT=<terrain>] | HERSTEL=<terrain>; CIV_CONTOURS / CIV_ELEVATION_ANALYSIS [OPPERVLAK=B|N]; CIV_VOLUME [ONTWERP=PEIL] [PEIL=] [CEL=]; \
             CIV_ALIGNMENT [AS=<handle>] [PI=x,y;x,y;…] [R=r;…] [LS=l;…|A=a;…] [NAAM=] [BEGIN=]; CIV_ALIGNMENT_OFFSET AS= VERSCHUIVING=-3.5;3.5; CIV_STATION AS= x,y; \
             CIV_LONG_PROFILE AS= [PLAATS=x,y] [BRON=TIN|AHN|AUTO]; CIV_DESIGN_PROFILE AS= PVI=station:height;… [BOOG=]; CIV_CROSS_SECTIONS AS= [PLAATS=] [BRON=TIN|AHN|AUTO] [OM=] [LINKS=] [RECHTS=]; \
             3D: CIV_BAG3D [LOD=1.2|1.3|2.2] [MAX=] [STIJL=mooi|maquette|realistisch|nlcs] [RAMEN=nee], CIV_AERIAL_TERRAIN [CEL=2|10] [FOTO=auto|pdok|usgs|sentinel2|sentinel2-<year>] (worldwide: AHN or Terrain Tiles with aerial photo), CIV_BGT3D [GROEPEN=wegen;terrein;water;gebouwen;kunstwerken;scheidingen;spoor;inrichting;vegetatie] [PANDEN=nee], CIV_3DMODEL (everything), CIV_WATER_LEVEL PEIL=<m NAP>, CIV_CITYGML <path> [EPSG:code] [STIJL=], CIV_KLIC3D [<delivery>] [VERGROOT=], CIV_SEE_THROUGH [PCT=70] [ALLES] [UIT], CIV_CPT3D [BRON=sonderingen|boringen|alles] [MAX=100] [STRAAL=0.4] [MINLAAG=0.2] [QC=nee] [LABELS=nee] (BRO: columns with soil types); \
             CIV_CORRIDOR AS= [PROFIELTYPE=<name>|<path.json>] [NIVEAU=|BOVEN=] [VAN=] [TOT=] [DOELEN=name:handle;…] [RIJSTROOK=] [BERM=] [HELLING=] [TALUD=] [INGRAVING=] [KRUIN=] [VERKANTING=] [FREQUENTIE=] [DWARSPROFIELEN=ja|x,y] [KLEUR=nlcs]; \
             CIV_ASSEMBLIES, CIV_ASSEMBLY NAAM= [KOPIE=] [PLAATS=x,y]; CIV_JUNCTION HOOFD= ZIJ= [R=8;…] [PROFIELTYPE=] [NIVEAU=]; \
             CIV_ROUNDABOUT ASSEN=h;h [MIDDEN=x,y] [TYPE=binnen|buiten] [D=] [RIJBAAN=] [OVERRIJDBAAR=] [IN=] [UIT=] [INBREEDTE=] [UITBREEDTE=] [MIDDENGELEIDER=] [LENGTE=] [HELLING=] [PROFIELTYPE=] [NIVEAU=]; CIV_IFC [BESTAND=<path>] [SELECTIE] [TEKST=nee] (IFC 4x3); CIV_LANDXML_EXPORT [BESTAND=<path>] [ALLES]; CIV_COMPARE MET=<path.dwg|.dxf|GWSW .ttl> [TEKENEN=nee] | WISSEN=ja; CIV_INFO; \
             codes: CIV_POINTS_IMPORT <path> CODES=JA [CODETABEL=], CIV_CODES_APPLY [CODETABEL=]; parcels: CIV_PARCELS KAVEL= [STRAAT=|RICHTING=degrees] N=|OPP=|FRONT= [REST=laatste|apart|verdelen] [PREFIX=P] [START=1], CIV_PARCEL_INFO [PERCEEL=h;h] [STRAAT=]; \
             water: CIV_WATER_DROP x,y | PUNTEN=x,y;… [CEL=1], CIV_CATCHMENT PUNTEN=x,y;… | LAAG=*KOLK* [BRON=TIN|AHN] [CEL=1] [SNAP=2] [PLASSEN=ja] [MINDIEPTE=0.05] [MINOPP=2], CIV_PONDS [BRON=] [CEL=] [MINDIEPTE=] [MINOPP=]; \
             CIV_DESIGN_CRITERIA [RICHTLIJN=roa|noa|crow|aashto CATEGORIE= V=] [AS=]; CIV_ALIGNMENT_CHECK AS= [RICHTLIJN= CATEGORIE= V=] [VERKANTING=%]; \
             CIV_SIGHT_DISTANCE AS= [RICHTLIJN= CATEGORIE= V=|NODIG=] [OOG=] [OBJECT=] [OM=10] [RIJLIJN=1.75] [VRIJ=5] [MAX=] [RICHTING=heen|terug|beide] [LAGEN=-OG-BEBOUWING;…] [PLAATS=]; \
             CIV_TRACK AS=|PI= R= [LS=|A=] V= [VMIN=] [VERKANTING=mm;…|AUTO] [SPOREN=] [SPOORAFSTAND=] [NAAM=] [PLAATS=]; CIV_TURNOUT AS= STATION= [TYPE=1:9|1:12|1:15|…] [ZIJDE=links|rechts] [RICHTING=op|af] [LENGTE=]. Older Dutch command names still work as aliases."),
            );
        }
        _ => return Err(format!("{} {verb}; {} CIV_HELP", tr("onbekend commando", "unknown command"), tr("zie", "see"))),
    }
    Ok(())
}

ocs_plugin_api::export_plugin!(OpenInfraCiviel);

#[cfg(test)]
mod job_tests;
