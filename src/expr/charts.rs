//! `= chart("column", "Renewals", A1:B13)`: what the formula asks for, and
//! rewriting it when a person changes the chart on the grid. What it draws is
//! worked out in `crate::chart`.

use super::*;
use crate::chart::Kind;

/// A chart as its formula describes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Spec {
    pub kind: Kind,
    pub title: String,
    /// Side by side they make the table drawn.
    pub ranges: Vec<Range>,
    /// How many columns and rows of the grid it covers, when it says.
    pub size: Option<(u32, u32)>,
}

pub(crate) const UNEVEN: &str = "a chart's ranges need the same number of rows";

pub(super) const SIG: &str = "chart(type, title, range, ...[, columns_wide, rows_tall])";
pub(super) const WHAT: &str = "draw a \"column\", \"bar\", \"line\" or \"pie\" chart over the grid here; the first column names the points, and a column of words is counted";

/// The chart a formula is, or None for any other formula.
pub fn chart_spec(ast: &Ast, lookup: &dyn Fn(&str) -> String) -> Option<Result<Spec, String>> {
    match ast {
        Ast::Call(Func::Xl(x), args) if x.name == "chart" => Some(spec(args, lookup)),
        _ => None,
    }
}

pub(super) fn spec(args: &[Arg], lookup: &dyn Fn(&str) -> String) -> Result<Spec, String> {
    let kind = match &args[0] {
        Arg::Expr(ast) => Kind::parse(&eval_val(ast, lookup)?.display())?,
        _ => return Err(format!("expected {SIG}")),
    };
    // The title can be left out: chart("line", A1:B9).
    let mut rest = &args[1..];
    let mut title = String::new();
    match rest.first() {
        Some(Arg::Omitted) => rest = &rest[1..],
        Some(Arg::Expr(ast)) if as_range(ast, lookup).is_none() || rest.len() > 1 => {
            title = eval_val(ast, lookup)?.display();
            rest = &rest[1..];
        }
        _ => {}
    }
    let mut ranges = Vec::new();
    let mut sizes = Vec::new();
    for arg in rest {
        match arg {
            Arg::Range(r) if sizes.is_empty() => ranges.push(r.clone()),
            Arg::Expr(ast) => match as_range(ast, lookup) {
                Some(r) if sizes.is_empty() => ranges.push(r),
                _ => {
                    let v = eval_val(ast, lookup)?;
                    let n = v.num().ok_or_else(|| not_a_number(&v))?;
                    sizes.push(n.round().clamp(1.0, 100.0) as u32);
                }
            },
            Arg::Omitted => {}
            Arg::Range(_) => return Err(format!("the size comes last: {SIG}")),
        }
    }
    if ranges.is_empty() {
        return Err(format!("which cells should it draw? {SIG}"));
    }
    // Side by side, or one under another in the same columns: see `chart::table`.
    let alike = |of: fn(&Range) -> usize| ranges.iter().all(|r| of(r) == of(&ranges[0]));
    let first = |r: &Range| cell_coord(split_meta(&r.cells[0]).0).map_or(0, |c| c.1 as usize);
    if !alike(|r| r.cells.len() / r.cols) && !(alike(|r| r.cols) && alike(first)) {
        return Err(UNEVEN.into());
    }
    let size = match sizes[..] {
        [] => None,
        [wide, tall] => Some((wide, tall)),
        _ => return Err("a chart's size is two numbers: columns wide, rows tall".into()),
    };
    Ok(Spec {
        kind,
        title: title.trim().to_string(),
        ranges,
        size,
    })
}

/// A cell on its own, or the range a named cell's value names.
fn as_range(ast: &Ast, lookup: &dyn Fn(&str) -> String) -> Option<Range> {
    let Ast::Ref(name) = ast else { return None };
    if cell_coord(split_meta(name).0).is_some() {
        return Some(Range {
            cells: vec![name.clone()],
            cols: 1,
        });
    }
    Range::named(&plain(lookup(name)))
}

impl Spec {
    /// The cell's value: what an agent or a formula reading it is told.
    pub fn describe(&self) -> String {
        let of: Vec<String> = self
            .ranges
            .iter()
            .map(|r| match &r.cells[..] {
                [one] => one.clone(),
                _ => Tok::Range(r.clone()).shown(),
            })
            .collect();
        format!("{} chart of {}", self.kind.name(), of.join(", "))
    }
}

/// What a person changed on a chart; the rest of its formula stays as written.
#[derive(Debug, Default, Clone)]
pub struct Change {
    pub kind: Option<Kind>,
    pub title: Option<String>,
    pub size: Option<(u32, u32)>,
}

/// `src` (after its `=`) with `change` made; None when it isn't a chart.
pub fn rewrite_chart(src: &str, change: &Change) -> Option<String> {
    let ast = parse(src).ok()?;
    let Ast::Call(Func::Xl(x), args) = &ast else {
        return None;
    };
    if x.name != "chart" {
        return None;
    }
    // Each argument as written, by the commas not inside another call.
    let mut texts: Vec<String> = Vec::new();
    let (mut i, mut depth, mut from) = (0, 0, 0);
    while i < src.len() {
        let (tok, next) = next_tok(src, i).ok()?;
        match tok {
            Some(Tok::LParen) => {
                depth += 1;
                if depth == 1 {
                    from = next;
                }
            }
            Some(Tok::Comma) if depth == 1 => {
                texts.push(src[from..i].trim().to_string());
                from = next;
            }
            Some(Tok::RParen) => {
                depth -= 1;
                if depth == 0 {
                    texts.push(src[from..i].trim().to_string());
                }
            }
            _ => {}
        }
        i = next;
    }
    if texts.len() != args.len() {
        return None;
    }
    if let Some(kind) = change.kind {
        texts[0] = quoted(kind.name());
    }
    let titled = match args.get(1) {
        Some(Arg::Omitted) => true,
        Some(Arg::Expr(Ast::Ref(_))) => args.len() > 2,
        Some(Arg::Expr(_)) => true,
        _ => false,
    };
    if let Some(title) = &change.title {
        if titled {
            texts[1] = quoted(title);
        } else {
            texts.insert(1, quoted(title));
        }
    }
    if let Some((wide, tall)) = change.size {
        let first = if titled { 2 } else { 1 };
        let sizes = args[first.min(args.len())..]
            .iter()
            .rev()
            .take_while(|a| !matches!(a, Arg::Range(_) | Arg::Expr(Ast::Ref(_))))
            .count();
        texts.truncate(texts.len() - sizes);
        texts.extend([wide.to_string(), tall.to_string()]);
    }
    Some(format!("chart({})", texts.join(", ")))
}

/// Text as a formula writes it.
pub fn quoted(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(src: &str) -> Result<Spec, String> {
        chart_spec(&parse(src)?, &|_| String::new()).expect("a chart")
    }

    #[test]
    fn a_chart_reads_however_it_is_written() {
        let s = read("chart(\"column\", \"Sales\", A1:B4)").unwrap();
        assert_eq!(
            (s.kind, s.title.as_str(), s.size),
            (Kind::Column, "Sales", None)
        );
        assert_eq!(s.describe(), "column chart of A1:B4");
        for src in [
            "CHART('Line chart', A1:B4)",
            "chart('line', , A1:B4)",
            "chart('line', '', {A1:B4})",
        ] {
            assert_eq!(
                read(src).unwrap().describe(),
                "line chart of A1:B4",
                "{src}"
            );
        }
        let s = read("chart('pie', 'x', A1:A9, D1:D9, 6, 14)").unwrap();
        assert_eq!(s.describe(), "pie chart of A1:A9, D1:D9");
        assert_eq!(s.size, Some((6, 14)));
        assert_eq!(
            read("chart('bar', 'x', Notes!A1:B3)").unwrap().ranges[0].cells[0],
            "Notes!A1"
        );
    }

    #[test]
    fn a_chart_that_cannot_be_drawn_says_what_it_wants() {
        for (src, want) in [
            ("chart('spider', 'x', A1:B4)", "column, bar, line or pie"),
            ("chart('line', 'x', 3)", "which cells"),
            ("chart('line', 'x', A1:B4, 3)", "columns wide, rows tall"),
            ("chart('line', 'x', 3, 4, A1:B4)", "size comes last"),
        ] {
            let e = read(src).unwrap_err();
            assert!(e.contains(want), "{src}: {e}");
        }
    }

    #[test]
    fn a_change_keeps_the_rest_as_written() {
        let change = |src: &str, c: Change| rewrite_chart(src, &c).unwrap();
        let src = "chart('column', \"Sales, by \" & upper(C1), $A$1:B4)";
        assert_eq!(
            change(
                src,
                Change {
                    kind: Some(Kind::Pie),
                    ..Change::default()
                }
            ),
            "chart(\"pie\", \"Sales, by \" & upper(C1), $A$1:B4)"
        );
        let sized = change(
            src,
            Change {
                size: Some((5, 9)),
                ..Change::default()
            },
        );
        assert_eq!(
            sized,
            "chart('column', \"Sales, by \" & upper(C1), $A$1:B4, 5, 9)"
        );
        assert_eq!(
            change(
                &sized,
                Change {
                    size: Some((3, 8)),
                    ..Change::default()
                }
            ),
            "chart('column', \"Sales, by \" & upper(C1), $A$1:B4, 3, 8)"
        );
        let title = |src: &str| {
            change(
                src,
                Change {
                    title: Some("Say \"hi\"".into()),
                    ..Change::default()
                },
            )
        };
        for (src, want) in [
            (
                "chart('line', A1:B4)",
                "chart('line', \"Say \"\"hi\"\"\", A1:B4)",
            ),
            (
                "chart('line', , A1:B4)",
                "chart('line', \"Say \"\"hi\"\"\", A1:B4)",
            ),
            (
                "chart('line', 'x', {'My Notes'!A1:B4}, 2, 3)",
                "chart('line', \"Say \"\"hi\"\"\", {'My Notes'!A1:B4}, 2, 3)",
            ),
        ] {
            assert_eq!(title(src), want);
            assert!(read(&title(src)).is_ok());
        }
        assert!(rewrite_chart("sum(A1:B4)", &Change::default()).is_none());
    }
}
