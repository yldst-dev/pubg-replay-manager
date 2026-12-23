# 배틀그라운드 다시 보기 무손실 백업 및 슬롯 스왑 매니저 구현 계획서

본 문서는 배틀그라운드 다시 보기(`Demos`)의 최대 20개 저장 한계를 우회하고, 다음 패치 적용 전까지 모든 경기를 유실 없이 백업·분류·복원하는 데스크톱 애플리케이션의 전체 설계 및 단계별 구현 명세서입니다. `Windows` 환경의 구현 에이전트가 추가 배경지식 없이 본 문서만으로 프로젝트를 처음부터 끝까지 완주할 수 있도록 모든 도메인 규칙, 바이너리 포맷, 저장소 스키마, 19가지 실전 예외 대응, `GPUI` + `gpui-kit` 인터페이스 구조를 정의합니다.

---

## 1. 프로젝트 목표 및 구현 대원칙

### 1.1 핵심 목표
1. **20개 저장 한계 완전 우회:** 경기 녹화가 완료되는 즉시 별도 보관소(`Vault`)로 원자적 증분 백업을 수행하여 21번째 이후 수백 경기가 누적되어도 단 1경기도 유실되지 않도록 보장합니다.
2. **20슬롯 스왑 기반 안전한 불러오기:** 인게임 다시 보기 목록 상한(20개)과 충돌하지 않도록 현재 `Demos` 폴더를 활성 슬롯(`Active Deck`, 기본 최대 19칸 유지 + 다음 경기 녹화 여유 1칸 확보)으로 관리하고, 보관소의 경기를 개별 또는 프리셋 묶음 단위로 안전하게 교체 적재합니다.
3. **패치 버전 생명주기 관리:** `PUBG.replayinfo`의 `NetworkVersion`과 `Changelist` 및 클라이언트 빌드 정보를 추적하여 현재 패치와 호환되는 경기만 즉시 불러오도록 보호하고, 패치 만료 경기는 아카이브 분리 및 `zstd` 고압축 보관을 지원합니다.
4. **인게임 프레임 간섭 0% 달성:** `Rust` + `GPUI` + `gpui-kit` + `gpui-tray` 기반으로 구축하되, 창을 닫아 트레이로 전환하면 `GPUI` 윈도우와 `Direct3D 11` 그래픽 자원을 완전히 해제하여 그래픽 메모리 점유 `0MB`, GPU 부하 `0%`를 유지하고 매치 진행 중에는 무거운 디스크 작업을 자동 일시 정지합니다.

### 1.2 안티치트 안전 및 시스템 보안 절대 원칙
배틀그라운드는 `BattlEye` 및 `Zakynthos` 커널 안티치트가 동작하므로 오탐이나 계정 제재 위험이 있는 동작을 원천 배제해야 합니다.
* `TslGame.exe` 프로세스에 대한 메모리 읽기·쓰기(`OpenProcess`의 `PROCESS_VM_READ` 등), DLL 인젝션, 창 오버레이 후킹(`DirectX` Present 후킹), 네트워크 패킷 캡처를 절대 구현하지 않습니다.
* 게임 상태 확인은 오직 `%LOCALAPPDATA%\TslGame\Saved\Demos` 하위 파일 상태(`bIsLive`), 표준 시스템 프로세스 이름 목록 스냅샷, 공개 설정 파일(`GameUserSettings.ini`)의 읽기 전용 열람만으로 수행합니다.
* `GameUserSettings.ini`를 비롯한 클라이언트 설정 파일은 절대 외부에서 수정하지 않고 읽기 전용 점검만 수행합니다.

### 1.3 Windows 구현 착수 전 0단계 필수 실환경 검증 항목
구현 에이전트는 코드 작성 시작 직후 `Windows` 로컬 환경에서 아래 4가지를 먼저 확인하고 실제 데이터에 맞춰 상수와 테스트 픽스처를 확정해야 합니다.
1. `%LOCALAPPDATA%\TslGame\Saved\Demos\` 내 실제 리플레이 폴더 샘플을 열어 `PUBG.replayinfo`의 첫 4바이트 길이 헤더 부호(`i32` 양수 `UTF-8` 여부 또는 음수 `UTF-16LE` 여부)와 후행 널 바이트 길이, 실제 JSON 키 목록을 검증합니다.
2. 실제 샘플의 `events/` 및 `data/` 폴더 내 파일(`ReplaySummary`, `kill`, `groggy` 등)에 적용된 바이너리 헤더나 바이트 시프트(예: 각 바이트 `+1` 또는 `-1` 난독화 여부) 규격을 실물 바이트 덤프로 확인합니다.
3. 인게임에서 다시 보기를 실제로 재생하는 동안 `TslGame.exe`가 `Demos` 하위 파일(`PUBG.demo`, `checkpoints/*`, `data/*`, `events/*`)을 열 때 읽기 공유 전용으로 여는지 또는 쓰기 권한(`FILE_WRITE_DATA`)을 요구하는지 검증합니다. 쓰기 권한을 요구하지 않는 불변 파일만 하드링크 복원 대상으로 확정하고, 쓰기 권한을 요구하는 파일은 `PUBG.replayinfo`와 동일하게 독립 복사 대상으로 분류합니다.
4. `cargo info gpui-kit gpui-tray` 명령으로 현재 레지스트리의 최신 호환 버전(`gpui-kit` 1.0 계열, `gpui-tray` 0.3 계열)과 `x86_64-pc-windows-msvc` 빌드 체인(`Windows SDK`, `Direct3D 11` 링크) 정상 동작을 확인합니다.

---

## 2. 배틀그라운드 다시 보기 구조 및 파일 포맷 명세

### 2.1 기본 저장 위치 및 폴더 레이아웃
* **기본 경로:** `%LOCALAPPDATA%\TslGame\Saved\Demos\` (`Steam` 클라이언트 및 카카오 클라이언트 공통 사용)
* **매치 디렉터리 명명 규칙:** 경기마다 독립 폴더 1개가 생성되며 대표 형식은 `match.bro.<분류>.<시즌및빌드>.<플랫폼>.<모드>.<시점/리전>.<YYYY.MM.DD.HH.MM>.<매치UUID>__USER__<해시>`입니다. 폴더당 평균 크기는 `20MB ~ 80MB`입니다.
* **매치 디렉터리 내부 구성:**
  * `PUBG.replayinfo`: 매치 메타데이터, 버전, 녹화 진행 상태, 잠금 여부가 담긴 헤더 파일
  * `PUBG.demo` (또는 스트림 청크 및 헤더 파일): 반경 약 `1km` 내 액터 리플리케이션 네트워크 스트림 본체
  * `checkpoints/`: 타임라인 탐색(빨리 감기·되감기)용 상태 스냅샷 파일군
  * `events/`: 타임스탬프 기반 개별 이벤트 인덱스 메타 파일군
  * `data/`: `events/`에 대응하는 상세 페이로드 파일군 (`ReplaySummary`, `kill`, `groggy` 등)

### 2.2 `PUBG.replayinfo` 바이너리 래퍼 및 무손실 직렬화 규격
`PUBG.replayinfo`는 순수 텍스트 파일이 아니라 Unreal Engine `FString` 직렬화 포맷으로 감싸진 JSON 데이터입니다.

1. **읽기 규칙:**
   * 오프셋 `0..4`에서 리틀 엔디언 부호 있는 32비트 정수 `raw_len: i32`를 읽습니다.
   * `raw_len > 0`인 경우: 이어지는 `raw_len as usize` 바이트를 읽고 끝의 `0x00` 널 종료 바이트를 제거한 뒤 `UTF-8` 문자열로 디코딩합니다. 원본 인코딩 종류(`StringEncoding::Utf8`)와 JSON 이후 파일 끝에 남은 후행 바이트(`trailing_bytes: Vec<u8>`)를 구조체에 함께 보관합니다.
   * `raw_len < 0`인 경우: 글자 수 `char_count = (-raw_len) as usize`, 바이트 수 `char_count * 2`만큼 읽어 리틀 엔디언 `u16` 배열로 변환하고 끝의 `0x0000` 널 종료 코드 유닛을 제거한 뒤 `String::from_utf16`으로 디코딩합니다. 원본 인코딩 종류(`StringEncoding::Utf16Le`)와 후행 바이트를 함께 보관합니다.
2. **라운드트립 쓰기 규칙:**
   * 패치로 새로운 JSON 필드가 추가되어도 손실되지 않도록 알려진 필드 외 모든 키는 `serde_json::Map<String, serde_json::Value>`(`#[serde(flatten)]`)로 보존합니다.
   * 파일을 수정해 다시 저장할 때(`bKeep`, `FriendlyName`, 복구 시 `bIsLive` 보정 등)는 반드시 읽을 때 기록해 둔 원본 `StringEncoding`(`Utf8` 또는 `Utf16Le`), 널 종료 바이트 포함 길이 계산식, 후행 바이트를 동일하게 복원하여 클라이언트가 파일 손상으로 판정하지 않도록 보장합니다.

### 2.3 주요 JSON 필드 및 맵 코드 매핑
| JSON 필드명 | 타입 | 의미 및 활용 |
| :--- | :--- | :--- |
| `LengthInMS` | `i64` | 총 녹화 시간(밀리초). `60,000` 미만 비정상 세션 필터링 및 플레이 시간 표시에 활용 |
| `NetworkVersion` | `u32` | Unreal 네트워크 프로토콜 버전. 메이저 패치 호환성 판정의 1차 기준키 |
| `Changelist` | `u32` | 클라이언트 빌드 체인지리스트 번호. 마이너 핫픽스 구분의 2차 기준키 |
| `FriendlyName` | `String` | 게임 내 표시 제목 또는 사용자 지정 메모 제목 |
| `Timestamp` | `i64` 또는 `String` | 녹화 생성 시각 (Unreal `FDateTime` 틱 또는 ISO 문자열 두 형태 모두 파싱 대응) |
| `bIsLive` | `bool` | 현재 실시간 녹화 진행 여부 (`true`이면 매치 진행 중 또는 비정상 강제 종료 고착 상태) |
| `bIncomplete` | `bool` | 비정상 녹화 중단 플래그 |
| `bKeep` | `bool` | 인게임 잠금 여부 (`true`가 20개 차면 클라이언트가 신규 녹화를 중단함) |
| `Mode` | `String` | 게임 모드 (`solo`, `duo`, `squad`, `solo-fpp`, `duo-fpp`, `squad-fpp` 등) |
| `RecordUserId` | `String` | 녹화한 플레이어의 고유 계정 식별자 (다계정 프로필 자동 분리 기준) |
| `RecordUserNickName` | `String` | 녹화한 플레이어의 인게임 닉네임 |
| `MapName` | `String` | 내부 맵 코드명 |
| `AllDeadOrWin` | `bool` | 팀 전멸 또는 최종 우승까지 매치가 끝났는지 여부 (조기 퇴장 판별에 활용) |

내부 `MapName` 한국어 기본 변환 테이블은 다음과 같으며, 매핑에 없는 신규 맵 코드는 원문 코드명을 그대로 노출하고 설정 파일로 사전을 확장할 수 있게 합니다.

| 내부 `MapName` | 한국어 표시명 |
| :--- | :--- |
| `Baltic_Main` / `Erangel_Main` | 에란겔 |
| `Desert_Main` | 미라마 |
| `Savage_Main` | 사녹 |
| `DihorOtok_Main` | 비켄디 |
| `Tiger_Main` | 태이고 |
| `Kiki_Main` | 데스턴 |
| `Neon_Main` | 론도 |
| `Summerland_Main` | 카라킨 |
| `Chimera_Main` | 파라모 |
| `Heaven_Main` | 헤이븐 |

### 2.4 보조 통계 및 교전 이벤트 파서 (`Best-Effort` 격리 설계)
* `data/` 내부의 `ReplaySummary` 계열 파일에서 최종 등수, 총 킬 수, 헤드샷 수, 총 피해량, 기절시킨 횟수, 스쿼드 팀원 닉네임 및 팀원별 전적을 추출합니다.
* `events/` 및 `data/` 내부의 `kill`, `groggy` 이벤트에서 발생 시각(`time1` 밀리초)과 대상 정보를 추출해 타임라인 교전 마커로 변환합니다.
* **격리 원칙:** 향후 배틀그라운드 업데이트로 `ReplaySummary` 암호화나 스키마가 변경되어 보조 파서가 실패하더라도, 코어 백업·복원 파이프라인은 절대 중단되지 않고 `summary_parse_status = "unavailable"`만 기록한 채 정상 백업을 완료해야 합니다.

---

## 3. Cargo Workspace 및 아키텍처 설계

### 3.1 디렉터리 구조
```text
pubg-replay-backup/
├── Cargo.toml
├── PLAN.md
├── crates/
│   ├── replay-core/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── error.rs
│   │       ├── model.rs
│   │       ├── replay_info.rs
│   │       ├── summary_parser.rs
│   │       ├── folder_token.rs
│   │       ├── patch_compat.rs
│   │       ├── slot_planner.rs
│   │       └── game_settings_check.rs
│   ├── replay-vault/
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── paths.rs
│   │       ├── db.rs
│   │       ├── sidecar.rs
│   │       ├── hash.rs
│   │       ├── fs_retry.rs
│   │       ├── backup_tx.rs
│   │       ├── restore_tx.rs
│   │       ├── spool.rs
│   │       ├── archive_zst.rs
│   │       ├── package_io.rs
│   │       └── quota_gc.rs
│   └── replay-daemon/
│       ├── Cargo.toml
│       └── src/
│           ├── lib.rs
│           ├── platform.rs
│           ├── watcher_fsm.rs
│           ├── governor.rs
│           ├── pending_swap.rs
│           ├── steam_probe.rs
│           └── single_instance.rs
└── apps/
    ├── replay-cli/
    │   ├── Cargo.toml
    │   └── src/
    │       └── main.rs
    └── replay-desktop/
        ├── Cargo.toml
        ├── build.rs
        └── src/
            ├── main.rs
            ├── app_store.rs
            ├── tray.rs
            ├── theme.rs
            └── views/
                ├── mod.rs
                ├── header_bar.rs
                ├── sidebar.rs
                ├── match_table.rs
                ├── inspector_panel.rs
                ├── swap_drawer.rs
                └── settings_modal.rs
```

### 3.2 Workspace 의존성 구성 (`Cargo.toml`)
버전은 0단계에서 `cargo info`로 최신 패치 버전을 확인하여 고정합니다.

```toml
[workspace]
resolver = "2"
members = [
    "crates/replay-core",
    "crates/replay-vault",
    "crates/replay-daemon",
    "apps/replay-cli",
    "apps/replay-desktop",
]

[workspace.package]
version = "0.1.0"
edition = "2024"
license = "MIT"

[workspace.dependencies]
gpui-kit = "1.0"
gpui-tray = { version = "0.3", default-features = false, features = ["gpui-kit", "menu-state"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
byteorder = "1"
rusqlite = { version = "0.32", features = ["bundled", "chrono"] }
blake3 = "1"
zstd = "0.13"
tar = "0.4"
notify = "7"
sysinfo = "0.33"
interprocess = "2"
flume = "0.11"
chrono = { version = "0.4", features = ["serde"] }
uuid = { version = "1", features = ["v4", "serde"] }
thiserror = "2"
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["env-filter"] }
toml = "0.8"
walkdir = "2"
tempfile = "3"

[target.'cfg(windows)'.dependencies]
winreg = "0.55"
windows-sys = { version = "0.59", features = [
    "Win32_Foundation",
    "Win32_Storage_FileSystem",
    "Win32_System_Threading",
] }
```

### 3.3 핵심 도메인 모델 시그니처 (`replay-core`)
`replay-core`는 파일 시스템이나 UI에 직접 결합하지 않는 순수 데이터와 상태 계산만 담당합니다.

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StringEncoding {
    Utf8,
    Utf16Le,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PatchCompatibility {
    ExactMatch,
    MinorHotfixCompatible,
    MajorMismatch,
    UnknownBaseline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum StorageState {
    RawDirectory,
    CompressedArchive,
    SpoolPending,
    MissingOnDisk,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum IntegrityStatus {
    Verified,
    IncompleteCapture,
    RepairedCopy,
    HashMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct PatchSignature {
    pub network_version: u32,
    pub changelist: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SwapPlan {
    pub to_backup_first: Vec<String>,
    pub to_evict_from_demos: Vec<String>,
    pub to_restore_into_demos: Vec<String>,
    pub resulting_active_count: usize,
    pub free_recording_slots: usize,
}
```

---

## 4. 저장소(`Vault`), 자가 복구(`Self-Healing`), 비상 스풀 설계

### 4.1 실행 모드 및 경로 해석 규칙 (`Portable Mode` 지원)
실행 파일(`replay-desktop.exe`)과 동일한 디렉터리에 `portable.toml` 파일이 존재하는지 먼저 검사합니다.
* **포터블 모드 (`portable.toml` 존재 시):** 레지스트리와 로컬 `%APPDATA%`에 아무것도 기록하지 않고 실행 파일 기준 `./Vault/`에 데이터베이스, 설정, 백업본, 스풀을 모두 저장합니다. PC방에서 외장 USB만으로 실행·수거할 때 사용합니다.
* **일반 설치 모드:** 설정 및 로컬 스풀은 `%LOCALAPPDATA%\PubgReplayBackup\`에 두고, 본 보관소(`Vault`) 위치는 사용자가 원하는 대용량 드라이브(예: `D:\PUBGReplayVault\`)로 자유롭게 지정·이전할 수 있습니다.

### 4.2 보관소 디렉터리 트리 레이아웃
```text
PUBGReplayVault/
├── vault.db
├── vault.db-wal
├── config.toml
├── .staging/
│   └── tx_<UUID>/
├── active_patch/
│   └── net_<NetworkVersion>_cl_<Changelist>/
│       └── <MatchFolderName>/
│           ├── vault_sidecar.json
│           ├── PUBG.replayinfo
│           ├── PUBG.demo
│           ├── checkpoints/
│           ├── data/
│           └── events/
└── archived_patches/
    └── net_<OldNetVer>_cl_<OldCL>/
        └── <MatchFolderName>.tar.zst
```

### 4.3 `SQLite` 데이터베이스 스키마 (`WAL` 모드 필수)
초기화 시 `PRAGMA journal_mode = WAL;`, `PRAGMA foreign_keys = ON;`, `PRAGMA synchronous = NORMAL;`을 적용합니다.

```sql
CREATE TABLE IF NOT EXISTS patch_eras (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    network_version INTEGER NOT NULL,
    changelist INTEGER NOT NULL,
    steam_build_id TEXT,
    user_label TEXT,
    first_seen_at TEXT NOT NULL,
    last_seen_at TEXT NOT NULL,
    is_current INTEGER NOT NULL DEFAULT 0,
    UNIQUE(network_version, changelist)
);

CREATE TABLE IF NOT EXISTS replays (
    match_id TEXT PRIMARY KEY,
    folder_name TEXT NOT NULL UNIQUE,
    patch_era_id INTEGER NOT NULL REFERENCES patch_eras(id),
    platform_tag TEXT NOT NULL,
    record_user_id TEXT NOT NULL,
    record_user_nick TEXT NOT NULL,
    map_code TEXT NOT NULL,
    game_mode TEXT NOT NULL,
    recorded_at TEXT NOT NULL,
    duration_ms INTEGER NOT NULL,
    all_dead_or_win INTEGER NOT NULL,
    in_game_keep INTEGER NOT NULL,
    friendly_name TEXT NOT NULL,
    rank INTEGER,
    kills INTEGER,
    headshots INTEGER,
    damage REAL,
    teammates_json TEXT,
    combat_events_json TEXT,
    storage_state TEXT NOT NULL,
    integrity_status TEXT NOT NULL,
    vault_rel_path TEXT NOT NULL,
    total_bytes INTEGER NOT NULL,
    tree_blake3 TEXT NOT NULL,
    is_pinned INTEGER NOT NULL DEFAULT 0,
    needs_video_capture INTEGER NOT NULL DEFAULT 0,
    user_title TEXT NOT NULL DEFAULT '',
    user_note TEXT NOT NULL DEFAULT '',
    tags_json TEXT NOT NULL DEFAULT '[]',
    backed_up_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS replay_files (
    match_id TEXT NOT NULL REFERENCES replays(match_id) ON DELETE CASCADE,
    rel_path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    file_blake3 TEXT NOT NULL,
    PRIMARY KEY (match_id, rel_path)
);

CREATE TABLE IF NOT EXISTS timeline_bookmarks (
    id TEXT PRIMARY KEY,
    match_id TEXT NOT NULL REFERENCES replays(match_id) ON DELETE CASCADE,
    offset_ms INTEGER NOT NULL,
    label TEXT NOT NULL,
    tag TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS slot_presets (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    description TEXT NOT NULL DEFAULT '',
    match_ids_json TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS slot_snapshots (
    id TEXT PRIMARY KEY,
    reason TEXT NOT NULL,
    folder_names_json TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS pending_swap_queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    requested_match_ids_json TEXT NOT NULL,
    max_active_slots INTEGER NOT NULL,
    requested_at TEXT NOT NULL
);
```

### 4.4 `vault_sidecar.json` 및 무손실 자가 복구(`Self-Healing`)
사용자가 입력한 제목, 메모, 태그, 별표(`is_pinned`), 영상 녹화 필요(`needs_video_capture`), 타임라인 북마크 목록, 파일별 `BLAKE3` 해시는 `SQLite`에만 두지 않고 각 매치 폴더 내부(압축 아카이브 전환 시 `.tar.zst` 루트 엔트리 내부 포함)의 `vault_sidecar.json`에 항상 동기화하여 저장합니다.
* `vault.db`가 손상되거나 삭제된 경우, `active_patch/` 및 `archived_patches/` 디렉터리를 순회하며 `vault_sidecar.json`과 `PUBG.replayinfo`를 읽어 사용자 메모와 북마크까지 100% 원형 그대로 `SQLite` 인덱스를 재구축합니다.
* `Demos` 폴더로 경기를 복원할 때는 `vault_sidecar.json`을 복사 대상에서 제외하여 순정 리플레이 폴더 구조만 게임 클라이언트에 노출합니다.

### 4.5 원자적 백업 트랜잭션 (`Crash-Safe Backup`)
1. `Vault/.staging/tx_<UUID>/` 임시 디렉터리를 생성합니다.
2. 원본 `Demos/<MatchFolder>`의 모든 하위 파일을 지수 백오프 재시도 래퍼를 통해 복사하면서 동시에 각 파일의 `BLAKE3` 해시를 스트리밍 계산합니다.
3. 복사 도중 원본 폴더의 파일 개수나 크기가 변했는지 재검증하고, 전체 정렬된 `(상대경로, 파일크기, 파일해시)` 목록으로 디렉터리 트리 해시(`tree_blake3`)를 산출합니다.
4. 스테이징 폴더 내부에 `vault_sidecar.json`을 기록하고 디스크 플러시(`sync_all`)합니다.
5. `fs::rename`으로 `active_patch/net_<Ver>_cl_<CL>/<MatchFolder>` 최종 위치로 원자적 이동합니다.
6. `SQLite` 트랜잭션으로 `patch_eras`, `replays`, `replay_files`를 한 번에 커밋합니다.
7. 앱 시작 시 `.staging/`에 남아 있는 미완성 임시 폴더는 자동으로 일괄 정리합니다.

### 4.6 `.pubgreplay` 단일 공유 패키지 규격
스쿼드원, 코치, 영상 편집자와 다시 보기를 주고받기 위한 단일 파일 포맷입니다.
* 확장자는 `.pubgreplay`이며 내부 포맷은 `zstd` 압축된 `tar` 스트림입니다.
* 패키지 최상위에는 `package_manifest.json`(포맷 버전, 패치 시그니처, 매치 목록, 파일별 `BLAKE3` 해시, 작성자 타임라인 북마크)과 1개 이상의 매치 폴더가 포함됩니다.
* 가져오기(드래그 앤 드롭 또는 파일 열기) 시 임시 폴더에서 모든 파일의 `BLAKE3` 해시와 경로 탈출(`Zip Slip` — `..` 또는 절대 경로 포함 여부) 보안 검사를 통과한 뒤에만 `Vault`로 등록합니다.

---

## 5. 20슬롯 스왑 엔진 및 패치 생명주기 관리 알고리즘

### 5.1 슬롯 스왑 7단계 안전 프로토콜 (`Sync-Before-Swap`)
게임 내 다시 보기 상한은 20개이므로, 보관소에서 $K$개($1 \le K \le 20$)의 경기를 불러올 때 아래 순서를 엄격히 따릅니다.

1. **활성 상태 및 핸들 점유 사전 검사:** 현재 `Demos` 내 어느 폴더든 `bIsLive == true`이거나, 교체 대상 폴더 내 파일에 `TslGame.exe`의 열림 핸들(리플레이 시청 중)이 감지되면 즉시 실행하지 않고 `pending_swap_queue`에 등록한 뒤 사용자에게 "매치 녹화 또는 시청 종료 직후 자동 반영됨"을 알립니다.
2. **선행 전수 백업 (`Zero Data Loss Gate`):** 현재 `Demos`에 존재하는 폴더 중 `Vault`에 없거나 `PUBG.replayinfo` 메타데이터(`FriendlyName`, `bKeep`)가 변경된 항목을 먼저 모두 백업·동기화합니다. 백업 검증이 실패하면 슬롯 교체를 즉시 중단하여 원본 유실을 원천 차단합니다.
3. **직전 슬롯 스냅샷 자동 저장:** 교체 직전 `Demos`에 들어 있던 폴더 목록을 `slot_snapshots` 테이블에 기록하여 언제든 1클릭으로 직전 상태로 되돌릴 수 있게 합니다.
4. **목표 슬롯 상한 계산:** 기본 활성 상한은 **19칸**(불러온 직후 게임을 플레이해도 다음 1경기가 즉시 녹화될 여유 1칸 확보)으로 두며, 사용자가 20칸 꽉 채워 불러오기를 명시적으로 요청한 경우에만 20칸을 허용합니다.
5. **회수 대상 선정:** `현재 Demos 폴더 - 불러올 폴더` 중에서 사용자가 `Demos 고정`으로 지정하지 않은 오래된 항목부터 회수하여 `남을 기존 폴더 수 + 새로 적재할 폴더 수 <= 목표 상한(19 또는 20)`을 맞춥니다. 회수 시 하드링크 파일이 있었다면 `BLAKE3` 해시를 원본과 대조해 변조 여부를 점검한 뒤 `Demos`에서만 제거합니다.
6. **고속 하이브리드 적재:**
   * `fs::canonicalize` 및 `Windows` 볼륨 시리얼 번호 비교로 `Vault`와 `Demos`가 동일한 `NTFS` 볼륨인지 확인합니다.
   * **동일 볼륨이며 비압축 상태인 경우:** 0단계 실환경 검증을 통과한 대용량 불변 데이터 파일은 `fs::hard_link`로 즉시 연결(복사 시간 `0.1초` 미만, 추가 디스크 점유 `0바이트`)하고, 클라이언트가 수정할 수 있는 `PUBG.replayinfo`는 독립 파일로 복사합니다. 이때 적재된 `PUBG.replayinfo`의 `bKeep` 값은 잠금 20개 포화로 녹화가 막히지 않도록 안전 정책에 맞춰 관리합니다.
   * **타 볼륨이거나 `.tar.zst` 압축 보관본인 경우:** 임시 폴더에 압축 해제·스트림 복사한 뒤 `Demos`로 원자적 이동합니다.
7. **인게임 갱신 안내:** `TslGame.exe`가 실행 중(로비 대기 상태)이면 "게임 내 `경력 -> 다시 보기` 탭에 다시 들어가면 교체된 목록이 즉시 표시됩니다" 토스트를 띄웁니다.

### 5.2 패치 3단계 호환성 판정 및 조기 감지
1. **현재 패치 기준선(`Current Baseline`) 결정:**
   * 가장 최근 녹화된 정상 매치의 `(NetworkVersion, Changelist)`를 기본 기준선으로 삼습니다.
   * 패치 직후 아직 첫 매치를 플레이하기 전이라도 변화를 감지하기 위해, `Windows` 레지스트리(`HKLM\SOFTWARE\WOW6432Node\Valve\Steam` 또는 `HKCU\Software\Valve\Steam`)와 `libraryfolders.vdf`를 통해 `appmanifest_578080.acf`의 `buildid` 및 `TslGame.exe` 파일 수정 시각 변화를 감시합니다. 새 빌드가 감지되면 "신규 클라이언트 업데이트 감지됨 — 첫 매치 완료 전까지 이전 패치 만료 처리 보류 및 안내" 상태로 표시합니다.
2. **3단계 호환성 등급:**
   * `ExactMatch` (완전 호환): `NetworkVersion`과 `Changelist`가 모두 현재 기준선과 일치. 즉시 불러오기 가능.
   * `MinorHotfixCompatible` (호환 유력): 무점검 핫픽스 등으로 `Changelist`만 변경되고 `NetworkVersion`은 동일. 황색 안내 배지와 함께 불러오기 허용.
   * `MajorMismatch` (패치 만료): `NetworkVersion` 불일치. 일반 불러오기 버튼을 비활성화하여 인게임 크래시를 예방하고 `이전 패치 아카이브` 뷰로 자동 분류합니다. 사용자가 실험적 재생을 원할 경우에는 원본을 절대 수정하지 않고 사본의 `PUBG.replayinfo` 버전 값만 현재 기준선으로 치환해 적재하는 격리 실험 기능만 별도 경고 대화상자 뒤에 제공합니다.

---

## 6. 실전 시나리오 19가지 대응 명세

구현 시 아래 19가지 시나리오가 모두 코드와 테스트에 반영되어야 합니다.

| 번호 | 시나리오 | 핵심 구현 메커니즘 |
| :--- | :--- | :--- |
| 1 | 조기 사망 후 로비 복귀 및 즉시 재매칭 | 단일 전역 상태가 아닌 `HashMap<String, FolderLifecycleFsm>`으로 이전 폴더의 `Settling(5초 대기)`과 신규 폴더의 `Recording`을 병렬 처리 |
| 2 | 인게임 옵션에서 다시 보기 설정이 꺼진 채 플레이 | `GameUserSettings.ini` 읽기 전용 파싱으로 다시 보기 비활성화 감지 시 상단 경고 배너 및 트레이 알림 표시 |
| 3 | 로비 튕김 초단기 데모(`60초` 미만)·아케이드 슬롯 낭비 | 모드 자동 태깅 및 기준 시간 미만 세션을 백업 직후 `Demos`에서 우선 비워 정규 매치 녹화 슬롯 확보 |
| 4 | 매치 중 크래시·정전으로 `bIsLive: true` 영구 고착 | `TslGame.exe` 미실행 + `bIsLive: true` + `30초` 무변경 시 `IncompleteCapture`로 자동 격리 백업 및 `bIsLive: false` 복구 사본 생성 도구 제공 |
| 5 | 인게임에서 리플레이 제목 수정 또는 잠금 토글 | 백업 완료된 `Demos` 폴더의 `PUBG.replayinfo` 변경 이벤트를 감시해 `Vault`의 `user_title` 및 `is_pinned`로 양방향 자동 반영 |
| 6 | 인게임에서 리플레이 시청 중 슬롯 교체 클릭 | 대상 폴더 전체 파일에 대한 배타 열기 프로브(`Pre-Swap Handle Probe`) 실패 또는 `bIsLive` 존재 시 `pending_swap_queue`에 예약 후 해제 즉시 실행 |
| 7 | 한 PC에서 본계정·부계정 및 `Steam`·카카오 병행 | `RecordUserId`, `RecordUserNickName`, 폴더 플랫폼 토큰 기준으로 계정 프로필 자동 분리 및 계정별 필터·슬롯 세트 제공 |
| 8 | PC방 플레이 후 외장 USB로 즉시 반출 | `portable.toml` 기반 무설치 포터블 모드 지원, 실행 즉시 기존 `Demos` 내 미백업 경기 전량 USB 자동 수거 |
| 9 | 스쿼드원·코치·편집자에게 경기 전달 | 매니페스트·해시·북마크가 포함된 `.pubgreplay` 단일 파일 내보내기 및 `GPUI` 창 드래그 앤 드롭 가져오기 |
| 10 | 30분 경기 중 교전 시점 빠른 탐색 | `events/kill`, `events/groggy` 타임스탬프 자동 마커 추출 및 사용자 `MM:SS` 타임라인 북마크 메모 저장 |
| 11 | 무점검 마이너 핫픽스 후 리플레이 차단 방지 | `NetworkVersion` 동일 + `Changelist` 상이 시 `MinorHotfixCompatible` 등급으로 판별하여 불필요한 차단 방지 |
| 12 | 정기 패치 전 동영상(`MP4`) 미녹화 하이라이트 보호 | `needs_video_capture` 보호 플래그 부여 시 자동 압축·정리 대상에서 제외하고 패치 전 미녹화 목록 모아 보기 및 알림 제공 |
| 13 | 심볼릭 링크·`NTFS Junction`·테스트 서버 경로 사용 | 다중 감시 경로 프로필 설정 지원 및 `fs::canonicalize` 기반 실제 볼륨 식별 |
| 14 | 외장 SSD 분리 상태에서 게임 플레이 | 본 `Vault` 접근 불가 시 로컬 `%LOCALAPPDATA%\PubgReplayBackup\Spool\`에 비상 백업 후 외장 드라이브 재연결 감지 시 본 `Vault`로 자동 병합 |
| 15 | 하드링크 복원 파일의 원본 오염 위험 | `PUBG.replayinfo`는 항상 독립 복사, 불변 바이너리는 읽기 전용 속성 및 회수 시 `BLAKE3` 해시 재검증으로 원본 무결성 보호 |
| 16 | 정전 등으로 `vault.db` 손상·유실 | 모든 매치 폴더와 압축본 내부에 `vault_sidecar.json`을 동시 기록하여 디스크 스캔만으로 사용자 메모·북마크 포함 DB 100% 자동 재구축 |
| 17 | 수백 경기 누적으로 디스크 용량 부족 | 보관소 할당량 또는 드라이브 최소 여유 공간 설정 시 `1순위: 이전 패치 zstd 압축 -> 2순위: 비보호 구버전 정리` 순으로 스마트 확보 (`현재 패치`·`별표`·`북마크`·`녹화 필요` 경기는 영구 보호) |
| 18 | 바탕화면 아이콘 중복 실행으로 이중 감시 충돌 | `interprocess` 로컬 소켓 및 `Windows` Named Mutex로 단일 인스턴스 강제, 재실행 시 기존 프로세스 메인 창 포커스 활성화 |
| 19 | `Windows Defender` 실시간 스캔·`OneDrive` 잠금 충돌 | 모든 파일 열기·복사·이름 변경에 지수 백오프 재시도(`100ms`, `300ms`, `900ms`, `2000ms`, 최대 5회) 적용 및 `OneDrive` 온라인 전용 경로 경고 |

---

## 7. `GPUI` + `gpui-kit` 인터페이스 및 런타임 상세 설계

### 7.1 트레이 상주 및 `Zero-VRAM` 윈도우 생명주기
`apps/replay-desktop`의 진입점은 아래 생명주기 규칙을 따릅니다.
1. 단일 인스턴스 잠금을 획득하지 못하면 기존 인스턴스에 `IpcCommand::FocusMainWindow`를 전송하고 즉시 종료합니다.
2. `gpui_kit::application().with_quit_mode(gpui::QuitMode::Explicit)`로 앱을 시작하고 `gpui-kit` 테마·컴포넌트 초기화 및 `gpui-tray` 트레이 아이콘을 등록합니다.
3. `--minimized` 인자(예: `Windows` 시작 프로그램 자동 실행)로 켜진 경우에는 초기 `Window`를 생성하지 않고 백그라운드 데몬과 시스템 트레이만 띄워 부팅 직후 그래픽 메모리 점유 `0MB`로 시작합니다.
4. 사용자가 창 닫기 버튼을 누르면 프로세스를 종료하지 않고 해당 `Window`만 닫아 `Direct3D 11` 리소스를 전부 해제합니다. 완전 종료는 트레이 메뉴의 `프로그램 종료` 액션(`gpui::App::quit`)에서만 수행하며, 진행 중인 백업 트랜잭션이 있으면 커밋 완료까지 대기한 뒤 안전하게 종료합니다.

### 7.2 `Game-Aware Governor` 및 비동기 스레드 분리
* **절대 규칙:** `GPUI`의 포그라운드 UI 스레드에서는 `SQLite` 쿼리, 디렉터리 순회, 파일 복사, `BLAKE3` 해싱, `zstd` 압축을 직접 실행하지 않습니다.
* `replay-daemon`이 별도 워커 스레드 풀을 운용하며, UI와는 `flume::Sender<DaemonCommand>` 및 `flume::Receiver<DaemonEvent>`로만 통신합니다.
* `Entity<AppStore>`는 초기화 시 `cx.spawn(...)` 비동기 루프에서 `DaemonEvent`를 수신하여 인메모리 뷰 상태만 갱신하고 `cx.notify()`를 호출합니다.
* `TslGame.exe`가 실행 중이고 활성 매치(`bIsLive == true`)가 감지되면 거버너가 `GovernorMode::InMatchQuiet`로 전환되어 신규 매치 완료 감시 외의 모든 백그라운드 압축·무결성 전수 스캔·쿼터 정리 작업을 즉시 일시 정지하고, 매치가 끝나면 `Windows` `SetThreadPriority`(`THREAD_PRIORITY_BELOW_NORMAL`)가 적용된 워커에서 재개합니다.

### 7.3 화면 구성 및 `gpui-kit` 컴포넌트 매핑
1. **상단 글로벌 상태 바 (`header_bar.rs`)**
   * 좌측: 앱 타이틀, 현재 감지된 패치 버전 배지(예: `Network 851970 / CL 25123456`), 클라이언트 상태 배지(`대기 중`, `매치 녹화 중`, `다시 보기 설정 꺼짐 경고`, `비상 스풀 동작 중`).
   * 중앙: 활성 `Demos` 슬롯 점유 프로그레스 게이지(`14 / 20칸 사용 중 · 여유 6칸`) 및 빠른 `[직전 슬롯 원복]` 버튼.
   * 우측: 계정/플랫폼 프로필 전환 드롭다운(`전체 계정`, 계정별 닉네임), 검색 입력창, 설정 버튼.
2. **좌측 도킹 내비게이션 사이드바 (`sidebar.rs`)**
   * 스마트 필터 섹션:
     * `현재 패치 호환` (재생 가능 경기 전체)
     * `현재 인게임 슬롯` (지금 `Demos`에 적재된 최대 20경기)
     * `영상 녹화 필요` (패치 전 `MP4` 캡처 대상)
     * `즐겨찾기 보관함` (영구 보호 경기)
     * `손상 및 복구 격리함` (`IncompleteCapture` 및 복구 사본)
     * `이전 패치 아카이브` (패치 세대별 접기·펼치기 목록 및 용량 표시)
   * 슬롯 프리셋 세트 섹션: 저장된 묶음 세트 클릭 시 1클릭 스왑 미리보기 호출 및 `[현재 선택으로 새 세트 만들기]` 버튼.
3. **중앙 고속 가상화 매치 테이블 (`match_table.rs`)**
   * `gpui-kit`의 가상화 `DataTable`(또는 `VirtualList` + `VirtualListScrollHandle`)을 사용하여 수천 행에서도 `120 FPS` 스크롤을 유지합니다.
   * 표시 열: 다중 선택 체크박스, 적재 상태 배지(`인게임`, `보관소`, `압축됨`, `스풀`), 호환성 신호등 아이콘, 일시, 맵(한국어), 모드/시점, 계정 닉네임, 결과(`우승` / 등수 / `완료`), 킬·피해량, 길이(`MM:SS`), 사용자 제목·태그, 핀·녹화 필요 아이콘.
   * 우클릭 컨텍스트 메뉴: `인게임 슬롯으로 불러오기`, `인게임 슬롯에서 비우기(보관소 유지)`, `프리셋 세트에 추가`, `.pubgreplay 공유 패키지 내보내기`, `탐색기에서 폴더 열기`, `손상 복구 사본 생성`, `삭제`.
   * 외부 파일 드래그 앤 드롭 영역: `.pubgreplay` 파일 또는 백업 폴더를 창 위로 드래그하면 가져오기 검증 오버레이를 표시합니다.
4. **우측 상세 인스펙터 패널 (`inspector_panel.rs`)**
   * 상단: 사용자 지정 제목 입력창, 태그 편집기, 메모 입력창, `[영구 보존 핀]` 및 `[패치 전 영상 녹화 필요]` 토글.
   * 중단: 스쿼드 팀원 목록 및 개인별 킬·기절·피해량 요약 카드.
   * 하단: 매치 전체 시간(`00:00 ~ MM:SS`) 막대 위에 자동 추출된 킬·기절 이벤트 마커와 사용자 북마크를 시각적으로 배치하고, `[+ 타임라인 북마크 추가]`(`MM:SS` 및 메모) 목록을 제공합니다.
5. **슬롯 스왑 시뮬레이션 드로어 (`swap_drawer.rs`)**
   * `[인게임으로 불러오기]` 실행 시 열리는 확인 패널입니다.
   * `선행 백업될 신규 경기 수`, `새로 적재될 경기 목록`, `슬롯 상한(19칸) 유지를 위해 Demos에서 보관소 대기 상태로 전환될 경기 목록`, `교체 후 남는 녹화 여유 슬롯 수`를 명확히 보여주고 `[지금 교체 실행]`(매치 중일 경우 `[매치 종료 후 자동 교체 예약]`) 버튼을 제공합니다.

---

## 8. 단계별 구현 로드맵 및 검증 기준

구현 에이전트는 각 단계를 마칠 때마다 반드시 `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`를 실행해 경고와 실패가 `0건`임을 확인한 뒤 다음 단계로 넘어가야 합니다.

### 0단계: 실환경 샘플 분석 및 Workspace 초기화
* 로컬 `%LOCALAPPDATA%\TslGame\Saved\Demos` 샘플 파일 바이트 구조 및 재생 중 파일 핸들 동작 검증
* Cargo Workspace 5개 패키지(`replay-core`, `replay-vault`, `replay-daemon`, `replay-cli`, `replay-desktop`) 생성 및 기본 빌드 확인

### 1단계: `replay-core` 파서 및 순수 도메인 로직 완성
* `PUBG.replayinfo` `UTF-8` / `UTF-16LE` 양방향 무손실 파서·직렬화기 구현 및 바이트 단위 일치 라운드트립 테스트
* 폴더명 토크나이저, 맵/모드 매퍼, `ReplaySummary`·`events` 격리 디코더, `GameUserSettings.ini` 읽기 전용 점검기 구현
* 패치 3단계 호환성 판정기 및 19/20슬롯 스왑 플래너(`SwapPlan`) 경계값 단위 테스트 작성

### 2단계: `replay-vault` 자가 복구 저장소 및 패키지 엔진 완성
* `SQLite` `WAL` 스키마 마이그레이션 및 `vault_sidecar.json` 동시 기록기 구현
* `vault.db` 삭제 후 디스크 폴더·압축본만으로 사용자 메모·북마크까지 100% 복원하는 `rebuild_index_from_disk` 통합 테스트 통과
* `.staging` 원자적 백업, 지수 백오프 파일 I/O, `BLAKE3` 트리 해시 검증, 로컬 비상 `Spool` 및 본 `Vault` 자동 병합 구현
* 동일 `NTFS` 볼륨 하드링크 + `PUBG.replayinfo` 독립 복사 복원기 및 타 볼륨 복사 폴백, `.pubgreplay` 공유 패키지 내보내기·가져오기(`Zip Slip` 방어 포함) 테스트 통과

### 3단계: `replay-daemon` 실시간 감시자 및 거버너 완성
* 폴더별 병렬 상태 머신(`Detected -> Recording -> Settling(5초) -> Staging -> Verified` 및 `IncompleteCapture` 크래시 수거) 구현
* 인게임 메타데이터(`FriendlyName`, `bKeep`) 변경 양방향 동기화 및 잠금 18개 이상 누적 시 슬롯 여유분 자동 확보 로직 구현
* `Pre-Swap Handle Probe`, `Pending Swap Queue`, `Game-Aware Governor`, 스마트 스토리지 쿼터 GC, `Steam` 빌드 번호 감지, 단일 인스턴스 IPC 잠금 구현

### 4단계: `replay-cli` 통합 및 시뮬레이션 검증
* `status`, `scan`, `watch`, `list`, `swap`, `undo-swap`, `export`, `import`, `repair`, `compress-old`, `rebuild-db` 서브커맨드 구현
* 임시 디렉터리에서 가짜 클라이언트 스트림을 생성하는 자동화 시뮬레이터로 `연속 25경기 녹화 무손실 보존`, `조기 퇴장 동시 재매칭`, `외장 Vault 분리 및 스풀 병합`, `시청 중 스왑 예약` 시나리오 E2E 테스트 통과

### 5단계: `replay-desktop` (`GPUI` + `gpui-kit` + `gpui-tray`) 구현
* `QuitMode::Explicit` 및 트레이 상주 생명주기, 창 닫기 시 `Window` 해제를 통한 `Zero-VRAM` 전환, 단일 인스턴스 포커스 복원 구현
* 상단 상태 바, 좌측 스마트 필터·프리셋 사이드바, 중앙 가상화 `DataTable`, 우측 타임라인 북마크 인스펙터, 슬롯 스왑 전후 비교 드로어, 드래그 앤 드롭 임포트, 설정 모달 구현
* `gpui-kit` 헤드리스 UI 테스트로 테이블 필터링, 다중 선택 스왑 플랜 계산, 경고 배너 렌더링 자동 검증

### 6단계: 실제 배틀그라운드 연동 검증 및 배포 빌드
* 실제 배틀그라운드 클라이언트 실행 상태에서 매치 녹화 완료 자동 백업, 슬롯 교체 후 인게임 다시 보기 목록 즉시 반영, 하드링크 재생 무결성, 매치 중 프레임 타임 간섭 없음을 최종 확인
* `cargo build --release -p replay-desktop -p replay-cli` 릴리스 바이너리 생성 및 일반 설치판·PC방용 포터블 패키지(`portable.toml` 포함) 패키징 구성 완료
