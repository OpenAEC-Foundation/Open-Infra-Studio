# AGENTS.md

What we are building, in what order, and when a step is done: [`docs/decisions.md`](docs/decisions.md).
Read it before you plan, choose or report work. Only the owner changes it.

## Tests

- **A test has to earn its place before you write it** (owner decision 2026-12-05). Write a test only when
  it catches a fault a user of the drawing would notice: an object on the wrong layer, a coordinate that
  shifts, data lost after saving and reopening, a command that does nothing. Test through the outside of
  the plugin: a command run in Open CAD Studio (`tests/e2e/`), a file that is imported, exported and read
  back, an MCP tool call, or a calculation checked against a result known from outside the code
  (`tests/*.rs`). Do not add a `#[test]` for one internal helper, do not write a test that reads source text
  instead of running the code, and do not replace with a mock what you can run for real. A new test extends
  an existing test or scenario with the same subject first; a new file only when none fits. Reason: on
  2026-12-05 the workspace source held 722 in-source `#[test]` functions against 96 in `tests/`. The existing
  `#[cfg(test)]` modules stay until they have been measured.
- The test layers and how to run them: [`tests/README.md`](tests/README.md).

## Pull requests

- Changes in the same area of the code go in one pull request.
- Mark it ready when it is finished. On a green CI a reviewer posts what it
  found. The reviewer finds. You decide. Fix what a real user doing real
  things would run into. Leave the rest. Its comment says how to answer.
- Main takes only what the reviewer has let through. GitHub merges by itself.
- A follow-up point (`VP-…`) you fix in a new pull request: show that it
  happens, then write `Fixes VP-…` in the description.
- To get the reviewer's opinion on a draft, comment `/review`.
