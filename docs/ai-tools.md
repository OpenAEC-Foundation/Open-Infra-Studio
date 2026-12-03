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

`run` turns the arguments into the command line the command already reads,
with `ID=<job>`, and hands it to the plugin as if it were typed. The command's
answer, the same `{ok, message, data}` a script gets with `ID=`, stays in the
plugin's memory under the job instead of in a file. A running job is kept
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
- every export and report a command writes, at a given path or beside the
  drawing, is written anchored to the work folder ([`src/output.rs`](../src/output.rs)):
  each folder on the way is opened from the work folder without following a
  link, and the file is written under a temporary name and then renamed over
  the destination. A link made while the command runs cannot lead the write
  outside, and an existing file is replaced, never written through. A file
  that may not be written is not replaced; a replaced file keeps its owner,
  permissions and access ACL (none when it had none), or the write is
  refused. The destination is recorded before the export is encoded; when
  it is done, its folder must still lie in the work folder and the
  destination must still be as it was: a file protected or changed
  meanwhile stays. The replacement swaps atomically with the old file; a
  save that still came in between is kept beside it as `<name>.bewaard-<n>`.
  A new file never replaces one that appeared meanwhile;
- the work folder is opened when either plugin loads and held open: the
  drawing check, the check for links and every write go through it, and
  all refuse when `OPENAEC_MAP` or the folder under its name has changed;
- a corridor assembly is named, never read from a file, and `CIV_ASSEMBLY`
  makes no copy (`copy_to` writes in the user's assembly library);
- `CIV_KLIC3D` needs the path of an existing delivery in the work folder;
- the plugins themselves still refuse a command on a drawing outside the work
  folder.

The Python MCP server in [`mcp/`](../mcp/README.md) keeps working as before.
It is still needed in the SuperCloud, because the MCP server of Open CAD Studio
speaks only stdio and does not guard the work folder for its own tools.
