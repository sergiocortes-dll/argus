use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Passed,
    Failed,
    NotChecked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Code,
    Tests,
    App,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shot {
    pub name: String,
    pub file: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Before {
    pub status: Status,
    pub reason: String,
    #[serde(default)]
    pub shots: Vec<Shot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub kind: Kind,
    pub name: String,
    pub status: Status,
    pub reason: String,
    #[serde(default)]
    pub details: String,
    pub secs: u64,
    #[serde(default)]
    pub shots: Vec<Shot>,
    pub before: Option<Before>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub checks: Vec<Check>,
    #[serde(default)]
    pub notes: Vec<String>,
}

const DETAILS: usize = 2500;

fn tail(text: &str) -> String {
    let skip = text.chars().count().saturating_sub(DETAILS);
    let cut: String = text.chars().skip(skip).collect();
    if skip > 0 { format!("…{cut}") } else { cut }
}

impl Check {
    pub fn title(&self) -> String {
        let kind = match self.kind {
            Kind::Code => "code",
            Kind::Tests => "tests",
            Kind::App => "app",
        };
        format!("{kind} / {}", self.name)
    }

    fn proof(&self) -> Option<String> {
        let before = self.before.as_ref()?;
        Some(match before.status {
            Status::Failed => format!("without this change it fails: {}", before.reason),
            Status::Passed => {
                "it also passes without this change, so it does not prove the change".into()
            }
            Status::NotChecked => format!("not tried without this change: {}", before.reason),
        })
    }
}

impl Report {
    fn count(&self, status: Status) -> usize {
        self.checks.iter().filter(|c| c.status == status).count()
    }

    pub fn failed(&self) -> bool {
        self.count(Status::Failed) > 0
    }

    pub fn summary(&self) -> String {
        let counts = [
            (self.count(Status::Passed), "passed"),
            (self.count(Status::Failed), "failed"),
            (self.count(Status::NotChecked), "not checked"),
        ];
        let parts: Vec<String> = counts
            .iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, what)| format!("{count} {what}"))
            .collect();
        if parts.is_empty() {
            return "nothing was checked".into();
        }
        let proven = self.checks.iter().filter(|c| {
            c.before
                .as_ref()
                .is_some_and(|b| b.status == Status::Failed)
        });
        match proven.count() {
            0 => parts.join(", "),
            count => format!("{}; {count} fail without this change", parts.join(", ")),
        }
    }

    // Failures go last: a stage that sends work back keeps the end of the output.
    pub fn markdown(&self) -> String {
        let mut out = String::new();
        for check in &self.checks {
            let mark = match check.status {
                Status::Passed => "✓",
                Status::Failed => "✗",
                Status::NotChecked => "○ not checked:",
            };
            out.push_str(&format!("- {mark} **{}**", check.title()));
            if !check.reason.is_empty() {
                out.push_str(&format!(": {}", check.reason));
            }
            if let Some(proof) = check.proof() {
                out.push_str(&format!("; {proof}"));
            }
            out.push_str(&format!(" ({} s)\n", check.secs));
        }
        for note in &self.notes {
            out.push_str(&format!("- Note: {note}\n"));
        }
        for check in self.checks.iter().filter(|c| c.status == Status::Failed) {
            if !check.details.trim().is_empty() {
                let details = tail(check.details.trim()).replace("```", "'''");
                out.push_str(&format!("\n### {}\n```\n{details}\n```\n", check.title()));
            }
        }
        out
    }
}
