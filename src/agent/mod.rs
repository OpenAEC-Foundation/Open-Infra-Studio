//! The plugins' AI tools (plugin API v25): what an agent uses through the MCP
//! server of Open CAD Studio itself, `ocs_execute` with `op: plugin_call`.
//!
//! Each plugin offers the same three tools instead of one tool per command:
//!
//! - `commands`: find commands and read their arguments ([`table`]);
//! - `run`: run one command with JSON arguments; it answers with a job;
//! - `status`: the outcome of a job, or the recent jobs.
//!
//! A command runs as it does from the command line: [`run`] turns the JSON
//! arguments into one command line and hands the plugin that line with a
//! [`Call`]: the job its answer goes to (`{ok, message, data}`, see
//! `civiel::api::Reply`), kept in memory, and how it writes files. A value
//! the command would read otherwise than meant is refused before anything
//! runs. Most commands work on a worker thread, so `run`
//! never waits: a tool call blocks the host, and a worker that needs the host
//! would then wait for the call that waits for it. Every write a command makes
//! is its own undo step, the same as when it is typed.
//!
//! `run` takes only the commands of [`table`]: the table knows their
//! arguments, and which inputs would make a command wait for clicks in the
//! drawing instead of answering. In managed mode (`OPENAEC_BEHEERD=1`) file
//! arguments must lie in the work folder (`OPENAEC_MAP`, see
//! [`Mode::confine`]), the work folder is checked for links before every
//! command, an assembly is named, never a file, and the command writes its
//! files only under a free name in the work folder (`bridge::Writes::Fresh`,
//! see `output`). Typed commands and scripts write as they always did.

pub mod table;

use std::path::{Component, Path, PathBuf};

use ocs_plugin_api::host::PluginTool;
use serde_json::{json, Map, Value};

use table::{Arg, Cmd, Emit, Ty};

/// The answer of a tool call: JSON text for the host, or a message.
pub type Outcome = Result<String, String>;

/// A command line of the run tool: where its answer goes, and how its files
/// are written. The plugin binds both for the command and its workers.
pub struct Call {
    pub job: String,
    pub writes: crate::bridge::Writes,
}

/// The three tools of the plugin whose commands start with `prefix`.
pub fn tools(prefix: &str) -> Vec<PluginTool> {
    let names: Vec<&str> = table::of(prefix).map(|c| c.name).collect();
    let tab = if prefix == "CIV_" { "Civiel (civil design: terrain, alignments, profiles, corridors, grading, 3D model, geotechnics)" } else { "GIS (project location, map and data services, Dutch base registers, NLCS, infra library, exchange)" };
    vec![
        PluginTool {
            name: "commands".into(),
            description: format!(
                "Find the {prefix} commands of Open Infra {tab}. Without arguments: every command with one line. \
                 search: commands whose name or description contains the words. name: one command with its arguments \
                 (names, types, JSON Schema) and an example for the run tool."
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "search": {"type": "string", "description": "Words to look for in the name and description"},
                    "name": {"type": "string", "description": "One command, e.g. the first of the list"}
                },
                "additionalProperties": false
            })
            .to_string(),
        },
        PluginTool {
            name: "run".into(),
            description: format!(
                "Run one {prefix} command of Open Infra in the active drawing. args: the command's arguments by the names \
                 the commands tool gives (the command-line key works too). Coordinates are project coordinates in metres \
                 (RD in the Netherlands). Answers at once with a job; most commands keep working on a worker. Read the \
                 outcome with the status tool. Each change the command makes is its own undo step."
            ),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "pattern": format!("^{prefix}[A-Z0-9_]+$"), "description": format!("Command name; listed: {}", names.join(", "))},
                    "args": {"type": "object", "description": "Arguments by name, as the commands tool lists them"}
                },
                "required": ["command"],
                "additionalProperties": false
            })
            .to_string(),
        },
        PluginTool {
            name: "status".into(),
            description: format!(
                "The outcome of a job of the run tool: state running, done or failed; when finished the command's message \
                 and data (handles, lengths, volumes, …). A running job: ask again in a few seconds; downloads and 3D \
                 models can take minutes. Without job: the recent {prefix} jobs."
            ),
            input_schema: json!({
                "type": "object",
                "properties": {"job": {"type": "string", "description": "The job the run tool answered with"}},
                "additionalProperties": false
            })
            .to_string(),
        },
    ]
}

/// Run one tool. `dispatch` hands a command line to the plugin as the host
/// hands a typed one, with the [`Call`] it belongs to.
pub fn call(prefix: &str, name: &str, arguments: &str, dispatch: &mut dyn FnMut(&str, &Call)) -> Outcome {
    let a: Value = serde_json::from_str(arguments).map_err(|e| format!("arguments: {e}"))?;
    let a = a.as_object().cloned().unwrap_or_default();
    let out = match name {
        "commands" => commands(prefix, &a),
        "run" => run(prefix, &a, dispatch),
        "status" => Ok(status(prefix, a.get("job").and_then(Value::as_str))),
        _ => Err(format!("unknown tool '{name}': commands, run or status")),
    }?;
    Ok(out.to_string())
}

fn commands(prefix: &str, a: &Map<String, Value>) -> Result<Value, String> {
    if let Some(name) = a.get("name").and_then(Value::as_str).filter(|n| !n.trim().is_empty()) {
        let name = crate::commands::normalise(&name.trim().to_ascii_uppercase());
        let cmd = table::find(&name).filter(|c| c.name.starts_with(prefix)).ok_or_else(|| {
            format!("{name}: not in the table of {prefix} commands; search with the commands tool, or see {prefix}HELP")
        })?;
        return Ok(detail(cmd));
    }
    let words: Vec<String> = a
        .get("search")
        .and_then(Value::as_str)
        .map(|s| s.split_whitespace().map(str::to_lowercase).collect())
        .unwrap_or_default();
    let list: Vec<Value> = table::of(prefix)
        .filter(|c| {
            let hay = format!("{} {}", c.name, c.doc).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .map(|c| json!({"name": c.name, "summary": summary(c.doc)}))
        .collect();
    Ok(json!({
        "count": list.len(),
        "commands": list,
        "next": "commands with name for the arguments; then run",
        "other": format!("run takes only these commands; {prefix}HELP lists every command line for typing"),
    }))
}

/// The first sentence of a description.
fn summary(doc: &str) -> &str {
    match doc.find(". ") {
        Some(i) => &doc[..=i],
        None => doc,
    }
}

fn detail(cmd: &Cmd) -> Value {
    let mut properties = Map::new();
    let mut required = Vec::new();
    let arguments: Vec<Value> = cmd
        .args
        .iter()
        .map(|a| {
            properties.insert(a.name.to_string(), a.schema());
            if a.required {
                required.push(a.name);
            }
            let mut v = json!({"name": a.name, "type": a.ty.label(), "description": a.doc});
            if a.required {
                v["required"] = json!(true);
            }
            // The key, when it names only this argument (`run` takes it then).
            if let Emit::Key(k) = a.emit {
                if cmd.args.iter().filter(|b| matches!(b.emit, Emit::Key(l) if l == k)).count() == 1 {
                    v["key"] = json!(k);
                }
            }
            v
        })
        .collect();
    let first_of = table::one_of(cmd.name).and_then(|(n, _)| n.first().copied());
    let example: Map<String, Value> = cmd
        .args
        .iter()
        .filter(|a| a.required || Some(a.name) == first_of)
        .map(|a| (a.name.to_string(), a.ty.example()))
        .collect();
    json!({
        "name": cmd.name,
        "description": cmd.doc,
        "arguments": arguments,
        "schema": {"type": "object", "properties": properties, "required": required, "additionalProperties": false},
        "run": {"command": cmd.name, "args": example},
    })
}

fn run(prefix: &str, a: &Map<String, Value>, dispatch: &mut dyn FnMut(&str, &Call)) -> Result<Value, String> {
    if let Some(k) = a.keys().find(|k| !matches!(k.as_str(), "command" | "args")) {
        return Err(format!("run takes command and args, not '{k}'"));
    }
    let mode = Mode::from_env()?;
    let command = a.get("command").and_then(Value::as_str).ok_or("command is missing")?.trim().to_ascii_uppercase();
    let command = crate::commands::normalise(&command);
    if !command.starts_with(prefix) || command.len() == prefix.len() || !command.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("{command}: not a {prefix} command"));
    }
    let empty = Map::new();
    let args = match a.get("args") {
        None | Some(Value::Null) => &empty,
        Some(Value::Object(m)) => m,
        Some(_) => return Err("args must be an object".into()),
    };
    // Only listed commands: the table knows they answer, and which inputs
    // would start a desktop interaction instead.
    let cmd = table::find(&command).filter(|c| c.name.starts_with(prefix)).ok_or_else(|| {
        format!("{command}: not a command the tools run; the commands tool lists them")
    })?;
    mode.check_links()?;
    let line = command_line(cmd, args, &mode)?;
    let job = jobs::start(&command)?;
    let writes = if mode.managed() { crate::bridge::Writes::Fresh } else { crate::bridge::Writes::Replace };
    dispatch(&line, &Call { job: job.clone(), writes });
    // A command that answers at once (an argument error, a quick command)
    // has its outcome already.
    Ok(jobs::state(&job).unwrap_or_else(|| json!({"job": job, "command": command, "state": "running"})))
}

fn status(prefix: &str, job: Option<&str>) -> Value {
    match job {
        Some(id) => jobs::state(id).unwrap_or_else(|| json!({"job": id, "state": "unknown", "message": format!("no {prefix} job '{id}' in this session (kept: the running jobs and the last {} finished)", jobs::KEEP)})),
        None => json!({"jobs": jobs::recent()}),
    }
}

// ── Command lines ────────────────────────────────────────────────────────────

/// The command line for a listed command: its arguments in table order.
pub fn command_line(cmd: &Cmd, args: &Map<String, Value>, mode: &Mode) -> Result<String, String> {
    // Without a path the plugin takes the delivery imported last, which may
    // lie outside the work folder.
    if mode.managed() && cmd.name == "CIV_KLIC3D" {
        let path = args.get("path").and_then(Value::as_str).map(|p| mode.confine(p)).transpose()?;
        if !path.is_some_and(|p| Path::new(&p).exists()) {
            return Err("CIV_KLIC3D: geef in beheerde modus het pad van een bestaande levering in de werkmap".into());
        }
    }
    // A copy of an assembly goes to the user's assembly library, outside the
    // work folder.
    if mode.managed() && cmd.name == "CIV_ASSEMBLY" && args.iter().any(|(k, v)| !v.is_null() && arg(cmd, k).is_some_and(|a| a.name == "copy_to")) {
        return Err("CIV_ASSEMBLY: copy_to schrijft in de eigen profieltypen, buiten de werkmap; dat kan niet in beheerde modus".into());
    }
    // GIS_SITE: the extent of the Python tool it replaces, 300 × 250 m, or a
    // square of the given width; the typed command keeps a saved extent.
    let filled;
    let args = if cmd.name == "GIS_SITE" {
        let mut m = args.clone();
        let given = |m: &Map<String, Value>, k: &str| m.get(k).filter(|v| !v.is_null()).cloned();
        let width = given(&m, "width");
        if given(&m, "height").is_none() {
            m.insert("height".into(), width.clone().unwrap_or(json!(250)));
        }
        if width.is_none() {
            m.insert("width".into(), json!(300));
        }
        filled = m;
        &filled
    } else {
        args
    };
    if let Some((names, why)) = table::one_of(cmd.name) {
        if !names.iter().any(|n| args.iter().any(|(k, v)| !v.is_null() && arg(cmd, k).is_some_and(|a| a.name == *n))) {
            return Err(format!("{}: give one of {} ({why})", cmd.name, names.join(", ")));
        }
    }
    let mut named: Vec<(&Arg, &str)> = Vec::new();
    for (key, value) in args {
        let Some(a) = arg(cmd, key) else {
            let known: Vec<&str> = cmd.args.iter().map(|a| a.name).collect();
            return Err(format!("{}: unknown argument '{key}'; known: {}", cmd.name, if known.is_empty() { "none".into() } else { known.join(", ") }));
        };
        // Two names for one argument (`axis` and `AS`): which value is meant is not known.
        if !value.is_null() {
            if let Some((_, other)) = named.iter().find(|(b, _)| std::ptr::eq(*b, a)) {
                return Err(format!("{}: '{other}' and '{key}' both give {}; give it once", cmd.name, a.name));
            }
            named.push((a, key));
        }
    }
    let mut out = vec![cmd.name.to_string()];
    let mut keys = std::collections::HashSet::new();
    let mut skipped_word: Option<&str> = None;
    for a in cmd.args {
        // An empty optional path is no path: the command picks its default
        // (beside the drawing), as the Python tools did.
        let value = args
            .iter()
            .find(|(k, v)| !v.is_null() && arg(cmd, k).is_some_and(|x| std::ptr::eq(x, a)))
            .map(|(_, v)| v)
            .filter(|v| !(matches!(a.ty, Ty::Path) && !a.required && v.as_str().is_some_and(|s| s.trim().is_empty())));
        let Some(value) = value else {
            if let Some(token) = a.default {
                out.push(token.to_string());
                continue;
            }
            if a.required {
                return Err(format!("{}: argument '{}' is required", cmd.name, a.name));
            }
            // Numbers are read by position: a later one would shift.
            if matches!(a.emit, Emit::Word) && matches!(a.ty, Ty::Num | Ty::Int) {
                skipped_word.get_or_insert(a.name);
            }
            continue;
        };
        if let Emit::Flag(_) | Emit::Switch(..) = a.emit {
            match (value.as_bool(), a.emit) {
                (Some(true), Emit::Flag(on) | Emit::Switch(on, _)) => out.push(on.to_string()),
                (Some(false), Emit::Switch(_, off)) => out.push(off.to_string()),
                (Some(false), _) => {}
                _ => return Err(format!("{}: {}: true or false", cmd.name, a.name)),
            }
            continue;
        }
        let text = a.ty.text(value, mode).map_err(|e| format!("{}: {}: {e}", cmd.name, a.name))?;
        match a.emit {
            Emit::Key(k) => match text {
                Text::One(t) => {
                    if !keys.insert(k.to_string()) {
                        return Err(format!("{}: {} sets {k}, which another argument already sets", cmd.name, a.name));
                    }
                    if matches!(a.ty, Ty::Datum) && check_text(&t).is_err() {
                        out.push(format!("{k}_HEX={}", hex::encode(t)));
                    } else {
                        out.push(format!("{k}={}", quote(&t)));
                    }
                }
                Text::Pairs(pairs) => {
                    for (k, v) in pairs {
                        if !keys.insert(k.clone()) {
                            return Err(format!("{}: {k} given twice", cmd.name));
                        }
                        out.push(format!("{k}={v}"));
                    }
                }
                Text::Words(_) => return Err(format!("{}: {}: not a single value", cmd.name, a.name)),
            },
            Emit::Word => {
                if let (Some(earlier), Ty::Num | Ty::Int) = (skipped_word, a.ty) {
                    return Err(format!("{}: {} needs {earlier} as well (both are positional)", cmd.name, a.name));
                }
                let words = match &text {
                    // A quoted path is one word.
                    Text::One(t) if matches!(a.ty, Ty::Path) => vec![t.as_str()],
                    Text::One(t) => t.split(' ').collect(),
                    Text::Words(ws) => ws.iter().map(String::as_str).collect(),
                    Text::Pairs(_) => return Err(format!("{}: {}: not a single value", cmd.name, a.name)),
                };
                loose(cmd, a, &words)?;
                match text {
                    // A path is quoted (the command reads it as one word);
                    // other words stay loose, as a name after GIS_SITE.
                    Text::One(t) if matches!(a.ty, Ty::Path) => out.push(quote(&t)),
                    Text::One(t) => out.push(t),
                    Text::Words(ws) => out.extend(ws),
                    Text::Pairs(_) => unreachable!("refused above"),
                }
            }
            Emit::Flag(_) | Emit::Switch(..) => unreachable!("handled above"),
        }
    }
    Ok(out.join(" "))
}

/// A value given as loose words comes back as meant: the command reads a
/// `KEY=value` word as a key (also inside quotes), and `GIS_SITE` takes for
/// its name only the words that are no number, CRS or option, joined by one
/// space.
fn loose(cmd: &Cmd, a: &Arg, words: &[&str]) -> Result<(), String> {
    let refuse = |why: &str| Err(format!("{}: {}: {why}; the command would read it otherwise", cmd.name, a.name));
    if let Some(w) = words.iter().find(|w| w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))) {
        return refuse(&format!("'{w}' reads as a KEY=value argument"));
    }
    if cmd.name == "GIS_SITE" && a.name == "name" {
        if words.iter().any(|w| w.is_empty()) {
            return refuse("no leading, trailing or double spaces");
        }
        if let Some(w) = words.iter().find(|w| !crate::site_name_word(w)) {
            return refuse(&format!("'{w}' reads as a number, EPSG code or option"));
        }
    }
    Ok(())
}

/// The argument a client names: by its name, or by its command-line key
/// when only one argument has that key (`DWARSPROFIELEN` is both `sections`
/// and `sections_at`: those go by name).
fn arg<'a>(cmd: &'a Cmd, name: &str) -> Option<&'a Arg> {
    if let Some(a) = cmd.args.iter().find(|a| a.name == name) {
        return Some(a);
    }
    let mut by_key = cmd.args.iter().filter(|a| matches!(a.emit, Emit::Key(k) if k.eq_ignore_ascii_case(name)));
    match (by_key.next(), by_key.next()) {
        (Some(a), None) => Some(a),
        _ => None,
    }
}

/// The text of one argument value.
pub enum Text {
    One(String),
    /// Loose words (points after a command).
    Words(Vec<String>),
    /// Several `KEY=value` arguments (the parameters of an infra item).
    Pairs(Vec<(String, String)>),
}

/// Text stays one argument: no quote, no control character and no
/// whitespace other than a plain space (the plugins split on it; only a
/// plain space is quoted).
pub fn check_text(t: &str) -> Result<String, String> {
    if t.chars().any(|c| c == '"' || c.is_control() || (c.is_whitespace() && c != ' ') || c == '\u{2028}' || c == '\u{2029}') {
        return Err(format!("'{t}': text without quotes, control characters or whitespace other than a space"));
    }
    Ok(t.to_string())
}

fn quote(t: &str) -> String {
    if t.contains(' ') { format!("\"{t}\"") } else { t.to_string() }
}

pub fn number(v: f64) -> Result<String, String> {
    if !v.is_finite() {
        return Err("not a finite number".into());
    }
    // Shortest text that reads back as the same number, never an exponent:
    // 1e-8 stays 0.00000001 (a consolidation coefficient), not 0.
    let s = v.to_string();
    Ok(if s == "-0" { "0".into() } else { s })
}

// ── Managed mode ─────────────────────────────────────────────────────────────

/// Where files may be: anywhere, or in managed mode (`OPENAEC_BEHEERD=1`)
/// only in the work folder (`OPENAEC_MAP`).
pub struct Mode {
    root: Option<PathBuf>,
}

impl Mode {
    pub fn from_env() -> Result<Mode, String> {
        if std::env::var("OPENAEC_BEHEERD").as_deref() != Ok("1") {
            return Ok(Mode::free());
        }
        let root = std::env::var_os("OPENAEC_MAP")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute() && p.is_dir())
            .and_then(|p| p.canonicalize().ok())
            .ok_or("beheerde modus zonder werkmap: OPENAEC_MAP is geen bestaande absolute map")?;
        // The work folder of the session is the one read first (at plugin
        // load); it stays open, and every check and write goes through it.
        static FIRST: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        let first = FIRST.get_or_init(|| root.clone());
        if *first != root {
            return Err(format!("OPENAEC_MAP wijst niet meer naar de werkmap {} van deze sessie", first.display()));
        }
        crate::output::hold(&root)?;
        Ok(Mode { root: Some(root) })
    }

    pub fn free() -> Mode {
        Mode { root: None }
    }

    /// Managed mode with this work folder (it must exist).
    pub fn managed_in(root: &Path) -> Result<Mode, String> {
        Ok(Mode { root: Some(root.canonicalize().map_err(|e| format!("{}: {e}", root.display()))?) })
    }

    pub fn managed(&self) -> bool {
        self.root.is_some()
    }

    /// The work folder in managed mode.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// Managed mode: the work folder holds no symbolic link and no file with
    /// several hard links. Checked before every command, also one without a
    /// file argument: a command can write beside the drawing.
    pub fn check_links(&self) -> Result<(), String> {
        match &self.root {
            Some(root) => crate::output::no_links(root),
            None => Ok(()),
        }
    }

    /// A file argument. Outside managed mode as given; in managed mode the
    /// real path inside the work folder (relative paths are relative to it),
    /// and the work folder holds no symbolic link and no file with several
    /// hard links.
    pub fn confine(&self, path: &str) -> Result<String, String> {
        let path = check_text(path)?;
        let Some(root) = &self.root else { return Ok(path) };
        if path.trim().is_empty() || (cfg!(unix) && path.contains('\\')) {
            return Err(format!("pad '{path}': leeg, of met een backslash"));
        }
        crate::output::no_links(root)?;
        let outside = || format!("pad '{path}' ligt buiten de werkmap {}", root.display());
        let real = real_path(&root.join(&path)).ok_or_else(outside)?;
        if !real.starts_with(root) {
            return Err(outside());
        }
        Ok(real.to_string_lossy().into_owned())
    }
}

/// The real path of a file that may not exist yet: the longest existing
/// part resolved, the rest appended; `None` when the rest climbs (`..`).
pub(crate) fn real_path(p: &Path) -> Option<PathBuf> {
    let mut tail = Vec::new();
    let mut head = p.to_path_buf();
    loop {
        if let Ok(real) = head.canonicalize() {
            let mut out = real;
            for c in tail.iter().rev() {
                out.push(c);
            }
            return Some(out);
        }
        let name = head.file_name()?.to_os_string();
        if !matches!(Path::new(&name).components().next(), Some(Component::Normal(_))) {
            return None;
        }
        tail.push(name);
        head = head.parent()?.to_path_buf();
    }
}

// ── Jobs ─────────────────────────────────────────────────────────────────────

/// The jobs of the run tool and their answers, kept in this plugin's memory.
pub mod jobs {
    use serde_json::{json, Value};
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// Finished jobs kept, by when they finished; older ones are forgotten.
    pub const KEEP: usize = 64;
    /// Jobs running at once.
    pub const RUNNING: usize = 64;
    /// Every job id starts with this.
    pub const PREFIX: &str = "job-";

    struct Job {
        id: String,
        command: String,
        started: std::time::Instant,
        answer: Option<Value>,
        /// The order in which jobs finished.
        finished: u64,
    }

    static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
    static FINISHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

    /// A new job. A running job is kept until it answers; at most
    /// [`RUNNING`] run at once.
    pub fn start(command: &str) -> Result<String, String> {
        let id = format!("{PREFIX}{:016x}", random());
        let mut jobs = JOBS.lock().unwrap();
        if jobs.iter().filter(|j| j.answer.is_none()).count() >= RUNNING {
            return Err(format!("{RUNNING} jobs are still running; wait for them with the status tool"));
        }
        jobs.push_back(Job { id: id.clone(), command: command.to_string(), started: std::time::Instant::now(), answer: None, finished: 0 });
        Ok(id)
    }

    /// Keep the answer of job `id`. A running job is never forgotten, so a
    /// job's answer always lands here.
    pub fn finish(id: &str, answer: Value) {
        let mut jobs = JOBS.lock().unwrap();
        let Some(j) = jobs.iter_mut().find(|j| j.id == id) else { return };
        j.answer = Some(answer);
        j.finished = FINISHED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        // The last KEEP finished jobs stay, by when they finished.
        while jobs.iter().filter(|j| j.answer.is_some()).count() > KEEP {
            let Some(i) = jobs.iter().enumerate().filter(|(_, j)| j.answer.is_some()).min_by_key(|(_, j)| j.finished).map(|(i, _)| i) else { break };
            jobs.remove(i);
        }
    }

    fn view(j: &Job) -> Value {
        let seconds = (j.started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
        match &j.answer {
            None => json!({"job": j.id, "command": j.command, "state": "running", "seconds": seconds}),
            Some(a) => {
                let ok = a.get("ok").and_then(Value::as_bool).unwrap_or(false);
                json!({"job": j.id, "command": j.command, "state": if ok { "done" } else { "failed" },
                       "message": a.get("message").cloned().unwrap_or(Value::Null),
                       "data": a.get("data").cloned().unwrap_or_else(|| json!({}))})
            }
        }
    }

    /// A job's state; `None` for an unknown job.
    pub fn state(id: &str) -> Option<Value> {
        JOBS.lock().unwrap().iter().find(|j| j.id == id).map(view)
    }

    pub fn recent() -> Vec<Value> {
        JOBS.lock()
            .unwrap()
            .iter()
            .rev()
            .map(|j| {
                let mut v = view(j);
                if let Some(o) = v.as_object_mut() {
                    o.remove("data");
                }
                v
            })
            .collect()
    }

    fn random() -> u64 {
        use std::hash::{BuildHasher, Hasher};
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        h.finish()
    }
}

#[cfg(test)]
mod tests;
