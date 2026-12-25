# Simple Video Player

Rust와 [`egui` (`eframe`)](https://github.com/emilk/egui)로 만든 가벼운 MP4 비디오 플레이어입니다.  
외부 FFmpeg 라이브러리를 앱에 링크하지 않고 시스템의 `ffmpeg` / `ffprobe` CLI를 호출하므로 빌드가 간단하고 H.264, H.265(HEVC), AV1, AAC 등 다양한 MP4 코덱을 폭넓게 재생할 수 있습니다.

## 사전 준비: FFmpeg 설치

앱 실행 시 `PATH` 또는 실행 파일(`.exe`)과 같은 폴더(또는 `bin/` 하위 폴더)에서 `ffmpeg`와 `ffprobe`를 자동으로 찾습니다.

### Windows (`winget` 권장)

PowerShell 또는 CMD에서 아래 명령어 한 줄로 FFmpeg 설치 및 `PATH` 등록을 완료할 수 있습니다:

```powershell
winget install Gyan.FFmpeg
```

설치 후 **터미널을 새로 열고** 정상 설치 여부를 확인합니다:

```powershell
ffmpeg -version
ffprobe -version
```

> **수동 설치 / 포터블 사용 시**  
> [Gyan.dev FFmpeg Builds](https://www.gyan.dev/ffmpeg/builds/) 또는 [BtbN FFmpeg-Builds](https://github.com/BtbN/FFmpeg-Builds/releases)에서 압축을 푼 뒤, `ffmpeg.exe`와 `ffprobe.exe`가 있는 `bin` 폴더를 `PATH`에 추가하거나 빌드된 `simple-video-player.exe`와 같은 폴더에 두시면 됩니다.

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
