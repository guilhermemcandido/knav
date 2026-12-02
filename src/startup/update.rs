//! `knav update`: replaces this binary with the latest GitHub release when newer, or
//! with a rebuild of the same version when its checksum differs from this binary's,
//! listing the commits in between.
//! Uses `curl` rather than an HTTP client crate for this one command.

use anyhow::{Context as _, Result};

use std::io::Write;

use sha2::{Digest, Sha256};

const REPO: &str = "guilhermemcandido/knav";

/// The commit this binary was built from, set by build.rs (empty when unknown).
const COMMIT: &str = env!("KNAV_COMMIT");

/// How many commit subjects "What's new" lists before saying how many more.
const MAX_CHANGES: usize = 12;

/// Colours for a terminal, nothing when piped or with NO_COLOR set.
struct Paint(bool);

impl Paint {
    fn detect() -> Self {
        use std::io::IsTerminal;
        Paint(std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none())
    }

    fn wrap(&self, code: &str, text: &str) -> String {
        if self.0 { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_string() }
    }

    fn ok(&self, text: &str) -> String {
        self.wrap("32", text)
    }

    fn bold(&self, text: &str) -> String {
        self.wrap("1", text)
    }

    fn dim(&self, text: &str) -> String {
        self.wrap("2", text)
    }

    fn accent(&self, text: &str) -> String {
        self.wrap("36", text)
    }

    /// Replaces the line being drawn, for a step that finished.
    fn done(&self, text: &str) {
        let clear = if self.0 { "\r\x1b[2K" } else { "" };
        println!("{clear}  {} {text}", self.ok("✔"));
    }

    /// A step in progress, replaced by `done` when it finishes.
    fn working(&self, text: &str) {
        if self.0 {
            print!("  {} {text}", self.dim("…"));
            let _ = std::io::stdout().flush();
        }
    }
}

/// `0.1.0 · af347e2`, or just the version when the commit is unknown.
pub(crate) fn build_name(version: &str, commit: &str) -> String {
    match short(commit) {
        "" => version.to_string(),
        sha => format!("{version} · {sha}"),
    }
}

/// Compares two `1.2.3` versions (a `-rc1` or `+build` suffix is ignored), or `None` when
/// either isn't one.
fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let parts = |v: &str| -> Option<Vec<u64>> { v.split(['-', '+']).next()?.split('.').map(|p| p.parse().ok()).collect() };
    let (a, b) = (parts(a)?, parts(b)?);
    // `1.2` equals `1.2.0`.
    let len = a.len().max(b.len());
    let pad = |mut v: Vec<u64>| {
        v.resize(len, 0);
        v
    };
    Some(pad(a).cmp(&pad(b)))
}

fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

/// Runs the update, and on failure says why on a red line, like the steps that worked.
pub(crate) fn run(auto_yes: bool) -> Result<()> {
    let paint = Paint::detect();
    if let Err(error) = update(&paint, auto_yes) {
        let clear = if paint.0 { "\r\x1b[2K" } else { "" };
        eprintln!("{clear}  {} {error:#}", paint.wrap("31", "✘"));
        std::process::exit(1);
    }
    Ok(())
}

fn update(paint: &Paint, auto_yes: bool) -> Result<()> {
    let current = env!("CARGO_PKG_VERSION");
    paint.working("Checking for updates");
    let release = latest_release()?;
    let latest = release.tag.clone();
    let target = target_triple().with_context(|| format!("no prebuilt binary for {}/{}; reinstall with `cargo install --git https://github.com/{REPO}`", std::env::consts::OS, std::env::consts::ARCH))?;
    let exe = running_exe()?;
    let checksum = download(&format!("https://github.com/{REPO}/releases/download/{latest}/knav-{target}.sha256"))?;
    // Releases before this was added have no commit file.
    let latest_commit = download(&format!("https://github.com/{REPO}/releases/download/{latest}/knav-commit")).map(|b| String::from_utf8_lossy(&b).trim().to_string()).unwrap_or_default();
    // Strictly newer only: an older latest release is never offered as an update.
    let order = compare_versions(version(&latest), current);
    let new_version = order.map_or(version(&latest) != current, |o| o == std::cmp::Ordering::Greater);
    if paint.0 {
        print!("\r\x1b[2K");
    }
    if order == Some(std::cmp::Ordering::Less) {
        paint.done(&format!("knav {} is newer than the latest release ({})", paint.bold(&build_name(current, COMMIT)), version(&latest)));
        return Ok(());
    }
    // The same commit counts too: a local build of it never matches byte for byte.
    let same_commit = !COMMIT.is_empty() && COMMIT == latest_commit;
    if !new_version && (same_commit || same_build(&exe, &checksum)) {
        paint.done(&format!("knav {} is up to date", paint.bold(&build_name(current, COMMIT))));
        return Ok(());
    }
    let compared = compare(COMMIT, &latest_commit);
    // A local build past the release: nothing to update to.
    if !new_version && compared.as_ref().is_some_and(|c| c.ahead) {
        paint.done(&format!("knav {} is newer than the latest build ({})", paint.bold(&build_name(current, COMMIT)), short(&latest_commit)));
        return Ok(());
    }

    println!();
    println!("  {}  {}", paint.dim("Current"), build_name(current, COMMIT));
    // Without a comparison (a commit GitHub doesn't have yet) the order is unknown.
    let note = match (new_version, &compared) {
        (true, _) => "new version",
        (false, Some(_)) => "newer build",
        (false, None) => "different build",
    };
    println!("  {}   {}  {}", paint.dim("Latest"), paint.bold(&build_name(version(&latest), &latest_commit)), paint.accent(note));
    let changes = compared.map(|c| c.subjects).unwrap_or_else(|| release_notes(&release.body));
    if !changes.is_empty() {
        println!();
        println!("  {}", paint.bold("What's new"));
        for line in changes.iter().take(MAX_CHANGES) {
            println!("    {} {line}", paint.accent("•"));
        }
        if changes.len() > MAX_CHANGES {
            println!("    {}", paint.dim(&format!("and {} more", changes.len() - MAX_CHANGES)));
        }
    }
    println!();
    if !auto_yes && !confirm(&format!("  Update now? {} ", paint.dim("[y/N]")))? {
        return Ok(());
    }
    refuse_if_package_managed(&exe)?;

    paint.working(&format!("Downloading knav-{target}"));
    let bytes = download(&format!("https://github.com/{REPO}/releases/download/{latest}/knav-{target}"))?;
    paint.done(&format!("Downloaded {}", paint.dim(&megabytes(bytes.len()))));
    verify(&bytes, &checksum)?;
    paint.done("Checksum verified");
    replace_running_binary(&exe, &bytes)?;
    paint.done(&format!("{} {} {} → {}", paint.ok(&paint.bold("Update installed")), paint.dim("·"), build_name(current, COMMIT), paint.bold(&build_name(version(&latest), &latest_commit))));
    println!("    {}", paint.dim("Run knav again to use it."));
    Ok(())
}

fn megabytes(bytes: usize) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

/// How the running build relates to the release's: the commit subjects in between,
/// newest first, and whether the running one is ahead.
struct Compared {
    subjects: Vec<String>,
    ahead: bool,
}

/// `None` when either commit is unknown or GitHub can't say.
fn compare(from: &str, to: &str) -> Option<Compared> {
    if from.is_empty() || to.is_empty() || from == to {
        return None;
    }
    let body = download(&format!("https://api.github.com/repos/{REPO}/compare/{from}...{to}")).ok()?;
    compared_from_json(&body)
}

fn compared_from_json(body: &[u8]) -> Option<Compared> {
    let json: serde_json::Value = serde_json::from_slice(body).ok()?;
    let ahead = json.get("status").and_then(|s| s.as_str()) == Some("behind");
    let commits = json.get("commits")?.as_array()?;
    let mut subjects: Vec<String> = commits.iter().filter_map(|c| c.get("commit")?.get("message")?.as_str()).filter_map(|m| m.lines().next()).map(str::to_string).collect();
    subjects.reverse();
    Some(Compared { subjects, ahead })
}

/// The bullet lines of a release's notes, for when commits can't be compared.
fn release_notes(body: &str) -> Vec<String> {
    body.lines().filter_map(|l| l.trim().strip_prefix("* ").or_else(|| l.trim().strip_prefix("- "))).map(|l| l.split(" by @").next().unwrap_or(l).to_string()).collect()
}

struct Release {
    tag: String,
    body: String,
}

/// The tag a release is fetched at, without its leading `v` (`v0.2.0` -> `0.2.0`).
fn version(tag: &str) -> &str {
    tag.trim_start_matches('v')
}

/// The `<arch>-<os>` part of the release asset name for this platform.
fn target_triple() -> Option<&'static str> {
    triple_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// The name `.github/workflows/release.yml` gives each target it builds.
fn triple_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-musl"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-musl"),
        _ => None,
    }
}

/// The release GitHub reports as the latest, e.g. `v0.2.0`, with its notes. When the API
/// refuses (rate limit), the tag comes from where github.com redirects `releases/latest`.
fn latest_release() -> Result<Release> {
    let body = match download(&format!("https://api.github.com/repos/{REPO}/releases/latest")) {
        Ok(body) => body,
        Err(api_error) => return latest_tag_by_redirect().map(|tag| Release { tag, body: String::new() }).map_err(|_| api_error),
    };
    let tag = tag_from_release_json(&body)?;
    let notes = serde_json::from_slice::<serde_json::Value>(&body).ok().and_then(|j| j.get("body")?.as_str().map(String::from)).unwrap_or_default();
    Ok(Release { tag, body: notes })
}

fn latest_tag_by_redirect() -> Result<String> {
    let output = std::process::Command::new("curl")
        .args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "10", "--max-time", "30", "-o", "/dev/null", "-w", "%{url_effective}"])
        .arg(format!("https://github.com/{REPO}/releases/latest"))
        .output()
        .context("couldn't run curl (is it installed?)")?;
    let url = String::from_utf8_lossy(&output.stdout);
    tag_from_release_url(url.trim()).context("couldn't find the latest release")
}

fn tag_from_release_url(url: &str) -> Option<String> {
    url.rsplit_once("/releases/tag/").map(|(_, tag)| tag.to_string()).filter(|t| !t.is_empty() && !t.contains('/'))
}

fn tag_from_release_json(body: &[u8]) -> Result<String> {
    let json: serde_json::Value = serde_json::from_slice(body).context("couldn't read GitHub's response")?;
    json.get("tag_name").and_then(|t| t.as_str()).map(str::to_string).context("GitHub's response had no tag_name (rate limited, or there is no release yet)")
}

fn download(url: &str) -> Result<Vec<u8>> {
    use std::io::Write as _;
    use std::process::Stdio;
    let mut curl = std::process::Command::new("curl");
    // HTTPS only, even across redirects, and no connection that can hang for ever.
    curl.args(["-fsSL", "--proto", "=https", "--proto-redir", "=https", "--connect-timeout", "10", "--max-time", "120", url]);
    // GitHub's API allows far more requests with a token than anonymously. The header goes in
    // on stdin, so the token is never in the process list.
    let api = url.starts_with("https://api.github.com/");
    let token = if api { ["GITHUB_TOKEN", "GH_TOKEN"].iter().find_map(|k| std::env::var(k).ok().filter(|t| !t.is_empty())) } else { None };
    if token.is_some() {
        curl.args(["-H", "@-"]).stdin(Stdio::piped());
    }
    let mut child = curl.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("couldn't run curl (is it installed?)")?;
    if let (Some(token), Some(mut stdin)) = (token, child.stdin.take()) {
        writeln!(stdin, "Authorization: Bearer {token}").ok();
    }
    let output = child.wait_with_output().context("couldn't run curl (is it installed?)")?;
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        // Only a 403 or 429 from the API says rate limiting; anything else says what happened.
        if api && (why.contains("403") || why.contains("429")) {
            anyhow::bail!("couldn't download {url} (GitHub is rate limiting this address; set GITHUB_TOKEN or try again later)");
        }
        anyhow::bail!("couldn't download {url} ({})", why.trim().lines().last().unwrap_or("no reason given"));
    }
    Ok(output.stdout)
}

/// Checks `bytes` against a `<hex>  <name>` checksum file's first field.
fn verify(bytes: &[u8], checksum_file: &[u8]) -> Result<()> {
    let text = String::from_utf8_lossy(checksum_file);
    let expected = text.split_whitespace().next().context("empty checksum file")?;
    let actual = hex_sha256(bytes);
    if actual != expected.to_lowercase() {
        anyhow::bail!("checksum mismatch (expected {expected}, got {actual}); not installing");
    }
    Ok(())
}

/// Whether the running binary is the one the release's checksum file describes.
fn same_build(exe: &std::path::Path, checksum_file: &[u8]) -> bool {
    std::fs::read(exe).is_ok_and(|bytes| verify(&bytes, checksum_file).is_ok())
}

fn hex_sha256(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn confirm(prompt: &str) -> Result<bool> {
    print!("{prompt}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(matches!(line.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn running_exe() -> Result<std::path::PathBuf> {
    let exe = std::env::current_exe().context("couldn't find the running binary's path")?;
    Ok(exe.canonicalize().unwrap_or(exe))
}

/// Refuses a binary under a package manager's directory: that manager should update it.
fn refuse_if_package_managed(exe: &std::path::Path) -> Result<()> {
    let path = exe.to_string_lossy();
    if path.contains("/Cellar/") || path.contains("/homebrew/") {
        anyhow::bail!("knav was installed with Homebrew; run `brew upgrade knav` instead");
    }
    if path.contains("/nix/store/") {
        anyhow::bail!("knav was installed with Nix; update it through your Nix config instead");
    }
    Ok(())
}

/// Writes `bytes` beside `exe` and renames over it. On Unix a rename only repoints the
/// directory entry, so this is safe while `exe` is running.
fn replace_running_binary(exe: &std::path::Path, bytes: &[u8]) -> Result<()> {
    let dir = exe.parent().context("the running binary has no parent directory")?;
    // A name of its own, created new, so it can't follow a planted link or clash with another update.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    let tmp = dir.join(format!(".knav-update-{}-{nanos}", std::process::id()));
    let written = (|| -> Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o755);
        }
        let mut file = options.open(&tmp).with_context(|| format!("couldn't write to {} (try `sudo knav update`?)", dir.display()))?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    let replaced = written.and_then(|()| std::fs::rename(&tmp, exe).with_context(|| format!("couldn't replace {}", exe.display())));
    if replaced.is_err() {
        std::fs::remove_file(&tmp).ok();
    }
    replaced
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically_and_an_older_release_is_not_an_update() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_versions("0.2.0", "0.1.0"), Some(Greater));
        assert_eq!(compare_versions("0.10.0", "0.9.0"), Some(Greater));
        assert_eq!(compare_versions("0.2.0", "0.3.0"), Some(Less));
        assert_eq!(compare_versions("1.2", "1.2.0"), Some(Equal));
        assert_eq!(compare_versions("0.2.0-rc1", "0.2.0"), Some(Equal));
        assert_eq!(compare_versions("nightly", "0.2.0"), None);
    }

    #[test]
    fn the_new_binary_goes_in_beside_the_old_one_and_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("knav-update-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("knav");
        std::fs::write(&exe, b"old").unwrap();
        replace_running_binary(&exe, b"new").unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left.len(), 1, "{left:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_tag_is_read_from_the_releases_api_shape() {
        let body = br#"{"tag_name": "v0.2.0", "name": "v0.2.0"}"#;
        assert_eq!(tag_from_release_json(body).unwrap(), "v0.2.0");
    }

    #[test]
    fn the_tag_is_read_from_the_latest_release_redirect() {
        assert_eq!(tag_from_release_url("https://github.com/o/knav/releases/tag/v0.1.0").as_deref(), Some("v0.1.0"));
        assert_eq!(tag_from_release_url("https://github.com/o/knav/releases"), None);
    }

    #[test]
    fn a_response_with_no_tag_is_an_error() {
        assert!(tag_from_release_json(b"{}").is_err());
        assert!(tag_from_release_json(b"not json").is_err());
    }

    #[test]
    fn what_changed_is_read_newest_first_from_a_compare() {
        let body = br#"{"status": "ahead", "commits": [
            {"sha": "a1", "commit": {"message": "Add rollout history\n\nwith details"}},
            {"sha": "b2", "commit": {"message": "Fix the header"}}]}"#;
        let compared = compared_from_json(body).unwrap();
        assert_eq!(compared.subjects, ["Fix the header", "Add rollout history"]);
        assert!(!compared.ahead);
    }

    #[test]
    fn a_build_past_the_release_is_ahead() {
        // GitHub compares from this build to the release's: "behind" means the release is.
        let compared = compared_from_json(br#"{"status": "behind", "commits": []}"#).unwrap();
        assert!(compared.ahead && compared.subjects.is_empty());
    }

    #[test]
    fn release_notes_keep_their_bullets_without_authors() {
        let body = "## What's Changed\n* Add debug containers by @someone in #4\n- Fix scaling\n\n**Full Changelog**: x";
        assert_eq!(release_notes(body), ["Add debug containers", "Fix scaling"]);
    }

    #[test]
    fn a_build_is_named_by_version_and_short_commit() {
        assert_eq!(build_name("0.1.0", "dd79c24f00aa"), "0.1.0 · dd79c24");
        assert_eq!(build_name("0.1.0", ""), "0.1.0");
    }

    #[test]
    fn version_strips_the_leading_v() {
        assert_eq!(version("v0.2.0"), "0.2.0");
    }

    #[test]
    fn a_matching_checksum_passes_and_a_wrong_one_does_not() {
        let bytes = b"the binary";
        let good = format!("{}  knav-x86_64-unknown-linux-musl", hex_sha256(bytes));
        assert!(verify(bytes, good.as_bytes()).is_ok());
        assert!(verify(bytes, b"0000000000000000000000000000000000000000000000000000000000000000  x").is_err());
    }

    #[test]
    fn the_running_binary_matches_only_its_own_checksum() {
        let exe = std::env::temp_dir().join(format!("knav-same-build-{}", std::process::id()));
        std::fs::write(&exe, b"build one").unwrap();
        let own = format!("{}  knav", hex_sha256(b"build one"));
        let other = format!("{}  knav", hex_sha256(b"build two"));
        assert!(same_build(&exe, own.as_bytes()));
        assert!(!same_build(&exe, other.as_bytes()));
        std::fs::remove_file(exe).unwrap();
    }

    #[test]
    fn a_homebrew_or_nix_path_refuses_to_self_update() {
        assert!(refuse_if_package_managed(std::path::Path::new("/opt/homebrew/Cellar/knav/0.1.0/bin/knav")).is_err());
        assert!(refuse_if_package_managed(std::path::Path::new("/nix/store/abc/bin/knav")).is_err());
        assert!(refuse_if_package_managed(std::path::Path::new("/home/me/.local/bin/knav")).is_ok());
    }

    #[test]
    fn every_target_the_workflow_builds_has_a_triple_and_others_do_not() {
        for (os, arch) in [("macos", "aarch64"), ("macos", "x86_64"), ("linux", "x86_64"), ("linux", "aarch64")] {
            assert!(triple_for(os, arch).is_some());
        }
        assert!(triple_for("windows", "x86_64").is_none());
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// Against the real GitHub API, read-only: `cargo test live_update -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_latest_tag_parses() {
        let tag = latest_release().unwrap().tag;
        println!("latest release: {tag}");
        assert!(tag.starts_with('v'));
    }
}
