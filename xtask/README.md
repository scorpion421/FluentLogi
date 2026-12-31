# xtask

Windows release maintenance tool for FluentLogi.

## Usage

Sign packaged Windows `.msi` and `-portable.zip` deliverables with Ed25519 minisign and emit the static `channels/<channel>/latest.json` update-feed manifests:

```pwsh
cargo xtask release windows-feed --dist dist --key-file <path-to-key> --tag v0.16.0-beta.5 --channel beta
```

`scripts/package-windows.ps1` invokes this subcommand automatically after building the Windows release binaries, portable ZIP archive, and WiX MSI installer.
