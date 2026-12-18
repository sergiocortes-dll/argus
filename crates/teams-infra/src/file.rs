use std::path::Path;

use anyhow::{Context, Result};
use toml_edit::{DocumentMut, Item, Table};

pub(crate) fn read(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
    }
}

pub(crate) fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, text).with_context(|| format!("write {}", Path::new(&tmp).display()))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replace {}", path.display()))
}

pub(crate) fn merge(existing: Option<&str>, managed: &str, keys: &[&str]) -> Result<String> {
    let mut doc: DocumentMut = existing.unwrap_or_default().parse()?;
    let new: DocumentMut = managed.parse()?;
    for key in keys {
        match new.get(key) {
            Some(item) => merge_item(doc.as_table_mut(), key, item),
            None => {
                doc.remove(key);
            }
        }
    }
    Ok(doc.to_string())
}

fn merge_item(table: &mut Table, key: &str, item: &Item) {
    match (table.get_mut(key), item) {
        (Some(Item::Table(old)), Item::Table(new)) => {
            let stale: Vec<String> = old
                .iter()
                .map(|(k, _)| k.to_owned())
                .filter(|k| !new.contains_key(k))
                .collect();
            for k in stale {
                old.remove(&k);
            }
            for (k, v) in new {
                merge_item(old, k, v);
            }
        }
        (Some(Item::Value(old)), Item::Value(new)) => {
            let decor = old.decor().clone();
            *old = new.clone();
            *old.decor_mut() = decor;
        }
        _ => {
            table.insert(key, item.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_keeps_comments_and_unmanaged_keys() {
        let existing = "# my team\nname = \"a\" # inline\n\n[git]\n# who\nprovider = \"github\"\nold = 1\n\n[agent]\nprofile = \"x\"\n";
        let managed = "name = \"b\"\n\n[git]\nprovider = \"bitbucket\"\n";
        let merged = merge(Some(existing), managed, &["name", "git", "tasks"]).unwrap();
        assert!(merged.contains("# my team"));
        assert!(merged.contains("name = \"b\" # inline"));
        assert!(merged.contains("# who"));
        assert!(merged.contains("provider = \"bitbucket\""));
        assert!(!merged.contains("old"));
        assert!(merged.contains("[agent]\nprofile = \"x\""));
    }

    #[test]
    fn merge_drops_managed_keys_that_are_gone() {
        let merged = merge(
            Some("name = \"a\"\n[git]\nx = 1\n"),
            "name = \"a\"\n",
            &["name", "git"],
        )
        .unwrap();
        assert_eq!(merged, "name = \"a\"\n");
    }

    #[test]
    fn atomic_writes_create_the_folder() {
        let dir = std::env::temp_dir().join(format!("argus-file-{}", std::process::id()));
        let path = dir.join("a/b.toml");
        write_atomic(&path, "x = 1\n").unwrap();
        write_atomic(&path, "x = 2\n").unwrap();
        assert_eq!(read(&path).unwrap().as_deref(), Some("x = 2\n"));
        assert_eq!(read(&dir.join("missing")).unwrap(), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
