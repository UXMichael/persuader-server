//! The repository of a project: each run works in a checkout of its own, and its result is a branch.
//!
//! The operator says in `agent/repositories.json` which repository belongs to a project, and with which token. After each
//! step the commits are pushed to the branch of the run, before the server hears that the step is done. So another
//! runner can go on with them. Nothing here merges into another branch, and nothing is ever pushed with force.
//!
//! What the repository holds comes from others: links are written as plain files, so that they lead nowhere, and hooks do
//! not run.

use anyhow::{Context, Result, anyhow, bail, ensure};
use persuader_runs::worktrees::slug;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;
use std::{env, fs};
use tokio::process::Command;
use url::Url;
use uuid::Uuid;

/// For one call of Git, also with a slow network.
const PATIENCE: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repository {
    url: String,
    /// Where runs begin; without one, at the default branch of the repository.
    branch: Option<String>,
    /// The environment variable that holds the token.
    token: Option<String>,
    /// The name that goes with the token.
    #[serde(default = "token_user")]
    user: String,
    /// Who the commits are from.
    #[serde(default = "author")]
    name: String,
    #[serde(default = "email")]
    email: String,
}

fn token_user() -> String {
    "x-access-token".into()
}

fn author() -> String {
    "persuader".into()
}

fn email() -> String {
    "persuader@localhost".into()
}

/// By project.
pub type Repositories = HashMap<Uuid, Repository>;

pub fn repositories(file: &Path) -> Result<Repositories> {
    let text = match fs::read_to_string(file) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(error).with_context(|| format!("could not read {}", file.display())),
    };
    let all: Repositories =
        serde_json::from_str(&text).with_context(|| format!("{} is damaged", file.display()))?;
    for repository in all.values() {
        repository.check().with_context(|| format!("in {}", file.display()))?;
    }
    Ok(all)
}

impl Repository {
    fn check(&self) -> Result<()> {
        ensure!(!self.url.is_empty() && !self.url.starts_with('-'), "a repository has no `url`");
        let url = Url::parse(&self.url).ok();
        // It would be in the checkout and in messages.
        ensure!(
            url.as_ref().is_none_or(|url| url.password().is_none()),
            "a `url` holds a password; name an environment variable as `token` instead"
        );
        if let Some(name) = &self.token {
            ensure!(
                url.is_some_and(|url| url.scheme() == "https"),
                "`token` needs a `url` that starts with https://"
            );
            ensure!(env::var(name).is_ok_and(|token| !token.is_empty()), "{name} is not set");
        }
        ensure!(
            self.branch.as_ref().is_none_or(|branch| !branch.starts_with('-') && !branch.is_empty()),
            "a `branch` is no name"
        );
        Ok(())
    }

    pub fn token_variable(&self) -> Option<&str> {
        self.token.as_deref()
    }

    /// As users see it, such as `github.com/shop/app`.
    pub fn shown(&self) -> String {
        let name = match Url::parse(&self.url) {
            Ok(url) if url.has_host() => {
                format!("{}{}", url.host_str().unwrap_or_default(), url.path())
            }
            _ => self.url.rsplit('@').next().unwrap_or_default().to_owned(),
        };
        name.trim_end_matches('/').trim_end_matches(".git").to_owned()
    }

    /// Runs Git with access to the repository, and returns its output.
    async fn git(&self, folder: &Path, args: &[&str]) -> Result<String> {
        let mut command = Command::new("git");
        command
            .args(["-c", "core.longpaths=true"])
            .args(args)
            .current_dir(folder)
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            // A connection that hangs ends.
            .env("GIT_HTTP_LOW_SPEED_LIMIT", "1000")
            .env("GIT_HTTP_LOW_SPEED_TIME", "60");
        // The first ones would lead to another repository, the others show the token.
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_TRACE",
            "GIT_TRACE_CURL",
            "GIT_CURL_VERBOSE",
        ] {
            command.env_remove(name);
        }
        if let Some(name) = &self.token {
            // Neither on the command line nor in a file.
            let token = env::var(name).with_context(|| format!("{name} is not set"))?;
            let basic = base64(format!("{}:{}", self.user, token.trim()).as_bytes());
            command
                .env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", format!("http.{}.extraHeader", self.url))
                .env("GIT_CONFIG_VALUE_0", format!("Authorization: Basic {basic}"));
        }
        let what = args.iter().find(|arg| !arg.starts_with('-')).unwrap_or(&"");
        let output = match tokio::time::timeout(PATIENCE, command.output()).await {
            Err(_) => bail!("git {what} took too long"),
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                bail!("`git` was not found; the runner needs it for repositories")
            }
            Ok(output) => output.context("could not run git")?,
        };
        ensure!(output.status.success(), "git {what}: {}", String::from_utf8_lossy(&output.stderr).trim());
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for three in bytes.chunks(3) {
        let number =
            three.iter().fold(0, |number, byte| number << 8 | u32::from(*byte)) << (8 * (3 - three.len()));
        for place in 0..4 {
            let digit = DIGITS[(number >> (18 - 6 * place) & 63) as usize];
            text.push(if place > three.len() { '=' } else { char::from(digit) });
        }
    }
    text
}

/// The files of one run.
pub struct Checkout {
    repository: Repository,
    folder: PathBuf,
    /// Of the run.
    pub branch: String,
    /// The commit that the repository has. None until the branch is there.
    pushed: Mutex<Option<String>>,
    /// Where the run has begun.
    begin: String,
}

impl Checkout {
    /// Fetches the branch of the run, if an earlier runner has begun it, or begins it. `folder` does not exist yet.
    pub async fn create(repository: &Repository, folder: PathBuf, workflow: &str, run: Uuid) -> Result<Self> {
        let digits = run.simple().to_string();
        let branch = format!("persuader/{}-{}", slug(workflow), &digits[20..]);
        let parent = folder.parent().context("the checkout has no folder")?;
        let url = repository.url.as_str();
        let reference = format!("refs/heads/{branch}");
        let known = !repository.git(parent, &["ls-remote", url, &reference]).await?.is_empty();
        let hooks = parent.join("no-hooks").to_string_lossy().into_owned();
        let settings = [
            // A link in a repository could lead to any file of this computer.
            "core.symlinks=false".to_owned(),
            format!("core.hooksPath={hooks}"),
            "commit.gpgSign=false".to_owned(),
            format!("user.name={}", repository.name),
            format!("user.email={}", repository.email),
        ];
        let target = folder.to_string_lossy().into_owned();
        let mut args = vec!["clone", "--quiet", "--depth=1", "--no-tags"];
        settings.iter().for_each(|setting| args.extend(["-c", setting]));
        if let Some(start) = known.then_some(&branch).or(repository.branch.as_ref()) {
            args.extend(["--branch", start]);
        }
        args.extend(["--", url, &target]);
        repository.git(parent, &args).await?;
        let begin = repository.git(&folder, &["rev-parse", "--verify", "HEAD"]).await;
        let begin =
            begin.map_err(|_| anyhow!("the repository has no commit yet, which a run starts from"))?;
        if !known {
            repository.git(&folder, &["checkout", "--quiet", "--no-track", "-b", &branch]).await?;
        }
        let pushed = Mutex::new(known.then(|| begin.clone()));
        Ok(Self { repository: repository.clone(), folder, branch, pushed, begin })
    }

    pub fn repository(&self) -> String {
        self.repository.shown()
    }

    /// Whether the branch is in the repository.
    pub fn is_there(&self) -> bool {
        self.pushed.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// Brings new commits to the repository. A run that changes nothing leaves no branch.
    pub async fn push(&self) -> Result<()> {
        let head = self.repository.git(&self.folder, &["rev-parse", "HEAD"]).await?;
        {
            let pushed = self.pushed.lock().unwrap_or_else(PoisonError::into_inner);
            if head == *pushed.as_ref().unwrap_or(&self.begin) {
                return Ok(());
            }
        }
        let target = format!("{head}:refs/heads/{}", self.branch);
        self.repository.git(&self.folder, &["push", "--quiet", "origin", &target]).await?;
        *self.pushed.lock().unwrap_or_else(PoisonError::into_inner) = Some(head);
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use persuader_runs::worktrees::git;

    /// A bare repository with one commit, and what belongs into `repositories.json`.
    pub fn origin(parent: &Path) -> (PathBuf, Repository) {
        let (bare, work) = (parent.join("origin.git"), parent.join("work"));
        fs::create_dir_all(&work).unwrap();
        git(parent, &["init", "-q", "--bare", "-b", "main", "origin.git"]).unwrap();
        git(&work, &["init", "-q", "-b", "main"]).unwrap();
        fs::write(work.join("a.txt"), "one\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc/passwd", work.join("link")).unwrap();
        git(&work, &["add", "-A"]).unwrap();
        let identity =
            ["-c", "user.name=T", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"];
        git(&work, &[&identity[..], &["commit", "-q", "-m", "initial"]].concat()).unwrap();
        git(&work, &["push", "-q", &bare.to_string_lossy(), "main"]).unwrap();
        let url = Url::from_file_path(&bare).unwrap();
        (bare, serde_json::from_value(serde_json::json!({ "url": url })).unwrap())
    }

    fn commit(folder: &Path, file: &str) {
        fs::write(folder.join(file), "new\n").unwrap();
        git(folder, &["add", "-A"]).unwrap();
        git(folder, &["commit", "-q", "-m", file]).unwrap();
    }

    #[tokio::test]
    async fn the_result_is_a_branch_with_which_another_runner_goes_on() {
        let temp = tempfile::tempdir().unwrap();
        let (bare, repository) = origin(temp.path());
        let run = Uuid::from_u128(7);
        let first =
            Checkout::create(&repository, temp.path().join("first"), "Größe ändern", run).await.unwrap();
        assert_eq!(first.branch, "persuader/groesse-aendern-000000000007");
        first.push().await.unwrap();
        assert!(!first.is_there(), "nothing was changed");
        assert!(!git(&bare, &["branch"]).unwrap().contains("persuader/"));

        commit(&first.folder, "b.txt");
        first.push().await.unwrap();
        assert!(first.is_there());
        let second =
            Checkout::create(&repository, temp.path().join("second"), "Größe ändern", run).await.unwrap();
        assert!(second.is_there() && second.folder.join("b.txt").is_file());
        commit(&second.folder, "c.txt");
        second.push().await.unwrap();
        // The one that has lost the run cannot overwrite that.
        commit(&first.folder, "d.txt");
        assert!(first.push().await.is_err());
        let files = |branch: &str| git(&bare, &["ls-tree", "--name-only", branch]).unwrap();
        assert!(files(&second.branch).contains("c.txt") && !files(&second.branch).contains("d.txt"));
        assert!(!files("main").contains("b.txt"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_in_the_repository_lead_nowhere_and_stay_links_there() {
        let temp = tempfile::tempdir().unwrap();
        let (bare, repository) = origin(temp.path());
        let checkout = Checkout::create(&repository, temp.path().join("run"), "Links", Uuid::from_u128(1));
        let checkout = checkout.await.unwrap();
        let link = checkout.folder.join("link");
        assert!(link.symlink_metadata().unwrap().is_file());
        assert_eq!(fs::read_to_string(link).unwrap(), "/etc/passwd");
        commit(&checkout.folder, "b.txt");
        checkout.push().await.unwrap();
        assert!(git(&bare, &["ls-tree", &checkout.branch, "link"]).unwrap().starts_with("120000"));
    }

    #[test]
    fn a_repository_names_its_token_and_never_holds_it() {
        let check = |value: serde_json::Value| {
            let repository: Repository = serde_json::from_value(value).unwrap();
            repository.check().map(|()| repository.shown())
        };
        let shown = check(serde_json::json!({ "url": "https://github.com/shop/app.git", "token": "PATH" }));
        assert_eq!(shown.unwrap(), "github.com/shop/app");
        assert_eq!(check(serde_json::json!({ "url": "git@host:shop/app.git" })).unwrap(), "host:shop/app");
        for wrong in [
            serde_json::json!({ "url": "https://u:secret@github.com/shop/app" }),
            serde_json::json!({ "url": "http://github.com/shop/app", "token": "PATH" }),
            serde_json::json!({ "url": "https://github.com/shop/app", "token": "NOT_SET_ANYWHERE" }),
            serde_json::json!({ "url": "--upload-pack=x" }),
        ] {
            assert!(check(wrong.clone()).is_err(), "{wrong}");
        }
        for (plain, coded) in [("a", "YQ=="), ("ab", "YWI="), ("abc", "YWJj"), ("x:y?~", "eDp5P34=")] {
            assert_eq!(base64(plain.as_bytes()), coded);
        }
    }
}
