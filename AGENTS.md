# Simple Video Player — Agent Context & Development Guidelines

이 문서는 `Simple-Video-Player` 저장소의 아키텍처, 불변 규칙, 렌더링/디코딩 설계 원칙, 작업 제약사항 및 현재 진행 상태를 통합 정리한 기준 문서입니다. 다음 세션의 에이전트는 코드 작성 전 반드시 이 문서를 기준으로 삼아야 합니다.

---

## 1. 프로젝트 개요 및 기술 스택

- **저장소**: `zidndk31/Simple-Video-Player` (`https://github.com/zidndk31/Simple-Video-Player`), MIT License
- **목표**: 외부 FFmpeg C 라이브러리를 링크하지 않고 시스템의 `ffmpeg` / `ffprobe` CLI를 호출하는 초경량 Rust 다크 모드 비디오 플레이어
- **사용자 타깃 환경**: Windows 11 x64, AMD Radeon RX 9070 XT (dGPU) + AMD Radeon(TM) Graphics (iGPU), 멀티 모니터(가로 주 모니터 + 세로 전환 보조 모니터), `winget install Gyan.FFmpeg`

| 항목 | 구성 | 비고 및 주의사항 |
| :--- | :--- | :--- |
| 언어 / 에디션 | Rust (2021 edition) | [Cargo.toml](Cargo.toml) |
| GUI / 렌더링 | `eframe 0.31`, `egui 0.31` (`egui_glow` / OpenGL) | 프레임리스 창 (`with_decorations(false)`) |
| 미디어 디코딩 | 외부 `ffmpeg` / `ffprobe` CLI | 바이너리 미번들, 실행 파일 인접 폴더(`.` 또는 `bin/`) 우선 탐색 후 `PATH` 탐색 |
| 오디오 출력 | `rodio 0.20` (`default-features = false`) | 48kHz 스테레오 `s16le` PCM 파이프 스트리밍, 첫 유성 영상 로드 시 지연 초기화 |
| 파일 대화상자 | `rfd 0.15` | **기본 features 유지 필수** (`default-features = false` 지정 시 Linux에서 `zbus`/`async_io` 컴파일 실패) |
| 직렬화 | `serde 1`, `serde_json 1` | `ffprobe` JSON 파싱 및 단일 인스턴스 TCP IPC |
| Windows 리소스 | `winresource 0.1` ([build.rs](build.rs)) | `assets/icon.ico`(실행 파일 아이콘) 및 버전 메타데이터 임베딩 (`assets/icon_64.rgba`는 창 아이콘용) |
| 릴리스 프로필 | `opt-level = "z"`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true` | 경량 단일 `.exe` 최적화 (Windows x64 빌드 약 3.35 MB; 패키지별 `opt-level = 3` 오버라이드 금지) |

---

## 2. 에이전트 작업 및 Git 불변 규칙 (최우선 준수)

1. **응답 언어**: 항상 **한국어**로 간결하게 답변한다.
2. **Git 커밋 / 푸시 / 태그 금지**:
   - **사용자가 명시적으로 요청하기 전에는 절대 `git commit`, `git push`, 태그 생성/푸시를 하지 않는다.**
   - 태그 푸시 요청 시 `git push`까지만 수행하고, **GitHub Actions 실행 완료를 따로 폴링하거나 대기하지 않는다.**
3. **문서 보존 (`README.md`)**:
   - [README.md](README.md)는 사용자가 간결하게 정리한 구성(`winget install Gyan.FFmpeg` 안내 + 키보드 단축키 표 + MIT 라이선스)을 유지하며, 과거에 제거된 섹션을 임의로 복원하지 않는다.
   - 패치나 파일 수정 후 `git diff --stat`을 확인해 문서 파일이 의도치 않게 덮어씌워지지 않았는지 점검한다.
4. **컴파일 경고 0개 유지**:
   - Linux 호스트 빌드(`cargo test`, `cargo build`)와 Windows x64 GNU 크로스 빌드 모두 **컴파일 경고 0개**를 유지한다.
   - `Stroke::new(1.0_f32, ...)` 등 부동소수점 리터럴에는 `_f32` 접미사를 명시하고, Windows 전용 헬퍼(`sort_gpu_adapters` 등)는 `#[cfg(any(windows, test))]`로 조건부 컴파일한다.

---

## 3. 모듈 구조 및 책임 경계

새 코드를 추가할 때는 아래 모듈 경계를 유지하고, UI 코드([src/main.rs](src/main.rs))에 디코딩이나 OpenGL 저수준 로직을 섞지 않는다.

| 파일 | 핵심 책임 | 설계 및 구현 주의사항 |
| :--- | :--- | :--- |
| [src/main.rs](src/main.rs) | `VideoPlayerApp` 상태, 프레임리스 창 제어·가장자리 리사이즈, 비동기 FFmpeg 초기 탐색, 키보드 단축키, 상단/하단/정보 패널 UI, 전체화면 전환 | UI 클로저 내부에서 `self` 가변 대여 충돌을 피하기 위해 액션 플래그(`action_*`)로 모은 뒤 클로저 밖에서 적용 |
| [src/player.rs](src/player.rs) | `PlayerEngine`, `DecodeSession`, `SharedClock`, 비디오/오디오 디코더 스레드, 키프레임 스냅 탐색 및 연타 병합, `FramePool` 재사용 | 세션 종료 시 `DecodeSession::stop`으로 서브프로세스를 즉시 `kill()`해 파이프 블로킹을 깨고 `"svp-reaper"` 스레드에서 비동기 회수(앱 종료 시에만 동기 회수) |
| [src/ffmpeg.rs](src/ffmpeg.rs) | `FfmpegTools::discover` 병렬 탐색, DXGI GPU 어댑터 열거(Windows), `ffprobe` 메타데이터 파싱, MP4 `moov` 키프레임 직접 파싱 | `probe_mp4_keyframes`는 `mdat`를 `Seek`으로 건너뛰어 대용량 4K 파일도 `< 1ms` 내에 완료되어야 함 (`MAX_MOOV_BYTES = 64MB`) |
| [src/video_gl.rs](src/video_gl.rs) | `YuvGlRenderer`, OpenGL 3-평면(`Y/U/V` `R8`/`LUMINANCE`) 텍스처 업로드, YCbCr→sRGB 색변환 및 UV 회전 셰이더 | `PaintCallback` 실행 시 뷰포트/클립 영역 동기화 후, 종료 시 반드시 `egui_glow`가 기대하는 GL 상태(`BLEND` 활성화, `TEXTURE0` 언바인드) 복원 |
| [src/single_instance.rs](src/single_instance.rs) | 로컬 루프백 TCP + 포트/락 파일 단일 인스턴스 보장, 재실행 시 파일 경로 및 창 포커스 전달 | Windows `AllowSetForegroundWindow` 호출 후 포커스 요청, `has_pending`(`AtomicBool`) 무잠금 폴링, `60ms` 연결 타임아웃 및 3초 이상 된 stale lock 즉시 회수 |
| [src/theme.rs](src/theme.rs) | `Palette` 색상 상수 및 `apply_dark_mint_theme` (`#10151A` 배경 + `#2EE6B8` 민트) | 하드코딩 색상 대신 `Palette::*` 상수 사용; 반투명 상수(`MINT_SUBTLE`, `MINT_GLOW`)는 반드시 **premultiplied alpha (`R, G, B <= A`)** 유지 |
| [src/icons.rs](src/icons.rs) | `egui::Painter` 기반 순수 벡터 아이콘 드로잉 (`draw_arc` 등 매 프레임 힙 할당 없음) | 외부 PNG/SVG 리소스나 아이콘 폰트 의존 금지 (실행 파일 용량 절감 및 고배율 DPI 선명도 유지) |
| [build.rs](build.rs) | Windows 타깃 빌드 시 `assets/icon.ico` 및 버전 리소스 컴파일 | `cargo:rerun-if-changed=assets/icon.ico` 유지 |

---

## 4. 디코딩, 회전 및 GPU 렌더링 원칙

### 4.1 `yuv420p` 파이프 및 원본 해상도 원칙 (`rgba` 파이프 금지)
- **RGBA 파이프 금지**: 4K 원본 해상도에서 `rgba` 파이프(`33.18 MB/frame` + CPU `swscale`)는 실시간 파이프 처리량을 초과해 화면 멈춤이나 블랙스크린을 유발한다. 반드시 `yuv420p`(`12.44 MB/frame`, 약 2.7배 절감) 파이프 + `ChildStdout` 직접 읽기(`BufReader` 미사용) + GPU 프래그먼트 셰이더 색변환(BT.709 / BT.601 / BT.2020 및 TV Limited / PC Full 색범위 자동 감지)을 유지한다.
- **해상도 상한**: `MediaInfo::decode_dimensions`는 원본 해상도를 임의로 축소하지 않고, GPU `max_texture_side`(미감지 시 `8192`)를 초과할 때만 짝수 크기로 비례 다운스케일한다. `resolution_badge`는 짧은 변/긴 변 기준으로 가로·세로 영상 모두 동일 등급(`8K`, `4K`, `1440p`, `1080p`, `720p`, `480p`)을 반환한다.

### 4.2 원본 코딩 해상도 디코딩 + GPU 회전
- `ffprobe` 단계([src/ffmpeg.rs](src/ffmpeg.rs))에서 스트림의 **원본 코딩 해상도**(`coded_width`, `coded_height`)와 **Display Matrix / `tags.rotate` 회전 정보**(`rotation_quarters: 0..=3`, 시계 방향 90° 단위)를 분리해 보관한다.
  - `side_data_list[].rotation`은 FFmpeg 규약상 **반시계 방향(CCW)** 각도이므로 부호를 반전(`-deg`)해 시계 방향(CW)으로 변환한다.
  - `tags.rotate`는 **시계 방향(CW)** 각도로 해석한다.
  - `side_data_list[].rotation`은 `ffprobe` 버전에 따라 JSON 숫자뿐 아니라 문자열로 올 수 있으므로 커스텀 역직렬화를 유지한다.
- 비디오 FFmpeg 프로세스([src/player.rs](src/player.rs))는 `-i` 앞에 `-noautorotate`를 전달해 원본 코딩 해상도 그대로 `yuv420p` rawvideo를 출력한다.
  - 이유: CPU 및 하드웨어 가속(`cuda`, `d3d11va`, `dxva2`, `qsv`) 환경에서 FFmpeg 자동 회전이 스킵되거나 실패할 때 프레임 크기와 스트라이드가 어긋나 화면이 대각선으로 깨지는 문제를 근본적으로 차단하고, 4K/60fps 영상의 CPU `transpose` 비용도 제거한다.
- 실제 화면 회전(메타데이터 자동 회전 + 사용자 수동 회전 `R` / `Shift+R`)은 [src/video_gl.rs](src/video_gl.rs)의 버텍스 셰이더(`u_rot_cs`)에서 UV 좌표 회전으로 0비용 처리한다.
- `draw_video_viewport`에서 화면 비율(`fit_aspect_rect`)을 계산할 때는 `(media_rotation_quarters + user_rotation_quarters) % 4`가 홀수(90°/270°)일 때 가로·세로를 맞바꾼 표시 해상도를 사용한다.

### 4.3 하드웨어 가속(HW Accel) 및 필터 체인
- **필터 순서 필수**: `build_video_filter`에서는 반드시 `format=yuv420p`를 `fps=`보다 **앞에** 배치한다(`format=yuv420p,fps=...` 또는 `scale=...,format=yuv420p,fps=...`). `fps=`가 앞에 오면 D3D11VA/DXVA2/CUDA/QSV GPU 서피스가 `vf_fps` 슬라이딩 버퍼에 붙잡혀 첫 프레임 이후 디코딩이 멈춘다.
- **dGPU 우선 및 벤더 필터링**: Windows에서는 DXGI COM 인터페이스로 하드웨어 어댑터를 열거해 전용 VRAM 크기 기준 내림차순 정렬(외장 dGPU → 내장 iGPU 순)하며, PCI 벤더 ID 기준으로 NVIDIA(`0x10DE`)가 없으면 `cuda`를, Intel(`0x8086`)이 없으면 `qsv`를 후보에서 제외한다.
- **자동 폴백 및 세션 캐싱**: 하드웨어 가속 초기화 실패나 폴백 경고(`stderr_indicates_hw_fallback`)가 감지되면 자동으로 다음 백엔드 또는 CPU 디코딩으로 폴백하고, 확정된 결과를 현재 미디어 세션 캐시(`HwProbeCache`)에 저장해 이후 탐색(Seek) 시 재탐색 지연을 없앤다.
- **하드웨어 디코더 한계 참고**: AMD VCN(RX 9070 XT 포함)은 4K H.264 HW 디코딩은 정상 지원하나 8K H.264 하드웨어 디코딩은 지원하지 않으므로 CPU로 자동 폴백되는 것이 정상이다.

### 4.4 OpenGL 렌더링 및 상태 무결성
- 텍스처 업로드 시 `gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1)`을 설정하고, `use_r8` 지원 시 `UNPACK_ROW_LENGTH = 0`을 명시한다. 동일 해상도 프레임은 `tex_sub_image_2d`로 업로드해 텍스처 재할당을 피한다.
- 샘플러 유닛(`u_tex_y/u/v` = `0, 1, 2`)은 초기화 시 1회만 바인딩하고, 색변환(`u_yuv_scale`, `u_chroma_coeffs`) 및 회전(`u_rot_cs`) 유니폼은 값이 변경될 때만 업로드한다.
- `YuvGlRenderer::paint` 내부에서 `info.viewport_in_pixels()`와 `info.clip_rect_in_pixels()`의 양수 크기를 검사하고, `gl.viewport` 및 `gl.scissor`를 명시적으로 동기화한다.
- 그리기 종료 시 `gl.enable(glow::BLEND)`를 복원하고 활성 텍스처 유닛을 `TEXTURE0`(언바인드 상태)으로 되돌려, 이후 `egui_glow`가 그리는 토스트·플래시 오버레이·창 테두리가 깨지지 않도록 보장한다.

---

## 5. 창 관리, 전체화면 및 세로/멀티 모니터 규칙

- **최소 창 크기 제한**: `with_min_inner_size`는 세로 모니터(예: `1080×1920`, Windows DPI 배율 125%~200%)의 논리 너비를 초과하지 않도록 `[360.0, 360.0]`으로 작게 유지한다.
- **최대화 ↔ 전체화면 2단계 전환**: 프레임리스 창(`with_decorations(false)`)이 최대화(`Maximized`)된 상태에서 바로 `Fullscreen(true)`을 호출하면 Windows `winit`에서 창 경계가 어긋날 수 있다. 최대화 상태였다면 먼저 `Maximized(false)`를 보내고 다음 프레임에 `Fullscreen(true)`로 진입하며, 전체화면 해제 시 이전 최대화 상태를 복원한다.
- **전체화면 상태 동기화 및 몰입형 뷰포트**:
  - 내부 플래그 `is_fullscreen`만 믿지 않고 매 프레임 `ctx.input(|i| i.viewport().fullscreen)`과 동기화해 OS/창 관리자에서 외부 해제된 경우에도 UI가 어긋나지 않게 한다.
  - 전체화면 진입 시 상단 타이틀 바, 우측 미디어 정보 패널, 하단 컨트롤 바, 창 외곽 `1px` 테두리, 뷰포트 `6px` 여백(`shrink`)을 모두 숨기고 영상이 화면 전체를 채우도록 한다.
- **뷰포트 경계 방어 및 물리 픽셀 스냅**:
  - 창 최소화·모니터 전환 순간 `avail_rect`의 너비/높이가 `<= 0`일 수 있으므로 `fit_aspect_rect`에서 반드시 방어하고 `intersect(container)`로 클램핑한다.
  - `ctx.pixels_per_point()` 기준으로 `target` 사각형을 물리 픽셀 경계에 스냅(`snap_rect_to_pixels`)해 125% / 150% / 175% 배율에서 1px 클리핑·어긋남을 방지한다.
- **Windows 하이브리드 GPU(dGPU + 메인보드 iGPU 세로 회전 모니터) DWM 합성 유지**:
  - `AmdPowerXpressRequestHighPerformance = 1` / `NvOptimusEnablement = 1` 심볼을 내보내 OpenGL 컨텍스트를 외장 dGPU에 일관되게 바인딩한다.
  - Windows 11에서 메인보드 iGPU에 연결된 세로 회전 보조 모니터에 무테두리 OpenGL 창이 `rcMonitor`/`rcWork`와 정확히 일치하는 크기로 최대화·전체화면 진입하면, DWM이 DirectFlip / 독립 MPO 하드웨어 스캔아웃(CASO)으로 승격시키면서 회전 스트라이드가 깨지는 드라이버/OS 버그가 발생한다. 이를 방지하기 위해 Windows에서는 인접 모니터나 작업표시줄을 침범하지 않는 바깥쪽 가장자리로 **1px 비가시 오버스캔(`compute_dwm_safe_overscan_rect`)** 배치를 적용해 항상 DWM 데스크톱 합성 경로를 유지한다.
- **서브프로세스 콘솔 숨김**: Windows에서 실행하는 모든 `ffmpeg` / `ffprobe` `Command`는 `configure_hidden`을 통해 `CREATE_NO_WINDOW`(`0x0800_0000`) 플래그를 적용해 콘솔 창 깜빡임을 막는다.

---

## 6. UI, 테마 및 단축키 규칙

- **다크 민트 팔레트 일관성**: 모든 배경·표면·테두리·강조색은 [src/theme.rs](src/theme.rs)의 `Palette` 상수(`CANVAS_BG`, `WINDOW_BG`, `SURFACE`, `SURFACE_ALT`, `SURFACE_HOVER`, `BORDER`, `MINT`, `MINT_BRIGHT`, `MINT_DIM`, `MINT_SUBTLE`, `MINT_GLOW`, `TEXT_PRIMARY`, `TEXT_MUTED`, `INK_ON_MINT`, `ERROR`, `ERROR_BG`, `CLOSE_HOVER`)를 사용한다.
- **상단 타이틀 바 레이아웃 및 좁은 창 대응**:
  - 레이아웃 순서: `[로고 24px] [파일명/타이틀 (남은 가로 폭 전체 자동 확장, 말줄임)] [해상도·코덱 배지 (24px 고정 높이)] [Loop] [HW] [Info] [Open] | [− □ ×]`
  - 세로 모니터나 좁은 창 폭에서는 가용 너비 기준으로 코덱 배지(`4K`, `H264`, `AAC`)를 자동 숨김 처리해 컨트롤 버튼이 겹치지 않도록 유지한다.
- **UI 금지 사항**:
  - 비디오 뷰포트 클릭/더블클릭에 재생·일시정지·전체화면 동작을 추가하지 않는다.
  - 하단 컨트롤 바에는 `Loop` 버튼을 두지 않는다(`Loop`, `HW` 토글은 상단 바에만 배치).
- **표준 키보드 단축키**: 단축키를 변경하거나 추가할 때는 반드시 [src/main.rs](src/main.rs)의 `handle_keyboard_shortcuts`, `draw_info_panel`의 `Shortcuts` 섹션, 그리고 [README.md](README.md)의 단축키 표 3곳을 함께 갱신한다.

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

- **비동기 초기 구동 및 스레드 분리**:
  - 앱 실행 시 창이 즉시 뜨도록 FFmpeg 탐색은 `spawn_ffmpeg_discovery` 백그라운드 스레드에서 수행하고(명령줄 인자로 전달된 초기 파일은 `pending_initial_file`에 보관 후 탐색 완료 즉시 로드), `FfmpegTools::discover` 내부에서도 `ffmpeg -hwaccels`(버전·가속기 동시 파싱), `ffprobe` 확인, DXGI GPU 열거를 `std::thread::scope`로 병렬 실행한다.
  - 오디오 출력 스트림(`ensure_audio_output`)은 콜드 스타트 시 WASAPI / Bluetooth / HDMI 장치 깨우기 지연을 피하기 위해 **오디오 트랙이 있는 첫 미디어를 열 때 지연 초기화**한다.
- **A/V 클럭 동기화 및 프레임 고갈 방지**:
  - `SharedClock`은 첫 오디오 청크가 `rodio::Sink`에 공급되는 시점(무음 영상 또는 오디오 출력 불가 시 첫 비디오 프레임 시점)에 `anchor`를 고정한다.
  - 오디오 큐는 `sink.len() < 5`(약 200ms)로 짧게 유지해 일시정지·탐색 응답성을 확보한다.
  - 디코더가 클럭보다 뒤처지면 늦은 프레임을 건너뛰되, **최소 `100ms`마다 1프레임은 반드시 화면에 표시**(`last_presented`)해 고해상도 CPU 디코딩 중에도 화면이 멈추지 않게 한다.
- **버퍼 재사용 및 할당 최소화**:
  - `VideoFrame` 버퍼는 `FramePool`(최대 4개 `Vec<u8>`)을 통해 디코더 스레드와 GPU 업로더 사이에서 재사용한다.
  - 재생 시간(`MM:SS` / `HH:MM:SS`) 문자열은 정수 초가 바뀔 때만 포맷해 캐싱하고, HW 툴팁 등은 `on_hover_ui`로 호버 시에만 조회한다.
- **키프레임 고속 탐색 및 디바운싱**:
  - `resolve_seek_target`에서 상대 탐색(`←`/`→`, `<<`/`>>`)은 진행 방향 `±0.20s` 바깥 키프레임 중 `4.0s` 이내로, 타임라인 클릭/드래그 절대 탐색은 `1.5s` 이내로 스냅하고 `-noaccurate_seek -ss (kf + 0.002)`로 이전 GOP 디코딩 없이 즉시 점프한다.
  - 연속 입력 시 `SEEK_COOLDOWN`(`85ms`) 동안 `PendingSeek`으로 병합해 FFmpeg 서브프로세스 폭주를 막는다.

---

## 8. 검증, 배포 및 현재 저장소 상태

### 8.1 빌드 및 테스트 명령어
- **기본 테스트 및 릴리스 빌드**:
  ```bash
  cargo test --quiet
  cargo build --release
  ```
  (`ffmpeg` / `ffprobe`가 설치된 환경에서는 실제 MP4 생성·회전 메타데이터·키프레임 파싱 통합 테스트까지 자동 수행됨)
- **Linux 환경에서 Windows x64 크로스 릴리스 빌드**:
  ```bash
  CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc cargo build --release --target x86_64-pc-windows-gnu
  ```
- **VM 헤드리스 UI/재생 검증**:
  `xvfb-run -a -s "-screen 0 1280x800x24"` 환경에서 실행 후 `ffmpeg -f x11grab`으로 실제 렌더링 화면 캡처 검증 가능.

### 8.2 수동 회귀 테스트 체크리스트
- 가로 모니터 및 세로 모니터(100% / 125% / 150% / 175% 배율)에서 창 모드 ↔ 최대화 ↔ 전체화면(`Enter` / `F11` / `Esc`) 전환
- 회전 메타데이터가 포함된 스마트폰 세로 영상의 CPU / HW 가속 재생 및 `R` / `Shift+R` 수동 회전
- 탐색(`←`/`→`, 타임라인 클릭/드래그), 배속(`0.3x`~`4.0x`), 반복 재생(`Loop`), 단일 인스턴스 파일 열기

### 8.3 GitHub Actions 릴리스 워크플로 주의사항 (필수)
- [.github/workflows/release.yml](.github/workflows/release.yml)은 `v*` 태그 푸시 시 `windows-latest`에서 `cargo test` → `cargo build --release` 후 `simple-video-player.exe`를 GitHub Release에 자동 첨부한다.
- **SHA-256 Git 저장소 주의**: 이 저장소는 SHA-256 객체 포맷을 사용하므로 `actions/checkout@v4`가 실패한다. 워크플로의 네이티브 `git clone --depth 1 --branch "${{ github.ref_name }}" ...` 단계를 **절대 `actions/checkout`으로 변경하지 않는다.**

### 8.4 현재 브랜치 및 코드 동기화 상태
- **원격 기준선**: `origin/main` = `46e104b` (`v0.1.8` 태그 푸시 완료).
- **로컬 워킹 트리**: 본 가이드라인의 모든 항목(원본 코딩 해상도 `-noautorotate` + GPU `u_rot_cs` 회전, `PaintCallbackInfo` 뷰포트/시저 동기화 및 `GL_BLEND` 복원, `[360.0, 360.0]` 최소 창 크기, 물리 픽셀 스냅, `R`/`Shift+R`·`F11` 단축키, Windows 세로 iGPU 모니터 DWM 합성 유지형 1px 오버스캔 최대화·전체화면)이 로컬 `main`에 구현·검증 완료됨 (단위·통합 테스트 18개 통과, 커밋/푸시 대기 상태).
- **로컬 브랜치 구성**:
  - `main`: 기본 안정 브랜치 (**프레임 보간 작업 시 직접 수정하지 않음**)
  - `aiversion`: **AI 기반 프레임 보간**(예: RIFE 등) 구현용 브랜치 (`46e104b`에서 분기, 원격 미푸시 — 세로 모니터 수정 커밋 후 리베이스/병합 권장)
  - `noaiversion`: **비-AI(전통 방식) 프레임 보간** 구현용 브랜치 (`46e104b`에서 분기, 원격 미푸시 — 세로 모니터 수정 커밋 후 리베이스/병합 권장)
