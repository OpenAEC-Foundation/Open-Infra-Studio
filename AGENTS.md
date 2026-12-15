# How to work in Open Infra Studio

- Code explains itself. Say it with a name, a type or a test. No
  comments: if code needs one to be understood, rewrite the code.
- CI stays small: a run on a pull request takes under 10 minutes, with
  little compute. Checks against live data sources do not run on a pull
  request. A check earns its place by catching a fault that would reach
  users. Before you add one, find one it replaces.
- Main is always releasable. Unfinished work that users can see stays
  behind a feature flag.
- Never add to an `AGENTS.md`, a skill or a rule, and never create a new
  document, without Nozzit's explicit permission.

## Pull requests

- Changes in the same area of the code go in one pull request.
- Mark it ready when it is finished. On a green CI a reviewer posts what it
  found. The reviewer finds. You decide. Fix what a real user doing real
  things would run into. Leave the rest. Its comment says how to answer.
- Main takes only what the reviewer has let through. GitHub merges by itself.
- A follow-up point (`VP-…`) you fix in a new pull request: show that it
  happens, then write `Fixes VP-…` in the description.
- To get the reviewer's opinion on a draft, comment `/review`.

## Tests

A test stays when it catches a fault a user of the drawing would notice (an
object on the wrong layer, a coordinate that shifts, data lost after saving
and reopening) and no other check catches it. Test from outside the plugin:
a command in Open CAD Studio, a file imported, exported and read back, an
MCP tool call, or a calculation checked against a result known from outside
the code. A test that proves a fix is proof, not a permanent test: show it
in the pull request, do not commit it.
