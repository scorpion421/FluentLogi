//! Windows-only minisign signing and static `latest.json` update feed builder
//! for FluentLogi GitHub Releases.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context as _, Result, bail};
use clap::Parser;
use gpui_updater_release::{MinisignKey, MinisignOptions};
use openlogi_core::brand::APP_ID;
use openlogi_core::update_feed::{MANIFEST_FILE_NAME, UpdateChannel};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2_hasher::Sha2Hasher;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::support::release_tag::ReleaseTag;

const DEFAULT_GITHUB_REPO: &str = "scorpion421/FluentLogi";
const WINDOWS_MINIMUM_OS_VERSION: &str = "10.0";

#[derive(Parser)]
pub(crate) struct Args {
    /// Generate a new unencrypted minisign secret key at this path and print
    /// its base64 public key to stdout.
    #[arg(long)]
    generate_key: Option<PathBuf>,
    /// Allow `--generate-key` to overwrite an existing key file.
    #[arg(long)]
    force: bool,
    /// Directory containing packaged Windows release artifacts.
    #[arg(long, default_value = "dist")]
    dist: PathBuf,
    /// Path to the minisign secret key file used to sign release artifacts.
    #[arg(long)]
    key_file: Option<PathBuf>,
    /// Optional base64 minisign public key to verify `--key-file` against.
    #[arg(long)]
    expect_public_key: Option<String>,
    /// Release tag, for example `v0.12.2-beta.1` or `v0.12.2`.
    #[arg(long, env = "GITHUB_REF_NAME")]
    tag: Option<String>,
    /// Explicit release channel override (`stable` or `beta`). When omitted,
    /// inferred from `--tag` (`-beta.N` -> `beta`, final `vX.Y.Z` -> `stable`).
    #[arg(long, value_parser = parse_update_channel)]
    channel: Option<UpdateChannel>,
    /// GitHub repository (`owner/name`) hosting release downloads.
    #[arg(long, default_value = DEFAULT_GITHUB_REPO)]
    repo: String,
    /// Output root where `channels/<channel>/latest.json` files are written.
    #[arg(long, default_value = ".release/update-feed")]
    output_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WindowsManifest {
    schema_version: u8,
    app_id: String,
    version: String,
    tag: String,
    channel: String,
    published_at: String,
    release_url: String,
    notes_url: String,
    assets: Vec<WindowsAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WindowsAsset {
    name: String,
    url: String,
    signature: String,
    signature_url: String,
    os: String,
    arch: String,
    format: String,
    content_type: String,
    size: u64,
    sha256: String,
    minimum_os_version: String,
}

struct ClassifiedWindowsArtifact {
    arch: &'static str,
    format: &'static str,
    content_type: &'static str,
}

pub(crate) fn run(args: &Args) -> Result<()> {
    if let Some(key_path) = &args.generate_key {
        let public_key = generate_key_file(key_path, args.force)?;
        println!("{public_key}");
        return Ok(());
    }

    let key_file = args
        .key_file
        .as_deref()
        .context("pass --key-file <path> or --generate-key <path>")?;
    let raw_tag = args
        .tag
        .as_deref()
        .context("pass --tag <vX.Y.Z> or set GITHUB_REF_NAME")?;

    let written = build_windows_feed(
        &args.dist,
        key_file,
        args.expect_public_key.as_deref(),
        raw_tag,
        args.channel,
        &args.repo,
        &args.output_dir,
    )?;
    for path in written {
        println!("{}", path.display());
    }
    Ok(())
}

fn generate_key_file(path: &Path, force: bool) -> Result<String> {
    if path.exists() && !force {
        bail!(
            "refusing to overwrite existing minisign key {}; pass --force to replace it",
            path.display()
        );
    }
    if let Some(parent) = path.parent() {
        fs_err::create_dir_all(parent)
            .with_context(|| format!("could not create directory {}", parent.display()))?;
    }
    let key = MinisignKey::generate().context("could not generate minisign keypair")?;
    let secret_box = key
        .to_box()
        .context("could not encode minisign secret key")?;
    fs_err::write(path, secret_box)
        .with_context(|| format!("could not write minisign secret key to {}", path.display()))?;
    Ok(key.public_key_base64())
}

fn parse_update_channel(raw: &str) -> std::result::Result<UpdateChannel, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "stable" => Ok(UpdateChannel::Stable),
        "beta" => Ok(UpdateChannel::Beta),
        other => Err(format!(
            "unsupported update channel {other:?}; expected `stable` or `beta`"
        )),
    }
}

fn build_windows_feed(
    dist: &Path,
    key_file: &Path,
    expected_public_key: Option<&str>,
    raw_tag: &str,
    channel_override: Option<UpdateChannel>,
    repo: &str,
    output_dir: &Path,
) -> Result<Vec<PathBuf>> {
    let tag = ReleaseTag::parse(raw_tag)?;
    let key = MinisignKey::from_file(key_file, None)
        .with_context(|| format!("could not load minisign secret key {}", key_file.display()))?;
    if let Some(expected) = expected_public_key {
        key.expect_public_key(expected)
            .context("minisign signing key does not match the expected public key")?;
    }

    let repo = repo.trim().trim_matches('/');
    let release_download_base = format!("https://github.com/{repo}/releases/download/{tag}");
    let release_page = format!("https://github.com/{repo}/releases/tag/{tag}");
    let assets = collect_and_sign_assets(dist, &key, &tag, &release_download_base)?;

    if !assets.iter().any(|asset| asset.format == "msi") {
        bail!(
            "no Windows .msi artifact matching version {} found in {}",
            tag.version(),
            dist.display()
        );
    }

    let published_at = OffsetDateTime::from(SystemTime::now())
        .format(&Rfc3339)
        .context("could not format RFC3339 timestamp")?;

    let mut written = Vec::new();
    let target_channel = channel_override.unwrap_or_else(|| tag.channel());
    match target_channel {
        UpdateChannel::Stable => {
            let stable_manifest = build_manifest(
                &tag,
                UpdateChannel::Stable,
                &published_at,
                &release_page,
                &assets,
            );
            written.push(write_channel_manifest(
                output_dir,
                UpdateChannel::Stable,
                &stable_manifest,
            )?);

            let beta_path = channel_manifest_path(output_dir, UpdateChannel::Beta);
            if should_update_beta_from_stable(&beta_path, tag.version()) {
                let beta_manifest = build_manifest(
                    &tag,
                    UpdateChannel::Beta,
                    &published_at,
                    &release_page,
                    &assets,
                );
                written.push(write_channel_manifest(
                    output_dir,
                    UpdateChannel::Beta,
                    &beta_manifest,
                )?);
            }
        }
        UpdateChannel::Beta => {
            let beta_manifest = build_manifest(
                &tag,
                UpdateChannel::Beta,
                &published_at,
                &release_page,
                &assets,
            );
            written.push(write_channel_manifest(
                output_dir,
                UpdateChannel::Beta,
                &beta_manifest,
            )?);
        }
    }

    Ok(written)
}

fn build_manifest(
    tag: &ReleaseTag,
    channel: UpdateChannel,
    published_at: &str,
    release_page: &str,
    assets: &[WindowsAsset],
) -> WindowsManifest {
    WindowsManifest {
        schema_version: 1,
        app_id: APP_ID.to_owned(),
        version: tag.version().to_string(),
        tag: tag.to_string(),
        channel: channel.as_str().to_owned(),
        published_at: published_at.to_owned(),
        release_url: release_page.to_owned(),
        notes_url: release_page.to_owned(),
        assets: assets.to_vec(),
    }
}

fn channel_manifest_path(output_dir: &Path, channel: UpdateChannel) -> PathBuf {
    output_dir.join(channel.dir()).join(MANIFEST_FILE_NAME)
}

fn write_channel_manifest(
    output_dir: &Path,
    channel: UpdateChannel,
    manifest: &WindowsManifest,
) -> Result<PathBuf> {
    let path = channel_manifest_path(output_dir, channel);
    if let Some(parent) = path.parent() {
        fs_err::create_dir_all(parent)
            .with_context(|| format!("could not create {}", parent.display()))?;
    }
    let rendered = serde_json::to_string_pretty(manifest)? + "\n";
    fs_err::write(&path, rendered)
        .with_context(|| format!("could not write {}", path.display()))?;
    Ok(path)
}

fn should_update_beta_from_stable(beta_path: &Path, stable_version: &Version) -> bool {
    let Ok(existing_text) = fs_err::read_to_string(beta_path) else {
        return true;
    };
    let Ok(existing) = serde_json::from_str::<WindowsManifest>(&existing_text) else {
        return true;
    };
    let Ok(existing_version) = Version::parse(&existing.version) else {
        return true;
    };
    stable_version >= &existing_version
}

fn collect_and_sign_assets(
    dist: &Path,
    key: &MinisignKey,
    tag: &ReleaseTag,
    release_download_base: &str,
) -> Result<Vec<WindowsAsset>> {
    let version = tag.version().to_string();
    let expected_prefix = format!("FluentLogi-{version}-windows-");
    let options = MinisignOptions::version(tag.to_string());
    let mut assets = Vec::new();

    for entry in fs_err::read_dir(dist)
        .with_context(|| format!("could not read artifact directory {}", dist.display()))?
    {
        let path = entry?.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with(&expected_prefix) {
            continue;
        }
        let Some(classified) = classify_windows_artifact(name) else {
            continue;
        };

        let sidecar_path = key
            .sign_file_to_sidecar(&path, &options)
            .with_context(|| format!("could not minisign {}", path.display()))?;
        let signature = fs_err::read_to_string(&sidecar_path)
            .with_context(|| format!("could not read {}", sidecar_path.display()))?;
        let size = path
            .metadata()
            .with_context(|| format!("could not stat {}", path.display()))?
            .len();
        let sha256 = path
            .sha256()
            .with_context(|| format!("could not hash {}", path.display()))?;
        let url = format!("{release_download_base}/{name}");
        let signature_url = format!("{url}.minisig");

        assets.push(WindowsAsset {
            name: name.to_owned(),
            url,
            signature,
            signature_url,
            os: "windows".to_owned(),
            arch: classified.arch.to_owned(),
            format: classified.format.to_owned(),
            content_type: classified.content_type.to_owned(),
            size,
            sha256,
            minimum_os_version: WINDOWS_MINIMUM_OS_VERSION.to_owned(),
        });
    }

    assets.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(assets)
}

fn classify_windows_artifact(name: &str) -> Option<ClassifiedWindowsArtifact> {
    if let Some(stem) = name.strip_suffix(".msi") {
        let arch = parse_windows_arch(stem)?;
        return Some(ClassifiedWindowsArtifact {
            arch,
            format: "msi",
            content_type: "application/x-msi",
        });
    }
    if let Some(stem) = name.strip_suffix("-portable.zip") {
        let arch = parse_windows_arch(stem)?;
        return Some(ClassifiedWindowsArtifact {
            arch,
            format: "zip",
            content_type: "application/zip",
        });
    }
    if let Some(stem) = name.strip_suffix(".zip") {
        let arch = parse_windows_arch(stem)?;
        return Some(ClassifiedWindowsArtifact {
            arch,
            format: "zip",
            content_type: "application/zip",
        });
    }
    None
}

fn parse_windows_arch(stem: &str) -> Option<&'static str> {
    let (_, raw_arch) = stem.rsplit_once("-windows-")?;
    match raw_arch {
        "x64" | "x86_64" => Some("x86_64"),
        "arm64" | "aarch64" => Some("arm64"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keygen_creates_key_and_refuses_overwrite_without_force() {
        let temp = tempfile::tempdir().unwrap();
        let key_path = temp.path().join("keys").join("fluentlogi.key");

        let public_key = generate_key_file(&key_path, false).unwrap();
        assert!(!public_key.trim().is_empty());
        assert!(key_path.is_file());

        let _ = generate_key_file(&key_path, false).unwrap_err();
        let regenerated = generate_key_file(&key_path, true).unwrap();
        assert!(!regenerated.trim().is_empty());
    }

    #[test]
    fn build_windows_feed_signs_artifacts_and_writes_stable_and_beta_manifests() {
        let temp = tempfile::tempdir().unwrap();
        let key_path = temp.path().join("fluentlogi.key");
        let public_key = generate_key_file(&key_path, false).unwrap();

        let dist = temp.path().join("dist");
        fs_err::create_dir_all(&dist).unwrap();
        let msi = dist.join("FluentLogi-0.4.1-windows-x64.msi");
        let zip = dist.join("FluentLogi-0.4.1-windows-x64-portable.zip");
        fs_err::write(&msi, b"fake-msi-payload").unwrap();
        fs_err::write(&zip, b"fake-zip-payload").unwrap();

        let out = temp.path().join("feed");
        let written = build_windows_feed(
            &dist,
            &key_path,
            Some(&public_key),
            "v0.4.1",
            None,
            "scorpion421/FluentLogi",
            &out,
        )
        .unwrap();

        assert_eq!(written.len(), 2);
        assert!(
            dist.join("FluentLogi-0.4.1-windows-x64.msi.minisig")
                .is_file()
        );
        assert!(
            dist.join("FluentLogi-0.4.1-windows-x64-portable.zip.minisig")
                .is_file()
        );

        let stable_json = fs_err::read_to_string(out.join("channels/stable/latest.json")).unwrap();
        let stable: WindowsManifest = serde_json::from_str(&stable_json).unwrap();
        assert_eq!(stable.schema_version, 1);
        assert_eq!(stable.app_id, APP_ID);
        assert_eq!(stable.version, "0.4.1");
        assert_eq!(stable.tag, "v0.4.1");
        assert_eq!(stable.channel, "stable");
        assert_eq!(
            stable.release_url,
            "https://github.com/scorpion421/FluentLogi/releases/tag/v0.4.1"
        );
        assert_eq!(stable.assets.len(), 2);

        let msi_asset = stable
            .assets
            .iter()
            .find(|asset| asset.format == "msi")
            .unwrap();
        assert_eq!(msi_asset.os, "windows");
        assert_eq!(msi_asset.arch, "x86_64");
        assert_eq!(
            msi_asset.url,
            "https://github.com/scorpion421/FluentLogi/releases/download/v0.4.1/FluentLogi-0.4.1-windows-x64.msi"
        );
        assert_eq!(
            msi_asset.signature_url,
            "https://github.com/scorpion421/FluentLogi/releases/download/v0.4.1/FluentLogi-0.4.1-windows-x64.msi.minisig"
        );
        assert!(msi_asset.signature.contains("trusted comment:"));
        assert_eq!(msi_asset.sha256.len(), 64);

        let beta_json = fs_err::read_to_string(out.join("channels/beta/latest.json")).unwrap();
        let beta: WindowsManifest = serde_json::from_str(&beta_json).unwrap();
        assert_eq!(beta.channel, "beta");
        assert_eq!(beta.version, "0.4.1");
    }

    #[test]
    fn build_windows_feed_beta_tag_and_channel_override_never_overwrite_stable() {
        let temp = tempfile::tempdir().unwrap();
        let key_path = temp.path().join("fluentlogi.key");
        let public_key = generate_key_file(&key_path, false).unwrap();

        let dist = temp.path().join("dist");
        fs_err::create_dir_all(&dist).unwrap();
        fs_err::write(
            dist.join("FluentLogi-0.12.2-beta.1-windows-x64.msi"),
            b"fake-beta-msi",
        )
        .unwrap();
        fs_err::write(
            dist.join("FluentLogi-0.12.2-beta.1-windows-x64-portable.zip"),
            b"fake-beta-zip",
        )
        .unwrap();

        let out = temp.path().join("feed");
        let written = build_windows_feed(
            &dist,
            &key_path,
            Some(&public_key),
            "v0.12.2-beta.1",
            None,
            "scorpion421/FluentLogi",
            &out,
        )
        .unwrap();

        assert_eq!(written.len(), 1);
        assert!(!out.join("channels/stable/latest.json").exists());
        let beta_json = fs_err::read_to_string(out.join("channels/beta/latest.json")).unwrap();
        let beta: WindowsManifest = serde_json::from_str(&beta_json).unwrap();
        assert_eq!(beta.channel, "beta");
        assert_eq!(beta.version, "0.12.2-beta.1");
        assert_eq!(beta.tag, "v0.12.2-beta.1");
        assert_eq!(beta.assets.len(), 2);

        // An explicit `--channel beta` override on a plain `vX.Y.Z` tag also
        // writes exclusively to `channels/beta/latest.json`.
        fs_err::write(
            dist.join("FluentLogi-0.12.9-windows-x64.msi"),
            b"fake-override-msi",
        )
        .unwrap();
        let override_written = build_windows_feed(
            &dist,
            &key_path,
            Some(&public_key),
            "v0.12.9",
            Some(UpdateChannel::Beta),
            "scorpion421/FluentLogi",
            &out,
        )
        .unwrap();
        assert_eq!(override_written.len(), 1);
        assert!(!out.join("channels/stable/latest.json").exists());
        let beta_override: WindowsManifest = serde_json::from_str(
            &fs_err::read_to_string(out.join("channels/beta/latest.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(beta_override.version, "0.12.9");
        assert_eq!(beta_override.channel, "beta");
    }
}
