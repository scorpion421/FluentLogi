//! Fast offline desktop application scanner for curated starter templates.
//!
//! Scans standard local installation directories (`%ProgramFiles%`,
//! `%ProgramFiles(x86)%`, `%LOCALAPPDATA%`, `%APPDATA%`, and `PATH`) strictly
//! read-only using pure `std::fs` metadata lookups (`< 15 ms`, zero network,
//! zero subprocess spawning, zero Win32 FFI).

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// An installed desktop application matched to a curated
/// [`StarterAppTemplate`](crate::config::StarterAppTemplate).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectedInstalledApp {
    /// Executable filename (for example, `"chrome.exe"`).
    pub exe_name: String,
    /// Canonical `FluentLogi` per-application profile selector (for example, `"exe:chrome.exe"`).
    pub app_key: String,
    /// Human-readable application display name (for example, `"Google Chrome"`).
    pub display_name: String,
    /// Recommended starter template slug in [`STARTER_TEMPLATES`](crate::config::STARTER_TEMPLATES).
    pub template_id: &'static str,
    /// Short path hint describing where the installation was found.
    pub install_hint: String,
}

struct KnownAppProbe {
    exe_name: &'static str,
    app_key: &'static str,
    display_name: &'static str,
    template_id: &'static str,
    relative_paths: &'static [&'static str],
    prefixed_dir_probes: &'static [PrefixedDirProbe],
}

struct PrefixedDirProbe {
    parent_rel: &'static str,
    dir_prefix: &'static str,
    exe_rel_inside_dir: &'static [&'static str],
}

const MSIX_PACKAGE_MARKERS: &[&str] = &["AppxManifest.xml", "Settings/settings.dat"];

const KNOWN_STARTER_APPS: &[KnownAppProbe] = &[
    KnownAppProbe {
        exe_name: "msedge.exe",
        app_key: "exe:msedge.exe",
        display_name: "Microsoft Edge",
        template_id: "web-browsers",
        relative_paths: &[
            "Microsoft/Edge/Application/msedge.exe",
            "Microsoft/WindowsApps/msedge.exe",
        ],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "chrome.exe",
        app_key: "exe:chrome.exe",
        display_name: "Google Chrome",
        template_id: "web-browsers",
        relative_paths: &[
            "Google/Chrome/Application/chrome.exe",
            "Programs/Google/Chrome/Application/chrome.exe",
        ],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "firefox.exe",
        app_key: "exe:firefox.exe",
        display_name: "Mozilla Firefox",
        template_id: "web-browsers",
        relative_paths: &[
            "Mozilla Firefox/firefox.exe",
            "Microsoft/WindowsApps/firefox.exe",
        ],
        prefixed_dir_probes: &[PrefixedDirProbe {
            parent_rel: "Packages",
            dir_prefix: "Mozilla.Firefox_",
            exe_rel_inside_dir: MSIX_PACKAGE_MARKERS,
        }],
    },
    KnownAppProbe {
        exe_name: "brave.exe",
        app_key: "exe:brave.exe",
        display_name: "Brave Browser",
        template_id: "brave-browser",
        relative_paths: &[
            "BraveSoftware/Brave-Browser/Application/brave.exe",
            "Programs/BraveSoftware/Brave-Browser/Application/brave.exe",
        ],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "code.exe",
        app_key: "exe:code.exe",
        display_name: "Visual Studio Code",
        template_id: "code-editors",
        relative_paths: &[
            "Programs/Microsoft VS Code/Code.exe",
            "Microsoft VS Code/Code.exe",
        ],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "excel.exe",
        app_key: "exe:excel.exe",
        display_name: "Microsoft Excel",
        template_id: "spreadsheets",
        relative_paths: &[
            "Microsoft Office/root/Office16/EXCEL.EXE",
            "Microsoft Office/Office16/EXCEL.EXE",
            "Microsoft/WindowsApps/excel.exe",
        ],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "winword.exe",
        app_key: "exe:winword.exe",
        display_name: "Microsoft Word",
        template_id: "word-processing",
        relative_paths: &[
            "Microsoft Office/root/Office16/WINWORD.EXE",
            "Microsoft Office/Office16/WINWORD.EXE",
            "Microsoft/WindowsApps/winword.exe",
        ],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "powerpnt.exe",
        app_key: "exe:powerpnt.exe",
        display_name: "Microsoft PowerPoint",
        template_id: "presentations",
        relative_paths: &[
            "Microsoft Office/root/Office16/POWERPNT.EXE",
            "Microsoft Office/Office16/POWERPNT.EXE",
            "Microsoft/WindowsApps/powerpnt.exe",
        ],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "Photoshop.exe",
        app_key: "exe:Photoshop.exe",
        display_name: "Adobe Photoshop",
        template_id: "creative-design",
        relative_paths: &["Adobe/Adobe Photoshop/Photoshop.exe"],
        prefixed_dir_probes: &[PrefixedDirProbe {
            parent_rel: "Adobe",
            dir_prefix: "Adobe Photoshop",
            exe_rel_inside_dir: &["Photoshop.exe"],
        }],
    },
    KnownAppProbe {
        exe_name: "gimp-3.0.exe",
        app_key: "exe:gimp-3.0.exe",
        display_name: "GIMP",
        template_id: "gimp-image",
        relative_paths: &[
            "GIMP 3/bin/gimp-3.0.exe",
            "Programs/GIMP 3/bin/gimp-3.0.exe",
            "GIMP 3/bin/gimp.exe",
            "Programs/GIMP 3/bin/gimp.exe",
        ],
        prefixed_dir_probes: &[
            PrefixedDirProbe {
                parent_rel: "",
                dir_prefix: "GIMP",
                exe_rel_inside_dir: &["bin/gimp-3.0.exe", "bin/gimp.exe"],
            },
            PrefixedDirProbe {
                parent_rel: "Programs",
                dir_prefix: "GIMP",
                exe_rel_inside_dir: &["bin/gimp-3.0.exe", "bin/gimp.exe"],
            },
        ],
    },
    KnownAppProbe {
        exe_name: "gimp-2.10.exe",
        app_key: "exe:gimp-2.10.exe",
        display_name: "GIMP",
        template_id: "gimp-image",
        relative_paths: &[
            "GIMP 2/bin/gimp-2.10.exe",
            "Programs/GIMP 2/bin/gimp-2.10.exe",
        ],
        prefixed_dir_probes: &[
            PrefixedDirProbe {
                parent_rel: "",
                dir_prefix: "GIMP",
                exe_rel_inside_dir: &["bin/gimp-2.10.exe"],
            },
            PrefixedDirProbe {
                parent_rel: "Programs",
                dir_prefix: "GIMP",
                exe_rel_inside_dir: &["bin/gimp-2.10.exe"],
            },
        ],
    },
    KnownAppProbe {
        exe_name: "Resolve.exe",
        app_key: "exe:Resolve.exe",
        display_name: "DaVinci Resolve",
        template_id: "video-editing",
        relative_paths: &["Blackmagic Design/DaVinci Resolve/Resolve.exe"],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "Adobe Premiere Pro.exe",
        app_key: "exe:Adobe Premiere Pro.exe",
        display_name: "Adobe Premiere Pro",
        template_id: "premiere-pro",
        relative_paths: &["Adobe/Adobe Premiere Pro/Adobe Premiere Pro.exe"],
        prefixed_dir_probes: &[PrefixedDirProbe {
            parent_rel: "Adobe",
            dir_prefix: "Adobe Premiere Pro",
            exe_rel_inside_dir: &["Adobe Premiere Pro.exe"],
        }],
    },
    KnownAppProbe {
        exe_name: "blender.exe",
        app_key: "exe:blender.exe",
        display_name: "Blender",
        template_id: "blender-3d",
        relative_paths: &[
            "Blender Foundation/Blender/blender.exe",
            "Microsoft/WindowsApps/blender.exe",
        ],
        prefixed_dir_probes: &[
            PrefixedDirProbe {
                parent_rel: "Blender Foundation",
                dir_prefix: "Blender",
                exe_rel_inside_dir: &["blender.exe"],
            },
            PrefixedDirProbe {
                parent_rel: "Packages",
                dir_prefix: "BlenderFoundation.Blender_",
                exe_rel_inside_dir: MSIX_PACKAGE_MARKERS,
            },
        ],
    },
    KnownAppProbe {
        exe_name: "Audacity.exe",
        app_key: "exe:Audacity.exe",
        display_name: "Audacity",
        template_id: "audacity-audio",
        relative_paths: &[
            "Audacity/Audacity.exe",
            "Programs/Audacity/Audacity.exe",
        ],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "ms-teams.exe",
        app_key: "exe:ms-teams.exe",
        display_name: "Microsoft Teams",
        template_id: "meetings",
        relative_paths: &[
            "Microsoft/WindowsApps/ms-teams.exe",
            "Microsoft/Teams/current/Teams.exe",
        ],
        prefixed_dir_probes: &[
            PrefixedDirProbe {
                parent_rel: "Packages",
                dir_prefix: "MSTeams_",
                exe_rel_inside_dir: MSIX_PACKAGE_MARKERS,
            },
            PrefixedDirProbe {
                parent_rel: "Packages",
                dir_prefix: "MicrosoftTeams_",
                exe_rel_inside_dir: MSIX_PACKAGE_MARKERS,
            },
        ],
    },
    KnownAppProbe {
        exe_name: "Zoom.exe",
        app_key: "exe:Zoom.exe",
        display_name: "Zoom Workplace",
        template_id: "zoom-meetings",
        relative_paths: &["Zoom/bin/Zoom.exe", "Programs/Zoom/bin/Zoom.exe"],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "Discord.exe",
        app_key: "exe:Discord.exe",
        display_name: "Discord",
        template_id: "discord",
        relative_paths: &["Discord/Discord.exe"],
        prefixed_dir_probes: &[PrefixedDirProbe {
            parent_rel: "Discord",
            dir_prefix: "app-",
            exe_rel_inside_dir: &["Discord.exe"],
        }],
    },
    KnownAppProbe {
        exe_name: "Spotify.exe",
        app_key: "exe:Spotify.exe",
        display_name: "Spotify",
        template_id: "spotify",
        relative_paths: &[
            "Spotify/Spotify.exe",
            "Microsoft/WindowsApps/Spotify.exe",
        ],
        prefixed_dir_probes: &[PrefixedDirProbe {
            parent_rel: "Packages",
            dir_prefix: "SpotifyAB.SpotifyMusic_",
            exe_rel_inside_dir: MSIX_PACKAGE_MARKERS,
        }],
    },
    KnownAppProbe {
        exe_name: "vlc.exe",
        app_key: "exe:vlc.exe",
        display_name: "VLC Media Player",
        template_id: "vlc-media",
        relative_paths: &["VideoLAN/VLC/vlc.exe"],
        prefixed_dir_probes: &[],
    },
    KnownAppProbe {
        exe_name: "Obsidian.exe",
        app_key: "exe:Obsidian.exe",
        display_name: "Obsidian",
        template_id: "obsidian-notes",
        relative_paths: &[
            "Programs/Obsidian/Obsidian.exe",
            "Obsidian/Obsidian.exe",
        ],
        prefixed_dir_probes: &[],
    },
];

/// Scan standard local host installation roots and `PATH` directories for
/// installed applications matching [`STARTER_TEMPLATES`](crate::config::STARTER_TEMPLATES).
#[must_use]
pub fn scan_installed_starter_apps() -> Vec<DetectedInstalledApp> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen = BTreeSet::new();

    for var in [
        "ProgramFiles",
        "ProgramW6432",
        "ProgramFiles(x86)",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        if let Some(val) = env::var_os(var) {
            let path = PathBuf::from(val);
            if !path.as_os_str().is_empty() && seen.insert(path.clone()) {
                roots.push(path);
            }
        }
    }

    if let Some(path_var) = env::var_os("PATH") {
        for entry in env::split_paths(&path_var) {
            if !entry.as_os_str().is_empty() && seen.insert(entry.clone()) {
                roots.push(entry);
            }
        }
    }

    let refs: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
    scan_installed_starter_apps_in(&refs)
}

/// Deterministically scan `search_roots` for installed applications matching
/// [`STARTER_TEMPLATES`](crate::config::STARTER_TEMPLATES).
#[must_use]
pub fn scan_installed_starter_apps_in(search_roots: &[&Path]) -> Vec<DetectedInstalledApp> {
    let mut detected = Vec::new();
    let mut matched_keys = BTreeSet::new();
    let mut matched_names = BTreeSet::new();

    for probe in KNOWN_STARTER_APPS {
        if matched_keys.contains(probe.app_key) || matched_names.contains(probe.display_name) {
            continue;
        }
        if let Some(found_path) = locate_probe_in_roots(probe, search_roots) {
            matched_keys.insert(probe.app_key);
            matched_names.insert(probe.display_name);
            detected.push(DetectedInstalledApp {
                exe_name: probe.exe_name.to_owned(),
                app_key: probe.app_key.to_owned(),
                display_name: probe.display_name.to_owned(),
                template_id: probe.template_id,
                install_hint: found_path.to_string_lossy().into_owned(),
            });
        }
    }

    detected
}

fn locate_probe_in_roots(probe: &KnownAppProbe, roots: &[&Path]) -> Option<PathBuf> {
    for &root in roots {
        // 1. Direct `<root>/<exe_name>` check (covers `PATH` directories and flat roots).
        let direct = root.join(probe.exe_name);
        if is_existing_file(&direct) {
            return Some(direct);
        }

        // 2. Known fixed relative installation paths under `<root>`.
        for &rel in probe.relative_paths {
            let candidate = root.join(rel);
            if is_existing_file(&candidate) {
                return Some(candidate);
            }
        }

        // 3. Single-level prefixed directory check (e.g. `Adobe/Adobe Photoshop 2026/Photoshop.exe`,
        //    `Discord/app-1.0.9175/Discord.exe`, or `Packages/MSTeams_8wekyb3d8bbwe`).
        for dir_probe in probe.prefixed_dir_probes {
            let parent = if dir_probe.parent_rel.is_empty() {
                root.to_path_buf()
            } else {
                root.join(dir_probe.parent_rel)
            };
            let Ok(entries) = fs::read_dir(&parent) else {
                continue;
            };
            let prefix_lower = dir_probe.dir_prefix.to_ascii_lowercase();
            let mut candidates: Vec<PathBuf> = entries
                .flatten()
                .filter_map(|entry| {
                    let file_type = entry.file_type().ok()?;
                    if !file_type.is_dir() {
                        return None;
                    }
                    let name = entry.file_name();
                    let name_str = name.to_str()?;
                    name_str
                        .to_ascii_lowercase()
                        .starts_with(&prefix_lower)
                        .then(|| entry.path())
                })
                .collect();
            candidates.sort();
            for dir_path in candidates.into_iter().rev() {
                for &inner_exe in dir_probe.exe_rel_inside_dir {
                    let exe_path = dir_path.join(inner_exe);
                    if is_existing_file(&exe_path) {
                        return Some(exe_path);
                    }
                }
            }
        }
    }
    None
}

fn is_existing_file(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file())
        || fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::starter_template_by_id;

    #[test]
    fn every_probe_references_a_valid_starter_template() {
        for probe in KNOWN_STARTER_APPS {
            let tpl = starter_template_by_id(probe.template_id)
                .unwrap_or_else(|| panic!("unknown template_id: {}", probe.template_id));
            assert!(
                tpl.app_keys
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(probe.app_key)),
                "template {} does not cover {}",
                probe.template_id,
                probe.app_key
            );
        }
    }

    #[test]
    fn scan_installed_starter_apps_in_detects_fixed_versioned_and_package_layouts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pf = dir.path().join("ProgramFiles");
        let local = dir.path().join("LocalAppData");
        let bin = dir.path().join("PathBin");

        // Fixed relative paths.
        let chrome = pf.join("Google/Chrome/Application/chrome.exe");
        fs::create_dir_all(chrome.parent().unwrap()).unwrap();
        fs::write(&chrome, b"stub").unwrap();

        let vscode = local.join("Programs/Microsoft VS Code/Code.exe");
        fs::create_dir_all(vscode.parent().unwrap()).unwrap();
        fs::write(&vscode, b"stub").unwrap();

        // Versioned Adobe folder.
        let photoshop = pf.join("Adobe/Adobe Photoshop 2026/Photoshop.exe");
        fs::create_dir_all(photoshop.parent().unwrap()).unwrap();
        fs::write(&photoshop, b"stub").unwrap();

        // Versioned GIMP 3 installation under ProgramFiles.
        let gimp3 = pf.join("GIMP 3/bin/gimp-3.0.exe");
        fs::create_dir_all(gimp3.parent().unwrap()).unwrap();
        fs::write(&gimp3, b"stub").unwrap();

        // Versioned Discord app-* folder (plus leftover `Discord/Update.exe` on another test below).
        let discord = local.join("Discord/app-1.0.9175/Discord.exe");
        fs::create_dir_all(discord.parent().unwrap()).unwrap();
        fs::write(&discord, b"stub").unwrap();

        // MSIX package directories: populated Teams & Firefox vs empty leftover Spotify folder.
        let teams_pkg = local.join("Packages/MSTeams_8wekyb3d8bbwe");
        fs::create_dir_all(&teams_pkg).unwrap();
        fs::write(teams_pkg.join("AppxManifest.xml"), b"<Package/>").unwrap();

        let firefox_pkg = local.join("Packages/Mozilla.Firefox_n80bbvh6b1yt2");
        fs::create_dir_all(&firefox_pkg).unwrap();
        fs::write(firefox_pkg.join("AppxManifest.xml"), b"<Package/>").unwrap();

        let empty_spotify_leftover = local.join("Packages/SpotifyAB.SpotifyMusic_zpdnekdrzrea0");
        fs::create_dir_all(&empty_spotify_leftover).unwrap();

        // Direct PATH hit for VLC.
        let vlc = bin.join("vlc.exe");
        fs::create_dir_all(&bin).unwrap();
        fs::write(&vlc, b"stub").unwrap();

        let found =
            scan_installed_starter_apps_in(&[pf.as_path(), local.as_path(), bin.as_path()]);
        let keys: Vec<&str> = found.iter().map(|d| d.app_key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "exe:chrome.exe",
                "exe:firefox.exe",
                "exe:code.exe",
                "exe:Photoshop.exe",
                "exe:gimp-3.0.exe",
                "exe:ms-teams.exe",
                "exe:Discord.exe",
                "exe:vlc.exe",
            ]
        );

        // Verify leftover `Discord/Update.exe` without `Discord.exe` never false-positives.
        let clean = tempfile::tempdir().expect("clean tempdir");
        let stale_update = clean.path().join("Discord/Update.exe");
        fs::create_dir_all(stale_update.parent().unwrap()).unwrap();
        fs::write(&stale_update, b"stub").unwrap();
        assert!(scan_installed_starter_apps_in(&[clean.path()]).is_empty());
    }
}
