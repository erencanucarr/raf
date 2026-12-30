use std::path::{Path, PathBuf};

use super::{check, edit};

pub fn read(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

pub fn is_managed(path: &Path) -> bool {
    std::fs::canonicalize(path).is_ok_and(|target| target.starts_with("/nix/store"))
}

fn managed_error(path: &Path) -> String {
    format!(
        "{} is managed by Nix; change programs.raf.settings instead",
        path.display()
    )
}

pub fn write(path: &Path, text: &str) -> Result<(), String> {
    let problem = |error: std::io::Error| format!("cannot write {}: {error}", path.display());
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory).map_err(problem)?;
    }
    let mut draft = path.as_os_str().to_os_string();
    draft.push(".new");
    let draft = PathBuf::from(draft);
    std::fs::write(&draft, text).map_err(problem)?;
    std::fs::rename(&draft, path).map_err(problem)
}

pub struct Written {
    pub text: String,
    pub note: Option<String>,
}

pub fn set(path: &Path, key: &str, input: &str) -> Result<Written, String> {
    if is_managed(path) {
        return Err(managed_error(path));
    }
    let edited = edit::set(&read(path)?, key, input)?;
    write(path, &edited.text)?;
    Ok(Written {
        text: edited.text,
        note: edited.note,
    })
}

pub fn replace(path: &Path, text: &str) -> Result<(), String> {
    if is_managed(path) {
        return Err(managed_error(path));
    }
    if check::has_errors(&check::check(text).diagnostics) {
        return Err("the text has errors; fix them first".to_string());
    }
    write(path, text)
}

pub fn unset(path: &Path, key: &str) -> Result<(), String> {
    if is_managed(path) {
        return Err(managed_error(path));
    }
    let text = read(path)?;
    let edited = edit::unset(&text, key)?;
    if edited != text {
        write(path, &edited)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_writes_atomically_and_unset_removes_the_key() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("raf").join("config.toml");
        set(&path, "view.default", "grid").unwrap();
        set(&path, "sort.by", "size").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[view]\ndefault = \"grid\"\n\n[sort]\nby = \"size\"\n"
        );
        unset(&path, "view.default").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[sort]\nby = \"size\"\n"
        );
        unset(&path, "view.default").unwrap();
        assert!(set(&path, "view.default", "tree").is_err());
        assert!(!path.with_extension("toml.new").exists());
    }

    #[test]
    fn replace_writes_good_text_and_refuses_errors() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        replace(&path, "# mine\n[view]\ndefault = \"grid\"\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\n[view]\ndefault = \"grid\"\n"
        );
        assert!(replace(&path, "[view]\ndefault = \"tree\"\n").is_err());
        assert!(replace(&path, "[view\n").is_err());
        assert!(std::fs::read_to_string(&path).unwrap().contains("grid"));
    }

    #[test]
    fn ordinary_files_are_not_managed() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        assert!(!is_managed(&path));
        std::fs::write(&path, "").unwrap();
        assert!(!is_managed(&path));
    }
}
