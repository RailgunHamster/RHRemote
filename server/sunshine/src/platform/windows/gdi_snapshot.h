/**
 * @file src/platform/windows/gdi_snapshot.h
 * @brief Capture the selected SDR monitor into top-down BGRA buffers when desktop duplication stalls.
 */
#pragma once

#include <array>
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
      const bool copied = BitBlt(memory, 0, 0, bounds.right - bounds.left, bounds.bottom - bounds.top, screen, bounds.left, bounds.top, SRCCOPY | CAPTUREBLT);
      if (!copied) {
        return false;
      }
      if (cursor) {
        draw_cursor();
      }
      if (!GdiFlush()) {
        return false;
      }
      if (previous < 0 || std::memcmp(pixels[slot], pixels[previous], bytes) != 0) {
        previous = static_cast<int>(slot);
        changed = pixels[slot];
      }
      return true;
    }

  private:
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
