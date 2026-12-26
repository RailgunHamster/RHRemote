/**
 * @file src/platform/windows/duplication_recovery.h
 * @brief Guards for preserving an encoder after a lost desktop duplication.
 */
#pragma once

#include <chrono>
#include <dxgi1_5.h>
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

  /** @brief Bound pointer-only and idle waits on the newly opened interface. */
  inline frame classify(bool presented, std::chrono::steady_clock::duration elapsed) {
    if (presented) {
      return frame::ready;
    }
    return elapsed < std::chrono::milliseconds(400) ? frame::wait : frame::rebuild;
  }

  /** @brief Bound consecutive losses even if DuplicateOutput succeeds without a presentation. */
  inline bool can_reopen(unsigned openings, std::chrono::steady_clock::duration elapsed) {
    return openings < 3 && classify(false, elapsed) == frame::wait;
  }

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
