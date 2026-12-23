//! Structural edits: sort, fill, insert and delete rows or columns, with references rewritten.

use super::*;

impl Engine {
    /// Sort rows `first..=last` by a column, stably: numbers before text,
    /// blanks last. Cells move whole; references into a moved row follow it and
    /// ranges stay put. Returns the moves as (from, to), for undo.
    pub fn sort_rows(
        &mut self,
        sheet: Option<&str>,
        col: u32,
        first: u32,
        last: u32,
        descending: bool,
        by: Actor,
    ) -> Result<Vec<(u32, u32)>> {
        if first == 0 || last < first {
            bail!("sort needs a 1-based row range");
        }
        let mut rows: Vec<u32> = (first..=last).collect();
        let key = |row: u32| -> SortKey {
            let value = self
                .cells
                .get(&on_sheet(sheet, &a1_name(col, row)))
                .map(|c| c.value.trim().to_string())
                .unwrap_or_default();
            SortKey::of(&value)
        };
        let keys: HashMap<u32, SortKey> = rows.iter().map(|&r| (r, key(r))).collect();
        rows.sort_by(|a, b| {
            let (ka, kb) = (&keys[a], &keys[b]);
            // Blanks stay last whichever way the rest runs.
            match (ka, kb) {
                (SortKey::Blank, SortKey::Blank) => std::cmp::Ordering::Equal,
                (SortKey::Blank, _) => std::cmp::Ordering::Greater,
                (_, SortKey::Blank) => std::cmp::Ordering::Less,
                _ if descending => kb.cmp(ka),
                _ => ka.cmp(kb),
            }
        });
        // rows[i] is the row that lands at first + i.
        let moves: Vec<(u32, u32)> = rows
            .iter()
            .enumerate()
            .map(|(i, &row)| (row, first + i as u32))
            .filter(|(from, to)| from != to)
            .collect();
        self.move_rows(sheet, &moves, by)?;
        Ok(moves)
    }

    /// Permute rows by (from, to) pairs, as a sort does. A sort's pairs,
    /// swapped, undo it.
    pub fn move_rows(
        &mut self,
        sheet: Option<&str>,
        moves: &[(u32, u32)],
        by: Actor,
    ) -> Result<()> {
        let dest: HashMap<u32, u32> = moves.iter().copied().collect();
        let froms: HashSet<u32> = dest.keys().copied().collect();
        let tos: HashSet<u32> = dest.values().copied().collect();
        if froms.len() != moves.len() || froms != tos || froms.contains(&0) {
            bail!("moving rows needs a permutation of 1-based rows");
        }
        if dest.is_empty() {
            return Ok(());
        }
        let stay = self.sorted_past(sheet, &dest);
        self.restructure(
            sheet,
            Axis::Rows,
            by,
            |r| Some(*dest.get(&r).unwrap_or(&r)),
            |r, _| r,
            &stay,
        )
        .map(|_| ())
    }

    /// Fill a rectangle down or right (⌘D / ⌘R) from each lane's first cell,
    /// shifting A1 refs. A single-row (or -column) selection fills from the cell
    /// above (or left). Returns undo pairs.
    pub fn fill(&mut self, from: &str, to: &str, dir: Fill, by: Actor) -> Result<Vec<Was>> {
        self.fill_shown(from, to, dir, &HashSet::new(), by)
    }

    /// `fill`, passing over the rows a filter hides.
    pub fn fill_shown(
        &mut self,
        from: &str,
        to: &str,
        dir: Fill,
        hidden: &HashSet<u32>,
        by: Actor,
    ) -> Result<Vec<Was>> {
        let (Some((sheet, c1, r1)), Some((to_sheet, c2, r2))) = (cell_coord(from), cell_coord(to))
        else {
            bail!("fill needs an A1 range");
        };
        if sheet != to_sheet {
            bail!("fill needs both corners on one sheet");
        }
        // Lanes run across the fill; `along` is the fill direction.
        let (lanes, along) = match dir {
            Fill::Down => ((c1.min(c2), c1.max(c2)), (r1.min(r2), r1.max(r2))),
            Fill::Right => ((r1.min(r2), r1.max(r2)), (c1.min(c2), c1.max(c2))),
        };
        let name_at = |lane: u32, i: u32| match dir {
            Fill::Down => on_sheet(sheet, &a1_name(lane, i)),
            Fill::Right => on_sheet(sheet, &a1_name(i, lane)),
        };
        let (lanes, along) = shown(dir, lanes, along, hidden);
        let (src_i, targets) = match along[..] {
            [] => return Ok(Vec::new()),
            [one] => {
                let before = (1..one)
                    .rev()
                    .find(|i| matches!(dir, Fill::Right) || !hidden.contains(i));
                let Some(before) = before else {
                    bail!("nothing above or left of the selection to fill from");
                };
                (before, vec![one])
            }
            [first, ref rest @ ..] => (first, rest.to_vec()),
        };

        let mut changed = Vec::new();
        let mut was: HashMap<String, Was> = lanes
            .iter()
            .flat_map(|&lane| targets.iter().map(move |&i| (lane, i)))
            .map(|(lane, i)| name_at(lane, i))
            .map(|n| (n.clone(), self.was(&n)))
            .collect();
        for lane in lanes {
            let source = name_at(lane, src_i);
            let Some(content) = self.content(&source) else {
                continue; // nothing to fill from in this lane
            };
            // Literals copy verbatim; their text holds no references.
            let is_literal = self.cells[&source].source.is_none();
            for &i in &targets {
                let target = name_at(lane, i);
                let shifted = if is_literal {
                    content.clone()
                } else {
                    let (dc, dr) = match dir {
                        Fill::Down => (0, i64::from(i - src_i)),
                        Fill::Right => (i64::from(i - src_i), 0),
                    };
                    shift_refs(&content, dc, dr)
                };
                let prev = self.content(&target).unwrap_or_default();
                // A re-fill keeps verified cells.
                if prev == shifted || self.cells.get(&target).is_some_and(Cell::verified) {
                    continue;
                }
                // A per-cell failure (a cycle) leaves that cell erroring and fills the
                // rest; cells already set must still reach undo.
                if self.set(&target, &shifted, by.clone()).is_ok() {
                    changed.extend(was.remove(&target));
                }
            }
        }
        Ok(changed)
    }

    /// Drag the fill handle: carry the selection `from`:`to` on to `end`, in
    /// the direction `dir`. Each lane goes on with the pattern its cells start
    /// (`series::continues`), unless `copy`; else they repeat, formulas and
    /// prompts with their references shifted. A cell with no format takes its
    /// source's. Rows a filter hides are passed over. Returns undo pairs.
    pub fn extend(
        &mut self,
        (from, to): (&str, &str),
        end: &str,
        dir: Fill,
        copy: bool,
        hidden: &HashSet<u32>,
        by: Actor,
    ) -> Result<Vec<Was>> {
        let (Some((sheet, c1, r1)), Some((s2, c2, r2)), Some((s3, ec, er))) =
            (cell_coord(from), cell_coord(to), cell_coord(end))
        else {
            bail!("fill needs an A1 range");
        };
        if sheet != s2 || sheet != s3 {
            bail!("fill needs both corners on one sheet");
        }
        let (cols, rows) = ((c1.min(c2), c1.max(c2)), (r1.min(r2), r1.max(r2)));
        let (lanes, along, last) = match dir {
            Fill::Down => (cols, rows, er),
            Fill::Right => (rows, cols, ec),
        };
        let name_at = |lane: u32, i: u32| match dir {
            Fill::Down => on_sheet(sheet, &a1_name(lane, i)),
            Fill::Right => on_sheet(sheet, &a1_name(i, lane)),
        };
        let past_it = (along.1 + 1, last);
        let (_, targets) = shown(dir, lanes, past_it, hidden);
        let (lanes, along) = shown(dir, lanes, along, hidden);
        if along.is_empty() {
            return Ok(Vec::new());
        }
        // Read every source before writing: none of them is a target.
        let mut writes: Vec<(String, String, Option<Format>)> = Vec::new();
        for lane in lanes {
            let sources: Vec<Option<&Cell>> = along
                .iter()
                .map(|&i| self.cells.get(&name_at(lane, i)))
                .collect();
            let literals: Option<Vec<&str>> = sources
                .iter()
                .map(|c| c.filter(|c| c.source.is_none()).map(|c| c.value.as_str()))
                .collect();
            let next = literals
                .filter(|_| !copy)
                .and_then(|seen| series::continues(&seen));
            for (nth, &i) in targets.iter().enumerate() {
                let place = nth % sources.len();
                let Some(source) = sources[place] else {
                    continue; // a gap in what's repeated
                };
                let content = match (&next, &source.source) {
                    (Some(next), _) => match next(nth + 1) {
                        Some(content) => content,
                        None => break, // the pattern ends
                    },
                    (None, None) => source.value.clone(),
                    (None, Some(src)) => {
                        let by = i64::from(i) - i64::from(along[place]);
                        match dir {
                            Fill::Down => shift_refs(src, 0, by),
                            Fill::Right => shift_refs(src, by, 0),
                        }
                    }
                };
                writes.push((name_at(lane, i), content, source.format.clone()));
            }
        }
        let mut was: HashMap<String, Was> = writes
            .iter()
            .map(|(n, _, _)| (n.clone(), self.was(n)))
            .collect();
        let mut changed = Vec::new();
        for (target, content, format) in writes {
            let prev = self.content(&target).unwrap_or_default();
            if prev == content || self.cells.get(&target).is_some_and(Cell::verified) {
                continue;
            }
            // As in `fill`: a cell that can't take it doesn't stop the rest.
            if self.set(&target, &content, by.clone()).is_ok() {
                changed.extend(was.remove(&target));
                let plain = self.cells.get(&target).is_some_and(|c| c.format.is_none());
                if plain && format.is_some() {
                    self.set_format(&target, format)?;
                }
            }
        }
        Ok(changed)
    }

    /// Insert `n` empty rows (or columns) before `at`. Cells move whole and
    /// every reference follows, ranges included. Nothing recomputes.
    pub fn insert(
        &mut self,
        sheet: Option<&str>,
        axis: Axis,
        at: u32,
        n: u32,
        by: Actor,
    ) -> Result<()> {
        if at == 0 || n == 0 {
            bail!("insert needs a 1-based index and a positive count");
        }
        self.restructure(
            sheet,
            axis,
            by,
            |i| if i >= at { Some(i + n) } else { Some(i) },
            |i, _| {
                if i >= at {
                    i + n
                } else {
                    i
                }
            },
            &HashSet::new(),
        )
        .map(|_| ())
    }

    /// Delete rows (or columns) `at..at+n`; the rest close the gap. A range
    /// with a corner in the band shrinks; one wholly inside becomes `{#REF!}`.
    /// Returns what it took, for `undelete`.
    pub fn delete(
        &mut self,
        sheet: Option<&str>,
        axis: Axis,
        at: u32,
        n: u32,
        by: Actor,
    ) -> Result<Removed> {
        if at == 0 || n == 0 {
            bail!("delete needs a 1-based index and a positive count");
        }
        let end = at + n; // exclusive
        self.restructure(
            sheet,
            axis,
            by,
            move |i| {
                if i < at {
                    Some(i)
                } else if i < end {
                    None
                } else {
                    Some(i - n)
                }
            },
            // A corner in the band lands on its edge: near on the row that moves up,
            // far on the row before, so the range gains no row. A range wholly inside
            // inverts, giving #REF!
            move |i, far| {
                if i < at {
                    i
                } else if i < end {
                    if far {
                        at - 1
                    } else {
                        at
                    }
                } else {
                    i - n
                }
            },
            &HashSet::new(),
        )
    }

    /// Undo a `delete`: re-insert the band so references follow, then restore
    /// the deleted cells and the sources the delete rewrote, which shifted text
    /// can't recover. A source edited since the delete is kept.
    pub fn undelete(
        &mut self,
        sheet: Option<&str>,
        axis: Axis,
        at: u32,
        n: u32,
        removed: &Removed,
        by: Actor,
    ) -> Result<()> {
        let untouched: Vec<&Rewritten> = removed
            .rewritten
            .iter()
            .filter(|w| {
                self.cells.get(&w.after).and_then(|c| c.source.as_deref())
                    == Some(w.after_source.as_str())
            })
            .collect();
        let befores: Vec<String> = untouched.iter().map(|w| w.before.clone()).collect();
        // What each agent or action cell coming back was, before the recompute
        // below marks it out of date: its inputs come back as they were.
        let mut were: Vec<(String, CellState)> = untouched
            .iter()
            .filter_map(|w| Some((w.before.clone(), self.cells.get(&w.after)?.state.clone())))
            .collect();
        were.extend(
            removed
                .cells
                .iter()
                .map(|c| (c.name.clone(), c.state.clone())),
        );
        self.insert(sheet, axis, at, n, by)?;
        for w in untouched {
            let Some(mut cell) = self.cells.get(&w.before).cloned() else {
                continue;
            };
            cell.source = Some(w.before_source.clone());
            cell.deps = parse_deps(cell.kind, def_body(&w.before_source), &|d| {
                self.qualify(d, Some(&cell.name))
            })
            .0;
            self.store.put(&cell.name, &cell)?;
            self.put(cell);
        }
        let mut roots = befores;
        for cell in &removed.cells {
            self.store.put(&cell.name, cell)?;
            self.put(cell.clone());
            self.bump_gen(&cell.name);
            roots.push(cell.name.clone());
        }
        // Restored sources and their readers recompute; agent cells keep their
        // answers.
        roots.retain(|n| {
            matches!(
                self.cells.get(n).map(|c| c.kind),
                Some(CellKind::Literal | CellKind::Expr | CellKind::Command)
            )
        });
        if !roots.is_empty() {
            self.recompute(roots)?;
        }
        for (name, was) in were {
            let Some(cell) = self.cells.get_mut(&name) else {
                continue;
            };
            let held = matches!(cell.kind, CellKind::AgentCall | CellKind::Action);
            if held && cell.state == CellState::Stale && was != CellState::Stale {
                cell.state = was;
                self.store.set_state(cell)?;
                self.touched.insert(name);
            }
        }
        Ok(())
    }

    /// `cell_map` sends an index to its new one (None = removed); `corner_map`
    /// does the same for a range corner, given whether it is the far edge (see
    /// `remap_refs`). Cells in `stay` keep their address. Refused while anything
    /// runs or has a live session, since a moved cell's result, or its session,
    /// would be left at the old address.
    pub(super) fn restructure(
        &mut self,
        sheet: Option<&str>,
        axis: Axis,
        by: Actor,
        cell_map: impl Fn(u32) -> Option<u32>,
        corner_map: impl Fn(u32, bool) -> u32,
        stay: &HashSet<String>,
    ) -> Result<Removed> {
        self.catch_up()?;
        if let Some(busy) = self
            .cells
            .values()
            .find(|c| matches!(c.state, CellState::Computing | CellState::Queued))
        {
            bail!(
                "{} is still running; stop it before moving rows or columns",
                busy.name
            );
        }
        if let Some(live) = self.live_session() {
            bail!("{live} has a live session; end it before moving rows or columns");
        }
        let map_coord = |c: u32, r: u32| -> Option<(u32, u32)> {
            match axis {
                Axis::Rows => cell_map(r).map(|r| (c, r)),
                Axis::Cols => cell_map(c).map(|c| (c, r)),
            }
        };
        let map_corner = |c: u32, r: u32, c_far: bool, r_far: bool| -> (u32, u32) {
            match axis {
                Axis::Rows => (c, corner_map(r, r_far)),
                Axis::Cols => (corner_map(c, c_far), r),
            }
        };
        // Only this sheet's cells move.
        let map_name = |name: &str| -> Option<String> {
            match cell_coord(name) {
                _ if stay.contains(name) => Some(name.to_string()),
                Some((s, c, r)) if s == sheet => {
                    map_coord(c, r).map(|(c, r)| on_sheet(sheet, &a1_name(c, r)))
                }
                _ => Some(name.to_string()),
            }
        };

        // Plan every new address and source before touching disk.
        let mut plan: Vec<(String, Cell)> = Vec::new();
        let mut gone: Vec<String> = Vec::new();
        let mut removed = Removed::default();
        for cell in self.cells.values() {
            let Some(new_name) = map_name(&cell.name) else {
                gone.push(cell.name.clone());
                removed.cells.push(cell.clone());
                continue;
            };
            let mut moved = cell.clone();
            if let Some(src) = &cell.source {
                // A reference moves when it points into this sheet, as seen from its cell.
                let host = split_sheet(&cell.name).0;
                let in_scope = |written: Option<&str>| -> bool {
                    written.map_or(host, |w| self.sheets.target(w)) == sheet
                };
                let rewritten = remap_refs(src, &|c, r| map_coord(c, r), &map_corner, &in_scope);
                if rewritten != *src {
                    moved.source = Some(rewritten.clone());
                    moved.deps = parse_deps(moved.kind, def_body(&rewritten), &|d| {
                        self.qualify(d, Some(&moved.name))
                    })
                    .0;
                    removed.rewritten.push(Rewritten {
                        before: cell.name.clone(),
                        before_source: src.clone(),
                        after: new_name.clone(),
                        after_source: rewritten,
                    });
                }
            }
            moved.name = new_name;
            plan.push((cell.name.clone(), moved));
        }
        self.log_as(
            &by,
            format!(
                "moved {} {}",
                match axis {
                    Axis::Rows => "rows",
                    Axis::Cols => "columns",
                },
                if gone.is_empty() {
                    "(insert)"
                } else {
                    "(delete)"
                }
            ),
        );
        // Write each address over what it held; delete only addresses left empty.
        for name in &gone {
            self.store.delete_history(name)?;
        }
        let moves: Vec<(String, String)> = plan
            .iter()
            .filter(|(old, c)| *old != c.name)
            .map(|(old, c)| (old.clone(), c.name.clone()))
            .collect();
        self.store.move_histories(&moves)?;
        let landing: HashSet<&str> = plan.iter().map(|(_, c)| c.name.as_str()).collect();
        let emptied: Vec<String> = gone
            .iter()
            .chain(moves.iter().map(|(old, _)| old))
            .filter(|n| !landing.contains(n.as_str()))
            .cloned()
            .collect();
        self.store.delete_many(&emptied)?;
        let puts: Vec<(&Cell, Option<&Cell>)> = plan
            .iter()
            .filter(|(old, c)| *old != c.name || c.source != self.cells[old].source)
            .map(|(_, c)| (c, self.cells.get(&c.name)))
            .collect();
        self.store.put_many(&puts)?;
        // What each address that lost or took a cell read as.
        let told = |c: Option<&Cell>| c.map(|c| (c.value.clone(), c.state.clone()));
        let read_as: HashMap<String, _> = moves
            .iter()
            .flat_map(|(old, new)| [old, new])
            .map(|n| (n.clone(), told(self.cells.get(n))))
            .collect();
        // Rebuild the mirror from the plan; every address is fresh.
        let mut old_names: Vec<String> = self.cells.keys().cloned().collect();
        old_names.append(&mut gone);
        for name in old_names {
            self.remove(&name);
        }
        for (_, cell) in plan {
            self.put(cell);
        }
        self.run_gen.clear();
        self.watch_dirty = true;
        // Formulas and commands whose references moved recompute, so a lost row
        // or `{#REF!}` shows. So do those that read other rows in the same
        // place, as a sum of the top three does after a sort. Agent cells don't
        // re-run.
        let other: Vec<String> = read_as
            .into_iter()
            .filter(|(n, was)| told(self.cells.get(n)) != *was)
            .map(|(n, _)| n)
            .collect();
        let mut seen = HashSet::new();
        let roots: Vec<String> = removed
            .rewritten
            .iter()
            .map(|w| w.after.clone())
            .chain(other.iter().flat_map(|n| self.dependents_of(n)))
            .filter(|n| seen.insert(n.clone()))
            .filter(|n| {
                matches!(
                    self.cells.get(n).map(|c| c.kind),
                    Some(CellKind::Expr | CellKind::Command)
                )
            })
            .collect();
        if !roots.is_empty() {
            self.recompute(roots)?;
        }
        Ok(removed)
    }
}

/// The lanes and places of a fill, without the rows in `hidden`.
fn shown(
    dir: Fill,
    lanes: (u32, u32),
    along: (u32, u32),
    hidden: &HashSet<u32>,
) -> (Vec<u32>, Vec<u32>) {
    let every = |(from, to): (u32, u32)| (from..=to).collect();
    let rows = |(from, to): (u32, u32)| (from..=to).filter(|r| !hidden.contains(r)).collect();
    match dir {
        Fill::Down => (every(lanes), rows(along)),
        Fill::Right => (rows(lanes), every(along)),
    }
}

/// Split `{A2:A9.mark}` into the range and `.mark`, so fill and delete move
/// the corners and keep the suffix.
pub(super) fn split_range_meta(body: &str) -> (&str, &str) {
    match body.rsplit_once('.') {
        Some((range, m)) if range.contains(':') && expr::META.contains(&m) => {
            (range, &body[range.len()..])
        }
        _ => (body, ""),
    }
}

/// Whether a brace body is a formula's list of references (`{a, B2.mark}`)
/// rather than shell braces.
pub(super) fn is_ref_list(body: &str) -> bool {
    body.contains(',')
        && body.split(',').all(|it| {
            let (core, _) = expr::split_meta(it.trim());
            crate::model::ref_name(core).is_some()
        })
}

/// Whether the rewrite just wrote a deleted range (`{#REF!`), which takes no
/// suffix.
pub(super) fn rewritten_is_ref(out: &str) -> bool {
    out.ends_with("{#REF!")
}

/// Rewrite the references and ranges a formula makes without braces (`=B2*C2`,
/// `=SUM(B2:B9)`) through
/// `f`; None leaves one as written. In a command or a prompt a plain word is
/// only a word, so those pass through.
fn map_bare(src: &str, f: &dyn Fn(&str) -> Option<String>) -> String {
    if CellKind::of_source(src) != CellKind::Expr {
        return src.to_string();
    }
    // Past the `=` that makes it a formula.
    let at = src.find('=').map_or(0, |i| i + 1);
    let mut out = src[..at].to_string();
    let mut done = at;
    for span in expr::bare_refs(&src[at..]) {
        let (start, end) = (span.start + at, span.end + at);
        out.push_str(&src[done..start]);
        let written = &src[start..end];
        out.push_str(&f(written).unwrap_or_else(|| written.to_string()));
        done = end;
    }
    out.push_str(&src[done..]);
    out
}

/// Shift every A1 reference in a def source by (dcol, drow), as fill does.
/// A `$` anchor pins that axis; named cells are absolute and `${...}` is
/// shell syntax, so both pass through.
pub(super) fn shift_refs(src: &str, dcol: i64, drow: i64) -> String {
    // A ref the shift would push off the sheet stays as written. A sheet
    // prefix stays as written; its A1 part shifts, as in Excel.
    let shift_name = |name: &str| -> Option<String> {
        let (_, rest) = crate::model::ref_sheet(name)?;
        let prefix = &name.trim()[..name.trim().len() - rest.len()];
        Some(format!(
            "{prefix}{}",
            A1Ref::parse(rest)?.shifted(dcol, drow)?
        ))
    };
    let one = |item: &str| -> Option<String> {
        match expr::split_meta(item.trim()) {
            (a, Some(m)) => shift_name(a.trim()).map(|a| format!("{a}.{m}")),
            (a, None) => shift_name(a),
        }
    };
    // What's inside braces, or a reference or range without them.
    let shift = |body: &str| -> Option<String> {
        if is_ref_list(body) {
            // `{a, B2}`: a formula's list; each item shifts on its own.
            let items: Vec<String> = body
                .split(',')
                .map(|it| one(it).unwrap_or_else(|| it.trim().to_string()))
                .collect();
            let same = items
                .iter()
                .zip(body.split(','))
                .all(|(n, o)| n == o.trim());
            (!same).then(|| items.join(", "))
        } else if let Some((a, b)) = body.split_once(':') {
            let (a, b) = (a.trim(), b.trim());
            if A1Ref::parse(b).is_some() {
                // {A1:B3} is a range: shift both corners.
                match (shift_name(a), shift_name(b)) {
                    (Some(a), Some(b)) => Some(format!("{a}:{b}")),
                    _ => None,
                }
            } else {
                // {A2:file} is a form suffix on one ref.
                shift_name(a).map(|a| format!("{a}:{b}"))
            }
        } else {
            one(body)
        }
    };
    let src = map_bare(src, &shift);
    let mut out = String::new();
    let mut rest = src.as_str();
    while let Some(open) = rest.find('{') {
        let shell_var = rest[..open].ends_with('$');
        out.push_str(&rest[..=open]);
        rest = &rest[open + 1..];
        if shell_var {
            continue;
        }
        let Some(close) = rest.find('}') else { break };
        let (body, meta) = split_range_meta(&rest[..close]);
        out.push_str(&shift(body).unwrap_or_else(|| body.to_string()));
        out.push_str(meta);
        out.push('}');
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// A formula with its bare A1 references put on `sheet`: what it reads there,
/// it goes on reading from another sheet.
pub(super) fn refs_on(src: &str, sheet: &str) -> String {
    let on = |body: &str| -> Option<String> {
        let (first, _) = body.split_once(':').unwrap_or((body, ""));
        let (name, rest) = crate::model::ref_sheet(expr::split_meta(first.trim()).0)?;
        A1Ref::parse(rest)?;
        let body = body.trim();
        name.is_none()
            .then(|| format!("{}!{body}", crate::model::quote_sheet(sheet)))
    };
    let src = map_bare(src, &on);
    // Those in braces.
    let mut out = String::new();
    let mut rest = src.as_str();
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..=open]);
        rest = &rest[open + 1..];
        let Some(close) = rest.find('}') else { break };
        let body = &rest[..close];
        out.push_str(&on(body).unwrap_or_else(|| body.to_string()));
        rest = &rest[close..];
    }
    out.push_str(rest);
    out
}

/// What a cell sorts as: numbers before text, text case-insensitively.
#[derive(Debug, PartialEq)]
pub(super) enum SortKey {
    Num(f64),
    Text(String),
    Blank,
}

impl SortKey {
    fn of(value: &str) -> SortKey {
        if value.is_empty() {
            SortKey::Blank
        } else if let Some(n) = crate::expr::parse_number(value) {
            // As formulas read it: $1,200 and 5% sort as numbers.
            SortKey::Num(n)
        } else {
            SortKey::Text(value.to_lowercase())
        }
    }
}

impl Eq for SortKey {}

impl PartialOrd for SortKey {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SortKey {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        match (self, other) {
            (SortKey::Num(a), SortKey::Num(b)) => a.partial_cmp(b).unwrap_or(Equal),
            (SortKey::Num(_), SortKey::Text(_)) => Less,
            (SortKey::Text(_), SortKey::Num(_)) => Greater,
            (SortKey::Text(a), SortKey::Text(b)) => a.cmp(b),
            (SortKey::Blank, SortKey::Blank) => Equal,
            (SortKey::Blank, _) => Greater,
            (_, SortKey::Blank) => Less,
        }
    }
}

/// Rewrite every A1 reference in a source through a coordinate map, keeping
/// `$` anchors and suffixes. Range corners go through `corner`, which never
/// removes. A single ref to a removed cell becomes `{#REF!}` rather than
/// reading whatever moved into its address.
pub(super) fn remap_refs(
    src: &str,
    cell: &dyn Fn(u32, u32) -> Option<(u32, u32)>,
    corner: &dyn Fn(u32, u32, bool, bool) -> (u32, u32),
    in_scope: &dyn Fn(Option<&str>) -> bool,
) -> String {
    // A reference as written: its sheet prefix (kept as written) and A1 part.
    let parts = |name: &str| -> Option<(String, Option<String>, A1Ref)> {
        let name = name.trim();
        let (sheet, rest) = crate::model::ref_sheet(name)?;
        let r = A1Ref::parse(rest)?;
        Some((name[..name.len() - rest.len()].to_string(), sheet, r))
    };
    // Move a reference's A1 part, its prefix and anchors as written.
    let relabel = |name: &str, f: &dyn Fn(u32, u32) -> Option<(u32, u32)>| -> Option<String> {
        let (prefix, _, r) = parts(name)?;
        let (c, row) = f(r.col, r.row)?;
        let letters = a1_name(c, 1);
        let letters = letters.trim_end_matches('1');
        Some(format!(
            "{prefix}{}{letters}{}{row}",
            if r.col_fixed { "$" } else { "" },
            if r.row_fixed { "$" } else { "" }
        ))
    };
    // `relabel` a reference into the restructured sheet; others stay.
    let rename = |name: &str, f: &dyn Fn(u32, u32) -> Option<(u32, u32)>| -> Option<String> {
        let (_, sheet, _) = parts(name)?;
        if !in_scope(sheet.as_deref()) {
            return Some(name.trim().to_string());
        }
        relabel(name, f)
    };
    let is_ref = |name: &str| parts(name).is_some();
    let one = |item: &str| -> String {
        let item = item.trim();
        let (a, m) = expr::split_meta(item);
        let a = a.trim();
        match parts(a) {
            None => item.to_string(),
            Some(_) => match (rename(a, cell), m) {
                (Some(a), Some(m)) => format!("{a}.{m}"),
                (Some(a), None) => a,
                (None, _) => "#REF!".to_string(),
            },
        }
    };
    // What's inside braces, or a reference or range without them.
    let rewrite = |body: &str| -> Option<String> {
        if is_ref_list(body) {
            // `{a, B2}`: a formula's list; each item moves on its own.
            let items: Vec<String> = body.split(',').map(one).collect();
            let same = items
                .iter()
                .zip(body.split(','))
                .all(|(n, o)| n == o.trim());
            (!same).then(|| items.join(", "))
        } else if let Some((a, b)) = body.split_once(':') {
            let (a, b) = (a.trim(), b.trim());
            if let (Some((_, a_sheet, ra)), Some((_, _, rb))) = (parts(a), parts(b)) {
                // A range is in the first corner's sheet; the second shares it.
                if !in_scope(a_sheet.as_deref()) {
                    None
                } else {
                    // Which corner is the far edge on each axis: the larger
                    // index, or the second as written when they're level.
                    let (a_far, b_far) = (
                        (ra.col > rb.col, ra.row > rb.row),
                        (rb.col >= ra.col, rb.row >= ra.row),
                    );
                    let near_a = |c, r| Some(corner(c, r, a_far.0, a_far.1));
                    let near_b = |c, r| Some(corner(c, r, b_far.0, b_far.1));
                    match (relabel(a, &near_a), relabel(b, &near_b)) {
                        (Some(na), Some(nb)) => {
                            let (pa, pb) = (parts(&na).map(|p| p.2), parts(&nb).map(|p| p.2));
                            // A range whose far edge passed its near one, or
                            // left the sheet, was wholly deleted.
                            let empty = match (pa, pb) {
                                (Some(pa), Some(pb)) => {
                                    let (lo, hi) = if a_far.1 { (&pb, &pa) } else { (&pa, &pb) };
                                    let (lo_c, hi_c) =
                                        if a_far.0 { (&pb, &pa) } else { (&pa, &pb) };
                                    hi.row < lo.row || hi_c.col < lo_c.col
                                }
                                _ => true,
                            };
                            Some(if empty {
                                "#REF!".to_string()
                            } else {
                                format!("{na}:{nb}")
                            })
                        }
                        _ => None,
                    }
                }
            } else {
                rename(a, cell).map(|a| format!("{a}:{b}"))
            }
        } else {
            let (a, meta) = expr::split_meta(body.trim());
            is_ref(a).then(|| match (rename(a, cell), meta) {
                (Some(a), Some(m)) => format!("{a}.{m}"),
                (Some(a), None) => a,
                (None, _) => "#REF!".to_string(),
            })
        }
    };
    let src = map_bare(src, &rewrite);
    let mut out = String::new();
    let mut rest = src.as_str();
    while let Some(open) = rest.find('{') {
        let shell_var = rest[..open].ends_with('$');
        out.push_str(&rest[..=open]);
        rest = &rest[open + 1..];
        if shell_var {
            continue;
        }
        let Some(close) = rest.find('}') else { break };
        let (body, meta) = split_range_meta(&rest[..close]);
        out.push_str(&rewrite(body).unwrap_or_else(|| body.to_string()));
        if !rewritten_is_ref(&out) {
            out.push_str(meta);
        }
        out.push('}');
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}

/// Rewrite every reference that names sheet `from` (whatever its capitals):
/// to `to` when renamed, `#REF!` when the sheet is deleted (`to` is None).
/// Braced references move in every kind of source; a formula's bare
/// `Notes!A2` moves too, but never text inside its strings, and a command's or
/// prompt's plain words stay as written.
pub(super) fn retarget_sheet(src: &str, from: &str, to: Option<&str>) -> String {
    // `item` with its sheet prefix swapped; None when it doesn't name `from`.
    let swap = |item: &str| -> Option<String> {
        let (sheet, rest) = crate::model::ref_sheet(item.trim())?;
        if !sheet.is_some_and(|s| s.eq_ignore_ascii_case(from)) {
            return None;
        }
        Some(match to {
            Some(to) => format!("{}!{rest}", crate::model::quote_sheet(to)),
            None => "#REF!".to_string(),
        })
    };
    // A single ref, a suffixed one (`:raw`, `.code`) or a range whose second
    // corner may name the sheet too (`Notes!A1:Notes!A2`).
    let retarget = |body: &str| -> Option<String> {
        let swapped = swap(body)?;
        if to.is_none() {
            return Some("#REF!".to_string());
        }
        Some(match swapped.split_once(':') {
            Some((first, second)) => match swap(second) {
                Some(second) => format!("{first}:{second}"),
                None => swapped,
            },
            None => swapped,
        })
    };
    let src = map_bare(src, &retarget);
    let mut out = String::new();
    let mut rest = src.as_str();
    while let Some(open) = rest.find('{') {
        let shell_var = rest[..open].ends_with('$');
        out.push_str(&rest[..=open]);
        rest = &rest[open + 1..];
        let Some(close) = rest.find('}') else { break };
        let body = &rest[..close];
        let rewritten = if shell_var {
            body.to_string()
        } else if is_ref_list(body) {
            body.split(',')
                .map(|it| {
                    let (a, m) = expr::split_meta(it.trim());
                    match (swap(a), m, to) {
                        (Some(s), Some(m), Some(_)) => format!("{s}.{m}"),
                        (Some(s), _, _) => s,
                        (None, _, _) => it.trim().to_string(),
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            retarget(body).unwrap_or_else(|| body.to_string())
        };
        out.push_str(&rewritten);
        out.push('}');
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    out
}
