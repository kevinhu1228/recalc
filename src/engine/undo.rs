//! Taking an edit back: cells return whole, an agent's answer, its passage and
//! any mark included, so undo never costs a run that's already been paid for.

use super::*;

/// A cell as it stood before an edit, for `restore`.
#[derive(Debug, Clone)]
pub struct Was {
    pub name: String,
    /// None: there was no such cell.
    cell: Option<Box<Cell>>,
    /// There's no such cell because it was deleted, rather than because
    /// nobody had written it yet.
    deleted: bool,
    /// What an answer was worked out from: (input, its value).
    inputs: Vec<(String, Option<String>)>,
}

impl Was {
    /// The cell's source, or a literal's value; empty if there was no cell.
    pub fn content(&self) -> &str {
        self.cell
            .as_ref()
            .map_or("", |c| c.source.as_deref().unwrap_or(c.value.as_str()))
    }
}

/// `!` and `@` cells: they run only when asked, so their results are kept.
fn holds_result(cell: &Cell) -> bool {
    matches!(cell.kind, CellKind::AgentCall | CellKind::Action)
}

impl Engine {
    /// The cell as it stands, to come back to with `restore`. Take it for
    /// every cell of an edit before making any of it.
    pub fn was(&self, name: &str) -> Was {
        let cell = self.current(name);
        let inputs = match &cell {
            Some(c) if holds_result(c) => self.values_of(&c.deps),
            _ => Vec::new(),
        };
        Was {
            name: name.to_string(),
            cell: cell.map(Box::new),
            deleted: false,
            inputs,
        }
    }

    fn values_of(&self, names: &[String]) -> Vec<(String, Option<String>)> {
        names
            .iter()
            .map(|n| (n.clone(), self.cells.get(n).map(|c| c.value.clone())))
            .collect()
    }

    /// Put the cells of one edit back as they were. Returns how they stood, to
    /// redo it. Formulas and `$` cells work their values out again; an answer
    /// comes back current if its inputs are what they were, else out of date.
    pub fn restore(&mut self, cells: &[Was], by: Actor) -> Result<Vec<Was>> {
        for w in cells {
            self.check_case(&w.name)?;
        }
        let mut now: Vec<Was> = cells.iter().map(|w| self.was(&w.name)).collect();
        let mut roots = Vec::new();
        for (w, now) in cells.iter().zip(&mut now) {
            let name = &w.name;
            // Whatever is running there answers a question that's going away.
            self.agent_queue.retain(|n| n != name);
            self.run_cites.remove(name);
            self.pending_asks.remove(name);
            self.untally(name);
            self.log_as(&by, format!("put {name} back"));
            let Some(was) = &w.cell else {
                if w.deleted {
                    self.store.delete(name)?;
                    self.remove(name);
                } else if now.cell.is_some() {
                    // Emptied, not deleted: it may have been formatted since.
                    self.set_literal(name, "", by.clone())?;
                }
                self.bump_gen(name);
                roots.push(name.clone());
                continue;
            };
            now.deleted = now.cell.is_none();
            let mut cell = settled((**was).clone());
            if let Some(n) = &now.cell {
                // These belong to the place, and may have changed since.
                cell.series = n.series;
                cell.format = n.format.clone();
                cell.answer_type = n.answer_type.clone();
                // A sign-off goes with the answer it was given to. A flag stays.
                let same = n.value == cell.value && n.source == cell.source;
                if same || !(n.verified() || cell.verified()) {
                    cell.mark = n.mark.clone();
                }
            }
            self.store.put(name, &cell)?;
            let held = holds_result(&cell);
            self.put(cell);
            self.note_sheet(name);
            self.bump_gen(name);
            if held {
                roots.extend(self.dependents_of(name));
            } else {
                roots.push(name.clone());
            }
        }
        self.recompute(roots)?;
        for w in cells {
            let Some(was) = w.cell.as_deref().filter(|c| holds_result(c)) else {
                continue;
            };
            let same = self.values_of(&was.deps) == w.inputs;
            let state = match settled(was.clone()).state {
                CellState::Ok if !same => CellState::Stale,
                s => s,
            };
            let Some(cell) = self.cells.get_mut(&w.name) else {
                continue;
            };
            if cell.state != state {
                cell.state = state;
                self.store.set_state(cell)?;
                self.touched.insert(w.name.clone());
            }
        }
        Ok(now)
    }
}

/// The cell with no run or question under way: those ended with the edit.
fn settled(mut cell: Cell) -> Cell {
    if let Some(asked) = cell.refreshing.take() {
        cell.cite = cell.cite.or(asked.cite);
    }
    cell.activity = None;
    let asked = cell.decision.take();
    cell.state = match cell.state {
        CellState::Computing | CellState::Queued => CellState::Stale,
        // recalc's own question about an edit: the cell under it was fine.
        CellState::Awaiting
            if cell.kind == CellKind::Literal
                || asked.is_some_and(|d| d.asker == Actor::System) =>
        {
            CellState::Ok
        }
        CellState::Awaiting => CellState::Stale,
        s => s,
    };
    cell
}

/// What a person sets on a cell beside its content: its format, answer type
/// and mark. `value` is what the mark was about.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    format: Option<Format>,
    answer_type: Option<AnswerType>,
    mark: Option<Mark>,
    value: String,
}

impl Engine {
    pub fn look(&self, name: &str) -> Look {
        let cell = self.cells.get(name);
        Look {
            format: cell.and_then(|c| c.format.clone()),
            answer_type: cell.and_then(|c| c.answer_type.clone()),
            mark: cell.and_then(|c| c.mark.clone()),
            value: cell.map(|c| c.value.clone()).unwrap_or_default(),
        }
    }

    /// The cells of an edit that took on a format with it, as `restore_look`
    /// takes them. `restore` leaves formats alone, as they belong to the place.
    pub fn reformatted(&self, edit: &[Was]) -> Vec<(String, Look, Look)> {
        edit.iter()
            .filter_map(|w| {
                let left = self.look(&w.name);
                let was = Look {
                    format: w.cell.as_ref().and_then(|c| c.format.clone()),
                    ..left.clone()
                };
                (was != left).then(|| (w.name.clone(), was, left))
            })
            .collect()
    }

    /// Take a cell from how it looked, `left`, back to how it `was`: only what
    /// differs between the two, and the mark only on the value it was put on.
    pub fn restore_look(&mut self, name: &str, was: &Look, left: &Look) -> Result<()> {
        if was.format != left.format {
            self.set_format(name, was.format.clone())?;
        }
        if was.answer_type != left.answer_type {
            self.set_answer_type(name, was.answer_type.clone())?;
        }
        if was.mark != left.mark && self.look(name).value == left.value {
            self.set_mark(name, was.mark.clone())?;
        }
        Ok(())
    }
}
