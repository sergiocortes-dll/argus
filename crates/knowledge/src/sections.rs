#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Spec,
    Plan,
    Tasks,
    Decisions,
}

const NAMES: [(&str, Section); 4] = [
    ("spec", Section::Spec),
    ("plan", Section::Plan),
    ("tasks", Section::Tasks),
    ("decisions", Section::Decisions),
];

// The documents of an agent's reply. What comes before the first one belongs to none.
pub(crate) fn split(reply: &str) -> Vec<(Section, String)> {
    let mut found: Vec<(Section, String)> = Vec::new();
    let mut open = false;
    let mut fence = false;
    for line in reply.lines() {
        if line.trim_start().starts_with("```") {
            fence = !fence;
        }
        let title = line.strip_prefix("# ").filter(|_| !fence);
        if let Some(title) = title {
            let title = title.trim().trim_end_matches(':').to_lowercase();
            let section = NAMES.iter().find(|(name, _)| *name == title);
            open = section.is_some();
            if let Some((_, section)) = section {
                found.push((*section, String::new()));
            }
            continue;
        }
        if line.trim() == "<pull-request>" && !fence {
            open = false;
        }
        if open && let Some((_, text)) = found.last_mut() {
            text.push_str(line);
            text.push('\n');
        }
    }
    for (_, text) in &mut found {
        *text = text.trim().to_string();
    }
    found.retain(|(_, text)| !text.is_empty());
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_becomes_its_documents() {
        let reply = "Hello\n# Spec\nAdd it.\n## Requirements\n- FR-001: x\n```\n# Plan\n```\n# Plan:\nDo it.\n# Other\nlost\n# TASKS\n- [x] T001\n\n<pull-request>\nTitle: x\n</pull-request>";
        assert_eq!(
            split(reply),
            [
                (
                    Section::Spec,
                    "Add it.\n## Requirements\n- FR-001: x\n```\n# Plan\n```".into()
                ),
                (Section::Plan, "Do it.".into()),
                (Section::Tasks, "- [x] T001".into()),
            ]
        );
        assert!(split("## Plan\njust text").is_empty());
    }

    #[test]
    fn the_format_has_every_document() {
        let sections: Vec<Section> = split(crate::FORMAT).into_iter().map(|s| s.0).collect();
        assert_eq!(sections, NAMES.map(|(_, section)| section));
    }
}
