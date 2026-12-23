<div align="center">

<img src="docs/images/app-icon.png" alt="PUBG Replay Manager Icon" width="96" height="96" />

# PUBG Replay Manager

**배틀그라운드(`PUBG: BATTLEGROUNDS`) 다시 보기 무손실 자동 백업 · 20슬롯 스왑 · 삭제 파일 정밀 복구 매니저**

[![Release](https://img.shields.io/github/v/release/yldst-dev/pubg-replay-manager?style=flat-square&color=22C55E&label=Release)](https://github.com/yldst-dev/pubg-replay-manager/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/yldst-dev/pubg-replay-manager/total?style=flat-square&color=2B7CE9&label=Downloads)](https://github.com/yldst-dev/pubg-replay-manager/releases)
[![Windows CI](https://img.shields.io/github/actions/workflow/status/yldst-dev/pubg-replay-manager/ci-release.yml?style=flat-square&label=Windows%20CI)](https://github.com/yldst-dev/pubg-replay-manager/actions/workflows/ci-release.yml)
[![Windows](https://img.shields.io/badge/Windows-10%20%2F%2011%20(x64)-0078D6?style=flat-square&logo=windows)](https://github.com/yldst-dev/pubg-replay-manager/releases/latest)
[![Rust](https://img.shields.io/badge/Rust-2024%20Edition-DEA584?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![UI](https://img.shields.io/badge/UI-GPUI%20%2B%20Direct3D%2011-2B7CE9?style=flat-square)](https://www.gpui.rs/)
[![Anti-Cheat Safe](https://img.shields.io/badge/Anti--Cheat-100%25%20File--Only%20Safe-E5A31A?style=flat-square)](#안티치트-안전-설계)
[![License: MIT](https://img.shields.io/badge/License-MIT-707078?style=flat-square)](LICENSE)

<br />

<img src="docs/images/screenshot-main.png" alt="PUBG Replay Manager Main Interface" width="100%" />

</div>

---

## 개요

배틀그라운드 인게임 다시 보기(`Demos`) 폴더는 **최대 20경기**까지만 보관되며, 새 경기가 녹화되면 오래된 경기가 자동으로 삭제됩니다.

**PUBG Replay Manager**는 Rust + GPUI(Direct3D 11)로 제작된 **단일 독립 실행 파일(`pubg-replay-manager.exe`)** 데스크톱 앱으로, 설치나 런타임(VC++ 재배포 패키지, 별도 폰트 등) 없이 실행 파일 하나만으로 다음 기능을 제공합니다.

---

## 주요 기능

### 무손실 백업 & 20슬롯 스왑
- **자동 무손실 백업:** 매치 종료를 감지하면 폴더별 병렬 상태 머신(`Settling`)을 거쳐 `.staging/` 임시 폴더에서 `BLAKE3` 스트리밍 해시를 검증한 뒤 보관소(`Vault`)에 원자적으로 저장합니다.
- **19/20슬롯 안전 스왑 (`Sync-Before-Swap`):** 기본 19칸 활성 상한(다음 경기 녹화 여유 1칸 자동 확보, 20칸 가득 적재 전환 가능), 교체 전 미백업 경기 선행 동기화, 직전 슬롯 상태 자동 스냅샷 및 **1클릭 직전 원복**을 지원합니다.
- **NTFS 하드링크 고속 적재:** 동일 볼륨에서는 대용량 `PUBG.demo`를 추가 용량 없이 즉시 적재하고, 인게임 잠금 상태가 저장되는 `PUBG.replayinfo`만 독립 복사하여 원본 오염을 방지합니다.
- **패치 3단계 호환성 & Steam 빌드 감지:** `NetworkVersion` · `Changelist` · `GameVersion`과 Steam `appmanifest_578080.acf`의 `buildid`를 추적해 `완전 호환 / 핫픽스 유력 / 패치 만료`를 구분합니다.

### 삭제된 다시 보기 정밀 복구
- **NTFS `$MFT` · `$Bitmap` · `VSS` · 휴지통 통합 스캔:** 배틀그라운드 클라이언트가 20개 한계 초과로 이미 삭제한 경기 폴더를 읽기 전용으로 스캔해 복구 가능성 등급(`최상` / `양호` / `부분` / `손상`)을 계산하고 보관소 또는 별도 폴더로 복원합니다.
- **덮어쓰기 방지 선행 메모리 버퍼링:** 동일 드라이브 복구 시에도 클러스터 데이터를 먼저 RAM에 확보한 뒤 디스크에 기록하여 복구 중 자체 덮어쓰기를 방지합니다.

### 빠른 작업 워크플로우 & Pro 다크 UI
- **Adobe 스타일 직각 다크 UI & `Pretendard` 내장:** OS에 Pretendard 폰트가 설치되어 있지 않아도 실행 파일에 내장된 Pretendard 4종 가중치를 자동 로드합니다.
- **다중 선택 & 우클릭 컨텍스트 메뉴:** 행 블록 클릭/해제, `Shift` 연속 구간 선택, `Ctrl` 개별 토글, 우클릭 플로팅 메뉴 및 우측 **`일괄 작업`** 패널로 여러 경기를 한 번에 적재·비우기·즐겨찾기·녹화 대기·태그·공유(`.pubgreplay`)·삭제할 수 있습니다.
- **0킬 리플레이 일괄 정리:** 즐겨찾기·녹화 대기 경기는 자동 보호하고, 재생 중 잠긴 파일은 건너뛰며 `0킬` 경기만 안전하게 정리합니다.
- **교전 타임라인 & 북마크:** `ReplaySummary`와 `kill`/`DBNO` 이벤트를 분석해 킬·기절 타임라인과 스쿼드 전적, 사용자 북마크를 제공합니다.
- **Zero-VRAM 트레이 상주 & USB 포터블 모드:** 창을 닫으면 시스템 트레이에 상주하며 D3D11/VRAM 자원을 `0MB`로 해제합니다. 실행 파일 옆에 `portable.toml` 파일을 두면 PC방용 USB 무설치 포터블 모드로 자동 전환됩니다.

---

## 빠른 시작

1. [Releases](https://github.com/yldst-dev/pubg-replay-manager/releases/latest) 페이지에서 **`pubg-replay-manager.exe`** 단일 파일을 다운로드합니다.
2. 별도 설치 없이 바로 실행합니다. (정적 CRT 링크 + `Pretendard` 폰트 + SQLite + 아이콘 전부 내장)
3. **USB 포터블 모드(선택):** `pubg-replay-manager.exe`와 같은 폴더에 빈 `portable.toml` 파일을 생성하면 설정과 보관소가 실행 파일 옆 `./Vault/`에 저장됩니다.

### 단축키 및 조작

| 조작 | 동작 |
| :--- | :--- |
| `Ctrl + K` | 상단 검색창 포커스 |
| 행 클릭 | 해당 경기 선택 / 선택 해제 토글 |
| `Shift + 클릭` | 기준 행부터 클릭한 행까지 연속 구간 일괄 선택 |
| `Ctrl + 클릭` | 개별 경기 선택 추가 / 해제 |
| 행 **우클릭** | 단일 / 다중 선택 컨텍스트 메뉴 열기 |
| `ESC` | 열린 모달 · 드롭다운 · 컨텍스트 메뉴 닫기 |
| `.pubgreplay` 드래그 앤 드롭 | 공유 리플레이 패키지 즉시 가져오기 |

---

## 안티치트 안전 설계

| 항목 | 정책 |
| :--- | :--- |
| `TslGame.exe` 메모리 읽기/쓰기 | **절대 수행하지 않음** |
| DLL 인젝션 / DirectX 오버레이 후킹 | **절대 수행하지 않음** |
| `GameUserSettings.ini` 수정 | **읽기 전용 점검만 수행** |
| 게임 실행 중 NTFS 원시 볼륨 스캔 | **자동 잠금 차단** (`TslGame.exe` 종료 후에만 허용) |
| 인게임 재생 중 파일 스왑/삭제 | **핸들 잠금 프로브**로 자동 보류 및 매치 종료 후 실행 |

---

## 워크스페이스 구조

```text
├── apps/
│   ├── replay-desktop/   # 단일 실행 파일 (pubg-replay-manager.exe) — GPUI + Tray + 내장 Pretendard/SVG
│   └── replay-cli/       # CLI 자동화 & E2E 시뮬레이션 테스트 도구
├── crates/
│   ├── replay-core/      # PUBG.replayinfo 무손실 파서, ReplaySummary/이벤트 파서, 19/20슬롯 플래너
│   ├── replay-vault/     # SQLite WAL, vault_sidecar.json 자가 복구, 하드링크 스왑, NTFS $MFT/VSS 복구
│   └── replay-daemon/    # 병렬 감시 FSM, 핸들 프로브, 게임 인식 거버너, Steam 빌드 감시, 단일 인스턴스 IPC
├── docs/
│   ├── PLAN.md           # 전체 도메인 규칙, 바이너리 포맷 및 아키텍처 명세
│   └── images/           # 앱 아이콘 및 UI 스크린샷
└── scripts/
    └── package-release.ps1  # 단일 실행 파일(dist/pubg-replay-manager.exe) + SHA256SUMS 생성
```

---

## 소스에서 빌드하기 (Windows x64)

- **요구 사항:** Rust 1.85+ (`stable-x86_64-pc-windows-msvc`), Visual Studio C++ Build Tools + Windows 10/11 SDK (`fxc.exe`, `rc.exe`)

```powershell
# 포맷 · 정적 분석 · 전체 테스트 (36 tests)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 단일 독립 실행 파일 빌드 및 패키징 (dist/pubg-replay-manager.exe)
cargo build --release --bin pubg-replay-manager
powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1
```

---

## 라이선스

본 프로젝트는 [MIT License](LICENSE)를 따릅니다.  
내장된 [Pretendard](https://github.com/orioncactus/pretendard) 폰트는 SIL Open Font License 1.1을 따릅니다.
