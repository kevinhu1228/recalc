//! What a chart draws: the cells of its ranges as named points and series of
//! numbers. The window draws it (`desktop/frontend/src/chart.ts`) and the
//! Excel export writes it, both from this.

use crate::expr;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Column,
    Bar,
    Line,
    Pie,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Column => "column",
            Kind::Bar => "bar",
            Kind::Line => "line",
            Kind::Pie => "pie",
        }
    }

    /// `column`, `Column chart`, `lines`.
    pub fn parse(text: &str) -> Result<Kind, String> {
        let t = text.trim().to_lowercase();
        let t = t.strip_suffix("chart").unwrap_or(&t).trim();
        match t.strip_suffix('s').unwrap_or(t) {
            "column" => Ok(Kind::Column),
            "bar" => Ok(Kind::Bar),
            "line" => Ok(Kind::Line),
            "pie" => Ok(Kind::Pie),
            _ => Err(format!(
                "a chart is column, bar, line or pie, not {:?}",
                text.trim()
            )),
        }
    }
}

/// A cell as a chart sees it.
#[derive(Debug, Clone, Default)]
pub struct Item {
    /// Its full name; empty for a gap.
    pub name: String,
    pub value: String,
    /// Typed in, not worked out.
    pub typed: bool,
    /// A formula, command or agent with no answer yet.
    pub pending: bool,
    /// The answers its answer type allows, in order.
    pub options: Vec<String>,
}

/// The first and last cell of a run in one row or column.
pub type Run = (String, String);

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Series {
    pub name: String,
    /// The cell its name is from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heading: Option<String>,
    pub values: Vec<Option<f64>>,
    /// The cells it draws or counts.
    pub cells: Run,
    /// A cell with a number, whose format the axis follows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub like: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Chart {
    pub kind: Kind,
    pub title: String,
    pub labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels_from: Option<Run>,
    pub series: Vec<Series>,
    /// The values are how many cells hold each label, not numbers in cells.
    pub counted: bool,
    /// Cells it draws are still being worked out.
    pub waiting: bool,
    /// Columns wide and rows tall, when the formula says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<(u32, u32)>,
}

/// A chart of words shows this many different ones; the rest are "Other".
const MOST_COUNTED: usize = 20;

fn number(v: &str) -> Option<f64> {
    let t = v.trim();
    let bare = t.trim_start_matches(['€', '£', '¥', '₹']);
    expr::parse_number(bare).filter(|n| n.is_finite())
}

/// An answer that says there is none, in a column of numbers or words.
fn nothing(v: &str) -> bool {
    let v = v.trim().to_lowercase();
    matches!(
        v.as_str(),
        "" | "not found" | "n/a" | "na" | "none" | "-" | "not stated"
    )
}

/// Ranges side by side as one table, row by row, and whether its series run
/// down the columns or across the rows, when the ranges themselves say.
pub fn table(blocks: Vec<Vec<Vec<Item>>>) -> Result<(Vec<Vec<Item>>, Option<bool>), String> {
    let mut blocks = blocks.into_iter();
    let Some(mut all) = blocks.next() else {
        return Err("nothing to draw".into());
    };
    let rest: Vec<_> = blocks.collect();
    if rest.is_empty() {
        return Ok((all, None));
    }
    let flat = all.len() == 1 && rest.iter().all(|b| b.len() == 1);
    let same_rows = rest.iter().all(|b| b.len() == all.len());
    let same_cols = rest.iter().all(|b| b[0].len() == all[0].len());
    if same_rows && !(flat && same_cols) {
        for block in rest {
            for (row, more) in all.iter_mut().zip(block) {
                row.extend(more);
            }
        }
        Ok((all, Some(true)))
    } else if same_cols {
        all.extend(rest.into_iter().flatten());
        Ok((all, Some(false)))
    } else {
        Err("the ranges of a chart need the same number of rows".into())
    }
}

/// A column of the table: what's in it, leaving its first cell aside when
/// that may be a heading.
#[derive(Clone, Copy, PartialEq)]
enum Holds {
    Numbers,
    Words,
    Nothing,
}

fn holds(cells: &[&Item]) -> Holds {
    let filled: Vec<&&Item> = cells.iter().filter(|c| !nothing(&c.value)).collect();
    if filled.is_empty() {
        // Not answered yet: numbers, until an answer says otherwise.
        return if cells.iter().any(|c| c.pending) {
            Holds::Numbers
        } else {
            Holds::Nothing
        };
    }
    let numbers = filled.iter().filter(|c| number(&c.value).is_some()).count();
    if numbers * 2 >= filled.len() {
        Holds::Numbers
    } else {
        Holds::Words
    }
}

/// Draw `rows` as `kind`: which cells are headings, which name the points and
/// which are numbers is read from the cells, as Excel does. A table with no
/// numbers is counted: how many cells hold each answer.
pub fn draw(
    kind: Kind,
    title: &str,
    mut rows: Vec<Vec<Item>>,
    down: Option<bool>,
    size: Option<(u32, u32)>,
) -> Chart {
    let waiting = rows.iter().flatten().any(|c| c.pending);
    // Blank rows at the ends aren't points.
    let blank = |r: &Vec<Item>| r.iter().all(|c| c.value.trim().is_empty() && !c.pending);
    while rows.last().is_some_and(blank) {
        rows.pop();
    }
    while rows.first().is_some_and(blank) {
        rows.remove(0);
    }
    let mut chart = Chart {
        kind,
        title: title.to_string(),
        labels: Vec::new(),
        labels_from: None,
        series: Vec::new(),
        counted: false,
        waiting,
        size,
    };
    if rows.is_empty() {
        return chart;
    }
    let (n, width) = (rows.len(), rows[0].len());
    // The table without its first row and column, where headings and names are.
    let inside: Vec<&Item> = rows
        .iter()
        .skip(usize::from(n > 1))
        .flat_map(|r| r.iter().skip(usize::from(width > 1)))
        .collect();
    let counted = holds(&inside) != Holds::Numbers
        && !(0..width).any(|c| {
            c > 0
                && holds(
                    &rows
                        .iter()
                        .skip(usize::from(n > 1))
                        .map(|r| &r[c])
                        .collect::<Vec<_>>(),
                ) == Holds::Numbers
        });
    let down = down.unwrap_or(width <= n || (counted && n > 1));
    if !down {
        rows = (0..width)
            .map(|c| rows.iter().map(|r| r[c].clone()).collect())
            .collect();
    }
    let (n, width) = (rows.len(), rows[0].len());
    let col =
        |c: usize, from: usize| -> Vec<&Item> { rows[from..].iter().map(|r| &r[c]).collect() };
    let head = usize::from(n > 1 && headed(&rows, counted));
    let values = first_values(&rows, head, counted);
    let run = |cells: &[&Item]| -> Run {
        let name = |c: Option<&&Item>| c.map(|c| c.name.clone()).unwrap_or_default();
        (name(cells.first()), name(cells.last()))
    };
    let heading =
        |c: usize| (head == 1 && !rows[0][c].value.trim().is_empty()).then(|| &rows[0][c]);
    let named = |c: usize, i: usize| -> (String, Option<String>) {
        match heading(c) {
            Some(h) => (h.value.trim().to_string(), Some(h.name.clone())),
            None if i == 0 => (String::new(), None),
            None => (format!("Series {}", i + 1), None),
        }
    };
    if counted {
        count(&mut chart, &rows, head, values, &named, &run);
        return chart;
    }
    if values == 1 {
        let names = col(0, head);
        chart.labels = names.iter().map(|c| c.value.trim().to_string()).collect();
        chart.labels_from = Some(run(&names));
    } else {
        chart.labels = (1..=n - head).map(|i| i.to_string()).collect();
    }
    for c in values..width {
        let cells = col(c, head);
        if holds(&cells) != Holds::Numbers {
            continue;
        }
        let (name, heading) = named(c, chart.series.len());
        chart.series.push(Series {
            name,
            heading,
            values: cells.iter().map(|c| number(&c.value)).collect(),
            cells: run(&cells),
            like: cells
                .iter()
                .find(|c| number(&c.value).is_some())
                .map(|c| c.name.clone()),
        });
    }
    chart
}

/// Whether the first row is headings.
fn headed(rows: &[Vec<Item>], counted: bool) -> bool {
    let (top, below) = (&rows[0], &rows[1..]);
    let from = usize::from(top.len() > 1);
    let over = &top[from..];
    if counted {
        // Words over words: a sheet's first row, a typed cell over answers that
        // were worked out, or a word that never comes up again over words that do.
        let first = over.iter().any(|c| {
            crate::model::cell_coord(expr::split_meta(&c.name).0).is_some_and(|(_, _, r)| r == 1)
        });
        let worked_out = |r: &Vec<Item>| r[from..].iter().any(|c| !c.typed && !c.name.is_empty());
        let stands_out = |i: usize| {
            let word = |c: &Item| c.value.trim().to_lowercase();
            let under: Vec<String> = below.iter().map(|r| word(&r[from + i])).collect();
            let kinds: std::collections::HashSet<&String> = under.iter().collect();
            !nothing(&over[i].value)
                && kinds.len() < under.len()
                && !kinds.contains(&word(&over[i]))
        };
        return first
            || (over.iter().all(|c| c.typed) && below.iter().any(worked_out))
            || (0..over.len()).all(stands_out);
    }
    let words = |c: &Item| !nothing(&c.value) && number(&c.value).is_none();
    let numbers_below =
        |i: usize| holds(&below.iter().map(|r| &r[from + i]).collect::<Vec<_>>()) == Holds::Numbers;
    if over
        .iter()
        .enumerate()
        .any(|(i, c)| words(c) && numbers_below(i))
    {
        return true;
    }
    // Years across the top: 2024, 2025, 2026 over the numbers for each.
    let years: Vec<f64> = over.iter().filter_map(|c| number(&c.value)).collect();
    let in_order = years.len() == over.len()
        && years
            .iter()
            .all(|y| (1900.0..=2100.0).contains(y) && y.fract() == 0.0)
        && years.windows(2).all(|w| w[1] - w[0] == 1.0);
    from == 1 && in_order && (over.len() > 1 || nothing(&top[0].value))
}

/// The first column drawn: 1 when the one before it names the points.
fn first_values(rows: &[Vec<Item>], head: usize, counted: bool) -> usize {
    if rows[0].len() == 1 {
        return 0;
    }
    if counted {
        return 1;
    }
    let names: Vec<&Item> = rows[head..].iter().map(|r| &r[0]).collect();
    if holds(&names) != Holds::Numbers || names.iter().all(|c| nothing(&c.value)) {
        return 1;
    }
    // Numbers that name the points: years, or 1, 2, 3 beside other numbers.
    let heading = rows[0][0].value.to_lowercase();
    let says = head == 1
        && [
            "year", "month", "week", "day", "quarter", "date", "no", "no.", "#", "id", "number",
        ]
        .contains(&heading.trim());
    let at: Vec<f64> = names.iter().filter_map(|c| number(&c.value)).collect();
    let steady = at.len() == names.len()
        && at.len() > 2
        && at.windows(2).all(|w| w[1] - w[0] == 1.0)
        && (at[0] == 0.0 || at[0] == 1.0 || (1900.0..=2100.0).contains(&at[0]));
    usize::from(says || steady)
}

fn count(
    chart: &mut Chart,
    rows: &[Vec<Item>],
    head: usize,
    from: usize,
    named: &dyn Fn(usize, usize) -> (String, Option<String>),
    run: &dyn Fn(&[&Item]) -> Run,
) {
    chart.counted = true;
    let column = |c: usize| -> Vec<&Item> { rows[head..].iter().map(|r| &r[c]).collect() };
    let drawn: Vec<usize> = (from..rows[0].len())
        .filter(|c| holds(&column(*c)) == Holds::Words)
        .collect();
    // An answer type's options come in its order; other words as they come.
    let mut labels: Vec<String> = Vec::new();
    let mut add = |word: &str| {
        let word = word.trim();
        if !word.is_empty() && !labels.iter().any(|l| l.eq_ignore_ascii_case(word)) {
            labels.push(word.to_string());
        }
    };
    let cells: Vec<&Item> = drawn.iter().flat_map(|c| column(*c)).collect();
    let used = |o: &&String| cells.iter().any(|c| c.value.trim().eq_ignore_ascii_case(o));
    for option in cells.iter().flat_map(|c| &c.options).filter(used) {
        add(option);
    }
    for cell in &cells {
        add(first_line(&cell.value));
    }
    let more = labels.split_off(labels.len().min(MOST_COUNTED));
    for c in drawn {
        let cells = column(c);
        let how_many = |label: &str| {
            cells
                .iter()
                .filter(|c| first_line(&c.value).trim().eq_ignore_ascii_case(label))
                .count() as f64
        };
        let mut values: Vec<Option<f64>> = labels.iter().map(|l| Some(how_many(l))).collect();
        if !more.is_empty() {
            values.push(Some(more.iter().map(|l| how_many(l)).sum()));
        }
        let (name, heading) = named(c, chart.series.len());
        chart.series.push(Series {
            name,
            heading,
            values,
            cells: run(&cells),
            like: None,
        });
    }
    if !more.is_empty() {
        labels.push(format!("Other ({})", more.len()));
    }
    chart.labels = labels;
}

fn first_line(v: &str) -> &str {
    v.trim_start().lines().next().unwrap_or("")
}

/// The kind that suits a chart nobody has chosen one for: a line through time,
/// bars for long names, else columns.
pub fn suits(chart: &Chart) -> Kind {
    let labels: Vec<&String> = chart.labels.iter().filter(|l| !l.is_empty()).collect();
    if chart.counted {
        return Kind::Column;
    }
    if chart.labels_from.is_some() && labels.len() > 2 && labels.iter().all(|l| is_time(l)) {
        return Kind::Line;
    }
    let long = labels.iter().filter(|l| l.chars().count() > 12).count();
    if chart.series.len() == 1 && labels.len() > 4 && long * 2 > labels.len() {
        return Kind::Bar;
    }
    Kind::Column
}

fn is_time(label: &str) -> bool {
    let t = label.trim();
    let year = |s: &str| s.len() == 4 && s.parse::<u32>().is_ok_and(|y| (1900..=2100).contains(&y));
    let month = |s: &str| {
        s.len() >= 3
            && expr::dates::MONTHS
                .iter()
                .any(|m| m.to_lowercase().starts_with(&s.to_lowercase()))
    };
    let quarter = |s: &str| matches!(s.to_uppercase().as_str(), "Q1" | "Q2" | "Q3" | "Q4");
    if expr::dates::parse(t).is_some() || year(t) || month(t) || quarter(t) {
        return true;
    }
    match t.split([' ', '-', '/']).collect::<Vec<_>>()[..] {
        [a, b] => {
            (month(a) || quarter(a)) && year(b)
                || year(a) && (quarter(b) || b.parse::<u32>().is_ok_and(|m| (1..=12).contains(&m)))
                || a.eq_ignore_ascii_case("week") && b.parse::<u32>().is_ok()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A table as typed at A1, cells apart by `|`.
    fn typed(text: &str) -> Vec<Vec<Item>> {
        text.lines()
            .enumerate()
            .map(|(r, line)| {
                line.split('|')
                    .enumerate()
                    .map(|(c, v)| Item {
                        name: crate::model::a1_name(c as u32 + 1, r as u32 + 1),
                        value: v.trim().into(),
                        typed: true,
                        ..Item::default()
                    })
                    .collect()
            })
            .collect()
    }

    fn chart(text: &str) -> Chart {
        draw(Kind::Column, "", typed(text), None, None)
    }

    fn names(c: &Chart) -> Vec<&str> {
        c.series.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn a_table_with_headings_and_names() {
        let c = chart("Region|Q1|Q2\nNorth|$1,200|5\nSouth|80|n/a\n||");
        assert_eq!(c.labels, ["North", "South"]);
        assert_eq!(names(&c), ["Q1", "Q2"]);
        assert_eq!(c.series[0].values, [Some(1200.0), Some(80.0)]);
        assert_eq!(c.series[1].values, [Some(5.0), None], "no number is a gap");
        assert_eq!(c.series[0].cells, ("B2".into(), "B3".into()));
        assert_eq!(c.labels_from, Some(("A2".into(), "A3".into())));
    }

    #[test]
    fn a_table_with_none_and_one_that_runs_across() {
        let c = chart("5\n7\n9");
        assert_eq!((c.labels.len(), names(&c)), (3, vec![""]));
        let c = chart("North|5\nSouth|7");
        assert_eq!(c.labels, ["North", "South"]);
        // Months along the top, a row for each region.
        let c = chart("|Jan|Feb|Mar\nNorth|1|2|3\nSouth|4|5|6");
        assert_eq!(c.labels, ["Jan", "Feb", "Mar"]);
        assert_eq!(names(&c), ["North", "South"]);
        assert_eq!(c.series[1].values, [Some(4.0), Some(5.0), Some(6.0)]);
        assert_eq!(c.series[1].cells, ("B3".into(), "D3".into()));
    }

    #[test]
    fn years_name_points_down_the_side_and_across_the_top() {
        let c = chart("Year|Sales\n2023|10\n2024|12\n2025|15");
        assert_eq!(
            (c.labels.join(" "), names(&c)),
            ("2023 2024 2025".into(), vec!["Sales"])
        );
        let c = chart("2023|10\n2024|12\n2025|15");
        assert_eq!(c.labels, ["2023", "2024", "2025"]);
        let c = chart("Item|2024|2025\nRent|10|11\nPay|12|13\nTax|14|15");
        assert_eq!((c.labels.len(), names(&c)), (3, vec!["2024", "2025"]));
        // Two columns of plain numbers are two series.
        assert_eq!(chart("Width|Height\n4|10\n9|12\n2|15").series.len(), 2);
    }

    #[test]
    fn words_among_numbers_are_left_out_and_words_alone_are_counted() {
        let c = chart("Vendor|Risk|Price\nAcme|High|10\nBolt|Low|20\nCrow|High|30");
        assert_eq!((names(&c), c.counted), (vec!["Price"], false));
        let c = chart("Vendor|Risk\nAcme|High\nBolt|Low\nCrow|high");
        assert!(c.counted);
        assert_eq!(c.labels, ["High", "Low"]);
        assert_eq!(
            (names(&c), &c.series[0].values),
            (vec!["Risk"], &vec![Some(2.0), Some(1.0)])
        );
        assert_eq!(c.series[0].cells, ("B2".into(), "B4".into()));
        // Further down the sheet, a heading is a word that isn't an answer.
        let lower = |text: &str| {
            let mut t = typed(text);
            for c in t.iter_mut().flatten() {
                let (_, col, row) = crate::model::cell_coord(&c.name).unwrap();
                c.name = crate::model::a1_name(col, row + 7);
            }
            draw(Kind::Column, "", t, None, None)
        };
        assert_eq!(lower("Risk\nHigh\nLow\nHigh").labels, ["High", "Low"]);
        assert_eq!(lower("High\nLow\nHigh").labels, ["High", "Low"]);
        assert_eq!(lower("High\nLow\nHigh").series[0].values[0], Some(2.0));
        // One answer each for three questions, wider than it is tall.
        let c = chart("Doc|a|b|c\nx|Yes|No|No\ny|Yes|Yes|No");
        assert_eq!((c.labels.len(), c.series.len()), (2, 3));
        // An answer type's options keep their order, whichever came first.
        let mut t = typed("Risk\nLow\nHigh\nLow");
        t[1][0].options = vec!["High".into(), "Medium".into(), "Low".into()];
        assert_eq!(draw(Kind::Pie, "", t, None, None).labels, ["High", "Low"]);
        // Free text folds its tail.
        let many: String = (0..30).map(|i| format!("reason {i}x\n")).collect();
        let c = chart(&format!("Why\n{many}"));
        assert_eq!(c.labels.last().unwrap(), "Other (10)");
        assert_eq!(c.series[0].values.last(), Some(&Some(10.0)));
    }

    #[test]
    fn answers_not_in_yet_keep_their_place() {
        let mut t = typed("Vendor|Price|Days\nAcme|10|\nBolt||\nCrow||");
        for row in &mut t[1..] {
            for c in &mut row[1..] {
                c.typed = false;
                c.pending = c.value.is_empty();
            }
        }
        let c = draw(Kind::Bar, "", t, None, None);
        assert!(c.waiting);
        assert_eq!(names(&c), ["Price", "Days"]);
        assert_eq!(c.labels.len(), 3);
        assert_eq!(c.series[0].values, [Some(10.0), None, None]);
        // Nothing to draw is an empty chart, not a crash.
        for empty in ["", "|", "|\n|"] {
            assert!(chart(empty).series.is_empty());
        }
    }

    #[test]
    fn ranges_join_side_by_side_or_one_under_another() {
        let part = |text: &str| typed(text);
        let (t, down) = table(vec![part("a\nb"), part("1|2\n3|4")]).unwrap();
        assert_eq!((t[0].len(), t.len(), down), (3, 2, Some(true)));
        let (t, down) = table(vec![part("a|b|c"), part("1|2|3")]).unwrap();
        assert_eq!((t.len(), down), (2, Some(false)));
        let c = draw(Kind::Line, "", t, down, None);
        assert_eq!(c.labels, ["a", "b", "c"]);
        assert!(
            table(vec![part("a\nb"), part("1\n2\n3")]).is_ok(),
            "stacked"
        );
        assert!(table(vec![part("a|x\nb|y"), part("1\n2\n3")]).is_err());
    }

    #[test]
    fn the_kind_suits_the_points() {
        assert_eq!(suits(&chart("M|n\nJan|1\nFeb|2\nMar|3")), Kind::Line);
        assert_eq!(
            suits(&chart("M|n\n2026-01-01|1\n2026-02-01|2\n2026-03-01|3")),
            Kind::Line
        );
        assert_eq!(
            suits(&chart("M|n\nQ1 2026|1\nQ2 2026|2\nQ3 2026|3")),
            Kind::Line
        );
        assert_eq!(suits(&chart("M|n\nNorth|1\nSouth|2\nEast|3")), Kind::Column);
        let long: String = (0..6)
            .map(|i| format!("Northwind Traders {i}|{i}\n"))
            .collect();
        assert_eq!(suits(&chart(&format!("Vendor|n\n{long}"))), Kind::Bar);
    }
}
