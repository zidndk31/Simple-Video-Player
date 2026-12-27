# Simple Video Player — Agent Context & Development Guidelines

이 문서는 `Simple-Video-Player` 저장소의 아키텍처, 불변 규칙, 디코딩·렌더링 설계 원칙, 창 관리 및 빌드·배포 기준을 통합 정리한 문서입니다. 에이전트는 코드 수정 전 반드시 이 문서를 기준으로 삼아야 합니다.

---

## 1. 프로젝트 개요 및 기술 스택

- **저장소**: `zidndk31/Simple-Video-Player` (`https://github.com/zidndk31/Simple-Video-Player`), MIT License
- **목표**: 외부 FFmpeg C 라이브러리를 링크하지 않고 시스템의 `ffmpeg` / `ffprobe` CLI를 호출하는 초경량 Rust 다크 모드 비디오 플레이어
- **지원 컨테이너**: `mp4`, `mkv`, `mov`, `avi`, `webm`, `m4v` (`SUPPORTED_EXTENSIONS`; MP4/MOV/M4V는 `moov` 직접 파싱 고속 키프레임 탐색 지원)
- **주 타깃 환경**: Windows 11 x64, 하이브리드 GPU(외장 dGPU + 내장 iGPU), 멀티 모니터(가로 주 모니터 + 세로 회전 보조 모니터), `winget install Gyan.FFmpeg`

| 항목 | 구성 | 비고 및 주의사항 |
| :--- | :--- | :--- |
| 언어 / 에디션 | Rust (2021 edition) | [Cargo.toml](Cargo.toml) (`Cargo.lock`은 `.gitignore`로 미추적) |
| GUI / 렌더링 | `eframe 0.31`, `egui 0.31` (`egui_glow` / OpenGL) | 프레임리스 창 (`with_decorations(false)`), 릴리스 콘솔 숨김 (`windows_subsystem = "windows"`) |
| 미디어 디코딩 | 외부 `ffmpeg` / `ffprobe` CLI | 바이너리 미번들, 실행 파일 인접 폴더(`.` 또는 `bin/`) → 앱 자동 다운로드 폴더(`managed_ffmpeg_bin_dir`) → `PATH` 탐색 (macOS `.app` 실행 시 `/opt/homebrew/bin`, `/usr/local/bin`, `/opt/local/bin` 폴백 포함); 미감지 시 외부 크레이트 없이 OS 내장 `curl`+압축 해제 CLI로 원클릭 설치(`download_and_install_ffmpeg`, 이미 설치 시 다운로드 스킵) 지원 |
| 오디오 출력 | `rodio 0.20` (`default-features = false`) | 48kHz 스테레오 `s16le` PCM 파이프 스트리밍, 첫 유성 영상 로드 시 지연 초기화 |
| 파일 대화상자 | `rfd 0.15` | **기본 features(`xdg-portal`) 유지 필수** (`default-features = false` 지정 시 Linux 컴파일 실패) |
| 직렬화 | `serde 1`, `serde_json 1` | `ffprobe` JSON 파싱 및 단일 인스턴스 로컬 TCP IPC |
| Windows FFI / 리소스 | 최소 `extern "system"` 직접 선언 + `winresource 0.1` ([build.rs](build.rs)) | `windows` / `winapi` 크레이트 미사용(`user32`·`dxgi` 최소 심볼만 직접 선언); `assets/icon.ico`는 `.exe` 리소스용, `assets/icon_64.rgba`는 `image` 크레이트 없이 창 아이콘 `include_bytes!` 임베딩용 |
| 릴리스 프로필 | `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true` | 경량 단일 `.exe` 최적화 (패키지별 `opt-level = 3` 오버라이드 금지) |

---

## 2. 에이전트 작업, 토큰 절약 및 Git 불변 규칙 (최우선 준수)

1. **응답 언어**: 항상 **한국어**로 간결하게 답변한다.
2. **토큰 절약 — 도메인 단위 부분 탐색 원칙 (전체 코드 읽기 금지)**:
   - 작업 시작 시 전체 저장소를 훑지 말고, 아래 **3절의 기능별 도메인/파일 라우팅 표**에서 요청과 직접 관련된 **1~2개 파일만** 열어 수정한다.
   - 다른 도메인의 내부 구현을 읽지 말고, 필요한 경우 해당 도메인의 진입 파일(`mod.rs`)에 노출된 공개 인터페이스만 확인한다.
   - 테스트도 수정한 도메인에 대응하는 `tests/<domain>/` 파일만 열며, 단일 파일이 약 **700줄**을 넘어가기 전에 책임별로 하위 모듈을 분리한다.
3. **Git 커밋 / 푸시 / 태그 금지**:
   - **사용자가 명시적으로 요청하기 전에는 절대 `git commit`, `git push`, 태그 생성/푸시를 하지 않는다.**
   - 태그 푸시 요청 시 `git push`까지만 수행하고, **GitHub Actions 실행 완료를 따로 폴링하거나 대기하지 않는다.**
4. **문서 보존 (`README.md`)**:
   - [README.md](README.md)는 사용자가 정리한 간결한 구성(Windows/macOS 사전 설정 + 직접 빌드 커맨드 + 키보드 단축키 표 + MIT 라이선스)을 유지하며, 요청 없이 임의로 섹션을 추가·삭제하지 않는다.
   - 파일 수정 후 `git diff --stat`을 확인해 의도치 않은 파일 변경이 없는지 점검한다.
5. **외부 크레이트 추가 억제**:
   - 바이너리 크기와 빌드 속도를 유지하기 위해 `image`, `windows`/`windows-sys`/`winapi`, `tokio` 등 무거운 외부 크레이트를 임의로 추가하지 않는다.
6. **컴파일 경고 0개 유지**:
   - Linux 호스트 빌드(`cargo test`, `cargo build`)와 Windows x64 GNU 크로스 빌드 모두 **컴파일 경고 0개**를 유지한다.
   - `Stroke::new(1.0_f32, ...)` 등 부동소수점 리터럴에는 `_f32` 접미사를 명시하고, Windows 전용 헬퍼(`sort_gpu_adapters`, `compute_dwm_safe_overscan_rect` 등)는 `#[cfg(any(windows, test))]` 또는 `#[cfg(windows)]`로 조건부 컴파일한다.

---

## 3. 기능별 도메인 모듈 구조 및 실물/테스트 분리 원칙

- **4대 기능 도메인 구조 (`src/` ↔ `tests/` 1:1 미러링)**:
  - `src/main.rs`는 부트스트랩 전용 경량 진입점(`~70줄`)으로 유지하고, 모든 기능은 `gui`, `playback`, `ffmpeg`, `platform` 4개 도메인으로 분리한다.
  - 도메인 간 의존은 각 도메인의 `mod.rs`에 `pub use`로 재노출된 공개 API만 사용하며, UI(`gui/`)에 디코딩·OpenGL·FFmpeg 파싱 로직을 섞지 않는다.
- **실물 코드(`src/`)와 테스트 코드(`tests/`) 완전 분리**:
  - `src/` 하위 파일에는 순수 프로덕션 코드만 두고 인라인 `#[test]` 함수나 테스트 전용 헬퍼를 섞지 않는다.
  - 모든 단위·통합·헤드리스 UI 회귀 테스트는 `tests/<domain>/<name>_tests.rs`에 작성하며, 대응 실물 파일 하단의 `#[cfg(test)] #[path = "../../tests/<domain>/<name>_tests.rs"] mod tests;` 마운트(`Cargo.toml`의 `autotests = false`)로 단일 테스트 바이너리에서 검증한다.

### 3.1 작업 유형별 빠른 라우팅 표 (이 표만 보고 필요한 파일만 열 것)

| 도메인 | 실물 파일 (`src/`) | 대응 테스트 (`tests/`) | 언제 이 파일만 열면 되는가 |
| :--- | :--- | :--- | :--- |
| 진입점 | [src/main.rs](src/main.rs) | — | 앱 부트스트랩, 창 기본 크기/아이콘, Windows dGPU 심볼 |
| **1. GUI** | [src/gui/mod.rs](src/gui/mod.rs) | [tests/gui/app_tests.rs](tests/gui/app_tests.rs) | `VideoPlayerApp` 상태, 비동기 FFmpeg 탐색/설치 폴링, 단축키, 파일 열기/드롭, 창 모드 전환 |
| **1. GUI** | [src/gui/top_bar.rs](src/gui/top_bar.rs) | [tests/gui/app_tests.rs](tests/gui/app_tests.rs) | 44px 상단 타이틀 바, 드래그/최대화, 코덱 배지, `Loop`/`HW`/`FSR`/`Info`/`Open`, 창 버튼 |
| **1. GUI** | [src/gui/bottom_bar.rs](src/gui/bottom_bar.rs) | [tests/gui/app_tests.rs](tests/gui/app_tests.rs) | 92px 하단 컨트롤 바, 타임라인 스크러버, 재생/정지/±10s, 볼륨, 배속 스테퍼, 전체화면 버튼 |
| **1. GUI** | [src/gui/viewport.rs](src/gui/viewport.rs) | [tests/gui/app_tests.rs](tests/gui/app_tests.rs) | 비디오 뷰포트, 빈 화면, FFmpeg 미감지/원클릭 설치 카드, 토스트/오버레이, 비율·픽셀 스냅 |
| **1. GUI** | [src/gui/info_panel.rs](src/gui/info_panel.rs) | [tests/gui/app_tests.rs](tests/gui/app_tests.rs) | 276px 우측 미디어 정보 패널 및 단축키 안내 목록 |
| **1. GUI** | [src/gui/widgets.rs](src/gui/widgets.rs) | [tests/gui/app_tests.rs](tests/gui/app_tests.rs) | 공용 UI 위젯(슬라이더, 아이콘/액션/창 버튼, 토글 필, 배속 스테퍼, 정보 행) |
| **1. GUI** | [src/gui/theme.rs](src/gui/theme.rs) | [tests/gui/theme_tests.rs](tests/gui/theme_tests.rs) | `Palette` 다크 민트 색상 상수(premultiplied alpha), `apply_dark_mint_theme` |
| **1. GUI** | [src/gui/icons.rs](src/gui/icons.rs) | [tests/gui/icons_tests.rs](tests/gui/icons_tests.rs) | `egui::Painter` 기반 순수 벡터 아이콘 드로잉 |
| **2. 영상 재생** | [src/playback/mod.rs](src/playback/mod.rs) | [tests/playback/engine_tests.rs](tests/playback/engine_tests.rs) | `playback` 도메인 공개 API (`PlayerEngine`, `YuvGlRenderer`, `build_paint_callback`) |
| **2. 영상 재생** | [src/playback/engine.rs](src/playback/engine.rs) | [tests/playback/engine_tests.rs](tests/playback/engine_tests.rs) | `PlayerEngine`, `DecodeSession`, 연타 탐색 병합, 오디오 지연 초기화, 고아 프로세스 방지·`"svp-reaper"` |
| **2. 영상 재생** | [src/playback/clock.rs](src/playback/clock.rs) | [tests/playback/engine_tests.rs](tests/playback/engine_tests.rs) | `SharedClock` A/V 동기화, `VideoFrame`, `FramePool`, `yuv420p_frame_len` |
| **2. 영상 재생** | [src/playback/decoder.rs](src/playback/decoder.rs) | [tests/playback/engine_tests.rs](tests/playback/engine_tests.rs) | 비디오/오디오 디코더 스레드, `build_video_filter`, HW 폴백 감시(`stderr_indicates_hw_fallback`) |
| **2. 영상 재생** | [src/playback/seek.rs](src/playback/seek.rs) | [tests/playback/engine_tests.rs](tests/playback/engine_tests.rs) | 키프레임 스냅 계산(`resolve_seek_target`) 및 `SEEK_COOLDOWN` |
| **2. 영상 재생** | [src/playback/video_gl.rs](src/playback/video_gl.rs) | [tests/playback/video_gl_tests.rs](tests/playback/video_gl_tests.rs) | `YuvGlRenderer`, OpenGL 3-평면(`Y/U/V`) 업로드, YCbCr→sRGB·UV 회전, FSR 연동, GL 상태 복원 |
| **2. 영상 재생** | [src/playback/fsr.rs](src/playback/fsr.rs) | [tests/playback/fsr_tests.rs](tests/playback/fsr_tests.rs) | AMD FidelityFX FSR 1.0 (`EASU` + `RCAS`) 멀티패스 FBO 업스케일링 파이프라인 |
| **2. 영상 재생** | [src/playback/gl_shaders.rs](src/playback/gl_shaders.rs) | [tests/playback/video_gl_tests.rs](tests/playback/video_gl_tests.rs) | YUV420P 및 FSR 1.0 (EASU/RCAS) 크로스플랫폼 GLSL 셰이더 소스 |
| **2. 영상 재생** | [src/playback/yuv_color.rs](src/playback/yuv_color.rs) | [tests/playback/video_gl_tests.rs](tests/playback/video_gl_tests.rs) | `YuvColorParams` 색공간(BT.601/709/2020)·색범위 판별 및 90° 회전 삼각함수 |
| **3. FFmpeg 연동** | [src/ffmpeg/mod.rs](src/ffmpeg/mod.rs) | [tests/ffmpeg/ffmpeg_tests.rs](tests/ffmpeg/ffmpeg_tests.rs) | `ffmpeg` 도메인 공개 API, `configure_hidden`, `binary_file_name`, `build_atempo_filter` |
| **3. FFmpeg 연동** | [src/ffmpeg/discovery.rs](src/ffmpeg/discovery.rs) | [tests/ffmpeg/ffmpeg_tests.rs](tests/ffmpeg/ffmpeg_tests.rs) | `FfmpegTools::discover` 병렬 탐색, DXGI GPU 열거, HW 후보 정렬 및 벤더 필터링 |
| **3-1. FFmpeg 다운** | [src/ffmpeg/download.rs](src/ffmpeg/download.rs) | [tests/ffmpeg/download_tests.rs](tests/ffmpeg/download_tests.rs) | **FFmpeg 자동 다운로드 전용** (`download_and_install_ffmpeg`: **기존 FFmpeg 감지 시 다운로드 즉시 스킵**, OS별 정적 빌드 URL, `curl`+압축 해제, 검증 및 `managed_ffmpeg_bin_dir` 원자적 설치) |
| **3. FFmpeg 연동** | [src/ffmpeg/probe.rs](src/ffmpeg/probe.rs) | [tests/ffmpeg/ffmpeg_tests.rs](tests/ffmpeg/ffmpeg_tests.rs) | `MediaInfo`, `probe_media`, `ffprobe` JSON·회전 메타데이터 파싱 |
| **3. FFmpeg 연동** | [src/ffmpeg/mp4_moov.rs](src/ffmpeg/mp4_moov.rs) | [tests/ffmpeg/ffmpeg_tests.rs](tests/ffmpeg/ffmpeg_tests.rs) | MP4/MOV/M4V `moov` 직접 파싱 고속 키프레임 추출(`< 1ms`, `64MB` 상한) |
| **4. 기타 기능** | [src/platform/window.rs](src/platform/window.rs) | [tests/platform/window_tests.rs](tests/platform/window_tests.rs) | 6px 8방향 프레임리스 리사이즈, Win32 DWM-safe 1px 오버스캔 최대화·전체화면 FFI |
| **4. 기타 기능** | [src/platform/single_instance.rs](src/platform/single_instance.rs) | [tests/platform/single_instance_tests.rs](tests/platform/single_instance_tests.rs) | 포트 파일 + 로컬 TCP 단일 인스턴스 보장, `SVP <pid>` 핸드셰이크, `AllowSetForegroundWindow` |
| **4. 기타 기능** | [src/platform/format.rs](src/platform/format.rs) | [tests/platform/format_tests.rs](tests/platform/format_tests.rs) | `format_time`, `format_bytes`, `format_bitrate` 표시용 포맷터 |
| 빌드 스크립트 | [build.rs](build.rs) | — | Windows 타깃 빌드 시 `assets/icon.ico` 및 버전 리소스 컴파일 (`cargo:rerun-if-changed=assets/icon.ico` 유지) |

---

## 4. 디코딩, 회전 및 GPU 렌더링 원칙

### 4.1 `yuv420p` 파이프, 크로마 정렬 및 원본 해상도 원칙 (`rgba` 파이프 금지)
- **RGBA 파이프 금지**: 4K 원본 해상도에서 `rgba` 파이프(`33.18 MB/frame` + CPU `swscale`)는 실시간 파이프 처리량을 초과해 화면 멈춤이나 블랙스크린을 유발한다. 반드시 `yuv420p`(`12.44 MB/frame`, 약 2.7배 절감) 파이프 + `ChildStdout` 직접 읽기(`BufReader` 미사용) + GPU 프래그먼트 셰이더 색변환을 유지한다.
- **홀수 해상도 크로마 크기 일치**: `yuv420p_frame_len`([src/playback/clock.rs](src/playback/clock.rs))과 `upload_yuv_planes`([src/playback/video_gl.rs](src/playback/video_gl.rs)) 모두 크로마 평면 크기를 올림 나눗셈(`w.div_ceil(2)`, `h.div_ceil(2)`)으로 계산해야 홀수 코딩 해상도에서 파이프 프레임 경계와 텍스처 크기가 어긋나지 않는다.
- **색공간 및 색범위 자동 판별 (`YuvColorParams::from_media`)**:
  - `color_range`가 `pc` / `full` / `jpeg`이거나 `pix_fmt`가 `yuvj*`이면 Full Range(`0..255`), 그 외에는 Limited Range(`16..235` / `16..240`)를 사용한다.
  - `color_space` 메타데이터(`bt2020*`, `bt709`, `bt601`/`smpte170m`/`bt470bg`, `smpte240m`)를 우선 따르고, 미지정 시 `long_side >= 1280 || short_side >= 720`이면 BT.709, 미만(SD)이면 BT.601로 폴백한다.
- **해상도 상한 및 배지**: `MediaInfo::decode_dimensions`는 원본 코딩 해상도를 임의로 축소하지 않고, GPU `max_texture_side`(미감지 시 `8192`)를 초과할 때만 짝수 크기로 비례 다운스케일한다. `resolution_badge`는 짧은 변/긴 변 기준으로 가로·세로 영상 모두 동일 등급(`8K`, `4K`, `1440p`, `1080p`, `720p`, `480p`)을 반환한다.

### 4.2 원본 코딩 해상도 디코딩 + GPU 회전
- `ffprobe` 단계([src/ffmpeg/probe.rs](src/ffmpeg/probe.rs))에서 스트림의 **원본 코딩 해상도**(`coded_width`, `coded_height`)와 **Display Matrix / `tags.rotate` 회전 정보**(`rotation_quarters: 0..=3`, 시계 방향 90° 단위)를 분리해 보관한다.
  - `side_data_list[].rotation`은 FFmpeg 규약상 **반시계 방향(CCW)** 각도이므로 부호를 반전(`-deg`)해 시계 방향(CW)으로 변환하며, 숫자뿐 아니라 문자열로 올 수 있으므로 커스텀 역직렬화(`deserialize_opt_f64_num_or_str`)를 유지한다.
  - 레거시 `tags.rotate`는 **시계 방향(CW)** 각도로 해석한다.
- 비디오 FFmpeg 프로세스([src/playback/decoder.rs](src/playback/decoder.rs))는 `-i` 앞에 `-noautorotate`를 전달해 원본 코딩 해상도 그대로 `yuv420p` rawvideo를 출력한다. (HW 가속 시 자동 회전 누락으로 인한 스트라이드 깨짐 방지 및 4K CPU `transpose` 비용 제거)
- 실제 화면 회전(메타데이터 자동 회전 + 사용자 수동 회전 `R` / `Shift+R`)은 [src/playback/video_gl.rs](src/playback/video_gl.rs)의 버텍스 셰이더(`u_rot_cs`)에서 UV 좌표 회전으로 0비용 처리하며, `draw_video_viewport`([src/gui/viewport.rs](src/gui/viewport.rs))에서 화면 비율(`fit_aspect_rect`) 계산 시 `(media_rotation_quarters + user_rotation_quarters) % 2 == 1`이면 가로·세로를 맞바꾼 표시 해상도를 사용한다.

### 4.3 하드웨어 가속(HW Accel), 배속 및 필터 체인
- **기본값 및 필터 순서 필수**: `hw_accel` 초기값은 `false`(CPU 디코딩)이며 사용자가 상단 `HW` 토글로 켠다. `build_video_filter`에서는 반드시 `format=yuv420p`를 `fps=`보다 **앞에** 배치한다(`format=yuv420p,fps=...` 또는 `scale=...,format=yuv420p,fps=...`). `fps=`가 앞에 오면 D3D11VA/DXVA2/CUDA/QSV GPU 서피스가 `vf_fps` 버퍼에 붙잡혀 첫 프레임 이후 디코딩이 멈춘다.
- **프레임레이트 클램핑 및 배속 분리**: 비디오 출력 FPS는 `media.fps.clamp(1.0, 60.0)`으로 제한하며 비디오 FFmpeg에는 배속 필터를 걸지 않고 `SharedClock`(`speed` 배율)로 표시 타이밍과 프레임 드롭만 제어한다. 오디오 FFmpeg에만 `speed != 1.0`일 때 `build_atempo_filter`(`atempo=0.5..=2.0` 체인)를 적용하며, 배속 변경 시 현재 위치에서 디코드 세션을 재시작한다.
- **플랫폼별 우선순위 및 벤더 필터링**:
  - Windows: `cuda` → `d3d11va` → `dxva2` → `qsv` (DXGI COM으로 전용 VRAM 내림차순 정렬하여 외장 dGPU부터 `-hwaccel_device <index>` 지정; PCI 벤더 ID 기준 NVIDIA `0x10DE` 부재 시 `cuda`, Intel `0x8086` 부재 시 `qsv` 제외)
  - Linux: `vaapi` → `cuda` → `qsv` → `vulkan` / macOS: `videotoolbox`
- **자동 폴백 및 세션 캐싱**: HW 후보 실행 시에만 `-loglevel warning` 및 `stderr` 감시 스레드를 붙이고(CPU 모드는 `-loglevel error` + `Stdio::null()`), 첫 프레임 직후 초기 탐색(`is_fresh_probe`)에서 `15ms` 동안 지연 폴백 경고(`stderr_indicates_hw_fallback`)까지 확인한다. 실패 시 다음 후보 또는 CPU로 자동 폴백하며, 확정된 결과를 현재 미디어의 `HwProbeCache`에 캐싱해 이후 Seek 시 재탐색 지연을 없앤다. (참고: AMD VCN은 4K H.264 HW 디코딩을 지원하나 8K H.264는 미지원이므로 CPU 자동 폴백이 정상이다.)

### 4.4 OpenGL 렌더링 및 상태 무결성
- `egui_glow::ShaderVersion::get(gl)`로 셰이더 인터페이스를 감지해 모던 GL에서는 `R8`/`RED`, 레거시/GLES2에서는 `LUMINANCE` 포맷을 사용한다.
- 텍스처 업로드 시 `UNPACK_ALIGNMENT = 1`(및 `use_r8`일 때 `UNPACK_ROW_LENGTH = 0`)을 설정하고, 동일 해상도 프레임은 `tex_sub_image_2d`로 갱신해 재할당을 피한다. 업로드 전 교체된 미사용 대기 프레임은 즉시 `FramePool`에 반환한다.
- 샘플러 유닛(`u_tex_y/u/v` = `0, 1, 2`)은 초기화 시 1회만 바인딩하고, 색변환(`u_yuv_scale`, `u_chroma_coeffs`) 및 회전(`u_rot_cs`) 유니폼은 값이 변경될 때만 업로드한다.
- `YuvGlRenderer::paint`에서 `viewport_in_pixels()`와 `clip_rect_in_pixels()`의 양수 크기를 검사해 `gl.viewport` 및 `gl.scissor`를 동기화하고, 종료 시 반드시 `TEXTURE2`, `TEXTURE1`, `TEXTURE0`을 모두 언바인드(활성 유닛 `TEXTURE0` 유지)한 뒤 `gl.enable(glow::BLEND)`를 복원해 이후 `egui_glow` 오버레이·토스트·테두리가 깨지지 않게 한다.

---

## 5. 창 관리, 전체화면 및 세로/멀티 모니터 규칙

- **최소 창 크기 및 플로팅 테두리/리사이즈**:
  - `with_min_inner_size`는 고배율(125%~200%) 세로 모니터의 논리 너비를 초과하지 않도록 `[360.0, 360.0]`으로 유지한다.
  - 플로팅 상태(`!is_fullscreen && !effective_is_maximized`)에서만 `6px` 가장자리 8방향 리사이즈(`handle_window_resize_edges`, [src/platform/window.rs](src/platform/window.rs))와 창 외곽 `1px` 테두리(`window_border`)를 활성화한다.
- **Windows 하이브리드 GPU(dGPU + 메인보드 iGPU 세로 회전 모니터) DWM 합성 유지**:
  - `AmdPowerXpressRequestHighPerformance = 1` / `NvOptimusEnablement = 1` 심볼을 내보내 OpenGL 컨텍스트를 외장 dGPU에 일관되게 바인딩한다.
  - Windows 11에서 iGPU에 연결된 세로 회전 모니터에 무테두리 OpenGL 창이 `rcMonitor`/`rcWork`와 정확히 일치하는 크기로 배치되면 DWM이 DirectFlip / 독립 MPO 스캔아웃(CASO)으로 승격시키며 회전 스트라이드가 깨지는 드라이버/OS 버그가 발생한다.
  - 이를 막기 위해 Windows(`win_hwnd != 0`)에서는 `ViewportCommand::Maximized(true)` / `Fullscreen(true)` 대신 Win32 모니터 정보를 조회해 인접 모니터와 작업표시줄을 침범하지 않는 바깥 가장자리로 **1px 비가시 오버스캔(`compute_dwm_safe_overscan_rect`)** 사각형을 `SetWindowPos`로 직접 적용한다(`win_custom_maximized`, `win_custom_fullscreen`).
  - 커스텀 최대화 상태에서 타이틀 바 드래그를 시작하면 `win32_restore_rect_for_drag`로 커서 기준 플로팅 크기를 먼저 복원한 뒤 `StartDrag`를 호출한다.
  - **`sync_window_modes` 주의사항**: `win_custom_fullscreen == true`일 때는 OS의 `viewport().fullscreen`이 `false`를 보고하므로, `os_fs` 값으로 `is_fullscreen`을 덮어쓰지 않도록 반드시 조기 반환을 유지한다.
- **최대화 ↔ 전체화면 2단계 전환 및 비-Windows 경로**:
  - OS 네이티브 최대화(`viewport().maximized == true`) 상태에서 바로 전체화면으로 전환하면 Windows `winit` 창 경계가 어긋날 수 있으므로, 먼저 `Maximized(false)`와 `pending_enter_fullscreen = true`를 설정하고 다음 프레임에 최대화 해제를 확인한 뒤 전체화면(Windows 커스텀 전체화면 또는 비-Windows `Fullscreen(true)`)으로 진입한다. 전체화면 해제 시 `restore_maximized_after_fullscreen`에 따라 이전 최대화 또는 플로팅 위치(`win_saved_floating_rect`)를 복원한다.
  - 비-Windows(또는 `win_hwnd == 0` 폴백)에서는 매 프레임 `ctx.input(|i| i.viewport().fullscreen)`과 `is_fullscreen`을 동기화해 외부 창 관리자 해제에도 UI가 일치하도록 한다.
- **몰입형 전체화면 및 물리 픽셀 스냅**:
  - 전체화면 진입 시 상단 타이틀 바, 우측 미디어 정보 패널, 하단 컨트롤 바, 외곽 `1px` 테두리, 뷰포트 `6px` 여백(`shrink`)을 모두 숨긴다.
  - 최소화·모니터 전환 순간 `avail_rect` 크기가 `<= 0`일 수 있으므로 `fit_aspect_rect`에서 방어 후 `intersect`로 클램핑하고, `snap_rect_to_pixels`(`ctx.pixels_per_point()` 기준)로 물리 픽셀 경계에 스냅해 125% / 150% / 175% DPI에서 1px 클리핑을 방지한다.
- **서브프로세스 콘솔 숨김**: Windows에서 실행하는 모든 `ffmpeg` / `ffprobe` / `curl` / `tar` / `powershell` `Command`는 `configure_hidden`을 통해 `CREATE_NO_WINDOW`(`0x0800_0000`) 플래그를 적용한다.

---

## 6. UI, 테마 및 단축키 규칙

- **다크 민트 팔레트 일관성**: 배경·표면·테두리·강조색은 하드코딩하지 않고 [src/gui/theme.rs](src/gui/theme.rs)의 `Palette::*` 상수를 사용한다. `Palette`에 정적 반투명 색상을 추가할 때는 `Color32::from_rgba_premultiplied`(`R, G, B <= A`)를 사용하며, 토스트·센터 플래시·드롭 오버레이처럼 실시간 페이드 알파가 변하는 드로잉에만 `from_rgba_unmultiplied`를 사용한다.
- **상단 타이틀 바 (`44px`, [src/gui/top_bar.rs](src/gui/top_bar.rs))**:
  - 빈 영역 드래그로 창 이동, 더블클릭으로 최대화/복원 토글을 지원한다.
  - 레이아웃 순서: `[로고 24px] [파일명/타이틀 (남은 가로 폭 전체 확장, 말줄임)] [해상도·코덱 배지 (24px 높이)] [Loop] [HW] [FSR] [Info] [Open] | [− □ ×]`
  - 좁은 창이나 세로 모니터에서는 우측 컨트롤 배치 후 `ui.available_width() > 240.0`일 때만 코덱 배지(`4K`, `H264`, `AAC`)를 표시해 버튼 겹침을 방지한다.
- **하단 컨트롤 바 (`92px`, [src/gui/bottom_bar.rs](src/gui/bottom_bar.rs)) 및 우측 정보 패널 (`276px`, [src/gui/info_panel.rs](src/gui/info_panel.rs))**:
  - 하단 바는 전체화면이거나 FFmpeg 탐색 실패 상태일 때 숨긴다.
  - 타임라인 스크러버는 호버 시 타임스탬프 툴팁을 표시하고, 드래그 중에는 `seek_preview_secs`만 갱신한 뒤 **드래그 종료(`drag_stopped`) 또는 클릭 시에만 실제 탐색을 실행**한다.
  - 하단 중앙 스킵 버튼(`<<` / `>>`)은 `±10초` 상대 탐색이며, 우측 배속 스테퍼(`< 1.0x >`)는 `0.3x`~`4.0x` 범위에서 `0.1x` 단위로 조절하고 중앙 숫자 클릭 시 `1.0x`로 리셋한다.
- **UI 금지 사항**:
  - 비디오 뷰포트 클릭/더블클릭에 재생·일시정지·전체화면 동작을 추가하지 않는다.
  - 하단 컨트롤 바에는 `Loop`나 `HW` 버튼을 두지 않는다(상단 바에만 배치).
- **표준 키보드 단축키**: 단축키를 변경하거나 추가할 때는 반드시 [src/gui/mod.rs](src/gui/mod.rs)의 `handle_keyboard_shortcuts`, [src/gui/info_panel.rs](src/gui/info_panel.rs)의 `Shortcuts` 섹션, 그리고 [README.md](README.md)의 단축키 표 3곳을 함께 갱신한다.

| 단축키 | 동작 |
| :--- | :--- |
| `Space` | 재생 / 일시정지 |
| `←` / `→` | 5초 뒤로 / 앞으로 (`Shift` 조합 시 ±15초) |
| `↑` / `↓` | 볼륨 ±5% |
| `M` | 음소거 토글 |
| `R` | 화면 90° 시계 방향 회전 (`Shift + R` 반시계 방향) |
| `Enter` / `F11` | 전체화면 토글 (`Esc`로 해제) |

---

## 7. 성능, 오디오 동기화 및 스레드 안전성 규칙

- **비동기 초기 구동 및 오디오 지연 초기화**:
  - 창이 즉시 뜨도록 FFmpeg 탐색은 `spawn_ffmpeg_discovery`(`"svp-ffmpeg-discover"` 스레드)에서 비동기로 수행하고, CLI 인자로 전달된 초기 파일은 `pending_initial_file`에 보관했다가 탐색 완료 즉시 로드한다. `FfmpegTools::discover` 내부에서도 `ffmpeg -hwaccels`(버전·가속기 동시 파싱), `ffprobe` 확인, DXGI GPU 열거를 `std::thread::scope`로 병렬 실행한다.
  - 오디오 출력 스트림(`ensure_audio_output`)은 콜드 스타트 시 WASAPI / Bluetooth / HDMI 장치 깨우기 지연을 피하기 위해 **유성 미디어를 처음 열 때 지연 초기화**한다.
- **A/V 클럭 동기화, 리페인트 절전 및 프레임 고갈 방지**:
  - `SharedClock`은 유성 재생 시 첫 오디오 청크가 `rodio::Sink`에 공급되는 시점에, 무음 영상 또는 오디오 장치 불가 시 첫 비디오 프레임 시점에 `anchor`를 고정한다.
  - 오디오 큐는 `sink.len() < 5`(약 `200ms`, 청크당 `2048` 프레임 ≈ `42.7ms`)로 짧게 유지해 일시정지·탐색 응답성을 확보한다.
  - 비디오 디코더는 클럭보다 `2.5` 프레임 이상 뒤처지면 늦은 프레임을 드롭하되, **최소 `100ms`마다 1프레임은 반드시 화면에 표시**(`last_presented`)해 고해상도 CPU 디코딩 중에도 화면이 멈추지 않게 한다.
  - UI 스레드는 `pending_seek` 대기 중일 때 `20ms`, 일반 재생 중일 때는 디코더 프레임 도착 시 직접 `request_repaint()`가 호출되므로 `250ms` 저주기 폴백 타이머만 걸어 불필요한 중복 렌더링을 막고, 일시정지·유휴 상태에서는 연속 리페인트를 발생시키지 않는다.
- **버퍼 재사용 및 할당 최소화**:
  - `VideoFrame` 버퍼는 `FramePool`(최대 4개 `Vec<u8>`) 및 디코더 내부 `spare_buf`를 통해 디코더 스레드와 GPU 업로더 사이에서 재사용하며, 해상도 변경 시 크기가 다른 버퍼는 자동 정리한다.
  - 재생 시간(`MM:SS` / `H:MM:SS`) 문자열은 정수 초가 바뀔 때만 포맷해 캐싱하고, HW 상태 툴팁은 `on_hover_ui`로 호버 시에만 조회한다.
- **키프레임 고속 탐색 및 디바운싱**:
  - `resolve_seek_target`에서 상대 탐색(`←`/`→`, `<<`/`>>`)은 현재 위치에서 진행 방향 `±0.20s` 바깥 키프레임 중 목표와 `4.0s` 이내로, 타임라인 클릭/드래그 절대 탐색은 `1.5s` 이내로 스냅하고 `-noaccurate_seek -ss (kf + 0.002)`로 이전 GOP 디코딩 없이 즉시 점프한다.
  - 연속 탐색 입력은 `SEEK_COOLDOWN`(`85ms`) 동안 `PendingSeek`으로 병합(기존 오디오 즉시 일시정지 및 타임라인 위치 선반영)해 FFmpeg 서브프로세스 폭주를 막는다.

---

## 8. 빌드, 테스트 및 배포 규칙

### 8.1 빌드 및 테스트 명령어
- **Ubuntu Linux VM 초기 패키지 및 크로스 타깃 준비** (최초 1회):
  ```bash
  sudo apt-get update && sudo apt-get install -y libasound2-dev ffmpeg mingw-w64
  rustup target add x86_64-pc-windows-gnu
  ```
  (`libasound2-dev`는 `rodio`/`alsa-sys` 빌드에, `ffmpeg`는 실제 MP4 생성·회전·키프레임 통합 테스트에, `mingw-w64`는 `x86_64-w64-mingw32-gcc` 및 `winresource` 아이콘 컴파일용 `windres`에 필요하다.)
- **호스트 단위·통합 테스트 및 릴리스 빌드**:
  ```bash
  cargo test --quiet
  cargo build --release
  ```
- **Linux에서 Windows x64 크로스 릴리스 빌드**:
  ```bash
  CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc cargo build --release --target x86_64-pc-windows-gnu
  ```
- **헤드리스 UI/재생 검증 (Linux VM)**:
  `xvfb-run -a -s "-screen 0 1280x800x24"` 환경에서 실행 후 `ffmpeg -f x11grab`으로 실제 렌더링 화면 캡처 검증이 가능하다.

### 8.2 수동 회귀 테스트 체크리스트
- 가로 주 모니터 및 iGPU 세로 회전 보조 모니터(100% / 125% / 150% / 175% DPI 배율)에서 플로팅 ↔ 최대화 ↔ 전체화면(`Enter` / `F11` / `Esc`) 전환 및 타이틀 바 드래그 복원
- 회전 메타데이터가 포함된 스마트폰 세로 영상의 CPU / HW 가속 재생 및 `R` / `Shift+R` 수동 회전
- 탐색(`←`/`→`, `<<`/`>>`, 타임라인 클릭/드래그), 배속(`0.3x`~`4.0x`), 반복 재생(`Loop`), 단일 인스턴스 재실행 포커스 및 파일 전달

### 8.3 GitHub Actions 릴리스 워크플로 주의사항 (필수)
- [.github/workflows/release.yml](.github/workflows/release.yml)은 `v*` 태그 푸시(또는 `workflow_dispatch`) 시 `windows-latest`(x64 `.exe`)에서 `cargo test` → `cargo build --release`를 수행하고, 태그 푸시인 경우 `release` 잡에서 GitHub Release에 첨부한다. (macOS는 로컬 직접 빌드 가이드를 사용한다.)
- **SHA-256 Git 저장소 주의**: 이 저장소는 SHA-256 객체 포맷(`git rev-parse --show-object-format` = `sha256`)을 사용하므로 `actions/checkout@v4`가 실패한다. 워크플로의 모든 빌드 잡에 있는 네이티브 `git clone --depth 1 --branch "${{ github.ref_name }}" ...` 단계를 **절대 `actions/checkout`으로 변경하지 않는다.**
