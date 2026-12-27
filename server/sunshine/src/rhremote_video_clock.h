/**
 * @file src/rhremote_video_clock.h
 * @brief Video presentation timestamps for a single RTP session.
 */
#pragma once

#include <chrono>
#include <cstdint>

namespace rhremote {
  class video_clock {
  public:
    // Compare before narrowing. A capture can predate the sender epoch or
    // arrive behind an already transmitted repeat after a stall. Keep the
    // true capture time for latency measurements, only constrain wire order.
    std::uint32_t next(std::chrono::steady_clock::duration elapsed) {
      using tick = std::chrono::duration<std::int64_t, std::ratio<1, 90000>>;
      const auto candidate = std::chrono::round<tick>(elapsed).count();
      last = candidate > last ? candidate : last + 1;
      return static_cast<std::uint32_t>(last);
    }

  private:
    std::int64_t last = -1;
  };
}  // namespace rhremote
