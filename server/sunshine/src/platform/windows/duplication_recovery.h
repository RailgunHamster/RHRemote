/**
 * @file src/platform/windows/duplication_recovery.h
 * @brief Guards for preserving an encoder after a lost desktop duplication.
 */
#pragma once

#include <chrono>
#include <dxgi1_5.h>
#include <optional>
#include <windows.h>

namespace platf::dxgi::recovery {
  /** @brief Compare the monitor and the encoder-relevant source mode across a reopen. */
  inline bool same_mode(const DXGI_OUTDUPL_DESC &a, const DXGI_OUTDUPL_DESC &b) {
    return a.ModeDesc.Width == b.ModeDesc.Width && a.ModeDesc.Height == b.ModeDesc.Height &&
           a.ModeDesc.Format == b.ModeDesc.Format && a.Rotation == b.Rotation &&
           a.ModeDesc.RefreshRate.Numerator == b.ModeDesc.RefreshRate.Numerator &&
           a.ModeDesc.RefreshRate.Denominator == b.ModeDesc.RefreshRate.Denominator &&
           a.ModeDesc.ScanlineOrdering == b.ModeDesc.ScanlineOrdering && a.ModeDesc.Scaling == b.ModeDesc.Scaling;
  }

  /** @brief The old output must still describe the same attached monitor and bounds. */
  inline bool same_output(const DXGI_OUTPUT_DESC &a, const DXGI_OUTPUT_DESC &b) {
    return a.AttachedToDesktop && b.AttachedToDesktop && a.Monitor && a.Monitor == b.Monitor &&
           a.Rotation == b.Rotation && EqualRect(&a.DesktopCoordinates, &b.DesktopCoordinates) &&
           wcscmp(a.DeviceName, b.DeviceName) == 0;
  }

  /** @brief Only a newly presented desktop can end recovery. */
  enum class frame {
    wait,
    ready,
    rebuild
  };

  /** @brief Bound pointer-only and idle waits from the end of DuplicateOutput, not its start. */
  inline frame classify(bool presented, std::chrono::steady_clock::duration elapsed) {
    if (presented) {
      return frame::ready;
    }
    return elapsed < std::chrono::milliseconds(850) ? frame::wait : frame::rebuild;
  }

  /** @brief Bound consecutive losses even if DuplicateOutput succeeds without a presentation. */
  inline bool can_reopen(unsigned openings, std::chrono::steady_clock::duration elapsed) {
    return openings < 4 && elapsed < std::chrono::milliseconds(1250);
  }

  /** @brief Avoid real-time GPU priority on the Arc B580 to allow desktop composition to progress. */
  inline bool share_gpu(UINT vendor, UINT device) {
    return vendor == 0x8086 && device == 0xe20b;
  }

  /** @brief Without a real texture yet, the duplication must match the SDR encoder's dummy surface. */
  inline bool startup_compatible(const DXGI_OUTDUPL_DESC &mode, int width, int height) {
    return width > 0 && height > 0 && mode.ModeDesc.Width == static_cast<UINT>(width) &&
           mode.ModeDesc.Height == static_cast<UINT>(height) && mode.ModeDesc.Format == DXGI_FORMAT_B8G8R8A8_UNORM &&
           (mode.Rotation == DXGI_MODE_ROTATION_IDENTITY || mode.Rotation == DXGI_MODE_ROTATION_UNSPECIFIED);
  }

  /** @brief Only switch an automatic SDR desktop stream whose existing textures can be reused without conversion. */
  inline bool compatible_monitor(bool automatic, bool window, DXGI_FORMAT format, DXGI_MODE_ROTATION rotation) {
    return automatic && !window && format == DXGI_FORMAT_B8G8R8A8_UNORM &&
           (rotation == DXGI_MODE_ROTATION_IDENTITY || rotation == DXGI_MODE_ROTATION_UNSPECIFIED);
  }

  /** @brief Require a timed SDR texture of the original size before replacing desktop duplication. */
  inline bool valid_monitor_frame(UINT64 timestamp, DXGI_FORMAT format, UINT width, UINT height, int expected_width, int expected_height) {
    return timestamp && format == DXGI_FORMAT_B8G8R8A8_UNORM && expected_width > 0 && expected_height > 0 &&
           width == static_cast<UINT>(expected_width) && height == static_cast<UINT>(expected_height);
  }

  /** @brief Detect a new duplication that opens successfully but never presents a desktop. */
  class first_presentation_probe {
  public:
    using clock = std::chrono::steady_clock;  ///< Monotonic time spent waiting for a desktop texture.

    /**
     * @brief Count only consecutive timeouts and cursor-only frames before the first texture.
     * @param result Result of the actual acquisition, excluding setup and scheduling delays.
     * @param presented Whether the acquisition supplied a desktop presentation timestamp.
     * @param now Time when the acquisition returned.
     */
    void observed(HRESULT result, bool presented, clock::time_point now) {
      if (presented || (result != S_OK && result != DXGI_ERROR_WAIT_TIMEOUT)) {
        first_miss.reset();
        missing = false;
      } else if (!first_miss) {
        first_miss = now;
      } else {
        missing = now - *first_miss >= std::chrono::milliseconds(800);
      }
    }

    /** @brief Never interrupt a held pointer frame or an in-progress interface recovery. */
    bool due(bool recovering, bool held) const {
      return missing && !recovering && !held;
    }

  private:
    std::optional<clock::time_point> first_miss;  ///< First unsuccessful poll of this interface.
    bool missing {};  ///< A second acquisition confirmed the wait crossed the deadline.
  };

  /** @brief Do not launch a replacement worker until a reopened interface has actually been polled. */
  class monitor_probe {
  public:
    using clock = std::chrono::steady_clock;
    using duration = clock::duration;
    static constexpr auto grace = std::chrono::milliseconds(50);

    /** @brief A new interface must get its own chance to present, even after a long driver call. */
    void reopened() {
      missed = false;
    }

    /** @brief Keep the normal zero-wait pacing poll and cap a blocking first-presentation probe. */
    static std::chrono::milliseconds limit(std::chrono::milliseconds timeout) {
      return timeout < grace ? timeout : grace;
    }

    /** @brief One cheap same-device retry, only if no resource was acquired on the first reopen. */
    static bool retry_quiet(HRESULT result, unsigned openings, duration batch, duration elapsed) {
      return result == DXGI_ERROR_WAIT_TIMEOUT && openings == 1 && elapsed >= grace &&
             can_reopen(openings, batch);
    }

    /** @brief Only an observed timeout or pointer-only update can schedule the monitor fallback. */
    void observed(bool presented, duration elapsed) {
      missed = !presented && elapsed >= grace;
    }

    /** @brief Release pointer-only frames before switching capture sources. */
    bool due(bool recovering, bool held) const {
      return missed && recovering && !held;
    }

    /** @brief The single allowed WGC attempt has its own launch and first-frame deadlines. */
    void returned(clock::time_point start, clock::time_point end) {
      if (worker_end == worker_start && end > start) {
        worker_start = start;
        worker_end = end;
      }
    }

    /** @brief Exclude only the part of a duplication wait spent with the monitor worker. */
    duration active(clock::time_point from, clock::time_point now) const {
      const auto start = from < worker_start ? worker_start : from;
      const auto end = now < worker_end ? now : worker_end;
      return now - from - (end > start ? end - start : duration::zero());
    }

  private:
    bool missed = false;
    clock::time_point worker_start {};
    clock::time_point worker_end {};
  };

  /** @brief Probe only while the fallback is delivering changes. Back off if duplication keeps failing. */
  class raster_retry {
  public:
    using clock = std::chrono::steady_clock;  ///< Monotonic time for the retry window.

    /** @brief Arm the initial delay on entry to a new raster session. */
    void entered(clock::time_point now) {
      delay = std::chrono::milliseconds(500);
      schedule(now);
    }

    /** @brief Record a changed raster sample, including the initial image. */
    void changed(clock::time_point now) {
      // The very first raster sample also counts as changed on an idle desktop.
      if (changes < 2) {
        ++changes;
      }
      last_change = now;
    }

    /** @brief Check for both recent activity and an elapsed retry delay. */
    bool due(clock::time_point now) const {
      return changes >= 2 && now >= next_attempt && now - last_change <= std::chrono::seconds(1);
    }

    /** @brief Double the probe interval up to 16 seconds after an unsuccessful reopen. */
    void failed(clock::time_point now) {
      if (delay < std::chrono::seconds(16)) {
        delay *= 2;
      }
      schedule(now);
    }

  private:
    /** @brief Require new activity before the next attempt can become eligible. */
    void schedule(clock::time_point now) {
      changes = 0;
      next_attempt = now + delay;
    }

    int changes {};  ///< Number of changed samples since scheduling, saturated at two.
    clock::time_point last_change {};  ///< Last observed raster change.
    clock::time_point next_attempt {};  ///< Earliest permitted reopen time.
    std::chrono::milliseconds delay {500};  ///< Current retry interval.
  };
}  // namespace platf::dxgi::recovery
