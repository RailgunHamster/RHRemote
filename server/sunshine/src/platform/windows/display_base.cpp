#include "src/rhremote_device_probe.h"
#include "src/rhremote_gpu_priority.h"
#include "src/rhremote_trace.h"
#include "src/rhremote_window_capture.h"
/**
 * @file src/platform/windows/display_base.cpp
 * @brief Definitions for the Windows display base code.
 */
// standard includes
#include <cmath>
#include <thread>

// platform includes
#include <initguid.h>

// lib includes
#include <boost/algorithm/string/join.hpp>
#include <boost/process/v1.hpp>
#include <MinHook.h>

// local includes
#include "utf_utils.h"

// We have to include boost/process/v1.hpp before display.h due to WinSock.h,
// but that prevents the definition of NTSTATUS so we must define it ourself.
/**
 * @brief Windows NT status code returned by native APIs.
 */
typedef long NTSTATUS;

// Definition from the WDK's d3dkmthk.h
/**
 * @brief Enumerates supported d3 DKMT GPU PREFERENCE QUERY STATE options.
 */
typedef enum _D3DKMT_GPU_PREFERENCE_QUERY_STATE: DWORD {
  D3DKMT_GPU_PREFERENCE_STATE_UNINITIALIZED,  ///< The GPU preference isn't initialized.
  D3DKMT_GPU_PREFERENCE_STATE_HIGH_PERFORMANCE,  ///< The highest performing GPU is preferred.
  D3DKMT_GPU_PREFERENCE_STATE_MINIMUM_POWER,  ///< The minimum-powered GPU is preferred.
  D3DKMT_GPU_PREFERENCE_STATE_UNSPECIFIED,  ///< A GPU preference isn't specified.
  D3DKMT_GPU_PREFERENCE_STATE_NOT_FOUND,  ///< A GPU preference isn't found.
  D3DKMT_GPU_PREFERENCE_STATE_USER_SPECIFIED_GPU  ///< A specific GPU is preferred.
} D3DKMT_GPU_PREFERENCE_QUERY_STATE;  ///< Alias for D3 DKMT GPU PREFERENCE QUERY STATE.

#include "capture_context.h"
#include "display.h"
#include "duplication_recovery.h"
#include "misc.h"
#include "rhremote_encoder_environment.h"
#include "src/config.h"
#include "src/display_device.h"
#include "src/logging.h"
#include "src/platform/common.h"
#include "src/video.h"

namespace platf {
  using namespace std::literals;
}

namespace platf::dxgi {
  namespace bp = boost::process::v1;

  /** @brief Identify the normal interactive desktop without changing the capture thread's desktop. */
  static bool is_default_desktop(HDESK desktop) {
    wchar_t name[32] {};
    DWORD size = 0;
    return desktop && GetUserObjectInformationW(desktop, UOI_NAME, name, sizeof(name), &size) && _wcsicmp(name, L"Default") == 0;
  }

  HRESULT duplication_t::open() {
    output5_t output5;
    if (SUCCEEDED(owner->output->QueryInterface(IID_IDXGIOutput5, (void **) &output5))) {
      const auto formats = owner->get_supported_capture_formats();
      if (formats.empty()) {
        return DXGI_ERROR_UNSUPPORTED;
      }
      return output5->DuplicateOutput1(owner->device.get(), 0, static_cast<UINT>(formats.size()), formats.data(), &dup);
    }
    output1_t output1;
    auto status = owner->output->QueryInterface(IID_IDXGIOutput1, (void **) &output1);
    return FAILED(status) ? status : output1->DuplicateOutput(owner->device.get(), &dup);
  }

  int duplication_t::init(display_base_t *display, bool sdr_vram) {
    rhremote::scope rh_scope("dda_duplicate_output");
    owner = display;
    display->capture_format = DXGI_FORMAT_UNKNOWN;
    HRESULT status = E_FAIL;
    for (int attempt = 0; attempt < 2; ++attempt) {
      if (attempt) {
        std::this_thread::sleep_for(200ms);
      }
      syncThreadDesktop();
      status = open();
      if (SUCCEEDED(status)) {
        break;
      }
    }
    if (FAILED(status)) {
      BOOST_LOG(warning) << "DuplicateOutput failed [0x" << util::hex(status).to_string_view() << ']';
      return -1;
    }
    default_desktop = SUCCEEDED(owner->output->GetDesc(&original_output)) &&
                      is_default_desktop(GetThreadDesktop(GetCurrentThreadId()));

    DXGI_OUTDUPL_DESC dup_desc;
    dup->GetDesc(&dup_desc);
    original_mode = dup_desc;
    DXGI_ADAPTER_DESC adapter_desc {};
    const bool compatible = sdr_vram && default_desktop &&
                            recovery::startup_compatible(original_mode, owner->width_before_rotation, owner->height_before_rotation);
    probe_initial = compatible && config::video.capture.empty();
    startup_compatible = compatible &&
                         SUCCEEDED(owner->adapter->GetDesc(&adapter_desc)) &&
                         recovery::share_gpu(adapter_desc.VendorId, adapter_desc.DeviceId);

    BOOST_LOG(info) << "Desktop resolution ["sv << dup_desc.ModeDesc.Width << 'x' << dup_desc.ModeDesc.Height << ']';
    BOOST_LOG(info) << "Desktop format ["sv << display->dxgi_format_to_string(dup_desc.ModeDesc.Format) << ']';

    display->display_refresh_rate = dup_desc.ModeDesc.RefreshRate;
    double display_refresh_rate_decimal = (double) display->display_refresh_rate.Numerator / display->display_refresh_rate.Denominator;
    BOOST_LOG(info) << "Display refresh rate [" << display_refresh_rate_decimal << "Hz]";
    if (display->client_frame_rate_strict.Numerator > 0) {
      int num = display->client_frame_rate_strict.Numerator;
      int den = display->client_frame_rate_strict.Denominator;
      BOOST_LOG(info) << "Requested frame rate [" << num << "/" << den << " exactly " << av_q2d(AVRational {num, den}) << " fps]";
    } else {
      BOOST_LOG(info) << "Requested frame rate [" << display->client_frame_rate << "fps]";
    }
    display->display_refresh_rate_rounded = lround(display_refresh_rate_decimal);
    return 0;
  }

  bool duplication_t::raster_bounds(RECT &bounds) const {
    if (!default_desktop || !owner->factory->IsCurrent() || !is_default_desktop(GetThreadDesktop(GetCurrentThreadId()))) return false;
    auto input = OpenInputDesktop(0, FALSE, DESKTOP_READOBJECTS);
    if (!input) return false;
    const bool normal = is_default_desktop(input);
    CloseDesktop(input);
    DXGI_OUTPUT_DESC output {};
    if (!normal || FAILED(owner->output->GetDesc(&output)) || !recovery::same_output(original_output, output)) return false;
    bounds = output.DesktopCoordinates;
    return true;
  }

  bool duplication_t::recover_access() {
    const auto now = std::chrono::steady_clock::now();
    prefer_raster = recovering_since.has_value() || (last_loss && now - *last_loss <= 5s);
    last_loss = now;
    const bool before_first = owner->capture_format == DXGI_FORMAT_UNKNOWN;
    if (!default_desktop || (before_first && !startup_compatible) ||
        !owner->factory->IsCurrent() || FAILED(owner->device->GetDeviceRemovedReason())) {
      return false;
    }
    if (recovering_since && !recovery::can_reopen(reopen_count, probe.active(*recovering_since, now))) {
      BOOST_LOG(info) << "Capture recovery: reopen limit reached after " << reopen_count << " attempts";
      return false;
    }
    RECT bounds {};
    if (!raster_bounds(bounds)) return false;

    // Windows requires releasing the invalid interface before duplicating the same output again.
    DXGI_OUTDUPL_DESC after {};
    const auto start = std::chrono::steady_clock::now();
    dup.reset();
    if (recovering_since) {
      // Some drivers report ACCESS_LOST again while the previous duplicate is being retired.
      std::this_thread::sleep_for(10ms);
    }
    auto status = open();
    if (FAILED(status)) {
      BOOST_LOG(info) << "Capture recovery: DuplicateOutput failed 0x" << util::hex(status).to_string_view();
      return false;
    }
    dup->GetDesc(&after);
    if (!recovery::same_mode(original_mode, after) || !raster_bounds(bounds)) {
      return false;
    }
    // A second access loss can be transient too. Keep the original deadline,
    // and give the new interface a chance to present before entering GDI.
    if (!recovering_since) {
      recovering_since = start;
      reopen_count = 0;
    }
    ++reopen_count;
    if (before_first) {
      reopened_before_first = true;
      BOOST_LOG(info) << "Capture recovery: restored SDR duplication before the first texture";
    }
    initial_probe = {};
    probe.reopened();
    opened_at = std::chrono::steady_clock::now();
    BOOST_LOG(info) << "Capture recovery: same output reopened in "
                    << std::chrono::duration_cast<std::chrono::milliseconds>(opened_at - start).count()
                    << " ms, attempt " << reopen_count;
    prefer_raster = false;
    return true;
  }

  capture_e duplication_t::poll_after_raster(DXGI_OUTDUPL_FRAME_INFO &frame_info, std::chrono::milliseconds timeout, resource_t::pointer *res_p) {
    if (!dup) {
      // The previous loss led to raster capture. Start a new, bounded attempt
      // using the original desktop, monitor and mode checks.
      recovering_since.reset();
      last_loss.reset();
      prefer_raster = false;
      if (!recover_access()) return capture_e::reinit;
    }
    // Give DWM at most two refreshes on a 60 Hz desktop. A second full-screen
    // BitBlt can take much longer than this, particularly on an indirect display.
    return next_frame(frame_info, std::min(timeout, 34ms), res_p);
  }

  capture_e duplication_t::next_frame(DXGI_OUTDUPL_FRAME_INFO &frame_info, std::chrono::milliseconds timeout, resource_t::pointer *res_p, bool probe_monitor) {
    auto capture_status = release_frame();
    if (capture_status != capture_e::ok) {
      return capture_status;
    }

    const bool retry_quiet = recovering_since && reopen_count == 1 && startup_compatible &&
                             owner->capture_format == DXGI_FORMAT_B8G8R8A8_UNORM && config::video.capture.empty();
    if (retry_quiet || (recovering_since && probe_monitor)) {
      timeout = recovery::monitor_probe::limit(timeout);
    }
    auto status = dup->AcquireNextFrame(timeout.count(), &frame_info, res_p);

    if (probe_initial && !recovering_since && owner->capture_format == DXGI_FORMAT_UNKNOWN) {
      initial_probe.observed(status, status == S_OK && frame_info.LastPresentTime.QuadPart != 0, std::chrono::steady_clock::now());
    }

    if (recovering_since && (status == S_OK || status == DXGI_ERROR_WAIT_TIMEOUT)) {
      if (status == S_OK) {
        has_frame = true;
      }
      const auto now = std::chrono::steady_clock::now();
      const auto elapsed = probe.active(opened_at, now);
      if (retry_quiet && recovery::monitor_probe::retry_quiet(status, reopen_count, probe.active(*recovering_since, now), elapsed)) {
        // No held frame on WAIT_TIMEOUT. Keep the same batch limits, mode,
        // output and encoder. A second miss follows the usual fallback path.
        BOOST_LOG(info) << "Capture recovery: retrying quiet duplication on the same device";
        return recover_access() ? capture_e::timeout : capture_e::reinit;
      }
      const bool presented = status == S_OK && frame_info.LastPresentTime.QuadPart != 0;
      if (probe_monitor) {
        probe.observed(presented, elapsed);
      }
      const auto next = recovery::classify(presented, elapsed);
      if (next == recovery::frame::ready) {
        RECT bounds {};
        if (!raster_bounds(bounds) || FAILED(owner->device->GetDeviceRemovedReason())) {
          BOOST_LOG(info) << "Capture reinit: desktop, device or output changed while waiting for the first presentation";
          return capture_e::reinit;
        }
        BOOST_LOG(info) << "Desktop duplication resumed on existing encoder after "
                        << std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - *recovering_since).count() << " ms";
        recovering_since.reset();
      } else {
        if (next == recovery::frame::wait) {
          return capture_e::timeout;
        }
        BOOST_LOG(info) << "Capture reinit: no desktop presentation for "
                        << std::chrono::duration_cast<std::chrono::milliseconds>(elapsed).count() << " ms after reopen";
        prefer_raster = true;
        return capture_e::reinit;
      }
    }

    switch (status) {
      case S_OK:
        // ProtectedContentMaskedOut seems to semi-randomly be TRUE or FALSE even when protected content
        // is on screen the whole time, so we can't just print when it changes. Instead we'll keep track
        // of the last time we printed the warning and print another if we haven't printed one recently.
        if (frame_info.ProtectedContentMaskedOut && std::chrono::steady_clock::now() > last_protected_content_warning_time + 10s) {
          BOOST_LOG(warning) << "Windows is currently blocking DRM-protected content from capture. You may see black regions where this content would be."sv;
          last_protected_content_warning_time = std::chrono::steady_clock::now();
        }

        has_frame = true;
        return capture_e::ok;
      case DXGI_ERROR_WAIT_TIMEOUT:
        return capture_e::timeout;
      case DXGI_ERROR_ACCESS_LOST:
        if (recover_access()) {
          return capture_e::timeout;
        }
        [[fallthrough]];
      case WAIT_ABANDONED:
      case DXGI_ERROR_ACCESS_DENIED:
        BOOST_LOG(info) << "Capture reinit: AcquireNextFrame HRESULT 0x" << util::hex(status).to_string_view();
        return capture_e::reinit;
      default:
        BOOST_LOG(error) << "Couldn't acquire next frame [0x"sv << util::hex(status).to_string_view();
        return capture_e::error;
    }
  }

  capture_e duplication_t::reset(dup_t::pointer dup_p) {
    auto capture_status = release_frame(false);

    dup.reset(dup_p);

    return capture_status;
  }

  capture_e duplication_t::release_frame(bool recover) {
    if (!has_frame) {
      return capture_e::ok;
    }

    auto status = dup->ReleaseFrame();
    has_frame = false;
    switch (status) {
      case S_OK:
        return capture_e::ok;

      case DXGI_ERROR_INVALID_CALL:
        BOOST_LOG(warning) << "Duplication frame already released";
        return capture_e::ok;

      case DXGI_ERROR_ACCESS_LOST:
        if (recover && recover_access()) {
          return capture_e::ok;
        }
        BOOST_LOG(info) << "Capture reinit: ReleaseFrame lost duplication access";
        return capture_e::reinit;

      default:
        BOOST_LOG(error) << "Error while releasing duplication frame [0x"sv << util::hex(status).to_string_view();
        return capture_e::error;
    }
  }

  duplication_t::~duplication_t() {
    release_frame(false);
  }

  capture_e display_base_t::capture(const push_captured_image_cb_t &push_captured_image_cb, const pull_free_image_cb_t &pull_free_image_cb, bool *cursor) {
    auto adjust_client_frame_rate = [&]() -> DXGI_RATIONAL {
      // Use exactly the requested rate if the client sent an X100 value
      if (client_frame_rate_strict.Numerator > 0) {
        return client_frame_rate_strict;
      }
      // Adjust capture frame interval when display refresh rate is not integral but very close to requested fps.
      if (display_refresh_rate.Denominator > 1) {
        DXGI_RATIONAL candidate = display_refresh_rate;
        if (client_frame_rate % display_refresh_rate_rounded == 0) {
          candidate.Numerator *= client_frame_rate / display_refresh_rate_rounded;
        } else if (display_refresh_rate_rounded % client_frame_rate == 0) {
          candidate.Denominator *= display_refresh_rate_rounded / client_frame_rate;
        }
        double candidate_rate = (double) candidate.Numerator / candidate.Denominator;
        // Can only decrease requested fps, otherwise client may start accumulating frames and suffer increased latency.
        if (client_frame_rate > candidate_rate && candidate_rate / client_frame_rate > 0.99) {
          BOOST_LOG(info) << "Adjusted capture rate to " << candidate_rate << "fps to better match display";
          return candidate;
        }
      }

      return {(uint32_t) client_frame_rate, 1};
    };

    DXGI_RATIONAL client_frame_rate_adjusted = adjust_client_frame_rate();
    std::optional<std::chrono::steady_clock::time_point> frame_pacing_group_start;
    uint32_t frame_pacing_group_frames = 0;

    // Keep the display awake during capture. If the display goes to sleep during
    // capture, best case is that capture stops until it powers back on. However,
    // worst case it will trigger us to reinit DD, waking the display back up in
    // a neverending cycle of waking and sleeping the display of an idle machine.
    SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED);
    auto clear_display_required = util::fail_guard([]() {
      SetThreadExecutionState(ES_CONTINUOUS);
    });

    sleep_overshoot_logger.reset();

    while (true) {
      // This will return false if the HDR state changes or for any number of other
      // display or GPU changes. We should reinit to examine the updated state of
      // the display subsystem. It is recommended to call this once per frame.
      if (!factory->IsCurrent()) {
        BOOST_LOG(info) << "Capture reinit: DXGI factory changed";
        return platf::capture_e::reinit;
      }

      platf::capture_e status = capture_e::ok;
      std::shared_ptr<img_t> img_out;

      // Try to continue frame pacing group, snapshot() is called with zero timeout after waiting for client frame interval
      if (frame_pacing_group_start) {
        const uint32_t seconds = (uint64_t) frame_pacing_group_frames * client_frame_rate_adjusted.Denominator / client_frame_rate_adjusted.Numerator;
        const uint32_t remainder = (uint64_t) frame_pacing_group_frames * client_frame_rate_adjusted.Denominator % client_frame_rate_adjusted.Numerator;
        const auto sleep_target = *frame_pacing_group_start +
                                  std::chrono::nanoseconds(1s) * seconds +
                                  std::chrono::nanoseconds(1s) * remainder / client_frame_rate_adjusted.Numerator;
        const auto sleep_period = sleep_target - std::chrono::steady_clock::now();

        if (sleep_period <= 0ns) {
          // We missed next frame time, invalidating current frame pacing group
          frame_pacing_group_start = std::nullopt;
          frame_pacing_group_frames = 0;
          status = capture_e::timeout;
        } else {
          timer->sleep_for(sleep_period);
          sleep_overshoot_logger.first_point(sleep_target);
          sleep_overshoot_logger.second_point_now_and_log();

          status = snapshot(pull_free_image_cb, img_out, 0ms, *cursor);

          if (status == capture_e::ok && img_out) {
            frame_pacing_group_frames += 1;
          } else {
            frame_pacing_group_start = std::nullopt;
            frame_pacing_group_frames = 0;
          }
        }
      }

      // Start new frame pacing group if necessary, snapshot() is called with non-zero timeout
      if (status == capture_e::timeout || (status == capture_e::ok && !frame_pacing_group_start)) {
        status = snapshot(pull_free_image_cb, img_out, 200ms, *cursor);

        if (status == capture_e::ok && img_out) {
          frame_pacing_group_start = img_out->frame_timestamp;

          if (!frame_pacing_group_start) {
            BOOST_LOG(warning) << "snapshot() provided image without timestamp";
            frame_pacing_group_start = std::chrono::steady_clock::now();
          }

          frame_pacing_group_frames = 1;
        } else if (status == platf::capture_e::timeout) {
          // The D3D11 device is protected by an unfair lock that is held the entire time that
          // IDXGIOutputDuplication::AcquireNextFrame() is running. This is normally harmless,
          // however sometimes the encoding thread needs to interact with our ID3D11Device to
          // create dummy images or initialize the shared state that is used to pass textures
          // between the capture and encoding ID3D11Devices.
          //
          // When we're in a state where we're not actively receiving frames regularly, we will
          // spend almost 100% of our time in AcquireNextFrame() holding that critical lock.
          // Worse still, since it's unfair, we can monopolize it while the encoding thread
          // is starved. The encoding thread may acquire it for a few moments across a few
          // ID3D11Device calls before losing it again to us for another long time waiting in
          // AcquireNextFrame(). The starvation caused by this lock contention causes encoder
          // reinitialization to take several seconds instead of a fraction of a second.
          //
          // To avoid starving the encoding thread, sleep without the lock held for a little
          // while each time we reach our max frame timeout. This will only happen when nothing
          // is updating the display, so no visible stutter should be introduced by the sleep.
          std::this_thread::sleep_for(10ms);
        }
      }

      switch (status) {
        case platf::capture_e::reinit:
        case platf::capture_e::error:
        case platf::capture_e::interrupted:
          return status;
        case platf::capture_e::timeout:
          if (!push_captured_image_cb(std::move(img_out), false)) {
            return capture_e::ok;
          }
          break;
        case platf::capture_e::ok:
          if (!push_captured_image_cb(std::move(img_out), true)) {
            return capture_e::ok;
          }
          break;
        default:
          BOOST_LOG(error) << "Unrecognized capture status ["sv << (int) status << ']';
          return status;
      }

      status = release_snapshot();
      if (status != platf::capture_e::ok) {
        return status;
      }
    }

    return capture_e::ok;
  }

  thread_local rhremote::device_handoff<std::pair<DWORD, LONG>, device_t> enumeration_devices;  ///< One-use devices from this thread's last output enumeration.
  thread_local factory1_t enumeration_factory;  ///< Factory validating the one-use adapter identities.

  /**
   * @brief Tests to determine if the Desktop Duplication API can capture the given output.
   * @details When testing for enumeration only, we avoid resyncing the thread desktop.
   * @param adapter The DXGI adapter to use for capture.
   * @param output The DXGI output to capture.
   * @param device Device shared only by outputs belonging to this adapter enumeration.
   * @param enumeration_only Specifies whether this test is occurring for display enumeration.
   *
   * @return True when Desktop Duplication can capture the requested output.
   */
  bool test_dxgi_duplication(adapter_t &adapter, output_t &output, device_t &device, bool enumeration_only) {
    rhremote::scope probe_scope("dda_output_probe");
    return rhremote::probe_with_device(device, [&](device_t &device) {
      rhremote::scope create_scope("dda_probe_device_create");
      D3D_FEATURE_LEVEL featureLevels[] {
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
        D3D_FEATURE_LEVEL_9_3,
        D3D_FEATURE_LEVEL_9_2,
        D3D_FEATURE_LEVEL_9_1
      };

      auto status = D3D11CreateDevice(
        adapter.get(),
        D3D_DRIVER_TYPE_UNKNOWN,
        nullptr,
        D3D11_CREATE_DEVICE_FLAGS,
        featureLevels,
        sizeof(featureLevels) / sizeof(D3D_FEATURE_LEVEL),
        D3D11_SDK_VERSION,
        &device,
        nullptr,
        nullptr
      );
      if (FAILED(status)) {
        BOOST_LOG(error) << "Failed to create D3D11 device for DD test [0x"sv << util::hex(status).to_string_view() << ']';
        return false;
      }
      if (rhremote::keeps_encoder_probe_health(config::video.encoder)) {
        rhremote::win_probe::remember(adapter.get(), device.get());
      }
      return true;
    },
                                       [&](device_t &device) {
                                         // A WGC-only stream needs the adapter device, never a temporary
                                         // duplicate of an already active output. The actual WGC capture
                                         // item and first frame are checked by the selected backend.
                                         if (config::video.capture == "wgc") {
                                           return true;
                                         }
                                         output1_t output1;
                                         auto status = output->QueryInterface(IID_IDXGIOutput1, (void **) &output1);
                                         if (FAILED(status)) {
                                           BOOST_LOG(error) << "Failed to query IDXGIOutput1 from the output"sv;
                                           return false;
                                         }

                                         // Check if we can use the Desktop Duplication API on this output
                                         for (int x = 0; x < 2; ++x) {
                                           dup_t dup;

                                           // Only resynchronize the thread desktop when not enumerating displays.
                                           // During enumeration, the caller will do this only once to ensure
                                           // a consistent view of available outputs.
                                           if (!enumeration_only) {
                                             syncThreadDesktop();
                                           }

                                           status = output1->DuplicateOutput((IUnknown *) device.get(), &dup);
                                           if (SUCCEEDED(status)) {
                                             return true;
                                           }

                                           // If we're not resyncing the thread desktop and we don't have permission to
                                           // capture the current desktop, just bail immediately. Retrying won't help.
                                           if (enumeration_only && status == E_ACCESSDENIED) {
                                             break;
                                           } else {
                                             std::this_thread::sleep_for(200ms);
                                           }
                                         }

                                         BOOST_LOG(error) << "DuplicateOutput() test failed [0x"sv << util::hex(status).to_string_view() << ']';
                                         return false;
                                       });
  }

  /**
   * @brief Hook for NtGdiDdDDIGetCachedHybridQueryValue() from win32u.dll.
   * @param gpuPreference A pointer to the location where the preference will be written.
   * @return Always STATUS_SUCCESS if valid arguments are provided.
   */
  NTSTATUS __stdcall NtGdiDdDDIGetCachedHybridQueryValueHook(D3DKMT_GPU_PREFERENCE_QUERY_STATE *gpuPreference) {
    // By faking a cached GPU preference state of D3DKMT_GPU_PREFERENCE_STATE_UNSPECIFIED, this will
    // prevent DXGI from performing the normal GPU preference resolution that looks at the registry,
    // power settings, and the hybrid adapter DDI interface to pick a GPU. Instead, we will not be
    // bound to any specific GPU. This will prevent DXGI from performing output reparenting (moving
    // outputs from their true location to the render GPU), which breaks DDA.
    if (gpuPreference) {
      *gpuPreference = D3DKMT_GPU_PREFERENCE_STATE_UNSPECIFIED;
      return 0;  // STATUS_SUCCESS
    } else {
      return STATUS_INVALID_PARAMETER;
    }
  }

  int display_base_t::init(const ::video::config_t &config, const std::string &display_name) {
    rhremote::scope rh_scope("dda_device_init");
    static std::once_flag windows_cpp_once_flag;

    std::call_once(windows_cpp_once_flag, []() {
      DECLARE_HANDLE(DPI_AWARENESS_CONTEXT);

      typedef BOOL (*User32_SetProcessDpiAwarenessContext)(DPI_AWARENESS_CONTEXT value);

      {
        auto user32 = LoadLibraryA("user32.dll");
        auto f = (User32_SetProcessDpiAwarenessContext) GetProcAddress(user32, "SetProcessDpiAwarenessContext");
        if (f) {
          f(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }

        FreeLibrary(user32);
      }

      {
        // We aren't calling MH_Uninitialize(), but that's okay because this hook lasts for the life of the process
        MH_Initialize();
        MH_CreateHookApi(L"win32u.dll", "NtGdiDdDDIGetCachedHybridQueryValue", (void *) NtGdiDdDDIGetCachedHybridQueryValueHook, nullptr);
        MH_EnableHook(MH_ALL_HOOKS);
      }
    });

    // Get rectangle of full desktop for absolute mouse coordinates
    env_width = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    env_height = GetSystemMetrics(SM_CYVIRTUALSCREEN);

    HRESULT status;

    {
      rhremote::scope factory_scope("dda_factory_create");
      status = CreateDXGIFactory1(IID_IDXGIFactory1, (void **) &factory);
    }
    if (FAILED(status)) {
      BOOST_LOG(error) << "Failed to create DXGIFactory1 [0x"sv << util::hex(status).to_string_view() << ']';
      return -1;
    }

    auto adapter_name = utf_utils::from_utf8(config::video.adapter_name);
    const bool window_source = rhremote::is_window_source(display_name);
    if (window_source) {
      if (!platf::window_capture::supported()) {
        return -1;
      }
      window_target = platf::window_capture::acquire(display_name);
      if (!window_target || window_target->state() != "ready" || !window_target->present()) {
        BOOST_LOG(error) << "Selected application window is unavailable; refusing desktop fallback";
        return -1;
      }
    }
    auto output_name = window_target ? window_target->monitor_name() : utf_utils::from_utf8(display_name);
    if (window_source && output_name.empty()) {
      return -1;
    }

    adapter_t::pointer adapter_p;
    for (int tries = 0; tries < 2; ++tries) {
      for (int x = 0; factory->EnumAdapters1(x, &adapter_p) != DXGI_ERROR_NOT_FOUND; ++x) {
        dxgi::adapter_t adapter_tmp {adapter_p};

        DXGI_ADAPTER_DESC1 adapter_desc;
        adapter_tmp->GetDesc1(&adapter_desc);

        if (!adapter_name.empty() && adapter_desc.Description != adapter_name) {
          continue;
        }

        auto candidate_device = enumeration_devices.take(
          {adapter_desc.AdapterLuid.LowPart, adapter_desc.AdapterLuid.HighPart},
          enumeration_factory && enumeration_factory->IsCurrent()
        );

        dxgi::output_t::pointer output_p;
        for (int y = 0; adapter_tmp->EnumOutputs(y, &output_p) != DXGI_ERROR_NOT_FOUND; ++y) {
          dxgi::output_t output_tmp {output_p};

          DXGI_OUTPUT_DESC desc;
          output_tmp->GetDesc(&desc);

          if (!output_name.empty() && desc.DeviceName != output_name) {
            continue;
          }

          if (desc.AttachedToDesktop && test_dxgi_duplication(adapter_tmp, output_tmp, candidate_device, false)) {
            output = std::move(output_tmp);
            device = std::move(candidate_device);

            offset_x = desc.DesktopCoordinates.left;
            offset_y = desc.DesktopCoordinates.top;
            width = desc.DesktopCoordinates.right - offset_x;
            height = desc.DesktopCoordinates.bottom - offset_y;

            display_rotation = desc.Rotation;
            if (display_rotation == DXGI_MODE_ROTATION_ROTATE90 || display_rotation == DXGI_MODE_ROTATION_ROTATE270) {
              width_before_rotation = height;
              height_before_rotation = width;
            } else {
              width_before_rotation = width;
              height_before_rotation = height;
            }

            // left and bottom may be negative, yet absolute mouse coordinates start at 0x0
            // Ensure offset starts at 0x0
            offset_x -= GetSystemMetrics(SM_XVIRTUALSCREEN);
            offset_y -= GetSystemMetrics(SM_YVIRTUALSCREEN);

            break;
          }
        }

        if (output) {
          adapter = std::move(adapter_tmp);
          break;
        }
      }

      if (output) {
        break;
      }

      // If we made it here without finding an output, try to power on the display and retry.
      if (tries == 0) {
        SetThreadExecutionState(ES_DISPLAY_REQUIRED);
        Sleep(500);
      }
    }

    if (!output) {
      BOOST_LOG(error) << "Failed to locate an output device"sv;
      return -1;
    }

    if (window_target) {
      winrt::Windows::Graphics::SizeInt32 size {};
      if (capture_context::is_system_process()) {
        window_broker = platf::window_capture::broker_t::start(device.get(), window_target, config.dynamicRange ? DXGI_FORMAT_R16G16B16A16_FLOAT : DXGI_FORMAT_B8G8R8A8_UNORM, config.framerate);
        if (!window_broker) {
          return -1;
        }
        const auto actual = window_broker->size();
        size = {actual.first, actual.second};
      } else {
        size = window_target->capture_item().Size();
      }
      if (size.Width <= 0 || size.Height <= 0 || size.Width > 16384 || size.Height > 16384) {
        return -1;
      }
      width = width_before_rotation = size.Width;
      height = height_before_rotation = size.Height;
      display_rotation = DXGI_MODE_ROTATION_IDENTITY;
      const auto rect = window_target->bounds();
      offset_x = rect.left - GetSystemMetrics(SM_XVIRTUALSCREEN);
      offset_y = rect.top - GetSystemMetrics(SM_YVIRTUALSCREEN);
    }

    // The successful probe already created this exact adapter's device with the
    // same flags and feature levels. Keep it instead of paying for a second one.
    feature_level = device->GetFeatureLevel();
    device->GetImmediateContext(&device_ctx);

    DXGI_ADAPTER_DESC adapter_desc;
    adapter->GetDesc(&adapter_desc);

    auto description = utf_utils::to_utf8(adapter_desc.Description);
    BOOST_LOG(info)
      << std::endl
      << "Device Description : " << description << std::endl
      << "Device Vendor ID   : 0x"sv << util::hex(adapter_desc.VendorId).to_string_view() << std::endl
      << "Device Device ID   : 0x"sv << util::hex(adapter_desc.DeviceId).to_string_view() << std::endl
      << "Device Video Mem   : "sv << adapter_desc.DedicatedVideoMemory / 1048576 << " MiB"sv << std::endl
      << "Device Sys Mem     : "sv << adapter_desc.DedicatedSystemMemory / 1048576 << " MiB"sv << std::endl
      << "Share Sys Mem      : "sv << adapter_desc.SharedSystemMemory / 1048576 << " MiB"sv << std::endl
      << "Feature Level      : 0x"sv << util::hex(feature_level).to_string_view() << std::endl
      << "Capture size       : "sv << width << 'x' << height << std::endl
      << "Offset             : "sv << offset_x << 'x' << offset_y << std::endl
      << "Virtual Desktop    : "sv << env_width << 'x' << env_height;

    // Bump up thread priority
    {
      const DWORD flags = TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY;
      TOKEN_PRIVILEGES tp;
      HANDLE token;
      LUID val;

      if (OpenProcessToken(GetCurrentProcess(), flags, &token) && !!LookupPrivilegeValue(nullptr, SE_INC_BASE_PRIORITY_NAME, &val)) {
        tp.PrivilegeCount = 1;
        tp.Privileges[0].Luid = val;
        tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;

        if (!AdjustTokenPrivileges(token, false, &tp, sizeof(tp), nullptr, nullptr)) {
          BOOST_LOG(warning) << "Could not set privilege to increase GPU priority";
        }
      }

      CloseHandle(token);

      HMODULE gdi32 = GetModuleHandleA("GDI32");
      if (gdi32) {
        auto check_hags = [&](const LUID &adapter) -> bool {
          auto d3dkmt_open_adapter = (PD3DKMTOpenAdapterFromLuid) GetProcAddress(gdi32, "D3DKMTOpenAdapterFromLuid");
          auto d3dkmt_query_adapter_info = (PD3DKMTQueryAdapterInfo) GetProcAddress(gdi32, "D3DKMTQueryAdapterInfo");
          auto d3dkmt_close_adapter = (PD3DKMTCloseAdapter) GetProcAddress(gdi32, "D3DKMTCloseAdapter");
          if (!d3dkmt_open_adapter || !d3dkmt_query_adapter_info || !d3dkmt_close_adapter) {
            BOOST_LOG(error) << "Couldn't load d3dkmt functions from gdi32.dll to determine GPU HAGS status";
            return false;
          }

          D3DKMT_OPENADAPTERFROMLUID d3dkmt_adapter = {adapter};
          if (FAILED(d3dkmt_open_adapter(&d3dkmt_adapter))) {
            BOOST_LOG(error) << "D3DKMTOpenAdapterFromLuid() failed while trying to determine GPU HAGS status";
            return false;
          }

          bool result;

          D3DKMT_WDDM_2_7_CAPS d3dkmt_adapter_caps = {};
          D3DKMT_QUERYADAPTERINFO d3dkmt_adapter_info = {};
          d3dkmt_adapter_info.hAdapter = d3dkmt_adapter.hAdapter;
          d3dkmt_adapter_info.Type = KMTQAITYPE_WDDM_2_7_CAPS;
          d3dkmt_adapter_info.pPrivateDriverData = &d3dkmt_adapter_caps;
          d3dkmt_adapter_info.PrivateDriverDataSize = sizeof(d3dkmt_adapter_caps);

          if (SUCCEEDED(d3dkmt_query_adapter_info(&d3dkmt_adapter_info))) {
            result = d3dkmt_adapter_caps.HwSchEnabled;
          } else {
            BOOST_LOG(warning) << "D3DKMTQueryAdapterInfo() failed while trying to determine GPU HAGS status";
            result = false;
          }

          D3DKMT_CLOSEADAPTER d3dkmt_close_adapter_wrap = {d3dkmt_adapter.hAdapter};
          if (FAILED(d3dkmt_close_adapter(&d3dkmt_close_adapter_wrap))) {
            BOOST_LOG(error) << "D3DKMTCloseAdapter() failed while trying to determine GPU HAGS status";
          }

          return result;
        };

        auto d3dkmt_set_process_priority = (PD3DKMTSetProcessSchedulingPriorityClass) GetProcAddress(gdi32, "D3DKMTSetProcessSchedulingPriorityClass");
        if (d3dkmt_set_process_priority) {
          // On Arc B580 keep DWM and the indirect display driver's swap chain competitive.
          auto priority = recovery::share_gpu(adapter_desc.VendorId, adapter_desc.DeviceId) ?
                            D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH :
                            D3DKMT_SCHEDULINGPRIORITYCLASS_REALTIME;
          bool hags_enabled = check_hags(adapter_desc.AdapterLuid);
          if (adapter_desc.VendorId == 0x10DE) {
            // As of 2023.07, NVIDIA driver has unfixed bug(s) where "realtime" can cause unrecoverable encoding freeze or outright driver crash
            // This issue happens more frequently with HAGS, in DX12 games or when VRAM is filled close to max capacity
            // Track OBS to see if they find better workaround or NVIDIA fixes it on their end, they seem to be in communication
            if (hags_enabled && !config::video.nv_realtime_hags) {
              priority = D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH;
            }
          }
          BOOST_LOG(info) << "Active GPU has HAGS " << (hags_enabled ? "enabled" : "disabled");
          auto d3dkmt_get_process_priority = (PD3DKMTGetProcessSchedulingPriorityClass) GetProcAddress(gdi32, "D3DKMTGetProcessSchedulingPriorityClass");
          const auto observed = rhremote::observe_gpu_priority(
            static_cast<int>(priority),
            [&](int requested) {
              rhremote::scope phase("gpu_process_priority_set");
              return d3dkmt_set_process_priority(GetCurrentProcess(), static_cast<D3DKMT_SCHEDULINGPRIORITYCLASS>(requested));
            },
            [&](int &current) {
              rhremote::scope phase("gpu_process_priority_query");
              D3DKMT_SCHEDULINGPRIORITYCLASS actual {};
              const auto query_status = d3dkmt_get_process_priority(GetCurrentProcess(), &actual);
              current = static_cast<int>(actual);
              return query_status;
            },
            d3dkmt_get_process_priority != nullptr
          );
          BOOST_LOG(info) << "RHREMOTE_GPU_PRIORITY " << rhremote::gpu_priority_log_fields(observed);
          if (!observed.set_succeeded()) {
            BOOST_LOG(warning) << "Failed to adjust GPU priority (NTSTATUS " << observed.set_status << "). Please run application as administrator for optimal performance.";
          }
        } else {
          BOOST_LOG(error) << "Couldn't load D3DKMTSetProcessSchedulingPriorityClass function from gdi32.dll to adjust GPU priority";
        }
      }

      dxgi::dxgi_t dxgi;
      status = device->QueryInterface(IID_IDXGIDevice, (void **) &dxgi);
      if (FAILED(status)) {
        BOOST_LOG(warning) << "Failed to query DXGI interface from device [0x"sv << util::hex(status).to_string_view() << ']';
        return -1;
      }

      status = dxgi->SetGPUThreadPriority(recovery::share_gpu(adapter_desc.VendorId, adapter_desc.DeviceId) ? 5 : 7);
      if (FAILED(status)) {
        BOOST_LOG(warning) << "Failed to increase capture GPU thread priority. Please run application as administrator for optimal performance.";
      }
    }

    // Try to reduce latency
    {
      dxgi::dxgi1_t dxgi {};
      status = device->QueryInterface(IID_IDXGIDevice, (void **) &dxgi);
      if (FAILED(status)) {
        BOOST_LOG(error) << "Failed to query DXGI interface from device [0x"sv << util::hex(status).to_string_view() << ']';
        return -1;
      }

      status = dxgi->SetMaximumFrameLatency(1);
      if (FAILED(status)) {
        BOOST_LOG(warning) << "Failed to set maximum frame latency [0x"sv << util::hex(status).to_string_view() << ']';
      }
    }

    client_frame_rate = config.framerate;
    client_frame_rate_strict = {0, 0};
    if (config.framerateX100 > 0) {
      const AVRational fps = ::video::framerate_to_rational(config);
      client_frame_rate_strict = DXGI_RATIONAL {static_cast<UINT>(fps.num), static_cast<UINT>(fps.den)};
    }

    dxgi::output6_t output6 {};
    status = output->QueryInterface(IID_IDXGIOutput6, (void **) &output6);
    if (SUCCEEDED(status)) {
      DXGI_OUTPUT_DESC1 desc1;
      output6->GetDesc1(&desc1);

      BOOST_LOG(info)
        << std::endl
        << "Colorspace         : "sv << colorspace_to_string(desc1.ColorSpace) << std::endl
        << "Bits Per Color     : "sv << desc1.BitsPerColor << std::endl
        << "Red Primary        : ["sv << desc1.RedPrimary[0] << ',' << desc1.RedPrimary[1] << ']' << std::endl
        << "Green Primary      : ["sv << desc1.GreenPrimary[0] << ',' << desc1.GreenPrimary[1] << ']' << std::endl
        << "Blue Primary       : ["sv << desc1.BluePrimary[0] << ',' << desc1.BluePrimary[1] << ']' << std::endl
        << "White Point        : ["sv << desc1.WhitePoint[0] << ',' << desc1.WhitePoint[1] << ']' << std::endl
        << "Min Luminance      : "sv << desc1.MinLuminance << " nits"sv << std::endl
        << "Max Luminance      : "sv << desc1.MaxLuminance << " nits"sv << std::endl
        << "Max Full Luminance : "sv << desc1.MaxFullFrameLuminance << " nits"sv;
    }

    if (!timer || !*timer) {
      BOOST_LOG(error) << "Uninitialized high precision timer";
      return -1;
    }

    return 0;
  }

  bool display_base_t::is_hdr() {
    dxgi::output6_t output6 {};

    auto status = output->QueryInterface(IID_IDXGIOutput6, (void **) &output6);
    if (FAILED(status)) {
      BOOST_LOG(warning) << "Failed to query IDXGIOutput6 from the output"sv;
      return false;
    }

    DXGI_OUTPUT_DESC1 desc1;
    output6->GetDesc1(&desc1);

    return desc1.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
  }

  bool display_base_t::get_hdr_metadata(SS_HDR_METADATA &metadata) {
    dxgi::output6_t output6 {};

    std::memset(&metadata, 0, sizeof(metadata));

    auto status = output->QueryInterface(IID_IDXGIOutput6, (void **) &output6);
    if (FAILED(status)) {
      BOOST_LOG(warning) << "Failed to query IDXGIOutput6 from the output"sv;
      return false;
    }

    DXGI_OUTPUT_DESC1 desc1;
    output6->GetDesc1(&desc1);

    // The primaries reported here seem to correspond to scRGB (Rec. 709)
    // which we then convert to Rec 2020 in our scRGB FP16 -> PQ shader
    // prior to encoding. It's not clear to me if we're supposed to report
    // the primaries of the original colorspace or the one we've converted
    // it to, but let's just report Rec 2020 primaries and D65 white level
    // to avoid confusing clients by reporting Rec 709 primaries with a
    // Rec 2020 colorspace. It seems like most clients ignore the primaries
    // in the metadata anyway (luminance range is most important).
    desc1.RedPrimary[0] = 0.708f;
    desc1.RedPrimary[1] = 0.292f;
    desc1.GreenPrimary[0] = 0.170f;
    desc1.GreenPrimary[1] = 0.797f;
    desc1.BluePrimary[0] = 0.131f;
    desc1.BluePrimary[1] = 0.046f;
    desc1.WhitePoint[0] = 0.3127f;
    desc1.WhitePoint[1] = 0.3290f;

    metadata.displayPrimaries[0].x = desc1.RedPrimary[0] * 50000;
    metadata.displayPrimaries[0].y = desc1.RedPrimary[1] * 50000;
    metadata.displayPrimaries[1].x = desc1.GreenPrimary[0] * 50000;
    metadata.displayPrimaries[1].y = desc1.GreenPrimary[1] * 50000;
    metadata.displayPrimaries[2].x = desc1.BluePrimary[0] * 50000;
    metadata.displayPrimaries[2].y = desc1.BluePrimary[1] * 50000;

    metadata.whitePoint.x = desc1.WhitePoint[0] * 50000;
    metadata.whitePoint.y = desc1.WhitePoint[1] * 50000;

    metadata.maxDisplayLuminance = desc1.MaxLuminance;
    metadata.minDisplayLuminance = desc1.MinLuminance * 10000;

    // These are content-specific metadata parameters that this interface doesn't give us
    metadata.maxContentLightLevel = 0;
    metadata.maxFrameAverageLightLevel = 0;

    metadata.maxFullFrameLuminance = desc1.MaxFullFrameLuminance;

    return true;
  }

  /**
   * @brief Names for DXGI_FORMAT values used in diagnostic logging.
   */
  const char *format_str[] = {
    "DXGI_FORMAT_UNKNOWN",
    "DXGI_FORMAT_R32G32B32A32_TYPELESS",
    "DXGI_FORMAT_R32G32B32A32_FLOAT",
    "DXGI_FORMAT_R32G32B32A32_UINT",
    "DXGI_FORMAT_R32G32B32A32_SINT",
    "DXGI_FORMAT_R32G32B32_TYPELESS",
    "DXGI_FORMAT_R32G32B32_FLOAT",
    "DXGI_FORMAT_R32G32B32_UINT",
    "DXGI_FORMAT_R32G32B32_SINT",
    "DXGI_FORMAT_R16G16B16A16_TYPELESS",
    "DXGI_FORMAT_R16G16B16A16_FLOAT",
    "DXGI_FORMAT_R16G16B16A16_UNORM",
    "DXGI_FORMAT_R16G16B16A16_UINT",
    "DXGI_FORMAT_R16G16B16A16_SNORM",
    "DXGI_FORMAT_R16G16B16A16_SINT",
    "DXGI_FORMAT_R32G32_TYPELESS",
    "DXGI_FORMAT_R32G32_FLOAT",
    "DXGI_FORMAT_R32G32_UINT",
    "DXGI_FORMAT_R32G32_SINT",
    "DXGI_FORMAT_R32G8X24_TYPELESS",
    "DXGI_FORMAT_D32_FLOAT_S8X24_UINT",
    "DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS",
    "DXGI_FORMAT_X32_TYPELESS_G8X24_UINT",
    "DXGI_FORMAT_R10G10B10A2_TYPELESS",
    "DXGI_FORMAT_R10G10B10A2_UNORM",
    "DXGI_FORMAT_R10G10B10A2_UINT",
    "DXGI_FORMAT_R11G11B10_FLOAT",
    "DXGI_FORMAT_R8G8B8A8_TYPELESS",
    "DXGI_FORMAT_R8G8B8A8_UNORM",
    "DXGI_FORMAT_R8G8B8A8_UNORM_SRGB",
    "DXGI_FORMAT_R8G8B8A8_UINT",
    "DXGI_FORMAT_R8G8B8A8_SNORM",
    "DXGI_FORMAT_R8G8B8A8_SINT",
    "DXGI_FORMAT_R16G16_TYPELESS",
    "DXGI_FORMAT_R16G16_FLOAT",
    "DXGI_FORMAT_R16G16_UNORM",
    "DXGI_FORMAT_R16G16_UINT",
    "DXGI_FORMAT_R16G16_SNORM",
    "DXGI_FORMAT_R16G16_SINT",
    "DXGI_FORMAT_R32_TYPELESS",
    "DXGI_FORMAT_D32_FLOAT",
    "DXGI_FORMAT_R32_FLOAT",
    "DXGI_FORMAT_R32_UINT",
    "DXGI_FORMAT_R32_SINT",
    "DXGI_FORMAT_R24G8_TYPELESS",
    "DXGI_FORMAT_D24_UNORM_S8_UINT",
    "DXGI_FORMAT_R24_UNORM_X8_TYPELESS",
    "DXGI_FORMAT_X24_TYPELESS_G8_UINT",
    "DXGI_FORMAT_R8G8_TYPELESS",
    "DXGI_FORMAT_R8G8_UNORM",
    "DXGI_FORMAT_R8G8_UINT",
    "DXGI_FORMAT_R8G8_SNORM",
    "DXGI_FORMAT_R8G8_SINT",
    "DXGI_FORMAT_R16_TYPELESS",
    "DXGI_FORMAT_R16_FLOAT",
    "DXGI_FORMAT_D16_UNORM",
    "DXGI_FORMAT_R16_UNORM",
    "DXGI_FORMAT_R16_UINT",
    "DXGI_FORMAT_R16_SNORM",
    "DXGI_FORMAT_R16_SINT",
    "DXGI_FORMAT_R8_TYPELESS",
    "DXGI_FORMAT_R8_UNORM",
    "DXGI_FORMAT_R8_UINT",
    "DXGI_FORMAT_R8_SNORM",
    "DXGI_FORMAT_R8_SINT",
    "DXGI_FORMAT_A8_UNORM",
    "DXGI_FORMAT_R1_UNORM",
    "DXGI_FORMAT_R9G9B9E5_SHAREDEXP",
    "DXGI_FORMAT_R8G8_B8G8_UNORM",
    "DXGI_FORMAT_G8R8_G8B8_UNORM",
    "DXGI_FORMAT_BC1_TYPELESS",
    "DXGI_FORMAT_BC1_UNORM",
    "DXGI_FORMAT_BC1_UNORM_SRGB",
    "DXGI_FORMAT_BC2_TYPELESS",
    "DXGI_FORMAT_BC2_UNORM",
    "DXGI_FORMAT_BC2_UNORM_SRGB",
    "DXGI_FORMAT_BC3_TYPELESS",
    "DXGI_FORMAT_BC3_UNORM",
    "DXGI_FORMAT_BC3_UNORM_SRGB",
    "DXGI_FORMAT_BC4_TYPELESS",
    "DXGI_FORMAT_BC4_UNORM",
    "DXGI_FORMAT_BC4_SNORM",
    "DXGI_FORMAT_BC5_TYPELESS",
    "DXGI_FORMAT_BC5_UNORM",
    "DXGI_FORMAT_BC5_SNORM",
    "DXGI_FORMAT_B5G6R5_UNORM",
    "DXGI_FORMAT_B5G5R5A1_UNORM",
    "DXGI_FORMAT_B8G8R8A8_UNORM",
    "DXGI_FORMAT_B8G8R8X8_UNORM",
    "DXGI_FORMAT_R10G10B10_XR_BIAS_A2_UNORM",
    "DXGI_FORMAT_B8G8R8A8_TYPELESS",
    "DXGI_FORMAT_B8G8R8A8_UNORM_SRGB",
    "DXGI_FORMAT_B8G8R8X8_TYPELESS",
    "DXGI_FORMAT_B8G8R8X8_UNORM_SRGB",
    "DXGI_FORMAT_BC6H_TYPELESS",
    "DXGI_FORMAT_BC6H_UF16",
    "DXGI_FORMAT_BC6H_SF16",
    "DXGI_FORMAT_BC7_TYPELESS",
    "DXGI_FORMAT_BC7_UNORM",
    "DXGI_FORMAT_BC7_UNORM_SRGB",
    "DXGI_FORMAT_AYUV",
    "DXGI_FORMAT_Y410",
    "DXGI_FORMAT_Y416",
    "DXGI_FORMAT_NV12",
    "DXGI_FORMAT_P010",
    "DXGI_FORMAT_P016",
    "DXGI_FORMAT_420_OPAQUE",
    "DXGI_FORMAT_YUY2",
    "DXGI_FORMAT_Y210",
    "DXGI_FORMAT_Y216",
    "DXGI_FORMAT_NV11",
    "DXGI_FORMAT_AI44",
    "DXGI_FORMAT_IA44",
    "DXGI_FORMAT_P8",
    "DXGI_FORMAT_A8P8",
    "DXGI_FORMAT_B4G4R4A4_UNORM",

    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,
    nullptr,

    "DXGI_FORMAT_P208",
    "DXGI_FORMAT_V208",
    "DXGI_FORMAT_V408"
  };

  const char *display_base_t::dxgi_format_to_string(DXGI_FORMAT format) {
    return format_str[format];
  }

  const char *display_base_t::colorspace_to_string(DXGI_COLOR_SPACE_TYPE type) {
    const char *type_str[] = {
      "DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709",
      "DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709",
      "DXGI_COLOR_SPACE_RGB_STUDIO_G22_NONE_P709",
      "DXGI_COLOR_SPACE_RGB_STUDIO_G22_NONE_P2020",
      "DXGI_COLOR_SPACE_RESERVED",
      "DXGI_COLOR_SPACE_YCBCR_FULL_G22_NONE_P709_X601",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601",
      "DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P601",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709",
      "DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P2020",
      "DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P2020",
      "DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020",
      "DXGI_COLOR_SPACE_RGB_STUDIO_G2084_NONE_P2020",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_TOPLEFT_P2020",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_TOPLEFT_P2020",
      "DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P2020",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_GHLG_TOPLEFT_P2020",
      "DXGI_COLOR_SPACE_YCBCR_FULL_GHLG_TOPLEFT_P2020",
      "DXGI_COLOR_SPACE_RGB_STUDIO_G24_NONE_P709",
      "DXGI_COLOR_SPACE_RGB_STUDIO_G24_NONE_P2020",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_G24_LEFT_P709",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_G24_LEFT_P2020",
      "DXGI_COLOR_SPACE_YCBCR_STUDIO_G24_TOPLEFT_P2020",
    };

    if (type < ARRAYSIZE(type_str)) {
      return type_str[type];
    } else {
      return "UNKNOWN";
    }
  }

}  // namespace platf::dxgi

namespace platf {
  /**
   * Pick a display adapter and capture method.
   * @param hwdevice_type enables possible use of hardware encoder
   */
  std::shared_ptr<display_t> display(mem_type_e hwdevice_type, const std::string &display_name, const video::config_t &config) {
    try {
      const bool window_source = rhremote::is_window_source(display_name);
      if (!window_source && (config::video.capture == "ddx" || config::video.capture.empty())) {
        if (hwdevice_type == mem_type_e::dxgi) {
          auto disp = std::make_shared<dxgi::display_ddup_vram_t>();

          if (!disp->init(config, display_name)) {
            return disp;
          }
        } else if (hwdevice_type == mem_type_e::system) {
          auto disp = std::make_shared<dxgi::display_ddup_ram_t>();

          if (!disp->init(config, display_name)) {
            return disp;
          }
        }
      }

      if (window_source || config::video.capture == "wgc" || config::video.capture.empty()) {
        if (hwdevice_type == mem_type_e::dxgi) {
          auto disp = std::make_shared<dxgi::display_wgc_vram_t>();

          if (!disp->init(config, display_name)) {
            return disp;
          }
        } else if (hwdevice_type == mem_type_e::system) {
          auto disp = std::make_shared<dxgi::display_wgc_ram_t>();

          if (!disp->init(config, display_name)) {
            return disp;
          }
        }
      }

      // ddx and wgc failed
      return nullptr;
    } catch (const winrt::hresult_error &capture_error) {
      BOOST_LOG(error) << "Windows capture source became unavailable during initialization [0x"sv << util::hex(capture_error.code()).to_string_view() << ']';
      return nullptr;
    }
  }

  std::vector<std::string> display_names(mem_type_e) {
    rhremote::scope names_scope("dda_enumerate_outputs");
    dxgi::enumeration_devices.clear();
    dxgi::enumeration_factory.reset();
    std::vector<std::string> display_names;

    HRESULT status;

    BOOST_LOG(debug) << "Detecting monitors..."sv;

    // We sync the thread desktop once before we start the enumeration process
    // to ensure test_dxgi_duplication() returns consistent results for all GPUs
    // even if the current desktop changes during our enumeration process.
    // It is critical that we either fully succeed in enumeration or fully fail,
    // otherwise it can lead to the capture code switching monitors unexpectedly.
    syncThreadDesktop();

    dxgi::factory1_t factory;
    status = CreateDXGIFactory1(IID_IDXGIFactory1, (void **) &factory);
    if (FAILED(status)) {
      BOOST_LOG(error) << "Failed to create DXGIFactory1 [0x"sv << util::hex(status).to_string_view() << ']';
      return {};
    }

    dxgi::adapter_t::pointer adapter_p;
    for (int x = 0; factory->EnumAdapters1(x, &adapter_p) != DXGI_ERROR_NOT_FOUND; ++x) {
      dxgi::adapter_t adapter {adapter_p};
      dxgi::device_t probe_device;
      DXGI_ADAPTER_DESC1 adapter_desc;
      adapter->GetDesc1(&adapter_desc);

      BOOST_LOG(debug)
        << std::endl
        << "====== ADAPTER ====="sv << std::endl
        << "Device Name      : "sv << utf_utils::to_utf8(adapter_desc.Description) << std::endl
        << "Device Vendor ID : 0x"sv << util::hex(adapter_desc.VendorId).to_string_view() << std::endl
        << "Device Device ID : 0x"sv << util::hex(adapter_desc.DeviceId).to_string_view() << std::endl
        << "Device Video Mem : "sv << adapter_desc.DedicatedVideoMemory / 1048576 << " MiB"sv << std::endl
        << "Device Sys Mem   : "sv << adapter_desc.DedicatedSystemMemory / 1048576 << " MiB"sv << std::endl
        << "Share Sys Mem    : "sv << adapter_desc.SharedSystemMemory / 1048576 << " MiB"sv << std::endl
        << std::endl
        << "    ====== OUTPUT ======"sv << std::endl;

      dxgi::output_t::pointer output_p {};
      for (int y = 0; adapter->EnumOutputs(y, &output_p) != DXGI_ERROR_NOT_FOUND; ++y) {
        dxgi::output_t output {output_p};

        DXGI_OUTPUT_DESC desc;
        output->GetDesc(&desc);

        auto device_name = utf_utils::to_utf8(desc.DeviceName);

        auto width = desc.DesktopCoordinates.right - desc.DesktopCoordinates.left;
        auto height = desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top;

        BOOST_LOG(debug)
          << "    Output Name       : "sv << device_name << std::endl
          << "    AttachedToDesktop : "sv << (desc.AttachedToDesktop ? "yes"sv : "no"sv) << std::endl
          << "    Resolution        : "sv << width << 'x' << height << std::endl
          << std::endl;

        // Don't include the display in the list if we can't actually capture it
        if (desc.AttachedToDesktop && dxgi::test_dxgi_duplication(adapter, output, probe_device, true)) {
          display_names.emplace_back(std::move(device_name));
        }
      }
      if (probe_device) {
        dxgi::enumeration_devices.store({adapter_desc.AdapterLuid.LowPart, adapter_desc.AdapterLuid.HighPart}, std::move(probe_device));
      }
    }
    dxgi::enumeration_factory = std::move(factory);
    return display_names;
  }

  namespace {
    /** @brief Serialize factory observations and completed QSV validation evidence. */
    struct encoder_reenumeration_state {
      std::mutex mutex;  ///< Protects both pending and completed observations.
      dxgi::factory1_t factory;  ///< Last fresh metadata factory, never a capture context.
      rhremote::encoder_probe_cache software;  ///< Existing explicit software mode policy.
      rhremote::validated_encoder_probe_cache quicksync;  ///< Only completed, stable QSV capability probes.
    };

    /** @brief Obtain the process-local bounded observation state. @return Shared observation state. */
    encoder_reenumeration_state &encoder_observations() {
      static encoder_reenumeration_state state;
      return state;
    }

    /**
     * @brief Read identities and all capability-relevant settings without creating a D3D device.
     * @param factory Fresh factory used only for metadata enumeration.
     * @param quicksync Whether strict active-driver identity and QSV settings are required.
     * @return Complete environment, or empty on uncertainty.
     */
    std::optional<rhremote::encoder_environment> configured_encoder_environment(IDXGIFactory1 *factory, bool quicksync) {
      std::string reason;
      auto fresh = rhremote::win_probe::snapshot(factory, &reason, quicksync);
      if (!fresh) {
        if (quicksync) {
          BOOST_LOG(info) << "QSV capability environment unavailable at "sv << reason;
        } else {
          BOOST_LOG(debug) << "Encoder environment unavailable at "sv << reason;
        }
        return {};
      }
      auto &identity = fresh->invariant;
      auto text = [&](const std::string &value) {
        identity.push_back(value.size());
        identity.insert(identity.end(), value.begin(), value.end());
      };
      for (const auto *value : {&config::video.encoder, &config::video.capture, &config::video.adapter_name, &config::video.output_name, &config::video.sw.sw_preset, &config::video.sw.sw_tune}) {
        text(*value);
      }
      for (int value : {config::video.qp, config::video.hevc_mode, config::video.av1_mode, config::video.min_threads, int(config::video.sw.svtav1_preset.has_value()), config::video.sw.svtav1_preset.value_or(0), int(config::sunshine.flags[config::flag::FORCE_VIDEO_HEADER_REPLACE])}) {
        identity.push_back(static_cast<std::uint64_t>(value));
      }
      if (quicksync) {
        // This is the exact output used by validate_encoder(), not a remembered
        // capture index. Actual per-session capture/encoding still starts fresh.
        text(display_device::map_output_name(config::video.output_name));
        for (int value : {int(config::video.qsv.qsv_preset.has_value()), config::video.qsv.qsv_preset.value_or(0), int(config::video.qsv.qsv_cavlc.has_value()), config::video.qsv.qsv_cavlc.value_or(0), int(config::video.qsv.qsv_slow_hevc)}) {
          identity.push_back(static_cast<std::uint64_t>(value));
        }
      }
      return fresh;
    }

    /**
     * @brief Collect twice and reject a raced factory, output inventory or configuration.
     * @param factory Receives the new owning metadata factory, even when its observation fails.
     * @param quicksync Whether strict QSV identity evidence is needed.
     * @return Stable complete metadata, or empty on failure or concurrent change.
     */
    std::optional<rhremote::encoder_environment> fresh_encoder_environment(dxgi::factory1_t &factory, bool quicksync) {
      dxgi::factory1_t next;
      const auto status = CreateDXGIFactory1(IID_IDXGIFactory1, (void **) &next);
      std::optional<rhremote::encoder_environment> fresh;
      if (SUCCEEDED(status)) {
        fresh = configured_encoder_environment(next.get(), quicksync);
        if (fresh && (fresh != configured_encoder_environment(next.get(), quicksync) || !next->IsCurrent())) {
          fresh.reset();
        }
      } else {
        BOOST_LOG(error) << "Failed to create DXGIFactory1 [0x"sv << util::hex(status).to_string_view() << ']';
      }
      factory = std::move(next);
      return fresh;
    }
  }  // namespace

  /**
   * @brief Check graphics changes, retaining only proven software or completed healthy QSV capabilities.
   * @param allow_software_mode_reuse Whether an explicitly selected software encoder was already validated.
   * @param allow_qsv_mode_reuse Whether the previously selected QSV encoder is still explicitly requested.
   * @return True on first use, failed evidence, loss, relevant change or missing completed validation.
   */
  bool needs_encoder_reenumeration(bool allow_software_mode_reuse, bool allow_qsv_mode_reuse) {
    rhremote::scope rh_scope("encoder_environment_check");
    auto &state = encoder_observations();
    auto lg = std::lock_guard(state.mutex);
    const bool current = state.factory && state.factory->IsCurrent();
    if (config::video.encoder == "quicksync") {
      auto fresh = fresh_encoder_environment(state.factory, true);
      const auto health = fresh ? rhremote::win_probe::health(*fresh) : rhremote::probe_device_health::unknown;
      const bool required = state.quicksync.required(allow_qsv_mode_reuse, std::move(fresh), health);
      BOOST_LOG(info) << (required ? "QSV capability validation required"sv : "Reusing QSV capabilities from a completed probe with matching healthy environment"sv);
      return required;
    }
    state.quicksync.clear();
    if (current && !allow_software_mode_reuse) {
      // Other hardware and automatic fallback retain their existing policy.
      return false;
    }
    auto fresh = fresh_encoder_environment(state.factory, false);
    const auto health = fresh ? rhremote::win_probe::health(*fresh) : rhremote::probe_device_health::unknown;
    const auto decision = state.software.observe(current, allow_software_mode_reuse, std::move(fresh), health);
    if (decision == rhremote::encoder_probe_decision::mode_only) {
      BOOST_LOG(info) << "Reusing software encoder capabilities after verified mode-only change"sv;
    } else if (decision == rhremote::encoder_probe_decision::required) {
      BOOST_LOG(info) << "Encoder reenumeration is required"sv;
    }
    return decision == rhremote::encoder_probe_decision::required;
  }

  /**
   * @brief Commit QSV capabilities only after the full probe and fresh post-probe verification.
   * @param quicksync_validated Whether explicit QSV selection completed all actual capability tests.
   */
  void encoder_probe_completed(bool quicksync_validated) {
    auto &state = encoder_observations();
    auto lg = std::lock_guard(state.mutex);
    if (!quicksync_validated || config::video.encoder != "quicksync") {
      state.quicksync.clear();
      return;
    }
    auto fresh = fresh_encoder_environment(state.factory, true);
    const auto health = fresh ? rhremote::win_probe::health(*fresh) : rhremote::probe_device_health::unknown;
    const bool retained = state.quicksync.completed(true, std::move(fresh), health);
    BOOST_LOG(info) << (retained ? "Completed QSV capability baseline retained"sv : "QSV capability baseline discarded"sv)
                    << "; reason="sv << state.quicksync.completion_reason();
  }
}  // namespace platf
