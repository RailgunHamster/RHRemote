/**
 * @file src/platform/windows/capture_clock.h
 * @brief Normalize DXGI and Windows Graphics Capture timestamps without mixing tick rates.
 */
#pragma once

#include <chrono>
#include <cstdint>
#include <limits>

namespace platf::capture_clock {
  using ns = std::chrono::nanoseconds;

  // Split whole seconds before scaling. Multiplying a raw uptime by 1e9
  // overflows after only a few minutes on the common 10 MHz counter.
  constexpr ns from_ticks(std::int64_t ticks, std::int64_t frequency) {
    constexpr auto scale = std::nano::den;
    constexpr auto limit = (std::numeric_limits<std::int64_t>::max)();
    if (ticks <= 0 || frequency <= 0 || frequency > limit / scale) {
      return ns::zero();
    }
    const auto seconds = ticks / frequency;
    const auto tail = (ticks % frequency) * scale / frequency;
    if (seconds > (limit - tail) / scale) {
      return ns::zero();
    }
    return ns(seconds * scale + tail);
  }

  constexpr ns dxgi_age(std::int64_t now, std::int64_t presented, std::int64_t frequency) {
    return presented > 0 && now > presented ? from_ticks(now - presented, frequency) : ns::zero();
  }

  // SystemRelativeTime is a WinRT TimeSpan, always expressed in 100 ns units.
  constexpr ns wgc_age(std::int64_t now, std::uint64_t presented, std::int64_t frequency) {
    const auto uptime = from_ticks(now, frequency).count();
    if (!presented || presented > static_cast<std::uint64_t>(uptime / 100)) {
      return ns::zero();
    }
    return ns(uptime - static_cast<std::int64_t>(presented) * 100);
  }
}  // namespace platf::capture_clock
