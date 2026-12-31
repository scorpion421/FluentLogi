//! Where OpenLogi's update feeds live on the update host.
//!
//! The host serves one directory per [`UpdateChannel`]. The app reads the
//! built-in engine's manifest from it, packaging stamps the Sparkle feed URL
//! from it, and xtask writes both feeds for it. All of them derive the
//! location here, so the URL an installed app reads and the feed xtask writes
//! for that URL cannot drift apart. xtask stages the channel files in the
//! same layout, and the release workflow copies the staged tree to the host
//! as it is.

use serde::{Deserialize, Serialize};

/// File name of the built-in update engine's manifest in a channel's
/// directory.
pub const MANIFEST_FILE_NAME: &str = "latest.json";

/// Default base URL of FluentLogi's signed static update feed.
pub const DEFAULT_UPDATE_BASE_URL: &str =
    "https://raw.githubusercontent.com/scorpion421/FluentLogi/update-feed";

/// Effective update host base URL compiled into this binary (`OPENLOGI_UPDATE_BASE_URL`
/// when overridden at build time, otherwise [`DEFAULT_UPDATE_BASE_URL`]).
#[must_use]
pub const fn effective_update_base_url() -> &'static str {
    match option_env!("OPENLOGI_UPDATE_BASE_URL") {
        Some(url) if !url.is_empty() => url,
        _ => DEFAULT_UPDATE_BASE_URL,
    }
}

/// A release channel: the set of releases an installation is offered.
///
/// Settings persist the channel a user picks by its name, for example
/// `update_channel = "beta"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    /// Final releases, tagged `vX.Y.Z`.
    Stable,
    /// Pre-releases, tagged `vX.Y.Z-beta.N`. Its manifest offers the newest
    /// beta, or the newest stable release when that one is newer.
    Beta,
}

impl UpdateChannel {
    /// Every channel, in the order Settings offers them.
    pub const ALL: [Self; 2] = [Self::Stable, Self::Beta];

    /// The channel an installation follows: `chosen`, the one the user picked,
    /// or else the channel of `running_version`. Without a pick, a pre-release
    /// such as `0.8.17-beta.12` follows beta and a final release follows
    /// stable, so an unpicked beta that updates to a final release follows
    /// stable from then on. A picked channel stays until the user changes it.
    /// Every reader of the channel decides it here.
    #[must_use]
    pub fn followed(chosen: Option<Self>, running_version: &str) -> Self {
        chosen.unwrap_or_else(|| Self::of_version(running_version))
    }

    /// The channel `version` comes from: a semantic-version pre-release is a
    /// beta. The pre-release starts at the first `-` before any `+`, because
    /// build metadata may contain `-` too.
    fn of_version(version: &str) -> Self {
        let without_build = version.split_once('+').map_or(version, |(head, _)| head);
        if without_build.contains('-') {
            Self::Beta
        } else {
            Self::Stable
        }
    }

    /// The channel's name, as the feed layout and the feeds themselves spell
    /// it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    /// This channel's directory, relative to the root of the update host.
    /// Every feed of the channel is a file directly inside it.
    #[must_use]
    pub fn dir(self) -> String {
        format!("channels/{}", self.as_str())
    }

    /// URL of this channel's directory ([`Self::dir`]) on the update host at
    /// `base_url`. Trailing slashes on `base_url` are dropped, so
    /// `https://host/` and `https://host` name the same directory.
    #[must_use]
    pub fn dir_url(self, base_url: &str) -> String {
        format!("{}/{}", base_url.trim_end_matches('/'), self.dir())
    }

    /// URL of the built-in update engine's manifest for this channel on the
    /// update host at `base_url`.
    #[must_use]
    pub fn manifest_url(self, base_url: &str) -> String {
        format!("{}/{MANIFEST_FILE_NAME}", self.dir_url(base_url))
    }
}

#[derive(Deserialize)]
struct ManifestVersionProbe {
    version: String,
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedSemVer<'a> {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<&'a str>,
}

impl<'a> ParsedSemVer<'a> {
    fn parse(raw: &'a str) -> Option<Self> {
        let trimmed = raw.trim();
        let trimmed = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        let without_build = trimmed.split_once('+').map_or(trimmed, |(head, _)| head);
        let (core, pre) = match without_build.split_once('-') {
            Some((core, pre)) => {
                if pre.is_empty() {
                    return None;
                }
                (core, Some(pre))
            }
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parse_numeric_part(parts.next()?)?;
        let minor = parse_numeric_part(parts.next()?)?;
        let patch = parse_numeric_part(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        if let Some(pre_str) = pre {
            for ident in pre_str.split('.') {
                if ident.is_empty()
                    || !ident
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return None;
                }
            }
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

fn parse_numeric_part(part: &str) -> Option<u64> {
    if part.is_empty() || (part.len() > 1 && part.starts_with('0')) {
        return None;
    }
    part.parse::<u64>().ok()
}

fn cmp_prerelease(lhs: Option<&str>, rhs: Option<&str>) -> core::cmp::Ordering {
    use core::cmp::Ordering;
    match (lhs, rhs) {
        (None, None) => Ordering::Equal,
        // Normal version has higher precedence than a pre-release version (SemVer 2.0.0 section 11).
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => {
            let mut a_iter = a.split('.');
            let mut b_iter = b.split('.');
            loop {
                match (a_iter.next(), b_iter.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(ai), Some(bi)) => {
                        let ord = match (parse_numeric_part(ai), parse_numeric_part(bi)) {
                            (Some(an), Some(bn)) => an.cmp(&bn),
                            (Some(_), None) => Ordering::Less,
                            (None, Some(_)) => Ordering::Greater,
                            (None, None) => ai.cmp(bi),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                }
            }
        }
    }
}

/// Normalize a SemVer string by trimming whitespace and stripping an optional
/// leading `v` or `V` prefix, returning `None` if `raw` is not valid SemVer 2.0.0.
#[must_use]
pub fn normalize_semver(raw: &str) -> Option<String> {
    let _ = ParsedSemVer::parse(raw)?;
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    Some(stripped.to_owned())
}

/// Return `true` when `candidate` is strictly newer than `running` according to
/// SemVer 2.0.0 precedence rules.
#[must_use]
pub fn is_newer_semver(candidate: &str, running: &str) -> bool {
    let (Some(cand), Some(curr)) = (ParsedSemVer::parse(candidate), ParsedSemVer::parse(running))
    else {
        return false;
    };
    match (cand.major, cand.minor, cand.patch).cmp(&(curr.major, curr.minor, curr.patch)) {
        core::cmp::Ordering::Greater => true,
        core::cmp::Ordering::Less => false,
        core::cmp::Ordering::Equal => {
            cmp_prerelease(cand.pre, curr.pre) == core::cmp::Ordering::Greater
        }
    }
}

/// Parse a `latest.json` update manifest and return its normalized version string
/// (without leading `v`) when it is strictly newer than `running_version`.
#[must_use]
pub fn parse_manifest_newer_version(manifest_json: &str, running_version: &str) -> Option<String> {
    let parsed: ManifestVersionProbe = serde_json::from_str(manifest_json).ok()?;
    if is_newer_semver(&parsed.version, running_version) {
        normalize_semver(&parsed.version)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::UpdateChannel;

    #[test]
    fn each_channel_reads_its_own_directory_on_the_host() {
        assert_eq!(UpdateChannel::Beta.dir(), "channels/beta");
        assert_eq!(
            UpdateChannel::Stable.dir_url("https://updates.openlogi.org"),
            "https://updates.openlogi.org/channels/stable"
        );
        assert_eq!(
            UpdateChannel::Stable.manifest_url("https://mirror.example.org/"),
            "https://mirror.example.org/channels/stable/latest.json"
        );
        assert_eq!(
            UpdateChannel::Beta.manifest_url("https://updates.openlogi.org"),
            "https://updates.openlogi.org/channels/beta/latest.json"
        );
    }

    #[test]
    fn a_chosen_channel_wins_over_the_running_version() {
        for version in ["0.8.16", "0.8.17-beta.12"] {
            for channel in UpdateChannel::ALL {
                assert_eq!(UpdateChannel::followed(Some(channel), version), channel);
            }
        }
    }

    #[test]
    fn without_a_choice_a_pre_release_follows_beta() {
        for (version, channel) in [
            ("0.8.16", UpdateChannel::Stable),
            ("0.8.16+build-7", UpdateChannel::Stable),
            ("0.8.17-beta.12", UpdateChannel::Beta),
            ("0.8.17-beta.12+build-7", UpdateChannel::Beta),
        ] {
            assert_eq!(UpdateChannel::followed(None, version), channel, "{version}");
        }
    }

    #[test]
    fn a_base_url_with_a_path_keeps_it() {
        assert_eq!(
            UpdateChannel::Stable.manifest_url("https://cdn.example.org/openlogi//"),
            "https://cdn.example.org/openlogi/channels/stable/latest.json"
        );
    }

    #[test]
    fn semver_comparison_and_manifest_probe_follow_semver_2_precedence() {
        use super::{is_newer_semver, parse_manifest_newer_version};

        assert!(is_newer_semver("v0.16.0-beta.2", "0.16.0-beta.1"));
        assert!(is_newer_semver("0.16.0-beta.10", "0.16.0-beta.2"));
        assert!(is_newer_semver("0.16.0", "0.16.0-beta.99"));
        assert!(is_newer_semver("v0.16.1", "0.16.0"));
        assert!(!is_newer_semver("v0.16.0-beta.2", "0.16.0-beta.2"));
        assert!(!is_newer_semver("0.16.0-beta.1", "0.16.0-beta.2"));
        assert!(!is_newer_semver("0.11.0", "0.16.0-beta.1"));
        assert!(!is_newer_semver("not-semver", "0.16.0"));

        let newer_manifest = r#"{"schema_version":1,"version":"v0.16.0-beta.2","assets":[]}"#;
        assert_eq!(
            parse_manifest_newer_version(newer_manifest, "0.16.0-beta.1").as_deref(),
            Some("0.16.0-beta.2")
        );
        assert_eq!(
            parse_manifest_newer_version(newer_manifest, "0.16.0-beta.2"),
            None
        );
        assert_eq!(
            parse_manifest_newer_version(newer_manifest, "0.16.0"),
            None
        );
    }
}
