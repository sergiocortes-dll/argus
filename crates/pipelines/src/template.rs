use std::collections::BTreeMap;

use anyhow::{Result, bail};

pub fn render(text: &str, vars: &BTreeMap<String, String>) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open].replace("}}", "}"));
        let after = &rest[open + 1..];
        if let Some(escaped) = after.strip_prefix('{') {
            out.push('{');
            rest = escaped;
            continue;
        }
        let Some(close) = after.find('}') else {
            bail!("unclosed {{ in {text:?}");
        };
        let name = after[..close].trim();
        let optional = name.ends_with('?');
        let key = name.trim_end_matches('?');
        match vars.get(key) {
            Some(value) => out.push_str(value),
            None if optional => {}
            None => bail!("unknown variable {{{key}}}"),
        }
        rest = &after[close + 1..];
    }
    out.push_str(&rest.replace("}}", "}"));
    Ok(out)
}

pub(crate) fn names(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        if let Some(escaped) = after.strip_prefix('{') {
            rest = escaped;
            continue;
        }
        let Some(close) = after.find('}') else { break };
        let name = after[..close].trim();
        if !name.ends_with('?') {
            found.push(name.to_string());
        }
        rest = &after[close + 1..];
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variables_escapes_and_optionals() {
        let vars = BTreeMap::from([("task".to_string(), "TSK-1".to_string())]);
        assert_eq!(
            render("work on {task} {{literal}} {notes?}.", &vars).unwrap(),
            "work on TSK-1 {literal} ."
        );
        assert!(
            render("{missing}", &vars)
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
        assert_eq!(names("{a} {{b}} {c?} {d}"), ["a", "d"]);
    }
}
