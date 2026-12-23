//! Splice one field of a bounded, already decoded block mapping. Never
//! serialize the rest of the document. The caller verifies all typed values.
use crate::{
    Result,
    document::{Document, Row, inert},
};
use obsidian_markdown::Structure;
use serde_json::Value;
use std::collections::BTreeSet;

const COMPLEX: &str = "Unsupported YAML layout. Use a simple top-level mapping";

fn simple(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '/'))
        && !matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n"
        )
}

fn quoted(s: &str, style: &str) -> String {
    if style.starts_with('\'') && !s.contains(['\t', '\n']) {
        format!("'{}'", s.replace('\'', "''"))
    } else if !style.starts_with('"') && simple(s) {
        s.to_owned()
    } else {
        Value::String(s.into()).to_string()
    }
}
fn render(value: &Value, style: &str) -> String {
    match value {
        Value::String(s) => quoted(s, style),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(|v| render(v, ""))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(entries) => format!(
            "{{ {} }}",
            entries
                .iter()
                .map(|(k, v)| format!("{}: {}", Value::String(k.clone()), render(v, "")))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => value.to_string(),
    }
}

// Only accept complete keys and single-line quotes. A colon in a quoted key
// or a hash in a string is data, not a delimiter.
fn delimiter(s: &str, key: bool) -> Result<Option<usize>> {
    let mut chars = s.char_indices().peekable();
    let mut quote = None;
    let mut previous = ' ';
    while let Some((i, c)) = chars.next() {
        match quote {
            Some('"') if c == '\\' => {
                chars.next();
            }
            Some('\'') if c == '\'' && chars.peek().is_some_and(|&(_, next)| next == '\'') => {
                chars.next();
            }
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if matches!(c, '\'' | '"')
                && (previous.is_whitespace() || matches!(previous, '[' | ',' | '{' | ':')) =>
            {
                quote = Some(c)
            }
            None if key
                && c == ':'
                && chars.peek().is_none_or(|(_, next)| next.is_whitespace()) =>
            {
                return Ok(Some(i));
            }
            None if c == '#' && previous.is_whitespace() => return Ok(Some(i)),
            _ => {}
        }
        previous = c;
    }
    if quote.is_some() {
        return Err(COMPLEX);
    }
    Ok(None)
}

fn comment(s: &str) -> Result<(&str, &str)> {
    let end = delimiter(s, false)?.unwrap_or(s.len());
    let content = s[..end].trim_end();
    Ok((content, &s[content.len()..]))
}

struct Field {
    start: usize,
    end: usize,
    colon: usize,
}

fn locate(rows: &[Row], note: &Structure, key: &str) -> Result<Option<Field>> {
    let mut seen = BTreeSet::new();
    let mut found: Option<Field> = None;
    for (i, row) in rows.iter().enumerate() {
        let s = row.text.as_str();
        if s.is_empty() || s.starts_with([' ', '\t', '#']) || s.starts_with("- ") || s == "-" {
            continue;
        }
        let colon = delimiter(s, true)?
            .filter(|i| s.as_bytes()[*i] == b':')
            .ok_or(COMPLEX)?;
        let raw = s[..colon].trim_end();
        let name = if raw.starts_with(['\'', '"']) {
            yaml_serde::from_str::<String>(raw).map_err(|_| COMPLEX)?
        } else {
            raw.to_owned()
        };
        if !note.frontmatter.properties.contains_key(&name) || !seen.insert(name.clone()) {
            return Err(COMPLEX);
        }
        if let Some(f) = &mut found
            && f.end == rows.len()
        {
            f.end = i
        }
        if name == key {
            found = Some(Field {
                start: i,
                end: rows.len(),
                colon,
            })
        }
    }
    if seen.len() != note.frontmatter.properties.len() {
        return Err(COMPLEX);
    }
    Ok(found)
}

fn standalone(s: &str) -> bool {
    s.trim().is_empty() || s.trim_start().starts_with('#')
}

fn retain_comment(s: &str, out: &mut Vec<String>) -> Result<()> {
    if standalone(s) {
        out.push(s.into());
        return Ok(());
    }
    let (value, tail) = comment(s)?;
    inert(value)?;
    if !tail.trim().is_empty() {
        out.push(format!(
            "{}{}",
            &s[..s.len() - s.trim_start().len()],
            tail.trim_start()
        ))
    }
    Ok(())
}

fn line(prefix: &str, value: &str, tail: &str) -> String {
    let gap = if value.is_empty() || prefix.ends_with([' ', '\t']) {
        ""
    } else {
        " "
    };
    format!("{prefix}{gap}{value}{tail}")
}

// Preserve block sequence indentation, item spelling and attached comments
// for additions and removals. Complex items use the guarded fallback below.
fn sequence(rows: &[Row], old: &[Value], new: &[Value]) -> Result<Option<Vec<String>>> {
    let data: Vec<_> = rows.iter().filter(|r| !standalone(&r.text)).collect();
    if old.len() != data.len()
        || data.is_empty()
        || data.iter().any(|r| !r.text.trim_start().starts_with("- "))
    {
        return Ok(None);
    }
    let mut out = Vec::new();
    let mut i = 0;
    let mut j = 0;
    let mut prefix = "";
    for row in rows {
        let s = &row.text;
        if standalone(s) {
            out.push(s.clone());
            continue;
        }
        let raw = s
            .trim_start()
            .strip_prefix("- ")
            .ok_or(COMPLEX)?
            .trim_start();
        prefix = &s[..s.len() - raw.len()];
        let (token, suffix) = comment(raw)?;
        inert(token)?;
        if new.get(j) == Some(&old[i]) {
            out.push(s.clone());
            j += 1;
        } else if new.len() == old.len() {
            out.push(format!("{prefix}{}{suffix}", render(&new[j], token)));
            j += 1;
        } else {
            retain_comment(s, &mut out)?;
        }
        i += 1;
    }
    for item in &new[j..] {
        out.push(format!("{prefix}{}", render(item, "")))
    }
    Ok(Some(out))
}

// Preserve the spelling of surviving scalars, including numeric-looking
// strings and dates. Fall back to typed rendering for complex collections.
fn flow(old: &Value, new: &Value, style: &str) -> Option<String> {
    let (old, new) = (old.as_array()?, new.as_array()?);
    let body = style.strip_prefix('[')?.strip_suffix(']')?;
    let tokens: Vec<_> = body.split(',').map(str::trim).collect();
    if tokens.len() != old.len()
        || old.iter().any(|v| v.is_object() || v.is_array())
        || tokens
            .iter()
            .any(|s| s.is_empty() || s.starts_with(['*', '&', '!']))
    {
        return None;
    }
    let mut next = 0;
    let mut parts = Vec::new();
    for v in new {
        if let Some(delta) = old[next..].iter().position(|prior| prior == v) {
            next += delta;
            parts.push(tokens[next].to_owned());
            next += 1;
        } else {
            parts.push(render(v, ""))
        }
    }
    let join = if old.len() > 1 && !body.contains(", ") {
        ","
    } else {
        ", "
    };
    Some(format!("[{}]", parts.join(join)))
}

fn replace(rows: &[Row], colon: usize, old: &Value, next: Option<&Value>) -> Result<Vec<String>> {
    let head = &rows[0].text;
    let rest = &head[colon + 1..];
    let (content, tail) = comment(rest)?;
    let style = content.trim_start();
    let prefix = &head[..colon + 1 + content.len() - style.len()];
    let scalar = style.starts_with(['|', '>']);
    if !scalar {
        inert(style)?;
    }
    let mut body = &rows[1..];
    if scalar {
        // Hash-prefixed lines in a literal or folded value belong to the
        // value itself. Never retain deleted content as a YAML comment.
        let end = body
            .iter()
            .position(|r| !r.text.trim().is_empty() && !r.text.starts_with(' '))
            .unwrap_or(body.len());
        for row in &body[..end] {
            inert(&row.text)?;
        }
        body = &body[end..];
    }
    let mut out = Vec::new();
    if let Some(value) = next {
        if style.is_empty()
            && let (Some(a), Some(b)) = (old.as_array(), value.as_array())
            && let Some(items) = sequence(body, a, b)?
        {
            out.push(if b.is_empty() {
                line(prefix, "[]", tail)
            } else {
                head.clone()
            });
            out.extend(items);
            return Ok(out);
        }
        let rendered = flow(old, value, style).unwrap_or_else(|| render(value, style));
        out.push(line(prefix, &rendered, tail));
    } else if !tail.trim().is_empty() {
        out.push(tail.trim_start().into())
    }
    for row in body {
        retain_comment(&row.text, &mut out)?
    }
    Ok(out)
}

pub(super) fn write(
    doc: &mut Document,
    note: &Structure,
    key: &str,
    dest: &str,
    next: Option<&Value>,
) -> Result<()> {
    let has_yaml = note.body_start > 3;
    let new_field = || -> Result<String> {
        Ok(format!(
            "{}: {}",
            quoted(dest, ""),
            render(next.ok_or(COMPLEX)?, "")
        ))
    };
    let (range, lines) = if !has_yaml {
        if doc.rows.first().is_some_and(|r| r.text.trim_end() == "---") {
            return Err("Unclosed YAML delimiter");
        }
        (0..0, vec!["---".into(), new_field()?, "---".into()])
    } else {
        let close = note
            .line_at(note.body_start - 1)
            .checked_sub(1)
            .ok_or(COMPLEX)?;
        let rows = doc.rows.get(1..close).ok_or(COMPLEX)?;
        if let Some(f) = locate(rows, note, key)? {
            let old = &note.frontmatter.properties[key];
            let start = f.start + 1;
            if key != dest {
                let head = &mut doc.rows[start].text;
                let k = head[..f.colon].trim_end();
                head.replace_range(..k.len(), &quoted(dest, k));
                return Ok(());
            }
            let lines = replace(&rows[f.start..f.end], f.colon, old, next)?;
            (start..f.end + 1, lines)
        } else {
            (close..close, vec![new_field()?])
        }
    };
    let rows = lines
        .into_iter()
        .map(|s| doc.allocate(s))
        .collect::<Vec<_>>();
    doc.rows.splice(range, rows);
    Ok(())
}
