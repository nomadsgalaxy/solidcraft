//! The SolidCraft Server files are public and carry no deployment's own values: no company
//! domains, sign-in hosts or people. Examples use example.com, example.org and example.net with
//! neutral names; a real deployment's values live in its own config, never in the repository.
//! This walks the server's apps, docs and packaging (the book under docs/book is upstream's and
//! names other products, so it is left out, as are the message catalogs in assets/locales).

/// Words that name one deployment, spelled in pieces so this file doesn't match itself.
fn forbidden() -> Vec<String> {
    [["pru", "sa"], ["printed", "solid"], ["sop", "git"]].iter().map(|p| p.concat()).collect()
}

fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name == "target" || name == "book" {
            continue;
        }
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn server_files_name_no_deployment() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for dir in ["apps/solidcraft-cli", "apps/solidcraft-web", "docs", "packaging/server"] {
        walk(&root.join(dir), &mut files);
    }
    files.push(root.join("crates/io/src/vfs.rs"));
    let words = forbidden();
    let mut found = Vec::new();
    for f in files {
        let Ok(text) = std::fs::read_to_string(&f) else { continue };
        for (n, line) in text.lines().enumerate() {
            let low = line.to_ascii_lowercase();
            if let Some(w) = words.iter().find(|w| low.contains(w.as_str())) {
                found.push(format!("{}:{}: `{w}`", f.strip_prefix(&root).unwrap_or(&f).display(), n + 1));
            }
        }
    }
    assert!(found.is_empty(), "a deployment's own values in public files (use example.com and neutral names):\n{}", found.join("\n"));
}
