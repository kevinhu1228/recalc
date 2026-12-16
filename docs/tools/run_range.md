# run_range

> Run every `@` agent, `!` action and `$` cell in a rectangle, as the person's Run Selection does, and return at once.

## Source
- `src/mcp.rs`: `tool_list()` declares the schema; the handler is the `"run_range"` arm of `call_tool`. The engine side is `Engine::trigger_many`, the same call Run Selection makes.

## Inputs

| Field | Type | Required | Description |
|---|---|---|---|
| `from` | string | yes | top-left corner, e.g. `B2` |
| `to` | string | yes | bottom-right corner, e.g. `L6` |
| `all` | boolean | no | re-run cells whose answers are current too; default false |
| `check` | boolean | no | check current answers for changes: agents are shown their last answers; default false |

## Output

`{queued: [names], up_to_date: [names], need_a_person: [names], hint}`. It doesn't wait: read the answers with `get_range` as they land, or `await_cell` on one. Plus `note`, as on `fill_range`, when header columns right of the block are empty.

## Flow

1. Literals and empty cells in the rectangle are skipped, and so are ones already running or queued, and verified cells unless `check`. Without `all` or `check`, so are cells whose answer is current (state ok): only never-run, stale and errored cells run, so re-running a finished table costs only what changed.
2. Cells are triggered in dependency order. A cell that reads another queued or running cell (directly, or through a formula) waits in the queue until that one has landed. A table's "why" column never answers from blanks.
3. At most `max_agents` agent cells run at once; the rest wait their turn.
4. `need_a_person` lists cells the danger scan flags; a person confirms those one at a time. An `!` action an agent wrote is refused until a person has run it once, as with `trigger_cell`.
5. The agent computing a cell (`recalc mcp --cell`) can't use it on a rectangle that holds `$` or `!` cells.

### Running an answered cell again

The same for `trigger_cell`, `run_range` and the window's Run.

1. The agent runs the prompt as written. With `check` it also gets its last answer, and is told to work the question out again, then repeat it exactly or correct it; a stale cell (edited prompt, changed input) just runs. An answer that differs only in capitals, spacing, quote style, styling or a final full stop counts as unchanged.
2. A changed answer lands at once, with the old one kept beside it. `get_range` lists it under `changed`. Putting one back is the person's; there is no tool for it.
3. With `check`, verified agent cells are asked too and listed under `verified`. A new answer there is held as a suggestion.

## Errors

- `run_range needs from and to`, `can't write or run $ commands or ! actions`.
