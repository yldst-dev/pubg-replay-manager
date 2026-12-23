# Changelog

All notable changes to **PUBG Replay Manager** will be documented in this file.

## [1.0.0] - 2026-12-24

### Added
- **Single Standalone Executable (`pubg-replay-manager.exe`)**: Statically linked CRT (`+crt-static`), embedded Win32 multi-resolution icon & version metadata, bundled SQLite/zstd, Lucide SVG icon set, and embedded `Pretendard` (Regular / Medium / SemiBold / Bold) fonts.
- **Lossless Auto-Backup & Vault**: Parallel folder settling FSM, `.staging/` atomic backup with streaming `BLAKE3` verification, SQLite WAL catalog with `vault_sidecar.json` self-healing rebuild, and `zstd` archive compression.
- **19/20-Slot Safe Swap (`Sync-Before-Swap`)**: NTFS hardlink swap keeping `PUBG.replayinfo` independent, automatic 1-slot buffer (toggleable to full 20-slot load), pre-swap snapshots, and 1-click undo.
- **Deleted Replay Recovery**: Read-only `NTFS $MFT` + `$Bitmap`, Windows `VSS`, and `$Recycle.Bin` scanner with RAM pre-buffering (anti-overwrite) and recoverability scoring (`최상` / `양호` / `부분` / `손상`).
- **Adobe-Inspired Pro Dark UI (GPUI + Direct3D 11)**: Sharp right-angled dark layout, multi-select (`Click`, `Shift+Click`, `Ctrl+Click`), right-click context menu for single/batch actions, Inspector `일괄 작업` panel, 0-kill cleanup tool with favorites/queue protection, animated loading spinners, auto-fading toasts, and modal click occlusion.
- **Zero-VRAM System Tray & Portable Mode**: Releases all D3D11/VRAM resources when minimized to tray; supports USB portable mode via `portable.toml`.
- **100% Anti-Cheat Safe**: Zero process memory access, zero DLL injection/hooks, read-only `GameUserSettings.ini` inspection, and automatic raw-volume scan lock while `TslGame.exe` is running.
