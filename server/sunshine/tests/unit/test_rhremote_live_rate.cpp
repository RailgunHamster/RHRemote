/**
 * @file tests/unit/test_rhremote_live_rate.cpp
 * @brief Deterministic feedback, narrow-link, idle, stale and loss regression tests.
 */
#include "src/rhremote_live_rate.h"
#include <cassert>
#include <limits>

#ifndef RHREMOTE_RATE_STANDALONE
  #include <gtest/gtest.h>
#endif

namespace {
  /** @brief Exercise the same controller used by the ENet and NVENC threads. */
  void rate_checks() {
    using namespace std::chrono_literals;
    using rhremote::live_rate;
    live_rate rate(20000);
    live_rate::clock::time_point time {};
    assert(!rate.ping(time, 2));
    auto tick = [&](unsigned delay = 2U, bool busy = true) {
      if (busy) {
        for (int i = 0; i < 60; ++i) {
          rate.sent(25000);
        }
      }
      time += 1s;
      return rate.ping(time, delay).value();
    };
    assert(rate.target() == 15000);
    assert(!rate.ping(time + 999ms, 2));
    assert(tick().kbps == 12000);
    assert(tick().target == 17500);
    for (int n = 0; n < 8; ++n) {
      tick();
    }
    assert(rate.target() == 20000);
    assert(tick(90).target == 20000);
    assert(tick(2).target == 20000);
    assert(tick(90).target == 20000);
    assert(tick(90).target == 14000);
    for (int i = 0; i < 3; ++i) {
      assert(tick().target == 14000);
    }
    rate.fec(8, 0, 10, 9, 1);
    rate.fec(8, 0, 10, 9, 1);
    rate.fec(7, 0, 10, 8, 1);
    rate.fec(8, 4, 10, 8, 1);
    rate.fec(8, 1, 10, 11, 0);
    auto gap = tick();
    assert(gap.recovered == 1 && !gap.lost && gap.target == 14000);
    for (int n = 9; n < 16; ++n) {
      rate.fec(n, 0, 10, 9, 1);
    }
    assert(tick().target == 11900);
    rate.fec(16, 0, 10, 8, 1);
    assert(tick().target == 8330);
    for (int i = 0; i < 40; ++i) {
      rate.repair();
      tick();
    }
    assert(rate.target() == 20000 / 12);
    time += 5s;
    assert(!rate.ping(time, 4));
    for (int n = 0; n < 8; ++n) {
      tick(4, false);
    }
    assert(rate.target() == 20000 / 12);
    for (int n = 0; n < 64; ++n) {
      tick(4);
    }
    assert(rate.target() == 20000);
    for (int n = 0; n < 12; ++n) {
      tick(4, false);
    }
    assert(rate.target() == 10000);
    live_rate narrow(180);
    assert(narrow.target() == 180);
    narrow.ping(time, 2);
    narrow.fec(std::numeric_limits<uint32_t>::max(), 0, 8, 3, 1);
    narrow.fec(0, 0, 8, 3, 1);
    assert(narrow.ping(time + 1s, 2)->lost == 2);
    assert(narrow.target() == 180 && rate.target() == 10000);
  }
}  // namespace

#ifdef RHREMOTE_RATE_STANDALONE
/** @brief Run rate checks without starting any service. @return Zero for success. */
int main() {
  rate_checks();
  return 0;
}
#else
TEST(RhremoteLiveRate, Feedback) {
  rate_checks();
}
#endif
