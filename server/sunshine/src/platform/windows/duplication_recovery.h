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
}  // namespace platf::dxgi::recovery
