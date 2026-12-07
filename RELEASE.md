# DiskSweep v1.0.0 — Windows Release Guide

This guide covers building, verifying, and publishing the portable `v1.0.0` Windows `.exe` release of **DiskSweep**.

## Prerequisites

- **Rust toolchain** (stable MSVC target `x86_64-pc-windows-msvc`)
- **Visual Studio Build Tools / Windows SDK** (provides `rc.exe` so `winres` embeds `assets/disksweep.ico` and version metadata into `disksweep.exe`)

## 1. Build the Release Binary

Run the test suite and build the optimized portable release executable:

```powershell
cargo test
cargo build --release
```

The output binary is produced at:

```text
target\release\disksweep.exe
```

Verify the CLI self-test passes on the release binary:

```powershell
.\target\release\disksweep.exe --self-test
```

## 2. Generate SHA-256 Checksum

Generate the SHA-256 hash and save a checksum file for release verification:

```powershell
$hash = (Get-FileHash .\target\release\disksweep.exe -Algorithm SHA256).Hash.ToLower()
"$hash  disksweep-v1.0.0-win-x64.exe" | Out-File -Encoding ascii .\disksweep-v1.0.0-win-x64.exe.sha256
Get-Content .\disksweep-v1.0.0-win-x64.exe.sha256
```

## 3. GitHub Releases Checklist

1. Confirm `Cargo.toml` version is `1.0.0`.
2. Confirm `cargo test` and `disksweep.exe --self-test` pass cleanly.
3. Confirm `assets\disksweep.ico` is embedded (check file properties/icon in Windows Explorer).
4. Copy `target\release\disksweep.exe` to `disksweep-v1.0.0-win-x64.exe`.
5. Tag the release:
   ```powershell
   git tag -a v1.0.0 -m "DiskSweep v1.0.0"
   git push origin v1.0.0
   ```
6. Draft a GitHub Release for `v1.0.0` and upload:
   - `disksweep-v1.0.0-win-x64.exe`
   - `disksweep-v1.0.0-win-x64.exe.sha256`

## 4. Windows Smart App Control & Code Signing Note

Unsigned `.exe` binaries downloaded from the internet may trigger **Windows Defender SmartScreen** or be blocked by **Windows Smart App Control** on Windows 11.

- For public distribution without SmartScreen/Smart App Control warnings, sign `disksweep-v1.0.0-win-x64.exe` with an Authenticode code-signing certificate (EV or trusted OV certificate via `signtool.exe` with an RFC 3161 timestamp server) before generating the `.sha256` checksum and uploading.
- For unsigned community builds, users can verify the SHA-256 checksum and unblock the file via **Properties → Unblock** (or `Unblock-File .\disksweep-v1.0.0-win-x64.exe`).
