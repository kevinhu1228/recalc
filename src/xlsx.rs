//! Open an Excel workbook as a board: values, formulas, sheets, and how they
//! look.
//!
//! A formula comes over only if recalc works out what Excel did. Each is tried
//! on the values the workbook was saved with; one recalc can't read, or gets
//! another answer for, stays as the workbook's value, and the board lists it
//! on a sheet of its own. Nothing changes without being said.
//!
//! Where the same name means something else here (`COUNT` counts text too),
//! the formula is written with the function that does what Excel's did.

use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::path::Path;

use anyhow::{bail, Context, Result};
use calamine::{Data, DataRef, Reader, SheetType, Xlsx};

use crate::engine::Engine;
use crate::expr;
use crate::model::{a1_name, on_sheet, quote_sheet, valid_sheet, Actor, Align, Format, NumFormat};

/// The most cells an import takes. Each is a few small files on disk.
const MOST: usize = 50_000;

/// What came of an import.
#[derive(Debug, Default)]
pub struct Report {
    pub cells: usize,
    pub formulas: usize,
    pub sheets: usize,
    /// Formulas that came over as their values.
    pub kept: Vec<Kept>,
    /// Documents its cells name, copied into the board.
    pub documents: usize,
}

#[derive(Debug)]
pub struct Kept {
    pub cell: String,
    pub formula: String,
    pub value: String,
    pub why: String,
}

impl Report {
    /// "240 cells, 36 formulas; 2 formulas kept as values, listed on Import notes"
    pub fn summary(&self) -> String {
        let n = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
        let mut out = format!("{}, {}", n(self.cells, "cell"), n(self.formulas, "formula"));
        if !self.kept.is_empty() {
            out += &format!(
                "; {} kept as {}, listed on the sheet {NOTES}",
                n(self.kept.len(), "formula"),
                if self.kept.len() == 1 {
                    "its value"
                } else {
                    "their values"
                }
            );
        }
        if self.documents > 0 {
            let them = n(self.documents, "document");
            out += &format!("; copied in {them} its cells name");
        }
        if self.cells > 20_000 {
            out += ". A board this size is slow to open; fewer rows would help";
        }
        out
    }
}

/// The sheet that lists formulas kept as values.
const NOTES: &str = "Import notes";

pub fn is_workbook(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        ["xlsx", "xlsm", "xltx", "xltm"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    })
}

/// One worksheet as read. Rows and columns count from 0.
struct Sheet {
    name: String,
    /// The recalc sheet it becomes, as a prefix: none for the first.
    on: Option<String>,
    values: Vec<((u32, u32), Data)>,
    formulas: Vec<((u32, u32), String)>,
    looks: HashMap<(u32, u32), Format>,
    /// The last row and column with anything in them, from 1.
    extent: (u32, u32),
}

/// Fill an empty board from the workbook at `path`.
pub fn import(engine: &mut Engine, path: &Path, by: Actor) -> Result<Report> {
    if engine.all_cells().next().is_some() {
        bail!("this board already has cells; open the workbook in a folder of its own");
    }
    let shown = path.display();
    let mut book: Xlsx<_> = calamine::open_workbook(path).map_err(|e| match e {
        calamine::XlsxError::Password => anyhow::anyhow!(
            "{shown} is protected with a password. In Excel, save a copy without one, and open that."
        ),
        e => anyhow::anyhow!("couldn't read {shown} as an Excel workbook: {e}"),
    })?;
    let view = views(path).unwrap_or_default();
    let sheets = read(&mut book, &shown.to_string())?;
    for (i, s) in sheets.iter().enumerate() {
        let first = engine.sheets().first;
        match (&s.on, i) {
            (Some(name), _) => engine.add_sheet(name)?,
            (None, _) if first != clean(&s.name) => engine.rename_sheet(&first, &clean(&s.name))?,
            _ => {}
        }
    }

    // The values the workbook was saved with, by recalc's names.
    let mut saved: HashMap<String, &Data> = HashMap::new();
    for s in &sheets {
        for ((row, col), v) in &s.values {
            saved.insert(on_sheet(s.on.as_deref(), &a1_name(col + 1, row + 1)), v);
        }
    }
    let names = defined(book.defined_names());
    let mut report = Report {
        sheets: sheets.len(),
        ..Report::default()
    };
    let (mut formulas, mut formula_cells) = (Vec::new(), HashSet::new());
    for s in &sheets {
        for ((row, col), text) in &s.formulas {
            let cell = on_sheet(s.on.as_deref(), &a1_name(col + 1, row + 1));
            let was = saved.get(&cell).copied().unwrap_or(&Data::Empty);
            let tried = Translate {
                sheets: &sheets,
                names: &names,
                host: s,
                deep: 0,
            }
            .formula(text)
            .and_then(|source| {
                let same = matches(engine, &cell, &source, was, &saved, view.unsaved);
                same.map(|()| source)
            });
            match tried {
                Ok(source) => {
                    formula_cells.insert(cell.clone());
                    formulas.push((cell, format!("={source}")));
                }
                Err(why) => report.kept.push(Kept {
                    cell,
                    formula: format!("={text}"),
                    value: written(was),
                    why,
                }),
            }
        }
    }
    let values: Vec<(String, String)> = sheets
        .iter()
        .flat_map(|s| s.values.iter().map(move |(at, v)| (s, at, v)))
        .map(|(s, (row, col), v)| {
            let name = on_sheet(s.on.as_deref(), &a1_name(col + 1, row + 1));
            (name, written(v))
        })
        .filter(|(name, v)| !v.is_empty() && !formula_cells.contains(name))
        .collect();
    report.formulas = formulas.len();
    report.cells = values.len() + formulas.len();
    let looks: HashMap<String, Format> = sheets
        .iter()
        .flat_map(|s| s.looks.iter().map(move |(at, look)| (s, at, look)))
        .map(|(s, (row, col), look)| {
            let name = on_sheet(s.on.as_deref(), &a1_name(col + 1, row + 1));
            (name, look.clone())
        })
        .collect();
    report.documents = bring_documents(path, engine.dir(), values.iter().map(|(_, v)| v.as_str()))?;
    engine.fill_board(values, formulas, &looks, by.clone())?;
    engine.set_layout(&layout(&sheets, &view).to_string())?;
    note_kept(engine, &report, by)?;
    Ok(report)
}

/// Files a question can be asked of. A workbook's folder may hold anything.
const DOCUMENTS: [&str; 17] = [
    "pdf", "docx", "doc", "rtf", "txt", "md", "csv", "tsv", "xlsx", "pptx", "html", "htm", "eml",
    "json", "png", "jpg", "jpeg",
];

/// Copy the documents the cells name from beside the workbook to the same
/// place in the board, so `contracts/lease.pdf` still names one there. An
/// agent, a citation and an export all stay inside the board's folder.
fn bring_documents<'a>(
    workbook: &Path,
    board: &Path,
    values: impl Iterator<Item = &'a str>,
) -> Result<usize> {
    let beside = workbook.canonicalize()?;
    let beside = beside.parent().context("a workbook is in a folder")?;
    let mut done = HashSet::new();
    // A cell may list several: "a.pdf, b.pdf".
    for name in values.flat_map(|v| v.split([',', '\n'])).map(str::trim) {
        let rel = Path::new(name);
        let is_document = rel
            .extension()
            .is_some_and(|e| DOCUMENTS.iter().any(|d| e.eq_ignore_ascii_case(d)));
        // Plain names only: nothing hidden, and no way out of the folder.
        let plain = rel.components().all(
            |c| matches!(c, std::path::Component::Normal(n) if !n.to_string_lossy().starts_with('.')),
        );
        // Agents take these as instructions, not as documents.
        let instructs = rel.file_stem().is_some_and(|n| {
            ["claude", "agents", "gemini"]
                .iter()
                .any(|x| n.eq_ignore_ascii_case(x))
        });
        if !is_document || !plain || instructs || done.contains(rel) {
            continue;
        }
        let Ok(from) = beside.join(rel).canonicalize() else {
            continue;
        };
        let to = board.join(rel);
        if !from.starts_with(beside) || !from.is_file() || to.exists() {
            continue;
        }
        std::fs::create_dir_all(to.parent().expect("inside the board"))?;
        std::fs::copy(&from, &to).with_context(|| format!("copying {name}"))?;
        done.insert(rel);
    }
    Ok(done.len())
}

/// Every worksheet's cells, formulas and looks.
fn read(book: &mut Xlsx<impl std::io::Read + std::io::Seek>, shown: &str) -> Result<Vec<Sheet>> {
    let names: Vec<String> = book
        .sheets_metadata()
        .iter()
        .filter(|s| s.typ == SheetType::WorkSheet)
        .map(|s| s.name.clone())
        .collect();
    if names.is_empty() {
        bail!("{shown} has no worksheets");
    }
    let mut taken: Vec<String> = Vec::new();
    let (mut out, mut cells) = (Vec::new(), 0);
    for name in names {
        let lost = |e| anyhow::anyhow!("couldn't read the sheet {name:?} of {shown}: {e}");
        let mut values = Vec::new();
        let mut reader = book.worksheet_cells_reader(&name).map_err(lost)?;
        while let Some(cell) = reader.next_cell().map_err(lost)? {
            let v = match cell.get_value() {
                DataRef::SharedString(s) => Data::String((*s).to_string()),
                other => Data::from(other.clone()),
            };
            if v != Data::Empty {
                values.push((cell.get_position(), v));
            }
            if cells + values.len() > MOST {
                bail!("{shown} has more than {MOST} cells, more than a board holds well. Open a copy with fewer rows, or read it with a $ command.");
            }
        }
        drop(reader);
        cells += values.len();
        let mut formulas = Vec::new();
        let mut reader = book.worksheet_cells_reader(&name).map_err(lost)?;
        while let Some(cell) = reader.next_formula().map_err(lost)? {
            if !cell.get_value().is_empty() {
                formulas.push((cell.get_position(), cell.get_value().clone()));
            }
        }
        drop(reader);
        let styles = book.worksheet_style(&name).map_err(lost)?;
        let used = values.iter().map(|(at, _)| at);
        let used: Vec<_> = used.chain(formulas.iter().map(|(at, _)| at)).collect();
        let looks = used
            .iter()
            .filter_map(|at| Some((**at, look(styles.get(**at)?)?)))
            .collect();
        let extent = (
            used.iter().map(|(r, _)| r + 1).max().unwrap_or(1),
            used.iter().map(|(_, c)| c + 1).max().unwrap_or(1),
        );
        let mut mine = clean(&name);
        let mut n = 2;
        while taken.iter().any(|t| t.eq_ignore_ascii_case(&mine)) {
            let base: String = clean(&name).chars().take(28).collect();
            mine = format!("{} {n}", base.trim_end());
            n += 1;
        }
        taken.push(mine.clone());
        out.push(Sheet {
            on: (!out.is_empty()).then_some(mine),
            name,
            values,
            formulas,
            looks,
            extent,
        });
    }
    Ok(out)
}

/// A sheet's name with what recalc's sources give another meaning taken out.
fn clean(name: &str) -> String {
    let bad = |c: char| "!{}\",;/\\?*:[]=<".contains(c) || c.is_control();
    let spaced: String = name.chars().map(|c| if bad(c) { ' ' } else { c }).collect();
    let trimmed = spaced
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_start_matches(['#', '@', '\''])
        .trim_matches([' ', '\''])
        .to_string();
    // As it was, if that's a name here: only what has to change does.
    if valid_sheet(name) {
        name.to_string()
    } else if valid_sheet(&trimmed) {
        trimmed
    } else {
        format!("Sheet {trimmed}").trim_end().to_string()
    }
}

/// A saved value as a person would type it.
fn written(v: &Data) -> String {
    match v {
        Data::Int(n) => n.to_string(),
        Data::Float(n) => expr::fmt_num(*n),
        Data::String(s) => s.replace("\r\n", "\n"),
        Data::Bool(b) => b.to_string(),
        Data::DateTime(d) => {
            let (y, mo, day, h, mi, s, _) = d.to_ymd_hms_milli();
            let secs = if s == 0 {
                String::new()
            } else {
                format!(":{s:02}")
            };
            if d.is_duration() || d.as_f64() < 1.0 {
                let mins = (d.as_f64() * 1440.0 + 1e-6).floor() as i64;
                format!("{}:{:02}{secs}", mins / 60, mins % 60)
            } else if (h, mi, s) == (0, 0, 0) {
                format!("{y:04}-{mo:02}-{day:02}")
            } else {
                format!("{y:04}-{mo:02}-{day:02} {h:02}:{mi:02}{secs}")
            }
        }
        Data::DateTimeIso(s) | Data::DurationIso(s) => s.clone(),
        Data::Error(e) => e.to_string(),
        Data::Empty => String::new(),
    }
}

/// Whether recalc works out `source` as the workbook did, from the values it
/// was saved with. The reason, when not.
fn matches(
    engine: &Engine,
    cell: &str,
    source: &str,
    was: &Data,
    saved: &HashMap<String, &Data>,
    unsaved: bool,
) -> Result<(), String> {
    let ast = expr::parse(source).map_err(|e| {
        if let Some(name) = e
            .strip_prefix("unknown function ")
            .and_then(|e| e.split_once("()"))
        {
            format!("recalc doesn't have {}", name.0.to_uppercase())
        } else if e.contains("is a range") || e.contains("one cell at a time") {
            "it works on a whole range at once, which recalc's formulas don't".into()
        } else {
            e
        }
    })?;
    if unsaved {
        // Written by a program that left the working out to Excel.
        return Ok(());
    }
    let got = expr::eval(&ast, &|dep| {
        let dep = engine.qualify(dep, Some(cell));
        let (base, meta) = expr::split_meta(&dep);
        let v = saved.get(base).copied().unwrap_or(&Data::Empty);
        match (meta, v) {
            (Some(_), v) => matches!(v, Data::Error(_)).to_string(),
            // A cell in error has no value to give.
            (None, Data::Error(_)) => String::new(),
            (None, v) => written(v),
        }
    });
    if *was == Data::Empty || (expr::reads_today(&ast) && got.is_ok()) {
        return got.map(|_| ());
    }
    let number = |s: &str| s.parse::<f64>().ok();
    let close = |a: f64, b: f64| (a - b).abs() <= 1e-9 * a.abs().max(b.abs()).max(1.0);
    match (got, was) {
        (Err(_), Data::Error(_)) => Ok(()),
        // It reads a cell in error, which recalc shows on that cell.
        (Ok(_), Data::Error(e)) => Err(format!("Excel gave {e}")),
        (Err(e), _) => Err(e),
        (Ok(got), Data::Float(w)) if number(&got).is_some_and(|g| close(g, *w)) => Ok(()),
        // A date, in a cell Excel showed as its serial number.
        (Ok(got), Data::Float(w)) if expr::dates::parse(&got).is_some_and(|d| d as f64 == *w) => {
            Ok(())
        }
        (Ok(got), w) if got == written(w) => Ok(()),
        (Ok(got), w) => Err(format!("recalc gets {got:?}, Excel had {:?}", written(w))),
    }
}

/// The workbook's defined names; one that means two things (on two sheets) is
/// left out.
fn defined(names: &[(String, String)]) -> HashMap<String, Option<String>> {
    let mut out: HashMap<String, Option<String>> = HashMap::new();
    for (name, means) in names {
        let means = means.trim_start_matches('=').to_string();
        out.entry(name.to_lowercase())
            .and_modify(|m| {
                if m.as_ref() != Some(&means) {
                    *m = None;
                }
            })
            .or_insert(Some(means));
    }
    out
}

// ---- formulas ----

/// Rewrites one of Excel's formulas as recalc reads it.
struct Translate<'a> {
    sheets: &'a [Sheet],
    names: &'a HashMap<String, Option<String>>,
    host: &'a Sheet,
    /// How many defined names deep this is.
    deep: usize,
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

fn word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '\\' | '?')
}

fn take_word(chars: &mut Chars) -> String {
    let mut out = String::new();
    while let Some(c) = chars.next_if(|c| word(*c)) {
        out.push(c);
    }
    out
}

/// `$B$12` → column 2, row 12, either missing in a whole row or column.
fn corner(text: &str) -> Option<(Option<u32>, Option<u32>)> {
    let bare = text.replace('$', "").to_ascii_uppercase();
    let letters = bare.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &bare[letters.len()..];
    if letters.len() > 3 || !letters.chars().all(|c| c.is_ascii_uppercase()) || bare.is_empty() {
        return None;
    }
    let col = (!letters.is_empty())
        .then(|| crate::model::a1_coord(&format!("{letters}1")).map(|(c, _)| c))
        .flatten();
    let row = (!digits.is_empty()).then(|| digits.parse().ok()).flatten();
    (col.is_some() || row.is_some()).then_some((col, row))
}

impl Translate<'_> {
    fn formula(&self, text: &str) -> Result<String, String> {
        let mut chars = text.chars().peekable();
        let mut parts = self.args(&mut chars, false)?;
        match parts.len() {
            1 => Ok(parts.remove(0)),
            _ => Err("it joins separate ranges with a comma".into()),
        }
    }

    /// The text up to the closing parenthesis (or the end), in its
    /// comma-separated parts.
    fn args(&self, chars: &mut Chars, inside: bool) -> Result<Vec<String>, String> {
        let mut parts = vec![String::new()];
        loop {
            let out = parts.last_mut().expect("starts with one");
            let Some(&c) = chars.peek() else {
                return if inside {
                    Err("a parenthesis isn't closed".into())
                } else {
                    Ok(parts)
                };
            };
            match c {
                ')' if inside => {
                    chars.next();
                    return Ok(parts);
                }
                ',' => {
                    chars.next();
                    parts.push(String::new());
                }
                '"' => {
                    out.push(c);
                    chars.next();
                    // A doubled quote closes and opens again, which copies it.
                    for c in chars.by_ref() {
                        out.push(c);
                        if c == '"' {
                            break;
                        }
                    }
                }
                '\'' => {
                    chars.next();
                    let mut sheet = String::new();
                    while let Some(c) = chars.next() {
                        if c != '\'' {
                            sheet.push(c);
                        } else if chars.next_if_eq(&'\'').is_some() {
                            sheet.push('\'');
                        } else {
                            break;
                        }
                    }
                    chars.next_if_eq(&'!').ok_or("a quoted name has no !")?;
                    out.push_str(&self.reference(Some(&sheet), chars)?);
                }
                '{' => return Err("it uses an array constant, {…}".into()),
                '[' => return Err("it reads another workbook".into()),
                '#' => {
                    let rest: String = chars.clone().take(5).collect();
                    if rest.to_uppercase().starts_with("#N/A") {
                        chars.nth(3);
                        out.push_str("NA()");
                    } else if rest.starts_with("#REF") {
                        return Err("it reads a cell that was deleted".into());
                    } else {
                        return Err("it uses a spilled range, #".into());
                    }
                }
                // "This row of": the check against Excel's value covers it.
                '@' => {
                    chars.next();
                }
                '(' => {
                    chars.next();
                    let inner = self.args(chars, true)?;
                    if inner.len() != 1 {
                        return Err("it joins separate ranges with a comma".into());
                    }
                    out.push_str(&format!("({})", inner[0]));
                }
                '%' => {
                    chars.next();
                    out.push('%');
                    // `B2%-1`: recalc would read a remainder.
                    let next = chars.clone().find(|c| !c.is_whitespace());
                    if next == Some('-') {
                        out.push_str("*1");
                    }
                }
                c if c.is_whitespace() => {
                    chars.next();
                    if !out.ends_with(' ') && !out.is_empty() {
                        out.push(' ');
                    }
                }
                c if word(c) => out.push_str(&self.name(chars)?),
                _ => {
                    out.push(c);
                    chars.next();
                }
            }
        }
    }

    /// A word: a number, a cell, a sheet, a function, or a defined name.
    fn name(&self, chars: &mut Chars) -> Result<String, String> {
        let mut ahead = chars.clone();
        let text = take_word(&mut ahead);
        let next = ahead.peek().copied();
        if next == Some('!') {
            ahead.next();
            *chars = ahead;
            return self.reference(Some(&text), chars);
        }
        if next == Some('(') {
            ahead.next();
            *chars = ahead;
            let args = self.args(chars, true)?;
            return call(&text, args);
        }
        if next == Some('[') {
            return Err(format!("it reads the table {text}"));
        }
        let ranged = next == Some(':');
        match corner(&text) {
            Some((Some(_), Some(_))) => return self.reference(None, chars),
            Some(_) if ranged => return self.reference(None, chars),
            _ => {}
        }
        *chars = ahead;
        if text.starts_with(|c: char| c.is_ascii_digit() || c == '.') {
            // 1.5E+3: the sign is part of the number.
            let mut out = text;
            if out.ends_with(['e', 'E']) {
                out.extend(chars.next_if(|c| matches!(c, '+' | '-')));
                out.push_str(&take_word(chars));
            }
            return Ok(out);
        }
        if text.eq_ignore_ascii_case("true") || text.eq_ignore_ascii_case("false") {
            return Ok(text);
        }
        let means = match self.names.get(&text.to_lowercase()) {
            Some(Some(means)) if self.deep < 8 => means,
            Some(_) => return Err(format!("the name {text} means more than one thing")),
            None => return Err(format!("recalc doesn't know the name {text}")),
        };
        let means = Translate {
            deep: self.deep + 1,
            ..*self
        }
        .formula(means)
        .map_err(|e| format!("the name {text}: {e}"))?;
        // A cell or a range as it is; anything longer as one value.
        let plain = expr::bare_refs(&means).first() == Some(&(0..means.len()));
        Ok(if plain { means } else { format!("({means})") })
    }

    /// A cell or range, on another sheet when one is named. A whole column or
    /// row becomes the part the sheet uses, with room to grow.
    fn reference(&self, sheet: Option<&str>, chars: &mut Chars) -> Result<String, String> {
        let (prefix, on) = match sheet {
            None => (String::new(), self.host),
            Some(name) if name.contains('[') => return Err("it reads another workbook".into()),
            Some(name) => {
                let on = self
                    .sheets
                    .iter()
                    .find(|s| s.name.to_lowercase() == name.to_lowercase())
                    .ok_or_else(|| format!("there's no sheet {name}"))?;
                let to = on.on.clone().unwrap_or_else(|| clean(&on.name));
                (format!("{}!", quote_sheet(&to)), on)
            }
        };
        if chars.peek() == Some(&'#') {
            return Err("it reads a cell that was deleted".into());
        }
        let from = take_word(chars);
        let Some(a) = corner(&from) else {
            return Err(format!("recalc can't read the reference {prefix}{from}"));
        };
        let mut ahead = chars.clone();
        let b = ahead.next_if_eq(&':').and_then(|_| {
            // Its own sheet may be named again: `Data!A1:Data!A9`.
            let mut to = take_word(&mut ahead);
            if ahead.next_if_eq(&'!').is_some() {
                to = take_word(&mut ahead);
            }
            let end = corner(&to)?;
            (ahead.peek() != Some(&'(')).then_some((end, to))
        });
        let from = from.to_ascii_uppercase();
        let Some((b, to)) = b else {
            return match a {
                (Some(_), Some(_)) => Ok(format!("{prefix}{from}")),
                _ => Err(format!("recalc can't read the reference {prefix}{from}")),
            };
        };
        *chars = ahead;
        let to = to.to_ascii_uppercase();
        let (rows, cols) = on.extent;
        // Past the last row, so rows added below are in it.
        let room = |n: u32| (n + 20).div_ceil(100) * 100;
        Ok(match (a, b) {
            ((Some(_), Some(_)), (Some(_), Some(_))) => format!("{prefix}{from}:{to}"),
            ((Some(_), None), (Some(_), None)) => format!("{prefix}{from}$1:{to}${}", room(rows)),
            ((None, Some(_)), (None, Some(_))) => {
                let last = a1_name(cols + 5, 1);
                let last = last.trim_end_matches('1');
                format!("{prefix}$A{from}:${last}{to}")
            }
            _ => return Err(format!("recalc can't read the range {from}:{to}")),
        })
    }
}

/// A call as recalc writes it. Only where Excel's meaning has another name
/// here; a function recalc doesn't have is found out when the formula is read.
fn call(name: &str, mut args: Vec<String>) -> Result<String, String> {
    let upper = name.to_uppercase();
    let upper = upper
        .trim_start_matches("_XLFN.")
        .trim_start_matches("_XLWS.");
    let n = args.len();
    let to = match (upper, n) {
        ("COUNT", _) => "COUNTNUMBERS",
        ("COUNTIF" | "COUNTIFS", _) => "COUNTMATCHES",
        ("SUMIF", 2) => {
            args.insert(0, args[0].clone());
            "SUMIFS"
        }
        ("SUMIF", 3) => {
            args.rotate_right(1);
            "SUMIFS"
        }
        ("MATCH", 2) => {
            args.push("1".into());
            "MATCH"
        }
        ("LOOKUP", 3) => {
            return Ok(format!(
                "INDEX({},MATCH({},{},1))",
                args[2], args[0], args[1]
            ))
        }
        ("LOOKUP", _) => return Err("recalc's LOOKUP takes three arguments".into()),
        ("STDEV.S", _) => "STDEV",
        ("STDEV.P", _) => "STDEVP",
        ("VAR.S", _) => "VAR",
        ("VAR.P", _) => "VARP",
        ("RANK.EQ", _) => "RANK",
        ("SUBTOTAL", 2..) => {
            let which = args.remove(0);
            match which.trim() {
                "1" | "101" => "AVERAGE",
                "2" | "102" => "COUNTNUMBERS",
                "3" | "103" => "COUNTA",
                "4" | "104" => "MAX",
                "5" | "105" => "MIN",
                "9" | "109" => "SUM",
                _ => return Err(format!("recalc doesn't have SUBTOTAL {which}")),
            }
        }
        (other, _) => other,
    };
    Ok(format!("{to}({})", args.join(",")))
}

// ---- looks ----

/// A cell's look, in the terms recalc has.
fn look(style: &calamine::Style) -> Option<Format> {
    use calamine::HorizontalAlignment as H;
    let mut f = Format::default();
    if let Some(font) = &style.font {
        f.bold = font.is_bold();
        f.italic = font.is_italic();
    }
    if let Some(a) = &style.alignment {
        f.wrap = a.wrap_text;
        f.align = match a.horizontal {
            H::Left => Some(Align::Left),
            H::Center => Some(Align::Center),
            H::Right => Some(Align::Right),
            _ => None,
        };
    }
    if let Some(n) = &style.number_format {
        number_look(&n.format_code, &mut f);
    }
    (!f.is_plain()).then_some(f)
}

/// `#,##0.00`, `0%`, `$#,##0`, `[$€-407]0.00` as a preset. A date's value says
/// it already, and a plain `0` stays plain: it's as likely a year.
fn number_look(code: &str, f: &mut Format) {
    let first = code.split(';').next().unwrap_or_default();
    // What isn't digits: quoted text, `\x`, `_x` (a space as wide as x), `[…]`.
    let (mut bare, mut symbols) = (String::new(), String::new());
    let mut chars = first.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => symbols.extend(chars.by_ref().take_while(|c| *c != '"')),
            '\\' => symbols.extend(chars.next()),
            '_' | '*' => {
                chars.next();
            }
            '[' => {
                let inside: String = chars.by_ref().take_while(|c| *c != ']').collect();
                if let Some(money) = inside.strip_prefix('$') {
                    symbols.push_str(money.split('-').next().unwrap_or_default());
                }
            }
            '$' | '€' | '£' | '¥' | '₹' => symbols.push(c),
            c => bare.push(c.to_ascii_lowercase()),
        }
    }
    if !bare.contains(['0', '#']) || bare.contains(['y', 'd', 'h', 'e', '/', '?']) {
        return;
    }
    let after = bare.split_once('.').map_or("", |(_, d)| d);
    let decimals = after.chars().take_while(|c| matches!(c, '0' | '#')).count() as u8;
    let currency = [
        ("$", "USD"),
        ("€", "EUR"),
        ("£", "GBP"),
        ("¥", "JPY"),
        ("₹", "INR"),
    ]
    .iter()
    .find(|(s, code)| symbols.contains(s) || symbols.contains(code));
    if bare.contains('%') {
        f.num = Some(NumFormat::Percent);
        f.ratio = true;
    } else if let Some((_, code)) = currency {
        f.num = Some(NumFormat::Currency);
        f.currency = (*code != "USD").then(|| (*code).to_string());
    } else if decimals > 0 {
        f.num = Some(NumFormat::Number);
    } else if bare.contains(',') {
        f.num = Some(NumFormat::Integer);
        return;
    } else {
        return;
    }
    f.decimals = Some(decimals.min(10));
}

/// What the library doesn't read: column widths and frozen panes, by sheet
/// name, and whether the saved values were ever worked out.
#[derive(Default)]
struct View {
    sheets: HashMap<String, SheetView>,
    /// `fullCalcOnLoad`: written by a program that leaves formulas to Excel,
    /// so what's saved beside them is a placeholder.
    unsaved: bool,
}

#[derive(Default)]
struct SheetView {
    /// Column (from 1) to width in pixels.
    widths: Vec<(u32, u32)>,
    frozen: (u32, u32),
}

fn views(path: &Path) -> Result<View> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path)?)?;
    let mut part = |name: &str| -> Result<String> {
        let mut out = Vec::new();
        // What's wanted is before the cells.
        zip.by_name(name)?.take(1 << 20).read_to_end(&mut out)?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    };
    let tag = |name: &str| regex::Regex::new(&format!(r"<(?:\w+:)?{name}\s[^>]*>"));
    let attr = |tag: &str, name: &str| -> Option<String> {
        let (_, rest) = tag.split_once(&format!(" {name}=\""))?;
        Some(rest.split_once('"')?.0.to_string())
    };
    let book = part("xl/workbook.xml")?;
    let rels = part("xl/_rels/workbook.xml.rels")?;
    let targets: HashMap<String, String> = tag("Relationship")?
        .find_iter(&rels)
        .filter_map(|m| Some((attr(m.as_str(), "Id")?, attr(m.as_str(), "Target")?)))
        .collect();
    let mut out = View {
        unsaved: tag("calcPr")?
            .find(&book)
            .and_then(|m| attr(m.as_str(), "fullCalcOnLoad"))
            .is_some_and(|v| v == "1" || v == "true"),
        ..View::default()
    };
    let (col, pane) = (tag("col")?, tag("pane")?);
    for m in tag("sheet")?.find_iter(&book) {
        let (Some(name), Some(id)) = (attr(m.as_str(), "name"), attr(m.as_str(), "r:id")) else {
            continue;
        };
        let Some(target) = targets.get(&id) else {
            continue;
        };
        let file = match target.strip_prefix('/') {
            Some(whole) => whole.to_string(),
            None => format!("xl/{target}"),
        };
        let Ok(xml) = part(&file) else { continue };
        let head = xml.split("<sheetData").next().unwrap_or_default();
        let mut view = SheetView::default();
        let n = |t: &str, a: &str| attr(t, a).and_then(|v| v.parse::<f64>().ok());
        for m in col.find_iter(head) {
            let (t, custom) = (m.as_str(), attr(m.as_str(), "width"));
            let (Some(from), Some(to), Some(_)) = (n(t, "min"), n(t, "max"), custom) else {
                continue;
            };
            let px = (n(t, "width").unwrap_or(9.0) * 7.0 + 5.0).clamp(40.0, 600.0) as u32;
            // A width for "every column to the right" isn't one for each.
            for c in from as u32..=(to as u32).min(from as u32 + 100) {
                view.widths.push((c, px));
            }
        }
        if let Some(m) = pane.find(head) {
            if attr(m.as_str(), "state").is_some_and(|s| s.starts_with("frozen")) {
                let at = |a| n(m.as_str(), a).unwrap_or(0.0) as u32;
                view.frozen = (at("ySplit"), at("xSplit"));
            }
        }
        out.sheets.insert(unescape(&name), view);
    }
    Ok(out)
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The board's layout: the first sheet's at the top, the others by name.
fn layout(sheets: &[Sheet], view: &View) -> serde_json::Value {
    let one = |s: &Sheet| {
        let none = SheetView::default();
        let v = view.sheets.get(&s.name).unwrap_or(&none);
        let widths: serde_json::Map<_, _> = v
            .widths
            .iter()
            .filter(|(c, _)| *c <= s.extent.1)
            .map(|(c, px)| (c.to_string(), (*px).into()))
            .collect();
        serde_json::json!({
            "widths": widths,
            "frozenRows": v.frozen.0.min(20),
            "frozenCols": v.frozen.1.min(10),
        })
    };
    let mut out = one(&sheets[0]);
    let others: serde_json::Map<_, _> = sheets[1..]
        .iter()
        .filter_map(|s| Some((s.on.clone()?, one(s))))
        .collect();
    if !others.is_empty() {
        out["sheets"] = others.into();
    }
    out
}

/// List the formulas kept as values on a sheet of their own.
fn note_kept(engine: &mut Engine, report: &Report, by: Actor) -> Result<()> {
    if report.kept.is_empty() {
        return Ok(());
    }
    let mut notes = NOTES.to_string();
    let mut n = 2;
    while engine.sheets().find(&notes).is_some() {
        notes = format!("{NOTES} {n}");
        n += 1;
    }
    engine.add_sheet(&notes)?;
    let mut cells = Vec::new();
    let mut row = |r: usize, texts: [&str; 4]| {
        for (c, text) in texts.into_iter().enumerate() {
            let at = a1_name(c as u32 + 1, r as u32 + 1);
            cells.push((on_sheet(Some(&notes), &at), text.to_string()));
        }
    };
    row(
        0,
        [
            "Cell",
            "Excel's formula",
            "Kept as this value",
            "Why it isn't a formula here",
        ],
    );
    for (i, k) in report.kept.iter().enumerate() {
        row(i + 1, [&k.cell, &k.formula, &k.value, &k.why]);
    }
    let bold = Format {
        bold: true,
        ..Format::default()
    };
    let heads = (1..=4)
        .map(|c| (on_sheet(Some(&notes), &a1_name(c, 1)), bold.clone()))
        .collect();
    engine
        .fill_board(cells, Vec::new(), &heads, by)
        .context("writing the import notes")?;
    let mut layout: serde_json::Value = serde_json::from_str(&engine.layout()?)?;
    layout["sheets"][&notes] = serde_json::json!({"widths": {"1": 90, "2": 320, "3": 150, "4": 380}, "frozenRows": 1, "frozenCols": 0});
    engine.set_layout(&layout.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CellState;
    use rust_xlsxwriter::{ExcelDateTime, Format as X, Formula, Workbook};
    use std::io::Write as _;

    /// The workbook as Excel would have saved it: the writer asks for a
    /// recalculation on load, which says its results are placeholders.
    fn settle(path: &Path) {
        let mut old = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for i in 0..old.len() {
            let mut f = old.by_index(i).unwrap();
            let name = f.name().unwrap().to_string();
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            if name == "xl/workbook.xml" {
                let text = String::from_utf8(data).unwrap();
                assert!(text.contains("fullCalcOnLoad"));
                data = text.replace(" fullCalcOnLoad=\"1\"", "").into_bytes();
            }
            out.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            out.write_all(&data).unwrap();
        }
        std::fs::write(path, out.finish().unwrap().into_inner()).unwrap();
    }

    /// Two sheets, a named cell and a named range; `formulas` go down column
    /// A of a third, each with the value Excel had.
    fn workbook(path: &Path, formulas: &[(&str, &str)]) {
        let mut book = Workbook::new();
        let bold = X::new().set_bold();
        let money = X::new().set_num_format("$#,##0.00");
        let euros = X::new().set_num_format("[$€-407]#,##0");
        let pct = X::new().set_num_format("0.0%");
        let date = X::new().set_num_format("d mmm yyyy");
        let s = book.add_worksheet().set_name("Orders, 2026").unwrap();
        for (c, h) in ["Item", "Cost", "Date", "Share"].into_iter().enumerate() {
            s.write_with_format(0, c as u16, h, &bold).unwrap();
        }
        for (r, (item, cost, day)) in [
            ("Desk", 250.0, 1),
            ("chair", 1200.5, 15),
            ("=1+1", 40.0, 20),
        ]
        .into_iter()
        .enumerate()
        {
            let r = r as u32 + 1;
            s.write_string(r, 0, item).unwrap();
            s.write_number_with_format(r, 1, cost, if r == 1 { &money } else { &euros })
                .unwrap();
            let on = ExcelDateTime::from_ymd(2026, 3, day).unwrap();
            s.write_datetime_with_format(r, 2, on, &date).unwrap();
            s.write_number_with_format(r, 3, 0.75 * f64::from(r), &pct)
                .unwrap();
        }
        s.write_string(4, 0, "$ touch hacked").unwrap();
        s.set_column_width(0, 30).unwrap();
        s.set_freeze_panes(1, 0).unwrap();
        let s = book.add_worksheet().set_name("Rates").unwrap();
        s.write(0, 0, "Tax").unwrap();
        s.write_number_with_format(0, 1, 0.08, &pct).unwrap();
        s.write_boolean(1, 1, true).unwrap();
        s.write_number(2, 1, 2024.0).unwrap();
        book.define_name("Tax", "=Rates!$B$1").unwrap();
        book.define_name("Costs", "='Orders, 2026'!$B$2:$B$4")
            .unwrap();
        let s = book.add_worksheet().set_name("Sums").unwrap();
        for (r, (f, v)) in formulas.iter().enumerate() {
            s.write_formula(r as u32, 0, Formula::new(*f).set_result(*v))
                .unwrap();
        }
        book.save(path).unwrap();
    }

    fn open(formulas: &[(&str, &str)], settled: bool) -> (tempfile::TempDir, Engine, Report) {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("Book.xlsx");
        workbook(&file, formulas);
        if settled {
            settle(&file);
        }
        std::fs::create_dir(d.path().join("b")).unwrap();
        let mut e = Engine::open(&d.path().join("b")).unwrap();
        let report = import(&mut e, &file, Actor::Human).unwrap();
        (d, e, report)
    }

    const O: &str = "'Orders, 2026'";

    #[tokio::test]
    async fn a_workbook_comes_over_as_it_was() {
        let (d, e, report) = open(&[], true);
        assert!(report.kept.is_empty());
        assert_eq!(e.sheets().first, "Orders 2026", "no comma in a sheet here");
        assert_eq!(e.sheets().others, ["Rates", "Sums"]);
        let v = |n: &str| e.cell(n).unwrap().value.clone();
        assert_eq!(
            [v("A2"), v("B3"), v("C3")],
            ["Desk", "1200.5", "2026-03-15"]
        );
        assert_eq!([v("Rates!B1"), v("Rates!B2")], ["0.08", "true"]);
        // Text is text, whatever it starts with.
        assert_eq!([v("A4"), v("A5")], ["=1+1", "$ touch hacked"]);
        assert!(e.cell("A5").unwrap().source.is_none());
        assert!(!d.path().join("b/hacked").exists());
        let look = |n: &str| e.cell(n).unwrap().format.clone().unwrap_or_default();
        assert!(look("A1").bold);
        assert_eq!(
            (look("B2").num, look("B2").decimals, look("B2").currency),
            (Some(NumFormat::Currency), Some(2), None)
        );
        assert_eq!(look("B3").currency.as_deref(), Some("EUR"));
        assert!(look("D3").ratio && look("D3").num == Some(NumFormat::Percent));
        assert!(e.cell("Rates!B3").unwrap().format.is_none(), "a year");
        let layout: serde_json::Value = serde_json::from_str(&e.layout().unwrap()).unwrap();
        assert_eq!(layout["frozenRows"], 1);
        assert!(layout["widths"]["1"].as_u64().unwrap() > 180, "{layout}");
        assert!(e.sheets().find(NOTES).is_none());
    }

    #[tokio::test]
    async fn formulas_come_over_live_when_recalc_agrees() {
        let cases = [
            (
                format!("=SUM({O}!B2:B4)"),
                "1490.5",
                "=SUM('Orders 2026'!B2:B4)",
            ),
            (
                "=SUM(Costs)*Tax".into(),
                "119.24",
                "=SUM('Orders 2026'!$B$2:$B$4)*Rates!$B$1",
            ),
            (
                format!("=COUNT({O}!A1:D5)"),
                "9",
                "=COUNTNUMBERS('Orders 2026'!A1:D5)",
            ),
            (
                format!("=COUNTIF({O}!A:A,\"CHAIR\")"),
                "1",
                "=COUNTMATCHES('Orders 2026'!A$1:A$100,\"CHAIR\")",
            ),
            (
                format!("=SUMIF({O}!A2:A4,\"desk\",{O}!B2:B4)"),
                "250",
                "=SUMIFS('Orders 2026'!B2:B4,'Orders 2026'!A2:A4,\"desk\")",
            ),
            (
                format!("=MATCH(300,{O}!B2:B3)"),
                "1",
                "=MATCH(300,'Orders 2026'!B2:B3,1)",
            ),
            ("=_xlfn.STDEV.S(1,2,3)".into(), "1", "=STDEV(1,2,3)"),
            (
                "=IF(TRUE,\"a\"\"b, (c\",1.5E+3)".into(),
                "a\"b, (c",
                "=IF(TRUE,\"a\"\"b, (c\",1.5E+3)",
            ),
            ("=Rates!B1%-1".into(), "-0.9992", "=Rates!B1%*1-1"),
            (format!("={O}!C2+30"), "46112", "='Orders 2026'!C2+30"),
        ];
        let given: Vec<(&str, &str)> = cases.iter().map(|(f, v, _)| (f.as_str(), *v)).collect();
        let (_d, mut e, report) = open(&given, true);
        assert!(report.kept.is_empty(), "{:#?}", report.kept);
        for (i, (_, v, source)) in cases.iter().enumerate() {
            let c = e.cell(&format!("Sums!A{}", i + 1)).unwrap();
            assert_eq!(c.source.as_deref(), Some(*source));
            let v = if *v == "46112" { "2026-03-31" } else { v };
            assert_eq!(
                (c.value.as_str(), &c.state),
                (v, &CellState::Ok),
                "{source}"
            );
        }
        e.set("B2", "350", Actor::Human).unwrap();
        assert_eq!(e.cell("Sums!A1").unwrap().value, "1590.5");
    }

    #[tokio::test]
    async fn a_formula_recalc_would_get_wrong_keeps_excels_value_and_is_listed() {
        let (_d, e, report) = open(
            &[
                ("=OFFSET(Rates!A1,0,1)", "0.08"),
                ("=TRIM(\"a   b\")", "a b"),
                ("=SUM({1,2,3})", "6"),
                ("=SUM([1]Other!A1)", "9"),
                ("=A1*2", "0.16"),
                ("=1/0", "#DIV/0!"),
                ("=Nope+1", "3"),
            ],
            true,
        );
        let kept: Vec<_> = report.kept.iter().map(|k| k.cell.as_str()).collect();
        assert_eq!(
            kept,
            ["Sums!A1", "Sums!A2", "Sums!A3", "Sums!A4", "Sums!A7"]
        );
        let v = |n: &str| e.cell(n).unwrap().value.clone();
        assert_eq!([v("Sums!A1"), v("Sums!A2")], ["0.08", "a b"]);
        assert!(e.cell("Sums!A1").unwrap().source.is_none());
        // One over a kept value still works.
        assert_eq!((v("Sums!A5"), report.formulas), ("0.16".into(), 2));
        assert!(matches!(
            e.cell("Sums!A6").unwrap().state,
            CellState::Error(_)
        ));
        // The list, with the formula as text.
        assert_eq!(v("Import notes!A2"), "Sums!A1");
        assert_eq!(v("Import notes!B2"), "=OFFSET(Rates!A1,0,1)");
        assert!(
            v("Import notes!D3").contains("Excel had"),
            "{}",
            v("Import notes!D3")
        );
        assert_eq!(
            report.summary(),
            "28 cells, 2 formulas; 5 formulas kept as their values, listed on the sheet Import notes"
        );
    }

    /// Python's writers leave 0 beside every formula and ask Excel to work
    /// them out; so does recalc.
    #[tokio::test]
    async fn placeholder_results_are_not_taken_for_excels() {
        let (_d, e, report) = open(&[("=SUM(Costs)", "0"), ("=ROW()", "0")], false);
        assert_eq!(e.cell("Sums!A1").unwrap().value, "1490.5");
        assert_eq!(report.kept.len(), 1);
    }

    #[tokio::test]
    async fn what_is_not_a_workbook_or_has_no_room_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("Book.xlsx");
        std::fs::create_dir(d.path().join("b")).unwrap();
        let mut e = Engine::open(&d.path().join("b")).unwrap();
        for junk in [&b""[..], b"not a zip", b"PK\x03\x04"] {
            std::fs::write(&file, junk).unwrap();
            let err = import(&mut e, &file, Actor::Human).unwrap_err().to_string();
            assert!(err.contains("as an Excel workbook"), "{err}");
        }
        workbook(&file, &[]);
        let whole = std::fs::read(&file).unwrap();
        for part in 1..20 {
            std::fs::write(&file, &whole[..whole.len() * part / 20]).unwrap();
            assert!(import(&mut e, &file, Actor::Human).is_err());
        }
        std::fs::write(&file, &whole).unwrap();
        e.set("A1", "mine", Actor::Human).unwrap();
        let err = import(&mut e, &file, Actor::Human).unwrap_err().to_string();
        assert!(err.contains("already has cells"), "{err}");
    }

    #[test]
    fn sheet_names_recalc_cannot_use_are_mended() {
        for (name, want) in [
            ("Orders, 2026", "Orders 2026"),
            ("P&L (Q1)", "P&L (Q1)"),
            ("a;b!c", "a b c"),
            ("#1", "1"),
            ("History", "Sheet History"),
            ("{}", "Sheet"),
        ] {
            assert_eq!(clean(name), want);
            assert!(valid_sheet(&clean(name)), "{name}");
        }
    }

    #[test]
    fn documents_named_beside_the_workbook_come_into_the_board() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("work");
        std::fs::create_dir_all(home.join("contracts/.hidden")).unwrap();
        for f in [
            "contracts/a.pdf",
            "contracts/b.pdf",
            "note.txt",
            "CLAUDE.md",
            "contracts/.hidden/c.pdf",
            "run.sh",
            "unnamed.pdf",
        ] {
            std::fs::write(home.join(f), f).unwrap();
        }
        std::fs::write(dir.path().join("secret.txt"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("secret.txt"), home.join("link.txt")).unwrap();
        let mut book = Workbook::new();
        let s = book.add_worksheet();
        for (row, v) in [
            "File",
            "contracts/a.pdf",
            "contracts/a.pdf, contracts/b.pdf",
            "note.txt",
            "CLAUDE.md",
            "contracts/.hidden/c.pdf",
            "run.sh",
            "../secret.txt",
            "link.txt",
            "gone.pdf",
        ]
        .into_iter()
        .enumerate()
        {
            s.write(row as u32, 0, v).unwrap();
        }
        s.write(10, 0, dir.path().join("secret.txt").to_str().unwrap())
            .unwrap();
        let file = home.join("Book.xlsx");
        book.save(&file).unwrap();
        let board = dir.path().join("board");
        std::fs::create_dir(&board).unwrap();
        let mut e = Engine::open(&board).unwrap();
        let report = import(&mut e, &file, Actor::Human).unwrap();
        assert_eq!(report.documents, 3);
        assert!(
            report
                .summary()
                .ends_with("; copied in 3 documents its cells name"),
            "{}",
            report.summary()
        );
        let mut there: Vec<String> = ignore::WalkBuilder::new(&board)
            .build()
            .flatten()
            .filter(|f| f.file_type().is_some_and(|t| t.is_file()))
            .map(|f| f.path().strip_prefix(&board).unwrap().display().to_string())
            .collect();
        there.sort();
        assert_eq!(there, ["contracts/a.pdf", "contracts/b.pdf", "note.txt"]);
        assert_eq!(e.cell("A2").unwrap().value, "contracts/a.pdf");
    }
}
