# xtask

Windows release maintenance crate for FluentLogi.

- Only the `release windows-feed` subcommand is maintained here (Ed25519 minisign key generation, artifact signing, and static `channels/<channel>/latest.json` emission).
- `xtask` uses `[profile.release.package.xtask] opt-level = 0` in the workspace `Cargo.toml` so `scripts/package-windows.ps1` reuses the already-built `target/release/deps/openlogi-core` without spending release LTO time optimizing a build script.
