//! Getting a certificate from Let's Encrypt for whatever name is configured.
//!
//! Nothing here is specific to a deployment: the name, the contact address,
//! the DNS provider and its credential all come from the settings the frontend
//! writes. What is specific is the challenge type - DNS-01 - because a head
//! unit is never reachable from the internet, so the http challenge cannot
//! work and the dns one does not care.
//!
//! The work is done by `acme.sh` rather than an ACME library. The protocol is
//! the easy half; the hard half is talking to a DNS provider's API, and
//! acme.sh already speaks about a hundred and fifty of them. That trades a
//! library for a package, which `pi/install.sh` installs.

use std::path::{Path, PathBuf};

use crate::settings::CertificateSettings;

/// Where acme.sh might be, in the order worth trying: the packaged copy first,
/// then the one its own installer leaves in a home directory.
const CANDIDATES: [&str; 3] = [
    "/usr/bin/acme.sh",
    "/usr/local/bin/acme.sh",
    "/root/.acme.sh/acme.sh",
];

/// How long to let an issuance run. Most of it is waiting for a DNS record to
/// be visible to Let's Encrypt, which is out of our hands.
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// A certificate on disk, ready for the TLS listener.
pub struct Issued {
    pub cert: PathBuf,
    pub key: PathBuf,
}

/// Locate acme.sh, or explain what to install.
fn acme_sh() -> Result<PathBuf, String> {
    for candidate in CANDIDATES {
        let path = PathBuf::from(candidate);
        if path.is_file() {
            return Ok(path);
        }
    }
    Err("acme.sh is not installed; `apt install acme.sh` and try again".to_string())
}

/// Run acme.sh with the provider credential in the environment.
///
/// The credential is passed as an environment variable and never as an
/// argument, so it does not appear in the process list, and the command line
/// is safe to log.
async fn run(acme: &Path, args: &[&str], settings: &CertificateSettings) -> Result<String, String> {
    log::info!("acme.sh {}", args.join(" "));

    let mut command = tokio::process::Command::new(acme);
    command.args(args);
    command.env("CF_Token", &settings.dns_token);
    // acme.sh is a shell script that wants somewhere to keep its account key
    // and state; without this it picks a home directory that may not exist
    // under a system service.
    command.env("LE_WORKING_DIR", "/var/lib/tesbridge/acme");
    command.kill_on_drop(true);

    let output = tokio::time::timeout(TIMEOUT, command.output())
        .await
        .map_err(|_| format!("acme.sh did not finish within {:?}", TIMEOUT))?
        .map_err(|e| format!("cannot run {}: {e}", acme.display()))?;

    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    text.push_str(&String::from_utf8_lossy(&output.stderr));

    if output.status.success() {
        Ok(text)
    } else {
        // The tail is where acme.sh explains itself; the rest is progress.
        let tail: Vec<&str> = text.lines().rev().take(12).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        Err(format!(
            "acme.sh failed ({}):\n{}",
            output.status,
            tail.join("\n")
        ))
    }
}

/// Issue a certificate and install it where the TLS listener will find it.
///
/// Safe to call again: acme.sh keeps its own state and will not re-issue a
/// certificate that is still fresh, so a repeated press of the button in the
/// settings page costs nothing and does not spend a rate limit.
pub async fn issue(
    settings: &CertificateSettings,
    dir: &Path,
    reload_url: &str,
) -> Result<Issued, String> {
    settings.complete()?;
    let acme = acme_sh()?;

    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;

    let hostname = settings.hostname.trim();

    // acme.sh defaults to a different certificate authority, so Let's Encrypt
    // is asked for by name. Staging has its own directory and its own, far
    // more forgiving, rate limits.
    let server = if settings.staging {
        "letsencrypt_test"
    } else {
        "letsencrypt"
    };

    let mut args: Vec<&str> = vec![
        "--issue", "--dns", "dns_cf", "-d", hostname, "--server", server, "--force",
    ];
    let email = settings.email.trim();
    if !email.is_empty() {
        args.extend_from_slice(&["--accountemail", email]);
    }

    let log = run(&acme, &args, settings).await?;
    log::debug!("acme.sh issue output:\n{log}");

    let cert = dir.join("fullchain.pem");
    let key = dir.join("privkey.pem");

    // install-cert is what puts the files where we want them and records the
    // reload command for every future renewal, so this has to run even when
    // the certificate itself was already present.
    //
    // The reload command asks the bridge to re-read the files, and emphatically
    // does not restart it. install-cert runs the command there and then, so
    // restarting here would kill the very process waiting on acme.sh - and on
    // a renewal months later it would drop a phone session to install a
    // certificate the listener can swap without interrupting anything.
    let reload = format!("curl -sS -m 10 -X POST {reload_url}");
    let install = [
        "--install-cert",
        "-d",
        hostname,
        "--fullchain-file",
        cert.to_str().ok_or("certificate path is not utf-8")?,
        "--key-file",
        key.to_str().ok_or("key path is not utf-8")?,
        "--reloadcmd",
        &reload,
    ];
    run(&acme, &install, settings).await?;

    Ok(Issued { cert, key })
}

/// Where NetworkManager's shared-mode dnsmasq picks up extra configuration.
const DNSMASQ_DIR: &str = "/etc/NetworkManager/dnsmasq-shared.d";

/// Teach the access point to answer for the head unit's own name.
///
/// In the car there is no route to the internet, so there is no public DNS to
/// ask and the A record for the name is unreachable - the only resolver the
/// Tesla has is the one the Pi handed it over DHCP. This writes the name into
/// that resolver so it answers locally and authoritatively.
///
/// Returns whether the file changed, which is the only case worth acting on.
pub fn publish_hostname(hostname: &str, address: &str) -> Result<bool, String> {
    let hostname = hostname.trim();
    if hostname.is_empty() {
        return Ok(false);
    }

    let dir = Path::new(DNSMASQ_DIR);
    if !dir.is_dir() {
        // Not a NetworkManager machine, or no shared connection has ever run.
        // Worth saying once rather than failing: everything else still works,
        // the name just will not resolve without the internet.
        return Err(format!(
            "{DNSMASQ_DIR} does not exist, so {hostname} will only resolve where public dns does"
        ));
    }

    let path = dir.join("50-tesbridge.conf");
    // Built line by line rather than as one literal with continuations:
    // rustfmt collapses those and keeps the source indentation, which ends up
    // in the file.
    let wanted = [
        "# Written by tesbridge. The car has no route to the internet, so the",
        "# access point has to answer for the head unit's own name itself.",
        &format!("address=/{hostname}/{address}"),
        "",
    ]
    .join("\n");

    if std::fs::read_to_string(&path).is_ok_and(|existing| existing == wanted) {
        return Ok(false);
    }

    std::fs::write(&path, &wanted).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    log::info!("{hostname} now resolves to {address} on the access point");
    Ok(true)
}
