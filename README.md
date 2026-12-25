# Simple Video Player

Rust와 [`egui` (`eframe`)](https://github.com/emilk/egui)로 만든 가벼운 비디오 플레이어입니다.  
외부 FFmpeg 라이브러리를 앱에 링크하지 않고 시스템의 `ffmpeg` / `ffprobe` CLI를 호출하므로 빌드가 간단하고 H.264, H.265(HEVC), AV1, AAC 등 다양한 코덱(`mp4`, `mkv`, `mov`, `avi`, `webm`, `m4v`)을 폭넓게 재생할 수 있습니다.

---

## 사전 설정 (Windows / macOS)

FFmpeg가 설치되어 있지 않아도 **앱을 실행한 뒤 화면의 `Download FFmpeg` 버튼을 한 번 클릭**하면 OS와 CPU에 맞는 정적 빌드(`ffmpeg` / `ffprobe`)를 자동으로 다운로드·설치해 바로 재생할 수 있습니다. (Homebrew / `winget` 없이 사용 가능)

직접 설치해서 사용하려는 경우 앱은 `실행 파일 폴더(또는 bin/)` → `앱 자동 설치 폴더` → `PATH` 순으로 `ffmpeg`와 `ffprobe`를 찾습니다. (macOS에서는 Finder로 `.app` 실행 시 `/opt/homebrew/bin`, `/usr/local/bin` 경로도 자동 탐색합니다.)

### Windows

- **자동 설치 (권장)**: `simple-video-player.exe` 실행 → `Download FFmpeg` 클릭
- **터미널 설치 (`winget`)**:
  ```powershell
  winget install Gyan.FFmpeg
  ```
  설치 후 **터미널을 새로 열고** 정상 설치 여부를 확인합니다:
  ```powershell
  ffmpeg -version
  ffprobe -version
  ```

> **수동 설치 / 포터블 사용 시**  
> [Gyan.dev FFmpeg Builds](https://www.gyan.dev/ffmpeg/builds/) 또는 [BtbN FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds/releases)에서 압축을 푼 뒤, `ffmpeg.exe`와 `ffprobe.exe`를 `PATH`에 추가하거나 `simple-video-player.exe`와 같은 폴더에 두시면 됩니다.

### macOS

1. GitHub Releases에서 Mac 사양에 맞는 파일을 다운로드합니다:
   - **Apple Silicon (M1 ~ M4)**: `simple-video-player-macos-arm64.zip`
   - **Intel Mac**: `simple-video-player-macos-x64.zip`
2. 압축을 풀고 `Simple Video Player.app`을 `응용 프로그램(Applications)` 폴더로 옮깁니다.
3. 최초 실행 시 macOS 보안 경고("확인되지 않은 개발자" / "손상되어 열 수 없음")가 나타나면 터미널에서 격리 속성을 해제합니다:

   ```bash
   xattr -cr "/Applications/Simple Video Player.app"
   ```

4. **FFmpeg 설치 (택 1)**:
   - **앱 내 자동 설치 (Homebrew 불필요)**: 앱 실행 후 `Download FFmpeg` 버튼 클릭
   - **Homebrew로 직접 설치**:
     ```bash
     brew install ffmpeg
     ```

---

## 직접 빌드하기

### 1. 빌드 도구 준비

- **공통**: [Rust (`rustup`)](https://rustup.rs/) 설치
- **Windows**: [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/)에서 **C++를 사용한 데스크톱 개발** 워크로드 설치
- **macOS**: Xcode Command Line Tools 설치
  ```bash
  xcode-select --install
  ```
- **Linux (Ubuntu / Debian)**:
  ```bash
  sudo apt-get update && sudo apt-get install -y libasound2-dev ffmpeg
  ```

### 2. 클론, 테스트 및 릴리스 빌드

```bash
git clone https://github.com/zidndk31/Simple-Video-Player.git
cd Simple-Video-Player

# 테스트 실행
cargo test

# 릴리스 빌드
cargo build --release
```

### 3. 빌드된 실행 파일 실행

- **Windows (PowerShell)**:
  ```powershell
  .\target\release\simple-video-player.exe
  ```
- **macOS / Linux**:
  ```bash
  ./target/release/simple-video-player
  ```
- 특정 영상 파일을 바로 열려면 파일 경로를 인자로 전달하거나 `cargo run --release`를 사용할 수 있습니다:
  ```bash
  cargo run --release -- /path/to/video.mp4
  ```

---

## 키보드 단축키

| 키 | 동작 |
| :--- | :--- |
| `Space` | 재생 / 일시정지 |
| `←` / `→` | 5초 뒤로 / 앞으로 (`Shift`와 함께 15초) |
| `↑` / `↓` | 볼륨 ±5% |
| `M` | 음소거 토글 |
| `R` | 화면 90° 시계 방향 회전 (`Shift + R` 반시계 방향) |
| `Enter` / `F11` | 전체화면 토글 (`Esc`로 해제) |

---

## 라이선스

[MIT License](LICENSE)

> 이 프로젝트는 FFmpeg 바이너리를 저장소나 실행 파일에 번들하지 않으며, 사용자가 별도로 설치한 `ffmpeg` / `ffprobe` CLI를 호출하여 동작합니다.
