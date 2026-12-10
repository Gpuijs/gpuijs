use std::collections::HashMap;

type RawVars = HashMap<String, (String, bool)>;

/// A custom property's computed value, with references resolved in the element where it was
/// declared. Values inherited from the parent are already computed, so they are used verbatim.
pub(super) fn custom_value(
    name: &str,
    raw: &RawVars,
    inherited: &HashMap<String, String>,
    registered: &HashMap<String, crate::css::Registered>,
    depth: u8,
) -> Option<String> {
    if depth > 32 {
        return None;
    }
    let text = raw.get(name)?.0.clone();
    substitute_owned(&text, &mut |inner| {
        if raw.contains_key(inner) {
            custom_value(inner, raw, inherited, registered, depth + 1)
        } else {
            inherited
                .get(inner)
                .cloned()
                .or_else(|| registered.get(inner)?.initial.clone())
        }
    }, depth)
}

/// `substitute` with owned values, for resolving custom properties recursively before they inherit.
fn substitute_owned(
    text: &str,
    lookup: &mut dyn FnMut(&str) -> Option<String>,
    depth: u8,
) -> Option<String> {
    if depth > 32 {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("var(") {
        out.push_str(&rest[..start]);
        let body = &rest[start + 4..];
        let end = closing_paren(body)?;
        let inner = &body[..end];
        let (name, fallback) = match top_level_comma(inner) {
            Some(i) => (&inner[..i], Some(&inner[i + 1..])),
            None => (inner, None),
        };
        let value = lookup(name.trim()).or_else(|| fallback.map(str::to_owned))?;
        rest = &body[end + 1..];
        let joins = |c: char| !(c.is_whitespace() || matches!(c, '(' | ')' | ','));
        if out.ends_with(joins) {
            out.push(' ');
        }
        out.push_str(&substitute_owned(value.trim(), lookup, depth + 1)?);
        if rest.starts_with(joins) {
            out.push(' ');
        }
    }
    out.push_str(rest);
    Some(out)
}

/// Inlines `var(--x, fallback)` references; `None` when one is unresolvable (the declaration is invalid).
pub fn substitute<'a>(
    text: &str,
    lookup: &dyn Fn(&str) -> Option<&'a str>,
    depth: u8,
) -> Option<String> {
    if depth > 32 {
        return None; // A reference cycle.
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("var(") {
        out.push_str(&rest[..start]);
        let body = &rest[start + 4..];
        let end = closing_paren(body)?;
        let inner = &body[..end];
        let (name, fallback) = match top_level_comma(inner) {
            Some(i) => (&inner[..i], Some(&inner[i + 1..])),
            None => (inner, None),
        };
        let value = lookup(name.trim()).or(fallback)?;
        rest = &body[end + 1..];
        // Substitution works on tokens, so a value never fuses with its neighbours: minified CSS
        // like `var(--d,.15s)var(--e,ease)` must become `.15s ease`, not `.15sease`.
        let joins = |c: char| !(c.is_whitespace() || matches!(c, '(' | ')' | ','));
        if out.ends_with(joins) {
            out.push(' ');
        }
        out.push_str(&substitute(value.trim(), lookup, depth + 1)?);
        if rest.starts_with(joins) {
            out.push(' ');
        }
    }
    out.push_str(rest);
    Some(out)
}

fn closing_paren(s: &str) -> Option<usize> {
    let mut depth = 1;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn top_level_comma(s: &str) -> Option<usize> {
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}
