use std::io::Read;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use ed25519_dalek::{Signature, Verifier as _, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};

use crate::{MANIFEST_URL, SIGNATURE_URL, SIGNING_CONTEXT, UPDATE_PUBLIC_KEY, current_target};

const MAX_MANIFEST_BYTES: usize = 128 * 1024;
const MAX_SIGNATURE_BYTES: usize = 1024;
pub(crate) const MAX_ARTIFACT_BYTES: u64 = 256 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const TOTAL_TIMEOUT: Duration = Duration::from_secs(20);
const RELEASE_DOWNLOAD_PREFIX: &str = "https://github.com/Reddimus/kettle/releases/download";
pub(crate) const MAX_MANIFEST_AGE: Duration = Duration::from_secs(90 * 24 * 60 * 60);
pub(crate) const MAX_MANIFEST_FUTURE_SKEW: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("update request failed: {0}")]
    Request(String),
    #[error("update response exceeded the {0}-byte safety limit")]
    ResponseTooLarge(usize),
    #[error("the update manifest signature is malformed")]
    MalformedSignature,
    #[error("the update manifest signature is invalid")]
    InvalidSignature,
    #[error("the update manifest is malformed: {0}")]
    MalformedManifest(String),
    #[error("the signed update manifest is stale: {0}")]
    StaleManifest(String),
    #[error("the update was not derived from authenticated release metadata")]
    UnauthenticatedRelease,
    #[error("refusing to replace installed Kettle {installed} with {candidate}")]
    Rollback {
        candidate: Version,
        installed: Version,
    },
    #[error("unsupported update manifest schema {0}")]
    UnsupportedSchema(u32),
    #[error("the signed manifest has no artifact for {0}")]
    MissingTarget(String),
    #[error("self-update is not supported on this platform")]
    UnsupportedPlatform,
    #[error("invalid current kettle version {0:?}")]
    InvalidCurrentVersion(String),
    #[error("this kettle executable is not owned by the official installer: {0}")]
    UnmanagedInstall(String),
    #[error("another kettle update is already running")]
    UpdateLocked,
    /// A directory the update writes into lets someone else replace what is
    /// in it, so the update's own writes would refuse it part-way through.
    /// Found before anything is downloaded or changed.
    #[error("kettle cannot update this install safely: {0}")]
    UnsafeInstallDirectory(String),
    #[error(
        "downloaded artifact did not match its signed size (expected {expected}, got {actual})"
    )]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("downloaded artifact failed SHA-256 verification")]
    HashMismatch,
    #[error("unsafe or unsupported archive entry: {0}")]
    UnsafeArchive(String),
    #[error("the release archive is missing required file {0}")]
    MissingArchiveFile(String),
    #[error("update transaction failed: {0}")]
    Transaction(String),
    #[error("refusing to overwrite an unrecorded install path: {0}")]
    OccupiedInstallPath(std::path::PathBuf),
    /// A committed update waits for a process of its version to start and
    /// confirm it. A restart finishes it; it is not a failure.
    #[error(
        "committed update {target} is awaiting startup confirmation before its last-known-good backup is discarded"
    )]
    AwaitingRestart { target: String },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
}

/// The release page for a tag such as `v5.2.0`, or `None` for anything else,
/// so a tag read back from a file can never send the browser elsewhere.
pub fn release_url(tag: &str) -> Option<String> {
    let version = Version::parse(tag.strip_prefix('v')?).ok()?;
    Some(format!(
        "https://github.com/Reddimus/kettle/releases/tag/v{version}"
    ))
}

/// Signed stable-channel metadata. Unknown/new layouts require a schema bump so
/// an old updater fails closed instead of guessing at security-sensitive fields.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: u32,
    pub product: String,
    pub channel: String,
    pub version: String,
    pub tag: String,
    pub published_at: String,
    pub assets: Vec<ManifestAsset>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ManifestAsset {
    pub target: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: Version,
    pub tag: String,
    pub release_url: String,
    pub download_url: Option<String>,
    pub asset: Option<ManifestAsset>,
    pub(crate) signed_manifest: Option<SignedManifest>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignedManifest {
    pub(crate) manifest: String,
    pub(crate) signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckOutcome {
    UpdateAvailable(AvailableUpdate),
    UpToDate { latest: Version },
}

/// Production client. Its source and trust root deliberately have no environment
/// override; tests exercise custom feeds through a private constructor below.
pub struct FeedClient {
    manifest_url: String,
    signature_url: String,
    download_prefix: String,
    public_key: [u8; 32],
    agent: ureq::Agent,
}

impl Default for FeedClient {
    fn default() -> Self {
        Self::new()
    }
}

impl FeedClient {
    pub fn new() -> Self {
        Self::from_parts(
            MANIFEST_URL.to_string(),
            SIGNATURE_URL.to_string(),
            RELEASE_DOWNLOAD_PREFIX.to_string(),
            UPDATE_PUBLIC_KEY,
            Self::agent_config(TOTAL_TIMEOUT, ureq::Proxy::try_from_env()).into(),
        )
    }

    fn agent_config(feed_deadline: Duration, proxy: Option<ureq::Proxy>) -> ureq::config::Config {
        ureq::Agent::config_builder()
            .timeout_connect(Some(CONNECT_TIMEOUT))
            .timeout_send_request(Some(IO_TIMEOUT))
            .timeout_recv_response(Some(IO_TIMEOUT))
            .timeout_global(Some(feed_deadline))
            .max_redirects(5)
            .proxy(proxy)
            .build()
    }

    fn from_parts(
        manifest_url: String,
        signature_url: String,
        download_prefix: String,
        public_key: [u8; 32],
        agent: ureq::Agent,
    ) -> Self {
        Self {
            manifest_url,
            signature_url,
            download_prefix,
            public_key,
            agent,
        }
    }

    fn fetch_signed_manifest(&self) -> Result<(Manifest, SignedManifest), UpdateError> {
        let manifest = self.get_limited(&self.manifest_url, MAX_MANIFEST_BYTES)?;
        let signature = self.get_limited(&self.signature_url, MAX_SIGNATURE_BYTES)?;
        let verified = verify_manifest(&manifest, &signature, &self.public_key)?;
        let signed = SignedManifest {
            manifest: String::from_utf8(manifest)
                .map_err(|error| UpdateError::MalformedManifest(error.to_string()))?,
            signature: std::str::from_utf8(&signature)
                .map_err(|_| UpdateError::MalformedSignature)?
                .trim()
                .to_string(),
        };
        Ok((verified, signed))
    }

    pub fn check(&self, current: &str) -> Result<CheckOutcome, UpdateError> {
        self.check_at(current, SystemTime::now())
    }

    fn check_at(&self, current: &str, now: SystemTime) -> Result<CheckOutcome, UpdateError> {
        let (manifest, signed) = self.fetch_signed_manifest()?;
        validate_manifest_freshness(&manifest, now)?;
        evaluate_manifest(
            manifest,
            current,
            current_target(),
            &self.download_prefix,
            Some(signed),
        )
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub(crate) fn download_to<W: std::io::Write>(
        &self,
        update: &AvailableUpdate,
        mut output: W,
    ) -> Result<(), UpdateError> {
        let asset = update
            .asset
            .as_ref()
            .ok_or(UpdateError::UnsupportedPlatform)?;
        let download_url = update
            .download_url
            .as_deref()
            .ok_or(UpdateError::UnsupportedPlatform)?;
        if asset.size == 0 || asset.size > MAX_ARTIFACT_BYTES {
            return Err(UpdateError::MalformedManifest(
                "artifact size is outside the accepted range".to_string(),
            ));
        }
        let response = self
            .agent
            .get(download_url)
            .config()
            .timeout_global(Some(artifact_deadline(asset.size)))
            .build()
            .header("User-Agent", user_agent())
            .header("Accept", "application/octet-stream")
            .call()
            .map_err(|e| UpdateError::Request(e.to_string()))?;
        if let Some(length) = response
            .headers()
            .get("Content-Length")
            .and_then(|value| value.to_str().ok())
            && let Ok(length) = length.parse::<u64>()
            && length != asset.size
        {
            return Err(UpdateError::SizeMismatch {
                expected: asset.size,
                actual: length,
            });
        }
        let mut reader = response.into_body().into_reader().take(asset.size + 1);
        let actual = copy_artifact_body(&mut reader, &mut output)?;
        if actual != asset.size {
            return Err(UpdateError::SizeMismatch {
                expected: asset.size,
                actual,
            });
        }
        Ok(())
    }

    /// Download one update into the single bounded buffer that both the digest
    /// verifier and archive extractor consume. Keeping verified bytes off disk
    /// closes the remaining same-user in-place-overwrite window between two
    /// reads of a temporary archive inode.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn download_bytes(&self, update: &AvailableUpdate) -> Result<Vec<u8>, UpdateError> {
        let asset = update
            .asset
            .as_ref()
            .ok_or(UpdateError::UnsupportedPlatform)?;
        if asset.size == 0 || asset.size > MAX_ARTIFACT_BYTES {
            return Err(UpdateError::MalformedManifest(
                "artifact size is outside the accepted range".to_string(),
            ));
        }
        let capacity = usize::try_from(asset.size).map_err(|_| {
            UpdateError::MalformedManifest(
                "artifact size does not fit this platform's address space".to_string(),
            )
        })?;
        let reserve = capacity.checked_add(1).ok_or_else(|| {
            UpdateError::MalformedManifest(
                "artifact size does not fit this platform's address space".to_string(),
            )
        })?;
        let mut bytes = Vec::new();
        // One sentinel byte lets `download_to` detect an overlong body without
        // growing the Vec beyond this explicit signed-size-derived bound.
        bytes.try_reserve_exact(reserve).map_err(|error| {
            UpdateError::Io(std::io::Error::other(format!(
                "could not reserve the signed {capacity}-byte update buffer plus sentinel: {error}"
            )))
        })?;
        self.download_to(update, &mut bytes)?;
        Ok(bytes)
    }

    fn get_limited(&self, url: &str, limit: usize) -> Result<Vec<u8>, UpdateError> {
        let response = self
            .agent
            .get(url)
            .header("User-Agent", user_agent())
            .header("Accept", "application/octet-stream")
            .call()
            .map_err(|e| UpdateError::Request(e.to_string()))?;
        if let Some(length) = response
            .headers()
            .get("Content-Length")
            .and_then(|value| value.to_str().ok())
            && let Ok(length) = length.parse::<usize>()
            && length > limit
        {
            return Err(UpdateError::ResponseTooLarge(limit));
        }
        let mut bytes = Vec::new();
        response
            .into_body()
            .into_reader()
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > limit {
            return Err(UpdateError::ResponseTooLarge(limit));
        }
        Ok(bytes)
    }

    #[cfg(test)]
    fn for_test(base: &str, public_key: [u8; 32], feed_deadline: Duration) -> Self {
        let base = base.trim_end_matches('/');
        Self::from_parts(
            format!("{base}/manifest"),
            format!("{base}/signature"),
            format!("{base}/download"),
            public_key,
            Self::agent_config(feed_deadline, None).into(),
        )
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn artifact_deadline(size: u64) -> Duration {
    TOTAL_TIMEOUT + Duration::from_secs(size / (64 * 1024))
}

fn evaluate_manifest(
    manifest: Manifest,
    current: &str,
    target: Option<&str>,
    download_prefix: &str,
    signed_manifest: Option<SignedManifest>,
) -> Result<CheckOutcome, UpdateError> {
    let latest = Version::parse(&manifest.version)
        .map_err(|e| UpdateError::MalformedManifest(format!("invalid version: {e}")))?;
    let current = Version::parse(current)
        .map_err(|_| UpdateError::InvalidCurrentVersion(current.to_string()))?;
    if latest <= current {
        return Ok(CheckOutcome::UpToDate { latest });
    }

    // Windows stopped being published in 4.0.0, but a 3.x client still asks for
    // `x86_64-pc-windows-msvc`. An error would only reach a log line and tell
    // the user nothing, so a 4.0.0 or later manifest without that target gets
    // the same result as a build with no target. The newer version is still
    // announced with a release URL, and only the in-place download is
    // unavailable. Any other missing target still fails closed.
    // Installation re-verifies the signed manifest, resolves `current_target()`
    // against it again, and requires the selected asset to match. The installer
    // also rejects a missing `update.asset` before download, so this
    // announcement-only result cannot install anything.
    let asset = match target {
        None => None,
        Some(target) => match manifest
            .assets
            .iter()
            .find(|asset| asset.target == target)
            .cloned()
        {
            Some(asset) => Some(asset),
            None if target == "x86_64-pc-windows-msvc" && latest.major >= 4 => None,
            None => return Err(UpdateError::MissingTarget(target.to_string())),
        },
    };
    let prefix = download_prefix.trim_end_matches('/');
    let download_url = asset
        .as_ref()
        .map(|asset| format!("{}/{}/{}", prefix, manifest.tag, asset.name));
    Ok(CheckOutcome::UpdateAvailable(AvailableUpdate {
        version: latest,
        release_url: release_url(&manifest.tag).ok_or_else(|| {
            UpdateError::MalformedManifest("the release tag is not a version".into())
        })?,
        download_url,
        tag: manifest.tag,
        asset,
        signed_manifest,
    }))
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub(crate) fn reverify_available_update(
    update: &AvailableUpdate,
    public_key: &[u8; 32],
    now: SystemTime,
) -> Result<Manifest, UpdateError> {
    let signed = update
        .signed_manifest
        .as_ref()
        .ok_or(UpdateError::UnauthenticatedRelease)?;
    let manifest = verify_manifest(
        signed.manifest.as_bytes(),
        signed.signature.as_bytes(),
        public_key,
    )?;
    validate_manifest_freshness(&manifest, now)?;
    let version = Version::parse(&manifest.version)
        .map_err(|error| UpdateError::MalformedManifest(error.to_string()))?;
    let target = current_target().ok_or(UpdateError::UnsupportedPlatform)?;
    let asset = manifest
        .assets
        .iter()
        .find(|asset| asset.target == target)
        .ok_or_else(|| UpdateError::MissingTarget(target.to_string()))?;
    if version != update.version
        || manifest.tag != update.tag
        || update.asset.as_ref() != Some(asset)
    {
        return Err(UpdateError::MalformedManifest(
            "selected update does not match its signed manifest".into(),
        ));
    }
    Ok(manifest)
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub(crate) fn require_strict_upgrade(
    candidate: &Version,
    installed: &Version,
) -> Result<(), UpdateError> {
    if candidate <= installed {
        return Err(UpdateError::Rollback {
            candidate: candidate.clone(),
            installed: installed.clone(),
        });
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
fn copy_artifact_body(
    reader: &mut impl Read,
    output: &mut impl std::io::Write,
) -> Result<u64, UpdateError> {
    let mut buffer = [0u8; 8192];
    let mut total = 0;
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => return Ok(total),
            Ok(count) => count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(UpdateError::Request(error.to_string())),
        };
        output.write_all(&buffer[..count])?;
        total += count as u64;
    }
}

fn user_agent() -> &'static str {
    concat!(
        "kettle/",
        env!("CARGO_PKG_VERSION"),
        " (+https://github.com/Reddimus/kettle)"
    )
}

pub fn verify_manifest(
    manifest_bytes: &[u8],
    signature_text: &[u8],
    public_key: &[u8; 32],
) -> Result<Manifest, UpdateError> {
    if manifest_bytes.is_empty() || manifest_bytes.len() > MAX_MANIFEST_BYTES {
        return Err(UpdateError::ResponseTooLarge(MAX_MANIFEST_BYTES));
    }
    let signature_text = std::str::from_utf8(signature_text)
        .map_err(|_| UpdateError::MalformedSignature)?
        .trim();
    let signature_bytes = base64::engine::general_purpose::STANDARD
        .decode(signature_text)
        .map_err(|_| UpdateError::MalformedSignature)?;
    let signature =
        Signature::from_slice(&signature_bytes).map_err(|_| UpdateError::MalformedSignature)?;
    let key = VerifyingKey::from_bytes(public_key).map_err(|_| UpdateError::InvalidSignature)?;
    let mut signed = Vec::with_capacity(SIGNING_CONTEXT.len() + manifest_bytes.len());
    signed.extend_from_slice(SIGNING_CONTEXT);
    signed.extend_from_slice(manifest_bytes);
    key.verify(&signed, &signature)
        .map_err(|_| UpdateError::InvalidSignature)?;

    let manifest: Manifest = serde_json::from_slice(manifest_bytes)
        .map_err(|e| UpdateError::MalformedManifest(e.to_string()))?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

fn validate_manifest(manifest: &Manifest) -> Result<(), UpdateError> {
    if manifest.schema != 1 {
        return Err(UpdateError::UnsupportedSchema(manifest.schema));
    }
    if manifest.product != "kettle" || manifest.channel != "stable" {
        return Err(UpdateError::MalformedManifest(
            "unexpected product or channel".to_string(),
        ));
    }
    let version = Version::parse(&manifest.version)
        .map_err(|e| UpdateError::MalformedManifest(format!("invalid version: {e}")))?;
    if !version.pre.is_empty() || !version.build.is_empty() || manifest.tag != format!("v{version}")
    {
        return Err(UpdateError::MalformedManifest(
            "stable version and tag do not agree".to_string(),
        ));
    }
    if parse_rfc3339_seconds(&manifest.published_at).is_none() || manifest.assets.is_empty() {
        return Err(UpdateError::MalformedManifest(
            "published_at must be an RFC 3339 timestamp and assets are required".to_string(),
        ));
    }
    let mut targets = std::collections::HashSet::new();
    let mut names = std::collections::HashSet::new();
    for asset in &manifest.assets {
        if !targets.insert(asset.target.as_str()) || !names.insert(asset.name.as_str()) {
            return Err(UpdateError::MalformedManifest(
                "asset targets and names must be unique".to_string(),
            ));
        }
        if asset.size == 0 || asset.size > MAX_ARTIFACT_BYTES {
            return Err(UpdateError::MalformedManifest(
                "artifact size is outside the accepted range".to_string(),
            ));
        }
        if asset.name.contains('/')
            || asset.name.contains('\\')
            || asset.name.contains("..")
            || !asset.name.starts_with("kettle-")
        {
            return Err(UpdateError::MalformedManifest(
                "artifact name is unsafe".to_string(),
            ));
        }
        if asset.sha256.len() != 64
            || !asset
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(UpdateError::MalformedManifest(
                "artifact SHA-256 must be lowercase hexadecimal".to_string(),
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_manifest_freshness(
    manifest: &Manifest,
    now: SystemTime,
) -> Result<(), UpdateError> {
    let published = parse_rfc3339_seconds(&manifest.published_at).ok_or_else(|| {
        UpdateError::MalformedManifest("published_at must be an RFC 3339 timestamp".into())
    })?;
    let now = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| UpdateError::StaleManifest("system clock predates Unix epoch".into()))?
        .as_secs();
    let published = u64::try_from(published)
        .map_err(|_| UpdateError::MalformedManifest("published_at predates Unix epoch".into()))?;
    if published > now.saturating_add(MAX_MANIFEST_FUTURE_SKEW.as_secs()) {
        return Err(UpdateError::StaleManifest(format!(
            "published_at {} is too far in the future",
            manifest.published_at
        )));
    }
    if now.saturating_sub(published) > MAX_MANIFEST_AGE.as_secs() {
        return Err(UpdateError::StaleManifest(format!(
            "published_at {} is older than {} days",
            manifest.published_at,
            MAX_MANIFEST_AGE.as_secs() / 86_400
        )));
    }
    Ok(())
}

fn parse_rfc3339_seconds(value: &str) -> Option<i64> {
    let (date, time_and_zone) = value.split_once('T')?;
    let digits = |field: &str| field.bytes().all(|byte| byte.is_ascii_digit());
    if date.len() != 10
        || date.as_bytes().get(4) != Some(&b'-')
        || date.as_bytes().get(7) != Some(&b'-')
        || !digits(date.get(0..4)?)
        || !digits(date.get(5..7)?)
        || !digits(date.get(8..10)?)
    {
        return None;
    }
    let year = date.get(0..4)?.parse::<i64>().ok()?;
    let month = date.get(5..7)?.parse::<u32>().ok()?;
    let day = date.get(8..10)?.parse::<u32>().ok()?;
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = [
        31,
        28 + u32::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if day == 0 || day > month_days[usize::try_from(month - 1).ok()?] {
        return None;
    }

    let (time, offset_seconds) = if let Some(time) = time_and_zone.strip_suffix('Z') {
        (time, 0_i64)
    } else {
        let zone_at = time_and_zone.rfind(['+', '-'])?;
        let (time, zone) = time_and_zone.split_at(zone_at);
        if zone.len() != 6 || zone.as_bytes().get(3) != Some(&b':') {
            return None;
        }
        if !digits(zone.get(1..3)?) || !digits(zone.get(4..6)?) {
            return None;
        }
        let hours = zone.get(1..3)?.parse::<i64>().ok()?;
        let minutes = zone.get(4..6)?.parse::<i64>().ok()?;
        if !(0..=23).contains(&hours) || !(0..=59).contains(&minutes) {
            return None;
        }
        let magnitude = hours
            .checked_mul(3600)?
            .checked_add(minutes.checked_mul(60)?)?;
        let offset = if zone.starts_with('+') {
            magnitude
        } else if zone.starts_with('-') {
            -magnitude
        } else {
            return None;
        };
        (time, offset)
    };
    let clock = time.split_once('.').map_or(time, |(clock, fraction)| {
        if fraction.is_empty()
            || fraction.len() > 9
            || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        {
            ""
        } else {
            clock
        }
    });
    if clock.len() != 8
        || clock.as_bytes().get(2) != Some(&b':')
        || clock.as_bytes().get(5) != Some(&b':')
        || !digits(clock.get(0..2)?)
        || !digits(clock.get(3..5)?)
        || !digits(clock.get(6..8)?)
    {
        return None;
    }
    let hour = clock.get(0..2)?.parse::<i64>().ok()?;
    let minute = clock.get(3..5)?.parse::<i64>().ok()?;
    let second = clock.get(6..8)?.parse::<i64>().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return None;
    }

    let adjusted_year = year - i64::from(month <= 2);
    let era = adjusted_year.div_euclid(400);
    let year_of_era = adjusted_year - era * 400;
    let shifted_month = i64::from(month) + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    days.checked_mul(86_400)?
        .checked_add(hour.checked_mul(3600)?)?
        .checked_add(minute.checked_mul(60)?)?
        .checked_add(second)?
        .checked_sub(offset_seconds)
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::sync::Arc;

    use ed25519_dalek::{Signer as _, SigningKey};

    use super::*;

    const TEST_SECRET: [u8; 32] = [7; 32];

    fn manifest() -> Manifest {
        Manifest {
            schema: 1,
            product: "kettle".into(),
            channel: "stable".into(),
            version: "99.0.0".into(),
            tag: "v99.0.0".into(),
            published_at: "2026-07-11T00:00:00Z".into(),
            assets: vec![ManifestAsset {
                target: current_target().unwrap_or("unsupported-test").into(),
                name: "kettle-test.tar.gz".into(),
                size: 4,
                sha256: "a".repeat(64),
            }],
        }
    }

    fn signed_manifest() -> (Vec<u8>, Vec<u8>, [u8; 32]) {
        let bytes = serde_json::to_vec(&manifest()).unwrap();
        let key = SigningKey::from_bytes(&TEST_SECRET);
        let mut payload = SIGNING_CONTEXT.to_vec();
        payload.extend_from_slice(&bytes);
        let signature = key.sign(&payload);
        let encoded = base64::engine::general_purpose::STANDARD
            .encode(signature.to_bytes())
            .into_bytes();
        (bytes, encoded, key.verifying_key().to_bytes())
    }

    /// Every shipped target resolves its own asset out of the four-entry
    /// manifest, and no other.
    ///
    /// Deployed clients pick their asset by exact target match and ignore the
    /// rest, so adding `universal-apple-darwin` to a three-entry feed must reach
    /// nobody else. This test runs that lookup rather than arguing from a `find`
    /// call. `deny_unknown_fields` does not cover it, since it governs object
    /// keys, not array length.
    #[test]
    fn a_fourth_target_leaves_the_other_three_alone() {
        let released = [
            ("x86_64-pc-windows-msvc", "kettle-windows-x86_64.zip"),
            ("x86_64-unknown-linux-gnu", "kettle-linux-x86_64.tar.gz"),
            ("aarch64-unknown-linux-gnu", "kettle-linux-aarch64.tar.gz"),
            ("universal-apple-darwin", "kettle-macos-universal.zip"),
        ];
        let manifest = Manifest {
            schema: 1,
            product: "kettle".into(),
            channel: "stable".into(),
            version: "99.0.0".into(),
            tag: "v99.0.0".into(),
            published_at: "2026-07-11T00:00:00Z".into(),
            assets: released
                .iter()
                .enumerate()
                .map(|(i, (target, name))| ManifestAsset {
                    target: (*target).into(),
                    name: (*name).into(),
                    size: 4 + i as u64,
                    sha256: "a".repeat(64),
                })
                .collect(),
        };

        // Round-trip through the wire format the clients actually read, so
        // `deny_unknown_fields` sees the four-entry array too.
        let decoded: Manifest =
            serde_json::from_slice(&serde_json::to_vec(&manifest).unwrap()).unwrap();
        assert_eq!(decoded, manifest);

        for (target, name) in released {
            let asset = decoded
                .assets
                .iter()
                .find(|asset| asset.target == target)
                .unwrap_or_else(|| panic!("{target} must resolve its own asset"));
            assert_eq!(asset.name, name, "{target} resolved the wrong archive");
        }

        assert!(
            decoded
                .assets
                .iter()
                .all(|asset| asset.target != "aarch64-apple-darwin"),
            "the universal archive is one manifest entry, not a per-arch pair"
        );
    }

    #[test]
    fn authentic_manifest_verifies_before_parsing() {
        let (bytes, signature, public) = signed_manifest();
        assert_eq!(
            verify_manifest(&bytes, &signature, &public).unwrap(),
            manifest()
        );

        let mut tampered = bytes;
        tampered[0] ^= 1;
        assert!(matches!(
            verify_manifest(&tampered, &signature, &public),
            Err(UpdateError::InvalidSignature)
        ));

        for (len, refused) in [
            (0, true),
            (MAX_MANIFEST_BYTES, false),
            (MAX_MANIFEST_BYTES + 1, true),
        ] {
            let result = verify_manifest(&vec![b' '; len], &signature, &public);
            assert_eq!(
                matches!(result, Err(UpdateError::ResponseTooLarge(_))),
                refused,
                "{len}-byte manifest"
            );
        }
    }

    #[test]
    fn manifest_validation_rejects_ambiguous_assets() {
        let mut bad = manifest();
        bad.assets.push(bad.assets[0].clone());
        assert!(validate_manifest(&bad).is_err());
        bad = manifest();
        bad.assets[0].name = "../kettle.exe".into();
        assert!(validate_manifest(&bad).is_err());
        bad = manifest();
        bad.tag = "v99.0.1".into();
        assert!(validate_manifest(&bad).is_err());

        // Each row breaks exactly one rule.
        let rejected: [fn(&mut Manifest); 7] = [
            |m| m.product = "other".into(),
            |m| {
                m.version = "99.0.0-rc.1".into();
                m.tag = "v99.0.0-rc.1".into();
            },
            |m| m.assets.clear(),
            |m| m.assets[0].size = 0,
            |m| m.assets[0].size = MAX_ARTIFACT_BYTES + 1,
            |m| m.assets[0].name = "kettle-a\\b.tar.gz".into(),
            |m| m.assets[0].name = "kettle-..tar.gz".into(),
        ];
        for change in rejected {
            let mut bad = manifest();
            change(&mut bad);
            assert!(validate_manifest(&bad).is_err(), "{bad:?}");
        }
        let mut largest = manifest();
        largest.assets[0].size = MAX_ARTIFACT_BYTES;
        validate_manifest(&largest).unwrap();
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn reverify_rejects_an_update_that_differs_from_its_signed_manifest() {
        let (bytes, signature, public) = signed_manifest();
        let signed = SignedManifest {
            manifest: String::from_utf8(bytes).unwrap(),
            signature: String::from_utf8(signature).unwrap(),
        };
        let CheckOutcome::UpdateAvailable(update) = evaluate_manifest(
            manifest(),
            "1.0.0",
            current_target(),
            "https://example.invalid",
            Some(signed),
        )
        .unwrap() else {
            panic!("expected newer release");
        };
        let published = parse_rfc3339_seconds(&manifest().published_at).unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(u64::try_from(published).unwrap());
        assert_eq!(
            reverify_available_update(&update, &public, now).unwrap(),
            manifest()
        );

        let mut older = update.clone();
        older.version = Version::new(98, 0, 0);
        let mut retagged = update.clone();
        retagged.tag = "v98.0.0".into();
        let mut swapped = update;
        swapped.asset.as_mut().unwrap().sha256 = "b".repeat(64);
        for changed in [older, retagged, swapped] {
            assert!(matches!(
                reverify_available_update(&changed, &public, now),
                Err(UpdateError::MalformedManifest(_))
            ));
        }
    }

    #[test]
    fn unsupported_platform_still_discovers_a_signed_release() {
        let outcome =
            evaluate_manifest(manifest(), "1.0.0", None, "https://example.invalid", None).unwrap();
        let CheckOutcome::UpdateAvailable(update) = outcome else {
            panic!("expected newer release");
        };
        assert!(update.asset.is_none());
        assert!(update.download_url.is_none());
    }

    #[test]
    fn a_retired_target_still_discovers_a_signed_release() {
        // Windows was retired in 4.0.0, so a client built before that still
        // asks for a target the manifest no longer names. That must announce
        // the newer release with its URL rather than failing the check, which
        // the UI would only log.
        let mut without_windows = manifest();
        without_windows.version = "4.0.0".into();
        without_windows.tag = "v4.0.0".into();
        without_windows.assets.clear();
        let outcome = evaluate_manifest(
            without_windows,
            "1.0.0",
            Some("x86_64-pc-windows-msvc"),
            "https://example.invalid",
            None,
        )
        .expect("a manifest without this target must not fail the check");
        let CheckOutcome::UpdateAvailable(update) = outcome else {
            panic!("expected newer release");
        };
        // No artifact for a retired platform, so nothing can install in place,
        // but the user is still told a newer version exists and where it is.
        assert!(update.asset.is_none());
        assert!(update.download_url.is_none());
        assert!(update.release_url.contains("/releases/tag/"));
    }

    #[test]
    fn a_missing_windows_target_before_retirement_still_fails_closed() {
        let target = "x86_64-pc-windows-msvc";
        let mut without_windows = manifest();
        without_windows.version = "3.3.0".into();
        without_windows.tag = "v3.3.0".into();
        without_windows.assets.clear();
        let outcome = evaluate_manifest(
            without_windows,
            "3.2.1",
            Some(target),
            "https://example.invalid",
            None,
        );
        assert!(matches!(
            outcome,
            Err(UpdateError::MissingTarget(missing)) if missing == target
        ));
    }

    #[test]
    fn a_missing_supported_target_still_fails_closed() {
        let target = "x86_64-unknown-linux-gnu";
        let mut without_target = manifest();
        without_target.assets.clear();
        let outcome = evaluate_manifest(
            without_target,
            "1.0.0",
            Some(target),
            "https://example.invalid",
            None,
        );
        assert!(matches!(
            outcome,
            Err(UpdateError::MissingTarget(missing)) if missing == target
        ));
    }

    #[test]
    fn signed_feed_check_is_hermetic() {
        let (manifest_body, signature, public) = signed_manifest();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let manifest_bytes = Arc::new(manifest_body);
        let signature = Arc::new(signature);
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 2048];
                let n = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..n]);
                let body = if request.starts_with("GET /manifest ") {
                    manifest_bytes.as_slice()
                } else {
                    signature.as_slice()
                };
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        let client = FeedClient::for_test(&format!("http://{addr}"), public, TOTAL_TIMEOUT);
        let published = parse_rfc3339_seconds(&manifest().published_at).unwrap();
        let now = UNIX_EPOCH + Duration::from_secs(u64::try_from(published).unwrap());
        let outcome = client.check_at("1.0.0", now).unwrap();
        assert!(matches!(outcome, CheckOutcome::UpdateAvailable(_)));
        server.join().unwrap();
    }

    fn with_http_response(response: &'static [u8], check: impl FnOnce(FeedClient, String)) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut request = [0_u8; 8192];
            let count = stream.read(&mut request).unwrap();
            assert!(count > 0);
            // The client can close immediately after rejecting the headers.
            let _ = stream.write_all(response);
        });
        check(FeedClient::for_test(&base, [0; 32], TOTAL_TIMEOUT), base);
        server.join().unwrap();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn artifact_download_outlasts_the_feed_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let artifact_size = 2 * 1024 * 1024;
        let server = std::thread::spawn(move || {
            let accept_deadline = std::time::Instant::now() + Duration::from_secs(4);
            for (size, chunk_size) in [(artifact_size, 128 * 1024), (64 * 1024, 4 * 1024)] {
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(
                                std::time::Instant::now() < accept_deadline,
                                "missing HTTP request"
                            );
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(error) => panic!("could not accept HTTP request: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = [0_u8; 2048];
                assert!(stream.read(&mut request).unwrap() > 0);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                let chunk = vec![b'a'; chunk_size];
                for _ in 0..size / chunk_size {
                    std::thread::sleep(Duration::from_millis(125));
                    if stream.write_all(&chunk).is_err() {
                        break;
                    }
                }
            }
        });
        let client = FeedClient::for_test(&base, [0; 32], Duration::from_secs(1));
        let update = artifact_at(&base, artifact_size as u64);

        let artifact = client.download_bytes(&update);
        let small_fetch = client.get_limited(&client.manifest_url, MAX_MANIFEST_BYTES);
        server.join().unwrap();
        assert_eq!(artifact.unwrap(), vec![b'a'; artifact_size]);
        let Err(UpdateError::Io(error)) = small_fetch else {
            panic!("expected the small response body to time out: {small_fetch:?}");
        };
        assert!(
            matches!(
                error
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<ureq::Error>()),
                Some(ureq::Error::Timeout(ureq::Timeout::Global))
            ),
            "{error:?}"
        );
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    fn artifact_at(base: &str, size: u64) -> AvailableUpdate {
        let mut asset = manifest().assets.remove(0);
        asset.size = size;
        AvailableUpdate {
            version: Version::new(99, 0, 0),
            tag: "v99.0.0".into(),
            release_url: String::new(),
            download_url: Some(format!("{base}/artifact")),
            asset: Some(asset),
            signed_manifest: None,
        }
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn artifact_deadline_scales_with_the_signed_size() {
        assert_eq!(artifact_deadline(1), Duration::from_secs(20));
        assert_eq!(
            artifact_deadline(MAX_ARTIFACT_BYTES),
            Duration::from_secs(20 + 4096)
        );
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn artifact_request_overrides_only_the_global_timeout() {
        use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
        use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

        #[derive(Debug)]
        struct CheckTimeouts;

        impl Resolver for CheckTimeouts {
            fn resolve(
                &self,
                uri: &ureq::http::Uri,
                config: &ureq::config::Config,
                _: NextTimeout,
            ) -> Result<ResolvedSocketAddrs, ureq::Error> {
                let timeouts = config.timeouts();
                let expected = if uri.path() == "/artifact" { 52 } else { 20 };
                assert_eq!(timeouts.global, Some(Duration::from_secs(expected)));
                assert_eq!(timeouts.connect, Some(Duration::from_secs(5)));
                assert_eq!(timeouts.send_request, Some(Duration::from_secs(10)));
                assert_eq!(timeouts.recv_response, Some(Duration::from_secs(10)));
                Err(ureq::Error::HostNotFound)
            }
        }

        let base = "http://localhost";
        let mut client = FeedClient::for_test(base, [0; 32], TOTAL_TIMEOUT);
        client.agent = ureq::Agent::with_parts(
            FeedClient::agent_config(TOTAL_TIMEOUT, None),
            DefaultConnector::default(),
            CheckTimeouts,
        );
        let update = artifact_at(base, 2 * 1024 * 1024);
        assert!(matches!(
            client.download_to(&update, std::io::sink()),
            Err(UpdateError::Request(_))
        ));
        assert!(matches!(
            client.get_limited(&client.manifest_url, MAX_MANIFEST_BYTES),
            Err(UpdateError::Request(_))
        ));
    }

    #[test]
    fn artifact_body_preserves_local_filesystem_errors() {
        struct FullDisk;
        impl std::io::Write for FullDisk {
            fn write(&mut self, _bytes: &[u8]) -> std::io::Result<usize> {
                Err(std::io::Error::from(std::io::ErrorKind::StorageFull))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let error = copy_artifact_body(&mut &b"body"[..], &mut FullDisk).unwrap_err();
        assert!(
            matches!(error, UpdateError::Io(error) if error.kind() == std::io::ErrorKind::StorageFull)
        );
    }

    #[test]
    fn interrupted_artifact_bodies_are_transport_errors() {
        struct Body(bool);
        impl Read for Body {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.0 {
                    return Err(std::io::Error::from(std::io::ErrorKind::ConnectionReset));
                }
                self.0 = true;
                out[..2].copy_from_slice(b"12");
                Ok(2)
            }
        }
        let mut output = Vec::new();
        let error = copy_artifact_body(&mut Body(false), &mut output).unwrap_err();
        assert_eq!(output, b"12");
        assert!(
            matches!(error, UpdateError::Request(_)),
            "interrupted response bodies must be transport failures: {error:?}"
        );
    }

    #[test]
    fn http_status_and_stream_limits_fail_closed() {
        for response in [
            &b"HTTP/1.1 404 Not Found\r\nContent-Length: 4\r\nConnection: close\r\n\r\nnope"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\n123456789"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\n12345\r\n0\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n12"[..],
        ] {
            with_http_response(response, |client, url| {
                let result = client.get_limited(&url, 4);
                if response.starts_with(b"HTTP/1.1 404") {
                    assert!(matches!(result, Err(UpdateError::Request(_))));
                } else if response.ends_with(b"\r\n\r\n12") {
                    assert!(matches!(result, Err(UpdateError::Io(_))));
                } else {
                    assert!(matches!(result, Err(UpdateError::ResponseTooLarge(4))));
                }
            });
        }
        with_http_response(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n4\r\nabcd\r\n0\r\n\r\n",
            |client, url| assert_eq!(client.get_limited(&url, 4).unwrap(), b"abcd"),
        );
    }

    #[test]
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    fn artifact_download_enforces_signed_size() {
        for response in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\n12345"[..],
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\n12345\r\n0\r\n\r\n"[..],
            &b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n1234"[..],
        ] {
            with_http_response(response, |client, url| {
                let update = AvailableUpdate {
                    version: Version::new(99, 0, 0),
                    tag: "v99.0.0".into(),
                    release_url: String::new(),
                    download_url: Some(url),
                    asset: manifest().assets.into_iter().next(),
                    signed_manifest: None,
                };
                let mut bytes = Vec::new();
                let result = client.download_to(&update, &mut bytes);
                if response.ends_with(b"\r\n\r\n1234") {
                    result.unwrap();
                    assert_eq!(bytes, b"1234");
                } else {
                    assert!(matches!(result, Err(UpdateError::SizeMismatch { expected: 4, actual: 5 })));
                    assert!(bytes.len() <= 5, "read beyond the signed-size sentinel");
                }
            });
        }
    }

    #[test]
    fn signed_manifest_timestamp_is_strict_and_bounded() {
        let cases = [
            ("1970-01-01T00:00:00Z", 0),
            ("2000-02-29T12:34:56.123456789+02:30", 951_818_696),
            ("2026-07-11T00:00:00-07:00", 1_783_753_200),
        ];
        for (timestamp, expected) in cases {
            assert_eq!(
                parse_rfc3339_seconds(timestamp),
                Some(expected),
                "{timestamp}"
            );
        }
        for invalid in [
            "",
            "2026-07-11T-1:00:00Z",
            "2026-07-11T+1:00:00Z",
            "2026-07-11T00:-1:00Z",
            "2026-07-11T00:+1:00Z",
            "2026-07-11T00:00:-1Z",
            "2026-07-11T00:00:+1Z",
            "2026-+7-11T00:00:00Z",
            "2026-07-+1T00:00:00Z",
            "2026-07-11T00:00:00+-1:00",
            "2026-07-11T00:00:00+00:+1",
            "2026-02-29T00:00:00Z",
            "2026-07-11 00:00:00Z",
            "2026-07-11T24:00:00Z",
            "2026-07-11T00:00:00",
            "2026-07-11T00:00:00.0000000000Z",
        ] {
            assert_eq!(parse_rfc3339_seconds(invalid), None, "accepted {invalid}");
        }
    }

    #[test]
    fn signed_manifest_freshness_rejects_expired_and_future_metadata() {
        let mut candidate = manifest();
        candidate.published_at = "2026-07-11T00:00:00Z".into();
        let published =
            u64::try_from(parse_rfc3339_seconds(&candidate.published_at).unwrap()).unwrap();
        validate_manifest_freshness(&candidate, UNIX_EPOCH + Duration::from_secs(published))
            .unwrap();

        let stale = UNIX_EPOCH + Duration::from_secs(published + MAX_MANIFEST_AGE.as_secs() + 1);
        assert!(matches!(
            validate_manifest_freshness(&candidate, stale),
            Err(UpdateError::StaleManifest(_))
        ));

        let before_publication =
            UNIX_EPOCH + Duration::from_secs(published - MAX_MANIFEST_FUTURE_SKEW.as_secs() - 1);
        assert!(matches!(
            validate_manifest_freshness(&candidate, before_publication),
            Err(UpdateError::StaleManifest(_))
        ));
    }

    #[cfg(any(windows, target_os = "linux"))]
    #[test]
    fn pending_update_versions_must_be_strictly_newer() {
        let installed = Version::new(2, 45, 0);
        require_strict_upgrade(&Version::new(2, 46, 0), &installed).unwrap();
        for candidate in [Version::new(2, 45, 0), Version::new(2, 44, 0)] {
            assert!(matches!(
                require_strict_upgrade(&candidate, &installed),
                Err(UpdateError::Rollback { .. })
            ));
        }
    }
}
