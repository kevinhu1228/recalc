//! Excel export: numbers, dates and text as such, with formatting, and
//! formulas as formulas where Excel has the same ones (the last value beside
//! each); a citation or review mark becomes the cell's note.

use recalc::chart::{Chart, Kind, Run};
use recalc::engine::{Engine, USUAL_SIZE};
use recalc::expr;
use recalc::model::{
    cell_coord, Align, Cell, CellKind, CellState, Fill, Format, MarkKind, NumFormat,
};
use rust_xlsxwriter::{
    Chart as XChart, ChartAxisLabelPosition, ChartEmptyCells, ChartFont, ChartLegendPosition,
    ChartLine, ChartType, Color, Format as XFormat, FormatAlign, Formula, Note, Workbook,
    Worksheet,
};
use std::collections::BTreeMap;
use std::path::Path;

/// The fills as the light theme paints them.
fn fill_color(fill: Fill) -> Color {
    match fill {
        Fill::Yellow => Color::RGB(0xFFF3BF),
        Fill::Green => Color::RGB(0xDCF3E4),
        Fill::Blue => Color::RGB(0xDDE9FB),
        Fill::Red => Color::RGB(0xFBE0E0),
        Fill::Purple => Color::RGB(0xEBE3FB),
        Fill::Gray => Color::RGB(0xECECEF),
    }
}

/// The symbol Excel shows for a currency code; others are written as the code.
fn currency_prefix(code: Option<&str>) -> String {
    let sym = match code.unwrap_or("USD") {
        "USD" => "$",
        "EUR" => "€",
        "GBP" => "£",
        "JPY" | "CNY" => "¥",
        "INR" => "₹",
        "KRW" => "₩",
        "CAD" => "CA$",
        "AUD" => "A$",
        other => return format!("\"{other} \""),
    };
    format!("\"{sym}\"")
}

/// `#,##0.00` with `decimals` places (two when unset).
fn places(decimals: Option<u8>) -> String {
    match decimals.unwrap_or(2) {
        0 => String::new(),
        d => format!(".{}", "0".repeat(d as usize)),
    }
}

/// A cell's format as Excel's, with the fill its highlights give `value` now.
fn xformat(f: &Format, value: &str) -> XFormat {
    let mut x = XFormat::new();
    if f.bold {
        x = x.set_bold();
    }
    if f.italic {
        x = x.set_italic();
    }
    x = match f.align {
        Some(Align::Center) => x.set_align(FormatAlign::Center),
        Some(Align::Right) => x.set_align(FormatAlign::Right),
        Some(Align::Left) => x.set_align(FormatAlign::Left),
        None => x,
    };
    x = match f.num {
        Some(NumFormat::Integer) => x.set_num_format("#,##0"),
        Some(NumFormat::Number) => x.set_num_format(format!("#,##0{}", places(f.decimals))),
        Some(NumFormat::Currency) => x.set_num_format(format!(
            "{}#,##0{}",
            currency_prefix(f.currency.as_deref()),
            places(f.decimals)
        )),
        Some(NumFormat::Percent) => x.set_num_format(format!("0{}%", places(f.decimals))),
        Some(NumFormat::Text | NumFormat::Date) | None => x,
    };
    if f.wrap {
        x = x.set_text_wrap();
    }
    if let Some(fill) = f.fill_for(value) {
        x = x.set_background_color(fill_color(fill));
    }
    x
}

/// The value as a number, when a number preset applies and it parses.
fn numeric(cell: &Cell) -> Option<f64> {
    let num = cell.format.as_ref()?.num?;
    if !matches!(
        num,
        NumFormat::Integer | NumFormat::Number | NumFormat::Currency | NumFormat::Percent
    ) {
        return None;
    }
    let cleaned: String = cell
        .value
        .trim()
        .chars()
        .filter(|c| !matches!(c, ',' | '$' | '%' | ' '))
        .collect();
    let n: f64 = cleaned.parse().ok()?;
    // As the grid shows it: 0.125 and 12.5 are both 12.5%, unless the format
    // says it's a ratio.
    let ratio = cell.format.as_ref().is_some_and(|f| f.ratio) || n.abs() <= 1.0;
    Some(
        if num == NumFormat::Percent && (cell.value.contains('%') || !ratio) {
            n / 100.0
        } else {
            n
        },
    )
}

/// What Excel should hold for a value, and the number format that shows it as
/// it was written, when the cell has none of its own.
enum Typed {
    Num(f64, Option<String>),
    Bool(bool),
    Text,
}

fn typed(cell: &Cell) -> Typed {
    if let Some(n) = numeric(cell) {
        return Typed::Num(n, None);
    }
    let v = cell.value.trim();
    if cell.format.as_ref().and_then(|f| f.num) == Some(NumFormat::Text) {
        return Typed::Text;
    }
    if let Some(d) = expr::dates::parse(v).filter(|d| expr::dates::iso(*d) == v) {
        return Typed::Num(d as f64, Some("yyyy\\-mm\\-dd".into()));
    }
    match v {
        "true" => return Typed::Bool(true),
        "false" => return Typed::Bool(false),
        _ => {}
    }
    let Some(n) = expr::parse_number(v) else {
        return Typed::Text;
    };
    let digits = v.trim_end_matches('%').split_once('.');
    let places = digits.map_or(String::new(), |(_, d)| format!(".{}", "0".repeat(d.len())));
    if v.ends_with('%') {
        Typed::Num(n, Some(format!("0{places}%")))
    } else if v.contains('$') {
        Typed::Num(n, Some(format!("\"$\"#,##0{places}")))
    } else if v.contains(',') {
        Typed::Num(n, Some(format!("#,##0{places}")))
    } else if expr::fmt_num(n) == v {
        Typed::Num(n, None)
    } else {
        // 007, 1e5: how it's written is part of it.
        Typed::Text
    }
}

/// What Excel shows for an error.
fn excel_error(why: &str) -> &'static str {
    if why.contains("division by zero") {
        "#DIV/0!"
    } else if why.contains("#N/A") || why.contains("not found in range") {
        "#N/A"
    } else if why.contains("#REF!") {
        "#REF!"
    } else if why.contains("#NUM!") {
        "#NUM!"
    } else {
        "#VALUE!"
    }
}

/// Write one cell: its formula, if Excel can have it, or its value.
fn put(
    sheet: &mut Worksheet,
    (row, col): (u32, u16),
    cell: &Cell,
    tabs: &expr::Tabs,
) -> Result<(), String> {
    let own = cell.format.as_ref();
    let mut look = own.map(|f| xformat(f, &cell.value));
    let failed = cell.failed_formula();
    let value = failed.map_or_else(|| typed(cell), |_| Typed::Text);
    if let Typed::Num(_, Some(shown)) = &value {
        if own.and_then(|f| f.num).is_none_or(|n| n == NumFormat::Date) {
            look = Some(look.unwrap_or_default().set_num_format(shown));
        }
    }
    // One in error goes as it is, to show Excel's own; not one that goes round
    // in a circle, which Excel warns about on opening.
    let live = cell.state == CellState::Ok || failed.is_some_and(|why| !why.starts_with("cycle"));
    let formula = (cell.kind == CellKind::Expr && live)
        .then(|| {
            expr::for_excel(
                cell.source.as_deref()?.trim_start().strip_prefix('=')?,
                tabs,
            )
        })
        .flatten();
    let look = look.unwrap_or_default();
    let done = match (formula, value) {
        (Some(f), v) => {
            let result = match v {
                Typed::Num(n, _) => n.to_string(),
                Typed::Bool(b) => b.to_string().to_uppercase(),
                Typed::Text => match failed {
                    Some(why) => excel_error(why).into(),
                    None => cell.value.clone(),
                },
            };
            let f = Formula::new(f).set_result(result);
            sheet.write_formula_with_format(row, col, f, &look)
        }
        (None, Typed::Num(n, _)) => sheet.write_number_with_format(row, col, n, &look),
        (None, Typed::Bool(b)) => sheet.write_boolean_with_format(row, col, b, &look),
        (None, Typed::Text) => sheet.write_string_with_format(row, col, cell.shown(), &look),
    };
    done.map(|_| ()).map_err(|e| format!("{}: {e}", cell.name))
}

fn note_for(cell: &Cell) -> Option<String> {
    let mut lines = Vec::new();
    if let Some(m) = &cell.mark {
        let who = String::from(m.by.clone());
        lines.push(match (m.kind, &m.note) {
            (MarkKind::Verified, Some(n)) => format!("Verified by {who}: {n}"),
            (MarkKind::Verified, None) => format!("Verified by {who}"),
            (MarkKind::Flagged, Some(n)) => format!("Flagged by {who}: {n}"),
            (MarkKind::Flagged, None) => format!("Flagged by {who}"),
        });
    }
    if let Some(c) = &cell.cite {
        let mut src = format!("Source: {}", c.file);
        if let Some(w) = &c.location {
            src.push_str(&format!(", {w}"));
        }
        lines.push(src);
        lines.push(format!("\u{201c}{}\u{201d}", c.quote.trim()));
    }
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

/// A column nobody has sized is 140 pixels in the grid; Excel's own default
/// is too narrow for a date.
const USUAL: f64 = 20.0;

/// Column widths in characters from the layout's pixel widths, roughly.
fn widths(layout: &str) -> Vec<(u16, f64)> {
    let v: serde_json::Value = serde_json::from_str(layout).unwrap_or_default();
    v["widths"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter_map(|(col, px)| {
                    let col: u16 = col.parse().ok()?;
                    Some((col.checked_sub(1)?, (px.as_f64()? / 7.0).clamp(4.0, 120.0)))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn frozen(layout: &str) -> (u32, u16) {
    let v: serde_json::Value = serde_json::from_str(layout).unwrap_or_default();
    (
        v["frozenRows"].as_u64().unwrap_or(0) as u32,
        v["frozenCols"].as_u64().unwrap_or(0) as u16,
    )
}

/// The grid's chart colors, in the light theme (`desktop/frontend/styles.css`).
const SERIES: [u32; 8] = [
    0x257DE0, 0xF47230, 0x00B894, 0xF2A600, 0xEE7FAC, 0x008A17, 0x6A4CE2, 0xEC4647,
];

/// The worksheet with the numbers of charts Excel can't draw from the cells:
/// how many cells hold each answer.
const CHART_DATA: &str = "Chart data";

/// Cells on a worksheet: its name, first row and column, last row and column.
type Place = (String, u32, u16, u32, u16);

/// Where a run of cells went; None for facts of cells (`B2.cost`), which no
/// worksheet has.
fn place(run: &Run, tab: &dyn Fn(Option<&str>) -> String) -> Option<Place> {
    let (sheet, c1, r1) = cell_coord(&run.0)?;
    let (_, c2, r2) = cell_coord(&run.1)?;
    Some((tab(sheet), r1 - 1, (c1 - 1) as u16, r2 - 1, (c2 - 1) as u16))
}

/// Numbers for charts, gathered while the sheets are written.
#[derive(Default)]
struct ChartData {
    /// Columns: a heading, and what's in each cell under it.
    columns: Vec<(String, Vec<Datum>)>,
}

enum Datum {
    Text(String),
    Num(f64),
    /// A formula and what it comes to.
    Formula(String, f64),
    Blank,
}

impl ChartData {
    fn add(&mut self, head: &str, cells: Vec<Datum>) -> Place {
        let col = self.columns.len() as u16;
        let last = cells.len().max(1) as u32;
        self.columns.push((head.to_string(), cells));
        (CHART_DATA.into(), 1, col, last, col)
    }

    fn write(&self, book: &mut Workbook) -> Result<(), rust_xlsxwriter::XlsxError> {
        if self.columns.is_empty() {
            return Ok(());
        }
        let sheet = book.add_worksheet();
        sheet.set_name(CHART_DATA)?;
        let bold = XFormat::new().set_bold();
        for (col, (head, cells)) in self.columns.iter().enumerate() {
            let col = col as u16;
            sheet.write_string_with_format(0, col, head, &bold)?;
            for (i, cell) in cells.iter().enumerate() {
                let row = i as u32 + 1;
                match cell {
                    Datum::Text(t) => sheet.write_string(row, col, t)?,
                    Datum::Num(n) => sheet.write_number(row, col, *n)?,
                    Datum::Formula(f, n) => {
                        sheet.write_formula(row, col, Formula::new(f).set_result(n.to_string()))?
                    }
                    Datum::Blank => continue,
                };
            }
        }
        Ok(())
    }
}

/// The chart as one of Excel's own, drawing the same cells.
fn excel_chart(
    chart: &Chart,
    engine: &Engine,
    tab: &dyn Fn(Option<&str>) -> String,
    data: &mut ChartData,
) -> XChart {
    let below = chart
        .series
        .iter()
        .flat_map(|s| &s.values)
        .any(|v| v.is_some_and(|v| v < 0.0));
    // The grid draws no pie of negative numbers; Excel would, as if positive.
    let kind = match chart.kind {
        Kind::Pie if below => Kind::Column,
        kind => kind,
    };
    let mut x = XChart::new(match kind {
        Kind::Column => ChartType::Column,
        Kind::Bar => ChartType::Bar,
        Kind::Line => ChartType::Line,
        Kind::Pie => ChartType::Pie,
    });
    let on_sheet = |run: &Run| (!chart.counted).then(|| place(run, tab)).flatten();
    let labels = match &chart.labels_from {
        Some(run) if on_sheet(run).is_some() => on_sheet(run),
        None if !chart.counted => None,
        _ => Some(data.add(
            &chart.title,
            chart.labels.iter().cloned().map(Datum::Text).collect(),
        )),
    };
    let drawn = if kind == Kind::Pie { 1 } else { usize::MAX };
    for (i, s) in chart.series.iter().take(drawn).enumerate() {
        let values = on_sheet(&s.cells).unwrap_or_else(|| {
            let counts = place(&s.cells, tab).filter(|_| chart.counted);
            let cells = chart
                .labels
                .iter()
                .zip(&s.values)
                .map(|(label, n)| match (n, &counts) {
                    (None, _) => Datum::Blank,
                    (Some(n), Some(at)) if counts_alike(engine, &s.cells, label, *n) => {
                        Datum::Formula(count_formula(at, label), *n)
                    }
                    (Some(n), _) => Datum::Num(*n),
                })
                .collect();
            data.add(&s.name, cells)
        });
        let series = x.add_series();
        series.set_values(as_range(&values));
        if let Some(labels) = &labels {
            series.set_categories(as_range(labels));
        }
        match s.heading.as_ref().and_then(|h| cell_coord(h)) {
            Some((sheet, c, r)) => {
                series.set_name((tab(sheet).as_str(), r - 1, (c - 1) as u16));
            }
            None if !s.name.is_empty() => {
                series.set_name(s.name.as_str());
            }
            None => {}
        }
        let color = |i: usize| Color::RGB(SERIES[i % SERIES.len()]);
        if kind == Kind::Pie {
            series.set_point_colors(&(0..chart.labels.len()).map(color).collect::<Vec<_>>());
        } else if kind == Kind::Line {
            series.set_format(ChartLine::new().set_color(color(i)).set_width(2.0));
        } else {
            series.set_format(rust_xlsxwriter::ChartSolidFill::new().set_color(color(i)));
            series.set_gap(60);
        }
    }
    if chart.title.is_empty() {
        x.title().set_hidden();
    } else {
        // As long as Excel lets a title be typed.
        let title: String = chart.title.chars().take(255).collect();
        x.title()
            .set_name(title.as_str())
            .set_font(ChartFont::new().set_bold().set_size(12));
    }
    if kind != Kind::Pie {
        let format = axis_format(chart, engine);
        let dates = chart.labels_from.is_some()
            && chart
                .labels
                .iter()
                .all(|l| expr::dates::parse(l).is_some_and(|d| expr::dates::iso(d) == *l));
        // The library's axes are as drawn: across, and up the side.
        let bar = kind == Kind::Bar;
        let numbers = if bar { x.x_axis() } else { x.y_axis() };
        numbers
            .set_num_format(format)
            .set_major_gridlines(true)
            .set_major_gridlines_line(ChartLine::new().set_color(Color::RGB(0xE6E5E8)));
        let names = if bar { x.y_axis() } else { x.x_axis() };
        names.set_major_gridlines(false);
        if dates {
            names.set_num_format("yyyy\\-mm\\-dd");
        }
        if below {
            // Beside the drawing, not over the bars that go under 0.
            names.set_label_position(ChartAxisLabelPosition::Low);
        }
        if bar {
            // Top to bottom, as on the grid, with the numbers still below.
            names.set_reverse();
            x.x_axis().set_label_position(ChartAxisLabelPosition::High);
        }
    }
    if chart.series.len() < 2 && kind != Kind::Pie {
        x.legend().set_hidden();
    } else {
        x.legend().set_position(ChartLegendPosition::Bottom);
    }
    x.show_empty_cells_as(ChartEmptyCells::Gaps);
    x
}

/// How the axis writes its numbers: as the cells drawn do.
fn axis_format(chart: &Chart, engine: &Engine) -> String {
    let like = chart.series.iter().find_map(|s| s.like.as_ref());
    let cell = like.and_then(|n| engine.cell(n)).filter(|_| !chart.counted);
    let format = cell.and_then(|c| c.format.as_ref());
    let raw = cell.map_or("", |c| c.value.trim());
    let most = chart.series.iter().flat_map(|s| s.values.iter().flatten());
    let most = most.fold(0.0f64, |m, v| m.max(v.abs()));
    match format.and_then(|f| f.num) {
        Some(NumFormat::Percent) => "0%".into(),
        Some(NumFormat::Currency) => {
            let code = format.and_then(|f| f.currency.as_deref());
            format!(
                "{}#,##0{}",
                currency_prefix(code),
                if most < 10.0 { ".00" } else { "" }
            )
        }
        _ if raw.ends_with('%') => "0%".into(),
        _ if raw.trim_start_matches('-').starts_with('$') => {
            format!("$#,##0{}", if most < 10.0 { ".00" } else { "" })
        }
        _ if most >= 1000.0 => "#,##0".into(),
        _ => "General".into(),
    }
}

fn as_range((sheet, r1, c1, r2, c2): &Place) -> (&str, u32, u16, u32, u16) {
    (sheet, *r1, *c1, *r2, *c2)
}

fn count_formula((sheet, r1, c1, r2, c2): &Place, label: &str) -> String {
    let at = |c: &u16, r: &u32| {
        let name = recalc::model::a1_name(u32::from(*c) + 1, r + 1);
        let split = name.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
        format!("${}${}", &name[..split], &name[split..])
    };
    format!(
        "COUNTIF({}!{}:{},{})",
        recalc::model::quote_sheet(sheet),
        at(c1, r1),
        at(c2, r2),
        expr::quoted(label)
    )
}

/// Whether Excel's COUNTIF would count as the chart did: it takes `*`, `?`
/// and `>` as more than text, and reads a cell whole.
fn counts_alike(engine: &Engine, run: &Run, label: &str, n: f64) -> bool {
    if label.contains(['*', '?', '~']) || label.starts_with(['<', '>', '=']) || label.len() > 200 {
        return false;
    }
    let cells = recalc::model::range_cells(&run.0, recalc::model::split_sheet(&run.1).1);
    let same = cells.unwrap_or_default().into_iter().filter(|c| {
        engine
            .cell(c)
            .is_some_and(|c| c.value.eq_ignore_ascii_case(label))
    });
    same.count() as f64 == n
}

/// The worksheet named cells go on, a name and a value in each row.
const NAMED: &str = "Named cells";

/// Write the board to `path` as .xlsx: a worksheet per sheet (the first
/// named after the board unless it was renamed), then the named cells
/// (summaries, counts) on one more.
pub fn write(engine: &Engine, layout: &str, path: &Path) -> Result<(), String> {
    let mut book = Workbook::new();
    let layout: serde_json::Value = serde_json::from_str(layout).unwrap_or_default();
    let sheets = engine.sheets();
    let first_name = if sheets.first == "Sheet1" {
        sheet_name(engine.dir())
    } else {
        sheets.first.clone()
    };
    let mut named: Vec<&Cell> = engine
        .all_cells()
        .filter(|c| cell_coord(&c.name).is_none())
        .collect();
    named.sort_by(|a, b| a.name.cmp(&b.name));
    let tab = |s: &str| {
        if s.eq_ignore_ascii_case(&sheets.first) {
            first_name.clone()
        } else {
            sheets.find(s).unwrap_or(s).to_string()
        }
    };
    let at = |name: &str| {
        let i = named.iter().position(|c| c.name == name)?;
        // One that names a range means its cells, which Excel wouldn't follow.
        let range = named[i].value.contains(':');
        (!range).then(|| format!("'{NAMED}'!$B${}", i + 2))
    };
    let names = |home: Option<String>| expr::Tabs {
        tab: &tab,
        named: &at,
        home,
    };
    let tabs = std::iter::once((None, first_name.clone(), layout.clone())).chain(
        sheets
            .others
            .iter()
            .map(|s| (Some(s.as_str()), s.clone(), layout["sheets"][s].clone())),
    );
    let tab_of = |s: Option<&str>| s.map_or(first_name.clone(), &tab);
    let mut chart_data = ChartData::default();
    for (on, name, layout) in tabs {
        let sheet = book.add_worksheet();
        sheet.set_name(&name).map_err(|e| e.to_string())?;
        let mut cells: Vec<(u32, u16, &Cell)> = engine
            .all_cells()
            .filter_map(|c| {
                let (s, col, row) = cell_coord(&c.name)?;
                (s == on).then_some((row - 1, (col - 1) as u16, c))
            })
            .collect();
        cells.sort_by_key(|(r, c, _)| (*r, *c));
        let layout = layout.to_string();
        let set = widths(&layout);
        let (rows, cols) = frozen(&layout);
        let mut wide: BTreeMap<u16, f64> = cells.iter().map(|(_, c, _)| (*c, USUAL)).collect();
        wide.extend(set);
        for (row, col, cell) in cells {
            if engine.is_chart(&cell.name) {
                let Some(chart) = engine.chart(&cell.name) else {
                    continue;
                };
                if chart.series.is_empty() {
                    continue; // nothing to draw yet
                }
                let (across, tall) = chart.size.unwrap_or(USUAL_SIZE);
                let width: f64 = (col..col + across as u16)
                    .map(|c| wide.get(&c).unwrap_or(&USUAL) * 7.0)
                    .sum();
                // A row is 20 pixels in Excel, so it covers the rows it does here.
                let mut x = excel_chart(&chart, engine, &tab_of, &mut chart_data);
                x.set_width(width.max(280.0) as u32)
                    .set_height((tall * 20).max(180));
                sheet
                    .insert_chart(row, col, &x)
                    .map_err(|e| e.to_string())?;
                continue;
            }
            // A question heads its column on several lines, as in the grid.
            let mut head = None;
            if row == 0 && rows > 0 && cell.value.chars().count() as f64 > wide[&col] {
                let mut c = cell.clone();
                c.format.get_or_insert_default().wrap = true;
                head = Some(c);
            }
            let cell = head.as_ref().unwrap_or(cell);
            put(sheet, (row, col), cell, &names(None))?;
            if let Some(text) = note_for(cell) {
                let note = Note::new(text).set_author("recalc");
                sheet
                    .insert_note(row, col, &note)
                    .map_err(|e| e.to_string())?;
            }
        }
        for (col, w) in wide {
            sheet.set_column_width(col, w).map_err(|e| e.to_string())?;
        }
        if rows > 0 || cols > 0 {
            sheet
                .set_freeze_panes(rows, cols)
                .map_err(|e| e.to_string())?;
        }
    }
    if !named.is_empty() {
        let sheet = book.add_worksheet();
        sheet.set_name(NAMED).map_err(|e| e.to_string())?;
        let bold = XFormat::new().set_bold();
        for (col, head) in ["Name", "Value"].into_iter().enumerate() {
            sheet
                .write_string_with_format(0, col as u16, head, &bold)
                .map_err(|e| e.to_string())?;
        }
        for (i, cell) in named.iter().enumerate() {
            let row = i as u32 + 1;
            sheet
                .write_string(row, 0, &cell.name)
                .map_err(|e| e.to_string())?;
            put(sheet, (row, 1), cell, &names(Some(first_name.clone())))?;
        }
        sheet.set_column_width(0, 24).map_err(|e| e.to_string())?;
        sheet.set_column_width(1, 60).map_err(|e| e.to_string())?;
    }
    chart_data.write(&mut book).map_err(|e| e.to_string())?;
    book.save(path).map_err(|e| e.to_string())
}

/// The board's folder name, as Excel allows a sheet to be named.
fn sheet_name(dir: &Path) -> String {
    let base = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A board package's name without its `.recalc`.
    let base = base.strip_suffix(".recalc").unwrap_or(&base).to_string();
    let clean: String = base
        .chars()
        .filter(|c| !matches!(c, '[' | ']' | ':' | '*' | '?' | '/' | '\\'))
        .take(31)
        .collect();
    let clean = clean.trim_matches('\'').trim().to_string();
    if clean.is_empty() {
        "Board".into()
    } else {
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recalc::model::{Actor, Cite, Mark};

    #[tokio::test]
    async fn charts_go_out_as_excel_charts_of_the_same_cells() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::open(dir.path()).unwrap();
        e.paste_text(
            "My Data!A1",
            "Vendor\tPrice\tRisk\nAcme\t10\tHigh\nBolt\t20\tLow\nCrow\t30\tHigh",
            Actor::Human,
        )
        .unwrap();
        for (at, src) in [
            ("B2", "= chart('bar', 'Prices', 'My Data'!A1:B4)"),
            ("B20", "= chart('pie', 'Risk', 'My Data'!C1:C4, 3, 10)"),
            ("B40", "= chart('line', '', 'My Data'!F1:G9)"),
            ("H1", "= chart('spider', '', 'My Data'!A1:B4)"),
        ] {
            e.set(at, src, Actor::Human).unwrap();
        }
        let out = dir.path().join("board.xlsx");
        write(&e, "", &out).unwrap();
        let first = part(&out, "xl/charts/chart1.xml");
        assert!(first.contains("'My Data'!$B$2:$B$4"), "{first}");
        assert!(first.contains("'My Data'!$A$2:$A$4") && first.contains("<c:barDir val=\"bar\"/>"));
        // Answers are counted on a sheet of their own, by formula.
        let second = part(&out, "xl/charts/chart2.xml");
        assert!(second.contains("'Chart data'!$B$2:$B$3"), "{second}");
        let data = part(&out, "xl/worksheets/sheet3.xml");
        assert!(
            data.contains("COUNTIF('My Data'!$C$2:$C$4,\"High\")"),
            "{data}"
        );
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let third = zip.by_name("xl/charts/chart3.xml").is_ok();
        assert!(!third, "nothing to draw in the others");
        // No cell says "bar chart of …" under a chart.
        assert!(!part(&out, "xl/sharedStrings.xml").contains("chart of"));
    }

    #[tokio::test]
    async fn workbook_carries_values_formats_and_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::open(dir.path()).unwrap();
        e.set("A1", "Document", Actor::Human).unwrap();
        e.set_format(
            "A1",
            Some(Format {
                bold: true,
                ..Format::default()
            }),
        )
        .unwrap();
        e.set("B2", "1,250.5", Actor::Human).unwrap();
        e.set_format(
            "B2",
            Some(Format {
                num: Some(NumFormat::Currency),
                ..Format::default()
            }),
        )
        .unwrap();
        e.set("C2", "Consent required", Actor::Agent("a1".into()))
            .unwrap();
        e.set_cite(
            "C2",
            Some(Cite {
                file: "contracts/msa.md".into(),
                quote: "may not assign".into(),
                location: Some("§12".into()),
                by: Actor::Agent("a1".into()),
                at: 1,
                found: None,
            }),
        )
        .unwrap();
        e.set_mark(
            "C2",
            Some(Mark {
                kind: MarkKind::Verified,
                note: None,
                by: Actor::Human,
                at: 2,
            }),
        )
        .unwrap();
        e.set("total", "= 1", Actor::Human).unwrap();
        e.set("My Notes!B3", "never edit tests", Actor::Human)
            .unwrap();
        let out = dir.path().join("board.xlsx");
        write(
            &e,
            r#"{"widths":{"1":280},"frozenRows":1,"frozenCols":1,"sheets":{"My Notes":{"widths":{"2":420}}}}"#,
            &out,
        )
        .unwrap();
        // Notes live in the comments part of the zip.
        let file = std::fs::File::open(&out).unwrap();
        let mut zip = zip::ZipArchive::new(file).unwrap();
        let mut sheet = String::new();
        std::io::Read::read_to_string(
            &mut zip.by_name("xl/worksheets/sheet1.xml").unwrap(),
            &mut sheet,
        )
        .unwrap();
        assert!(
            sheet.contains("1250.5"),
            "currency cell is a number: {sheet}"
        );
        assert!(sheet.contains("<pane"), "panes frozen");
        let mut comments = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("xl/comments1.xml").unwrap(), &mut comments)
            .unwrap();
        assert!(comments.contains("Verified by human"));
        assert!(comments.contains("Source: contracts/msa.md, §12"));
        assert!(comments.contains("may not assign"));
        // The grid's sheet is named after the board; named cells get their own.
        let mut book = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("xl/workbook.xml").unwrap(), &mut book)
            .unwrap();
        assert!(book.contains("name=\"Named cells\""), "{book}");
        // Each sheet is a worksheet of its own, in order, with its own widths.
        let order: Vec<usize> = ["name=\"My Notes\"", "name=\"Named cells\""]
            .iter()
            .map(|n| book.find(n).unwrap_or_else(|| panic!("{n} in {book}")))
            .collect();
        assert!(order[0] < order[1], "{book}");
        let mut notes = String::new();
        std::io::Read::read_to_string(
            &mut zip.by_name("xl/worksheets/sheet2.xml").unwrap(),
            &mut notes,
        )
        .unwrap();
        assert!(notes.contains("r=\"B3\""), "{notes}");
        assert!(
            notes.contains("width=\"60"),
            "its own column width: {notes}"
        );
        assert!(!book.contains("name=\"Review\""), "{book}");
        let mut strings = String::new();
        std::io::Read::read_to_string(
            &mut zip.by_name("xl/sharedStrings.xml").unwrap(),
            &mut strings,
        )
        .unwrap();
        assert!(strings.contains(">total<"), "{strings}");
        assert_eq!(
            numeric(&Cell {
                value: "12.5%".into(),
                format: Some(Format {
                    num: Some(NumFormat::Percent),
                    ..Format::default()
                }),
                ..Cell::new("x")
            }),
            Some(0.125)
        );
    }

    #[tokio::test]
    async fn the_workbook_keeps_decimals_currencies_wrap_and_the_fill_a_highlight_gives() {
        use recalc::model::{Fill, Highlight, When};
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::open(dir.path()).unwrap();
        e.set("B2", "1250.5", Actor::Human).unwrap();
        e.set_format(
            "B2",
            Some(Format {
                num: Some(NumFormat::Currency),
                currency: Some("EUR".into()),
                decimals: Some(3),
                ..Format::default()
            }),
        )
        .unwrap();
        let status = Format {
            wrap: true,
            highlight: vec![Highlight {
                when: When::Is,
                value: "fail".into(),
                fill: Fill::Red,
            }],
            ..Format::default()
        };
        e.set("C2", "FAIL", Actor::Human).unwrap();
        e.set_format("C2", Some(status.clone())).unwrap();
        e.set("C3", "pass", Actor::Human).unwrap();
        e.set_format("C3", Some(status)).unwrap();
        let out = dir.path().join("board.xlsx");
        write(&e, "{}", &out).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
        let mut styles = String::new();
        std::io::Read::read_to_string(&mut zip.by_name("xl/styles.xml").unwrap(), &mut styles)
            .unwrap();
        assert!(
            styles.contains("€") && styles.contains("#,##0.000"),
            "{styles}"
        );
        assert!(styles.contains("wrapText=\"1\""), "{styles}");
        // C2 matched its rule, C3 didn't: one red fill in the workbook.
        assert_eq!(styles.matches("FFFBE0E0").count(), 1, "{styles}");
    }

    /// Out and back in: the importer checks each formula against the value
    /// written beside it, and reads what each cell holds.
    #[tokio::test]
    async fn formulas_go_out_live_and_come_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::open(&dir.path().join("My board")).unwrap();
        for (n, v) in [
            ("A1", "Item"),
            ("A2", "Desk"),
            ("A3", "007"),
            ("B2", "$1,250.50"),
            ("B3", "40"),
            ("C2", "2026-03-01"),
            ("C3", "8.5%"),
            ("D2", "true"),
            ("rate", "0.08"),
            ("total", "= sum({B2:B3}) * (1 + {rate})"),
            ("E3", "= {B2} * {rate}"),
            ("E4", "= count({A1:A9}) & ' items'"),
            ("E5", "= {C2} + 30"),
            ("E6", "= {total} > 1000"),
            ("E7", "= {B3} % 7"),
            ("Notes!A1", "= {A2} & '!'"),
            ("Notes!A2", "= {Sheet1!B3} + 1"),
            ("F2", "$ echo {B3}"),
        ] {
            let _ = e.set(n, v, Actor::Human);
        }
        e.drain().await.unwrap();
        let out = dir.path().join("out.xlsx");
        write(&e, "{}", &out).unwrap();
        std::fs::create_dir(dir.path().join("back")).unwrap();
        let mut back = Engine::open(&dir.path().join("back")).unwrap();
        let report = recalc::xlsx::import(&mut back, &out, Actor::Human).unwrap();
        assert!(report.kept.is_empty(), "{:?}", report.kept);
        let cell = |n: &str| back.cell(n).unwrap_or_else(|| panic!("no {n}"));
        for (n, value, source) in [
            ("A3", "007", None),
            ("B2", "1250.5", None),
            ("C2", "2026-03-01", None),
            ("C3", "0.085", None),
            ("D2", "true", None),
            ("E3", "100.04", Some("=B2*'Named cells'!$B$2")),
            ("E4", "3 items", Some("=COUNTA(A1:A9)&\" items\"")),
            ("E5", "2026-03-31", Some("=C2+30")),
            ("E6", "true", Some("='Named cells'!$B$3>1000")),
            ("E7", "5", None),
            ("F2", "40", None),
            ("Notes!A2", "41", Some("='My board'!B3+1")),
            (
                "Named cells!B3",
                "1393.74",
                Some("=SUM('My board'!B2:B3)*(1+'Named cells'!$B$2)"),
            ),
        ] {
            let c = cell(n);
            assert_eq!(
                (c.value.as_str(), c.source.as_deref()),
                (value, source),
                "{n}"
            );
        }
        assert_eq!(cell("Notes!A1").source.as_deref(), Some("=A2&\"!\""));
        assert_eq!(back.sheets().first, "My board");
    }

    fn part(xlsx: &Path, name: &str) -> String {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(xlsx).unwrap()).unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut zip.by_name(name).unwrap(), &mut text).unwrap();
        text
    }

    #[test]
    fn columns_nobody_sized_are_as_wide_as_in_the_grid_and_a_long_header_wraps() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::open(dir.path()).unwrap();
        for (n, v) in [
            ("A1", "Vendor"),
            ("A2", "x"),
            ("B1", "How many days before the renewal date?"),
            ("B2", "60"),
            ("C2", "2026-12-30"),
        ] {
            e.set(n, v, Actor::Human).unwrap();
        }
        let out = dir.path().join("out.xlsx");
        write(&e, r#"{"widths":{"1":280},"frozenRows":1}"#, &out).unwrap();
        let sheet = part(&out, "xl/worksheets/sheet1.xml");
        let width = |c: u16| {
            let col = format!("<col min=\"{c}\"");
            let at = sheet
                .find(&col)
                .unwrap_or_else(|| panic!("no column {c}: {sheet}"));
            let w = &sheet[at..][sheet[at..].find("width=\"").unwrap() + 7..];
            w[..w.find('"').unwrap()].parse::<f64>().unwrap()
        };
        assert!(
            width(1) > 35.0 && (20.0..22.0).contains(&width(2)),
            "{sheet}"
        );
        assert!(part(&out, "xl/styles.xml").contains("wrapText=\"1\""));
    }
}
