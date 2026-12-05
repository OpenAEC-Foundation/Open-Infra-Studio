# AI tools of the plugins

Both Open Infra plugins offer three tools to AI agents through the MCP server
of Open CAD Studio itself (`OpenCADStudio --mcp`, plugin API v25). No separate
MCP server is needed.

| Tool | What it does |
|---|---|
| `commands` | Lists the plugin's commands. `search` filters on words; `name` gives one command with its arguments, their JSON Schema and an example. |
| `run` | Runs one command in the active drawing with JSON arguments and answers at once with a job. |
| `status` | The outcome of a job: `running`, `done` or `failed`, with the command's message and data (handles, lengths, volumes …). Without `job`: the recent jobs. |

The GIS plugin (`openaec.open-infra`) has the `GIS_` commands, the Civiel
plugin (`openaec.open-infra-civiel`) the `CIV_` commands.

## From an agent

`ocs_read` with `op: "plugins"` lists both plugins with their tools.
`ocs_execute` with `op: "plugin_call"` calls one:

```json
{"request": {"op": "plugin_call", "plugin": "openaec.open-infra-civiel",
  "tool": "commands", "arguments": {"search": "corridor"}}}

{"request": {"op": "plugin_call", "plugin": "openaec.open-infra-civiel",
  "tool": "run", "arguments": {"command": "CIV_CORRIDOR",
  "args": {"axis": "2F1", "assembly": "weg", "sections": true}}}}
→ {"job": "job-…", "command": "CIV_CORRIDOR", "state": "running"}

{"request": {"op": "plugin_call", "plugin": "openaec.open-infra-civiel",
  "tool": "status", "arguments": {"job": "job-…"}}}
→ {"state": "done", "message": "…", "data": {…}}
```

Views, captures, opening, saving and undo are Open CAD Studio's own tools
(`ocs_render`, `ocs_capture`, `ocs_open`, `ocs_save`, `ocs_undo`).

## How a command runs

`run` turns the arguments into the command line the command already reads and
hands it to the plugin as if it were typed, together with the job: the plugin
binds the job as the command's answer, the way it binds a script's `ID=`, and
the command's workers take it along. The answer, the same `{ok, message, data}`
a script gets, stays in the plugin's memory under the job instead of in a file.
A value the command would read otherwise than meant is refused before anything
runs: a loose word that reads as `KEY=value`, or a `GIS_SITE` name with a word
that reads as a number, an EPSG code, `RELATIEF` or `ABSOLUUT`. A running job is kept
until it answers (at most 64 run at once); of the finished ones the last 64
to finish are kept.

`run` never waits for a command. Most commands work on a worker that asks the
host for the drawing; a tool call holds the host until it answers, so waiting
would block that worker. A command that answers at once, such as an argument
error, comes back from `run` already finished. Each change a command makes is
its own undo step, the same as when it is typed.

## The command table

[`src/agent/table.rs`](../src/agent/table.rs) is the one place that says which
commands an agent finds and what they take. Each argument has an English name
for agents and the command-line key it becomes (`axis` → `AS=`); `run` accepts
both. The table checks types, required arguments, choices and handles before
anything runs, and quotes text so it stays one argument.

`run` takes only the commands of the table. The table also knows which inputs
would make a command wait for clicks in the drawing (`GIS_INFRA_PLACE` without
`at`, `path` or `connect`, `CIV_POINT` without points, `CIV_FEATURE_LINE_POINT`
without `at`) and refuses them, so every job gets an answer. A command that is not in the table still runs from
the command line; add it to the table to make it available to agents.

## Managed mode

With `OPENAEC_BEHEERD=1` (the OpenAEC SuperCloud):

- before every command the work folder is checked for symbolic links and files
  with more than one hard link, also when the command has no file argument:
  a command can write beside the drawing;
- every file argument must lie in the work folder `OPENAEC_MAP`, as a real path
  after symbolic links;
- every export and report a job of the tools writes, at a given path or
  beside the drawing, is written anchored to the work folder ([`src/output.rs`](../src/output.rs)):
  each folder on the way is opened from the work folder without following a
  link, and the file is written under a temporary name and then published
  without replacing anything. An export never overwrites or writes into a
  file that is there, also not one put there while it was written: it gets
  the first free name `<name>-2.<ext>`, `<name>-3.<ext>` …, and the answer
  names the file it wrote. A folder moved out of the work folder meanwhile
  gets nothing. A job removes no file either: `GIS_BGT_MUTATION` with nothing
  to deliver leaves the previous delivery. `CIV_MASS_HAUL` reads the axis's
  corridor list; with several (`corridor_<axis>.csv`, `corridor_<axis>-2.csv` …)
  it asks which with `csv`. The job carries this choice to its workers with
  its drawing; typed commands and scripts (the Python tools) write as they
  always did;
- the work folder is opened when either plugin loads and held open: the check
  for links and every write of a job go through it, and both refuse when
  `OPENAEC_MAP` or the folder under its name has changed;
- a corridor assembly is named, never read from a file, and `CIV_ASSEMBLY`
  makes no copy (`copy_to` writes in the user's assembly library);
- `CIV_KLIC3D` needs the path of an existing delivery in the work folder;
- the plugins themselves still refuse a command on a drawing outside the work
  folder.

The Python MCP server in [`mcp/`](../mcp/README.md) keeps working as before.
It is still needed in the SuperCloud, because the MCP server of Open CAD Studio
speaks only stdio and does not guard the work folder for its own tools.
