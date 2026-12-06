//! Render a [`Filter`] / [`OrderBy`] list as SQL for SQLite or PostgreSQL.
//!
//! Field and column names are inlined only after [`filter::parse`] has limited them to
//! `[a-z0-9_]` (and columns to a fixed list); every value is a bind parameter.
use crate::core::filter::{is_column, Filter, FilterValue, Op, OrderBy};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Sqlite,
    Postgres,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Bind {
    Text(String),
    Num(f64),
    Bool(bool),
}

pub struct SqlBuilder {
    dialect: Dialect,
    /// Number of `$n` placeholders already used before this builder's (Postgres).
    offset: usize,
    pub binds: Vec<Bind>,
}

fn safe_ident(name: &str) -> &str {
    // Defence in depth: the parser already guarantees this.
    assert!(
        name.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
        "unsafe identifier"
    );
    name
}

fn like_pattern(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    format!("%{escaped}%")
}

impl SqlBuilder {
    pub fn new(dialect: Dialect, offset: usize) -> Self {
        Self {
            dialect,
            offset,
            binds: vec![],
        }
    }

    fn ph(&mut self, b: Bind, cast: bool) -> String {
        let ty = match &b {
            Bind::Text(_) => "text",
            Bind::Num(_) => "float8",
            Bind::Bool(_) => "boolean",
        };
        self.binds.push(b);
        match self.dialect {
            Dialect::Sqlite => "?".into(),
            Dialect::Postgres if cast => format!("${}::{ty}", self.offset + self.binds.len()),
            Dialect::Postgres => format!("${}", self.offset + self.binds.len()),
        }
    }

    fn bind_of(v: &FilterValue) -> Option<Bind> {
        match v {
            FilterValue::Text(s) => Some(Bind::Text(s.clone())),
            FilterValue::Number(n) => Some(Bind::Num(*n)),
            FilterValue::Bool(b) => Some(Bind::Bool(*b)),
            FilterValue::Null => None,
        }
    }

    fn text_of(v: &FilterValue) -> Option<String> {
        match v {
            FilterValue::Text(s) => Some(s.clone()),
            FilterValue::Number(n) => Some(n.to_string()),
            FilterValue::Bool(b) => Some(b.to_string()),
            FilterValue::Null => None,
        }
    }

    pub fn filter(&mut self, f: &Filter) -> String {
        match f {
            Filter::And(parts) | Filter::Or(parts) => {
                let joiner = if matches!(f, Filter::And(_)) {
                    " AND "
                } else {
                    " OR "
                };
                let inner: Vec<String> = parts.iter().map(|p| self.filter(p)).collect();
                format!("({})", inner.join(joiner))
            }
            Filter::Cmp { field, op, values } => {
                if is_column(field) {
                    self.column_cmp(safe_ident(field), *op, values)
                } else {
                    self.field_cmp(safe_ident(field), *op, values)
                }
            }
        }
    }

    fn column_cmp(&mut self, col: &str, op: Op, values: &[FilterValue]) -> String {
        let v0 = values.first().and_then(Self::text_of);
        match (op, v0) {
            (Op::Eq, None) => format!("{col} IS NULL"),
            (Op::Ne, None) => format!("{col} IS NOT NULL"),
            (Op::In | Op::NotIn, _) => {
                let phs: Vec<String> = values
                    .iter()
                    .filter_map(Self::text_of)
                    .map(|t| self.ph(Bind::Text(t), false))
                    .collect();
                let not = if op == Op::NotIn { "NOT " } else { "" };
                if phs.is_empty() {
                    return if op == Op::In {
                        "1=0".into()
                    } else {
                        "1=1".into()
                    };
                }
                format!("{col} {not}IN ({})", phs.join(", "))
            }
            (Op::Contains, Some(t)) => {
                let p = self.ph(Bind::Text(like_pattern(&t)), false);
                let like = if self.dialect == Dialect::Postgres {
                    "ILIKE"
                } else {
                    "LIKE"
                };
                format!("{col} {like} {p} ESCAPE '\\'")
            }
            (op, Some(t)) => {
                let sym = match op {
                    Op::Eq => "=",
                    Op::Ne => "<>",
                    Op::Gt => ">",
                    Op::Gte => ">=",
                    Op::Lt => "<",
                    _ => "<=",
                };
                let p = self.ph(Bind::Text(t), false);
                format!("{col} {sym} {p}")
            }
            (_, None) => "1=0".into(),
        }
    }

    /// `field = value`, where a list field matches if any element equals the value.
    fn field_eq(&mut self, name: &str, v: &FilterValue) -> String {
        match (self.dialect, Self::bind_of(v)) {
            (Dialect::Sqlite, None) => format!("json_extract(fields, '$.{name}') IS NULL"),
            (Dialect::Postgres, None) => {
                format!("COALESCE(jsonb_typeof(fields::jsonb -> '{name}'), 'null') = 'null'")
            }
            (Dialect::Sqlite, Some(b)) => {
                let p = self.ph(b, false);
                format!(
                    "EXISTS (SELECT 1 FROM json_each(_cms_content.fields, '$.{name}') WHERE json_each.value = {p})"
                )
            }
            (Dialect::Postgres, Some(b)) => {
                let p = self.ph(b, true);
                format!("COALESCE((fields::jsonb -> '{name}') @> to_jsonb({p}), false)")
            }
        }
    }

    fn field_cmp(&mut self, name: &str, op: Op, values: &[FilterValue]) -> String {
        match op {
            Op::Eq => self.field_eq(name, &values[0]),
            Op::Ne => format!("NOT {}", self.field_eq(name, &values[0])),
            Op::In | Op::NotIn => {
                let parts: Vec<String> = values.iter().map(|v| self.field_eq(name, v)).collect();
                let any = format!("({})", parts.join(" OR "));
                if op == Op::NotIn {
                    format!("NOT {any}")
                } else {
                    any
                }
            }
            Op::Contains => {
                let t = Self::text_of(&values[0]).unwrap_or_default();
                let p = self.ph(Bind::Text(like_pattern(&t)), false);
                match self.dialect {
                    Dialect::Sqlite => {
                        format!("json_extract(fields, '$.{name}') LIKE {p} ESCAPE '\\'")
                    }
                    Dialect::Postgres => {
                        format!("(fields::jsonb ->> '{name}') ILIKE {p} ESCAPE '\\'")
                    }
                }
            }
            Op::Gt | Op::Gte | Op::Lt | Op::Lte => {
                let sym = match op {
                    Op::Gt => ">",
                    Op::Gte => ">=",
                    Op::Lt => "<",
                    _ => "<=",
                };
                match (&values[0], self.dialect) {
                    (FilterValue::Number(n), Dialect::Sqlite) => {
                        let p = self.ph(Bind::Num(*n), false);
                        format!("json_extract(fields, '$.{name}') {sym} {p}")
                    }
                    (FilterValue::Number(n), Dialect::Postgres) => {
                        let p = self.ph(Bind::Num(*n), true);
                        format!(
                            "(CASE WHEN jsonb_typeof(fields::jsonb -> '{name}') = 'number' \
                             THEN (fields::jsonb ->> '{name}')::float8 END) {sym} {p}"
                        )
                    }
                    (v, d) => {
                        let t = Self::text_of(v).unwrap_or_default();
                        let p = self.ph(Bind::Text(t), d == Dialect::Postgres);
                        match d {
                            Dialect::Sqlite => {
                                format!("json_extract(fields, '$.{name}') {sym} {p}")
                            }
                            Dialect::Postgres => {
                                format!("(fields::jsonb ->> '{name}') {sym} {p}")
                            }
                        }
                    }
                }
            }
        }
    }

    /// ORDER BY clause body (without the keywords); always ends with a stable tiebreak.
    pub fn order(&self, order: &[OrderBy]) -> String {
        let mut parts: Vec<String> = order
            .iter()
            .map(|o| {
                let dir = if o.desc { "DESC" } else { "ASC" };
                let name = safe_ident(&o.field);
                let expr = if is_column(name) {
                    name.to_string()
                } else {
                    match self.dialect {
                        Dialect::Sqlite => format!("json_extract(fields, '$.{name}')"),
                        Dialect::Postgres => format!("(fields::jsonb -> '{name}')"),
                    }
                };
                format!("{expr} {dir}")
            })
            .collect();
        if parts.is_empty() {
            parts.push("updated_at DESC".into());
        }
        parts.push("id ASC".into());
        parts.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::filter::parse;

    #[test]
    fn sqlite_rendering() {
        let mut b = SqlBuilder::new(Dialect::Sqlite, 0);
        let sql = b.filter(&parse("tags:news+views:>10,status:-draft").unwrap());
        assert_eq!(
            sql,
            "((EXISTS (SELECT 1 FROM json_each(_cms_content.fields, '$.tags') WHERE json_each.value = ?) AND json_extract(fields, '$.views') > ?) OR status <> ?)"
        );
        assert_eq!(
            b.binds,
            vec![
                Bind::Text("news".into()),
                Bind::Num(10.0),
                Bind::Text("draft".into())
            ]
        );
    }

    #[test]
    fn postgres_placeholders_continue_numbering() {
        let mut b = SqlBuilder::new(Dialect::Postgres, 2);
        let sql = b.filter(&parse("title:~'50%'+tags:[a,b]").unwrap());
        assert!(sql.contains("ILIKE $3 ESCAPE"), "{sql}");
        assert!(
            sql.contains("to_jsonb($4::text)") && sql.contains("to_jsonb($5::text)"),
            "{sql}"
        );
        assert_eq!(b.binds[0], Bind::Text("%50\\%%".into()));
    }

    #[test]
    fn order_has_tiebreak() {
        let b = SqlBuilder::new(Dialect::Sqlite, 0);
        assert_eq!(b.order(&[]), "updated_at DESC, id ASC");
        let o = crate::core::filter::parse_order("title desc").unwrap();
        assert_eq!(b.order(&o), "json_extract(fields, '$.title') DESC, id ASC");
    }
}
