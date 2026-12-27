//! Updates this server: loads a release, saves the database, brings the tables up to date and swaps the program.
//!
//! The old program goes on running until it is restarted, and works with the new tables, because migrations only
//! add. The same is true for the other servers with this database, so they can be updated one after another.

use crate::{
    backup,
    config::{Options, UpdateOptions},
    db::{Db, migrate},
};
use anyhow::{Context, Result, bail, ensure};
use flate2::read::GzDecoder;
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::Command;
use url::Url;

/// The target of this build, as in the names of the archives.
const TARGET: &str = env!("PERSUADER_SERVER_TARGET");
const PROGRAM: &str = if cfg!(windows) { "persuader-server.exe" } else { "persuader-server" };
/// The program without compression.
const MAX_SIZE: u64 = 1 << 30;

#[derive(Debug, Clone, Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: Url,
    /// `sha256:...`, computed by GitHub.
    digest: Option<String>,
}

/// A release that is newer than this program.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Available {
    pub version: String,
    pub url: String,
}

fn version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo accepts only such versions")
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent("persuader-server")
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()?)
}

async fn releases(source: &Url) -> Result<Vec<Release>> {
    let answer = client()?.get(source.clone()).send().await.context("could not ask for updates")?;
    let answer = answer.error_for_status().context("could not ask for updates")?;
    answer.json().await.context("the list of releases is not as expected")
}

/// The newest release, or the one with the version `wanted`.
fn choose(releases: Vec<Release>, wanted: Option<&Version>) -> Option<(Version, Release)> {
    releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| Some((Version::parse(&release.tag_name).ok()?, release)))
        .filter(|(version, release)| match wanted {
            Some(wanted) => version == wanted,
            None => !release.prerelease && version.pre.is_empty(),
        })
        .max_by(|(first, _), (second, _)| first.cmp(second))
}

pub async fn available(source: &Url) -> Result<Option<Available>> {
    let newest = choose(releases(source).await?, None).filter(|(newest, _)| *newest > version());
    Ok(newest.map(|(version, release)| Available { version: version.to_string(), url: release.html_url }))
}

pub async fn check(source: &Url) -> Result<()> {
    match available(source).await? {
        Some(found) => println!("version {} is available: {}", found.version, found.url),
        None => println!("{} is the newest version", version()),
    }
    Ok(())
}

pub async fn run(db: &Db, options: &Options, update: &UpdateOptions) -> Result<()> {
    let program = std::env::current_exe().context("could not find the program")?;
    let folder = program.parent().context("could not find the folder of the program")?;

    let (archive, expected) = match &update.file {
        Some(file) => {
            let archive =
                std::fs::read(file).with_context(|| format!("could not read {}", file.display()))?;
            (archive, None)
        }
        None => {
            let wanted = update.version.as_ref();
            let found = choose(releases(&options.update_url).await?, wanted);
            let Some((found, release)) = found else {
                match wanted {
                    Some(wanted) => bail!("there is no version {wanted}"),
                    None => bail!("there is no release yet"),
                }
            };
            if wanted.is_none() && found <= version() {
                println!("{} is the newest version", version());
                return Ok(());
            }
            println!("loading version {found}");
            (download(&release).await?, Some(found))
        }
    };

    // Next to the program, because it is moved there, and temporary folders often forbid running programs.
    let new = tempfile::Builder::new().prefix(".persuader-server-update-").tempdir_in(folder);
    let new = new.with_context(|| format!("may not write to {}", folder.display()))?;
    let candidate = new.path().join(PROGRAM);
    unpack(&archive, &candidate)?;
    let new_version = version_of(&candidate).await?;
    if let Some(expected) = expected {
        ensure!(new_version == expected, "the archive of version {expected} contains version {new_version}");
    }
    ensure!(
        new_version >= version() || update.version.is_some(),
        "version {new_version} is older than this one; name it with --version if you want it"
    );

    install(db, options, update, &candidate).await?;

    let old = program.with_file_name(format!("{PROGRAM}.old"));
    std::fs::copy(&program, &old).with_context(|| format!("could not write {}", old.display()))?;
    self_replace::self_replace(&candidate).context("could not swap the program")?;
    println!("installed version {new_version}, the old program is {}", old.display());
    match &update.restart {
        Some(command) => restart(command).await,
        None => {
            println!("restart the server now, and update the other servers with this database");
            Ok(())
        }
    }
}

/// The part that concerns the database. The new program does it, because only it knows its migrations.
async fn install(db: &Db, options: &Options, update: &UpdateOptions, candidate: &Path) -> Result<()> {
    let run = |arguments: &[&str]| {
        let mut command = Command::new(candidate);
        // The options may come from the command line of this program. An address there would be visible to others.
        command.args(arguments).env("PERSUADER_SERVER_DATABASE_URL", &options.database_url);
        command
    };
    let output = run(&["migrate", "--check", "--json"]).output().await?;
    ensure!(
        output.status.success(),
        "the new version cannot work with the database:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    #[derive(Deserialize)]
    struct Check {
        pending: Vec<String>,
    }
    let check: Check = serde_json::from_slice(&output.stdout).context("the new version does not answer")?;
    if check.pending.is_empty() {
        println!("the tables of the database stay as they are");
        return Ok(());
    }
    let saved = if update.no_backup || migrate::status(db).await?.applied.is_empty() {
        None
    } else {
        Some(save(db, &update.backup_dir).await?)
    };
    println!("updating the tables: {}", check.pending.join(", "));
    let status = run(&["migrate"]).status().await?;
    if !status.success() {
        let saved = saved.map(|path| format!(", the backup is {}", path.display())).unwrap_or_default();
        bail!("the tables could not be updated; this version stays and goes on working{saved}");
    }
    Ok(())
}

async fn save(db: &Db, folder: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(folder).with_context(|| format!("could not create {}", folder.display()))?;
    let name =
        format!("persuader-server-{}-{}.backup", version(), chrono::Utc::now().format("%Y%m%d-%H%M%S"));
    let path = std::path::absolute(folder.join(name))?;
    println!("saving the database to {}", path.display());
    backup::write(db, &path).await.context("could not save the database, nothing was changed")?;
    Ok(path)
}

async fn download(release: &Release) -> Result<Vec<u8>> {
    let name = format!("persuader-server-{TARGET}.tar.gz");
    let asset = release.assets.iter().find(|asset| asset.name == name);
    let asset = asset.with_context(|| format!("version {} has no {name}", release.tag_name))?;
    let expected = asset.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:"));
    let expected = expected.with_context(|| format!("the release does not name the checksum of {name}"))?;
    let answer = client()?.get(asset.browser_download_url.clone()).send().await?.error_for_status()?;
    let archive = answer.bytes().await.context("could not load the new version")?;
    ensure!(hex(&Sha256::digest(&archive)) == expected.to_lowercase(), "{name} has a wrong checksum");
    Ok(archive.into())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Takes only the program out of the archive, wherever it is in there.
fn unpack(archive: &[u8], target: &Path) -> Result<()> {
    let mut archive = tar::Archive::new(std::io::Read::take(GzDecoder::new(archive), MAX_SIZE));
    for entry in archive.entries().context("the archive cannot be read")? {
        let mut entry = entry.context("the archive cannot be read")?;
        let is_program = entry.path()?.file_name().is_some_and(|name| name == PROGRAM);
        if is_program && entry.header().entry_type().is_file() {
            let mut file = std::fs::File::create(target)?;
            std::io::copy(&mut entry, &mut file).context("the archive cannot be read")?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o755))?;
            }
            file.sync_all()?;
            return Ok(());
        }
    }
    bail!("the archive contains no {PROGRAM}")
}

/// Also shows that the program runs on this computer.
async fn version_of(program: &Path) -> Result<Version> {
    let output = Command::new(program).arg("--version").output().await;
    let output = output.context("the new version does not run on this computer")?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version =
        text.trim().strip_prefix("persuader-server ").and_then(|version| Version::parse(version).ok());
    version.with_context(|| {
        format!("the new version does not run on this computer: {}", String::from_utf8_lossy(&output.stderr))
    })
}

async fn restart(command: &str) -> Result<()> {
    println!("restarting: {command}");
    let (shell, option) = if cfg!(windows) { ("cmd", "/C") } else { ("sh", "-c") };
    let status = Command::new(shell).args([option, command]).status().await?;
    ensure!(status.success(), "the new version is installed, but the restart failed ({status})");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool) -> Release {
        Release {
            tag_name: tag.into(),
            html_url: format!("https://example.com/{tag}"),
            draft: false,
            prerelease,
            assets: vec![],
        }
    }

    #[test]
    fn the_newest_release_is_chosen() {
        let all = || {
            let mut draft = release("9.0.0", false);
            draft.draft = true;
            let mut all =
                vec![release("1.9.0", false), release("1.10.0", false), release("2.0.0-beta.1", true)];
            all.extend([release("nightly", false), draft]);
            all
        };
        let version = |wanted: Option<&str>| {
            let wanted = wanted.map(|wanted| Version::parse(wanted).unwrap());
            choose(all(), wanted.as_ref()).map(|(version, _)| version.to_string())
        };
        assert_eq!(version(None).as_deref(), Some("1.10.0"));
        assert_eq!(version(Some("2.0.0-beta.1")).as_deref(), Some("2.0.0-beta.1"));
        assert_eq!(version(Some("9.0.0")), None);
    }

    #[test]
    fn only_the_program_is_unpacked() {
        let folder = tempfile::tempdir().unwrap();
        let archive = |names: &[&str]| {
            let mut out = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), Default::default()));
            for name in names {
                let mut header = tar::Header::new_gnu();
                header.set_size(4);
                header.set_mode(0o644);
                out.append_data(&mut header, name, &b"code"[..]).unwrap();
            }
            out.into_inner().unwrap().finish().unwrap()
        };
        let target = folder.path().join("new");
        unpack(
            &archive(&["persuader-server-x/README.md", &format!("persuader-server-x/{PROGRAM}")]),
            &target,
        )
        .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"code");
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
        assert!(unpack(&archive(&["README.md"]), &target).is_err());
        assert!(unpack(b"something else", &target).is_err());
    }
}
