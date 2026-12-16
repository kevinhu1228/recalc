//! Running an agent cell again: where its answer changes, the old one stays
//! beside the new until a person is done with both. Checking for changes also
//! shows the agent its last answer, so that what still holds stays put.

use super::*;
use crate::model::{Before, Refreshing, Suggestion};
use serde::Serialize;
use std::collections::BTreeMap;

/// What became of one cell in a refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Running,
    /// Asked again, and the answer stands.
    Unchanged,
    /// A new answer, with the old one kept in `Cell::before`.
    Changed,
    /// A new answer to a verified cell, held as a suggestion.
    Held,
    Failed,
    Stopped,
}

/// The board's last refresh: when it began and how each cell came out.
#[derive(Debug, Clone, Serialize)]
pub struct RefreshTally {
    pub at: u64,
    pub cells: BTreeMap<String, Outcome>,
}

/// An `@` cell's answer and everything that came with it, for undo.
#[derive(Debug, Clone)]
pub struct AnswerState {
    source: Option<String>,
    value: String,
    cite: Option<Cite>,
    state: CellState,
    provenance: Provenance,
    before: Option<Before>,
    suggestions: Vec<Suggestion>,
}

/// Answers longer than this aren't handed back to the agent: it can't be
/// expected to repeat them word for word.
const LAST_ANSWER_MAX: usize = 8000;

impl Engine {
    /// Check the answers in `names` for changes: each agent is shown its last
    /// answer, to repeat if it still holds or correct if not. A plain run
    /// rewords most answers that haven't changed; this doesn't, at the price
    /// of leaning towards what's there. Verified cells are asked too, and what
    /// they say is held as a suggestion. A stale cell's question or inputs have
    /// moved, so its old answer isn't shown: it just runs.
    pub fn check_many(&mut self, names: &[String], by: Actor) -> RunSelection {
        // Only answers can be checked: a command or action would just run.
        let answered: Vec<String> = names
            .iter()
            .filter(|n| {
                self.cells
                    .get(*n)
                    .is_some_and(|c| c.kind == CellKind::AgentCall && !c.value.is_empty())
            })
            .cloned()
            .collect();
        self.checking = true;
        let out = self.trigger_many(&answered, by, true);
        self.checking = false;
        out
    }

    /// An agent cell with an answer is about to run again: mark it, so what it
    /// says is compared with that answer (see `settle`). One with no answer has
    /// nothing to compare and just runs.
    pub(super) fn begin_refresh(&mut self, name: &str) {
        let checking = self.checking;
        let Some(cell) = self.cells.get_mut(name) else {
            return;
        };
        if cell.kind != CellKind::AgentCall || cell.value.is_empty() {
            return;
        }
        cell.refreshing = Some(Refreshing {
            at: now_ms(),
            shown: checking && cell.state == CellState::Ok,
            // Out of the queue, it was marked already.
            cite: cell
                .cite
                .clone()
                .or(cell.refreshing.take().and_then(|r| r.cite)),
        });
        self.tally(name, Outcome::Running);
    }

    /// The last refresh, or None if there's been none since the board opened.
    pub fn last_refresh(&self) -> Option<&RefreshTally> {
        self.refresh.as_ref()
    }

    /// Record how `name` is doing. A cell starting after the last refresh has
    /// finished begins a new one.
    pub(super) fn tally(&mut self, name: &str, outcome: Outcome) {
        let going = |t: &RefreshTally| t.cells.values().any(|o| *o == Outcome::Running);
        if outcome == Outcome::Running && !self.refresh.as_ref().is_some_and(going) {
            self.refresh = None;
        }
        self.refresh
            .get_or_insert_with(|| RefreshTally {
                at: now_ms(),
                cells: BTreeMap::new(),
            })
            .cells
            .insert(name.to_string(), outcome);
        self.news = true;
    }

    pub(super) fn untally(&mut self, name: &str) {
        if let Some(t) = &mut self.refresh {
            self.news |= t.cells.remove(name).is_some();
        }
    }

    /// What checking for changes adds to the prompt.
    pub(super) fn last_answer_note(&self, name: &str) -> Option<String> {
        let cell = self.cells.get(name)?;
        if !cell.refreshing.as_ref()?.shown {
            return None;
        }
        // A flag already quotes the answer and asks for another look.
        let flagged = cell
            .mark
            .as_ref()
            .is_some_and(|m| m.kind == crate::model::MarkKind::Flagged);
        if flagged || cell.value.is_empty() || cell.value.len() > LAST_ANSWER_MAX {
            return None;
        }
        Some(format!(
            "\n\nThe answer recorded last time is below. What it rests on may have changed since. Work the answer out again first, then compare. If every fact and conclusion in the recorded answer still holds and it answers the question, reply with it copied exactly, character for character: better wording, another order or extra detail is not a reason to change it. If something in it is now wrong, or something the question asks for is missing, reply with the corrected answer, changing only what has to change. Reply as if answering for the first time: never mention the recorded answer or what changed. If you are asked to do something rather than to answer, do it again now and report what you did this time.\n\nRecorded answer: {}",
            cell.value
        ))
    }

    /// Land a refreshed cell's answer: keep the old text if it says the same,
    /// hold it if a person verified the cell, else put it in with the old
    /// answer beside it. `cell.cite` is what this run cited, if anything.
    pub(super) fn settle(&mut self, cell: &mut Cell, answer: String, by: Actor) -> Outcome {
        let Some(asked) = cell.refreshing.take() else {
            cell.value = answer;
            return Outcome::Changed;
        };
        if same_answer(&cell.value, &answer) {
            // A person checked a verified cell's passage, so it stays theirs.
            if cell.cite.is_none() || cell.verified() {
                cell.cite = self.recheck(asked.cite);
            }
            cell.provenance = Provenance::now(by);
            return Outcome::Unchanged;
        }
        if cell.verified() {
            let prov = Provenance::now(by);
            let cite = std::mem::replace(&mut cell.cite, asked.cite);
            cell.pending_suggestions.retain(|s| s.value != answer);
            cell.pending_suggestions.push(Suggestion {
                value: answer,
                from: prov.by,
                note: None,
                at: prov.at,
                cite,
            });
            return Outcome::Held;
        }
        let old = Before {
            value: std::mem::replace(&mut cell.value, answer),
            cite: asked.cite,
            provenance: std::mem::replace(&mut cell.provenance, Provenance::now(by)),
            restored: false,
        };
        // A change nobody has looked at yet stays measured from its start.
        let first = cell.before.take().filter(|b| !b.restored).unwrap_or(old);
        if same_answer(&first.value, &cell.value) {
            cell.value = first.value;
            return Outcome::Unchanged;
        }
        cell.before = Some(first);
        Outcome::Changed
    }

    /// A refresh that ended without an answer: the old one stands, with the
    /// passage it had.
    pub(super) fn unsettle(&mut self, name: &str, outcome: Outcome) {
        let kept = self.run_cites.remove(name);
        let Some(cell) = self.cells.get_mut(name) else {
            return;
        };
        let asked = cell.refreshing.take();
        let refreshed = asked.is_some();
        // A passage cited by a run that failed backs an answer nobody has.
        if let Some(cite) = asked.and_then(|a| a.cite).or(kept) {
            cell.cite = Some(cite);
        }
        if refreshed {
            self.tally(name, outcome);
        }
    }

    /// The agent answered its own cell through its tools while its refresh was
    /// running, in its own process: take that as the answer, and drop the run's.
    pub(super) fn adopt_settled(&mut self, name: &str, disk: Cell) -> Result<()> {
        let was = self.cells.get(name).cloned();
        let changed = was.as_ref().is_some_and(|w| w.value != disk.value);
        let held =
            was.is_some_and(|w| w.pending_suggestions.len() < disk.pending_suggestions.len());
        self.bump_gen(name);
        self.run_cites.remove(name);
        self.agent_queue.retain(|n| n != name);
        self.put(disk);
        self.tally(
            name,
            match (changed, held) {
                (true, _) => Outcome::Changed,
                (_, true) => Outcome::Held,
                _ => Outcome::Unchanged,
            },
        );
        if changed {
            let dependents = self.dependents_of(name);
            self.recompute(dependents)
        } else {
            self.refresh_meta_readers(name)
        }
    }

    /// Whether the passage is still where it was: the file may have changed.
    fn recheck(&mut self, cite: Option<Cite>) -> Option<Cite> {
        let mut cite = cite?;
        cite.found = self.quote_found(&cite.file, &cite.quote);
        Some(cite)
    }

    /// Accept a refreshed answer: the old one is let go (history has it).
    pub fn keep_change(&mut self, name: &str, by: Actor) -> Result<()> {
        let (mut cell, _) = self.under_review(name)?;
        cell.before = None;
        self.store.set_state(&cell)?;
        self.put(cell);
        self.log_as(&by, format!("finished comparing {name}"));
        Ok(())
    }

    /// Turn down a new answer: the old value, passage and author return, and
    /// what reads the cell follows, as for any write. The new one is kept
    /// beside it, so doing this again returns to it.
    pub fn put_back(&mut self, name: &str, by: Actor) -> Result<()> {
        let (mut cell, before) = self.under_review(name)?;
        let restored = !before.restored;
        cell.before = Some(Before {
            value: std::mem::replace(&mut cell.value, before.value),
            cite: cell.cite.take(),
            provenance: std::mem::replace(&mut cell.provenance, before.provenance),
            restored,
        });
        cell.cite = self.recheck(before.cite);
        if matches!(cell.state, CellState::Error(_)) {
            cell.state = CellState::Ok;
        }
        self.store.update(&cell)?;
        self.put(cell);
        let which = if restored { "old" } else { "new" };
        self.log_as(&by, format!("put back the {which} answer in {name}"));
        let dependents = self.dependents_of(name);
        self.recompute(dependents)
    }

    fn under_review(&self, name: &str) -> Result<(Cell, Before)> {
        let Some(cell) = self.current(name) else {
            bail!("no such cell: {name}");
        };
        if matches!(cell.state, CellState::Computing | CellState::Queued) {
            bail!("{name} is running; decide when its answer is in");
        }
        match cell.before.clone() {
            Some(before) => Ok((cell, before)),
            None => bail!("{name} has no change to review"),
        }
    }

    /// Adopt a suggested answer. An `@` cell takes it as its answer and keeps
    /// its prompt, so it can run again; anything else is an ordinary write.
    pub fn adopt_suggestion(&mut self, name: &str, value: &str, by: Actor) -> Result<()> {
        let Some(mut cell) = self.current(name) else {
            bail!("no such cell: {name}");
        };
        let Some(s) = cell
            .pending_suggestions
            .iter()
            .rfind(|s| s.value == value)
            .cloned()
        else {
            bail!("{name} has no such suggestion");
        };
        if cell.kind != CellKind::AgentCall || CellKind::of_source(value) != CellKind::Literal {
            return self.set(name, value, by);
        }
        if matches!(cell.state, CellState::Computing | CellState::Queued) {
            bail!("{name} is running; decide when its answer is in");
        }
        self.log_as(&by, format!("adopted a suggestion in {name}"));
        cell.value = s.value;
        cell.cite = self.recheck(s.cite);
        cell.state = CellState::Ok;
        cell.before = None;
        cell.pending_suggestions.clear();
        cell.provenance = Provenance {
            by: s.from,
            at: now_ms(),
            note: s.note,
        };
        self.store.update(&cell)?;
        self.put(cell);
        self.bump_gen(name);
        let dependents = self.dependents_of(name);
        self.recompute(dependents)
    }

    /// Whether the cell still holds the answer `state` describes: a newer one
    /// isn't undo's to replace.
    pub fn still_holds(&self, name: &str, state: &AnswerState) -> bool {
        self.cells
            .get(name)
            .is_some_and(|c| c.value == state.value && c.source == state.source)
    }

    /// A cell's answer as it stands, to come back to with `set_answer_state`.
    pub fn answer_state(&self, name: &str) -> Option<AnswerState> {
        self.cells.get(name).map(|c| AnswerState {
            source: c.source.clone(),
            value: c.value.clone(),
            cite: c.cite.clone(),
            state: c.state.clone(),
            provenance: c.provenance.clone(),
            before: c.before.clone(),
            suggestions: c.pending_suggestions.clone(),
        })
    }

    pub fn set_answer_state(&mut self, name: &str, to: AnswerState) -> Result<()> {
        let Some(mut cell) = self.current(name) else {
            bail!("no such cell: {name}");
        };
        if cell.source != to.source {
            bail!("{name} asks something else now");
        }
        if matches!(cell.state, CellState::Computing | CellState::Queued) {
            bail!("{name} is running; undo when its answer is in");
        }
        let moved = cell.value != to.value;
        cell.value = to.value;
        cell.cite = to.cite;
        cell.state = to.state;
        cell.provenance = to.provenance;
        cell.before = to.before;
        cell.pending_suggestions = to.suggestions;
        self.store.update(&cell)?;
        self.put(cell);
        if moved {
            let dependents = self.dependents_of(name);
            self.recompute(dependents)
        } else {
            self.refresh_meta_readers(name)
        }
    }
}

/// Whether two answers are the same text but for typography: curly quotes,
/// space at the ends of lines, and a closing full stop. Nothing more: a cell
/// can hold code, an identifier or a list, where capitals, spacing and
/// asterisks mean something.
pub(super) fn same_answer(a: &str, b: &str) -> bool {
    a == b || plain(a) == plain(b)
}

fn plain(s: &str) -> String {
    let s = s
        .replace(['\u{2018}', '\u{2019}'], "'")
        .replace(['\u{201c}', '\u{201d}'], "\"");
    let text = s.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    let text = text.trim_end();
    // One full stop, not an ellipsis.
    match text.strip_suffix('.') {
        Some(t) if !t.ends_with('.') => t.to_string(),
        _ => text.to_string(),
    }
}
