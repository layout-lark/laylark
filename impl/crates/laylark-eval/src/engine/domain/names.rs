use super::*;
fn matches(pattern: &str, mut name: &str) -> bool {
    let Some((start, end)) = pattern.split_once('*') else { return pattern == name };
    let Some(tail) = name.strip_prefix(start) else { return false };
    name = tail;
    let mut words = end.split('*');
    let last = words.next_back().unwrap_or_default();
    for word in words {
        let Some((_, tail)) = name.split_once(word) else { return false };
        name = tail
    }
    name.ends_with(last)
}
pub(crate) fn fill(mut pattern: &str, name: &str) -> Result<String> {
    let mut out = String::new();
    while let Some(c) = pattern.chars().next() {
        if let Some(rest) = pattern.strip_prefix("{name}") {
            out.push_str(name);
            pattern = rest;
            continue;
        }
        pattern = &pattern[c.len_utf8()..];
        if matches!(c, '{' | '}') {
            pattern = pattern
                .strip_prefix(c)
                .ok_or_else(|| error(codes::E11_5, "invalid GDS name template"))?
        }
        out.push(c)
    }
    Ok(out)
}
pub(super) fn apply(rules: &[crate::GdsName], name: String) -> Result<String> {
    let rule = rules
        .iter()
        .find(|p| !p.pattern.contains('*') && p.pattern == name)
        .or_else(|| rules.iter().find(|p| p.pattern.contains('*') && matches(&p.pattern, &name)));
    match rule {
        None => Ok(name),
        Some(rule) => fill(&rule.template, &name),
    }
}
