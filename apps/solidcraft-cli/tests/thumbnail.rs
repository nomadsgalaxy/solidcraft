//! `solidcraft-cli thumbnail` writes the picture a save keeps in a design (`cache/thumbnail.png`)
//! without opening it (#35309). The design is hostile input: whatever it holds, the command says
//! what is wrong and exits non-zero, and nothing is written.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use zip::write::SimpleFileOptions;

/// A folder of its own for one test, removed afterwards.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("solidcraft-thumbnail-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// A ZIP container holding `parts`, as a design's file.
    fn container(&self, name: &str, parts: &[(&str, &[u8])]) -> PathBuf {
        let path = self.0.join(name);
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for (part, bytes) in parts {
            zip.start_file(*part, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const CONTAINER: &[u8] = br#"{"format":"solidcraft-container/1"}"#;
const DOCUMENT: &[u8] = br#"{"format":"solidcraft/51","name":"Cap","units":"mm","features":[]}"#;

/// A PNG header of `width` x `height` and a few bytes after it: the reader checks the header and
/// never decodes the picture.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

fn thumbnail(design: &Path, out: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_solidcraft-cli")).arg("thumbnail").arg(design).arg("--out").arg(out).output().unwrap()
}

fn says(output: &Output) -> String {
    format!("status {}, stdout {}, stderr {}", output.status, String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

/// The saved picture comes out byte for byte, and the reply gives its size.
#[test]
fn thumbnail_writes_the_saved_picture() {
    let dir = Scratch::new("saved");
    let picture = png(512, 384);
    let design = dir.container("cap.sc", &[("container.json", CONTAINER), ("document.json", DOCUMENT), ("cache/thumbnail.png", &picture)]);
    let out = dir.0.join("cap.png");
    let output = thumbnail(&design, &out);
    assert!(output.status.success(), "{}", says(&output));
    assert_eq!(std::fs::read(&out).unwrap(), picture);
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!((&reply["width"], &reply["height"], &reply["bytes"]), (&json!(512), &json!(384), &json!(picture.len())), "{reply}");
}

/// A design the CLI saves keeps a picture, and `thumbnail` reads it back as a PNG.
#[test]
fn thumbnail_reads_a_design_the_cli_saved() {
    let dir = Scratch::new("cli-saved");
    let script = dir.0.join("box.json");
    std::fs::write(&script, json!({"commands": [{"command": "solid.box", "params": {"length": 20, "width": 10, "height": 5}}]}).to_string()).unwrap();
    let design = dir.0.join("box.sc");
    let saved =
        Command::new(env!("CARGO_BIN_EXE_solidcraft-cli")).arg("run").arg(&script).arg("--save").arg(&design).arg("--quiet").output().unwrap();
    assert!(saved.status.success(), "{}", says(&saved));
    let out = dir.0.join("box.png");
    let output = thumbnail(&design, &out);
    assert!(output.status.success(), "{}", says(&output));
    assert!(std::fs::read(&out).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
}

/// A design with no picture (saved without one, or as plain JSON), a file that is no design, and
/// containers that lie (an oversized picture, a picture that is no PNG, one too large to be ours,
/// another container format) are each refused with a message, and no picture is written.
#[test]
fn thumbnail_refuses_a_design_without_a_picture_and_hostile_files() {
    let dir = Scratch::new("refused");
    let oversized = vec![0_u8; (8 << 20) + 1];
    let no_png = b"GIF89a not a png".to_vec();
    let too_wide = png(100_000, 10);
    let designs = [
        dir.container("none.sc", &[("container.json", CONTAINER), ("document.json", DOCUMENT)]),
        {
            let path = dir.0.join("plain.json");
            std::fs::write(&path, DOCUMENT).unwrap();
            path
        },
        {
            let path = dir.0.join("garbage.sc");
            std::fs::write(&path, b"PK\x03\x04 this is not a zip").unwrap();
            path
        },
        dir.container("oversized.sc", &[("container.json", CONTAINER), ("cache/thumbnail.png", &oversized)]),
        dir.container("not-png.sc", &[("container.json", CONTAINER), ("cache/thumbnail.png", &no_png)]),
        dir.container("too-wide.sc", &[("container.json", CONTAINER), ("cache/thumbnail.png", &too_wide)]),
        dir.container("other.sc", &[("container.json", br#"{"format":"someone-else/1"}"#), ("cache/thumbnail.png", &png(8, 8))]),
    ];
    let out = dir.0.join("out.png");
    for design in &designs {
        let output = thumbnail(design, &out);
        assert!(!output.status.success(), "{}: {}", design.display(), says(&output));
        assert!(String::from_utf8_lossy(&output.stderr).contains("no saved picture"), "{}: {}", design.display(), says(&output));
        assert!(!out.exists(), "{}: nothing is written", design.display());
    }
    let missing = thumbnail(&dir.0.join("missing.sc"), &out);
    assert!(!missing.status.success() && String::from_utf8_lossy(&missing.stderr).contains("no such file"), "{}", says(&missing));
}

/// `--out` is checked: it is required, it never replaces the design, and a folder that isn't
/// there is an error, not a crash.
#[test]
fn thumbnail_checks_the_output_path() {
    let dir = Scratch::new("out");
    let design = dir.container("cap.sc", &[("container.json", CONTAINER), ("document.json", DOCUMENT), ("cache/thumbnail.png", &png(16, 12))]);
    let before = std::fs::read(&design).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_solidcraft-cli")).arg("thumbnail").arg(&design).output().unwrap();
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("--out"), "{}", says(&output));

    let output = thumbnail(&design, &design);
    assert!(!output.status.success() && String::from_utf8_lossy(&output.stderr).contains("the design itself"), "{}", says(&output));
    assert_eq!(std::fs::read(&design).unwrap(), before, "the design is untouched");

    let output = thumbnail(&design, &dir.0.join("no-such-folder").join("cap.png"));
    assert!(!output.status.success() && !String::from_utf8_lossy(&output.stderr).contains("panicked"), "{}", says(&output));
}
