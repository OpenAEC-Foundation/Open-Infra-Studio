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
plugin's memory under the job (the last 64 jobs) instead of in a file.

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

A command that is not in the table still runs: from the command line, and
through `run` with raw `args` (`KEY: value`) and `words`, except in managed
mode. Add a command to the table to make it findable and checked.

## Managed mode

With `OPENAEC_BEHEERD=1` (the OpenAEC SuperCloud):

- only the commands of the table run;
- every file argument must lie in the work folder `OPENAEC_MAP`, as a real path
  after symbolic links; the work folder may hold no symbolic link and no file
  with more than one hard link;
- a corridor assembly is named, never read from a file;
- `CIV_KLIC3D` needs the path of an existing delivery in the work folder;
- the plugins themselves still refuse a command on a drawing outside the work
  folder.

The Python MCP server in [`mcp/`](../mcp/README.md) keeps working as before.
It is still needed in the SuperCloud, because the MCP server of Open CAD Studio
speaks only stdio and does not guard the work folder for its own tools.
