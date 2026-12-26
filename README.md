# Simple Video Player

Rust와 [`egui` (`eframe`)](https://github.com/emilk/egui)로 만든 가벼운 비디오 플레이어입니다.  
외부 FFmpeg 라이브러리를 앱에 링크하지 않고 시스템의 `ffmpeg` / `ffprobe` CLI를 호출하므로 빌드가 간단하고 H.264, H.265(HEVC), AV1, AAC 등 다양한 코덱(`mp4`, `mkv`, `mov`, `avi`, `webm`, `m4v`)을 폭넓게 재생할 수 있습니다.

- **업스케일링 (`FSR` 토글)**: OpenGL 셰이더 기반 **AMD FidelityFX FSR 1.0 (EASU + RCAS)** (확대 시 EASU + RCAS, 원본·축소 시 RCAS 샤프닝, OFF 시 Bilinear)
- **프레임 보간 (`프레임보간` 토글)**: **Windows / macOS / Linux 공통** OpenGL 셰이더 기반 **Optical Flow (MEMC) 움직임 보상 보간** (`RGBA16F` FBO 미지원 시 Linear 블렌딩 자동 폴백, 별도 드라이버 등록 불필요, `Info` 패널에서 실시간 `Render FPS` 확인 가능)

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

GitHub Releases에서는 GitHub Actions macOS 러너 제약으로 **Windows(x64) 바이너리만 제공**합니다. macOS에서는 아래 **[macOS 직접 빌드 가이드](#macos-직접-빌드-가이드)**에 따라 로컬에서 직접 빌드해 사용해 주세요.

- **FFmpeg 설치 (택 1)**:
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

## macOS 직접 빌드 가이드

Apple Silicon(M1~M4)과 Intel Mac 모두 로컬에서 빌드해 사용할 수 있습니다.

### 1. 사전 도구 설치

- **Xcode Command Line Tools** (`clang`, `sips`, `iconutil`, `codesign` 포함):
  ```bash
  xcode-select --install
  ```
- **Rust (`rustup`)**:
  ```bash
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  source "$HOME/.cargo/env"
  ```
  이미 설치되어 있다면 최신 버전으로 업데이트합니다:
  ```bash
  rustup update stable
  ```
- **FFmpeg (선택)**: Homebrew 없이도 앱 실행 후 **`Download FFmpeg`** 버튼으로 자동 설치할 수 있습니다. 미리 설치해 두려면 아래 명령을 실행합니다:
  ```bash
  brew install ffmpeg
  ```

### 2. 저장소 클론, 테스트 및 릴리스 빌드

```bash
git clone https://github.com/zidndk31/Simple-Video-Player.git
cd Simple-Video-Player

# 단위 테스트 실행
cargo test

# 릴리스 빌드 (macOS 11 Big Sur 이상 호환)
MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release
```

- **Apple Silicon Mac**에서는 자동으로 `arm64`, **Intel Mac**에서는 `x86_64` 바이너리가 `target/release/simple-video-player`에 생성됩니다.
- **Intel Mac에서 Apple Silicon(`arm64`)용 바이너리를 크로스 컴파일**하려면 아래 명령을 사용합니다 (결과물: `target/aarch64-apple-darwin/release/simple-video-player`):
  ```bash
  rustup target add aarch64-apple-darwin
  MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release --target aarch64-apple-darwin
  ```

### 3. 바이너리 바로 실행

```bash
# 앱만 실행
./target/release/simple-video-player

# 특정 영상 바로 열기
./target/release/simple-video-player /path/to/video.mp4
```

### 4. `Simple Video Player.app` 번들 생성 및 설치 (선택)

Finder나 Launchpad에서 실행하려면 아래 스크립트를 저장소 루트에서 실행해 `.app` 번들을 만들고 `/Applications` 폴더에 설치합니다:

```bash
set -euo pipefail

BIN_PATH="target/release/simple-video-player" # arm64 크로스 빌드 시 target/aarch64-apple-darwin/release/simple-video-player
APP_DIR="dist/Simple Video Player.app"
ICONSET="dist/AppIcon.iconset"
VERSION="0.1.0"

rm -rf "${APP_DIR}" "${ICONSET}"
mkdir -p "${APP_DIR}/Contents/MacOS" "${APP_DIR}/Contents/Resources" "${ICONSET}"

cp "${BIN_PATH}" "${APP_DIR}/Contents/MacOS/simple-video-player"
chmod +x "${APP_DIR}/Contents/MacOS/simple-video-player"

sips -z 16 16   assets/icon.png --out "${ICONSET}/icon_16x16.png" >/dev/null
sips -z 32 32   assets/icon.png --out "${ICONSET}/icon_16x16@2x.png" >/dev/null
sips -z 32 32   assets/icon.png --out "${ICONSET}/icon_32x32.png" >/dev/null
sips -z 64 64   assets/icon.png --out "${ICONSET}/icon_32x32@2x.png" >/dev/null
sips -z 128 128 assets/icon.png --out "${ICONSET}/icon_128x128.png" >/dev/null
sips -z 256 256 assets/icon.png --out "${ICONSET}/icon_128x128@2x.png" >/dev/null
sips -z 256 256 assets/icon.png --out "${ICONSET}/icon_256x256.png" >/dev/null
iconutil -c icns "${ICONSET}" -o "${APP_DIR}/Contents/Resources/AppIcon.icns"

cat > "${APP_DIR}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>en</string>
  <key>CFBundleDisplayName</key>
  <string>Simple Video Player</string>
  <key>CFBundleExecutable</key>
  <string>simple-video-player</string>
  <key>CFBundleIconFile</key>
  <string>AppIcon</string>
  <key>CFBundleIdentifier</key>
  <string>com.zidndk31.simple-video-player</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>Simple Video Player</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
EOF

codesign --force --deep --sign - "${APP_DIR}"
rm -rf "/Applications/Simple Video Player.app"
cp -R "${APP_DIR}" "/Applications/"
```

### 5. 실행 및 트러블슈팅 참고

- **보안 경고("확인되지 않은 개발자" / "손상되어 열 수 없음")가 표시될 경우**:
  ```bash
  xattr -cr "/Applications/Simple Video Player.app"
  ```
- **Finder 실행 시 FFmpeg 탐색 경로**: GUI로 `.app`을 실행해 셸 `PATH`가 적용되지 않더라도 `실행 파일 폴더(또는 bin/)` → `앱 자동 설치 폴더` → `/opt/homebrew/bin` · `/usr/local/bin` · `/opt/local/bin` 순으로 자동 탐색합니다.
- **macOS 재생 기능 안내**:
  - 상단 **`HW`** 토글: `videotoolbox` 하드웨어 디코딩 사용
  - 하단 **`프레임보간`** 토글: OpenGL 셰이더 **Optical Flow (MEMC)** 움직임 보상 보간 사용 (`RGBA16F` 미지원 시 Linear 자동 폴백)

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
