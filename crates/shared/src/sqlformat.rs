//! SQL 格式化：子句分行、關鍵字大寫；字串、識別字與註解原樣保留

enum Tok {
    Word(String),
    /// 字串、加引號的識別字、數字、參數等原樣輸出的片段
    Raw(String),
    Comment(String, bool),
    Punct(String),
}

const KEYWORDS: &[&str] = &[
    "ADD",
    "ALL",
    "ALTER",
    "AND",
    "ANY",
    "AS",
    "ASC",
    "BEGIN",
    "BETWEEN",
    "BY",
    "CASCADE",
    "CASE",
    "CAST",
    "CHECK",
    "COLUMN",
    "COMMIT",
    "CONFLICT",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "CURRENT_DATE",
    "CURRENT_TIMESTAMP",
    "DEFAULT",
    "DELETE",
    "DESC",
    "DISTINCT",
    "DO",
    "DROP",
    "ELSE",
    "END",
    "EXCEPT",
    "EXISTS",
    "EXPLAIN",
    "FALSE",
    "FETCH",
    "FILTER",
    "FIRST",
    "FOR",
    "FOREIGN",
    "FROM",
    "FULL",
    "FUNCTION",
    "GRANT",
    "GROUP",
    "HAVING",
    "ILIKE",
    "IN",
    "INDEX",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "JOIN",
    "KEY",
    "LAST",
    "LATERAL",
    "LEFT",
    "LIKE",
    "LIMIT",
    "NATURAL",
    "NOT",
    "NOTHING",
    "NULL",
    "NULLS",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OUTER",
    "OVER",
    "PARTITION",
    "PRIMARY",
    "RECURSIVE",
    "REFERENCES",
    "RETURNING",
    "REVOKE",
    "RIGHT",
    "ROLLBACK",
    "ROWS",
    "SCHEMA",
    "SELECT",
    "SET",
    "TABLE",
    "THEN",
    "TO",
    "TRUE",
    "TRUNCATE",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "VIEW",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

/// 另起一行的子句開頭
const CLAUSES: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "GROUP",
    "ORDER",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "UNION",
    "EXCEPT",
    "INTERSECT",
    "VALUES",
    "SET",
    "RETURNING",
    "INSERT",
    "UPDATE",
    "DELETE",
    "WINDOW",
    "FETCH",
];
const JOIN_PREFIXES: &[&str] = &["LEFT", "RIGHT", "FULL", "INNER", "CROSS", "NATURAL"];
/// 後面接逐行列出的清單
const LIST_CLAUSES: &[&str] = &["SELECT", "SET", "GROUP", "ORDER", "RETURNING"];

fn tokenize(sql: &str) -> Vec<Tok> {
    let chars: Vec<char> = sql.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    let take = |from: usize, to: usize| chars[from..to].iter().collect::<String>();
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let start = i;
        if c.is_whitespace() {
            i += 1;
        } else if c == '-' && next == Some('-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            tokens.push(Tok::Comment(take(start, i), true));
        } else if c == '/' && next == Some('*') {
            let mut depth = 0;
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            tokens.push(Tok::Comment(take(start, i), false));
        } else if c == '\'' || ((c == 'E' || c == 'e') && next == Some('\'')) {
            let backslash = c != '\'';
            i += if backslash { 2 } else { 1 };
            while i < chars.len() {
                if backslash && chars[i] == '\\' {
                    i += 2;
                } else if chars[i] == '\'' {
                    i += 1;
                    if chars.get(i) == Some(&'\'') {
                        i += 1;
                    } else {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            tokens.push(Tok::Raw(take(start, i.min(chars.len()))));
        } else if c == '"' {
            i += 1;
            while i < chars.len() {
                if chars[i] == '"' {
                    i += 1;
                    if chars.get(i) == Some(&'"') {
                        i += 1;
                    } else {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            tokens.push(Tok::Raw(take(start, i.min(chars.len()))));
        } else if c == '$' && next.is_some_and(|n| n == '$' || n.is_alphabetic() || n == '_') {
            let mut j = i + 1;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            if chars.get(j) == Some(&'$') {
                let tag = take(i, j + 1);
                let rest = take(j + 1, chars.len());
                let end =
                    rest.find(&tag).map_or(chars.len(), |p| j + 1 + rest[..p].chars().count() + tag.chars().count());
                tokens.push(Tok::Raw(take(start, end)));
                i = end;
            } else {
                tokens.push(Tok::Raw(take(i, j)));
                i = j;
            }
        } else if c.is_alphabetic() || c == '_' {
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
            }
            tokens.push(Tok::Word(take(start, i)));
        } else if c.is_ascii_digit() || (c == '$' && next.is_some_and(|n| n.is_ascii_digit())) {
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_') {
                i += 1;
            }
            tokens.push(Tok::Raw(take(start, i)));
        } else if "(),;.[]".contains(c) {
            i += 1;
            tokens.push(Tok::Punct(c.to_string()));
        } else {
            while i < chars.len() && "+-*/<>=~!@#%^&|`?:".contains(chars[i]) {
                if chars[i] == '-' && chars.get(i + 1) == Some(&'-') && i > start {
                    break;
                }
                i += 1;
            }
            if i == start {
                i += 1;
            }
            tokens.push(Tok::Punct(take(start, i)));
        }
    }
    tokens
}

struct Level {
    base: usize,
    subquery: bool,
    list: bool,
    clause: String,
}

struct Out {
    text: String,
    fresh_line: bool,
}

impl Out {
    fn newline(&mut self, depth: usize) {
        let trimmed = self.text.trim_end_matches(' ').len();
        self.text.truncate(trimmed);
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.text.push('\n');
        }
        if !self.text.is_empty() {
            self.text.push_str(&"    ".repeat(depth));
        }
        self.fresh_line = true;
    }

    fn push(&mut self, piece: &str, space: bool) {
        if space && !self.fresh_line && !self.text.is_empty() {
            self.text.push(' ');
        }
        self.text.push_str(piece);
        self.fresh_line = false;
    }
}

/// 格式化整段 SQL
pub fn format(sql: &str) -> String {
    let tokens = tokenize(sql);
    let mut out = Out { text: String::new(), fresh_line: true };
    let mut levels = vec![Level { base: 0, subquery: true, list: false, clause: String::new() }];
    let mut prev = String::new();
    let mut prev_is_name = false;

    let upper = |tok: &Tok| match tok {
        Tok::Word(w) => w.to_ascii_uppercase(),
        _ => String::new(),
    };
    for (index, tok) in tokens.iter().enumerate() {
        let level = levels.last_mut().expect("至少一層");
        let no_space_after = matches!(prev.as_str(), "(" | "." | "::" | "[");
        match tok {
            Tok::Comment(text, line) => {
                out.push(text, true);
                if *line {
                    out.newline(level.base + usize::from(level.list));
                }
                continue;
            }
            Tok::Word(word) => {
                let up = word.to_ascii_uppercase();
                let keyword = KEYWORDS.contains(&up.as_str());
                let shown = if keyword { up.clone() } else { word.clone() };
                let after_dot = prev == ".";
                let starts_clause = !after_dot
                    && level.subquery
                    && (CLAUSES.contains(&up.as_str())
                        || JOIN_PREFIXES.contains(&up.as_str())
                        || (up == "JOIN" && !JOIN_PREFIXES.contains(&prev.as_str()) && prev != "OUTER"))
                    && !(up == "SET" && prev == "UPDATE")
                    && !(up == "UPDATE" && matches!(prev.as_str(), "DO" | "FOR"));
                let set_after_update = up == "SET" && prev != "UPDATE" && level.clause == "UPDATE";
                if starts_clause || set_after_update {
                    level.list = false;
                    out.newline(level.base);
                    level.clause = up.clone();
                } else if keyword
                    && matches!(up.as_str(), "AND" | "OR")
                    && level.subquery
                    && matches!(level.clause.as_str(), "WHERE" | "HAVING" | "ON" | "JOIN")
                {
                    out.newline(level.base + 1);
                } else if up == "ON" && level.subquery && level.clause.ends_with("JOIN") {
                    level.clause = "ON".into();
                }
                if JOIN_PREFIXES.contains(&up.as_str()) || up == "JOIN" {
                    level.clause = "JOIN".into();
                }
                out.push(&shown, !no_space_after);
                if LIST_CLAUSES.contains(&up.as_str()) && level.subquery {
                    let next = tokens.get(index + 1).map(upper).unwrap_or_default();
                    // ORDER BY 與 GROUP BY 等到 BY 之後才換行；DISTINCT 留在同一行
                    if up != "GROUP" && up != "ORDER" && next != "DISTINCT" {
                        level.list = true;
                        out.newline(level.base + 1);
                    }
                }
                if (up == "BY" && matches!(level.clause.as_str(), "GROUP" | "ORDER"))
                    || (up == "DISTINCT" && level.clause == "SELECT")
                {
                    level.list = true;
                    out.newline(level.base + 1);
                }
                prev_is_name = !keyword;
                prev = up;
            }
            Tok::Raw(text) => {
                out.push(text, !no_space_after);
                prev_is_name = text.starts_with('"');
                prev = text.clone();
            }
            Tok::Punct(p) => {
                match p.as_str() {
                    "(" => {
                        let call = prev_is_name;
                        out.push("(", !call && !no_space_after);
                        let next = tokens.get(index + 1).map(upper).unwrap_or_default();
                        let subquery = matches!(next.as_str(), "SELECT" | "WITH" | "VALUES");
                        let base = if subquery { level.base + 1 + usize::from(level.list) } else { level.base };
                        levels.push(Level { base, subquery, list: false, clause: String::new() });
                    }
                    ")" => {
                        let closed = levels.pop();
                        if levels.is_empty() {
                            levels.push(Level { base: 0, subquery: true, list: false, clause: String::new() });
                        }
                        if closed.is_some_and(|l| l.subquery) {
                            let outer = levels.last().expect("至少一層");
                            out.newline(outer.base + usize::from(outer.list));
                        }
                        out.push(")", false);
                    }
                    "," => {
                        out.push(",", false);
                        if level.list && level.subquery {
                            out.newline(level.base + 1);
                        }
                    }
                    ";" => {
                        out.push(";", false);
                        levels.truncate(1);
                        levels[0] = Level { base: 0, subquery: true, list: false, clause: String::new() };
                        out.text.push_str("\n\n");
                        out.fresh_line = true;
                    }
                    "." | "::" | "[" | "]" => out.push(p, false),
                    _ => out.push(p, !no_space_after),
                }
                prev_is_name = p == ")" || p == "]";
                prev = p.clone();
            }
        }
    }
    let mut text = out.text.trim_end().to_owned();
    text.push('\n');
    text
}
