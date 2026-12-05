use super::table::{self, Emit, COMMANDS};
use super::*;
use crate::civiel::api::Reply;

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap()
}

fn line(name: &str, v: Value) -> Result<String, String> {
    command_line(table::find(name).unwrap(), &args(v), &Mode::free())
}

#[test]
fn table_is_consistent() {
    let mut names = std::collections::HashSet::new();
    for c in COMMANDS {
        assert!(c.name.starts_with("GIS_") || c.name.starts_with("CIV_"), "{}", c.name);
        assert!(names.insert(c.name), "{} twice", c.name);
        // The table uses the command's own name, never an older alias.
        assert_eq!(crate::commands::normalise(c.name), c.name);
        assert!(!c.doc.is_empty(), "{}", c.name);
        let mut args = std::collections::HashSet::new();
        for a in c.args {
            assert!(a.name.chars().all(|ch| ch.is_ascii_lowercase() || ch == '_'), "{}: {}", c.name, a.name);
            assert!(args.insert(a.name), "{}: {} twice", c.name, a.name);
            if let Emit::Key(k) = a.emit {
                assert!(k.chars().all(|ch| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_'), "{}: {k}", c.name);
            }
            assert!(!matches!((a.emit, a.ty), (Emit::Word, table::Ty::Bool)), "{}: {}", c.name, a.name);
        }
        // The example the commands tool gives builds a command line.
        let d = detail(c);
        command_line(c, d["run"]["args"].as_object().unwrap(), &Mode::free()).unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn tools_have_valid_schemas() {
    for prefix in ["GIS_", "CIV_"] {
        let t = tools(prefix);
        assert_eq!(t.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["commands", "run", "status"]);
        for tool in &t {
            let s: Value = serde_json::from_str(&tool.input_schema).unwrap();
            assert_eq!(s["type"], "object", "{}", tool.name);
        }
    }
}

#[test]
fn command_lines() {
    assert_eq!(
        line("CIV_CORRIDOR", json!({"axis": "2f1", "assembly": "weg", "sections": true})).unwrap(),
        "CIV_CORRIDOR AS=2F1 SJABLOON=weg DWARSPROFIELEN=ja"
    );
    // The command-line key works as well as the name.
    assert_eq!(line("CIV_CORRIDOR", json!({"AS": "2F1", "frequency": 12.5})).unwrap(), "CIV_CORRIDOR AS=2F1 FREQUENTIE=12.5");
    assert_eq!(
        line("CIV_DESIGN_PROFILE", json!({"axis": "E9E", "pvis": [[0, 1.5], [400, 3.0]], "curve_length": 120})).unwrap(),
        "CIV_DESIGN_PROFILE AS=E9E PVI=0:1.5;400:3 BOOG=120"
    );
    assert_eq!(
        line("CIV_ALIGNMENT", json!({"pis": [[104350, 424900], [104800.25, 424950], [105300, 424900]], "radii": [200], "name": "Rondweg Zuid"})).unwrap(),
        "CIV_ALIGNMENT PI=104350,424900;104800.25,424950;105300,424900 R=200 NAAM=\"Rondweg Zuid\""
    );
    assert_eq!(line("CIV_STATION", json!({"axis": "E9E", "points": [[1, 2], [3, 4, 5]]})).unwrap(), "CIV_STATION AS=E9E 1,2 3,4,5");
    assert_eq!(
        line("GIS_SITE", json!({"rd": true, "x": 104900, "y": 425350, "width": 1200, "height": 1000, "name": "Dordrecht binnenstad"})).unwrap(),
        "GIS_SITE RD 104900 425350 1200 1000 Dordrecht binnenstad"
    );
    assert_eq!(
        line("GIS_INFRA_PLACE", json!({"item": "zitbank", "at": [100, 200], "parameters": {"width": 1.8}})).unwrap(),
        "GIS_INFRA_PLACE ITEM=zitbank AT=100,200 WIDTH=1.8"
    );
    assert_eq!(line("CIV_SEE_THROUGH", json!({"off": true})).unwrap(), "CIV_SEE_THROUGH UIT");
    assert_eq!(line("CIV_SEE_THROUGH", json!({"percent": 50, "all": false})).unwrap(), "CIV_SEE_THROUGH PCT=50");
    assert_eq!(
        line("CIV_SLOPE_STABILITY", json!({"line": "A1", "load": [10, 2, 6], "layers": [[0.5, "Kz"], [-3, "Zs"]], "overrides": {"Kz": {"phi": 22.5}}})).unwrap(),
        "CIV_SLOPE_STABILITY LIJN=A1 BELASTING=10:2:6 LAGEN=0.5:Kz;-3:Zs GROND=Kz:phi=22.5"
    );
    assert_eq!(line("CIV_ROUNDABOUT", json!({"axes": ["A1", "0xb2"]})).unwrap(), "CIV_ROUNDABOUT ASSEN=A1;B2");
    assert_eq!(line("CIV_BGT3D", json!({"groups": ["wegen", "WATER"]})).unwrap(), "CIV_BGT3D GROEPEN=wegen;water");
    // Small coefficients keep their value.
    assert_eq!(line("CIV_SETTLEMENT", json!({"overrides": {"klei": {"cv": 1e-8}}})).unwrap(), "CIV_SETTLEMENT GROND=klei:cv=0.00000001");
    // Defaults the Python tools had.
    assert_eq!(line("CIV_LANDXML_EXPORT", json!({})).unwrap(), "CIV_LANDXML_EXPORT ALLES=ja");
    assert_eq!(line("CIV_LANDXML_EXPORT", json!({"all": false})).unwrap(), "CIV_LANDXML_EXPORT ALLES=nee");
    assert_eq!(line("GIS_SERVICES", json!({})).unwrap(), "GIS_SERVICES LIMIET=50");
    assert_eq!(line("CIV_CORRIDOR", json!({"axis": "A", "sections_at": [10, 20]})).unwrap(), "CIV_CORRIDOR AS=A DWARSPROFIELEN=10,20");
    assert_eq!(
        line("GIS_INFRA_PLACE", json!({"item": "b", "instance": "band-2", "connect": "band-1", "confirm": true})).unwrap(),
        "GIS_INFRA_PLACE ITEM=b INSTANCE=band-2 CONNECT=band-1 CONFIRM=ja"
    );
}

#[test]
fn refusals() {
    let err = line("CIV_CORRIDOR", json!({"axle": "2F1"})).unwrap_err();
    assert!(err.contains("unknown argument 'axle'") && err.contains("axis"), "{err}");
    assert!(line("CIV_WATER_LEVEL", json!({})).unwrap_err().contains("'level' is required"));
    assert!(line("CIV_CORRIDOR", json!({"axis": "XYZ"})).unwrap_err().contains("hexadecimal"));
    // Two names for one argument: neither value is dropped silently.
    let err = line("CIV_CORRIDOR", json!({"axis": "2F1", "AS": "31A"})).unwrap_err();
    assert!(err.contains("'axis'") && err.contains("'AS'") && err.contains("once"), "{err}");
    assert_eq!(line("CIV_CORRIDOR", json!({"axis": "2F1", "AS": null})).unwrap(), "CIV_CORRIDOR AS=2F1");
    assert!(line("CIV_CORRIDOR", json!({"assembly": "pad"})).unwrap_err().contains("one of"));
    assert!(line("GIS_Q_SERVER", json!({"layer": "x"})).unwrap_err().contains("give one of id, year"));
    assert!(line("CIV_TIN", json!({"layer": "a\"b"})).unwrap_err().contains("quotes"));
    // The plugins split on every Unicode space, so only a plain space is quoted.
    for space in ['\t', '\u{a0}', '\u{2003}', '\u{202f}', '\u{3000}'] {
        assert!(line("CIV_TIN", json!({"layer": format!("a{space}BESTAND=b")})).unwrap_err().contains("whitespace"), "{space:?}");
    }
    assert!(line("CIV_WATER_LEVEL", json!({"level": "hoog"})).unwrap_err().contains("not a number"));
    // GIS_SITE names the location with the words after the numbers.
    assert_eq!(line("GIS_SITE", json!({"x": 4.5, "y": 52, "name": "Delft Zone=A"})).unwrap_err(), "GIS_SITE: name: 'Zone=A' reads as a KEY=value argument; the command would read it otherwise");
    for name in ["Delft 2025", "Delft RELATIEF", "Delft epsg:4326", "Delft nan", "Delft  Centrum", " Delft"] {
        assert!(line("GIS_SITE", json!({"x": 4.5, "y": 52, "name": name})).unwrap_err().contains("would read it otherwise"), "{name}");
    }
    assert_eq!(line("GIS_SITE", json!({"x": 4.5, "y": 52, "name": "Delft"})).unwrap(), "GIS_SITE 4.5 52 300 250 Delft");
    // A loose word that reads as KEY=value, also a path in quotes.
    assert!(line("CIV_LANDXML", json!({"path": "a=b.xml"})).unwrap_err().contains("KEY=value"));
    assert!(line("CIV_LANDXML", json!({"path": "ID=x.xml"})).unwrap_err().contains("KEY=value"));
    assert_eq!(line("CIV_LANDXML", json!({"path": "map a/b=c.xml"})).unwrap(), "CIV_LANDXML \"map a/b=c.xml\"");
    // An empty optional export path is no path (the default beside the drawing).
    assert_eq!(line("CIV_LANDXML_EXPORT", json!({"path": ""})).unwrap(), line("CIV_LANDXML_EXPORT", json!({})).unwrap());
    // The extent of the Python tool: 300 × 250 m, or a square of the width.
    assert_eq!(line("GIS_SITE", json!({"x": 4.5, "y": 52, "height": 100})).unwrap(), "GIS_SITE 4.5 52 300 100");
    assert_eq!(line("GIS_SITE", json!({"x": 4.5, "y": 52, "width": 800})).unwrap(), "GIS_SITE 4.5 52 800 800");
    // Two arguments for one key.
    assert!(line("CIV_SLOPE_STABILITY", json!({"phreatic": 1, "phreatic_points": [[0, 1]]})).unwrap_err().contains("FREATISCH"));
    assert!(line("GIS_INFRA_PLACE", json!({"item": "x", "at": [0, 0], "parameters": {"a b": 1}})).unwrap_err().contains("letters"));
    // Inputs that would wait for clicks in the drawing.
    assert!(line("GIS_INFRA_PLACE", json!({"item": "x"})).unwrap_err().contains("one of at, path, connect"));
    assert!(line("CIV_POINT", json!({"points": []})).unwrap_err().contains("at least one point"));
    assert!(line("CIV_FEATURE_LINE_POINT", json!({"line": "2F1"})).unwrap_err().contains("'at' is required"));
    assert!(line("CIV_CORRIDOR", json!({"sections": true, "sections_at": [1, 2]})).unwrap_err().contains("DWARSPROFIELEN"));
    // A key that two arguments share goes by their names.
    assert!(line("CIV_CORRIDOR", json!({"axis": "2F1", "DWARSPROFIELEN": [1, 2]})).unwrap_err().contains("unknown argument 'DWARSPROFIELEN'"));
    // GIS_SITE: false says absolute, also for a location that was relative.
    assert_eq!(line("GIS_SITE", json!({"x": 4.5, "y": 52, "relative": false})).unwrap(), "GIS_SITE 4.5 52 300 250 ABSOLUUT");
    assert_eq!(line("GIS_SITE", json!({"x": 4.5, "y": 52, "relative": true})).unwrap(), "GIS_SITE 4.5 52 300 250 RELATIEF");
}

// Managed mode exists only on Linux (the SuperCloud); elsewhere it refuses.
#[cfg(target_os = "linux")]
#[test]
fn managed_mode_keeps_files_in_the_work_folder() {
    let root = std::env::temp_dir().join(format!("oi-agent-beheerd-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("in")).unwrap();
    std::fs::write(root.join("in/punten.csv"), "1,0,0,0").unwrap();
    let mode = Mode::managed_in(&root).unwrap();
    let real = root.canonicalize().unwrap();
    let cmd = table::find("CIV_POINTS_IMPORT").unwrap();
    let ok = command_line(cmd, &args(json!({"path": "in/punten.csv"})), &mode).unwrap();
    assert_eq!(ok, format!("CIV_POINTS_IMPORT {}", real.join("in/punten.csv").display()));
    // A new file may not exist yet.
    assert_eq!(mode.confine("uit/nieuw.xml").unwrap(), real.join("uit/nieuw.xml").to_string_lossy());
    for bad in ["../buiten.csv", "/etc/passwd", "in/../../x", ""] {
        assert!(command_line(cmd, &args(json!({"path": bad})), &mode).is_err(), "{bad}");
    }
    // An assembly is a name, never a file.
    let corridor = table::find("CIV_CORRIDOR").unwrap();
    assert!(command_line(corridor, &args(json!({"assembly_name": "eigen.json"})), &mode).unwrap_err().contains("op naam"));
    assert!(command_line(corridor, &args(json!({"assembly_name": "eigen.json"})), &Mode::free()).is_ok());
    // A copy of an assembly would land in the library outside the work folder.
    let assembly = table::find("CIV_ASSEMBLY").unwrap();
    assert!(command_line(assembly, &args(json!({"name": "weg", "copy_to": "mijn weg"})), &mode).unwrap_err().contains("copy_to"));
    assert!(command_line(assembly, &args(json!({"name": "weg"})), &mode).is_ok());
    // KLIC 3D needs an existing delivery in the work folder.
    let klic = table::find("CIV_KLIC3D").unwrap();
    assert!(command_line(klic, &args(json!({})), &mode).is_err());
    assert!(command_line(klic, &args(json!({"path": "in"})), &mode).is_ok());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc", root.join("link")).unwrap();
        assert!(mode.confine("in/punten.csv").unwrap_err().contains("link"));
        // Also a command without a file argument may not run.
        assert!(mode.check_links().unwrap_err().contains("link"));
        assert!(Mode::free().check_links().is_ok());
        std::fs::remove_file(root.join("link")).unwrap();
        mode.check_links().unwrap();
        // A hard link names a file outside as well.
        let away = root.with_extension("buiten");
        std::fs::write(&away, "privé").unwrap();
        std::fs::hard_link(&away, root.join("in/hard.csv")).unwrap();
        assert!(mode.confine("in/punten.csv").unwrap_err().contains("link"));
        assert!(mode.check_links().unwrap_err().contains("link"));
        let _ = std::fs::remove_file(away);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn commands_tool() {
    let all: Value = serde_json::from_str(&call("CIV_", "commands", "{}", &mut |_, _| {}).unwrap()).unwrap();
    let n = all["count"].as_u64().unwrap() as usize;
    assert_eq!(n, table::of("CIV_").count());
    let found: Value = serde_json::from_str(&call("CIV_", "commands", r#"{"search":"corridor assembly"}"#, &mut |_, _| {}).unwrap()).unwrap();
    assert!(found["commands"].as_array().unwrap().iter().any(|c| c["name"] == "CIV_CORRIDOR"), "{found}");
    // An older (Dutch) name finds the command.
    let one: Value = serde_json::from_str(&call("CIV_", "commands", r#"{"name":"civ_as"}"#, &mut |_, _| {}).unwrap()).unwrap();
    assert_eq!(one["name"], "CIV_ALIGNMENT");
    assert_eq!(one["schema"]["properties"]["pis"]["type"], "array");
    // The other plugin's commands are not this plugin's.
    assert!(call("GIS_", "commands", r#"{"name":"CIV_TIN"}"#, &mut |_, _| {}).is_err());
    assert!(call("CIV_", "frobnicate", "{}", &mut |_, _| {}).is_err());
}

#[test]
fn run_and_status() {
    // A dispatch that answers at once, as an argument error or a quick command does.
    let mut seen = Vec::new();
    let out = call("CIV_", "run", r#"{"command":"CIV_WATER_LEVEL","args":{"level":1.25}}"#, &mut |l, c| {
        seen.push((l.to_string(), c.writes));
        let mut data = Map::new();
        data.insert("onder".into(), json!(0.4));
        crate::civiel::api::write(&Reply::Job(c.job.clone()), true, "Waterpeil 1.25 m", data);
    })
    .unwrap();
    let out: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(out["state"], "done", "{out}");
    assert_eq!(out["data"]["onder"], 0.4);
    let job = out["job"].as_str().unwrap();
    // The line is the typed one; the job and how it writes go beside it.
    assert_eq!(seen, [("CIV_WATER_LEVEL PEIL=1.25".to_string(), crate::bridge::Writes::Replace)]);
    // The answer stays in memory: no file for a job.
    assert!(!crate::civiel::api::result_dir().join(format!("{job}.json")).exists());
    // A script's id that looks like a job's gets its file.
    let script = format!("job-script-{}", std::process::id());
    crate::civiel::api::write(&Reply::Script(script.clone()), true, "klaar", Map::new());
    let file = crate::civiel::api::result_dir().join(format!("{script}.json"));
    assert!(file.exists(), "{}", file.display());
    let _ = std::fs::remove_file(file);

    // A command on a worker answers later.
    let mut later = String::new();
    let out: Value = serde_json::from_str(&call("CIV_", "run", r#"{"command":"civ_tin","args":{"source":"AHN"}}"#, &mut |_, c| later = c.job.clone()).unwrap()).unwrap();
    assert_eq!(out["state"], "running");
    let status = |id: &str| -> Value { serde_json::from_str(&call("CIV_", "status", &json!({"job": id}).to_string(), &mut |_, _| {}).unwrap()).unwrap() };
    assert_eq!(status(&later)["state"], "running");
    crate::civiel::api::write(&Reply::Job(later.clone()), false, "TIN maken: geen projectlocatie", Map::new());
    let done = status(&later);
    assert_eq!(done["state"], "failed");
    assert_eq!(done["message"], "TIN maken: geen projectlocatie");
    assert_eq!(status("job-onbekend")["state"], "unknown");
    let recent: Value = serde_json::from_str(&call("CIV_", "status", "{}", &mut |_, _| {}).unwrap()).unwrap();
    assert!(recent["jobs"].as_array().unwrap().iter().any(|j| j["job"] == later.as_str()));

    // A slow job stays while others finish, and once finished it stays among
    // the last finished jobs, also after many quick ones.
    let mut slow = String::new();
    call("CIV_", "run", r#"{"command":"CIV_TIN","args":{"source":"AHN"}}"#, &mut |_, c| slow = c.job.clone()).unwrap();
    let quick = |n: usize| {
        for _ in 0..n {
            call("CIV_", "run", r#"{"command":"CIV_WATER_LEVEL","args":{"level":1}}"#, &mut |_, c| crate::civiel::api::write(&Reply::Job(c.job.clone()), true, "ok", Map::new())).unwrap();
        }
    };
    quick(jobs::KEEP + 5);
    assert_eq!(status(&slow)["state"], "running");
    crate::civiel::api::write(&Reply::Job(slow.clone()), true, "TIN klaar", Map::new());
    quick(jobs::KEEP - 1);
    assert_eq!(status(&slow)["state"], "done");
    quick(1);
    assert_eq!(status(&slow)["state"], "unknown");

    // Only listed commands run.
    assert!(call("CIV_", "run", r#"{"command":"CIV_HELP"}"#, &mut |_, _| panic!("dispatched")).unwrap_err().contains("not a command the tools run"));
    assert!(call("CIV_", "run", r#"{"command":"CIV_TIN","words":["AHN"]}"#, &mut |_, _| {}).is_err());
    assert!(call("CIV_", "run", r#"{"command":"GIS_Q_BGT"}"#, &mut |_, _| {}).is_err());
    assert!(call("CIV_", "run", r#"{"command":"CIV_TIN; QSAVE"}"#, &mut |_, _| {}).is_err());
}

#[test]
fn a_command_that_panics_still_answers() {
    use ocs_plugin_api::host::PluginRequestSender;
    use ocs_plugin_api::ipc::protocol::{PluginRequest, PluginResponse};
    struct Quiet;
    impl PluginRequestSender for Quiet {
        fn request(&self, _: PluginRequest) -> Result<PluginResponse, ocs_plugin_api::host::PluginRequestError> {
            Ok(PluginResponse::Ok)
        }
    }
    let job = jobs::start("CIV_TIN").unwrap();
    let target = crate::bridge::Target { sender: std::sync::Arc::new(Quiet), tab_id: 188_001, unit_factor: 1.0, doc_path: None, writes: Default::default() };
    let reply = Some(Reply::Job(job.clone()));
    let worker = std::thread::spawn(move || crate::bridge::with_command_context(target, None, reply, || panic!("synthetic")));
    assert!(worker.join().is_err());
    let state = jobs::state(&job).unwrap();
    assert_eq!(state["state"], "failed", "{state}");
}
