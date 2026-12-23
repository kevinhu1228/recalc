//! The functions added for people who know them from Excel: each does what
//! Excel's does with the same arguments. Text ignores capitals when compared,
//! as it does there. The ones recalc had first are in `Func`.
//!
//! `XL` is the whole list: name, signature, what it says in the app, how many
//! arguments, and what it does. `desktop/frontend/src/functions.ts` is written
//! from it by a test.

use super::dates::{self, civil, month_days, serial};
use super::*;
use std::cell::Cell as Flag;
use std::cmp::Ordering;

pub struct Xl {
    pub name: &'static str,
    pub sig: &'static str,
    pub what: &'static str,
    pub min: usize,
    pub max: usize,
    pub(super) run: fn(&Call) -> Result<Val, String>,
}

impl std::fmt::Debug for Xl {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

impl PartialEq for Xl {
    fn eq(&self, other: &Xl) -> bool {
        self.name == other.name
    }
}

/// What a lookup that found nothing says. `IFNA` catches these alone.
const NOT_FOUND: &str = "no match found (#N/A)";

fn is_na(e: &str) -> bool {
    e.contains("(#N/A)") || e.ends_with("not found in range")
}

const ANY: usize = usize::MAX;

macro_rules! table {
    ($($name:literal, $sig:expr, $what:expr, $min:expr, $max:expr, $run:expr;)*) => {
        &[$(Xl { name: $name, sig: $sig, what: $what, min: $min, max: $max, run: $run }),*]
    };
}

static XL: &[Xl] = table! {
    "chart", charts::SIG, charts::WHAT, 2, ANY, |c| {
        let spec = charts::spec(c.args, c.lookup)?;
        // Read what it draws, so it redraws when that changes.
        for cell in spec.ranges.iter().flat_map(|r| &r.cells) {
            (c.lookup)(cell);
        }
        Ok(Val::Str(spec.describe()))
    };

    // totals over rows that match
    "sumifs", "sumifs(sum_range, range, criterion, ...)", "add up the rows where every range matches its criterion", 3, ANY, |c| {
        Ok(Val::Num(c.matched()?.iter().sum()))
    };
    "countmatches", "countmatches(range, criterion, ...)", "count the rows where every range matches, ignoring capitals (Excel's COUNTIFS)", 2, ANY, |c| {
        Ok(Val::Num(c.keep(0)?.iter().filter(|k| **k).count() as f64))
    };
    "averageif", "averageif(range, criterion[, average_range])", "average the cells beside those that match", 2, 3, averageif;
    "averageifs", "averageifs(average_range, range, criterion, ...)", "average the rows where every range matches its criterion", 3, ANY, |c| mean(&c.matched()?);
    "maxifs", "maxifs(max_range, range, criterion, ...)", "the largest number in the rows that match", 3, ANY, |c| {
        Ok(Val::Num(c.matched()?.into_iter().reduce(f64::max).unwrap_or(0.0)))
    };
    "minifs", "minifs(min_range, range, criterion, ...)", "the smallest number in the rows that match", 3, ANY, |c| {
        Ok(Val::Num(c.matched()?.into_iter().reduce(f64::min).unwrap_or(0.0)))
    };
    "countnumbers", "countnumbers(range or value, ...)", "how many cells hold a number or a date (Excel's COUNT)", 1, ANY, |c| {
        let mut n = 0;
        for i in 0..c.args.len() {
            n += c.range(i)?.cells.iter().filter(|v| c_number(v).is_some()).count();
        }
        Ok(Val::Num(n as f64))
    };
    "countblank", "countblank(range)", "how many cells are empty", 1, 1, |c| {
        Ok(Val::Num(c.range(0)?.cells.iter().filter(|v| v.blank()).count() as f64))
    };
    "product", "product(range or value, ...)", "multiply numbers together", 1, ANY, |c| Ok(Val::Num(c.nums(0)?.iter().product()));
    "sumproduct", "sumproduct(range, range, ...)", "multiply ranges row by row, and add up", 1, ANY, sumproduct;

    // numbers
    "roundup", "roundup(number[, digits])", "round away from zero", 1, 2, |c| c.rounded(|n| if n < 0.0 { n.floor() } else { n.ceil() });
    "rounddown", "rounddown(number[, digits])", "round towards zero", 1, 2, |c| c.rounded(f64::trunc);
    "trunc", "trunc(number[, digits])", "drop the digits after the point", 1, 2, |c| c.rounded(f64::trunc);
    "int", "int(number)", "round down to a whole number", 1, 1, |c| Ok(Val::Num(tidy(c.num(0)?).floor()));
    "mod", "mod(number, divisor)", "what's left after dividing; takes the divisor's sign", 2, 2, |c| {
        let (n, d) = (c.num(0)?, c.num(1)?);
        if d == 0.0 { Err("division by zero".into()) } else { finite(tidy(n - d * tidy(n / d).floor())) }
    };
    "power", "power(number, power)", "a number raised to a power, like ^", 2, 2, |c| power(c.num(0)?, c.num(1)?);
    "sqrt", "sqrt(number)", "square root", 1, 1, |c| finite(c.num(0)?.sqrt());
    "exp", "exp(number)", "e raised to a power", 1, 1, |c| finite(c.num(0)?.exp());
    "ln", "ln(number)", "natural logarithm", 1, 1, |c| finite(c.num(0)?.ln());
    "log", "log(number[, base])", "logarithm, to base 10 unless you say", 1, 2, |c| {
        let base = c.num_or(1, 10.0)?;
        if base == 10.0 { finite(c.num(0)?.log10()) } else { finite(c.num(0)?.ln() / base.ln()) }
    };
    "log10", "log10(number)", "logarithm to base 10", 1, 1, |c| finite(c.num(0)?.log10());
    "ceiling", "ceiling(number[, multiple])", "round up to a multiple", 1, 2, |c| c.multiple(f64::ceil);
    "floor", "floor(number[, multiple])", "round down to a multiple", 1, 2, |c| c.multiple(f64::floor);
    "sign", "sign(number)", "1, 0 or -1", 1, 1, |c| {
        let n = c.num(0)?;
        Ok(Val::Num(if n == 0.0 { 0.0 } else { n.signum() }))
    };
    "pi", "pi()", "3.14159…", 0, 0, |_| Ok(Val::Num(std::f64::consts::PI));
    "large", "large(range, k)", "the k-th largest number", 2, 2, |c| c.kth(|a, b| b.total_cmp(a));
    "small", "small(range, k)", "the k-th smallest number", 2, 2, |c| c.kth(f64::total_cmp);
    "rank", "rank(number, range[, ascending])", "a number's place among others, largest first", 2, 3, rank;
    "stdev", "stdev(range or value, ...)", "standard deviation of a sample", 1, ANY, |c| finite(variance(&c.nums(0)?, 1)?.sqrt());
    "stdevp", "stdevp(range or value, ...)", "standard deviation of everything there is", 1, ANY, |c| finite(variance(&c.nums(0)?, 0)?.sqrt());
    "var", "var(range or value, ...)", "variance of a sample", 1, ANY, |c| finite(variance(&c.nums(0)?, 1)?);
    "varp", "varp(range or value, ...)", "variance of everything there is", 1, ANY, |c| finite(variance(&c.nums(0)?, 0)?);

    // logic, and what a cell holds
    "iferror", "iferror(value, if_error)", "the value, or something else if it's an error", 2, 2, |c| {
        match c.tried(0) { Err(e) if e != WAITING => c.val(1), v => v }
    };
    "ifna", "ifna(value, if_not_found)", "the value, or something else if a lookup found nothing", 2, 2, |c| {
        match c.tried(0) { Err(e) if is_na(&e) => c.val(1), v => v }
    };
    "ifs", "ifs(cond, value, cond, value, ...)", "the value beside the first true condition", 2, ANY, |c| {
        c.pairs(0)?;
        for i in (0..c.args.len()).step_by(2) {
            if c.flag(i)? { return c.val(i + 1); }
        }
        Err(NOT_FOUND.into())
    };
    "switch", "switch(value, match, result, ...[, otherwise])", "the result beside the match", 3, ANY, |c| {
        let v = c.val(0)?;
        let mut i = 1;
        while i + 1 < c.args.len() {
            if same(&v, &c.val(i)?) { return c.val(i + 1); }
            i += 2;
        }
        if i < c.args.len() { c.val(i) } else { Err(NOT_FOUND.into()) }
    };
    "xor", "xor(cond, ...)", "true when an odd number of conditions are", 1, ANY, |c| {
        let mut odd = false;
        for i in 0..c.args.len() { odd ^= c.flag(i)?; }
        Ok(Val::bool(odd))
    };
    "isblank", "isblank(cell)", "whether a cell is empty", 1, 1, |c| match c.val(0) {
        Err(e) if e == WAITING => Err(e),
        v => Ok(Val::bool(v.is_ok_and(|v| v.blank()))),
    };
    "isnumber", "isnumber(value)", "whether it's a number or a date", 1, 1, |c| Ok(Val::bool(c.tried(0).is_ok_and(|v| c_number(&v).is_some())));
    "istext", "istext(value)", "whether it's text", 1, 1, |c| {
        Ok(Val::bool(c.tried(0).is_ok_and(|v| {
            !v.blank() && c_number(&v).is_none() && !matches!(v.display().as_str(), "true" | "false")
        })))
    };
    "iserror", "iserror(value)", "whether it's an error", 1, 1, |c| match c.tried(0) {
        Err(e) if e == WAITING => Err(e),
        v => Ok(Val::bool(v.is_err())),
    };
    "isna", "isna(value)", "whether a lookup found nothing", 1, 1, |c| match c.tried(0) {
        Err(e) if e == WAITING => Err(e),
        v => Ok(Val::bool(v.is_err_and(|e| is_na(&e)))),
    };
    "na", "na()", "the error a lookup gives when it finds nothing", 0, 0, |_| Err(NOT_FOUND.into());

    // lookup
    "vlookup", "vlookup(key, table, column[, approximate])", "find a row by its first column; end with false for an exact match", 3, 4, |c| {
        let t = c.range(1)?;
        let keys: Vec<Val> = t.cells.iter().step_by(t.cols).cloned().collect();
        let col = c.index(2, t.cols, "columns")?;
        let row = c.approx(&keys, 3)?;
        Ok(t.cells[row * t.cols + col].clone())
    };
    "hlookup", "hlookup(key, table, row[, approximate])", "find a column by its first row; end with false for an exact match", 3, 4, |c| {
        let t = c.range(1)?;
        let row = c.index(2, t.rows(), "rows")?;
        let col = c.approx(&t.cells[..t.cols], 3)?;
        Ok(t.cells[row * t.cols + col].clone())
    };
    "xlookup", "xlookup(key, search_range, result_range[, if_missing, match, search])", "the value beside a match, wherever its column is", 3, 6, |c| {
        let (keys, results) = (c.range(1)?.cells, c.range(2)?.cells);
        if keys.len() != results.len() {
            return Err("xlookup ranges differ in size".into());
        }
        let last = c.num_or(5, 1.0)? < 0.0;
        match find_key(&c.val(0)?, &keys, c.num_or(4, 0.0)? as i64, last)? {
            Some(i) => Ok(results[i].clone()),
            None if c.given(3) => c.val(3),
            None => Err(NOT_FOUND.into()),
        }
    };
    "matchtype", "match(key, range[, type])", "", 3, 3, |c| {
        let cells = c.range(1)?.cells;
        // 1: the last not above the key, in rising order; -1: the last not below.
        let at = match c.num(2)? {
            t if t > 0.0 => sorted(&c.val(0)?, &cells, Ordering::Greater),
            t if t < 0.0 => sorted(&c.val(0)?, &cells, Ordering::Less),
            _ => find_key(&c.val(0)?, &cells, 2, false)?,
        };
        at.map(|i| Val::Num(i as f64 + 1.0)).ok_or(NOT_FOUND.into())
    };
    "index", "index(range, row[, column])", "the cell at a row and column of a range", 2, 3, |c| {
        let t = c.range(0)?;
        // One row on its own counts along it.
        let (row, col) = if !c.given(2) && t.rows() == 1 {
            (0, c.index(1, t.cols, "columns")?)
        } else {
            let row = if t.rows() == 1 && !c.given(1) { 0 } else { c.index(1, t.rows(), "rows")? };
            (row, if c.given(2) { c.index(2, t.cols, "columns")? } else { 0 })
        };
        Ok(t.cells[row * t.cols + col].clone())
    };
    "choose", "choose(number, value, ...)", "the value at that place in the list", 2, ANY, |c| {
        let i = c.index(0, c.args.len() - 1, "values")?;
        c.val(i + 1)
    };
    "rows", "rows(range)", "how many rows a range has", 1, 1, |c| Ok(Val::Num(c.range(0)?.rows() as f64));
    "columns", "columns(range)", "how many columns a range has", 1, 1, |c| Ok(Val::Num(c.range(0)?.cols as f64));

    // text
    "left", "left(text[, characters])", "the start of a text", 1, 2, |c| {
        let n = c.count_or(1, 1)?;
        Ok(Val::Str(c.text(0)?.chars().take(n).collect()))
    };
    "right", "right(text[, characters])", "the end of a text", 1, 2, |c| {
        let (t, n) = (c.text(0)?, c.count_or(1, 1)?);
        Ok(Val::Str(t.chars().skip(t.chars().count().saturating_sub(n)).collect()))
    };
    "mid", "mid(text, start, characters)", "characters from the middle, counting from 1", 3, 3, |c| {
        let (start, n) = (c.place(1)?, c.count_or(2, 0)?);
        Ok(Val::Str(c.text(0)?.chars().skip(start).take(n).collect()))
    };
    "find", "find(what, text[, start])", "where a text appears in another, minding capitals", 2, 3, |c| c.position(false);
    "search", "search(what, text[, start])", "where a text appears, ignoring capitals; * and ? stand for any", 2, 3, |c| c.position(true);
    "substitute", "substitute(text, old, new[, which])", "replace a text with another, everywhere or once", 3, 4, |c| {
        let (t, old, new) = (c.text(0)?, c.text(1)?, c.text(2)?);
        if old.is_empty() { return Ok(Val::Str(t)); }
        if !c.given(3) { return Ok(Val::Str(t.replace(&old, &new))); }
        let which = c.place(3)?;
        Ok(Val::Str(match t.match_indices(&old).nth(which) {
            Some((at, _)) => format!("{}{new}{}", &t[..at], &t[at + old.len()..]),
            None => t,
        }))
    };
    "replace", "replace(text, start, characters, new)", "swap out characters by their place", 4, 4, |c| {
        let (t, start, n) = (c.text(0)?, c.place(1)?, c.count_or(2, 0)?);
        let head: String = t.chars().take(start).collect();
        let tail: String = t.chars().skip(start + n).collect();
        Ok(Val::Str(head + &c.text(3)? + &tail))
    };
    "textjoin", "textjoin(separator, skip_blanks, range or value, ...)", "join texts with something between them", 3, ANY, |c| {
        let (sep, skip) = (c.text(0)?, c.flag(1)?);
        let mut parts = Vec::new();
        for i in 2..c.args.len() {
            parts.extend(c.range(i)?.cells.iter().filter(|v| !(skip && v.blank())).cloned().map(|v| Ok(v.sound()?.display())).collect::<Result<Vec<_>, String>>()?);
        }
        Ok(Val::Str(parts.join(&sep)))
    };
    "proper", "proper(text)", "Capitalize Each Word", 1, 1, |c| {
        let mut start = true;
        Ok(Val::Str(c.text(0)?.chars().flat_map(|ch| {
            let out: Vec<char> = if start { ch.to_uppercase().collect() } else { ch.to_lowercase().collect() };
            start = !ch.is_alphabetic();
            out
        }).collect()))
    };
    "exact", "exact(text, text)", "whether two texts are the same, capitals and all", 2, 2, |c| Ok(Val::bool(c.text(0)? == c.text(1)?));
    "rept", "rept(text, times)", "a text repeated", 2, 2, |c| {
        let (t, n) = (c.text(0)?, c.count_or(1, 0)?);
        if t.len().saturating_mul(n) > 32_767 { return Err("rept would make a text over 32,767 characters".into()); }
        Ok(Val::Str(t.repeat(n)))
    };
    "char", "char(number)", "a character by its number; char(10) is a line break", 1, 1, |c| {
        char::from_u32(c.num(0)? as u32).filter(|ch| *ch != '\0').map(|ch| Val::Str(ch.into())).ok_or("no such character".into())
    };
    "value", "value(text)", "a text as a number", 1, 1, |c| Ok(Val::Num(c.num(0)?));
    "text", "text(value, format)", "a number or date written a certain way: text(A2, \"#,##0.00\")", 2, 2, |c| {
        let (v, f) = (c.val(0)?, c.text(1)?);
        if let Some(e) = not_in(&v) { return Err(e); }
        formatted(&v, &f).map(Val::Str)
    };

    // dates
    "today", "today()", "today's date", 0, 0, |_| Ok(Val::Date(dates::today()));
    "date", "date(year, month, day)", "a date from its parts", 3, 3, |c| {
        let y = c.whole(0)?;
        c.dated(serial(if y < 1900 { y + 1900 } else { y }, c.whole(1)?, c.whole(2)?))
    };
    "datevalue", "datevalue(text)", "a text as a date", 1, 1, |c| Ok(Val::Date(c.date(0)?));
    "year", "year(date)", "a date's year", 1, 1, |c| Ok(Val::Num(civil(c.date(0)?).0 as f64));
    "month", "month(date)", "a date's month, 1 to 12", 1, 1, |c| Ok(Val::Num(civil(c.date(0)?).1 as f64));
    "day", "day(date)", "a date's day of the month", 1, 1, |c| Ok(Val::Num(civil(c.date(0)?).2 as f64));
    "weekday", "weekday(date[, type])", "the day of the week: 1 is Sunday, or Monday with type 2", 1, 2, |c| {
        let d = dates::weekday(c.date(0)?);
        Ok(Val::Num(match c.num_or(1, 1.0)? as i64 {
            1 => d + 1,
            2 => (d + 6) % 7 + 1,
            3 => (d + 6) % 7,
            t => return Err(format!("weekday's type is 1, 2 or 3, not {t}")),
        } as f64))
    };
    "days", "days(end, start)", "days from one date to another", 2, 2, |c| Ok(Val::Num((c.date(0)? - c.date(1)?) as f64));
    "datedif", "datedif(start, end, unit)", "whole years (\"y\"), months (\"m\") or days (\"d\") between dates", 3, 3, datedif;
    "edate", "edate(date, months)", "the same day some months on", 2, 2, |c| {
        let ((y, m, d), n) = (civil(c.date(0)?), c.whole(1)?);
        let first = civil(serial(y, m + n, 1));
        c.dated(serial(first.0, first.1, d.min(month_days(first.0, first.1))))
    };
    "eomonth", "eomonth(date, months)", "the last day of the month, some months on", 2, 2, |c| {
        let ((y, m, _), n) = (civil(c.date(0)?), c.whole(1)?);
        c.dated(serial(y, m + n + 1, 0))
    };
    "networkdays", "networkdays(start, end[, holidays])", "working days between dates, both included", 2, 3, |c| {
        let (a, b, off) = (c.date(0)?, c.date(1)?, c.holidays(2)?);
        let n = (a.min(b)..=a.max(b)).filter(|d| works(*d, &off)).count() as f64;
        Ok(Val::Num(if b < a { -n } else { n }))
    };
    "workday", "workday(start, days[, holidays])", "the date some working days on", 2, 3, |c| {
        let (mut d, mut left, off) = (c.date(0)?, c.whole(1)?, c.holidays(2)?);
        if left.abs() > 1_000_000 { return Err("too many days".into()); }
        let step = left.signum();
        while left != 0 {
            d += step;
            if works(d, &off) { left -= step; }
        }
        c.dated(d)
    };

    // money
    "pmt", "pmt(rate, periods, present[, future, due_at_start])", "the payment on a loan", 3, 5, |c| {
        let (r, n, pv, fv, t) = (c.num(0)?, c.num(1)?, c.num(2)?, c.num_or(3, 0.0)?, c.num_or(4, 0.0)?);
        if r == 0.0 { return finite(-(pv + fv) / n); }
        let g = (1.0 + r).powf(n);
        finite(-(pv * g + fv) * r / ((g - 1.0) * (1.0 + r * t)))
    };
    "pv", "pv(rate, periods, payment[, future, due_at_start])", "what payments are worth today", 3, 5, |c| {
        let (r, n, p, fv, t) = (c.num(0)?, c.num(1)?, c.num(2)?, c.num_or(3, 0.0)?, c.num_or(4, 0.0)?);
        if r == 0.0 { return finite(-(fv + p * n)); }
        let g = (1.0 + r).powf(n);
        finite(-(fv + p * (1.0 + r * t) * (g - 1.0) / r) / g)
    };
    "fv", "fv(rate, periods, payment[, present, due_at_start])", "what payments grow to", 3, 5, |c| {
        let (r, n, p, pv, t) = (c.num(0)?, c.num(1)?, c.num(2)?, c.num_or(3, 0.0)?, c.num_or(4, 0.0)?);
        if r == 0.0 { return finite(-(pv + p * n)); }
        let g = (1.0 + r).powf(n);
        finite(-(pv * g + p * (1.0 + r * t) * (g - 1.0) / r))
    };
    "npv", "npv(rate, range or value, ...)", "what a series of amounts is worth today", 2, ANY, |c| finite(npv(c.num(0)?, &c.nums(1)?) / (1.0 + c.num(0)?));
    "irr", "irr(range[, guess])", "the yearly return a series of amounts works out to", 1, 2, |c| irr(&c.range_nums(0)?, c.num_or(1, 0.1)?);
};

pub(super) fn find(name: &str) -> Option<&'static Xl> {
    XL.iter().find(|x| x.name == name)
}

/// A function as the app describes it.
pub struct FuncDoc {
    pub name: &'static str,
    pub sig: &'static str,
    pub what: &'static str,
}

/// The functions here, for the app's list.
pub fn docs() -> Vec<FuncDoc> {
    XL.iter()
        .filter(|x| !x.what.is_empty())
        .map(|x| FuncDoc {
            name: x.name,
            sig: x.sig,
            what: x.what,
        })
        .collect()
}

/// A range's values, row by row.
struct Grid {
    cells: Vec<Val>,
    cols: usize,
}

impl Grid {
    fn rows(&self) -> usize {
        self.cells.len() / self.cols
    }
}

/// A call being worked out: its arguments, evaluated only when asked for.
pub(super) struct Call<'a> {
    pub args: &'a [Arg],
    pub lookup: &'a dyn Fn(&str) -> String,
}

impl Call<'_> {
    fn given(&self, i: usize) -> bool {
        !matches!(self.args.get(i), None | Some(Arg::Omitted))
    }

    /// One value; a blank for an argument left out.
    fn val(&self, i: usize) -> Result<Val, String> {
        match self.args.get(i) {
            Some(Arg::Expr(ast)) => eval_val(ast, self.lookup),
            Some(Arg::Range(r)) if r.cells.len() == 1 => {
                Val::of((self.lookup)(&r.cells[0])).sound()
            }
            Some(Arg::Range(r)) => Err(format!(
                "{} is a range where one cell is wanted",
                Tok::Range(r.clone()).shown()
            )),
            None | Some(Arg::Omitted) => Ok(Val::Str(String::new())),
        }
    }

    /// `val`, with a cell in error read as that error rather than the last
    /// good value it still shows.
    fn tried(&self, i: usize) -> Result<Val, String> {
        let failed = Flag::new(false);
        let strict = |name: &str| {
            if split_meta(name).1.is_none()
                && (self.lookup)(&format!("{name}.{IN_ERROR}")) == "true"
            {
                failed.set(true);
            }
            (self.lookup)(name)
        };
        let v = Call {
            args: self.args,
            lookup: &strict,
        }
        .val(i);
        match v {
            Ok(_) if failed.get() => Err("a cell it reads is in error".into()),
            v => v,
        }
    }

    fn num(&self, i: usize) -> Result<f64, String> {
        let v = self.val(i)?;
        if let Some(e) = not_in(&v) {
            return Err(e);
        }
        arith(&v).ok_or_else(|| not_a_number(&v))
    }

    fn num_or(&self, i: usize, or: f64) -> Result<f64, String> {
        if self.given(i) {
            self.num(i)
        } else {
            Ok(or)
        }
    }

    fn whole(&self, i: usize) -> Result<i64, String> {
        let n = tidy(self.num(i)?).floor();
        if n.abs() < 1e7 {
            Ok(n as i64)
        } else {
            Err(format!("{} is too large", fmt_num(n)))
        }
    }

    /// A number of characters.
    fn count_or(&self, i: usize, or: usize) -> Result<usize, String> {
        let n = self.num_or(i, or as f64)?;
        if n < 0.0 {
            return Err("a number of characters can't be negative".into());
        }
        Ok(n as usize)
    }

    /// A place counted from 1, as an offset.
    fn place(&self, i: usize) -> Result<usize, String> {
        let n = self.num(i)?;
        if n < 1.0 {
            return Err(format!("places count from 1, not {}", fmt_num(n)));
        }
        Ok(n as usize - 1)
    }

    /// `place`, within `len` rows or columns.
    fn index(&self, i: usize, len: usize, of: &str) -> Result<usize, String> {
        let n = self.place(i)?;
        if n >= len {
            return Err(format!("there are {len} {of}, so no {}", n + 1));
        }
        Ok(n)
    }

    fn text(&self, i: usize) -> Result<String, String> {
        Ok(self.val(i)?.display())
    }

    /// A condition; a blank is false, as in Excel.
    fn flag(&self, i: usize) -> Result<bool, String> {
        let v = self.val(i)?;
        if let Some(e) = not_in(&v) {
            return Err(e);
        }
        Ok(!v.blank() && truthy(&v)?)
    }

    fn date(&self, i: usize) -> Result<i64, String> {
        let v = self.val(i)?;
        if let Some(e) = not_in(&v) {
            return Err(e);
        }
        v.date()
            .or_else(|| {
                v.num()
                    .filter(|n| (1.0..2_958_466.0).contains(n))
                    .map(|n| n.floor() as i64)
            })
            .ok_or_else(|| {
                let shown = v.display();
                let why = if dates::ambiguous(&shown) {
                    "it reads differently by country, so write it"
                } else {
                    "write one"
                };
                format!("not a date: {shown:?}; {why} as 2026-03-01")
            })
    }

    fn dated(&self, serial: i64) -> Result<Val, String> {
        if (1..2_958_466).contains(&serial) {
            Ok(Val::Date(serial))
        } else {
            Err("dates run from 1900 to 9999".into())
        }
    }

    /// The cells of a range, a named range, or one value. Formulas in error
    /// are `Val::Broken`: what uses their value says so with `sound`.
    fn range(&self, i: usize) -> Result<Grid, String> {
        let read = |r: &Range| Grid {
            cells: r
                .cells
                .iter()
                .map(|n| Val::of(plain((self.lookup)(n))))
                .collect(),
            cols: r.cols,
        };
        Ok(match self.args.get(i) {
            Some(Arg::Range(r)) => read(r),
            Some(Arg::Expr(Ast::Ref(name))) => {
                let v = plain((self.lookup)(name));
                match Range::named(&v) {
                    Some(r) => read(&r),
                    None => Grid {
                        cells: vec![Val::of(v)],
                        cols: 1,
                    },
                }
            }
            _ => Grid {
                cells: vec![self.val(i)?],
                cols: 1,
            },
        })
    }

    /// The numbers in a range; what isn't one is skipped.
    fn range_nums(&self, i: usize) -> Result<Vec<f64>, String> {
        numbers(self.range(i)?.cells)
    }

    /// The numbers in every argument from `from` on.
    fn nums(&self, from: usize) -> Result<Vec<f64>, String> {
        let mut out = Vec::new();
        for i in from..self.args.len() {
            out.extend(self.range_nums(i)?);
        }
        Ok(out)
    }

    /// Arguments from `from` on have to come in twos.
    fn pairs(&self, from: usize) -> Result<(), String> {
        if (self.args.len() - from).is_multiple_of(2) {
            Ok(())
        } else {
            Err("each range or condition needs what goes with it".into())
        }
    }

    /// `sumifs` and its like: the numbers of the first range in the places
    /// where every range after it meets its criterion.
    fn matched(&self) -> Result<Vec<f64>, String> {
        let values = self.range(0)?.cells;
        let keep = self.keep(1)?;
        if keep.len() != values.len() {
            return Err("the ranges differ in size".into());
        }
        numbers(
            values
                .into_iter()
                .zip(keep)
                .filter(|(_, k)| *k)
                .map(|(v, _)| v),
        )
    }

    /// Which places meet every range's criterion, from argument `from` on.
    fn keep(&self, from: usize) -> Result<Vec<bool>, String> {
        self.pairs(from)?;
        let mut keep = vec![true; self.range(from)?.cells.len()];
        for i in (from..self.args.len()).step_by(2) {
            let cells = self.range(i)?.cells;
            if cells.len() != keep.len() {
                return Err("the ranges differ in size".into());
            }
            let wants = Criterion::new(&self.val(i + 1)?);
            for (k, v) in keep.iter_mut().zip(&cells) {
                *k &= wants.met(v);
            }
        }
        Ok(keep)
    }

    fn rounded(&self, f: impl Fn(f64) -> f64) -> Result<Val, String> {
        let scale = 10f64.powi(self.num_or(1, 0.0)? as i32);
        finite(f(tidy(self.num(0)? * scale)) / scale)
    }

    fn multiple(&self, f: impl Fn(f64) -> f64) -> Result<Val, String> {
        let (n, m) = (self.num(0)?, self.num_or(1, 1.0)?);
        if m == 0.0 {
            return Ok(Val::Num(0.0));
        }
        // A negative multiple of a negative number rounds from zero's side.
        let m = if n > 0.0 && m < 0.0 {
            return Err("a positive number needs a positive multiple".into());
        } else {
            m
        };
        finite(tidy(f(tidy(n / m)) * m))
    }

    fn kth(&self, by: impl Fn(&f64, &f64) -> Ordering) -> Result<Val, String> {
        let mut nums = self.range_nums(0)?;
        nums.sort_by(by);
        let k = self.index(1, nums.len(), "numbers")?;
        Ok(Val::Num(nums[k]))
    }

    /// Where `val(0)` is among `keys`, for VLOOKUP and HLOOKUP: exact when
    /// argument `i` is false, else the last that isn't past it.
    fn approx(&self, keys: &[Val], i: usize) -> Result<usize, String> {
        let key = self.val(0)?;
        let near = !self.given(i) || self.flag(i)?;
        let at = if near {
            sorted(&key, keys, Ordering::Greater)
        } else {
            find_key(&key, keys, 2, false)?
        };
        at.ok_or(NOT_FOUND.into())
    }

    fn position(&self, loose: bool) -> Result<Val, String> {
        let (what, text) = (self.text(0)?, self.text(1)?);
        let start = if self.given(2) { self.place(2)? } else { 0 };
        let rest: String = text.chars().skip(start).collect();
        let at = if loose {
            wild(&what, false)?.find(&rest).map(|m| m.start())
        } else {
            rest.find(&what)
        };
        at.map(|b| Val::Num((start + rest[..b].chars().count() + 1) as f64))
            .ok_or_else(|| format!("{what:?} isn't in the text"))
    }

    fn holidays(&self, i: usize) -> Result<Vec<i64>, String> {
        if !self.given(i) {
            return Ok(Vec::new());
        }
        let days = self.range(i)?.cells.into_iter().map(Val::sound);
        Ok(days
            .collect::<Result<Vec<_>, _>>()?
            .iter()
            .filter_map(Val::date)
            .collect())
    }
}

/// The numbers among `cells`; what isn't one is skipped, but not an error.
fn numbers(cells: impl IntoIterator<Item = Val>) -> Result<Vec<f64>, String> {
    let mut out = Vec::new();
    for v in cells {
        out.extend(v.sound()?.num());
    }
    Ok(out)
}

/// A number, or a date as its serial number: what Excel's ISNUMBER means.
fn c_number(v: &Val) -> Option<f64> {
    v.num().or_else(|| v.date().map(|d| d as f64))
}

fn finite(n: f64) -> Result<Val, String> {
    if n.is_finite() {
        Ok(Val::Num(n))
    } else {
        Err("there's no such number (#NUM!)".into())
    }
}

pub(super) fn power(a: f64, b: f64) -> Result<Val, String> {
    if a == 0.0 && b < 0.0 {
        return Err("division by zero".into());
    }
    finite(a.powf(b))
}

fn mean(nums: &[f64]) -> Result<Val, String> {
    if nums.is_empty() {
        return Err("no numbers to average".into());
    }
    Ok(Val::Num(nums.iter().sum::<f64>() / nums.len() as f64))
}

fn averageif(c: &Call) -> Result<Val, String> {
    let cells = c.range(0)?.cells;
    let values = if c.given(2) {
        c.range(2)?.cells
    } else {
        cells.clone()
    };
    if cells.len() != values.len() {
        return Err("the ranges differ in size".into());
    }
    let wants = Criterion::new(&c.val(1)?);
    let beside = cells.iter().zip(values).filter(|(v, _)| wants.met(v));
    mean(&numbers(beside.map(|(_, n)| n))?)
}

fn sumproduct(c: &Call) -> Result<Val, String> {
    let mut total: Option<Vec<f64>> = None;
    for i in 0..c.args.len() {
        let cells = c.range(i)?.cells.into_iter().map(Val::sound);
        let cells = cells.collect::<Result<Vec<_>, _>>()?;
        let nums = cells.iter().map(|v| v.num().unwrap_or(0.0));
        total = Some(match total {
            None => nums.collect(),
            Some(t) if t.len() == nums.len() => t.iter().zip(nums).map(|(a, b)| a * b).collect(),
            Some(_) => return Err("the ranges differ in size".into()),
        });
    }
    Ok(Val::Num(total.unwrap_or_default().iter().sum()))
}

fn rank(c: &Call) -> Result<Val, String> {
    let (n, nums) = (tidy(c.num(0)?), c.range_nums(1)?);
    let up = c.given(2) && c.flag(2)?;
    if !nums.iter().any(|x| tidy(*x) == n) {
        return Err(NOT_FOUND.into());
    }
    let ahead = nums
        .iter()
        .filter(|x| if up { tidy(**x) < n } else { tidy(**x) > n });
    Ok(Val::Num(ahead.count() as f64 + 1.0))
}

fn variance(nums: &[f64], less: usize) -> Result<f64, String> {
    if nums.len() <= less {
        return Err(format!("needs at least {} numbers", less + 1));
    }
    let mean = nums.iter().sum::<f64>() / nums.len() as f64;
    let squares: f64 = nums.iter().map(|n| (n - mean).powi(2)).sum();
    Ok(squares / (nums.len() - less) as f64)
}

/// A SUMIFS criterion: `">5"`, `"<>x"`, `"Desk*"`, or a value to equal.
struct Criterion {
    op: Op,
    to: Val,
    text: Option<regex::Regex>,
}

impl Criterion {
    fn new(v: &Val) -> Criterion {
        let shown = v.display();
        let (op, rest) = [
            (">=", Op::Ge),
            ("<=", Op::Le),
            ("<>", Op::Differs),
            ("!=", Op::Differs),
            (">", Op::Gt),
            ("<", Op::Lt),
            ("=", Op::Same),
        ]
        .into_iter()
        .find_map(|(p, op)| Some((op, shown.strip_prefix(p)?.trim())))
        .unwrap_or((Op::Same, &shown));
        let to = Val::Str(rest.to_string());
        let text = matches!(op, Op::Same | Op::Differs) && to.num().is_none();
        Criterion {
            op,
            text: text.then(|| wild(rest, true).ok()).flatten(),
            to,
        }
    }

    fn met(&self, v: &Val) -> bool {
        if matches!(v, Val::Broken(_)) {
            return self.op == Op::Differs;
        }
        let equal = || match &self.text {
            _ if self.to.blank() => v.blank(),
            Some(_) if v.date().is_some() && v.date() == self.to.date() => true,
            Some(re) => !v.blank() && re.is_match(&v.display()),
            None => !v.blank() && same(v, &self.to),
        };
        match self.op {
            Op::Same => equal(),
            Op::Differs => !equal(),
            op => order(v, &self.to).is_some_and(|o| match op {
                Op::Lt => o.is_lt(),
                Op::Le => o.is_le(),
                Op::Gt => o.is_gt(),
                _ => o.is_ge(),
            }),
        }
    }
}

/// Text with Excel's wildcards: `*` any characters, `?` one, `~` before
/// either for itself. Capitals don't matter.
fn wild(pattern: &str, whole: bool) -> Result<regex::Regex, String> {
    let mut re = String::from(if whole { "(?is)^" } else { "(?is)" });
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '~' if matches!(chars.peek(), Some('*' | '?' | '~')) => {
                re.push_str(&regex::escape(&chars.next().unwrap_or('~').to_string()));
            }
            '*' => re.push_str(".*?"),
            '?' => re.push('.'),
            ch => re.push_str(&regex::escape(&ch.to_string())),
        }
    }
    if whole {
        re.push('$');
    }
    regex::Regex::new(&re).map_err(|_| format!("can't search for {pattern:?}"))
}

/// The last key before the first one past `key`, in sorted keys; blanks and
/// keys of another kind (a header) are passed over.
fn sorted(key: &Val, keys: &[Val], past: Ordering) -> Option<usize> {
    let mut at = None;
    for (i, k) in keys.iter().enumerate() {
        match order(k, key) {
            Some(o) if o == past => break,
            Some(_) => at = Some(i),
            None => {}
        }
    }
    at
}

/// Where `key` is among `keys` by XLOOKUP's match modes: 0 exact, 2 with
/// wildcards, -1 or 1 the nearest below or above when there's none exact.
fn find_key(key: &Val, keys: &[Val], mode: i64, last: bool) -> Result<Option<usize>, String> {
    if let Some(e) = not_in(key) {
        return Err(e);
    }
    let shown = key.display();
    let re = (mode == 2 && key.num().is_none() && shown.contains(['*', '?', '~']))
        .then(|| wild(&shown, true))
        .transpose()?;
    let hit = |k: &Val| match &re {
        _ if matches!(k, Val::Broken(_)) => false,
        Some(re) => re.is_match(&k.display()),
        None => k.blank() == key.blank() && same(k, key),
    };
    let exact = if last {
        keys.iter().rposition(hit)
    } else {
        keys.iter().position(hit)
    };
    if exact.is_some() || !matches!(mode, -1 | 1) {
        return Ok(exact);
    }
    let side = if mode < 0 {
        Ordering::Less
    } else {
        Ordering::Greater
    };
    let mut best: Option<usize> = None;
    for (i, k) in keys.iter().enumerate() {
        let nearer = best.is_none_or(|b| order(k, &keys[b]) == Some(side.reverse()));
        if order(k, key) == Some(side) && nearer {
            best = Some(i);
        }
    }
    Ok(best)
}

fn works(d: i64, holidays: &[i64]) -> bool {
    (1..=5).contains(&dates::weekday(d)) && !holidays.contains(&d)
}

fn datedif(c: &Call) -> Result<Val, String> {
    let (a, b) = (c.date(0)?, c.date(1)?);
    if b < a {
        return Err("the end date is before the start".into());
    }
    let ((y1, m1, d1), (y2, m2, d2)) = (civil(a), civil(b));
    let months = (y2 - y1) * 12 + m2 - m1 - i64::from(d2 < d1);
    let n = match c.text(2)?.to_ascii_lowercase().as_str() {
        "d" => b - a,
        "m" => months,
        "y" => months / 12,
        "ym" => months % 12,
        u => {
            return Err(format!(
                "datedif's unit is \"y\", \"m\", \"d\" or \"ym\", not {u:?}"
            ))
        }
    };
    Ok(Val::Num(n as f64))
}

/// The value of `flows` with the first one now.
fn npv(rate: f64, flows: &[f64]) -> f64 {
    flows
        .iter()
        .rev()
        .fold(0.0, |total, f| total / (1.0 + rate) + f)
}

fn irr(flows: &[f64], guess: f64) -> Result<Val, String> {
    if !flows.iter().any(|f| *f > 0.0) || !flows.iter().any(|f| *f < 0.0) {
        return Err("irr needs an amount paid and an amount received".into());
    }
    // Newton's method from the guess, then a search if it runs off.
    let mut r = guess;
    for _ in 0..100 {
        let step = 1e-7;
        let v = npv(r, flows);
        let slope = (npv(r + step, flows) - v) / step;
        let next = r - v / slope;
        if !next.is_finite() || next <= -1.0 {
            break;
        }
        if (next - r).abs() < 1e-12 {
            return finite(next);
        }
        r = next;
    }
    let grid = [
        -0.99, -0.9, -0.5, -0.2, 0.0, 0.05, 0.1, 0.2, 0.5, 1.0, 5.0, 100.0,
    ];
    for w in grid.windows(2) {
        let (mut lo, mut hi) = (w[0], w[1]);
        if npv(lo, flows).signum() == npv(hi, flows).signum() {
            continue;
        }
        for _ in 0..200 {
            let mid = (lo + hi) / 2.0;
            if npv(mid, flows).signum() == npv(lo, flows).signum() {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        return finite((lo + hi) / 2.0);
    }
    Err("there's no such rate (#NUM!)".into())
}

/// TEXT's formats: digits (`#,##0.00`, `0%`, `$0.00`) and dates
/// (`d mmm yyyy`), with quoted text as is.
fn formatted(v: &Val, format: &str) -> Result<String, String> {
    let bare: String = format.split('"').step_by(2).collect();
    if bare.is_empty() || bare.eq_ignore_ascii_case("general") || bare == "@" {
        return Ok(v.display());
    }
    if bare.contains(['y', 'Y', 'd', 'D']) || bare.to_lowercase().contains("mmm") {
        let day = v
            .date()
            .or_else(|| v.num().filter(|n| *n >= 1.0).map(|n| n.floor() as i64));
        return match day {
            Some(d) => date_text(d, format),
            None => Ok(v.display()),
        };
    }
    let Some(n) = arith(v) else {
        return Ok(v.display());
    };
    let sections: Vec<&str> = format.split(';').collect();
    let (section, n) = match sections[..] {
        [_, negative, ..] if n < 0.0 => (negative, -n),
        [_, _, zero, ..] if n == 0.0 => (zero, n),
        _ => (sections[0], n),
    };
    number_text(n, section)
}

fn number_text(n: f64, format: &str) -> Result<String, String> {
    let (mut before, mut after) = (String::new(), String::new());
    let (mut whole, mut fixed, mut maybe) = (0usize, 0usize, 0usize);
    let (mut commas, mut point, mut seen, mut percent) = (false, false, false, 0);
    let mut chars = format.chars();
    while let Some(ch) = chars.next() {
        let quoted: Option<String> = match ch {
            '"' => Some(chars.by_ref().take_while(|c| *c != '"').collect()),
            '\\' => Some(chars.next().map(String::from).unwrap_or_default()),
            _ => None,
        };
        match ch {
            '0' | '#' => {
                seen = true;
                match (point, ch) {
                    (false, '0') => whole += 1,
                    (true, '0') => fixed += 1,
                    (true, _) => maybe += 1,
                    _ => {}
                }
            }
            ',' if seen => commas = true,
            '.' => (point, seen) = (true, true),
            '?' | 'E' | 'e' | '/' | '*' | '_' | 'h' | 's' | 'm' => {
                return Err(format!("recalc can't write numbers as {format:?}"))
            }
            _ => {
                if ch == '%' {
                    percent += 1;
                }
                let text = quoted.unwrap_or_else(|| ch.to_string());
                if seen { &mut after } else { &mut before }.push_str(&text);
            }
        }
    }
    if !seen {
        return Ok(before);
    }
    let places = fixed + maybe;
    let scale = 10f64.powi(places as i32);
    let n = tidy(n * 100f64.powi(percent));
    // Half away from zero, as ROUND does.
    let n = tidy(n * scale).round() / scale;
    let digits = format!("{:.places$}", n.abs());
    let (int, frac) = digits.split_once('.').unwrap_or((&digits, ""));
    let int = int.trim_start_matches('0');
    let mut int = format!("{}{int}", "0".repeat(whole.saturating_sub(int.len())));
    if commas {
        let mut out = String::new();
        for (i, ch) in int.chars().enumerate() {
            if i > 0 && (int.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(ch);
        }
        int = out;
    }
    let kept = fixed + frac[fixed..].trim_end_matches('0').len();
    let sign = if n < 0.0 { "-" } else { "" };
    let dot = if point { "." } else { "" };
    Ok(format!("{sign}{before}{int}{dot}{}{after}", &frac[..kept]))
}

fn date_text(day: i64, format: &str) -> Result<String, String> {
    let (y, m, d) = civil(day);
    let (month, week) = (
        dates::MONTHS[m as usize - 1],
        dates::DAYS[dates::weekday(day) as usize],
    );
    let mut out = String::new();
    let mut rest = format;
    while let Some(ch) = rest.chars().next() {
        if ch == '"' {
            let end = rest[1..].find('"').map_or(rest.len(), |n| n + 1);
            out.push_str(&rest[1..end]);
            rest = rest.get(end + 1..).unwrap_or("");
            continue;
        }
        let low = ch.to_ascii_lowercase();
        let run = rest
            .chars()
            .take_while(|c| c.to_ascii_lowercase() == low)
            .count();
        match (low, run) {
            ('y', 1..=2) => out.push_str(&format!("{:02}", y % 100)),
            ('y', _) => out.push_str(&format!("{y:04}")),
            ('m', 1) => out.push_str(&m.to_string()),
            ('m', 2) => out.push_str(&format!("{m:02}")),
            ('m', 3) => out.push_str(&month[..3]),
            ('m', _) => out.push_str(month),
            ('d', 1) => out.push_str(&d.to_string()),
            ('d', 2) => out.push_str(&format!("{d:02}")),
            ('d', 3) => out.push_str(&week[..3]),
            ('d', _) => out.push_str(week),
            ('h' | 's', _) => return Err("recalc's dates have no time of day".into()),
            _ => {
                out.push(ch);
                rest = &rest[ch.len_utf8()..];
                continue;
            }
        }
        rest = &rest[run..];
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn sheet() -> HashMap<&'static str, &'static str> {
        HashMap::from([
            ("A1", "Item"),
            ("B1", "Cost"),
            ("C1", "Date"),
            ("D1", "Status"),
            ("A2", "Desk"),
            ("B2", "250"),
            ("C2", "2026-03-01"),
            ("D2", "Paid"),
            ("A3", "Chair"),
            ("B3", "1200"),
            ("C3", "2026-03-15"),
            ("D3", "open"),
            ("A4", "Lamp"),
            ("B4", "40"),
            ("C4", "2026-04-02"),
            ("D4", "paid"),
            ("A5", "Desk lamp"),
            ("B5", "60"),
            ("C5", "2026-05-20"),
            // Sorted, for approximate matches.
            ("F2", "0"),
            ("G2", "F"),
            ("F3", "60"),
            ("G3", "C"),
            ("F4", "90"),
            ("G4", "A"),
            ("H1", "-10000"),
            ("H2", "3000"),
            ("H3", "4200"),
            ("H4", "6800"),
            ("bad", "3"),
            ("bad.#error", "true"),
            ("r", "A2:B5"),
        ])
    }

    fn ev(src: &str) -> Result<String, String> {
        let map = sheet();
        eval(&parse(src)?, &|n| map.get(n).unwrap_or(&"").to_string())
    }

    /// Each against what Excel gives.
    #[test]
    fn functions_give_what_excel_gives() {
        for (src, want) in [
            ("SUMIFS(B2:B5,D2:D5,\"paid\")", "290"),
            ("SUMIFS(B2:B5,B2:B5,\">50\",A2:A5,\"Desk*\")", "310"),
            ("SUMIFS(B2:B5,C2:C5,\">=\"&DATE(2026,4,1))", "100"),
            ("SUMIFS(B2:B5,D2:D5,\"\")", "60"),
            ("SUMIFS(B2:B5,D2:D5,\"<>paid\")", "1260"),
            ("AVERAGEIF(B2:B5,\">100\")", "725"),
            ("AVERAGEIF(D2:D5,\"paid\",B2:B5)", "145"),
            ("AVERAGEIFS(B2:B5,D2:D5,\"PAID\",B2:B5,\">100\")", "250"),
            ("MAXIFS(B2:B5,D2:D5,\"paid\")", "250"),
            ("MINIFS(B2:B5,D2:D5,\"paid\")", "40"),
            ("MAXIFS(B2:B5,D2:D5,\"none\")", "0"),
            ("COUNTNUMBERS(A1:D5)", "8"),
            ("COUNTBLANK(D1:D5)", "1"),
            ("COUNTMATCHES(D2:D5,\"PAID\")", "2"),
            ("COUNTMATCHES(A2:A5,\"*desk*\",B2:B5,\"<100\")", "1"),
            ("COUNTMATCHES(A2:A5,\"desk*\",B2:B5,\"<100\")", "1"),
            ("MAX(C2:C5)", "2026-05-20"),
            ("MIN(C2:C5)", "2026-03-01"),
            ("MAX(C2:C5)-MIN(C2:C5)", "80"),
            ("MAX(B2:B5)", "1200"),
            ("PRODUCT(F3:F4,2)", "10800"),
            ("SUMPRODUCT(B2:B3,F3:F4)", "123000"),
            ("ROUNDUP(3.2,0)", "4"),
            ("ROUNDUP(-3.14159,1)", "-3.2"),
            ("ROUNDUP(31415.92654,-2)", "31500"),
            ("ROUNDUP(1.1*3,1)", "3.3"),
            ("ROUNDDOWN(-3.14159,1)", "-3.1"),
            ("TRUNC(8.9)", "8"),
            ("TRUNC(-8.9)", "-8"),
            ("INT(-8.9)", "-9"),
            ("INT(8.9)", "8"),
            ("MOD(3,2)", "1"),
            ("MOD(-3,2)", "1"),
            ("MOD(3,-2)", "-1"),
            ("POWER(5,2)", "25"),
            ("SQRT(16)", "4"),
            ("ROUND(EXP(1),5)", "2.71828"),
            ("LN(EXP(3))", "3"),
            ("LOG(100)", "2"),
            ("LOG(8,2)", "3"),
            ("LOG10(1000)", "3"),
            ("CEILING(2.5,1)", "3"),
            ("CEILING(-2.5,-2)", "-4"),
            ("CEILING(-2.5,2)", "-2"),
            ("FLOOR(3.7,2)", "2"),
            ("FLOOR(-2.5,-2)", "-2"),
            ("CEILING(0.234,0.01)", "0.24"),
            ("SIGN(-4)", "-1"),
            ("ROUND(PI(),4)", "3.1416"),
            ("LARGE(B2:B5,2)", "250"),
            ("SMALL(B2:B5,1)", "40"),
            ("RANK(60,B2:B5)", "3"),
            ("RANK(60,B2:B5,1)", "2"),
            ("ROUND(STDEV(B2:B5),3)", "549.871"),
            ("ROUND(VARP(F2:F4),2)", "1400"),
            ("IFERROR(B2/0,\"n/a\")", "n/a"),
            ("IFERROR(B2/2,0)", "125"),
            ("IFERROR(bad,0)", "0"),
            ("IFERROR(bad*2,0)", "0"),
            ("bad*2", "6"),
            ("IFNA(VLOOKUP(\"x\",A2:B5,2,FALSE),\"none\")", "none"),
            ("IFS(B2>1000,\"high\",B2>100,\"mid\",TRUE,\"low\")", "mid"),
            ("SWITCH(D2,\"open\",1,\"paid\",2,0)", "2"),
            ("SWITCH(9,1,\"a\",\"other\")", "other"),
            ("XOR(TRUE,TRUE,TRUE)", "true"),
            ("ISBLANK(D5)", "true"),
            ("ISNUMBER(B2)", "true"),
            ("ISNUMBER(A2)", "false"),
            ("ISTEXT(A2)", "true"),
            ("ISTEXT(D5)", "false"),
            ("ISERROR(1/0)", "true"),
            ("ISERROR(bad)", "true"),
            ("ISERROR(B2)", "false"),
            ("ISNA(NA())", "true"),
            ("ISNA(1/0)", "false"),
            ("VLOOKUP(\"desk\",A2:D5,2,FALSE)", "250"),
            ("VLOOKUP(\"L*\",A2:D5,2,0)", "40"),
            ("VLOOKUP(75,F2:G4,2)", "C"),
            ("VLOOKUP(90,F2:G4,2,TRUE)", "A"),
            ("VLOOKUP(\"Chair\",r,2,FALSE)", "1200"),
            ("HLOOKUP(\"Cost\",A1:D5,3,FALSE)", "1200"),
            ("XLOOKUP(\"Lamp\",A2:A5,B2:B5)", "40"),
            ("XLOOKUP(\"Rug\",A2:A5,B2:B5,\"none\")", "none"),
            ("XLOOKUP(75,F2:F4,G2:G4,,-1)", "C"),
            ("XLOOKUP(75,F2:F4,G2:G4,,1)", "A"),
            ("XLOOKUP(\"paid\",D2:D5,A2:A5,,0,-1)", "Lamp"),
            ("MATCH(75,F2:F4,1)", "2"),
            ("MATCH(\"chair\",A2:A5,0)", "2"),
            ("INDEX(A2:D5,2,1)", "Chair"),
            ("INDEX(B2:B5,3)", "40"),
            ("INDEX(A1:D1,3)", "Date"),
            ("INDEX(B2:B5,MATCH(\"Lamp\",A2:A5,0))", "40"),
            ("CHOOSE(2,\"a\",\"b\")", "b"),
            ("ROWS(A1:D5)*COLUMNS(A1:D5)", "20"),
            ("LEFT(A2,2)&RIGHT(A2)", "Dek"),
            ("LEFT(\"né\",9)", "né"),
            ("MID(\"Fluid Flow\",7,20)", "Flow"),
            ("FIND(\"M\",\"Miriam McGovern\")", "1"),
            ("FIND(\"m\",\"Miriam McGovern\",3)", "6"),
            ("SEARCH(\"e\",\"Statements\",6)", "7"),
            ("SEARCH(\"margin\",\"Profit Margin\")", "8"),
            (
                "SUBSTITUTE(\"Quarter 1, 2011\",\"1\",\"2\",3)",
                "Quarter 1, 2012",
            ),
            ("SUBSTITUTE(\"a-b-c\",\"-\",\"\")", "abc"),
            ("REPLACE(\"abcdefghijk\",6,5,\"*\")", "abcde*k"),
            ("TEXTJOIN(\", \",TRUE,D2:D5)", "Paid, open, paid"),
            ("TEXTJOIN(\"-\",FALSE,D4:D5,\"x\")", "paid--x"),
            ("PROPER(\"this is a TITLE\")", "This Is A Title"),
            ("EXACT(\"a\",\"A\")", "false"),
            ("REPT(\"*-\",3)", "*-*-*-"),
            ("VALUE(\"$1,000\")", "1000"),
            ("LEN(CHAR(10))", "1"),
            ("TEXT(1234.567,\"$#,##0.00\")", "$1,234.57"),
            ("TEXT(1234.5,\"0.0#\")", "1234.5"),
            ("TEXT(0.285,\"0.0%\")", "28.5%"),
            ("TEXT(-5,\"0;(0)\")", "(5)"),
            ("TEXT(7,\"000\")", "007"),
            ("TEXT(0.5,\"#.##\")", ".5"),
            ("TEXT(1234567,\"#,##0\")", "1,234,567"),
            ("TEXT(C2,\"d mmm yyyy\")", "1 Mar 2026"),
            ("TEXT(C2,\"dddd, mmmm dd\")", "Sunday, March 01"),
            ("TEXT(C2,\"mm/dd/yy\")", "03/01/26"),
            ("DATE(2008,1,35)", "2008-02-04"),
            ("DATE(2026,-1,1)", "2025-11-01"),
            ("YEAR(C2)*100+MONTH(C2)", "202603"),
            ("DAY(C3)", "15"),
            ("DAY(39448)", "1"),
            ("WEEKDAY(DATE(2008,2,14))", "5"),
            ("WEEKDAY(DATE(2008,2,14),2)", "4"),
            ("WEEKDAY(DATE(2008,2,14),3)", "3"),
            ("DAYS(C3,C2)", "14"),
            ("DATEDIF(\"2001-06-01\",\"2002-08-15\",\"D\")", "440"),
            ("DATEDIF(\"2001-06-01\",\"2002-08-15\",\"m\")", "14"),
            ("DATEDIF(\"2001-06-01\",\"2003-05-31\",\"y\")", "1"),
            ("EDATE(DATE(2026,1,31),1)", "2026-02-28"),
            ("EDATE(C2,-12)", "2025-03-01"),
            ("EOMONTH(DATE(2024,1,5),1)", "2024-02-29"),
            ("EOMONTH(C2,-3)", "2025-12-31"),
            ("NETWORKDAYS(DATE(2012,10,1),DATE(2013,3,1))", "110"),
            (
                "NETWORKDAYS(DATE(2012,10,1),DATE(2013,3,1),DATE(2012,11,22))",
                "109",
            ),
            ("WORKDAY(DATE(2008,10,1),151)", "2009-04-30"),
            ("TODAY()-TODAY()", "0"),
            ("ROUND(PMT(8%/12,10,10000),2)", "-1037.03"),
            ("ROUND(PMT(8%/12,10,10000,0,1),2)", "-1030.16"),
            ("ROUND(PV(8%/12,20*12,500),2)", "-59777.15"),
            ("ROUND(FV(6%/12,10,-200,-500,1),2)", "2581.4"),
            ("PMT(0,10,1000)", "-100"),
            ("ROUND(NPV(10%,H1:H4),2)", "1188.44"),
            ("ROUND(IRR(H1:H4),4)", "0.1634"),
        ] {
            assert_eq!(ev(src).as_deref(), Ok(want), "{src}");
        }
    }

    #[test]
    fn what_cannot_be_worked_out_says_why() {
        for (src, says) in [
            ("VLOOKUP(\"x\",A2:B5,2,FALSE)", "#N/A"),
            ("VLOOKUP(\"Desk\",A2:B5,3,FALSE)", "2 columns"),
            ("XLOOKUP(\"x\",A2:A5,B2:B4)", "differ in size"),
            ("SUMIFS(B2:B5,D2:D4,\"paid\")", "differ in size"),
            ("SQRT(-1)", "#NUM!"),
            ("MOD(3,0)", "division by zero"),
            ("FIND(\"z\",\"abc\")", "isn't in the text"),
            ("LARGE(B2:B5,9)", "4 numbers"),
            ("DATEDIF(C3,C2,\"d\")", "before the start"),
            ("YEAR(\"3/4/2026\")", "by country"),
            ("LEFT(A2:A5)", "one cell is wanted"),
            ("ROUNDUP(A2)", "not a number"),
            ("TEXT(5,\"# ?/?\")", "can't write"),
            ("IRR(B2:B5)", "paid and an amount received"),
            ("VLOOKUP(1,A2:B5)", "expected vlookup(key"),
            ("NOW()", "unknown function NOW()"),
        ] {
            let e = ev(src).unwrap_err();
            assert!(e.contains(says), "{src}: {e}");
        }
    }

    /// The app's list is this table, so autocomplete and the guide can't miss
    /// a function. Set RECALC_WRITE_DOCS to write it again.
    #[test]
    fn the_app_lists_every_function() {
        let mut ts = String::from(
            "// The functions in src/expr/functions.rs, written from there by its tests:\n// RECALC_WRITE_DOCS=1 cargo test -p recalc the_app_lists\n\nexport const EXCEL_FUNCTIONS = [\n",
        );
        for d in docs() {
            ts += &format!(
                "  {{ name: {:?}, sig: {:?}, what: {:?} }},\n",
                d.name, d.sig, d.what
            );
        }
        ts += "];\n";
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/desktop/frontend/src/functions.ts"
        );
        if std::env::var_os("RECALC_WRITE_DOCS").is_some() {
            std::fs::write(path, &ts).unwrap();
        }
        assert_eq!(std::fs::read_to_string(path).unwrap_or_default(), ts);
    }
}
