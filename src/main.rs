mod accounts;
mod chats;
mod fsutil;
mod sections;
mod transcripts;

use std::{
    env,
    error::Error,
    fs::File,
    path::PathBuf,
    process::{Command, ExitCode},
};

use accounts::Config;

pub type Res<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const USAGE: &str = "\
Sync Claude desktop chats and sidebar sections across accounts.

  ccsync                   sync chats across added accounts
  ccsync <account>         also copy <account>'s sections to the signed-in account
  ccsync list              show accounts on this Mac
  ccsync add <email> [id]  add an account
  ccsync remove <account>  stop syncing an account
  ccsync resolve <code|cowork> <chat-id> <transcript-id>
                           back up and sync one chat using the selected transcript

  -n, --dry-run            show what would change, change nothing

<account> is an email or any unique part of one. Syncing needs Claude quit; a dry run doesn't.";

pub struct Paths {
    home: PathBuf,
    /// Set when pointed at a copy of the data, where the running app is irrelevant.
    sandboxed: bool,
}

impl Paths {
    fn from_env() -> Res<Self> {
        let sandbox = env::var_os("CCSYNC_HOME");
        let sandboxed = sandbox.is_some();
        let home = sandbox
            .or_else(|| env::var_os("HOME"))
            .ok_or("HOME isn't set")?;
        Ok(Self {
            home: home.into(),
            sandboxed,
        })
    }
    fn app(&self) -> PathBuf {
        self.home.join("Library/Application Support/Claude")
    }
    fn code_root(&self) -> PathBuf {
        self.app().join("claude-code-sessions")
    }
    fn cowork_root(&self) -> PathBuf {
        self.app().join("local-agent-mode-sessions")
    }
    fn data(&self) -> PathBuf {
        self.home.join(".ccsync")
    }
    fn backups(&self) -> PathBuf {
        self.data().join("backups")
    }
    fn brief(&self, path: &std::path::Path) -> String {
        let s = path.display().to_string();
        let s = s.replace(&format!("{}/", self.app().display()), "");
        s.replace(&self.home.display().to_string(), "~")
    }
}

/// Holds an exclusive lock until dropped, so two runs never overlap.
fn lock(paths: &Paths) -> Res<File> {
    std::fs::create_dir_all(paths.data())?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(paths.data().join("lock"))?;
    file.lock()?;
    Ok(file)
}

fn claude_running(paths: &Paths) -> Res<bool> {
    if paths.sandboxed {
        return Ok(false);
    }
    let status = Command::new("/usr/bin/pgrep")
        .args(["-x", "Claude"])
        .output()?
        .status;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err("can't tell whether Claude is running".into()),
    }
}

/// Claude keeps chats in memory and saves over the files, so a change made while it runs is lost
/// and its stale copy then looks newest.
fn require_quit(dry: bool, running: impl FnOnce() -> Res<bool>) -> Res {
    if !dry && running()? {
        return Err("quit Claude and run this again".into());
    }
    Ok(())
}

fn sync(paths: &Paths, source: Option<&str>, dry: bool) -> Res {
    require_quit(dry, || claude_running(paths))?;
    let _lock = if dry { None } else { Some(lock(paths)?) };
    let mut cfg = Config::load(paths)?;
    if cfg.accounts.len() < 2 {
        return Err("add at least two accounts first; see `ccsync list`".into());
    }
    // A typo or an unusable destination should fail before any chat is touched.
    let source = source.map(|q| cfg.resolve(q).cloned()).transpose()?;
    if let Some(source) = &source {
        sections::prepare(paths, &cfg, source, dry)?;
    }
    let chats_ok = chats::sync(paths, &mut cfg, dry)?;
    if let Some(source) = source {
        println!("{}", sections::sync(paths, &cfg, &source, dry)?);
    }
    if chats_ok {
        Ok(())
    } else {
        Err("some chats or chat folders were skipped".into())
    }
}

fn run() -> Res {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let paths = Paths::from_env()?;
    match args.as_slice() {
        ["-h" | "--help" | "help"] => println!("{USAGE}"),
        ["-V" | "--version"] => println!("ccsync {}", env!("CARGO_PKG_VERSION")),
        ["list"] => accounts::list(&paths)?,
        ["add", email] => accounts::add(&paths, email, None)?,
        ["add", email, id] => accounts::add(&paths, email, Some(id))?,
        ["remove", account] => accounts::remove(&paths, account)?,
        _ => {
            let (flags, rest): (Vec<&str>, Vec<&str>) =
                args.iter().partition(|a| a.starts_with('-'));
            let dry = !flags.is_empty();
            if flags.iter().any(|f| !matches!(*f, "-n" | "--dry-run")) {
                return Err(USAGE.into());
            }
            match rest.as_slice() {
                ["resolve", root @ ("code" | "cowork"), chat, transcript] => {
                    let _lock = if dry { None } else { Some(lock(&paths)?) };
                    require_quit(dry, || claude_running(&paths))?;
                    let cfg = Config::load(&paths)?;
                    chats::resolve(&paths, &cfg, *root == "cowork", chat, transcript, dry)?;
                }
                [] => sync(&paths, None, dry)?,
                [source] => sync(&paths, Some(source), dry)?,
                _ => return Err(USAGE.into()),
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("ccsync: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syncing_needs_claude_quit() {
        assert!(require_quit(false, || Ok(true)).is_err());
        assert!(require_quit(false, || Ok(false)).is_ok());
        assert!(require_quit(true, || panic!("a dry run needn't check")).is_ok());
    }
}
