/**
 * @file src/platform/windows/gdi_snapshot.h
 * @brief Capture the selected SDR monitor into top-down BGRA buffers when desktop duplication stalls.
 */
#pragma once

#include <array>
#include <cstdint>
#include <cstring>
#include <windows.h>

namespace platf::dxgi {
  /** @brief Two reusable DIBs distinguish actual image changes from polling a static desktop. */
  class gdi_snapshot_t {
  public:
    gdi_snapshot_t() = default;
    gdi_snapshot_t(const gdi_snapshot_t &) = delete;
    gdi_snapshot_t &operator=(const gdi_snapshot_t &) = delete;

    ~gdi_snapshot_t() {
      if (memory) {
        DeleteDC(memory);
      }
      for (const auto bitmap : bitmaps) {
        if (bitmap) {
          DeleteObject(bitmap);
        }
      }
    }

    /** @brief Allocate buffers sized to the exact capture rectangle. */
    bool init(const RECT &rect) {
      bounds = rect;
      const LONG w = rect.right - rect.left, h = rect.bottom - rect.top;
      if (w <= 0 || h <= 0 || static_cast<unsigned long long>(w) * h > 64000000) {
        return false;
      }
      bytes = static_cast<size_t>(w) * h * 4;
      memory = CreateCompatibleDC(nullptr);
      if (!memory) {
        return false;
      }
      BITMAPINFO info {};
      info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
      info.bmiHeader.biWidth = w;
      info.bmiHeader.biHeight = -h;
      info.bmiHeader.biPlanes = 1;
      info.bmiHeader.biBitCount = 32;
      info.bmiHeader.biCompression = BI_RGB;
      for (unsigned i = 0; i < bitmaps.size(); ++i) {
        bitmaps[i] = CreateDIBSection(memory, &info, DIB_RGB_COLORS, &pixels[i], nullptr, 0);
        if (!bitmaps[i] || !pixels[i]) {
          return false;
        }
      }
      return true;
    }

    /** @brief Poll the original monitor. A successful unchanged sample returns a null image. */
    bool sample(HDC screen, bool cursor, const void *&changed) {
      changed = nullptr;
      const unsigned slot = previous == 0 ? 1 : 0;
      if (!SelectObject(memory, bitmaps[slot])) {
        return false;
      }
      auto read = [&] {
        return BitBlt(memory, 0, 0, bounds.right - bounds.left, bounds.bottom - bounds.top,
                      screen, bounds.left, bounds.top, SRCCOPY | CAPTUREBLT) && GdiFlush();
      };
      if (!read()) {
        return false;
      }
      // Some indirect displays report success but return a single empty raster.
      // Confirm a transition to black against the same monitor before drawing
      // the cursor. A genuinely black desktop is delivered on this very poll.
      bool black = all_rgb_black(slot);
      if (black && !confirmed_black) {
        if (!read()) {
          return false;
        }
        black = all_rgb_black(slot);
      }
      confirmed_black = black;
      if (cursor) {
        draw_cursor();
        if (!GdiFlush()) {
          return false;
        }
      }
      if (previous < 0 || std::memcmp(pixels[slot], pixels[previous], bytes) != 0) {
        previous = static_cast<int>(slot);
        changed = pixels[slot];
      }
      return true;
    }

  private:
    /** @brief Use the last nonblack pixel as a fast witness on an ordinary desktop. */
    bool all_rgb_black(unsigned slot) {
      const auto *data = static_cast<const std::uint32_t *>(pixels[slot]);
      if ((data[witness] & 0x00ffffffu) != 0) {
        return false;
      }
      const auto count = bytes / sizeof(*data);
      for (size_t i = 0; i < count; ++i) {
        if ((data[i] & 0x00ffffffu) != 0) {
          witness = i;
          return false;
        }
      }
      return true;
    }

    size_t witness = 0;  ///< Last pixel known to contain visible color.
    bool confirmed_black = false;  ///< The preceding desktop sample was verified black before cursor composition.

    /** @brief Composite the visible cursor at its actual hotspot in monitor coordinates. */
    void draw_cursor() {
      CURSORINFO cursor {sizeof(CURSORINFO)};
      ICONINFO icon {};
      if (!GetCursorInfo(&cursor) || !(cursor.flags & CURSOR_SHOWING) || !cursor.hCursor || !GetIconInfo(cursor.hCursor, &icon)) {
        return;
      }
      DrawIconEx(memory, cursor.ptScreenPos.x - bounds.left - static_cast<LONG>(icon.xHotspot), cursor.ptScreenPos.y - bounds.top - static_cast<LONG>(icon.yHotspot), cursor.hCursor, 0, 0, 0, nullptr, DI_NORMAL);
      if (icon.hbmColor) {
        DeleteObject(icon.hbmColor);
      }
      if (icon.hbmMask) {
        DeleteObject(icon.hbmMask);
      }
    }

    RECT bounds {};  ///< Selected desktop rectangle in physical pixels.
    HDC memory {};  ///< Compatible drawing context for the capture thread.
    std::array<HBITMAP, 2> bitmaps {};  ///< Current and preceding raster snapshots.
    std::array<void *, 2> pixels {};  ///< Storage owned by the DIB sections.
    size_t bytes {};  ///< Byte length of each top-down DIB.
    int previous = -1;  ///< Most recently delivered buffer.
  };
}  // namespace platf::dxgi
