// The copy deck (copy.toml) turned into code: Rust for `fleetlayer_protocol::copy` (build.rs includes this file),
// Swift and Kotlin for the phone apps (the `copy` tests write and check them). Only std and toml, so build.rs can use
// it.

/// One string of the deck: its key, its text, and the placeholders it names, in order of first use.
pub struct Entry {
    pub key: String,
    pub text: String,
    pub params: Vec<String>,
}

/// A table of the deck: its strings, then its tables, each in key order.
#[derive(Default)]
pub struct Table {
    pub entries: Vec<Entry>,
    pub tables: Vec<(String, Table)>,
}

/// Names no surface can take as an identifier: Rust's, Swift's and Kotlin's keywords that are snake_case words.
const RESERVED: &[&str] = &[
    "as", "break", "case", "class", "continue", "default", "do", "else", "enum", "extension", "false", "fn", "for",
    "fun", "func", "if", "impl", "import", "in", "init", "is", "let", "loop", "match", "mod", "move", "mut", "null",
    "object", "operator", "protocol", "pub", "ref", "repeat", "return", "self", "static", "struct", "super", "switch",
    "throw", "trait", "true", "try", "type", "typealias", "use", "val", "var", "when", "where", "while",
];

fn snake(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && !s.ends_with('_')
        && !s.contains("__")
}

fn ident(s: &str, what: &str) -> Result<(), String> {
    if !snake(s) {
        return Err(format!("{what} {s:?} isn't snake_case"));
    }
    if RESERVED.contains(&s) {
        return Err(format!("{what} {s:?} is a keyword on one of the surfaces"));
    }
    Ok(())
}

/// The text's pieces: literal text and `{placeholder}`s.
pub enum Piece<'a> {
    Text(&'a str),
    Slot(&'a str),
}

pub fn pieces(text: &str) -> Result<Vec<Piece<'_>>, String> {
    let mut out = vec![];
    let mut rest = text;
    while let Some(open) = rest.find(['{', '}']) {
        if rest[open..].starts_with('}') {
            return Err(format!("{text:?}: a }} with no {{"));
        }
        let close = rest[open..].find('}').ok_or(format!("{text:?}: a {{ with no }}"))? + open;
        let name = &rest[open + 1..close];
        ident(name, "placeholder")?;
        if open > 0 {
            out.push(Piece::Text(&rest[..open]));
        }
        out.push(Piece::Slot(name));
        rest = &rest[close + 1..];
    }
    if !rest.is_empty() {
        out.push(Piece::Text(rest));
    }
    Ok(out)
}

pub fn parse(text: &str) -> Result<Table, String> {
    let table: toml::Table = text.parse().map_err(|e| format!("{e}"))?;
    walk(&table, "")
}

fn walk(t: &toml::Table, path: &str) -> Result<Table, String> {
    let mut out = Table::default();
    for (k, v) in t {
        let here = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
        ident(k, "key")?;
        match v {
            toml::Value::String(s) => {
                if s.trim() != s || s.is_empty() {
                    return Err(format!("{here}: empty, or space at either end"));
                }
                let mut params: Vec<String> = vec![];
                for p in pieces(s).map_err(|e| format!("{here}: {e}"))? {
                    if let Piece::Slot(n) = p
                        && !params.iter().any(|x| x == n)
                    {
                        params.push(n.to_string());
                    }
                }
                out.entries.push(Entry { key: k.clone(), text: s.clone(), params });
            }
            toml::Value::Table(sub) => {
                if path.is_empty() && out.entries.iter().any(|e| e.key == *k) {
                    return Err(format!("{here}: a string and a table share the name"));
                }
                out.tables.push((k.clone(), walk(sub, &here)?));
            }
            _ => return Err(format!("{here}: every value is a string or a table")),
        }
    }
    if out.entries.iter().any(|e| out.tables.iter().any(|(n, _)| *n == e.key)) {
        return Err(format!("{path}: a string and a table share a name"));
    }
    Ok(out)
}

fn camel(s: &str, upper: bool) -> String {
    let mut out = String::new();
    for (i, w) in s.split('_').enumerate() {
        let mut c = w.chars();
        if let Some(f) = c.next() {
            if i > 0 || upper {
                out.extend(f.to_uppercase());
            } else {
                out.push(f);
            }
            out.push_str(c.as_str());
        }
    }
    out
}

const HEADER: &str = "Generated from crates/fleetlayer-protocol/copy.toml, Fleetlayer's copy deck. Don't edit: change \
                      the deck, then run scripts/on-dev copy.";

fn quoted(s: &str, extra: &[char]) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c == '\\' || c == '"' || extra.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

pub fn rust(t: &Table) -> String {
    let mut o = format!("// {HEADER}\n");
    rust_table(t, &mut o, 0);
    o
}

fn rust_table(t: &Table, o: &mut String, depth: usize) {
    let pad = "    ".repeat(depth);
    for e in &t.entries {
        o.push_str(&format!("{pad}#[doc = \"{}\"]\n", quoted(&e.text, &[])));
        o.push_str(&format!("{pad}pub const {}: &str = \"{}\";\n", e.key.to_uppercase(), quoted(&e.text, &[])));
        if !e.params.is_empty() {
            let args = e.params.iter().map(|p| format!("{p}: &str")).collect::<Vec<_>>().join(", ");
            let pairs = e.params.iter().map(|p| format!("(\"{p}\", {p})")).collect::<Vec<_>>().join(", ");
            o.push_str(&format!("{pad}#[doc = \"{}\"]\n", quoted(&e.text, &[])));
            o.push_str(&format!(
                "{pad}pub fn {}({args}) -> String {{\n{pad}    crate::copy::fill({}, &[{pairs}])\n{pad}}}\n",
                e.key,
                e.key.to_uppercase()
            ));
        }
    }
    for (name, sub) in &t.tables {
        o.push_str(&format!("{pad}pub mod {name} {{\n"));
        rust_table(sub, o, depth + 1);
        o.push_str(&format!("{pad}}}\n"));
    }
}

pub fn swift(t: &Table) -> String {
    let mut o = format!("// {HEADER}\n\n// swiftlint:disable all\npublic enum Copy {{\n");
    swift_table(t, &mut o, 1);
    o.push_str("}\n");
    o
}

fn swift_table(t: &Table, o: &mut String, depth: usize) {
    let pad = "    ".repeat(depth);
    for e in &t.entries {
        let name = camel(&e.key, false);
        if e.params.is_empty() {
            o.push_str(&format!("{pad}public static let {name} = \"{}\"\n", quoted(&e.text, &[])));
        } else {
            let args = e.params.iter().map(|p| format!("{}: String", camel(p, false))).collect::<Vec<_>>().join(", ");
            let body: String = pieces(&e.text)
                .unwrap_or_default()
                .iter()
                .map(|p| match p {
                    Piece::Text(s) => quoted(s, &[]),
                    Piece::Slot(n) => format!("\\({})", camel(n, false)),
                })
                .collect();
            o.push_str(&format!("{pad}public static func {name}({args}) -> String {{ \"{body}\" }}\n"));
        }
    }
    for (name, sub) in &t.tables {
        o.push_str(&format!("{pad}public enum {} {{\n", camel(name, true)));
        swift_table(sub, o, depth + 1);
        o.push_str(&format!("{pad}}}\n"));
    }
}

pub fn kotlin(t: &Table) -> String {
    let mut o = format!("// {HEADER}\n\npackage ai.fleetlayer.mobile.core\n\nobject Copy {{\n");
    kotlin_table(t, &mut o, 1);
    o.push_str("}\n");
    o
}

fn kotlin_table(t: &Table, o: &mut String, depth: usize) {
    let pad = "    ".repeat(depth);
    for e in &t.entries {
        let name = camel(&e.key, false);
        if e.params.is_empty() {
            o.push_str(&format!("{pad}const val {name}: String = \"{}\"\n", quoted(&e.text, &['$'])));
        } else {
            let args = e.params.iter().map(|p| format!("{}: String", camel(p, false))).collect::<Vec<_>>().join(", ");
            let body: String = pieces(&e.text)
                .unwrap_or_default()
                .iter()
                .map(|p| match p {
                    Piece::Text(s) => quoted(s, &['$']),
                    Piece::Slot(n) => format!("${{{}}}", camel(n, false)),
                })
                .collect();
            o.push_str(&format!("{pad}fun {name}({args}): String = \"{body}\"\n"));
        }
    }
    for (name, sub) in &t.tables {
        o.push_str(&format!("{pad}object {} {{\n", camel(name, true)));
        kotlin_table(sub, o, depth + 1);
        o.push_str(&format!("{pad}}}\n"));
    }
}
