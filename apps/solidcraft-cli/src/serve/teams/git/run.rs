//! Runs the installed `git` as a separate program (docs/design/hub-sources.md, "Desktop: local
//! clone": the same reasoning holds on the server). Every call names the server's own Git folder and
//! the project folder as its work tree, so nothing is written into the project but the files
//! themselves. Credentials go in through the environment, never on a command line or in a config
//! file, and every call has a time limit.

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Most calls: local work on one project.
pub const SHORT: Duration = Duration::from_secs(120);
/// Fetch, push and the first checkout.
pub const LONG: Duration = Duration::from_secs(30 * 60);
/// The most a call's output is read into memory (bigger output goes to a file).
const MAX_OUTPUT: usize = 64 << 20;

/// One repository on the server: its Git folder, the project folder it works on, and what every
/// call adds to the environment.
pub struct Repo {
    pub bin: String,
    pub git_dir: PathBuf,
    pub work: PathBuf,
    pub env: Vec<(String, String)>,
    /// Another index than the repository's own (commits are built in one).
    pub index: Option<PathBuf>,
}

/// `user:password` as the HTTP Basic header's value.
pub fn basic(user: &str, password: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let raw = format!("{user}:{password}");
    let b = raw.as_bytes();
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4 + 6);
    out.push_str("Basic ");
    for chunk in b.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, x)| n | (u32::from(*x) << (16 - 8 * i)));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(T.get(((n >> (18 - 6 * i)) & 63) as usize).copied().unwrap_or(b'A')));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The environment for a call that talks to the host with `header` (`Authorization: …`), or none.
/// Helpers configured on the server are switched off so the server's own credentials never leak in.
pub fn credentials(header: Option<&str>) -> Vec<(String, String)> {
    let mut pairs = vec![("credential.helper".to_string(), String::new())];
    if let Some(h) = header {
        pairs.push(("http.extraHeader".to_string(), format!("Authorization: {h}")));
    }
    let mut env = vec![("GIT_CONFIG_COUNT".to_string(), pairs.len().to_string())];
    for (i, (k, v)) in pairs.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{i}"), k));
        env.push((format!("GIT_CONFIG_VALUE_{i}"), v));
    }
    env
}

impl Repo {
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.bin);
        c.arg("--git-dir").arg(&self.git_dir).arg("--work-tree").arg(&self.work).args(args);
        for k in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_CEILING_DIRECTORIES"] {
            c.env_remove(k);
        }
        c.env("GIT_TERMINAL_PROMPT", "0").env("GIT_ASKPASS", "").env("SSH_ASKPASS", "").env("LC_ALL", "C").env("GIT_LFS_SKIP_PUSH", "0");
        if let Some(i) = &self.index {
            c.env("GIT_INDEX_FILE", i);
        }
        c.envs(self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        c.current_dir(&self.work);
        c
    }

    /// Runs `git args`, answering its output, or what it said on failure.
    pub fn git(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        self.exec(args, None, None, SHORT, &[])
    }

    /// The same, with a longer time limit (network calls).
    pub fn long(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        self.exec(args, None, None, LONG, &[])
    }

    /// The same, with extra environment for this one call.
    pub fn with_env(&self, args: &[&str], env: &[(&str, String)], limit: Duration) -> Result<Vec<u8>, String> {
        self.exec(args, None, None, limit, env)
    }

    /// The same, writing its output to `to` (blobs can be large).
    pub fn to_file(&self, args: &[&str], to: &Path) -> Result<(), String> {
        self.exec(args, None, Some(to), LONG, &[]).map(|_| ())
    }

    /// The same, feeding `input` to it.
    pub fn with_input(&self, args: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
        self.exec(args, Some(input), None, SHORT, &[])
    }

    /// One line of output, trimmed.
    pub fn line(&self, args: &[&str]) -> Result<String, String> {
        Ok(String::from_utf8_lossy(&self.git(args)?).trim().to_string())
    }

    /// `git rev-parse --verify --quiet REV`: the object, or `None`.
    pub fn object(&self, rev: &str) -> Option<String> {
        self.line(&["rev-parse", "--verify", "--quiet", "--end-of-options", rev]).ok().filter(|s| !s.is_empty())
    }

    fn exec(&self, args: &[&str], input: Option<&[u8]>, to: Option<&Path>, limit: Duration, extra: &[(&str, String)]) -> Result<Vec<u8>, String> {
        let mut c = self.command(args);
        c.envs(extra.iter().map(|(k, v)| (*k, v.as_str())));
        c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stderr(Stdio::piped());
        let out_file = match to {
            Some(p) => Some(std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?),
            None => None,
        };
        match out_file {
            Some(f) => c.stdout(Stdio::from(f)),
            None => c.stdout(Stdio::piped()),
        };
        let what = args.first().copied().unwrap_or("git");
        let mut child = c.spawn().map_err(|e| format!("could not run {}: {e}", self.bin))?;
        let stdin = child.stdin.take();
        let feeder = input.map(|bytes| {
            let bytes = bytes.to_vec();
            std::thread::spawn(move || {
                if let Some(mut s) = stdin {
                    let _ = s.write_all(&bytes);
                }
            })
        });
        let reader = |r: Option<Box<dyn std::io::Read + Send>>| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(r) = r {
                    let _ = r.take(MAX_OUTPUT as u64 + 1).read_to_end(&mut buf);
                }
                buf
            })
        };
        let out = reader(child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
        let err = reader(child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) if started.elapsed() > limit => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("git {what} took longer than {} s and was stopped", limit.as_secs()));
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(format!("git {what}: {e}")),
            }
        };
        if let Some(f) = feeder {
            let _ = f.join();
        }
        let out = out.join().unwrap_or_default();
        let err = err.join().unwrap_or_default();
        if !status.success() {
            let said = String::from_utf8_lossy(&err);
            let said = said.lines().filter(|l| !l.trim().is_empty()).take(6).collect::<Vec<_>>().join("; ");
            return Err(format!("git {what} failed: {}", if said.is_empty() { status.to_string() } else { said }));
        }
        if out.len() > MAX_OUTPUT {
            return Err(format!("git {what}: too much output"));
        }
        Ok(out)
    }
}

/// NUL-separated output as strings; a name that isn't UTF-8 is left out.
pub fn split_z(bytes: &[u8]) -> Vec<String> {
    bytes.split(|b| *b == 0).filter(|s| !s.is_empty()).filter_map(|s| std::str::from_utf8(s).ok().map(str::to_string)).collect()
}

/// `git diff --name-status -z`: (status letter, path) pairs.
pub fn name_status(bytes: &[u8]) -> Vec<(char, String)> {
    let parts: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    let mut out = Vec::new();
    let mut i = 0;
    while let (Some(s), Some(p)) = (parts.get(i), parts.get(i + 1)) {
        let letter = s.first().map_or('?', |b| char::from(*b));
        if let Ok(p) = std::str::from_utf8(p)
            && !p.is_empty()
        {
            out.push((letter, p.to_string()));
        }
        i += 2;
    }
    out
}

/// `git status --porcelain=v1 -z`: the paths whose work-tree file differs from the index.
pub fn porcelain(bytes: &[u8]) -> Vec<(String, String)> {
    split_z(bytes).into_iter().filter_map(|e| e.get(3..).map(|p| (e.get(..2).unwrap_or("").to_string(), p.to_string()))).collect()
}

/// A path from Git that's safe to use as a file in the project: relative, no `..`, no `.git`
/// anywhere, no control characters, not too long.
pub fn safe_path(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 1024
        && !p.starts_with('/')
        && !p.chars().any(|c| c.is_control() || c == '\\')
        && p.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != ".." && !seg.eq_ignore_ascii_case(".git"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_matches_known_values() {
        assert_eq!(basic("Aladdin", "open sesame"), "Basic QWxhZGRpbjpvcGVuIHNlc2FtZQ==");
        assert_eq!(basic("a", ""), "Basic YTo=");
        assert_eq!(basic("ab", "c"), "Basic YWI6Yw==");
    }

    #[test]
    fn hostile_paths_are_refused() {
        for p in ["", "/etc/passwd", "../x", "a/../../x", "a/.git/config", ".GIT/x", "a//b", "a\\b", "a\nb", "./a"] {
            assert!(!safe_path(p), "{p:?}");
        }
        for p in ["a.solidcraft", "dir/sub/b c.solidcraft", ".previews/a.png", "Ünïcode/ok.solidcraft"] {
            assert!(safe_path(p), "{p:?}");
        }
    }

    #[test]
    fn git_output_parses() {
        assert_eq!(name_status(b"M\0a b.sc\0D\0x/y\0A\0new\0"), vec![('M', "a b.sc".into()), ('D', "x/y".into()), ('A', "new".into())]);
        assert_eq!(porcelain(b" M a.sc\0?? new dir/b.sc\0 D gone\0"), vec![
            (" M".into(), "a.sc".into()),
            ("??".into(), "new dir/b.sc".into()),
            (" D".into(), "gone".into())
        ]);
    }
}
