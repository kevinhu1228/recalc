//! The `=` expression language: cell refs, A1 ranges (as function arguments
//! only), suffixed refs (`{B2.mark}`, see `META`), arithmetic, comparison, and
//! functions.
//!
//! There is one dialect. What recalc had first keeps its meaning, since saved
//! boards rely on it: `==` minds capitals, `count` counts what isn't blank,
//! two-argument `match` is exact (`Func`). Everything added since is what
//! Excel does with the same text (`functions`, `=` and `<>`, `^`, `50%`).

use crate::model::{cell_coord, range_cells, ref_name, A1Ref};

mod charts;
pub mod dates;
mod functions;

pub(crate) use charts::UNEVEN;
pub use charts::{chart_spec, quoted, rewrite_chart, Change as ChartChange, Spec as ChartSpec};
pub use functions::{docs, FuncDoc};

/// Suffixes that read a cell's facts instead of its value: last run's exit
/// code, stderr, duration (ms), cost (USD), last writer, review mark, and
/// whether its citation was found.
pub const META: &[&str] = &["code", "err", "dur", "cost", "model", "by", "mark", "cited"];

/// How `IFERROR(B2, 0)` asks a lookup whether B2 is in error, though it still
/// shows its last good value. Not something a formula can be written with.
pub const IN_ERROR: &str = "#error";

/// How a comparison asks a lookup whether A2 is an empty cell of the grid,
/// which is 0 or false, as in Excel. A named cell, a fact of a run or a command
/// that printed nothing isn't: a check on one mustn't pass for want of an
/// answer.
pub const EMPTY: &str = "#empty";

/// `B2.mark` as (`B2`, Some(`mark`)); a plain name as (name, None).
pub fn split_meta(r: &str) -> (&str, Option<&str>) {
    match r.rsplit_once('.') {
        Some((base, m)) if META.contains(&m) || m == IN_ERROR || m == EMPTY => (base, Some(m)),
        _ => (r, None),
    }
}

#[derive(Debug, PartialEq)]
pub enum Ast {
    Num(f64),
    Str(String),
    Ref(String),
    Call(Func, Vec<Arg>),
    Neg(Box<Ast>),
    /// `50%`
    Percent(Box<Ast>),
    Bin(Op, Box<Ast>, Box<Ast>),
}

/// The cells of a range, row by row, and how many are in a row, so functions
/// over tables can tell its columns. A list (`{a, b}`) is one column.
#[derive(Debug, Clone, PartialEq)]
pub struct Range {
    pub cells: Vec<String>,
    pub cols: usize,
}

impl Range {
    /// `A1:B3`, with a sheet or anchors as written.
    fn rect(from: &str, to: &str) -> Option<Range> {
        let cells = range_cells(from, to)?;
        let col = |name: &String| cell_coord(name).map(|(_, c, _)| c);
        let cols = (col(cells.last()?)? - col(cells.first()?)?) as usize + 1;
        Some(Range { cells, cols })
    }

    /// The range a named cell's value names (`A2:A20`).
    fn named(value: &str) -> Option<Range> {
        let (a, b) = value.split_once(':')?;
        Range::rect(a.trim(), b.trim())
    }
}

/// A function argument: an expression, or a range already expanded to its
/// member cell names. Ranges are only legal here, never as bare values.
#[derive(Debug, PartialEq)]
pub enum Arg {
    Expr(Ast),
    Range(Range),
    /// Left out: `XLOOKUP(a, b, c, , -1)`.
    Omitted,
}

/// The functions recalc had first, and `Xl` for those added since (see the
/// module doc).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Func {
    // aggregates
    Sum,
    Avg,
    Count,
    Min,
    Max,
    Median,
    CountIf,
    CountIfs,
    SumIf,
    // numbers
    Round,
    Abs,
    // logic
    If,
    And,
    Or,
    Not,
    // text
    Concat,
    Len,
    Lower,
    Upper,
    Trim,
    // lookup
    Lookup,
    Match,
    Xl(&'static functions::Xl),
}

impl Func {
    /// Recognized case-insensitively, so `SUM(...)` and `sum(...)` both work.
    fn from_name(name: &str) -> Option<Func> {
        Some(match name.to_ascii_lowercase().as_str() {
            "sum" => Func::Sum,
            "avg" | "average" => Func::Avg,
            "count" | "counta" => Func::Count,
            "min" => Func::Min,
            "max" => Func::Max,
            "median" => Func::Median,
            "round" => Func::Round,
            "abs" => Func::Abs,
            "countif" => Func::CountIf,
            "countifs" => Func::CountIfs,
            "sumif" => Func::SumIf,
            "if" => Func::If,
            "and" => Func::And,
            "or" => Func::Or,
            "not" => Func::Not,
            "concat" | "concatenate" => Func::Concat,
            "len" => Func::Len,
            "lower" => Func::Lower,
            "upper" => Func::Upper,
            "trim" => Func::Trim,
            "lookup" => Func::Lookup,
            "match" => Func::Match,
            name => return functions::find(name).map(Func::Xl),
        })
    }

    /// The signature shown in arity errors and the UI cheatsheet.
    pub fn signature(self) -> &'static str {
        match self {
            Func::Sum => "sum(range or value, ...)",
            Func::Avg => "avg(range or value, ...)",
            Func::Count => "count(range or value, ...)",
            Func::Min => "min(range or value, ...)",
            Func::Max => "max(range or value, ...)",
            Func::Median => "median(range or value, ...)",
            Func::Round => "round(number[, digits])",
            Func::Abs => "abs(number)",
            Func::CountIf => "countif(range, criterion)",
            Func::CountIfs => "countifs(range, criterion, range, criterion, ...)",
            Func::SumIf => "sumif(range, criterion[, sum_range])",
            Func::If => "if(cond, then[, else])",
            Func::And => "and(cond, ...)",
            Func::Or => "or(cond, ...)",
            Func::Not => "not(cond)",
            Func::Concat => "concat(value, ...)",
            Func::Len => "len(text)",
            Func::Lower => "lower(text)",
            Func::Upper => "upper(text)",
            Func::Trim => "trim(text)",
            Func::Lookup => "lookup(key, search_range, result_range)",
            Func::Match => "match(key, range[, type])",
            Func::Xl(x) => x.sig,
        }
    }

    /// Parse-time argument check. Each slot takes a range or an expression;
    /// trailing slots past `min` are optional, and variadics repeat the last.
    fn check_args(self, args: &[Arg]) -> Result<(), String> {
        const R: bool = true; // range
        const E: bool = false; // expression
        let (slots, min): (&[bool], usize) = match self {
            Func::Sum | Func::Avg | Func::Count | Func::Min | Func::Max | Func::Median => (&[R], 1),
            Func::Round => (&[E, E], 1),
            Func::Abs => (&[E], 1),
            Func::CountIf => (&[R, E], 2),
            // Pairs; checked below.
            Func::CountIfs => (&[R, E], 2),
            Func::SumIf => (&[R, E, R], 2),
            Func::If => (&[E, E, E], 2),
            Func::And | Func::Or => (&[E], 1),
            Func::Not | Func::Len | Func::Lower | Func::Upper | Func::Trim => (&[E], 1),
            Func::Concat => (&[E], 1),
            Func::Lookup => (&[E, R, R], 3),
            Func::Match => (&[E, R], 2),
            Func::Xl(x) => {
                return if (x.min..=x.max).contains(&args.len()) {
                    Ok(())
                } else {
                    Err(format!("expected {}", x.sig))
                }
            }
        };
        let aggregate = matches!(
            self,
            Func::Sum | Func::Avg | Func::Count | Func::Min | Func::Max | Func::Median
        );
        // Aggregates take any mix of ranges, named ranges and values.
        if aggregate {
            return if args.iter().all(|a| *a == Arg::Omitted) {
                Err(format!("expected {}", self.signature()))
            } else {
                Ok(())
            };
        }
        if self == Func::CountIfs {
            let pairs = args.len() >= 2 && args.len().is_multiple_of(2);
            let shaped = args.iter().enumerate().all(|(i, a)| {
                if i % 2 == 0 {
                    matches!(a, Arg::Range(_) | Arg::Expr(Ast::Ref(_)))
                } else {
                    matches!(a, Arg::Expr(_))
                }
            });
            return if pairs && shaped {
                Ok(())
            } else {
                Err(format!("expected {}", self.signature()))
            };
        }
        // These take ranges too, as in Excel.
        let variadic = matches!(self, Func::And | Func::Or | Func::Concat);
        if variadic && !args.is_empty() && !args.contains(&Arg::Omitted) {
            return Ok(());
        }
        let ok_len = if variadic {
            args.len() >= min
        } else {
            args.len() >= min && args.len() <= slots.len()
        };
        if !ok_len {
            return Err(format!("expected {}", self.signature()));
        }
        for (i, arg) in args.iter().enumerate() {
            let want_range = *slots.get(i).unwrap_or(&slots[slots.len() - 1]);
            // A range slot also takes a ref to a named range, resolved at eval.
            let ok = if want_range {
                matches!(arg, Arg::Range(_) | Arg::Expr(Ast::Ref(_)))
            } else {
                matches!(arg, Arg::Expr(_))
            };
            if !ok {
                return Err(format!("expected {}", self.signature()));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    /// `&`: text joined, as in Excel and Sheets.
    Concat,
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    /// `^`
    Pow,
    /// `=` and `<>`: equal as Excel has it, whatever the capitals, a blank
    /// being both 0 and "".
    Same,
    Differs,
}

const MAX_DEPTH: usize = 200;

/// How deep the parser would recurse: open parens plus consecutive unary minuses.
fn nesting(toks: &[Tok]) -> usize {
    let (mut parens, mut unary, mut deepest) = (0usize, 0usize, 0usize);
    let mut expect_value = true;
    for t in toks {
        match t {
            Tok::LParen => {
                parens += 1;
                expect_value = true;
            }
            Tok::RParen => {
                parens = parens.saturating_sub(1);
                expect_value = false;
            }
            Tok::Op(Op::Sub | Op::Add) if expect_value => unary += 1,
            Tok::Op(_) | Tok::Comma => expect_value = true,
            _ => {
                unary = 0;
                expect_value = false;
            }
        }
        deepest = deepest.max(parens + unary);
    }
    deepest
}

/// Parse the text after the `=` prefix.
pub fn parse(src: &str) -> Result<Ast, String> {
    let toks = lex(src)?;
    // Parse and eval recurse per paren and unary minus; cap depth to avoid a
    // stack overflow.
    if nesting(&toks) > MAX_DEPTH {
        return Err(format!("nested more than {MAX_DEPTH} deep"));
    }
    let mut p = Parser { toks, pos: 0 };
    let ast = p.comparison()?;
    match p.peek() {
        None => Ok(ast),
        Some(t) => Err(format!("{} isn't expected there", t.shown())),
    }
}

/// Evaluate `{cell} <predicate>`, e.g. "!= ''". A parse error is an error;
/// an eval error means not met yet.
pub fn predicate(
    cell: &str,
    predicate: &str,
    lookup: &dyn Fn(&str) -> String,
) -> Result<bool, String> {
    let ast = parse(&format!("{{{cell}}} {predicate}"))
        .map_err(|e| format!("bad predicate {predicate:?}: {e}"))?;
    Ok(eval(&ast, lookup).is_ok_and(|v| v == "true"))
}

/// The cells whose facts (`{B2.mark}`) the expression reads, so a change to
/// those facts alone can trigger a recompute.
pub fn meta_reads(ast: &Ast) -> Vec<String> {
    let mut all = Vec::new();
    collect_refs(ast, &mut all);
    let mut out: Vec<String> = Vec::new();
    for r in all {
        if let (base, Some(_)) = split_meta(&r) {
            if !out.iter().any(|o| o == base) {
                out.push(base.to_string());
            }
        }
    }
    out
}

fn collect_refs(ast: &Ast, out: &mut Vec<String>) {
    match ast {
        Ast::Ref(name) => out.push(name.clone()),
        Ast::Call(_, args) => {
            for arg in args {
                match arg {
                    Arg::Expr(inner) => collect_refs(inner, out),
                    Arg::Range(r) => out.extend(r.cells.iter().cloned()),
                    Arg::Omitted => {}
                }
            }
        }
        Ast::Neg(inner) | Ast::Percent(inner) => collect_refs(inner, out),
        Ast::Bin(_, l, r) => {
            collect_refs(l, out);
            collect_refs(r, out);
        }
        Ast::Num(_) | Ast::Str(_) => {}
    }
}

/// Every cell name the expression references, ranges expanded.
pub fn deps(ast: &Ast) -> Vec<String> {
    let mut all = Vec::new();
    collect_refs(ast, &mut all);
    let mut seen = std::collections::HashSet::new();
    // `{B2.mark}` depends on B2.
    all.iter()
        .map(|r| split_meta(r).0)
        .filter(|r| seen.insert(r.to_string()))
        .map(str::to_string)
        .collect()
}

/// Whether the expression's value depends on the day it's worked out.
pub fn reads_today(ast: &Ast) -> bool {
    match ast {
        Ast::Call(f, args) => {
            matches!(f, Func::Xl(x) if x.name == "today")
                || args
                    .iter()
                    .any(|a| matches!(a, Arg::Expr(inner) if reads_today(inner)))
        }
        Ast::Neg(inner) | Ast::Percent(inner) => reads_today(inner),
        Ast::Bin(_, l, r) => reads_today(l) || reads_today(r),
        Ast::Num(_) | Ast::Str(_) | Ast::Ref(_) => false,
    }
}

/// Evaluate against current cell values. `lookup` returns "" for missing cells.
pub fn eval(ast: &Ast, lookup: &dyn Fn(&str) -> String) -> Result<String, String> {
    Ok(eval_val(ast, lookup)?.display())
}

/// What a lookup returns for a computed cell that hasn't answered yet (an
/// agent not run, a run in flight, a formula waiting on one), and for one
/// whose run failed without an answer. Both read as blank, except where a
/// number is needed: there, a pending answer makes the formula wait
/// (`WAITING`), and a failed one is its error.
pub const PENDING: &str = "\u{1}pending";
pub const FAILED: &str = "\u{1}failed";
/// How a lookup returns a formula that shows an error: this, then what went
/// wrong and where. The formula reading it goes wrong the same way, as in
/// Excel, so a total never quietly uses the number from before.
pub const BROKEN: &str = "\u{1}broken ";
/// The evaluation result for "an input it needs as a number isn't in yet".
pub const WAITING: &str = "waiting for an answer";

#[derive(Debug, Clone)]
enum Val {
    Num(f64),
    Str(String),
    /// A date, as its serial number.
    Date(i64),
    Pending,
    Failed,
    /// A formula in error, and what it says.
    Broken(String),
}

/// What cell `name` in error with `why` tells the formulas that read it; an
/// error passed on keeps the cell it started in.
pub fn broken_by(name: &str, why: &str) -> String {
    if why.starts_with("from ") {
        format!("{BROKEN}{why}")
    } else {
        format!("{BROKEN}from {name}: {why}")
    }
}

/// A value from a lookup, or the error of the formula it's from.
fn sound(v: String) -> Result<String, String> {
    match v.strip_prefix(BROKEN) {
        Some(why) => Err(why.to_string()),
        None => Ok(plain(v)),
    }
}

impl Val {
    fn num(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            Val::Str(s) => parse_number(s),
            Val::Date(d) => Some(*d as f64),
            Val::Pending | Val::Failed | Val::Broken(_) => None,
        }
    }

    /// Its serial number, if this is a date or the text of one.
    fn date(&self) -> Option<i64> {
        match self {
            Val::Date(d) => Some(*d),
            Val::Str(s) => dates::parse(s),
            _ => None,
        }
    }

    fn bool(b: bool) -> Val {
        Val::Str(b.to_string())
    }

    fn blank(&self) -> bool {
        match self {
            Val::Str(s) => s.trim().is_empty(),
            Val::Pending | Val::Failed => true,
            Val::Num(_) | Val::Date(_) | Val::Broken(_) => false,
        }
    }

    fn display(&self) -> String {
        match self {
            Val::Num(n) => fmt_num(*n),
            Val::Str(s) => s.clone(),
            Val::Date(d) => dates::iso(*d),
            Val::Pending | Val::Failed | Val::Broken(_) => String::new(),
        }
    }

    /// A cell's value as a lookup returned it.
    fn of(s: String) -> Val {
        match s.as_str() {
            PENDING => Val::Pending,
            FAILED => Val::Failed,
            _ => match s.strip_prefix(BROKEN) {
                Some(why) => Val::Broken(why.to_string()),
                None => Val::Str(s),
            },
        }
    }

    /// Itself, unless it's the error of a formula.
    fn sound(self) -> Result<Val, String> {
        match self {
            Val::Broken(why) => Err(why),
            v => Ok(v),
        }
    }
}

/// A lookup's value with the not-yet marks read as blank, for functions over
/// ranges (`sum`, `count`, `countif`), which take what's there.
fn plain(s: String) -> String {
    if s == PENDING || s == FAILED {
        String::new()
    } else {
        s
    }
}

/// The reason a value can't be used as a number, if it's an answer not in.
fn not_in(v: &Val) -> Option<String> {
    match v {
        Val::Pending => Some(WAITING.into()),
        Val::Failed => Some("an input it needs has no answer: its run failed".into()),
        _ => None,
    }
}

/// A number as people and documents write one: `1200`, `1,200.50`,
/// `$1,200`, `-$5`, `5%` (0.05). Commas only in groups of three, so a list
/// like `1,2` isn't a number.
pub fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim();
    if let Ok(n) = t.parse::<f64>() {
        return Some(n);
    }
    let (t, percent) = match t.strip_suffix('%') {
        Some(r) => (r.trim_end(), true),
        None => (t, false),
    };
    let (mut neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let t = t.strip_prefix('$').unwrap_or(t);
    let t = match t.strip_prefix('-') {
        Some(r) if !neg => {
            neg = true;
            r
        }
        _ => t,
    };
    let (int, frac) = t.split_once('.').unwrap_or((t, ""));
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
    let mut groups = int.split(',');
    let first = groups.next().unwrap_or("");
    let grouped = int.contains(',');
    let int_ok = if grouped {
        digits(first) && first.len() <= 3 && groups.all(|g| g.len() == 3 && digits(g))
    } else {
        int.is_empty() || digits(int)
    };
    if !int_ok || (int.is_empty() && frac.is_empty()) || !(frac.is_empty() || digits(frac)) {
        return None;
    }
    let n: f64 = format!(
        "{}.{}",
        if int.is_empty() { "0" } else { int }.replace(',', ""),
        if frac.is_empty() { "0" } else { frac }
    )
    .parse()
    .ok()?;
    let n = if neg { -n } else { n };
    Some(if percent { n / 100.0 } else { n })
}

/// `n` to 15 significant digits, as a spreadsheet shows and compares it:
/// a sum of cents like 5312.399999999994 is 5312.4.
fn tidy(n: f64) -> f64 {
    if !n.is_finite() || n == 0.0 {
        return n;
    }
    format!("{n:.14e}").parse().unwrap_or(n)
}

pub fn fmt_num(n: f64) -> String {
    let n = tidy(n);
    if n.fract() == 0.0 && n.abs() < 9e15 {
        format!("{}", n as i64)
    } else {
        format!("{n}")
    }
}

fn eval_val(ast: &Ast, lookup: &dyn Fn(&str) -> String) -> Result<Val, String> {
    match ast {
        Ast::Num(n) => Ok(Val::Num(*n)),
        Ast::Str(s) => Ok(Val::Str(s.clone())),
        Ast::Ref(name) => Val::of(lookup(name)).sound(),
        Ast::Call(f, args) => eval_call(*f, args, lookup),
        Ast::Neg(inner) => {
            let v = eval_val(inner, lookup)?;
            if let Some(e) = not_in(&v) {
                return Err(e);
            }
            match arith(&v) {
                Some(n) => Ok(Val::Num(-n)),
                None => Err(format!("not a number: {:?}", v.display())),
            }
        }
        Ast::Percent(inner) => {
            let v = eval_val(inner, lookup)?;
            if let Some(e) = not_in(&v) {
                return Err(e);
            }
            arith(&v)
                .map(|n| Val::Num(n / 100.0))
                .ok_or_else(|| not_a_number(&v))
        }
        Ast::Bin(op, l, r) => {
            let (a, b) = (eval_val(l, lookup)?, eval_val(r, lookup)?);
            if matches!(op, Op::Lt | Op::Gt | Op::Le | Op::Ge) {
                let zero = |v: Val, ast: &Ast, beside: &Val| match v {
                    // Beside text it's a text with nothing in it.
                    v if !empty_cell(ast, &v, lookup) => v,
                    _ if beside.blank() || arith(beside).is_some() => Val::Num(0.0),
                    v => v,
                };
                let (x, y) = (zero(a.clone(), l, &b), zero(b, r, &a));
                return eval_bin(*op, x, y);
            }
            eval_bin(*op, a, b)
        }
    }
}

/// Whether `v`, read by `ast`, is an empty cell of the grid (see `EMPTY`).
fn empty_cell(ast: &Ast, v: &Val, lookup: &dyn Fn(&str) -> String) -> bool {
    matches!(v, Val::Str(s) if s.trim().is_empty())
        && matches!(ast, Ast::Ref(name) if split_meta(name).1.is_none()
            && lookup(&format!("{name}.{EMPTY}")) == "true")
}

/// A value as arithmetic reads it: a blank (an empty or missing cell) is 0,
/// as in Excel, true is 1 and a date is its serial number; text that isn't a
/// number has none.
fn arith(v: &Val) -> Option<f64> {
    if v.blank() {
        return Some(0.0);
    }
    if let Some(n) = v.num() {
        return Some(n);
    }
    match v {
        Val::Str(s) if s == "true" => Some(1.0),
        Val::Str(s) if s == "false" => Some(0.0),
        _ => v.date().map(|d| d as f64),
    }
}

fn not_a_number(v: &Val) -> String {
    let shown = v.display();
    if dates::ambiguous(&shown) {
        return format!(
            "not a number: {shown:?}; a date like this reads differently by country, so write it as 2026-03-01"
        );
    }
    format!("not a number: {shown:?}")
}

/// Which of two values comes first: numbers, dates, and text whatever its
/// capitals. None for a number beside text, or a blank.
fn order(l: &Val, r: &Val) -> Option<std::cmp::Ordering> {
    if let Some((a, b)) = l.num().zip(r.num()) {
        return tidy(a).partial_cmp(&tidy(b));
    }
    if let Some((a, b)) = l.date().zip(r.date()) {
        return Some(a.cmp(&b));
    }
    let text = |v: &Val| match v {
        Val::Str(s) if !v.blank() && v.num().is_none() => Some(s.to_lowercase()),
        _ => None,
    };
    Some(text(l)?.cmp(&text(r)?))
}

/// Equal as Excel has it: whatever the capitals, a blank being 0 and "".
fn same(l: &Val, r: &Val) -> bool {
    match (l.blank(), r.blank()) {
        (true, true) => return true,
        (true, false) => return r.num() == Some(0.0),
        (false, true) => return l.num() == Some(0.0),
        (false, false) => {}
    }
    order(l, r).is_some_and(|o| o.is_eq())
}

fn eval_bin(op: Op, l: Val, r: Val) -> Result<Val, String> {
    let nums = l.num().zip(r.num());
    let bool_val = |b: bool| Val::Str(if b { "true" } else { "false" }.into());
    match op {
        Op::Concat => Ok(Val::Str(l.display() + &r.display())),
        // An answer not in yet is a blank beside text, but isn't 0.
        Op::Same | Op::Differs => {
            for (a, b) in [(&l, &r), (&r, &l)] {
                if b.num().is_some() {
                    if let Some(e) = not_in(a) {
                        return Err(e);
                    }
                }
            }
            Ok(bool_val(same(&l, &r) == (op == Op::Same)))
        }
        Op::Add
        | Op::Sub
        | Op::Mul
        | Op::Div
        | Op::Mod
        | Op::Pow
        | Op::Lt
        | Op::Gt
        | Op::Le
        | Op::Ge
            if not_in(&l).or_else(|| not_in(&r)).is_some() =>
        {
            Err(not_in(&l).or_else(|| not_in(&r)).unwrap_or_default())
        }
        Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Mod | Op::Pow => {
            // Arithmetic only, as in Excel: text joins with &.
            let (a, b) = arith(&l).zip(arith(&r)).ok_or_else(|| {
                let bad = if arith(&l).is_none() { &l } else { &r };
                let hint = if op == Op::Add {
                    "; join text with &"
                } else {
                    ""
                };
                format!("{}{hint}", not_a_number(bad))
            })?;
            // A date and some days is a date; between two dates it's the days.
            let day =
                |v: &Val| v.num().is_none() && v.date().is_some() || matches!(v, Val::Date(_));
            let dated = |n: f64| {
                if (1.0..2_958_466.0).contains(&n) {
                    Val::Date(n.floor() as i64)
                } else {
                    Val::Num(n)
                }
            };
            match op {
                Op::Add if day(&l) != day(&r) => Ok(dated(a + b)),
                Op::Sub if day(&l) && !day(&r) => Ok(dated(a - b)),
                Op::Add => Ok(Val::Num(a + b)),
                Op::Sub => Ok(Val::Num(a - b)),
                Op::Pow => functions::power(a, b),
                Op::Mul => Ok(Val::Num(a * b)),
                Op::Div if b == 0.0 => Err("division by zero".into()),
                Op::Div => Ok(Val::Num(a / b)),
                Op::Mod if b == 0.0 => Err("division by zero".into()),
                Op::Mod => Ok(Val::Num(a % b)),
                _ => unreachable!(),
            }
        }
        Op::Eq | Op::Ne => {
            let equal = match nums {
                Some((a, b)) => tidy(a) == tidy(b),
                None => l.display() == r.display(),
            };
            Ok(bool_val(if op == Op::Eq { equal } else { !equal }))
        }
        Op::Lt | Op::Gt | Op::Le | Op::Ge => {
            let o = order(&l, &r).ok_or_else(|| {
                let bad = if l.num().is_none() { &l } else { &r };
                not_a_number(bad)
            })?;
            Ok(bool_val(match op {
                Op::Lt => o.is_lt(),
                Op::Gt => o.is_gt(),
                Op::Le => o.is_le(),
                Op::Ge => o.is_ge(),
                _ => unreachable!(),
            }))
        }
    }
}

fn eval_call(f: Func, args: &[Arg], lookup: &dyn Fn(&str) -> String) -> Result<Val, String> {
    // check_args ran at parse time, so argument shapes are guaranteed.
    // With the formulas in error marked `BROKEN`: for counting and searching,
    // which pass over them.
    let marked = |i: usize| -> Result<Vec<String>, String> {
        let members = match &args[i] {
            Arg::Range(r) => r.cells.clone(),
            // A named range: the ref's value names the rectangle.
            Arg::Expr(Ast::Ref(name)) => {
                let v = sound(lookup(name))?;
                Range::named(&v)
                    .ok_or_else(|| format!("{name} is not a range: {v:?} (want e.g. A2:A20)"))?
                    .cells
            }
            _ => unreachable!("check_args guarantees a range"),
        };
        Ok(members.iter().map(|n| plain(lookup(n))).collect())
    };
    let range =
        |i: usize| -> Result<Vec<String>, String> { marked(i)?.into_iter().map(sound).collect() };
    let expr = |i: usize| -> Result<Val, String> {
        match &args[i] {
            Arg::Expr(ast) => eval_val(ast, lookup),
            _ => unreachable!("check_args guarantees an expression"),
        }
    };
    // A condition: an empty cell is false.
    let truth = |i: usize| -> Result<bool, String> {
        let v = expr(i)?;
        match &args[i] {
            Arg::Expr(ast) if empty_cell(ast, &v, lookup) => Ok(false),
            _ => truthy(&v),
        }
    };
    // `and`, `or` and `concat` also read ranges.
    let each = |i: usize| -> Result<Vec<Val>, String> {
        match &args[i] {
            Arg::Expr(ast) => Ok(vec![eval_val(ast, lookup)?]),
            _ => Ok(range(i)?.into_iter().map(Val::Str).collect()),
        }
    };

    match f {
        Func::Sum | Func::Avg | Func::Count | Func::Min | Func::Max | Func::Median => {
            let mut values = Vec::new();
            for (i, arg) in args.iter().enumerate() {
                match arg {
                    Arg::Range(_) => values.extend(marked(i)?),
                    // A ref whose value is a range is a named range; otherwise one value.
                    Arg::Expr(Ast::Ref(name)) => {
                        let v = plain(lookup(name));
                        match Range::named(&v) {
                            Some(_) => values.extend(marked(i)?),
                            None => values.push(v),
                        }
                    }
                    Arg::Omitted => {}
                    Arg::Expr(ast) => values.push(eval_val(ast, lookup)?.display()),
                }
            }
            if f != Func::Count {
                values = values.into_iter().map(sound).collect::<Result<_, _>>()?;
            }
            // The earliest or latest of a column of dates.
            if matches!(f, Func::Min | Func::Max)
                && !values.iter().any(|v| parse_number(v).is_some())
            {
                let dates = values.iter().filter_map(|v| dates::parse(v));
                let found = if f == Func::Min {
                    dates.min()
                } else {
                    dates.max()
                };
                if let Some(d) = found {
                    return Ok(Val::Date(d));
                }
            }
            eval_agg(f, &values)
        }
        Func::Round | Func::Abs => {
            let v = expr(0)?;
            if let Some(e) = not_in(&v) {
                return Err(e);
            }
            // Blank for want of an answer isn't 0, as in a comparison.
            let empty = matches!(&args[0], Arg::Expr(ast) if empty_cell(ast, &v, lookup));
            let n = arith(&v)
                .filter(|_| empty || !v.blank())
                .ok_or_else(|| not_a_number(&v))?;
            if f == Func::Abs {
                return Ok(Val::Num(n.abs()));
            }
            let digits = match args.len() {
                1 => 0.0,
                _ => {
                    let d = expr(1)?;
                    d.num()
                        .ok_or_else(|| format!("not a number of digits: {:?}", d.display()))?
                }
            };
            // Half away from zero; tidy first so 2.675 (really 2.67499…) rounds up.
            let scale = 10f64.powi(digits as i32);
            Ok(Val::Num((tidy(n * scale)).round() / scale))
        }
        Func::CountIf => {
            let crit = expr(1)?.display();
            let n = marked(0)?
                .iter()
                .filter(|v| matches_criterion(v, &crit))
                .count();
            Ok(Val::Num(n as f64))
        }
        Func::CountIfs => {
            let mut hits: Option<Vec<bool>> = None;
            for pair in 0..args.len() / 2 {
                let values = marked(2 * pair)?;
                let crit = expr(2 * pair + 1)?.display();
                let matched: Vec<bool> =
                    values.iter().map(|v| matches_criterion(v, &crit)).collect();
                hits = Some(match hits {
                    None => matched,
                    Some(prev) if prev.len() == matched.len() => {
                        prev.iter().zip(&matched).map(|(a, b)| *a && *b).collect()
                    }
                    Some(_) => return Err("countifs ranges differ in size".into()),
                });
            }
            Ok(Val::Num(
                hits.unwrap_or_default().iter().filter(|h| **h).count() as f64,
            ))
        }
        Func::SumIf => {
            let search = marked(0)?;
            let crit = expr(1)?.display();
            let sums = if args.len() == 3 {
                marked(2)?
            } else {
                search.clone()
            };
            if sums.len() != search.len() {
                return Err("sumif ranges differ in size".into());
            }
            let mut total = 0.0;
            for (_, s) in search
                .iter()
                .zip(sums)
                .filter(|(v, _)| matches_criterion(v, &crit))
            {
                total += parse_number(&sound(s)?).unwrap_or(0.0);
            }
            Ok(Val::Num(total))
        }
        Func::If => {
            // Lazy: only the taken branch evaluates, so the other may error.
            if truth(0)? {
                expr(1)
            } else if args.len() == 3 {
                expr(2)
            } else {
                Ok(Val::bool(false))
            }
        }
        Func::And | Func::Or => {
            let stop = f == Func::Or; // and stops on false, or stops on true
            for (i, arg) in args.iter().enumerate() {
                let ranged = !matches!(arg, Arg::Expr(_));
                if !ranged {
                    if truth(i)? == stop {
                        return Ok(Val::Str(stop.to_string()));
                    }
                    continue;
                }
                for v in each(i)? {
                    // A range's blanks don't count either way, as in Excel.
                    if !v.blank() && truthy(&v)? == stop {
                        return Ok(Val::Str(stop.to_string()));
                    }
                }
            }
            Ok(Val::Str((!stop).to_string()))
        }
        Func::Not => Ok(Val::bool(!truth(0)?)),
        Func::Concat => {
            let mut out = String::new();
            for i in 0..args.len() {
                for v in each(i)? {
                    out.push_str(&v.display());
                }
            }
            Ok(Val::Str(out))
        }
        Func::Len => Ok(Val::Num(expr(0)?.display().chars().count() as f64)),
        Func::Lower => Ok(Val::Str(expr(0)?.display().to_lowercase())),
        Func::Upper => Ok(Val::Str(expr(0)?.display().to_uppercase())),
        Func::Trim => Ok(Val::Str(expr(0)?.display().trim().to_string())),
        Func::Lookup | Func::Match => {
            let key = expr(0)?;
            let search = marked(1)?;
            let pos = search
                .iter()
                .position(|v| values_equal(v, &key))
                .ok_or_else(|| format!("{:?} not found in range", key.display()))?;
            if f == Func::Match {
                return Ok(Val::Num(pos as f64 + 1.0));
            }
            let results = marked(2)?;
            if results.len() != search.len() {
                return Err("lookup ranges differ in size".into());
            }
            Ok(Val::Str(sound(results[pos].clone())?))
        }
        // The cell a search found may be in error itself.
        Func::Xl(x) => (x.run)(&functions::Call { args, lookup })?.sound(),
    }
}

fn eval_agg(f: Func, values: &[String]) -> Result<Val, String> {
    if f == Func::Count {
        return Ok(Val::Num(
            values.iter().filter(|v| !v.is_empty()).count() as f64
        ));
    }
    // The numeric aggregates skip non-numeric values, spreadsheet-style.
    let nums: Vec<f64> = values.iter().filter_map(|v| parse_number(v)).collect();
    match f {
        Func::Sum => Ok(Val::Num(nums.iter().sum())),
        Func::Avg if nums.is_empty() => Err("avg of no numeric values".into()),
        Func::Avg => Ok(Val::Num(nums.iter().sum::<f64>() / nums.len() as f64)),
        Func::Median if nums.is_empty() => Err("median of no numeric values".into()),
        Func::Median => {
            let mut sorted = nums.clone();
            sorted.sort_by(f64::total_cmp);
            let mid = sorted.len() / 2;
            Ok(Val::Num(if sorted.len() % 2 == 1 {
                sorted[mid]
            } else {
                (sorted[mid - 1] + sorted[mid]) / 2.0
            }))
        }
        Func::Min | Func::Max => {
            let init = nums.first().copied().ok_or("no numeric values in range")?;
            let pick: fn(f64, f64) -> f64 = if f == Func::Min { f64::min } else { f64::max };
            Ok(Val::Num(nums.iter().copied().fold(init, pick)))
        }
        _ => unreachable!("only the aggregates reach eval_agg"),
    }
}

/// "true"/"false" (what comparisons produce), or a number (nonzero is true).
fn truthy(v: &Val) -> Result<bool, String> {
    match v {
        Val::Str(s) if s == "true" => Ok(true),
        Val::Str(s) if s == "false" => Ok(false),
        _ => match v.num() {
            Some(n) => Ok(n != 0.0),
            None => Err(format!("not a boolean: {:?}", v.display())),
        },
    }
}

/// Numeric-aware equality, matching `==`: "1.0" equals "1".
fn values_equal(value: &str, key: &Val) -> bool {
    matches!(
        eval_bin(Op::Eq, Val::Str(value.to_string()), Val::Str(key.display())),
        Ok(Val::Str(s)) if s == "true"
    )
}

/// A countif/sumif criterion: an operator prefix (`">5"`, `"<>x"`) or a bare
/// value for equality. A comparison that can't evaluate is a non-match.
fn matches_criterion(value: &str, criterion: &str) -> bool {
    let (op, rest) = match criterion {
        _ if criterion.starts_with(">=") => (Op::Ge, &criterion[2..]),
        _ if criterion.starts_with("<=") => (Op::Le, &criterion[2..]),
        _ if criterion.starts_with("!=") => (Op::Ne, &criterion[2..]),
        _ if criterion.starts_with("<>") => (Op::Ne, &criterion[2..]),
        _ if criterion.starts_with('>') => (Op::Gt, &criterion[1..]),
        _ if criterion.starts_with('<') => (Op::Lt, &criterion[1..]),
        _ => (Op::Eq, criterion),
    };
    let (value, rest) = (
        Val::Str(value.to_string()),
        Val::Str(rest.trim().to_string()),
    );
    // More or less compares numbers and dates; text never has here.
    let ordered = matches!(op, Op::Lt | Op::Le | Op::Gt | Op::Ge);
    if ordered && value.num().zip(rest.num()).is_none() && value.date().zip(rest.date()).is_none() {
        return false;
    }
    matches!(eval_bin(op, value, rest), Ok(Val::Str(s)) if s == "true")
}

// ---- lexer & parser ----

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    /// `{name}`
    Ref(String),
    /// `{A1:B3}` or `A1:B3`, already expanded to member names.
    Range(Range),
    Op(Op),
    /// `%` after a number, not between two (`Op::Mod`).
    Percent,
    LParen,
    RParen,
    Comma,
}

impl Tok {
    /// The token as an error message names it.
    fn shown(&self) -> String {
        match self {
            Tok::Num(n) => fmt_num(*n),
            Tok::Str(s) => format!("\"{s}\""),
            Tok::Ident(s) | Tok::Ref(s) => s.clone(),
            Tok::Range(r) => match (r.cells.first(), r.cells.last()) {
                (Some(a), Some(b)) => format!("{a}:{b}"),
                _ => "a range".into(),
            },
            Tok::Percent => "%".into(),
            Tok::LParen => "(".into(),
            Tok::RParen => ")".into(),
            Tok::Comma => "a comma".into(),
            Tok::Op(op) => match op {
                Op::Concat => "&",
                Op::Add => "+",
                Op::Sub => "-",
                Op::Mul => "*",
                Op::Div => "/",
                Op::Mod => "%",
                Op::Pow => "^",
                Op::Eq => "==",
                Op::Ne => "!=",
                Op::Same => "=",
                Op::Differs => "<>",
                Op::Lt => "<",
                Op::Gt => ">",
                Op::Le => "<=",
                Op::Ge => ">=",
            }
            .into(),
        }
    }
}

fn got(t: Option<Tok>) -> String {
    t.map_or("the end of the formula".into(), |t| t.shown())
}

/// The most cells a range typed without braces may cover. `A1:A1048576` is a
/// slip of the hand here, and would hold the board up for minutes.
const MAX_RANGE: u64 = 100_000;

/// Where a cell written at `i` ends (`B2`, `$B$2`, `Notes!A2`,
/// `'My Notes'!A2`), if there is one.
fn cell_at(src: &str, i: usize) -> Option<usize> {
    let word = |i: usize| {
        src[i..]
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '$' && c != '_')
            .map_or(src.len(), |n| n + i)
    };
    if src[i..].starts_with('\'') {
        return quoted_sheet_ref(src, i);
    }
    let end = word(i);
    if src[end..].starts_with('!') && !src[end..].starts_with("!=") {
        let stop = word(end + 1);
        return A1Ref::parse(&src[end + 1..stop]).map(|_| stop);
    }
    A1Ref::parse(&src[i..end]).map(|_| end)
}

/// Whether `B$9` starts at `i`: a cell whose first `$` is before its row.
fn row_held(src: &str, i: usize) -> bool {
    src[i..].starts_with(|c: char| c.is_ascii_alphabetic())
        && cell_at(src, i).is_some_and(|end| {
            let word = &src[i..end];
            word.contains('$') && !word.contains('!')
        })
}

/// The range written at `i` without braces, and where it ends. None when
/// there isn't one.
fn range_at(src: &str, i: usize) -> Option<Result<(Range, usize), String>> {
    let word = |i: usize| {
        src[i..]
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '$')
            .map_or(src.len(), |n| n + i)
    };
    let Some(mid) = cell_at(src, i) else {
        // `A:A`, `2:5`, `b2:b4`.
        let mid = word(i);
        if mid == i || !src[mid..].starts_with(':') {
            return None;
        }
        let written = &src[i..word(mid + 1)];
        let upper = written.to_ascii_uppercase();
        let lower = upper != written && upper.split(':').all(|c| A1Ref::parse(c).is_some());
        return Some(Err(if lower {
            format!("write cells in capitals: {upper}")
        } else {
            format!("{written} is a whole column or row; say which cells, like A2:A100")
        }));
    };
    if !src[mid..].starts_with(':') {
        return None;
    }
    let Some(end) = cell_at(src, mid + 1) else {
        return Some(Err(format!("bad range {}", &src[i..word(mid + 1)])));
    };
    let (from, to) = (&src[i..mid], &src[mid + 1..end]);
    let corner = |c: &str| A1Ref::parse(c.rsplit('!').next().unwrap_or(c));
    if let (Some(a), Some(b)) = (corner(from), corner(to)) {
        let size = u64::from(a.col.abs_diff(b.col) + 1) * u64::from(a.row.abs_diff(b.row) + 1);
        if size > MAX_RANGE {
            return Some(Err(format!(
                "{from}:{to} is {size} cells; a formula reads up to {MAX_RANGE}"
            )));
        }
    }
    Some(
        Range::rect(from, to)
            .map(|r| (r, end))
            .ok_or_else(|| format!("bad range {from}:{to}")),
    )
}

/// Whether the `%` at `i` ends a percentage (`50%`) rather than asking for a
/// remainder (`7 % 3`): nothing that could be divided by follows it. Before a
/// minus it's a percentage after a plain number, as in `B2*15%-C2`.
fn is_percent(src: &str, i: usize) -> bool {
    let next = src[i + 1..].trim_start().chars().next();
    match next {
        None => true,
        Some('-') => {
            let start = src[..i]
                .rfind(|c: char| !c.is_ascii_alphanumeric() && !"._$}".contains(c))
                .map_or(0, |n| n + 1);
            src[start..i].parse::<f64>().is_ok()
        }
        Some(c) => "),*/+^&=<>!".contains(c),
    }
}

/// Where a quoted-sheet reference starting at `i` (`'It''s'!$A$1`) ends,
/// or None when the quote opens a string.
fn quoted_sheet_ref(src: &str, i: usize) -> Option<usize> {
    let mut j = i + 1;
    loop {
        let k = src[j..].find('\'')? + j;
        if src[k + 1..].starts_with('\'') {
            j = k + 2;
            continue;
        }
        let tail = &src[k + 1..];
        if !tail.starts_with('!') || tail.starts_with("!=") {
            return None;
        }
        let len = tail[1..]
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '$')
            .unwrap_or(tail.len() - 1);
        return crate::model::A1Ref::parse(&tail[1..1 + len]).map(|_| k + 2 + len);
    }
}

/// What a formula says once a cell it read was deleted (see `remap_refs`).
const DELETED: &str =
    "refers to a cell that was deleted (#REF!); undo the delete, or point it at another cell";

/// The token starting at byte `i` (None for a blank), and where the next one
/// starts.
fn next_tok(src: &str, i: usize) -> Result<(Option<Tok>, usize), String> {
    let bytes = src.as_bytes();
    let c = bytes[i] as char;
    Ok(match c {
        ' ' | '\t' | '\n' => (None, i + 1),
        '(' => (Some(Tok::LParen), i + 1),
        ')' => (Some(Tok::RParen), i + 1),
        ',' => (Some(Tok::Comma), i + 1),
        '+' => (Some(Tok::Op(Op::Add)), i + 1),
        '&' => (Some(Tok::Op(Op::Concat)), i + 1),
        '-' => (Some(Tok::Op(Op::Sub)), i + 1),
        '*' => (Some(Tok::Op(Op::Mul)), i + 1),
        '/' => (Some(Tok::Op(Op::Div)), i + 1),
        '^' => (Some(Tok::Op(Op::Pow)), i + 1),
        '%' if is_percent(src, i) => (Some(Tok::Percent), i + 1),
        '%' => (Some(Tok::Op(Op::Mod)), i + 1),
        '<' if bytes.get(i + 1) == Some(&b'>') => (Some(Tok::Op(Op::Differs)), i + 2),
        '=' | '!' | '<' | '>' => {
            let two = bytes.get(i + 1) == Some(&b'=');
            let op = match (c, two) {
                ('=', true) => Op::Eq,
                ('!', true) => Op::Ne,
                ('<', true) => Op::Le,
                ('>', true) => Op::Ge,
                ('=', false) => Op::Same,
                ('<', false) => Op::Lt,
                ('>', false) => Op::Gt,
                _ => return Err(format!("{c} isn't expected there")),
            };
            (Some(Tok::Op(op)), i + if two { 2 } else { 1 })
        }
        '#' if src[i..].starts_with("#REF!") => return Err(DELETED.into()),
        _ if range_at(src, i).is_some() => {
            let (range, end) = range_at(src, i).expect("just looked")?;
            (Some(Tok::Range(range)), end)
        }
        // `$B$9`, `$B9`, and `B$9` with only its row held.
        _ if c == '$' || row_held(src, i) => {
            let end = cell_at(src, i).ok_or("$ isn't expected there")?;
            let name =
                ref_name(&src[i..end]).ok_or_else(|| format!("bad reference {}", &src[i..end]))?;
            (Some(Tok::Ref(name)), end)
        }
        '\'' | '"' => {
            // `'My Notes'!A2` (`''` is an apostrophe in a sheet's name):
            // a quoted sheet, then an A1 ref, not `!=`.
            if let Some(stop) = (c == '\'').then(|| quoted_sheet_ref(src, i)).flatten() {
                let name = ref_name(&src[i..stop])
                    .ok_or_else(|| format!("bad reference {}", &src[i..stop]))?;
                return Ok((Some(Tok::Ref(name)), stop));
            }
            // A doubled quote is one, as in Excel: `"say ""hi"""`.
            let mut text = String::new();
            let mut at = i + 1;
            loop {
                let end = src[at..]
                    .find(c)
                    .ok_or_else(|| format!("unterminated string starting at {c}"))?
                    + at;
                text.push_str(&src[at..end]);
                at = end + 1;
                if !src[at..].starts_with(c) {
                    break;
                }
                text.push(c);
                at += 1;
            }
            (Some(Tok::Str(text)), at)
        }
        '{' => {
            let end = src[i..].find('}').ok_or("unterminated {")? + i;
            let body = &src[i + 1..end];
            if body.trim() == "#REF!" {
                return Err(DELETED.into());
            }
            // `{a, b, C3}`: a list of cells, accepted wherever a range is.
            if body.contains(',') {
                let mut names = Vec::new();
                for item in body.split(',') {
                    let item = item.trim();
                    let (core, meta) = split_meta(item);
                    let name = ref_name(core).ok_or_else(|| {
                        format!("bad reference {{{item}}} in the list {{{body}}}")
                    })?;
                    names.push(match meta {
                        Some(m) => format!("{name}.{m}"),
                        None => name,
                    });
                }
                let list = Range {
                    cells: names,
                    cols: 1,
                };
                return Ok((Some(Tok::Range(list)), end + 1));
            }
            let (core, meta) = match body.trim().rsplit_once('.') {
                Some((core, m)) if META.contains(&m) => (core, Some(m)),
                Some((_, m)) if m.chars().all(|c| c.is_ascii_alphabetic()) => {
                    return Err(format!(
                        "bad reference {{{body}}}: a cell's .{m} isn't something a formula can read; it can read .{}",
                        META.join(", .")
                    ))
                }
                _ => (body, None),
            };
            let with_meta = |n: String| match meta {
                Some(m) => format!("{n}.{m}"),
                None => n,
            };
            let tok = match core.split_once(':') {
                Some((from, to)) => {
                    let r = Range::rect(from.trim(), to.trim())
                        .ok_or_else(|| format!("bad range {{{body}}}"))?;
                    Tok::Range(Range {
                        cells: r.cells.into_iter().map(with_meta).collect(),
                        cols: r.cols,
                    })
                }
                None => match ref_name(core) {
                    Some(name) => Tok::Ref(with_meta(name)),
                    None => return Err(format!("bad reference {{{body}}}")),
                },
            };
            (Some(tok), end + 1)
        }
        '0'..='9' | '.' => {
            let end = src[i..]
                .find(|ch: char| !ch.is_ascii_digit() && ch != '.')
                .map_or(src.len(), |e| e + i);
            // `1e3`, `2.5E-4`
            let tail = &src[end..];
            let sign = tail.len() - tail.trim_start_matches(['e', 'E']).len();
            let power = (sign == 1).then(|| {
                let rest = &tail[1..];
                let signed = usize::from(rest.starts_with(['+', '-']));
                let digits = rest[signed..]
                    .bytes()
                    .take_while(u8::is_ascii_digit)
                    .count();
                (digits > 0).then_some(1 + signed + digits)
            });
            let end = end + power.flatten().unwrap_or(0);
            let n: f64 = src[i..end]
                .parse()
                .map_err(|_| format!("bad number {:?}", &src[i..end]))?;
            (Some(Tok::Num(n)), end)
        }
        _ if c.is_ascii_alphabetic() || c == '_' => {
            let end = src[i..]
                .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                .map_or(src.len(), |e| e + i);
            // `Notes!A2` unbraced: a sheet, then an A1 ref (not `!=`).
            if bytes.get(end) == Some(&b'!') && bytes.get(end + 1) != Some(&b'=') {
                let stop = src[end + 1..]
                    .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '$')
                    .map_or(src.len(), |e| e + end + 1);
                let name = ref_name(&src[i..stop])
                    .ok_or_else(|| format!("bad reference {}", &src[i..stop]))?;
                return Ok((Some(Tok::Ref(name)), stop));
            }
            (Some(Tok::Ident(src[i..end].to_string())), end)
        }
        ':' => return Err("a range names two cells, like A2:A9".into()),
        ';' => return Err("separate arguments with commas, not semicolons".into()),
        _ => {
            let c = src[i..].chars().next().unwrap_or(c);
            return Err(format!("{c} isn't expected there"));
        }
    })
}

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let mut toks = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let (tok, next) = next_tok(src, i)?;
        toks.extend(tok);
        i = next;
    }
    Ok(toks)
}

/// How a formula's names read in the workbook it's exported to.
pub struct Tabs<'a> {
    /// The worksheet a sheet became.
    pub tab: &'a dyn Fn(&str) -> String,
    /// Where a named cell went: `'Named cells'!$B$2`.
    pub named: &'a dyn Fn(&str) -> Option<String>,
    /// The worksheet unqualified cells are on, when the formula is on another.
    pub home: Option<String>,
}

/// The formula as Excel reads it, for an export; None for one that asks what
/// Excel can't (`{B2.mark}`, a remainder with `%`) or doesn't parse.
pub fn for_excel(src: &str, tabs: &Tabs) -> Option<String> {
    parse(src).ok()?;
    let mut toks = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let (tok, next) = next_tok(src, i).ok()?;
        toks.extend(tok.map(|t| (t, &src[i..next])));
        i = next;
    }
    // `$A$1` or `Notes!A1:B9` as written, on the worksheet its sheet became.
    let cell = |text: &str| -> Option<String> {
        let text = text.trim();
        let (sheet, rest) = crate::model::ref_sheet(text)?;
        let on = match (sheet, &tabs.home) {
            (Some(s), _) => Some((tabs.tab)(&s)),
            (None, home) => home.clone(),
        };
        let rest = rest.replace(' ', "");
        Some(match on {
            Some(s) => format!("{}!{rest}", crate::model::quote_sheet(&s)),
            None => rest,
        })
    };
    let one = |text: &str| -> Option<String> {
        if split_meta(text).1.is_some() {
            return None;
        }
        let first = text.split(':').next().unwrap_or(text);
        let a1 = crate::model::ref_sheet(first.trim())
            .is_some_and(|(_, rest)| A1Ref::parse(rest.trim()).is_some());
        if a1 {
            cell(text)
        } else {
            (tabs.named)(text.trim())
        }
    };
    let mut out = String::new();
    // The functions this is inside, with the commas each has had.
    let mut calls: Vec<(String, usize)> = Vec::new();
    for (n, (tok, text)) in toks.iter().enumerate() {
        let beside = |at: Option<usize>| matches!(at.and_then(|n| toks.get(n)), Some((Tok::Op(op), _)) if *op != Op::Concat);
        match tok {
            Tok::Num(_) | Tok::Percent => out.push_str(text),
            Tok::Str(s) => match dates::parse(s) {
                // Text beside a comparison isn't a date to Excel.
                Some(d) if beside(n.checked_sub(1)) || beside(Some(n + 1)) => {
                    let (y, m, day) = dates::civil(d);
                    out.push_str(&format!("DATE({y},{m},{day})"));
                }
                _ => out.push_str(&format!("\"{}\"", s.replace('"', "\"\""))),
            },
            Tok::Ident(name) if matches!(toks.get(n + 1), Some((Tok::LParen, _))) => {
                let lower = name.to_ascii_lowercase();
                if lower == "chart" {
                    return None; // written as a chart of Excel's own
                }
                calls.push((lower.clone(), 0));
                out.push_str(&match lower.as_str() {
                    "avg" => "AVERAGE".to_string(),
                    "count" => "COUNTA".into(),
                    "countnumbers" => "COUNT".into(),
                    "countmatches" => "COUNTIFS".into(),
                    "concat" => "CONCAT".into(),
                    "lookup" => "XLOOKUP".into(),
                    _ => name.to_ascii_uppercase(),
                });
            }
            Tok::Ident(name) if matches!(name.to_ascii_lowercase().as_str(), "true" | "false") => {
                out.push_str(&name.to_ascii_uppercase());
            }
            Tok::Ident(_) => out.push_str(&one(text)?),
            Tok::Ref(_) => out.push_str(&one(text.trim_matches(['{', '}']))?),
            Tok::Range(_) => {
                let body = text.trim_matches(['{', '}']);
                if body.contains(',') {
                    let lists = ["sum", "avg", "average", "count", "min", "max", "median"];
                    if !calls
                        .last()
                        .is_some_and(|(f, _)| lists.contains(&f.as_str()))
                    {
                        return None;
                    }
                    let items: Option<Vec<String>> = body.split(',').map(one).collect();
                    out.push_str(&items?.join(","));
                } else {
                    out.push_str(&one(body)?);
                }
            }
            Tok::Op(Op::Mod) => return None,
            Tok::Op(Op::Eq) => out.push('='),
            Tok::Op(Op::Ne) => out.push_str("<>"),
            Tok::Op(_) => out.push_str(text),
            Tok::LParen => {
                if !matches!(n.checked_sub(1).map(|p| &toks[p].0), Some(Tok::Ident(_))) {
                    calls.push((String::new(), 0));
                }
                out.push('(');
            }
            Tok::Comma => {
                calls.last_mut()?.1 += 1;
                out.push(',');
            }
            Tok::RParen => {
                // Excel's `MATCH` without a type looks for the nearest.
                if calls.pop()? == ("match".to_string(), 1) {
                    out.push_str(",0");
                }
                out.push(')');
            }
        }
    }
    Some(out)
}

/// Where a formula names cells without braces: `B2`, `Notes!$A$1`,
/// `'My Notes'!A2`, and a range `B2:C9` whole. Read with the formula's own
/// tokens, so text in strings, in braces and function names (`LOG10(`) aren't
/// taken for cells. What a formula can't read is stepped over, so one that
/// doesn't compute still has its references found and none of them mangled.
pub fn bare_refs(src: &str) -> Vec<std::ops::Range<usize>> {
    let word = |i: usize, extra: &str| {
        src[i..]
            .find(|c: char| !c.is_ascii_alphanumeric() && !extra.contains(c))
            .unwrap_or(src.len() - i)
    };
    let is_ref = |i: usize, len: usize| crate::model::A1Ref::parse(&src[i..i + len]).is_some();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(c) = src[i..].chars().next() {
        i = match (c, next_tok(src, i)) {
            // Braces are the caller's, whatever is in them.
            ('{', _) => match src[i..].find('}') {
                Some(n) => i + n + 1,
                None => break,
            },
            // A string with no end.
            ('"' | '\'', Err(_)) => break,
            // A range too big to read still moves whole.
            (_, Err(_)) if cell_at(src, i).is_some_and(|mid| src[mid..].starts_with(':')) => {
                let mid = cell_at(src, i).expect("just looked");
                match cell_at(src, mid + 1) {
                    Some(end) => {
                        out.push(i..end);
                        end
                    }
                    None => mid + 1,
                }
            }
            // A range, or a reference with its sheet or anchors.
            (_, Ok((Some(Tok::Ref(_) | Tok::Range(_)), next))) => {
                out.push(i..next);
                next
            }
            // `B2`, and with its anchors `$B$2`; not a function, nor a name.
            ('$' | '_' | 'a'..='z' | 'A'..='Z', _) => {
                let len = word(i, "$_").max(1);
                let called = src[i + len..].trim_start().starts_with('(');
                if !called && is_ref(i, len) {
                    out.push(i..i + len);
                }
                i + len
            }
            (_, Ok((_, next))) => next,
            (_, Err(_)) => i + c.len_utf8(),
        };
    }
    out
}

/// A formula as typed, with cells written small put in capitals, as Excel does
/// on Enter: `=sum(b2:b4)` is `=sum(B2:B4)`. A word that names a cell on the
/// board (`is_name`) is that cell.
pub fn capitals(src: &str, is_name: &dyn Fn(&str) -> bool) -> String {
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while let Some(c) = src[i..].chars().next() {
        let quoted = |close: char| src[i + 1..].find(close).map_or(src.len(), |n| i + n + 2);
        let next = match c {
            '{' => quoted('}'),
            '"' | '\'' => quoted(c),
            c if c == '$' || c == '_' || c.is_ascii_alphanumeric() => src[i..]
                .find(|c: char| !(c == '$' || c == '_' || c.is_ascii_alphanumeric()))
                .map_or(src.len(), |n| i + n),
            c => i + c.len_utf8(),
        };
        let word = &src[i..next];
        let upper = word.to_ascii_uppercase();
        let letters = upper.trim_start_matches('$').chars();
        let cell = letters.take_while(char::is_ascii_uppercase).count() <= 3
            && A1Ref::parse(&upper).is_some();
        let rest = src[next..].trim_start();
        if cell && !is_name(word) && !rest.starts_with(['(', '!', '.']) {
            out.push_str(&upper);
        } else {
            out.push_str(word);
        }
        i = next;
    }
    out
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned()?;
        self.pos += 1;
        Some(t)
    }

    fn comparison(&mut self) -> Result<Ast, String> {
        let left = self.joined()?;
        if let Some(Tok::Op(op)) = self.peek() {
            if matches!(
                op,
                Op::Eq | Op::Ne | Op::Same | Op::Differs | Op::Lt | Op::Gt | Op::Le | Op::Ge
            ) {
                let op = *op;
                self.pos += 1;
                let right = self.joined()?;
                return Ok(Ast::Bin(op, Box::new(left), Box::new(right)));
            }
        }
        Ok(left)
    }

    /// `&` binds looser than arithmetic, tighter than comparison, as in Excel:
    /// `{a} & {b} + 1` joins a to b + 1.
    fn joined(&mut self) -> Result<Ast, String> {
        let mut left = self.additive()?;
        while let Some(Tok::Op(Op::Concat)) = self.peek() {
            self.pos += 1;
            let right = self.additive()?;
            left = Ast::Bin(Op::Concat, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn additive(&mut self) -> Result<Ast, String> {
        let mut left = self.term()?;
        while let Some(Tok::Op(op @ (Op::Add | Op::Sub))) = self.peek() {
            let op = *op;
            self.pos += 1;
            let right = self.term()?;
            left = Ast::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn term(&mut self) -> Result<Ast, String> {
        let mut left = self.power()?;
        while let Some(Tok::Op(op @ (Op::Mul | Op::Div | Op::Mod))) = self.peek() {
            let op = *op;
            self.pos += 1;
            let right = self.power()?;
            left = Ast::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    /// `^` from the left, looser than a minus sign, as in Excel: `-2^2` is 4.
    fn power(&mut self) -> Result<Ast, String> {
        let mut left = self.unary()?;
        while let Some(Tok::Op(Op::Pow)) = self.peek() {
            self.pos += 1;
            let right = self.unary()?;
            left = Ast::Bin(Op::Pow, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Ast, String> {
        if matches!(self.peek(), Some(Tok::Op(Op::Sub))) {
            self.pos += 1;
            return Ok(Ast::Neg(Box::new(self.unary()?)));
        }
        if matches!(self.peek(), Some(Tok::Op(Op::Add))) {
            self.pos += 1;
            return self.unary();
        }
        let mut value = self.primary()?;
        while matches!(self.peek(), Some(Tok::Percent)) {
            self.pos += 1;
            value = Ast::Percent(Box::new(value));
        }
        Ok(value)
    }

    fn primary(&mut self) -> Result<Ast, String> {
        match self.next() {
            Some(Tok::Num(n)) => Ok(Ast::Num(n)),
            Some(Tok::Str(s)) => Ok(Ast::Str(s)),
            Some(Tok::Ref(name)) => Ok(Ast::Ref(name)),
            Some(Tok::Ident(word)) => match word.to_ascii_lowercase().as_str() {
                // Keywords, not refs; case-insensitive like function names.
                lower @ ("true" | "false") => {
                    // Excel also writes them TRUE().
                    if matches!(self.toks[self.pos..], [Tok::LParen, Tok::RParen, ..]) {
                        self.pos += 2;
                    }
                    Ok(Ast::Str(lower.to_string()))
                }
                _ if matches!(self.peek(), Some(Tok::LParen)) => match Func::from_name(&word) {
                    Some(f) => self.call(f),
                    None => Err(format!("unknown function {word}()")),
                },
                _ => Ok(Ast::Ref(word)),
            },
            Some(Tok::LParen) => {
                let inner = self.comparison()?;
                match self.next() {
                    Some(Tok::RParen) => Ok(inner),
                    other => Err(format!("expected ), got {}", got(other))),
                }
            }
            Some(r @ Tok::Range(_)) => Err(format!(
                "{} is a range: put it in a function, like sum({0})",
                r.shown()
            )),
            other => Err(format!("expected a value, got {}", got(other))),
        }
    }

    /// Parse arguments after a peeked `(` through `)` and check them against `f`.
    fn call(&mut self, f: Func) -> Result<Ast, String> {
        self.pos += 1; // (
        let mut args = Vec::new();
        if !matches!(self.peek(), Some(Tok::RParen)) {
            loop {
                if let Some(Tok::Range(_)) = self.peek() {
                    let Some(Tok::Range(r)) = self.next() else {
                        unreachable!()
                    };
                    if !matches!(self.peek(), None | Some(Tok::Comma | Tok::RParen)) {
                        return Err(format!(
                            "{} is a range, and arithmetic works on one cell at a time",
                            Tok::Range(r).shown()
                        ));
                    }
                    args.push(Arg::Range(r));
                } else if matches!(self.peek(), Some(Tok::Comma | Tok::RParen)) {
                    args.push(Arg::Omitted);
                } else {
                    args.push(Arg::Expr(self.comparison()?));
                }
                match self.next() {
                    Some(Tok::Comma) => continue,
                    Some(Tok::RParen) => break,
                    other => return Err(format!("expected , or ), got {}", got(other))),
                }
            }
        } else {
            self.pos += 1; // )
        }
        // With a type it's Excel's; without one, exact, as it always was.
        let f = match f {
            Func::Match if args.len() > 2 => Func::from_name("matchtype").expect("in the table"),
            f => f,
        };
        f.check_args(&args)?;
        Ok(Ast::Call(f, args))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn ev(src: &str, cells: &[(&str, &str)]) -> Result<String, String> {
        let map: HashMap<&str, &str> = cells.iter().copied().collect();
        let ast = parse(src)?;
        eval(&ast, &|name| map.get(name).unwrap_or(&"").to_string())
    }

    #[test]
    fn suffixed_refs_read_run_and_review_facts() {
        let cells = [
            ("c.code", "1"),
            ("B2.mark", "verified"),
            ("B3.mark", ""),
            ("B4.mark", "verified"),
        ];
        assert_eq!(ev("{c.code} == 0", &cells).unwrap(), "false");
        assert_eq!(
            ev("countif({B2:B4.mark}, 'verified')", &cells).unwrap(),
            "2"
        );
        // The dependency is the cell itself; meta_reads names it.
        let ast = parse("countif({B2:B3.mark}, 'verified') + {x} + {c.dur}").unwrap();
        assert_eq!(deps(&ast), ["B2", "B3", "x", "c"]);
        assert_eq!(meta_reads(&ast), ["B2", "B3", "c"]);
        // An unknown fact says which ones exist.
        let err = parse("{B2.colour}").unwrap_err();
        assert!(err.contains(".code") && err.contains(".mark"), "{err}");
    }

    /// Every way of anchoring, in every place a cell can stand.
    #[test]
    fn a_cell_reads_the_same_however_it_is_anchored() {
        let cells = [("B2", "10"), ("B9", "40")];
        for (b2, b9) in [
            ("B2", "B$9"),
            ("B$2", "$B9"),
            ("$B2", "$B$9"),
            ("$B$2", "B9"),
            ("B$2", "B$9"),
        ] {
            for (src, want) in [
                (format!("{b2}/{b9}"), "0.25"),
                (format!("{b9}+1"), "41"),
                (format!("-{b9}"), "-40"),
                (format!("{b9}%"), "0.4"),
                (format!("{b9}^2"), "1600"),
                (format!("({b2}*{b9})"), "400"),
                (format!("IF({b9}>{b2},{b9},0)"), "40"),
                (format!("SUM({b2},{b9},1)"), "51"),
                (format!("{b9}&\"x\""), "40x"),
                (format!("\"x\"&{b9}"), "x40"),
                (format!("{b2}={b9}"), "false"),
            ] {
                assert_eq!(ev(&src, &cells).as_deref(), Ok(want), "{src}");
            }
        }
        assert!(ev("B$", &cells).is_err() && ev("B$9$", &cells).is_err());
    }

    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(ev("2 + 3 * 4", &[]).unwrap(), "14");
        assert_eq!(ev("(2 + 3) * 4", &[]).unwrap(), "20");
        assert_eq!(ev("10 / 4", &[]).unwrap(), "2.5");
        assert_eq!(ev("7 % 3", &[]).unwrap(), "1");
        assert_eq!(ev("-{a} + 1", &[("a", "2")]).unwrap(), "-1");
    }

    #[test]
    fn round_abs_and_median() {
        let cells = [("a", "2.675"), ("b", "-3.5"), ("c", "10"), ("d", "x")];
        assert_eq!(ev("round({a}, 2)", &cells).unwrap(), "2.68");
        assert_eq!(ev("round({b})", &cells).unwrap(), "-4");
        assert_eq!(ev("round(1234.5678, -2)", &[]).unwrap(), "1200");
        assert_eq!(ev("abs({b})", &cells).unwrap(), "3.5");
        let col = [
            ("A1", "3"),
            ("A2", "1"),
            ("A3", "x"),
            ("A4", "2"),
            ("A5", "10"),
        ];
        assert_eq!(ev("median({A1:A4})", &col).unwrap(), "2");
        assert_eq!(ev("median({A1:A5})", &col).unwrap(), "2.5");
        assert!(ev("round({d})", &cells).is_err());
    }

    #[test]
    fn sums_of_cents_show_and_compare_as_written() {
        let cells = [("a", "0.1"), ("b", "0.2"), ("c", "5312.40")];
        assert_eq!(ev("{a} + {b}", &cells).unwrap(), "0.3");
        assert_eq!(ev("{a} + {b} == 0.3", &cells).unwrap(), "true");
        assert_eq!(ev("({a} + {b}) * 10 >= 3", &cells).unwrap(), "true");
        assert_eq!(ev("{a} + {b} + {c} - 0.3", &cells).unwrap(), "5312.4");
        // Real differences survive.
        assert_eq!(ev("{a} + {b} == 0.3000001", &cells).unwrap(), "false");
        assert_eq!(ev("1 / 3", &[]).unwrap(), "0.333333333333333");
    }

    #[test]
    fn refs_brace_and_bare() {
        assert_eq!(
            ev("{passed} + {failed}", &[("passed", "3"), ("failed", "1")]).unwrap(),
            "4"
        );
        assert_eq!(
            ev("passed + failed", &[("passed", "3"), ("failed", "1")]).unwrap(),
            "4"
        );
        // Anchors are fill instructions, not part of the name.
        assert_eq!(
            ev(
                "{$A$1} + sum({B$1:$B2})",
                &[("A1", "1"), ("B1", "2"), ("B2", "3")]
            )
            .unwrap(),
            "6"
        );
        assert_eq!(deps(&parse("{$A$1}").unwrap()), ["A1"]);
    }

    #[test]
    fn named_ranges_dereference_at_eval() {
        let cells = [("r", "A1:A3"), ("A1", "1"), ("A2", "2"), ("A3", "4")];
        assert_eq!(ev("sum({r})", &cells).unwrap(), "7");
        assert_eq!(ev("countif({r}, '>1')", &cells).unwrap(), "2");
        assert_eq!(
            ev("lookup(2, {r}, {A1:A3})", &cells).unwrap(),
            "2",
            "named and literal ranges mix"
        );
        // A ref whose value isn't a range is one value; text in a sum is skipped.
        assert_eq!(ev("sum({r})", &[("r", "banana")]).unwrap(), "0");
        assert_eq!(ev("sum({a} + 1)", &[("a", "2")]).unwrap(), "3");
        // Ranges, named ranges and values mix.
        let plan = [
            ("p1", "done"),
            ("p2", "todo"),
            ("p3", "done"),
            ("r", "A1:A3"),
            ("A1", "1"),
            ("A2", "2"),
            ("A3", "4"),
        ];
        assert_eq!(ev("countif({p1, p2, p3}, 'done')", &plan).unwrap(), "2");
        assert_eq!(
            deps(&parse("countif({p1, p2.mark}, 'done')").unwrap()),
            ["p1", "p2"]
        );
        assert!(parse("sum({p1, 2})").unwrap_err().contains("bad reference"));
        assert_eq!(ev("count({p1}, {p2}, {p3})", &plan).unwrap(), "3");
        assert_eq!(ev("sum({r}, {A1:A2}, 10)", &plan).unwrap(), "20");
        assert_eq!(ev("max({A1}, {A3}, 3)", &plan).unwrap(), "4");
        // A range slot elsewhere still takes a ref or a literal range only.
        assert!(parse("countif({a} + 1, 'x')").is_err());
        // Expression slots still reject literal ranges.
        assert!(parse("len({A1:A3})").is_err());
    }

    #[test]
    fn comparisons() {
        assert_eq!(ev("{failed} == 0", &[("failed", "0")]).unwrap(), "true");
        assert_eq!(ev("{failed} == 0", &[("failed", "2")]).unwrap(), "false");
        assert_eq!(ev("{score} > 0.9", &[("score", "0.95")]).unwrap(), "true");
        assert_eq!(ev("{a} != ''", &[("a", "")]).unwrap(), "false");
        assert_eq!(ev("{a} != ''", &[("a", "hi")]).unwrap(), "true");
        assert_eq!(ev("{done} == true", &[("done", "true")]).unwrap(), "true");
        // Keywords match the function names' case-insensitivity.
        assert_eq!(ev("{done} == TRUE", &[("done", "true")]).unwrap(), "true");
        // Numeric equality when both sides parse: "1.0" == "1".
        assert_eq!(ev("{a} == 1", &[("a", "1.0")]).unwrap(), "true");
    }

    #[test]
    fn text_joins_with_ampersand_and_plus_only_adds() {
        assert_eq!(
            ev("{a} & {b}", &[("a", "foo"), ("b", "bar")]).unwrap(),
            "foobar"
        );
        assert_eq!(ev("{a} & 1", &[("a", "v")]).unwrap(), "v1");
        assert_eq!(
            ev("{a} + {b} & ' of 9'", &[("a", "2"), ("b", "3")]).unwrap(),
            "5 of 9"
        );
        // + on text is an error that says how to join it, as - and * are.
        let e = ev("{a} + 1", &[("a", "v")]).unwrap_err();
        assert!(
            e.contains("not a number") && e.contains("join text with &"),
            "{e}"
        );
        // A blank is 0 in arithmetic, as in Excel.
        assert_eq!(ev("{a} + 1", &[("a", "")]).unwrap(), "1");
        assert_eq!(ev("{a} - 1", &[("a", "")]).unwrap(), "-1");
        assert_eq!(ev("-{a} * 3", &[("a", "")]).unwrap(), "0");
    }

    #[test]
    fn numbers_as_people_write_them() {
        for (text, want) in [
            ("1,200", Some(1200.0)),
            ("$1,200.50", Some(1200.5)),
            ("-$5", Some(-5.0)),
            ("$-5", Some(-5.0)),
            ("5%", Some(0.05)),
            ("12.5 %", Some(0.125)),
            ("1,234,567", Some(1234567.0)),
            (".5", Some(0.5)),
            ("1,2", None),
            ("12,34", None),
            ("1,2345", None),
            ("$", None),
            ("abc", None),
            ("5%%", None),
        ] {
            assert_eq!(parse_number(text), want, "{text}");
        }
        let cells = [("a", "$1,200"), ("b", "5%"), ("c", "1,000"), ("d", "abc")];
        assert_eq!(ev("sum({a}, {b}, {c}, {d})", &cells).unwrap(), "2200.05");
        assert_eq!(ev("{a} * 2", &cells).unwrap(), "2400");
        assert_eq!(ev("{c} * {b}", &cells).unwrap(), "50");
    }

    #[test]
    fn ampersand_joins_text_after_arithmetic() {
        let cells = [("a", "Acme"), ("n", "2")];
        assert_eq!(ev("{a} & ' Inc'", &cells).unwrap(), "Acme Inc");
        assert_eq!(ev("{a} & {n} + 1", &cells).unwrap(), "Acme3", "+ before &");
        assert_eq!(ev("1 & 2", &cells).unwrap(), "12", "numbers join as text");
        assert_eq!(
            ev("{a} & 'x' == 'Acmex'", &cells).unwrap(),
            "true",
            "& before =="
        );
    }

    #[test]
    fn aggregates() {
        let cells = [
            ("A1", "1"),
            ("A2", "2"),
            ("A3", "3"),
            ("A4", ""),
            ("A5", "n/a"),
        ];
        assert_eq!(ev("sum({A1:A5})", &cells).unwrap(), "6");
        assert_eq!(ev("avg({A1:A3})", &cells).unwrap(), "2");
        assert_eq!(ev("count({A1:A5})", &cells).unwrap(), "4");
        assert_eq!(ev("min({A1:A3})", &cells).unwrap(), "1");
        assert_eq!(ev("max({A1:A3})", &cells).unwrap(), "3");
        // Function names are case-insensitive.
        assert_eq!(ev("SUM({A1:A3})", &cells).unwrap(), "6");
    }

    #[test]
    fn logic_functions() {
        assert_eq!(
            ev("if({a} > 1, 'big', 'small')", &[("a", "2")]).unwrap(),
            "big"
        );
        assert_eq!(
            ev("if({a} > 1, 'big', 'small')", &[("a", "0")]).unwrap(),
            "small"
        );
        // Lazy: the untaken branch may error.
        assert_eq!(ev("if(1 == 1, 'ok', 1/0)", &[]).unwrap(), "ok");
        assert_eq!(ev("and({a} > 0, {a} < 10)", &[("a", "5")]).unwrap(), "true");
        assert_eq!(ev("and(true, false)", &[]).unwrap(), "false");
        assert_eq!(ev("or(false, {a} == 1)", &[("a", "1")]).unwrap(), "true");
        assert_eq!(ev("not({a} == 1)", &[("a", "1")]).unwrap(), "false");
        // Numbers are truthy by nonzero; text is an error.
        assert_eq!(ev("if({n}, 'y', 'n')", &[("n", "3")]).unwrap(), "y");
        assert!(ev("if({s}, 1, 2)", &[("s", "word")])
            .unwrap_err()
            .contains("not a boolean"));
    }

    #[test]
    fn conditional_aggregates() {
        let cells = [
            ("A1", "1"),
            ("A2", "5"),
            ("A3", "10"),
            ("A4", "n/a"),
            ("B1", "2"),
            ("B2", "3"),
            ("B3", "4"),
            ("B4", "5"),
        ];
        assert_eq!(ev("countif({A1:A4}, '>2')", &cells).unwrap(), "2");
        assert_eq!(ev("countif({A1:A4}, 'n/a')", &cells).unwrap(), "1");
        assert_eq!(ev("countif({A1:A4}, '<>n/a')", &cells).unwrap(), "3");
        assert_eq!(ev("sumif({A1:A4}, '>=5')", &cells).unwrap(), "15");
        assert_eq!(ev("sumif({A1:A4}, '>2', {B1:B4})", &cells).unwrap(), "7");
        // countifs: every pair must match on the same row.
        assert_eq!(
            ev("countifs({A1:A4}, '>2', {B1:B4}, '<5')", &cells).unwrap(),
            "2"
        );
        assert_eq!(
            ev("countifs({A1:A4}, '>2', {B1:B4}, 4)", &cells).unwrap(),
            "1"
        );
        assert!(ev("countifs({A1:A4}, '>2', {B1:B3}, 4)", &cells)
            .unwrap_err()
            .contains("differ in size"));
        assert!(parse("countifs({A1:A4}, '>2', {B1:B4})").is_err());
        assert!(parse("countifs({A1:A4})").is_err());
        // The criterion can itself be computed.
        assert_eq!(
            ev(
                "countif({A1:A3}, '>' & {t})",
                &[("A1", "1"), ("A2", "5"), ("A3", "10"), ("t", "4")]
            )
            .unwrap(),
            "2"
        );
        assert!(ev("sumif({A1:A4}, '>0', {B1:B2})", &cells)
            .unwrap_err()
            .contains("differ in size"));
    }

    #[test]
    fn text_functions() {
        assert_eq!(
            ev("concat({a}, '-', {b})", &[("a", "x"), ("b", "y")]).unwrap(),
            "x-y"
        );
        assert_eq!(ev("len({a})", &[("a", "hello")]).unwrap(), "5");
        assert_eq!(ev("lower('HeLLo')", &[]).unwrap(), "hello");
        assert_eq!(ev("upper('hi')", &[]).unwrap(), "HI");
        assert_eq!(ev("trim({a})", &[("a", "  x  ")]).unwrap(), "x");
    }

    #[test]
    fn lookup_and_match() {
        let cells = [
            ("A1", "serde"),
            ("A2", "tokio"),
            ("A3", "clap"),
            ("B1", "ok"),
            ("B2", "fail"),
            ("B3", "ok"),
        ];
        assert_eq!(
            ev("lookup('tokio', {A1:A3}, {B1:B3})", &cells).unwrap(),
            "fail"
        );
        assert_eq!(ev("match('clap', {A1:A3})", &cells).unwrap(), "3");
        // Numeric-aware key equality, like ==.
        assert_eq!(
            ev("match(2, {C1:C2})", &[("C1", "1.0"), ("C2", "2.0")]).unwrap(),
            "2"
        );
        assert!(ev("match('nope', {A1:A3})", &cells)
            .unwrap_err()
            .contains("not found"));
    }

    #[test]
    fn call_shape_errors() {
        // Wrong arity or argument shape names the signature.
        assert!(parse("if(1)")
            .unwrap_err()
            .contains("if(cond, then[, else])"));
        assert!(parse("sum()")
            .unwrap_err()
            .contains("sum(range or value, ...)"));
        assert!(parse("countif({A1:A2})")
            .unwrap_err()
            .contains("countif(range, criterion)"));
        assert!(parse("lookup('k', {A1:A2})")
            .unwrap_err()
            .contains("lookup(key"));
        assert!(parse("frobnicate(1)")
            .unwrap_err()
            .contains("unknown function"));
        assert!(parse("not()").unwrap_err().contains("not(cond)"));
    }

    #[test]
    fn errors() {
        assert!(ev("{a} - 1", &[("a", "word")])
            .unwrap_err()
            .contains("not a number"));
        assert_eq!(ev("1 / 0", &[]).unwrap_err(), "division by zero");
        assert!(ev("avg({A1:A2})", &[]).is_err());
        assert!(parse("{A1:A3}").is_err()); // bare range
        assert!(parse("{bad name}").is_err());
        assert!(parse("1 +").is_err());
        assert!(parse("'unterminated").is_err());
    }

    /// What people type out of habit from Excel.
    #[test]
    fn formulas_as_typed_in_excel() {
        let cells = [
            ("A2", "Desk"),
            ("A3", "Chair"),
            ("B2", "250"),
            ("B3", "$1,200"),
            ("C2", "5"),
            ("Notes!A1", "7"),
            ("My Notes!A1", "8"),
            ("yes", ""),
        ];
        for (src, want) in [
            ("SUM(B2:B3)", "1450"),
            ("sum($B$2:B$3, C2)", "1455"),
            ("SUM(Notes!A1:A2) + SUM('My Notes'!A1:B1)", "15"),
            ("$B$2*2", "500"),
            ("Notes!$A$1+1", "8"),
            ("2^3", "8"),
            ("2^3^2", "64"),
            ("-2^2", "4"),
            ("2*3^2", "18"),
            ("2^-1", "0.5"),
            ("+B2", "250"),
            ("B2*10%", "25"),
            ("50%", "0.5"),
            ("B2*10%-C2", "20"),
            ("(1+1)%", "0.02"),
            ("1e3+2.5E-1", "1000.25"),
            ("IF(B2=250,\"big\",\"small\")", "big"),
            ("IF(A2=\"desk\",1,0)", "1"),
            ("A2<>\"Chair\"", "true"),
            ("IF(B2>1000,1)", "false"),
            ("Z9=0", "true"),
            ("Z9=\"\"", "true"),
            ("B2=0", "false"),
            ("A2=0", "false"),
            ("\"say \"\"hi\"\"\"", "say \"hi\""),
            ("'it''s'", "it's"),
            ("(B2>1)*(C2>1)", "1"),
            ("A3<A2", "true"),
            ("TRUE()", "true"),
            ("AND(B2:B3)", "true"),
            ("CONCAT(A2:A3, 1)", "DeskChair1"),
            ("AVERAGE(B2,C2)", "127.5"),
            ("COUNTA(A2:A9)", "2"),
        ] {
            assert_eq!(ev(src, &cells).as_deref(), Ok(want), "{src}");
        }
    }

    /// What formulas meant before any of that, they still mean.
    #[test]
    fn what_was_there_first_keeps_its_meaning() {
        let cells = [
            ("a", "Yes"),
            ("b", "7"),
            ("e", ""),
            ("A1", "x"),
            ("A2", "5"),
        ];
        for (src, want) in [
            ("{a} == 'yes'", "false"),
            ("{e} == 0", "false"),
            ("{b} % 4", "3"),
            ("{b} %4", "3"),
            ("{b}%-4", "3"),
            ("b % -4", "3"),
            ("count({A1:A3})", "2"),
            ("countif({A1:A3}, 'X')", "0"),
            ("countif({A1:A3}, '<z')", "0"),
            ("match('x', {A1:A2})", "1"),
        ] {
            assert_eq!(ev(src, &cells).as_deref(), Ok(want), "{src}");
        }
        // These still aren't answers, so a wait on them isn't met.
        for src in ["{e} < 5", "{e} > 0", "{a} > 5", "match('X', {A1:A2})"] {
            assert!(ev(src, &cells).is_err(), "{src}");
        }
    }

    #[test]
    fn an_answer_not_in_yet_is_blank_beside_text_and_waited_for_beside_a_number() {
        let look = |_: &str| PENDING.to_string();
        let run = |src: &str| eval(&parse(src).unwrap(), &look);
        assert_eq!(run("{a} = ''").as_deref(), Ok("true"));
        for src in [
            "{a} = 0",
            "0 <> {a}",
            "{a} ^ 2",
            "{a}%",
            "iferror({a} * 2, 0)",
            "int({a})",
        ] {
            assert_eq!(run(src).unwrap_err(), WAITING, "{src}");
        }
    }

    #[test]
    fn dates_add_up() {
        let cells = [
            ("C2", "2026-03-01"),
            ("C3", "4 Mar 2026"),
            ("C4", "3/4/2026"),
            ("n", "30"),
        ];
        for (src, want) in [
            ("C3-C2", "3"),
            ("C2+30", "2026-03-31"),
            ("30+C2", "2026-03-31"),
            ("C2-1", "2026-02-28"),
            ("C2+n", "2026-03-31"),
            ("C3>C2", "true"),
            ("C2 = DATE(2026,3,1)", "true"),
            ("{C2} == '2026-03-01'", "true"),
            ("(C3-C2)*2", "6"),
            ("countif({C2:C3}, '>2026-03-02')", "1"),
        ] {
            assert_eq!(ev(src, &cells).as_deref(), Ok(want), "{src}");
        }
        let e = ev("C4-C2", &cells).unwrap_err();
        assert!(e.contains("by country"), "{e}");
    }

    #[test]
    fn formulas_are_written_for_excel() {
        let tabs = |home: Option<&str>| {
            let home = home.map(String::from);
            move |src: &str| {
                for_excel(
                    src,
                    &Tabs {
                        tab: &|s| {
                            if s == "Sheet1" {
                                "My board".into()
                            } else {
                                s.into()
                            }
                        },
                        named: &|n| (n == "rate").then(|| "'Named cells'!$B$2".to_string()),
                        home: home.clone(),
                    },
                )
            }
        };
        let go = tabs(None);
        for (src, want) in [
            ("sum({B2:B9}) * {rate}", "SUM(B2:B9)*'Named cells'!$B$2"),
            ("SUM(B2:$B$9)*rate", "SUM(B2:$B$9)*'Named cells'!$B$2"),
            (
                "if({A1} == 'it''s \"x\"', 1.5, true)",
                "IF(A1=\"it's \"\"x\"\"\",1.5,TRUE)",
            ),
            (
                "count({A1:A3}) != avg({A1, B2, rate})",
                "COUNTA(A1:A3)<>AVERAGE(A1,B2,'Named cells'!$B$2)",
            ),
            ("B2/B$9", "B2/B$9"),
            ("match('x', {A1:A9})", "MATCH(\"x\",A1:A9,0)"),
            ("match(sum(1, 2), A1:A9, 1)", "MATCH(SUM(1,2),A1:A9,1)"),
            ("{Sheet1!A1} & Notes!$A$2 & {'My N'!A2:B3.x}", ""),
            ("{Sheet1!A1} & Notes!$A$2", "'My board'!A1&Notes!$A$2"),
            ("{A1} >= '2026-03-01'", "A1>=DATE(2026,3,1)"),
            (
                "datevalue('2026-03-01') & '2026-03-01'",
                "DATEVALUE(\"2026-03-01\")&\"2026-03-01\"",
            ),
            ("(A1+1)*10%", "(A1+1)*10%"),
            ("{A1.mark} == 'x'", ""),
            ("{A1} % 3", ""),
            ("countif({A1, B2}, 'x')", ""),
            ("{unknown} + 1", ""),
        ] {
            assert_eq!(go(src).unwrap_or_default(), want, "{src}");
        }
        assert_eq!(
            tabs(Some("Data"))("A1+Notes!B2").unwrap(),
            "Data!A1+Notes!B2"
        );
    }

    /// Errors say what's wrong in the formula's own words.
    #[test]
    fn errors_read_plainly() {
        for (src, says) in [
            ("1 +", "the end of the formula"),
            ("SUM(B2:B4", "the end of the formula"),
            ("1 > > 2", "got >"),
            ("SUM(A:A)", "whole column"),
            ("SUM(2:5)", "whole column or row"),
            ("sum(b2:b4)", "B2:B4"),
            ("A1:A3", "put it in a function"),
            ("SUM(A1:A3*2)", "one cell at a time"),
            ("SUM(A1:Z99999)", "2599974 cells"),
            ("SUM(A1;A2)", "commas"),
            ("$x", "$ isn't expected"),
            ("1 é", "é isn't expected"),
        ] {
            let e = parse(src).unwrap_err();
            assert!(e.contains(says), "{src}: {e}");
            assert!(!e.contains("Some(") && !e.contains("Op("), "{src}: {e}");
        }
    }

    #[test]
    fn cells_typed_small_become_capitals() {
        for (src, want) in [
            ("=sum(b2:b4)+$c$1", "=sum(B2:B4)+$C$1"),
            ("=q1 + v2 + total9", "=q1 + V2 + total9"),
            (
                "=log10(a1) & 'a1' & \"a1\" & {a1}",
                "=log10(A1) & 'a1' & \"a1\" & {a1}",
            ),
            ("=b2!A1 + 1e3 + é1", "=b2!A1 + 1e3 + éa1"),
        ] {
            let want = want.replace("éa1", "é1");
            assert_eq!(capitals(src, &|n| n == "q1"), want);
        }
    }

    #[test]
    fn bare_ranges_are_found_whole() {
        let found = |src: &str| -> Vec<String> {
            bare_refs(src)
                .into_iter()
                .map(|r| src[r].to_string())
                .collect()
        };
        assert_eq!(
            found("SUM(B2:B4)+$C$1*Notes!A1:A3+'My N'!$A$1:B2&LOG10(D4)"),
            ["B2:B4", "$C$1", "Notes!A1:A3", "'My N'!$A$1:B2", "D4"]
        );
        // Too big to read, but it still moves.
        assert_eq!(found("SUM(A1:Z99999)"), ["A1:Z99999"]);
        assert_eq!(found("{B2:B4} & \"B2:B4\""), Vec::<String>::new());
    }

    #[test]
    fn deps_collection() {
        let ast = parse("{a} + sum({B1:B2}) + a").unwrap();
        assert_eq!(deps(&ast), ["a", "B1", "B2"]);
    }

    #[test]
    fn deep_nesting_fails_to_parse_instead_of_overflowing() {
        let deep = format!("{}1{}", "(".repeat(100_000), ")".repeat(100_000));
        assert!(parse(&deep).unwrap_err().contains("nested"));
        assert!(parse(&format!("{}1", "-".repeat(100_000))).is_err());
        // Long but flat is fine.
        let flat = vec!["1"; 1000].join(" - ");
        assert!(parse(&flat).is_ok());
        assert!(parse(&format!("{}1{}", "(".repeat(50), ")".repeat(50))).is_ok());
    }
}
