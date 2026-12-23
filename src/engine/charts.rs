//! Charts on the grid. Each is a formula cell, `= chart("column", "Title",
//! A1:B9)`, drawn over the grid with its corner at that cell.

use super::*;
use crate::chart::{self, Chart, Item, Kind};
use crate::expr::ChartChange;

/// The columns and rows a chart covers when its formula doesn't say.
pub const USUAL_SIZE: (u32, u32) = (4, 12);

/// Filled cells: of a sheet, by (column, row).
type Filled = HashSet<(u32, u32)>;

impl Engine {
    /// Whether the cell is a chart, drawable or not yet.
    pub fn is_chart(&self, name: &str) -> bool {
        self.cells.get(name).is_some_and(chart_cell)
    }

    /// The chart cell `name` draws; None for any other cell, and while its
    /// formula is in error.
    pub fn chart(&self, name: &str) -> Option<Chart> {
        let cell = self.cells.get(name).filter(|c| chart_cell(c))?;
        if matches!(cell.state, CellState::Error(_)) {
            return None;
        }
        let body = def_body(cell.source.as_deref()?);
        let ast = expr::parse(body).ok()?;
        let look = |dep: &str| self.formula_lookup(&self.qualify(dep, Some(name)));
        let spec = expr::chart_spec(&ast, &look)?.ok()?;
        self.draw(&spec, Some(name)).ok()
    }

    fn draw(&self, spec: &expr::ChartSpec, host: Option<&str>) -> Result<Chart, String> {
        let blocks = spec
            .ranges
            .iter()
            .map(|r| {
                r.cells
                    .chunks(r.cols)
                    .map(|row| row.iter().map(|c| self.item(c, host)).collect())
                    .collect()
            })
            .collect();
        let (rows, down) = chart::table(blocks)?;
        Ok(chart::draw(spec.kind, &spec.title, rows, down, spec.size))
    }

    fn item(&self, written: &str, host: Option<&str>) -> Item {
        let name = self.qualify(written, host);
        let (base, meta) = expr::split_meta(&name);
        let Some(cell) = self.cells.get(base) else {
            // As a cell typed in and cleared: blank either way.
            return Item {
                name,
                typed: true,
                ..Item::default()
            };
        };
        let value = self.formula_lookup(&name);
        let waiting = value == expr::PENDING;
        Item {
            typed: cell.kind == CellKind::Literal,
            pending: waiting || (value.is_empty() && cell.kind == CellKind::AgentCall),
            value: if waiting || value == expr::FAILED || value.starts_with(expr::BROKEN) {
                String::new()
            } else {
                value
            },
            options: match &cell.answer_type {
                Some(t) if meta.is_none() && t.kind == AnswerKind::Choice => t.options.clone(),
                Some(t) if meta.is_none() && t.kind == AnswerKind::YesNo => {
                    vec!["Yes".into(), "No".into()]
                }
                _ => Vec::new(),
            },
            name,
        }
    }

    /// The sheet's filled cells, and its charts with the block each covers.
    fn laid_out(&self, sheet: Option<&str>) -> (Filled, Vec<[u32; 4]>) {
        let (mut filled, mut charts) = (HashSet::new(), Vec::new());
        for c in self.cells.values() {
            let Some((s, col, row)) = cell_coord(&c.name) else {
                continue;
            };
            if s != sheet {
                continue;
            }
            if chart_cell(c) {
                let (w, h) = self
                    .chart(&c.name)
                    .and_then(|c| c.size)
                    .unwrap_or(USUAL_SIZE);
                charts.push([col, row, col + w - 1, row + h - 1]);
            } else if c.source.is_some() || !c.value.trim().is_empty() {
                filled.insert((col, row));
            }
        }
        (filled, charts)
    }

    /// A new chart of the cells selected, `from` to `to`: the cell to put it
    /// in and its formula. One cell means the table around it, a column of
    /// numbers takes the names beside it, and it goes right of what's on the
    /// sheet, under any charts there.
    pub fn new_chart(&self, from: &str, to: &str, kind: Option<Kind>) -> Result<(String, String)> {
        let (Some((sheet, c1, r1)), Some((s2, c2, r2))) = (cell_coord(from), cell_coord(to)) else {
            bail!("select cells on the grid to chart");
        };
        if sheet != s2 {
            bail!("a chart's cells need to be on one sheet");
        }
        let (filled, charts) = self.laid_out(sheet);
        let mut area = [c1.min(c2), r1.min(r2), c1.max(c2), r1.max(r2)];
        if from == to {
            area = around(&filled, area);
        }
        let area = trimmed(&filled, area).ok_or_else(|| {
            anyhow::anyhow!("nothing to chart there: select some numbers, or a column of answers")
        })?;
        let range = |[c1, r1, c2, r2]: [u32; 4]| format!("{}:{}", a1_name(c1, r1), a1_name(c2, r2));
        let read = |ranges: &str, kind: Kind| -> Result<Chart, String> {
            let src = format!("chart(\"{}\", \"\", {ranges})", kind.name());
            let host = on_sheet(sheet, "A1");
            let look = |dep: &str| self.formula_lookup(&self.qualify(dep, Some(&host)));
            let spec = expr::chart_spec(&expr::parse(&src)?, &look).expect("a chart")?;
            self.draw(&spec, Some(&host))
        };
        let refuse = |e: String| anyhow::anyhow!(e);
        let mut ranges = range(area);
        let mut drawn = read(&ranges, Kind::Column).map_err(refuse)?;
        if !drawn.counted && drawn.labels_from.is_none() && !drawn.series.is_empty() {
            // Numbers alone: the first column of words left of them names them.
            let table = around(&filled, area);
            for col in table[0]..area[0] {
                let named = format!("{}, {ranges}", range([col, area[1], col, area[3]]));
                match read(&named, Kind::Column) {
                    Ok(c) if c.labels_from.is_some() && c.series.len() == drawn.series.len() => {
                        (ranges, drawn) = (named, c);
                        break;
                    }
                    _ => {}
                }
            }
        }
        if drawn.series.is_empty() {
            bail!("no numbers or answers to chart in {ranges}");
        }
        let kind = kind.unwrap_or_else(|| chart::suits(&drawn));
        let title = match &drawn.series[..] {
            [one] => one.name.as_str(),
            _ => "",
        };
        let source = format!(
            "= chart(\"{}\", {}, {ranges})",
            kind.name(),
            expr::quoted(title)
        );
        // Below row 1, which holds the headings.
        let col = filled.iter().map(|(c, _)| *c).max().unwrap_or(0) + 2;
        let mut row = 2;
        while let Some(over) = charts
            .iter()
            .find(|c| c[2] >= col && c[1] < row + USUAL_SIZE.1 && c[3] >= row)
        {
            row = over[3] + 2;
        }
        Ok((on_sheet(sheet, &a1_name(col, row)), source))
    }

    /// Change a chart's kind, title or size. Returns how it was, for undo.
    pub fn restyle_chart(&mut self, name: &str, change: &ChartChange, by: Actor) -> Result<Was> {
        let source = self
            .cells
            .get(name)
            .and_then(|c| c.source.as_deref())
            .and_then(|s| expr::rewrite_chart(def_body(s), change));
        let Some(source) = source else {
            bail!("{name} isn't a chart");
        };
        let was = self.was(name);
        self.set(name, &format!("= {source}"), by)?;
        Ok(was)
    }

    /// Move a chart to the empty cell `to`. It goes on drawing the same cells.
    pub fn move_chart(&mut self, name: &str, to: &str, by: Actor) -> Result<Vec<Was>> {
        if !self.is_chart(name) {
            bail!("{name} isn't a chart");
        }
        if name == to {
            return Ok(Vec::new());
        }
        if cell_coord(to).map(|c| c.0) != cell_coord(name).map(|c| c.0) {
            bail!("a chart moves within its sheet");
        }
        if self
            .cells
            .get(to)
            .is_some_and(|c| c.source.is_some() || !c.value.is_empty())
        {
            bail!("{to} has something in it; a chart's corner needs an empty cell");
        }
        let source = self.content(name).unwrap_or_default();
        let was = vec![self.was(name), self.was(to)];
        self.delete_many(&[name.to_string()], by.clone())?;
        if self.set(to, &source, by.clone()).is_err() {
            // Back where it was: it would have drawn itself.
            self.restore(&was, by)?;
            bail!("{to} is one of the cells the chart draws; put it beside them");
        }
        Ok(was)
    }

    /// Move the charts whose corner is in column `col` or past it one column
    /// right, so the column can be filled. Returns undo pairs.
    pub fn clear_of_charts(
        &mut self,
        sheet: Option<&str>,
        col: u32,
        by: Actor,
    ) -> Result<Vec<Was>> {
        let mut at: Vec<(u32, u32)> = self
            .cells
            .values()
            .filter(|c| chart_cell(c))
            .filter_map(|c| cell_coord(&c.name))
            .filter(|(s, c, _)| *s == sheet && *c >= col)
            .map(|(_, c, r)| (c, r))
            .collect();
        if !at.iter().any(|(c, _)| *c == col) {
            return Ok(Vec::new());
        }
        at.sort_unstable();
        // Every move is possible before any is made.
        for (c, r) in &at {
            let to = on_sheet(sheet, &a1_name(c + 1, *r));
            let empty = |c: &Cell| c.source.is_none() && c.value.is_empty();
            if !(self.is_chart(&to) || self.cells.get(&to).is_none_or(empty)) {
                bail!("the chart in {} is in the way, with something beside it: move the chart, or pick another column", on_sheet(sheet, &a1_name(*c, *r)));
            }
        }
        let mut was = Vec::new();
        for (c, r) in at.into_iter().rev() {
            let name = |c: u32| on_sheet(sheet, &a1_name(c, r));
            let moved = self.move_chart(&name(c), &name(c + 1), by.clone());
            match moved {
                Ok(w) => was.extend(w),
                Err(e) => {
                    self.restore(&once(was), by)?;
                    return Err(e);
                }
            }
        }
        Ok(once(was))
    }

    /// Charts that stay where they are when the rows in `dest` are sorted: one
    /// beside the table isn't part of a row. In a column where those rows hold
    /// anything else, charts move with their rows, so no two cells meet.
    pub(super) fn sorted_past(
        &self,
        sheet: Option<&str>,
        dest: &HashMap<u32, u32>,
    ) -> HashSet<String> {
        let (mut charts, mut table) = (Vec::new(), HashSet::new());
        for c in self.cells.values() {
            let Some((s, col, row)) = cell_coord(&c.name) else {
                continue;
            };
            if s != sheet {
                continue;
            }
            if chart_cell(c) {
                charts.push((col, c.name.clone()));
            } else if dest.contains_key(&row) {
                table.insert(col);
            }
        }
        charts.retain(|(col, _)| !table.contains(col));
        charts.into_iter().map(|(_, name)| name).collect()
    }
}

/// Undo pairs with each cell once, as it first was.
fn once(mut was: Vec<Was>) -> Vec<Was> {
    let mut seen = HashSet::new();
    was.retain(|w| seen.insert(w.name.clone()));
    was
}

fn chart_cell(c: &Cell) -> bool {
    c.kind == CellKind::Expr && c.source.as_deref().is_some_and(draws)
}

/// Whether a formula is a chart: `= chart(…)`.
pub(super) fn draws(source: &str) -> bool {
    let body = def_body(source).trim_start();
    CellKind::of_source(source) == CellKind::Expr
        && body
            .get(..5)
            .is_some_and(|w| w.eq_ignore_ascii_case("chart"))
        && body[5..].trim_start().starts_with('(')
}

/// `area` grown over the filled cells that touch it, as far as they go.
fn around(filled: &Filled, mut a: [u32; 4]) -> [u32; 4] {
    loop {
        let any = |cs: std::ops::RangeInclusive<u32>, rs: std::ops::RangeInclusive<u32>| {
            cs.clone()
                .any(|c| rs.clone().any(|r| filled.contains(&(c, r))))
        };
        let (left, right) = (a[0].saturating_sub(1).max(1), a[2] + 1);
        let (top, bottom) = (a[1].saturating_sub(1).max(1), a[3] + 1);
        let grown = [
            if a[0] > 1 && any(left..=left, top..=bottom) {
                left
            } else {
                a[0]
            },
            if a[1] > 1 && any(left..=right, top..=top) {
                top
            } else {
                a[1]
            },
            if any(right..=right, top..=bottom) {
                right
            } else {
                a[2]
            },
            if any(left..=right, bottom..=bottom) {
                bottom
            } else {
                a[3]
            },
        ];
        if grown == a {
            return a;
        }
        a = grown;
    }
}

/// `area` without the blank rows and columns at its edges.
fn trimmed(filled: &Filled, a: [u32; 4]) -> Option<[u32; 4]> {
    let inside: Vec<&(u32, u32)> = filled
        .iter()
        .filter(|(c, r)| (a[0]..=a[2]).contains(c) && (a[1]..=a[3]).contains(r))
        .collect();
    Some([
        inside.iter().map(|p| p.0).min()?,
        inside.iter().map(|p| p.1).min()?,
        inside.iter().map(|p| p.0).max()?,
        inside.iter().map(|p| p.1).max()?,
    ])
}
