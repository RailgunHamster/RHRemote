/**
 * @file tests/unit/test_rhremote_duplication_recovery.cpp
 * @brief Exercise Windows monitor identity, source compatibility and forward progress after access loss.
 */
#ifdef _WIN32
  #include "src/platform/windows/capture_clock.h"
  #include "src/platform/windows/duplication_recovery.h"
  #include "src/platform/windows/gdi_snapshot.h"
  #include "src/rhremote_video_clock.h"

  #include <cstdlib>
  #ifndef RHREMOTE_DUPLICATION_STANDALONE
    #include <gtest/gtest.h>
  #endif
namespace {
  using namespace platf::dxgi::recovery;
  using namespace std::chrono_literals;

  /** @brief Fail identically in standalone and GoogleTest runs. */
  void check(bool ok) {
    if (!ok) {
      std::abort();
    }
  }

  void verify_capture_clock() {
    using namespace platf::capture_clock;
    constexpr auto uptime = 315'360'000'000'000LL;  // 365 days at 10 MHz
    check(dxgi_age(uptime, uptime - 1'000'000, 10'000'000) == 100ms);
    check(dxgi_age(uptime, uptime - 240'000, 24'000'000) == 10ms);
    check(dxgi_age(uptime, uptime - 3'579'545, 3'579'545) == 1s);
    check(wgc_age(uptime, uptime - 789'000, 10'000'000) == 78'900us);
    check(wgc_age(48'000'000, 19'900'000, 24'000'000) == 10ms);
    check(wgc_age(7'159'090, 19'999'999, 3'579'545) == 100ns);
    check(wgc_age(10, 0, 1) == 0ns && dxgi_age(10, 0, 1) == 0ns);
    check(wgc_age(10, 1, 0) == 0ns && dxgi_age(10, 1, 0) == 0ns);
    check(wgc_age(10, 11, 10'000'000) == 0ns && dxgi_age(10, 11, 10'000'000) == 0ns);
    check(wgc_age(uptime, UINT64_MAX, 10'000'000) == 0ns && dxgi_age(INT64_MAX, 1, 1) == 0ns);
  }

  void verify_wire_clock() {
    rhremote::video_clock clock;
    check(clock.next(-2ms) == 0);
    check(clock.next(500ms) == 45000);
    check(clock.next(252ms) == 45001);  // older capture following a repeat
    check(clock.next(500ms) == 45002);
    check(clock.next(600ms) == 54000);
    rhremote::video_clock independent;
    check(independent.next(10ms) == 900);
    using tick = std::chrono::duration<std::int64_t, std::ratio<1, 90000>>;
    const auto wrap = std::chrono::round<std::chrono::steady_clock::duration>(tick(1LL << 32));
    check(clock.next(wrap) == 0);
    check(clock.next(wrap - 1s) == 1);
    check(clock.next(wrap + 1s) == 90000);
  }

  /** @brief Simulate a driver that opens normally but never delivers an initial desktop. */
  void verify_missing_first_texture() {
    const auto start = first_presentation_probe::clock::time_point {};
    first_presentation_probe waiting;
    check(!waiting.due(false, false));
    waiting.observed(DXGI_ERROR_WAIT_TIMEOUT, false, start);
    check(!waiting.due(false, false));
    waiting.observed(S_OK, false, start + 799ms);
    check(!waiting.due(false, false));
    waiting.observed(S_OK, false, start + 800ms);
    check(!waiting.due(false, true));
    check(!waiting.due(true, false));
    check(waiting.due(false, false));
    waiting.observed(S_OK, true, start + 801ms);
    check(!waiting.due(false, false));
    waiting.observed(DXGI_ERROR_WAIT_TIMEOUT, false, start + 5s);
    waiting.observed(S_OK, true, start + 5800ms);
    check(!waiting.due(false, false));
    for (int i = 0; i < 160; ++i) {
      waiting.observed(DXGI_ERROR_WAIT_TIMEOUT, false, start + 10s + i * 100ms);
      check(waiting.due(false, false) == (i >= 8));
    }
    waiting.observed(DXGI_ERROR_ACCESS_LOST, false, start + 26s);
    check(!waiting.due(false, false));
    waiting.observed(DXGI_ERROR_WAIT_TIMEOUT, false, start + 30s);
    check(!waiting.due(false, false));
    constexpr auto bgra = DXGI_FORMAT_B8G8R8A8_UNORM;
    check(valid_monitor_frame(1, bgra, 3840, 2160, 3840, 2160));
    check(!valid_monitor_frame(0, bgra, 3840, 2160, 3840, 2160));
    check(!valid_monitor_frame(1, DXGI_FORMAT_UNKNOWN, 3840, 2160, 3840, 2160));
    check(!valid_monitor_frame(1, DXGI_FORMAT_R16G16B16A16_FLOAT, 3840, 2160, 3840, 2160));
    check(!valid_monitor_frame(1, bgra, 2560, 2160, 3840, 2160));
    check(!valid_monitor_frame(1, bgra, 3840, 1440, 3840, 2160));
    check(!valid_monitor_frame(1, bgra, 0, 0, 0, 0));
  }

  /** @brief A mode change, different output, or failure to present must reach full capture initialization. */
  void verify_reopen() {
    DXGI_OUTPUT_DESC original {};
    original.AttachedToDesktop = TRUE;
    original.Monitor = reinterpret_cast<HMONITOR>(1);
    original.DesktopCoordinates = {0, 0, 2520, 1680};
    check(same_output(original, original));
    for (unsigned i = 0; i < 5; ++i) {
      auto other = original;
      switch (i) {
        case 0:
          other.Monitor = nullptr;
          break;
        case 1:
          other.DesktopCoordinates.left++;
          break;
        case 2:
          other.AttachedToDesktop = FALSE;
          break;
        case 3:
          other.DeviceName[0] = L'X';
          break;
        case 4:
          other.Rotation = DXGI_MODE_ROTATION_ROTATE90;
          break;
      }
      check(!same_output(original, other));
    }
    DXGI_OUTDUPL_DESC mode {};
    mode.ModeDesc.Width = 2520;
    mode.ModeDesc.Height = 1680;
    mode.ModeDesc.RefreshRate = {60, 1};
    check(same_mode(mode, mode));
    for (unsigned i = 0; i < 8; ++i) {
      auto other = mode;
      switch (i) {
        case 0:
          other.ModeDesc.Width++;
          break;
        case 1:
          other.ModeDesc.Height++;
          break;
        case 2:
          other.ModeDesc.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
          break;
        case 3:
          other.Rotation = DXGI_MODE_ROTATION_ROTATE90;
          break;
        case 4:
          other.ModeDesc.RefreshRate.Numerator++;
          break;
        case 5:
          other.ModeDesc.RefreshRate.Denominator++;
          break;
        case 6:
          other.ModeDesc.ScanlineOrdering = DXGI_MODE_SCANLINE_ORDER_PROGRESSIVE;
          break;
        case 7:
          other.ModeDesc.Scaling = DXGI_MODE_SCALING_STRETCHED;
          break;
      }
      check(!same_mode(mode, other));
    }
    check(classify(false, 399ms) == frame::wait);
    check(classify(false, 400ms) == frame::wait);
    check(classify(false, 849ms) == frame::wait);
    check(classify(false, 850ms) == frame::rebuild);
    check(classify(true, 0ms) == frame::ready);
    check(classify(true, 400ms) == frame::ready);
    check(can_reopen(1, 0ms));
    check(can_reopen(2, 399ms));
    check(can_reopen(3, 1249ms));
    check(!can_reopen(1, 1250ms));
    check(!can_reopen(4, 1ms));
    // A slow driver may finish the last reopen after the batch deadline.
    check(classify(false, 1500ms - 1400ms) == frame::wait);
    check(classify(true, 850ms) == frame::ready);
    check(share_gpu(0x8086, 0xe20b));
    check(!share_gpu(0x8086, 0x1234));
    check(!share_gpu(0x10de, 0xe20b));
    constexpr auto bgra = DXGI_FORMAT_B8G8R8A8_UNORM;
    constexpr auto normal = DXGI_MODE_ROTATION_IDENTITY;
    auto initial = mode;
    initial.ModeDesc.Format = bgra;
    initial.Rotation = normal;
    check(startup_compatible(initial, 2520, 1680));
    check(!startup_compatible(initial, 3840, 2160));
    check(!startup_compatible(initial, 2520, 0));
    initial.Rotation = DXGI_MODE_ROTATION_ROTATE90;
    check(!startup_compatible(initial, 2520, 1680));
    initial.Rotation = DXGI_MODE_ROTATION_UNSPECIFIED;
    check(startup_compatible(initial, 2520, 1680));
    initial.ModeDesc.Format = DXGI_FORMAT_UNKNOWN;
    check(!startup_compatible(initial, 2520, 1680));
    initial.ModeDesc.Format = DXGI_FORMAT_R16G16B16A16_FLOAT;
    check(!startup_compatible(initial, 2520, 1680));
    check(compatible_monitor(true, false, bgra, normal));
    check(!compatible_monitor(false, false, bgra, normal));
    check(!compatible_monitor(true, true, bgra, normal));
    check(!compatible_monitor(true, false, DXGI_FORMAT_R16G16B16A16_FLOAT, normal));
    check(!compatible_monitor(true, false, bgra, DXGI_MODE_ROTATION_ROTATE90));

    monitor_probe probe;
    check(monitor_probe::limit(0ms) == 0ms);
    check(monitor_probe::limit(16ms) == 16ms);
    check(monitor_probe::limit(200ms) == 50ms);
    check(monitor_probe::retry_quiet(DXGI_ERROR_WAIT_TIMEOUT, 1, 52ms, 50ms));
    check(!monitor_probe::retry_quiet(S_OK, 1, 52ms, 50ms));  // Includes a held cursor frame.
    check(!monitor_probe::retry_quiet(DXGI_ERROR_ACCESS_LOST, 1, 52ms, 50ms));
    check(!monitor_probe::retry_quiet(DXGI_ERROR_WAIT_TIMEOUT, 1, 52ms, 49ms));
    check(!monitor_probe::retry_quiet(DXGI_ERROR_WAIT_TIMEOUT, 2, 110ms, 51ms));
    check(!monitor_probe::retry_quiet(DXGI_ERROR_WAIT_TIMEOUT, 1, 1250ms, 50ms));
    probe.reopened();
    check(!probe.due(true, false));  // Reopened but no acquisition attempted.
    probe.observed(false, 49ms);
    check(!probe.due(true, false));
    probe.observed(true, 50ms);
    check(!probe.due(true, false));  // A real presentation wins at the boundary.
    probe.observed(false, 50ms);
    check(!probe.due(true, true));  // A pointer-only frame still needs releasing.
    check(probe.due(true, false));
    check(!probe.due(false, false));
    probe.reopened();
    check(!probe.due(true, false));  // A second loss cannot inherit a prior miss.
    probe.observed(true, 900ms);
    check(!probe.due(true, false));

    // Real handover sequence: first reopen at +1 ms, WGC at +82 ms,
    // worker retired at +2786 ms, ACCESS_LOST again at +2796 ms.
    const auto start = monitor_probe::clock::time_point {};
    check(!can_reopen(1, probe.active(start, start + 2796ms)));
    probe.returned(start + 82ms, start + 2786ms);
    check(probe.active(start, start + 2796ms) == 92ms);
    check(can_reopen(1, probe.active(start, start + 2796ms)));
    check(!can_reopen(4, probe.active(start, start + 2796ms)));
    check(classify(false, probe.active(start + 1ms, start + 2796ms)) == frame::wait);
    check(classify(false, probe.active(start + 1ms, start + 3555ms)) == frame::rebuild);
    check(!can_reopen(2, probe.active(start, start + 3954ms)));
    probe.reopened();
    check(probe.active(start + 2796ms, start + 2812ms) == 16ms);
    check(probe.active(start + 2812ms, start + 3662ms) == 850ms);
    // A second notification cannot replenish the first batch.
    probe.returned(start + 3954ms, start + 4000ms);
    check(!can_reopen(2, probe.active(start, start + 4000ms)));
  }

  /** @brief A stalled or idle output must not repeatedly reopen DXGI on the capture thread. */
  void verify_raster_retry() {
    raster_retry retry;
    auto now = raster_retry::clock::time_point {};
    retry.entered(now);
    check(!retry.due(now + 20s));
    retry.changed(now);
    check(!retry.due(now + 2s));
    retry.changed(now + 1ms);
    check(!retry.due(now + 2s));  // Two old frames, followed by an idle desktop.
    now += 3s;
    retry.entered(now);
    retry.changed(now);
    retry.changed(now + 499ms);
    check(!retry.due(now + 499ms));
    now += 500ms;
    check(retry.due(now));
    for (auto delay : {1s, 2s, 4s, 8s, 16s, 16s}) {
      retry.failed(now);
      now += delay;
      check(!retry.due(now));
      retry.changed(now - 2ms);
      retry.changed(now - 1ms);
      check(!retry.due(now - 1ms));
      check(retry.due(now));
    }
    retry.entered(now);
    retry.changed(now + 1s);
    retry.changed(now + 2s);
    check(retry.due(now + 2s));
  }

  /** @brief Sample a private in-memory DC with changing pixels and nonzero source coordinates. */
  void verify_raster() {
    platf::dxgi::gdi_snapshot_t invalid;
    check(!invalid.init({0, 0, 0, 2}));
    platf::dxgi::gdi_snapshot_t raster;
    check(raster.init({1, 1, 3, 3}));
    BITMAPINFO info {};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = 4;
    info.bmiHeader.biHeight = -4;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    HDC input = CreateCompatibleDC(nullptr);
    void *data = nullptr;
    HBITMAP bitmap = CreateDIBSection(input, &info, DIB_RGB_COLORS, &data, nullptr, 0);
    check(input && bitmap && data);
    SelectObject(input, bitmap);
    SetPixel(input, 1, 1, RGB(255, 0, 0));
    SetPixel(input, 2, 2, RGB(0, 0, 255));
    const void *image = nullptr;
    check(raster.sample(input, false, image) && image);
    auto bytes = static_cast<const BYTE *>(image);
    check(bytes[2] == 255 && bytes[12] == 255);
    check(raster.sample(input, false, image) && !image);
    SetPixel(input, 0, 0, RGB(200, 200, 200));
    check(raster.sample(input, false, image) && !image);
    SetPixel(input, 1, 1, RGB(0, 255, 0));
    check(raster.sample(input, false, image) && image);
    check(static_cast<const BYTE *>(image)[1] == 255);
    // Real black, including the first frame of a new capture, must arrive immediately.
    PatBlt(input, 0, 0, 4, 4, BLACKNESS);
    check(raster.sample(input, false, image) && image);
    check(static_cast<const BYTE *>(image)[1] == 0);
    check(raster.sample(input, false, image) && !image);
    platf::dxgi::gdi_snapshot_t initial_black;
    check(initial_black.init({1, 1, 3, 3}));
    check(initial_black.sample(input, false, image) && image);
    // A single dim edge pixel counts as a real change.
    SetPixel(input, 2, 2, RGB(1, 0, 0));
    check(raster.sample(input, false, image) && image);
    check(static_cast<const BYTE *>(image)[14] == 1);
    DeleteDC(input);
    DeleteObject(bitmap);
  }
}  // namespace
  #ifdef RHREMOTE_DUPLICATION_STANDALONE
int main() {
  verify_capture_clock();
  verify_wire_clock();
  verify_missing_first_texture();
  verify_reopen();
  verify_raster_retry();
  verify_raster();
}
  #else
TEST(RhRemoteDuplicationRecovery, NormalizePresentationTime) {
  verify_capture_clock();
}

TEST(RhRemoteDuplicationRecovery, KeepWireTimeIncreasingAfterDuplicate) {
  verify_wire_clock();
}

TEST(RhRemoteDuplicationRecovery, RetryDuringActivityWithBoundedBackoff) {
  verify_raster_retry();
}

TEST(RhRemoteDuplicationRecovery, DetectOnlyChangesInsideTheSelectedRectangle) {
  verify_raster();
}

TEST(RhRemoteDuplicationRecovery, ReopenSameOutputAndWaitForPresentation) {
  verify_reopen();
}

TEST(RhRemoteDuplicationRecovery, DetectMissingFirstTextureWithoutAccessLoss) {
  verify_missing_first_texture();
}
  #endif
#endif
