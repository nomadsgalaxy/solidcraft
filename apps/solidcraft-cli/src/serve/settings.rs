//! `serve --config FILE`: the settings in a TOML file instead of a long command line, and
//! `serve install`, which sets serve up as a systemd service on a bare-metal or LXC box
//! (docs/solidcraft-server.md). Each key is a flag without its dashes (`listen = "0.0.0.0:8443"`);
//! a table adds its name in front (`[oidc] issuer = …` is `--oidc-issuer`); a list repeats the
//! flag; `true` turns a switch on. A flag on the command line overrides the file.

/// The unit and the example settings `serve install` writes.
const UNIT: &str = include_str!("../../server/solidcraft-server.service");
const EXAMPLE: &str = include_str!("../../server/server.toml");
const UNIT_PATH: &str = "/etc/systemd/system/solidcraft-server.service";
const CONFIG_PATH: &str = "/etc/solidcraft/server.toml";
const BIN_PATH: &str = "/usr/local/bin/solidcraft-cli";

/// `args` with the settings of `--config FILE` added after them.
pub fn with_config_file(args: &[String], options: &[&str], switches: &[&str]) -> Result<Vec<String>, String> {
    let files = crate::flags(args, "--config");
    let Some(file) = files.first() else { return Ok(args.to_vec()) };
    if files.len() > 1 {
        return Err("serve: give --config once".into());
    }
    let bytes = solidcraft_engine::io::vfs::read(file, 1 << 20).map_err(|e| format!("serve: --config {file}: {e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("serve: --config {file}: not text"))?;
    let table: toml::Table = text.parse().map_err(|e| format!("serve: --config {file}: {e}"))?;
    let mut out = args.to_vec();
    let mut add = |key: String, v: &toml::Value| -> Result<(), String> {
        let flag = format!("--{}", key.replace('_', "-"));
        let bad = |why: &str| format!("serve: --config {file}: `{key}` {why}");
        // The command line wins (`--data` is `--dir`).
        let aliases: &[&str] = if flag == "--dir" || flag == "--data" { &["--dir", "--data"] } else { &[flag.as_str()] };
        if args.iter().any(|a| aliases.contains(&a.as_str())) {
            return Ok(());
        }
        if switches.contains(&flag.as_str()) {
            return match v {
                toml::Value::Boolean(true) => {
                    out.push(flag);
                    Ok(())
                }
                toml::Value::Boolean(false) => Ok(()),
                _ => Err(bad("is true or false")),
            };
        }
        if !options.contains(&flag.as_str()) || flag == "--config" {
            return Err(bad("is not a setting of serve"));
        }
        let one = |v: &toml::Value| match v {
            toml::Value::String(s) => Ok(s.clone()),
            toml::Value::Integer(i) => Ok(i.to_string()),
            _ => Err(bad("is text or a number")),
        };
        let values = match v {
            toml::Value::Array(a) => a.iter().map(one).collect::<Result<Vec<_>, _>>()?,
            v => vec![one(v)?],
        };
        for value in values {
            out.push(flag.clone());
            out.push(value);
        }
        Ok(())
    };
    for (k, v) in &table {
        match v {
            toml::Value::Table(t) => {
                for (k2, v2) in t {
                    add(format!("{k}-{k2}"), v2)?;
                }
            }
            v => add(k.clone(), v)?,
        }
    }
    Ok(out)
}

/// `serve install`: this program to /usr/local/bin, the systemd unit, an example config (kept if
/// one is there) and the `solidcraft` user. Run as root; then edit the config and start it.
pub fn install(args: &[String]) -> Result<(), String> {
    if let Some(a) = args.first() {
        return Err(format!("serve install: no options (`{a}`); it installs to {BIN_PATH}, {UNIT_PATH} and {CONFIG_PATH}"));
    }
    let fail = |what: &str, e: std::io::Error| format!("serve install: {what}: {e} (run it as root)");
    let me = std::env::current_exe().map_err(|e| fail("this program", e))?;
    if std::fs::canonicalize(&me).ok() != std::fs::canonicalize(BIN_PATH).ok() {
        let tmp = format!("{BIN_PATH}.new");
        std::fs::copy(&me, &tmp).map_err(|e| fail(BIN_PATH, e))?;
        std::fs::rename(&tmp, BIN_PATH).map_err(|e| fail(BIN_PATH, e))?;
    }
    std::fs::write(UNIT_PATH, UNIT).map_err(|e| fail(UNIT_PATH, e))?;
    std::fs::create_dir_all("/etc/solidcraft").map_err(|e| fail("/etc/solidcraft", e))?;
    if std::path::Path::new(CONFIG_PATH).exists() {
        println!("kept {CONFIG_PATH}");
    } else {
        std::fs::write(CONFIG_PATH, EXAMPLE).map_err(|e| fail(CONFIG_PATH, e))?;
        println!("wrote {CONFIG_PATH}: edit it before you start the service");
    }
    let has_user = std::process::Command::new("id").arg("solidcraft").output().is_ok_and(|o| o.status.success());
    if !has_user {
        let made = std::process::Command::new("useradd")
            .args(["--system", "--home-dir", "/var/lib/solidcraft", "--shell", "/usr/sbin/nologin", "solidcraft"])
            .status()
            .map_err(|e| fail("useradd", e))?;
        if !made.success() {
            return Err("serve install: useradd could not make the solidcraft user".into());
        }
    }
    println!(
        "installed {BIN_PATH} and {UNIT_PATH}\nnext: edit {CONFIG_PATH}, make its folders (owned by solidcraft), then\n  systemctl daemon-reload && systemctl enable --now solidcraft-server"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_config_file_becomes_flags_and_the_command_line_wins() {
        let dir = std::env::temp_dir().join(format!("solidcraft-serve-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("server.toml");
        std::fs::write(&file, "dir = \"/data\"\nlisten = \"0.0.0.0:8443\"\nall-tools = true\ncompact = false\n[oidc]\nemail-domain = [\"a.com\", \"b.com\"]\nsession-hours = 8\n").unwrap();
        let args: Vec<String> = ["--config", file.to_str().unwrap(), "--listen", "127.0.0.1:1"].iter().map(|s| s.to_string()).collect();
        let options = ["--dir", "--data", "--listen", "--oidc-email-domain", "--oidc-session-hours", "--config"];
        let out = with_config_file(&args, &options, &["--all-tools", "--compact"]).unwrap();
        // Keys may come in any order; each flag is checked with its value.
        let pairs: Vec<(&str, &str)> = out.windows(2).map(|w| (w[0].as_str(), w[1].as_str())).collect();
        for want in [("--dir", "/data"), ("--oidc-email-domain", "a.com"), ("--oidc-email-domain", "b.com"), ("--oidc-session-hours", "8")] {
            assert!(pairs.contains(&want), "{want:?} in {out:?}");
        }
        assert!(out.iter().any(|a| a == "--all-tools") && !out.iter().any(|a| a == "--compact"));
        assert_eq!(out.iter().filter(|a| *a == "--listen").count(), 1, "the command line's --listen wins");
        assert_eq!(out.len(), 4 + 2 + 1 + 4 + 2);
        // The example the installer writes holds only real settings.
        std::fs::write(&file, EXAMPLE).unwrap();
        let example = with_config_file(&args, super::super::OPTIONS, super::super::SWITCHES).unwrap();
        assert!(example.iter().any(|a| a == "--oidc-issuer") && example.iter().any(|a| a == "--signup-domain"), "{example:?}");
        std::fs::write(&file, "nonsense = 1\n").unwrap();
        assert!(with_config_file(&args, &options, &[]).unwrap_err().contains("not a setting"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
