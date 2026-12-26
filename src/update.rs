//! Looks for a newer release on GitHub. Only runs if the user asks for it or turned it on.

use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

const LATEST: &str = "https://api.github.com/repos/yJulian/OpenApex/releases/latest";
pub const DOWNLOAD_PAGE: &str = "https://github.com/yJulian/OpenApex/releases/latest";

/// Result of a successful check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Update {
    Available(String),
    UpToDate,
    /// The project has no public release.
    NoRelease,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

/// Asks GitHub. Blocks for up to 15 seconds.
pub fn check() -> Result<Update> {
    // Windows includes curl; this saves a whole TLS stack in the executable.
    let curl = std::env::var_os("SystemRoot")
        .map(|root| std::path::Path::new(&root).join(r"System32\curl.exe"))
        .context("Windows directory not found")?;
    let mut command = Command::new(curl);
    command.args([
        "--silent",
        "--show-error",
        "--max-time",
        "15",
        "--proto",
        "=https",
        "--user-agent",
        "OpenApex",
        "--write-out",
        "\n%{http_code}",
        LATEST,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW
        command.creation_flags(0x0800_0000);
    }
    let output = command.output().context("cannot start curl")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    evaluate(
        &String::from_utf8_lossy(&output.stdout),
        env!("CARGO_PKG_VERSION"),
    )
}

/// `response` is the body followed by a line with the status code.
fn evaluate(response: &str, current: &str) -> Result<Update> {
    let (body, status) = response.rsplit_once('\n').context("empty reply")?;
    match status {
        "200" => {}
        "404" => return Ok(Update::NoRelease),
        _ => bail!("GitHub answered with status {status}"),
    }
    let release: Release = serde_json::from_str(body).context("unexpected reply")?;
    let latest = release.tag_name.trim_start_matches('v');
    let newer = parse(latest).context("unexpected version")? > parse(current).unwrap_or_default();
    Ok(if newer {
        Update::Available(latest.to_owned())
    } else {
        Update::UpToDate
    })
}

fn parse(version: &str) -> Option<[u32; 3]> {
    let mut parts = version.split('.').map(|part| part.parse().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_compared_as_numbers() {
        let check = |tag: &str| evaluate(&format!("{{\"tag_name\":\"{tag}\"}}\n200"), "0.9.0");
        assert_eq!(
            check("v0.10.0").unwrap(),
            Update::Available("0.10.0".into())
        );
        assert_eq!(check("v0.9.0").unwrap(), Update::UpToDate);
        assert_eq!(check("0.8.9").unwrap(), Update::UpToDate);
        assert!(check("nightly").is_err());
        assert_eq!(evaluate("{}\n404", "0.9.0").unwrap(), Update::NoRelease);
        assert!(evaluate("{}\n403", "0.9.0").is_err());
    }
}
