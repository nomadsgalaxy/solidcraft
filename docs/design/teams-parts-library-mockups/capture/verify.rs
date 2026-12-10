//! Check named capture dimensions and record hashes without changing pixels.
#![forbid(unsafe_code)]
use std::{error::Error, fs, io::Read, path::PathBuf, process::Command};
fn main() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(std::env::args().nth(1).ok_or("capture directory required")?);
    let scenes = [
        "local",
        "source-switch",
        "team-root",
        "project",
        "recent",
        "detail",
        "library-context",
        "library-drag",
        "library-dropped",
        "file-menu",
        "open",
        "save-as",
        "review-note",
        "connect-url",
        "connect-browser",
        "connect-success",
        "account",
        "disconnected",
        "connect-keychain",
        "connect-expired",
        "permission",
    ];
    let mut records = Vec::new();
    for (device, expected) in [("desktop", (1280_u32, 720_u32)), ("phone", (390_u32, 844_u32))] {
        for tone in ["light", "dark"] {
            for scene in scenes {
                let name = format!("{device}-{tone}-{scene}.png");
                let path = root.join(&name);
                let mut header = [0_u8; 24];
                fs::File::open(&path)?.read_exact(&mut header)?;
                if header.get(..8) != Some(b"\x89PNG\r\n\x1a\n".as_slice()) {
                    return Err(format!("Not a PNG: {name}").into());
                }
                let width = u32::from_be_bytes(header.get(16..20).ok_or("missing PNG width")?.try_into()?);
                let height = u32::from_be_bytes(header.get(20..24).ok_or("missing PNG height")?.try_into()?);
                if (width, height) != expected {
                    return Err(format!("Unexpected {width} x {height}: {name}").into());
                }
                let output = Command::new("sha256sum").arg(&path).output()?;
                if !output.status.success() {
                    return Err(format!("Hash failed: {name}").into());
                }
                let hash_output = String::from_utf8(output.stdout)?;
                let hash = hash_output.split_ascii_whitespace().next().ok_or("missing SHA256")?;
                records.push(format!("  {{\"file\":\"{name}\",\"width\":{width},\"height\":{height},\"sha256\":\"{hash}\"}}"));
            }
        }
    }
    fs::write(root.join("manifest.json"), format!("[\n{}\n]\n", records.join(",\n")))?;
    println!("Verified {} native captures; wrote manifest.json", records.len());
    Ok(())
}
