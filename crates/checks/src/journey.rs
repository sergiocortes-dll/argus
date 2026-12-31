use std::path::Path;

use anyhow::{Context, Result, bail};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Open(String),
    Click(String),
    Fill(String, String),
    Choose(String, String),
    Type(String),
    Press(String),
    Expect(String),
    ExpectNot(String),
    ExpectAt(String, String),
    Size(u32, u32),
    Shot(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub number: usize,
    pub text: String,
    pub step: Step,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Journey {
    pub name: String,
    pub lines: Vec<Line>,
    pub allow_errors: bool,
}

pub const EXTENSION: &str = "journey";

pub fn load(path: &Path) -> Result<Journey> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let text = std::fs::read_to_string(path)?;
    parse(&name, &text)
}

pub fn parse(name: &str, text: &str) -> Result<Journey> {
    let mut journey = Journey {
        name: name.to_string(),
        lines: Vec::new(),
        allow_errors: false,
    };
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "allow-errors" {
            journey.allow_errors = true;
            continue;
        }
        journey.lines.push(Line {
            number: index + 1,
            text: line.to_string(),
            step: step(line).with_context(|| format!("{name}, line {}: {line}", index + 1))?,
        });
    }
    if !matches!(journey.lines.first(), Some(line) if matches!(line.step, Step::Open(_) | Step::Size(..)))
    {
        bail!("{name}: a journey starts with open <path>");
    }
    let checks = |step: &Step| {
        matches!(
            step,
            Step::Expect(_) | Step::ExpectNot(_) | Step::ExpectAt(..)
        )
    };
    if !journey.lines.iter().any(|line| checks(&line.step)) {
        bail!("{name}: a journey needs at least one expect");
    }
    Ok(journey)
}

fn step(line: &str) -> Result<Step> {
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    let rest = rest.trim();
    if rest.is_empty() {
        bail!("{command} needs something after it");
    }
    let pair = || {
        let (target, value) = rest
            .split_once(" =")
            .context("write it as <field> = <value>")?;
        Ok::<_, anyhow::Error>((target.trim().to_string(), value.trim().to_string()))
    };
    let text = rest.to_string();
    Ok(match command {
        "open" if rest.starts_with('/') && !rest.starts_with("//") => Step::Open(text),
        "open" => bail!("open takes a path of the app, such as /"),
        "click" => Step::Click(text),
        "fill" => pair().map(|(field, value)| Step::Fill(field, value))?,
        "choose" => pair().map(|(field, value)| Step::Choose(field, value))?,
        "type" => Step::Type(text),
        "press" => {
            crate::browser::key(rest)?;
            Step::Press(text)
        }
        "expect" => Step::Expect(text),
        "expect-not" => Step::ExpectNot(text),
        "expect-at" => pair().map(|(target, value)| Step::ExpectAt(target, value))?,
        "size" => {
            let (width, height) = rest.split_once(' ').context("size <width> <height>")?;
            Step::Size(width.trim().parse()?, height.trim().parse()?)
        }
        "shot"
            if rest
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')) =>
        {
            Step::Shot(text)
        }
        "shot" => bail!("a shot name uses letters, numbers, '-' and '_'"),
        other => bail!(
            "unknown step {other:?}; steps: open, click, fill, choose, type, press, expect, expect-not, expect-at, size, shot, allow-errors"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journeys_are_read_line_by_line() {
        let text = "# adds\nopen /sum/\nfill First number = 2\nfill Note =\nclick Add\nexpect-at css:#a = b=c\nallow-errors\n";
        let journey = parse("sum", text).unwrap();
        let steps: Vec<Step> = journey.lines.iter().map(|l| l.step.clone()).collect();
        assert_eq!(
            steps,
            [
                Step::Open("/sum/".into()),
                Step::Fill("First number".into(), "2".into()),
                Step::Fill("Note".into(), String::new()),
                Step::Click("Add".into()),
                Step::ExpectAt("css:#a".into(), "b=c".into()),
            ]
        );
        assert_eq!(journey.lines[1].number, 3);
        assert!(journey.allow_errors);
    }

    #[test]
    fn mistakes_are_explained() {
        for (text, expected) in [
            ("click Add", "starts with open"),
            ("open /", "at least one expect"),
            ("open https://example.com", "a path of the app"),
            ("open //example.com", "a path of the app"),
            ("open /\nfill a b", "<field> = <value>"),
            ("open /\npress Foo", "unknown key"),
            ("open /\nshot ../a", "a shot name"),
            ("open /\njump", "needs something"),
            ("open /\njump up", "unknown step"),
        ] {
            let error = format!("{:#}", parse("t", text).unwrap_err());
            assert!(error.contains(expected), "{text}: {error}");
        }
    }
}
