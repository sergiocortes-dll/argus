use std::fmt;

use crate::{DomainError, RelPath, RepoName, Sprint, TaskId, TaskKind};

const SLUG_MAX: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Var {
    Sprint,
    Repo,
    Kind,
    Task,
    Slug,
}

impl Var {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "sprint" => Self::Sprint,
            "repo" => Self::Repo,
            "type" => Self::Kind,
            "task" => Self::Task,
            "slug" => Self::Slug,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Var(Var),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeTemplate {
    source: String,
    parts: Vec<Part>,
}

pub struct WorktreeVars<'a> {
    pub repo: &'a RepoName,
    pub task: &'a TaskId,
    pub kind: &'a TaskKind,
    pub slug: &'a str,
    pub sprint: Option<&'a Sprint>,
}

impl WorktreeTemplate {
    pub const DEFAULT: &'static str = "worktrees/{repo}/{type}-{task}-{slug}";

    pub fn new(source: &str) -> Result<Self, DomainError> {
        let fail = |reason: String| DomainError::InvalidTemplate {
            value: source.to_owned(),
            reason,
        };
        let mut parts = Vec::new();
        let mut rest = source;
        while let Some(open) = rest.find('{') {
            if open > 0 {
                parts.push(Part::Text(rest[..open].to_owned()));
            }
            let Some(close) = rest[open..].find('}') else {
                return Err(fail("unclosed {".into()));
            };
            let name = &rest[open + 1..open + close];
            let var = Var::parse(name).ok_or_else(|| {
                fail(format!(
                    "unknown placeholder {{{name}}}; use sprint, repo, type, task or slug"
                ))
            })?;
            parts.push(Part::Var(var));
            rest = &rest[open + close + 1..];
        }
        if !rest.is_empty() {
            parts.push(Part::Text(rest.to_owned()));
        }
        if parts
            .iter()
            .any(|p| matches!(p, Part::Text(t) if t.contains('}')))
        {
            return Err(fail("unopened }".into()));
        }
        for var in [Var::Repo, Var::Task] {
            if !parts.contains(&Part::Var(var)) {
                return Err(fail(
                    "must contain {repo} and {task}, so each task gets one worktree per repository"
                        .into(),
                ));
            }
        }
        let template = Self {
            source: source.to_owned(),
            parts,
        };
        let sample = template.fill(|_| "x");
        let path = RelPath::new(&sample).map_err(|e| fail(e.to_string()))?;
        if path.is_reserved() {
            return Err(fail("points inside a reserved team folder".into()));
        }
        Ok(template)
    }

    pub fn needs_sprint(&self) -> bool {
        self.parts.contains(&Part::Var(Var::Sprint))
    }

    pub fn render(&self, vars: &WorktreeVars<'_>) -> Result<RelPath, DomainError> {
        if self.needs_sprint() && vars.sprint.is_none() {
            return Err(DomainError::MissingSprint(vars.task.clone()));
        }
        let path = RelPath::new(&self.fill(|var| match var {
            Var::Sprint => vars.sprint.map_or("", Sprint::as_str),
            Var::Repo => vars.repo.as_str(),
            Var::Kind => vars.kind.as_str(),
            Var::Task => vars.task.as_str(),
            Var::Slug => vars.slug,
        }))?;
        if path.is_reserved() {
            return Err(DomainError::ReservedPath(path));
        }
        Ok(path)
    }

    fn fill<'a>(&'a self, value: impl Fn(Var) -> &'a str) -> String {
        self.parts
            .iter()
            .map(|part| match part {
                Part::Text(text) => text.as_str(),
                Part::Var(var) => value(*var),
            })
            .collect()
    }
}

impl Default for WorktreeTemplate {
    fn default() -> Self {
        Self::new(Self::DEFAULT).expect("the default template is valid")
    }
}

impl fmt::Display for WorktreeTemplate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.source)
    }
}

pub fn slugify(title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        let c = match c {
            'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.truncate(SLUG_MAX);
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "work".into()
    } else {
        slug.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(template: &str, sprint: Option<&str>) -> Result<String, DomainError> {
        let repo = RepoName::new("ark_kiosk").unwrap();
        let task = TaskId::new("TSK-4675").unwrap();
        let kind = TaskKind::new("feature").unwrap();
        let sprint = sprint.map(|s| Sprint::new(s).unwrap());
        WorktreeTemplate::new(template)?
            .render(&WorktreeVars {
                repo: &repo,
                task: &task,
                kind: &kind,
                slug: "shared-header",
                sprint: sprint.as_ref(),
            })
            .map(|p| p.to_string())
    }

    #[test]
    fn templates_fill_every_placeholder() {
        assert_eq!(
            render(
                "worktrees/sprint-{sprint}/{repo}/{type}-{task}-{slug}",
                Some("12")
            )
            .unwrap(),
            "worktrees/sprint-12/ark_kiosk/feature-TSK-4675-shared-header"
        );
        assert_eq!(
            render(WorktreeTemplate::DEFAULT, None).unwrap(),
            "worktrees/ark_kiosk/feature-TSK-4675-shared-header"
        );
    }

    #[test]
    fn a_sprint_template_needs_a_sprint() {
        assert_eq!(
            render("w/{sprint}/{repo}/{task}", None),
            Err(DomainError::MissingSprint(TaskId::new("TSK-4675").unwrap()))
        );
    }

    #[test]
    fn bad_templates_are_rejected() {
        for bad in [
            "worktrees/{repo}",
            "worktrees/{task}",
            "w/{repo}/{task}/{branch}",
            "w/{repo}/{task",
            "w/{repo}}/{task}",
            "/abs/{repo}/{task}",
            "../{repo}/{task}",
            "repositories/{repo}/{task}",
            "secrets/{repo}-{task}",
            "{repo}{task}/../x",
        ] {
            assert!(WorktreeTemplate::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_repo_named_like_a_reserved_folder_cannot_escape_into_it() {
        let repo = RepoName::new("repositories").unwrap();
        let task = TaskId::new("T-1").unwrap();
        let kind = TaskKind::new("fix").unwrap();
        let template = WorktreeTemplate::new("{repo}/{task}").unwrap();
        let rendered = template.render(&WorktreeVars {
            repo: &repo,
            task: &task,
            kind: &kind,
            slug: "x",
            sprint: None,
        });
        assert!(matches!(rendered, Err(DomainError::ReservedPath(_))));
    }

    #[test]
    fn slugs_are_short_ascii_and_dashed() {
        assert_eq!(
            slugify("Shared header: ¡Diseño nuevo!"),
            "shared-header-diseno-nuevo"
        );
        assert_eq!(slugify("  --  "), "work");
        assert_eq!(slugify(&"a b ".repeat(30)).len(), 39);
    }
}
