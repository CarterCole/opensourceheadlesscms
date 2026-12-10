//! A filter language for the Content API, after Ghost's NQL (a subset).
//!
//! ```text
//! title:'Hello world'        equals (strings may be bare if they have no spaces or symbols)
//! tags:news                  list fields match when any element equals
//! status:-draft              not equal
//! views:>100  views:>=100  views:<5  views:<=5
//! tags:[news,tech]           in        tags:-[news,tech]   not in
//! title:~'rust'              contains (case-insensitive)
//! subtitle:null  subtitle:-null
//! a:1+b:2                    AND (a space works too: `+` arrives as a space in URLs)
//! a:1,b:2                    OR  (AND binds tighter)
//! (a:1,b:2)+c:3              grouping
//! ```
//!
//! Field names are checked against the content type and the caller's readable fields by
//! the caller of [`parse`]; this module only parses.
use serde::{Deserialize, Serialize};

/// System columns that may be filtered and sorted on, besides content fields.
pub const COLUMNS: &[&str] = &[
    "id",
    "status",
    "created_at",
    "updated_at",
    "created_by",
    "updated_by",
];

const MAX_LEN: usize = 2000;
const MAX_NODES: usize = 100;
const MAX_DEPTH: usize = 10;
const MAX_IN: usize = 100;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FilterValue {
    Text(String),
    Number(f64),
    Bool(bool),
    Null,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Op {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
    Contains,
    In,
    NotIn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Filter {
    And(Vec<Filter>),
    Or(Vec<Filter>),
    Cmp {
        field: String,
        op: Op,
        values: Vec<FilterValue>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderBy {
    pub field: String,
    pub desc: bool,
}

impl Filter {
    /// Let unquoted numbers in equality tests on text fields also match their text form,
    /// so `slug:2024` finds the slug "2024" (and a number stored in the field still
    /// matches). Range comparisons stay numeric. Leading zeros or exponents need quotes.
    pub fn numbers_as_text(&mut self, is_text: &dyn Fn(&str) -> bool) {
        match self {
            Filter::And(v) | Filter::Or(v) => v.iter_mut().for_each(|f| f.numbers_as_text(is_text)),
            Filter::Cmp { field, op, values } if is_text(field) => {
                let op_now = *op;
                if !matches!(op_now, Op::Eq | Op::Ne | Op::In | Op::NotIn) {
                    return;
                }
                let texts: Vec<FilterValue> = values
                    .iter()
                    .filter_map(|v| match v {
                        FilterValue::Number(n) => {
                            Some(FilterValue::Text(if n.fract() == 0.0 && n.abs() < 1e15 {
                                format!("{}", *n as i64)
                            } else {
                                n.to_string()
                            }))
                        }
                        _ => None,
                    })
                    .collect();
                if texts.is_empty() {
                    return;
                }
                values.extend(texts);
                *op = match op_now {
                    Op::Eq | Op::In => Op::In,
                    _ => Op::NotIn,
                };
            }
            Filter::Cmp { .. } => {}
        }
    }

    /// Every field name the filter mentions.
    pub fn fields(&self) -> Vec<&str> {
        match self {
            Filter::And(v) | Filter::Or(v) => v.iter().flat_map(Filter::fields).collect(),
            Filter::Cmp { field, .. } => vec![field.as_str()],
        }
    }
}

pub fn is_column(name: &str) -> bool {
    COLUMNS.contains(&name)
}

fn valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !s.starts_with(|c: char| c.is_ascii_digit())
}

struct Parser<'a> {
    s: &'a [u8],
    pos: usize,
    nodes: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.pos).copied()
    }
    fn err<T>(&self, msg: &str) -> Result<T, String> {
        Err(format!("filter: {msg} at position {}", self.pos))
    }
    fn skip_ws(&mut self) {
        while self.peek() == Some(b' ') {
            self.pos += 1;
        }
    }

    // or := and (',' and)*
    fn or(&mut self, depth: usize) -> Result<Filter, String> {
        let mut parts = vec![self.and(depth)?];
        loop {
            self.skip_ws();
            if self.peek() == Some(b',') {
                self.pos += 1;
                parts.push(self.and(depth)?);
            } else {
                break;
            }
        }
        Ok(if parts.len() == 1 {
            parts.remove(0)
        } else {
            Filter::Or(parts)
        })
    }

    // and := term (('+' | ' ') term)*
    fn and(&mut self, depth: usize) -> Result<Filter, String> {
        let mut parts = vec![self.term(depth)?];
        loop {
            let start = self.pos;
            self.skip_ws();
            let sep = self.peek() == Some(b'+');
            if sep {
                self.pos += 1;
                self.skip_ws();
            }
            let spaced = self.pos > start;
            match self.peek() {
                Some(c)
                    if (sep || spaced) && (c == b'(' || c.is_ascii_alphabetic() || c == b'_') =>
                {
                    parts.push(self.term(depth)?);
                }
                _ if sep => return self.err("expected a condition after '+'"),
                _ => {
                    self.pos = start;
                    break;
                }
            }
        }
        Ok(if parts.len() == 1 {
            parts.remove(0)
        } else {
            Filter::And(parts)
        })
    }

    // term := '(' or ')' | field ':' cond
    fn term(&mut self, depth: usize) -> Result<Filter, String> {
        self.skip_ws();
        if depth > MAX_DEPTH {
            return self.err("too deeply nested");
        }
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return self.err("too many conditions");
        }
        if self.peek() == Some(b'(') {
            self.pos += 1;
            let f = self.or(depth + 1)?;
            self.skip_ws();
            if self.peek() != Some(b')') {
                return self.err("expected ')'");
            }
            self.pos += 1;
            return Ok(f);
        }
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || c == b'_') {
            self.pos += 1;
        }
        let field = std::str::from_utf8(&self.s[start..self.pos])
            .unwrap_or_default()
            .to_string();
        if !valid_ident(&field) {
            return self.err("expected a field name");
        }
        if self.peek() != Some(b':') {
            return self.err("expected ':' after field name");
        }
        self.pos += 1;

        let negate = if self.peek() == Some(b'-') {
            self.pos += 1;
            true
        } else {
            false
        };
        let op = match (self.peek(), self.s.get(self.pos + 1).copied()) {
            (Some(b'>'), Some(b'=')) => {
                self.pos += 2;
                Op::Gte
            }
            (Some(b'<'), Some(b'=')) => {
                self.pos += 2;
                Op::Lte
            }
            (Some(b'>'), _) => {
                self.pos += 1;
                Op::Gt
            }
            (Some(b'<'), _) => {
                self.pos += 1;
                Op::Lt
            }
            (Some(b'~'), _) => {
                self.pos += 1;
                Op::Contains
            }
            (Some(b'['), _) => Op::In,
            _ => Op::Eq,
        };
        if negate && !matches!(op, Op::Eq | Op::In) {
            return self.err("'-' only negates equals and lists");
        }
        let values = if op == Op::In {
            self.pos += 1;
            let mut vals = vec![];
            loop {
                self.skip_ws();
                vals.push(self.value()?);
                if vals.len() > MAX_IN {
                    return self.err("too many list values");
                }
                self.skip_ws();
                match self.peek() {
                    Some(b',') => self.pos += 1,
                    Some(b']') => {
                        self.pos += 1;
                        break;
                    }
                    _ => return self.err("expected ',' or ']'"),
                }
            }
            vals
        } else {
            vec![self.value()?]
        };
        let op = match (op, negate) {
            (Op::Eq, true) => Op::Ne,
            (Op::In, true) => Op::NotIn,
            (op, _) => op,
        };
        if op == Op::Contains && !matches!(values[0], FilterValue::Text(_)) {
            return self.err("'~' needs text");
        }
        Ok(Filter::Cmp { field, op, values })
    }

    fn value(&mut self) -> Result<FilterValue, String> {
        if self.peek() == Some(b'\'') {
            self.pos += 1;
            let mut out = Vec::new();
            loop {
                match self.peek() {
                    None => return self.err("unterminated string"),
                    Some(b'\\') => {
                        let Some(c) = self.s.get(self.pos + 1).copied() else {
                            return self.err("unterminated string");
                        };
                        out.push(c);
                        self.pos += 2;
                    }
                    Some(b'\'') => {
                        self.pos += 1;
                        break;
                    }
                    Some(c) => {
                        out.push(c);
                        self.pos += 1;
                    }
                }
            }
            return String::from_utf8(out)
                .map(FilterValue::Text)
                .or_else(|_| self.err("invalid utf-8"));
        }
        let start = self.pos;
        while matches!(self.peek(), Some(c) if !b" +,()[]'".contains(&c)) {
            self.pos += 1;
        }
        let raw = std::str::from_utf8(&self.s[start..self.pos]).unwrap_or_default();
        if raw.is_empty() {
            return self.err("expected a value");
        }
        Ok(match raw {
            "null" => FilterValue::Null,
            "true" => FilterValue::Bool(true),
            "false" => FilterValue::Bool(false),
            _ => match raw.parse::<f64>() {
                Ok(n) if n.is_finite() && !raw.starts_with('+') => FilterValue::Number(n),
                _ => FilterValue::Text(raw.to_string()),
            },
        })
    }
}

/// Parse a filter expression.
pub fn parse(input: &str) -> Result<Filter, String> {
    if input.len() > MAX_LEN {
        return Err("filter: too long".into());
    }
    let mut p = Parser {
        s: input.trim().as_bytes(),
        pos: 0,
        nodes: 0,
    };
    let f = p.or(0)?;
    p.skip_ws();
    if p.pos != p.s.len() {
        return p.err("unexpected input");
    }
    Ok(f)
}

/// Parse `order=title asc,updated_at desc` (direction defaults to `asc`).
pub fn parse_order(input: &str) -> Result<Vec<OrderBy>, String> {
    let mut out = vec![];
    for part in input.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let mut words = part.split_whitespace();
        let field = words.next().unwrap_or_default();
        if !valid_ident(field) {
            return Err(format!("order: bad field '{field}'"));
        }
        let desc = match words.next().map(str::to_ascii_lowercase).as_deref() {
            None | Some("asc") => false,
            Some("desc") => true,
            Some(other) => return Err(format!("order: '{other}' is not asc or desc")),
        };
        if words.next().is_some() {
            return Err(format!("order: can't read '{part}'"));
        }
        out.push(OrderBy {
            field: field.to_string(),
            desc,
        });
        if out.len() > 5 {
            return Err("order: at most 5 fields".into());
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmp(field: &str, op: Op, values: Vec<FilterValue>) -> Filter {
        Filter::Cmp {
            field: field.into(),
            op,
            values,
        }
    }
    fn t(s: &str) -> FilterValue {
        FilterValue::Text(s.into())
    }

    #[test]
    fn simple_conditions() {
        assert_eq!(
            parse("tags:news").unwrap(),
            cmp("tags", Op::Eq, vec![t("news")])
        );
        assert_eq!(
            parse("status:-draft").unwrap(),
            cmp("status", Op::Ne, vec![t("draft")])
        );
        assert_eq!(
            parse("views:>=10").unwrap(),
            cmp("views", Op::Gte, vec![FilterValue::Number(10.0)])
        );
        assert_eq!(
            parse("title:'Hello, (world)'").unwrap(),
            cmp("title", Op::Eq, vec![t("Hello, (world)")])
        );
        assert_eq!(
            parse(r"title:'it\'s'").unwrap(),
            cmp("title", Op::Eq, vec![t("it's")])
        );
        assert_eq!(
            parse("title:~rust").unwrap(),
            cmp("title", Op::Contains, vec![t("rust")])
        );
        assert_eq!(
            parse("tags:-[a,'b c']").unwrap(),
            cmp("tags", Op::NotIn, vec![t("a"), t("b c")])
        );
        assert_eq!(
            parse("x:null").unwrap(),
            cmp("x", Op::Eq, vec![FilterValue::Null])
        );
        assert_eq!(
            parse("x:true").unwrap(),
            cmp("x", Op::Eq, vec![FilterValue::Bool(true)])
        );
        assert_eq!(
            parse("published_at:>2024-01-01").unwrap(),
            cmp("published_at", Op::Gt, vec![t("2024-01-01")])
        );
    }

    #[test]
    fn precedence_and_grouping() {
        let a = cmp("a", Op::Eq, vec![FilterValue::Number(1.0)]);
        let b = cmp("b", Op::Eq, vec![FilterValue::Number(2.0)]);
        let c = cmp("c", Op::Eq, vec![FilterValue::Number(3.0)]);
        assert_eq!(
            parse("a:1+b:2,c:3").unwrap(),
            Filter::Or(vec![Filter::And(vec![a.clone(), b.clone()]), c.clone()])
        );
        // `+` decoded from a URL is a space.
        assert_eq!(parse("a:1 b:2,c:3").unwrap(), parse("a:1+b:2,c:3").unwrap());
        assert_eq!(
            parse("(a:1,b:2)+c:3").unwrap(),
            Filter::And(vec![Filter::Or(vec![a, b]), c])
        );
    }

    #[test]
    fn rejects_bad_input() {
        for bad in [
            "", "title", "title:", "Title:x", "1a:x", "a:x+", "(a:1", "a:'x", "a:[1,2", "a:->1",
            "a:~1", "a:1)",
        ] {
            assert!(parse(bad).is_err(), "{bad:?} should fail");
        }
        let deep = format!("{}a:1{}", "(".repeat(20), ")".repeat(20));
        assert!(parse(&deep).is_err());
        let many = vec!["a:1"; 150].join("+");
        assert!(parse(&many).is_err());
    }

    #[test]
    fn order() {
        assert_eq!(
            parse_order("title, updated_at DESC").unwrap(),
            vec![
                OrderBy {
                    field: "title".into(),
                    desc: false
                },
                OrderBy {
                    field: "updated_at".into(),
                    desc: true
                }
            ]
        );
        assert!(parse_order("title sideways").is_err());
        assert!(parse_order("ti-tle").is_err());
    }
}
