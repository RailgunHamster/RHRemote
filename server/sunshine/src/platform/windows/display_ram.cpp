/**
 * @file src/platform/windows/display_ram.cpp
 * @brief Definitions for handling ram.
 */
// local includes
#include "display.h"

#include <thread>
#include "misc.h"
#include "src/config.h"
#include "src/logging.h"
#include "src/rhremote_sws_input.h"

namespace platf {
  using namespace std::literals;
}

namespace platf::dxgi {
  /**
   * @brief Captured frame buffer shared between capture and encode stages.
   */
  struct img_t: public ::platf::img_t {
    /**
     * @brief Destroy the RAM-backed DXGI image.
     */
    ~img_t() override {
      delete[] data;
      data = nullptr;
      data_capacity = 0;
    }
  };

  /**
   * @brief Blend a monochrome cursor shape into a RAM frame.
   *
   * @param cursor Cursor image or visibility state to composite.
   * @param img Image or frame object to read from or populate.
   */
  void blend_cursor_monochrome(const cursor_t &cursor, img_t &img) {
    int height = cursor.shape_info.Height / 2;
    int width = cursor.shape_info.Width;
    int pitch = cursor.shape_info.Pitch;

    // img cursor.{x,y} < 0, skip parts of the cursor.img_data
    auto cursor_skip_y = -std::min(0, cursor.y);
    auto cursor_skip_x = -std::min(0, cursor.x);

    // img cursor.{x,y} > img.{x,y}, truncate parts of the cursor.img_data
    auto cursor_truncate_y = std::max(0, cursor.y - img.height);
    auto cursor_truncate_x = std::max(0, cursor.x - img.width);

    auto cursor_width = width - cursor_skip_x - cursor_truncate_x;
    auto cursor_height = height - cursor_skip_y - cursor_truncate_y;

    if (cursor_height > height || cursor_width > width) {
      return;
    }

    auto img_skip_y = std::max(0, cursor.y);
    auto img_skip_x = std::max(0, cursor.x);

    auto cursor_img_data = cursor.img_data.data() + cursor_skip_y * pitch;

    int delta_height = std::min(cursor_height - cursor_truncate_y, std::max(0, img.height - img_skip_y));
    int delta_width = std::min(cursor_width - cursor_truncate_x, std::max(0, img.width - img_skip_x));

    auto pixels_per_byte = width / pitch;
    auto bytes_per_row = delta_width / pixels_per_byte;

    auto img_data = (int *) img.data;
    for (int i = 0; i < delta_height; ++i) {
      auto and_mask = &cursor_img_data[i * pitch];
      auto xor_mask = &cursor_img_data[(i + height) * pitch];

      auto img_pixel_p = &img_data[(i + img_skip_y) * (img.row_pitch / img.pixel_pitch) + img_skip_x];

      auto skip_x = cursor_skip_x;
      for (int x = 0; x < bytes_per_row; ++x) {
        for (auto bit = 0u; bit < 8; ++bit) {
          if (skip_x > 0) {
            --skip_x;

            continue;
          }

          int and_ = *and_mask & (1 << (7 - bit)) ? -1 : 0;
          int xor_ = *xor_mask & (1 << (7 - bit)) ? -1 : 0;

          *img_pixel_p &= and_;
          *img_pixel_p ^= xor_;

          ++img_pixel_p;
        }

        ++and_mask;
        ++xor_mask;
      }
    }
  }

  /**
   * @brief Alpha-blend a color cursor pixel into a captured RAM frame.
   *
   * @param img_pixel_p Pixel in the destination frame.
   * @param cursor_pixel ARGB cursor pixel to blend.
   */
  void apply_color_alpha(int *img_pixel_p, int cursor_pixel) {
    auto colors_out = (std::uint8_t *) &cursor_pixel;
    auto colors_in = (std::uint8_t *) img_pixel_p;

    // TODO: When use of IDXGIOutput5 is implemented, support different color formats
    auto alpha = colors_out[3];
    if (alpha == 255) {
      *img_pixel_p = cursor_pixel;
    } else {
      colors_in[0] = colors_out[0] + (colors_in[0] * (255 - alpha) + 255 / 2) / 255;
      colors_in[1] = colors_out[1] + (colors_in[1] * (255 - alpha) + 255 / 2) / 255;
      colors_in[2] = colors_out[2] + (colors_in[2] * (255 - alpha) + 255 / 2) / 255;
    }
  }

  /**
   * @brief Apply a masked-color cursor pixel into a captured RAM frame.
   *
   * @param img_pixel_p Pixel in the destination frame.
   * @param cursor_pixel ARGB cursor pixel with masked-cursor semantics.
   */
  void apply_color_masked(int *img_pixel_p, int cursor_pixel) {
    // TODO: When use of IDXGIOutput5 is implemented, support different color formats
    auto alpha = ((std::uint8_t *) &cursor_pixel)[3];
    if (alpha == 0xFF) {
      *img_pixel_p ^= cursor_pixel;
    } else {
      *img_pixel_p = cursor_pixel;
    }
  }

  /**
   * @brief Blend a color cursor shape into a RAM frame.
   *
   * @param cursor Cursor image or visibility state to composite.
   * @param img Image or frame object to read from or populate.
   * @param masked Whether the cursor image uses an AND/XOR mask.
   */
  void blend_cursor_color(const cursor_t &cursor, img_t &img, const bool masked) {
    int height = cursor.shape_info.Height;
    int width = cursor.shape_info.Width;
    int pitch = cursor.shape_info.Pitch;

    // img cursor.y < 0, skip parts of the cursor.img_data
    auto cursor_skip_y = -std::min(0, cursor.y);
    auto cursor_skip_x = -std::min(0, cursor.x);

    // img cursor.{x,y} > img.{x,y}, truncate parts of the cursor.img_data
    auto cursor_truncate_y = std::max(0, cursor.y - img.height);
    auto cursor_truncate_x = std::max(0, cursor.x - img.width);

    auto img_skip_y = std::max(0, cursor.y);
    auto img_skip_x = std::max(0, cursor.x);

    auto cursor_width = width - cursor_skip_x - cursor_truncate_x;
    auto cursor_height = height - cursor_skip_y - cursor_truncate_y;

    if (cursor_height > height || cursor_width > width) {
      return;
    }

    auto cursor_img_data = (int *) &cursor.img_data[cursor_skip_y * pitch];

    int delta_height = std::min(cursor_height - cursor_truncate_y, std::max(0, img.height - img_skip_y));
    int delta_width = std::min(cursor_width - cursor_truncate_x, std::max(0, img.width - img_skip_x));

    auto img_data = (int *) img.data;

    for (int i = 0; i < delta_height; ++i) {
      auto cursor_begin = &cursor_img_data[i * cursor.shape_info.Width + cursor_skip_x];
      auto cursor_end = &cursor_begin[delta_width];

      auto img_pixel_p = &img_data[(i + img_skip_y) * (img.row_pitch / img.pixel_pitch) + img_skip_x];
      std::for_each(cursor_begin, cursor_end, [&](int cursor_pixel) {
        if (masked) {
          apply_color_masked(img_pixel_p, cursor_pixel);
        } else {
          apply_color_alpha(img_pixel_p, cursor_pixel);
        }
        ++img_pixel_p;
      });
    }
  }

  /**
   * @brief Blend the current cursor image into a RAM frame.
   *
   * @param cursor Cursor image or visibility state to composite.
   * @param img Image or frame object to read from or populate.
   */
  void blend_cursor(const cursor_t &cursor, img_t &img) {
    switch (cursor.shape_info.Type) {
      case DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR:
        blend_cursor_color(cursor, img, false);
        break;
      case DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME:
        blend_cursor_monochrome(cursor, img);
        break;
      case DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR:
        blend_cursor_color(cursor, img, true);
        break;
      default:
        BOOST_LOG(warning) << "Unsupported cursor format ["sv << cursor.shape_info.Type << ']';
    }
  }

  bool display_ddup_ram_t::start_raster() {
    const auto now = std::chrono::steady_clock::now();
    if (!config::video.capture.empty() || now < next_raster_attempt) return false;
    next_raster_attempt = now + 1s;
    RECT bounds {};
    if (!dup.raster_bounds(bounds) || width != bounds.right - bounds.left || height != bounds.bottom - bounds.top ||
        (display_rotation != DXGI_MODE_ROTATION_IDENTITY && display_rotation != DXGI_MODE_ROTATION_UNSPECIFIED)) return false;
    output6_t out;
    DXGI_OUTPUT_DESC1 desc {};
    if (FAILED(output->QueryInterface(IID_IDXGIOutput6, (void **) &out)) || FAILED(out->GetDesc1(&desc)) ||
        desc.ColorSpace != DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709) return false;
    auto capture = std::make_unique<gdi_snapshot_t>();
    if (!capture->init(bounds)) return false;
    dup.reset();
    raster = std::move(capture);
    raster_retry.entered(now);
    capture_format = DXGI_FORMAT_B8G8R8A8_UNORM;
    BOOST_LOG(info) << "Using SDR raster capture for the selected monitor after desktop duplication stalled";
    return true;
  }

  capture_e display_ddup_ram_t::raster_snapshot(const pull_free_image_cb_t &pull, std::shared_ptr<platf::img_t> &image,
                                                 std::chrono::milliseconds timeout, bool cursor_visible) {
    const auto now = std::chrono::steady_clock::now();
    if (now < next_sample) {
      const auto wait = std::min<std::chrono::steady_clock::duration>(timeout, next_sample - now);
      if (wait > 0ms) std::this_thread::sleep_for(wait);
      if (std::chrono::steady_clock::now() < next_sample) return capture_e::timeout;
    }
    const auto sampled = std::chrono::steady_clock::now();
    next_sample = sampled + std::chrono::microseconds(1000000 / std::max(1, client_frame_rate));
    RECT bounds {};
    const void *changed = nullptr;
    if (!dup.raster_bounds(bounds)) return capture_e::reinit;
    {
      auto screen = GetDC(nullptr);
      if (!screen) return capture_e::reinit;
      auto release = util::fail_guard([&] { ReleaseDC(nullptr, screen); });
      if (!raster->sample(screen, cursor_visible, changed)) return capture_e::reinit;
    }
    if (!dup.raster_bounds(bounds)) return capture_e::reinit;
    if (!changed) return capture_e::timeout;
    raster_retry.changed(std::chrono::steady_clock::now());
    if (!pull(image)) return capture_e::interrupted;
    img_info.RowPitch = width * 4;
    if (complete_img(image.get(), false)) return capture_e::error;
    std::memcpy(image->data, changed, static_cast<size_t>(img_info.RowPitch) * height);
    image->frame_timestamp = sampled;
    image->rh_capture_work = {};
    return capture_e::ok;
  }

  capture_e display_ddup_ram_t::snapshot(const pull_free_image_cb_t &pull_free_image_cb, std::shared_ptr<platf::img_t> &img_out, std::chrono::milliseconds timeout, bool cursor_visible) {
    if (raster && !dup.dup && !raster_retry.due(std::chrono::steady_clock::now())) {
      return raster_snapshot(pull_free_image_cb, img_out, timeout, cursor_visible);
    }
    auto work = rhremote::capture_work::start(rh_capture_work_enabled);
    HRESULT status;
    DXGI_OUTDUPL_FRAME_INFO frame_info {};

    resource_t::pointer res_p {};
    capture_e capture_status;
    {
      rhremote::capture_work_scope scope(work, rhremote::capture_work_step::acquire);
      capture_status = raster ? dup.poll_after_raster(frame_info, timeout, &res_p) : dup.next_frame(frame_info, timeout, &res_p);
    }
    resource_t res {res_p};

    if (raster) {
      if (capture_status != capture_e::ok || !res || !frame_info.LastPresentTime.QuadPart) {
        // Even a pointer-only update can hold a DXGI frame. Never retain it
        // while sampling the fallback or treat it as a recovered desktop.
        const auto released = dup.release_frame(false);
        if (capture_status != capture_e::timeout || released != capture_e::ok) {
          dup.reset();
          raster_retry.failed(std::chrono::steady_clock::now());
        } else if (timeout == 0ms) {
          // The pacing loop retries immediately with a nonzero wait budget.
          return capture_e::timeout;
        }
        return raster_snapshot(pull_free_image_cb, img_out, timeout, cursor_visible);
      }
      RECT bounds {};
      if (!dup.raster_bounds(bounds)) {
        dup.reset();
        return capture_e::reinit;
      }
      raster.reset();
      texture.reset();
      capture_format = DXGI_FORMAT_UNKNOWN;
      cursor = {};
      BOOST_LOG(info) << "Switched from SDR raster capture back to desktop duplication on the selected monitor";
    }

    const bool missing_first = capture_status == capture_e::timeout && capture_format == DXGI_FORMAT_UNKNOWN &&
                               std::chrono::steady_clock::now() - initialized_at >= 800ms;
    if ((dup.prefer_raster || missing_first) && start_raster()) {
      return raster_snapshot(pull_free_image_cb, img_out, timeout, cursor_visible);
    }
    if (capture_status != capture_e::ok) {
      return capture_status;
    }

    const bool mouse_update_flag = frame_info.LastMouseUpdateTime.QuadPart != 0 || frame_info.PointerShapeBufferSize > 0;
    const bool frame_update_flag = frame_info.AccumulatedFrames != 0 || frame_info.LastPresentTime.QuadPart != 0;
    const bool update_flag = mouse_update_flag || frame_update_flag;

    if (!update_flag) {
      return capture_e::timeout;
    }

    std::optional<std::chrono::steady_clock::time_point> frame_timestamp;
    if (auto qpc_displayed = std::max(frame_info.LastPresentTime.QuadPart, frame_info.LastMouseUpdateTime.QuadPart)) {
      // Translate QueryPerformanceCounter() value to steady_clock time point
      frame_timestamp = std::chrono::steady_clock::now() - qpc_time_difference(qpc_counter(), qpc_displayed);
    }

    {
      rhremote::capture_work_scope scope(work, rhremote::capture_work_step::prepare);
      if (frame_info.PointerShapeBufferSize > 0) {
        auto &img_data = cursor.img_data;

        img_data.resize(frame_info.PointerShapeBufferSize);

        UINT dummy;
        status = dup.dup->GetFramePointerShape(img_data.size(), img_data.data(), &dummy, &cursor.shape_info);
        if (FAILED(status)) {
          BOOST_LOG(error) << "Failed to get new pointer shape [0x"sv << util::hex(status).to_string_view() << ']';

          return capture_e::error;
        }
      }

      if (frame_info.LastMouseUpdateTime.QuadPart) {
        cursor.x = frame_info.PointerPosition.Position.x;
        cursor.y = frame_info.PointerPosition.Position.y;
        cursor.visible = frame_info.PointerPosition.Visible;
      }

      if (frame_update_flag) {
        {
          texture2d_t src {};
          status = res->QueryInterface(IID_ID3D11Texture2D, (void **) &src);

          if (FAILED(status)) {
            BOOST_LOG(error) << "Couldn't query interface [0x"sv << util::hex(status).to_string_view() << ']';
            return capture_e::error;
          }

          D3D11_TEXTURE2D_DESC desc;
          src->GetDesc(&desc);

          // If we don't know the capture format yet, grab it from this texture and create the staging texture
          if (capture_format == DXGI_FORMAT_UNKNOWN) {
            capture_format = desc.Format;
            BOOST_LOG(info) << "Capture format ["sv << dxgi_format_to_string(capture_format) << ']';

            D3D11_TEXTURE2D_DESC t {};
            t.Width = width;
            t.Height = height;
            t.MipLevels = 1;
            t.ArraySize = 1;
            t.SampleDesc.Count = 1;
            t.Usage = D3D11_USAGE_STAGING;
            t.Format = capture_format;
            t.CPUAccessFlags = D3D11_CPU_ACCESS_READ;

            auto status = device->CreateTexture2D(&t, nullptr, &texture);

            if (FAILED(status)) {
              BOOST_LOG(error) << "Failed to create staging texture [0x"sv << util::hex(status).to_string_view() << ']';
              return capture_e::error;
            }
          }

          // It's possible for our display enumeration to race with mode changes and result in
          // mismatched image pool and desktop texture sizes. If this happens, just reinit again.
          if (desc.Width != width || desc.Height != height) {
            BOOST_LOG(info) << "Capture size changed ["sv << width << 'x' << height << " -> "sv << desc.Width << 'x' << desc.Height << ']';
            return capture_e::reinit;
          }

          // It's also possible for the capture format to change on the fly. If that happens,
          // reinitialize capture to try format detection again and create new images.
          if (capture_format != desc.Format) {
            BOOST_LOG(info) << "Capture format changed ["sv << dxgi_format_to_string(capture_format) << " -> "sv << dxgi_format_to_string(desc.Format) << ']';
            return capture_e::reinit;
          }

          // Copy from GPU to CPU
          device_ctx->CopyResource(texture.get(), src.get());
        }
      }
    }

    // Pointer metadata may precede the first desktop texture after an access loss.
    if (capture_format == DXGI_FORMAT_UNKNOWN) {
      return capture_e::timeout;
    }
    {
      rhremote::capture_work_scope scope(work, rhremote::capture_work_step::image_pool);
      if (!pull_free_image_cb(img_out)) {
        return capture_e::interrupted;
      }
    }
    auto img = (img_t *) img_out.get();

    // Map the staging texture for CPU access (making it inaccessible for the GPU)
    {
      rhremote::capture_work_scope scope(work, rhremote::capture_work_step::map);
      status = device_ctx->Map(texture.get(), 0, D3D11_MAP_READ, 0, &img_info);
    }
    if (FAILED(status)) {
      BOOST_LOG(error) << "Failed to map texture [0x"sv << util::hex(status).to_string_view() << ']';

      return capture_e::error;
    }

    // Now that we know the capture format, we can finish creating the image
    {
      rhremote::capture_work_scope scope(work, rhremote::capture_work_step::image_setup);
      if (complete_img(img, false)) {
        device_ctx->Unmap(texture.get(), 0);
        img_info.pData = nullptr;
        return capture_e::error;
      }
    }

    {
      rhremote::capture_work_scope scope(work, rhremote::capture_work_step::cpu_copy);
      std::copy_n((std::uint8_t *) img_info.pData, height * img_info.RowPitch, (std::uint8_t *) img->data);
    }

    // Unmap the staging texture to allow GPU access again
    {
      rhremote::capture_work_scope scope(work, rhremote::capture_work_step::unmap);
      device_ctx->Unmap(texture.get(), 0);
    }
    img_info.pData = nullptr;

    if (cursor_visible && cursor.visible) {
      rhremote::capture_work_scope scope(work, rhremote::capture_work_step::cursor);
      blend_cursor(cursor, *img);
    }

    if (img) {
      img->frame_timestamp = frame_timestamp;
      work.finish();
      img->rh_capture_work = work;
    }

    return capture_e::ok;
  }

  capture_e display_ddup_ram_t::release_snapshot() {
    if (raster) return capture_e::ok;
    const auto status = dup.release_frame();
    if (status == capture_e::reinit && dup.prefer_raster && start_raster()) return capture_e::ok;
    return status;
  }

  std::shared_ptr<platf::img_t> display_ram_t::alloc_img() {
    auto img = std::make_shared<img_t>();

    // Initialize fields that are format-independent
    img->width = width;
    img->height = height;

    return img;
  }

  int display_ram_t::complete_img(platf::img_t *img, bool dummy) {
    // If this is not a dummy image, we must know the format by now
    if (!dummy && capture_format == DXGI_FORMAT_UNKNOWN) {
      BOOST_LOG(error) << "display_ram_t::complete_img() called with unknown capture format!";
      return -1;
    }

    img->pixel_pitch = get_pixel_pitch();

    if (dummy && !img->row_pitch) {
      // Assume our dummy image will have no padding
      img->row_pitch = img->pixel_pitch * img->width;
    }

    // Reallocate the image buffer if the pitch changes
    if (!dummy && img->row_pitch != img_info.RowPitch) {
      img->row_pitch = img_info.RowPitch;
      delete[] img->data;
      img->data = nullptr;
      img->data_capacity = 0;
    }

    if (!img->data) {
      const auto capacity = rhremote::padded_source_bytes(img->row_pitch > 0 ? img->row_pitch : 0, height > 0 ? height : 0);
      if (!capacity) {
        return -1;
      }
      img->data = new std::uint8_t[*capacity];
      img->data_capacity = *capacity;
      std::fill_n(img->data + *capacity - rhremote::source_frame_padding, rhremote::source_frame_padding, 0);
    }

    return 0;
  }

  /**
   * @memberof platf::dxgi::display_ram_t
   */
  int display_ram_t::dummy_img(platf::img_t *img) {
    if (complete_img(img, true)) {
      return -1;
    }

    std::fill_n((std::uint8_t *) img->data, height * img->row_pitch, 0);
    return 0;
  }

  std::vector<DXGI_FORMAT> display_ram_t::get_supported_capture_formats() {
    return {DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM};
  }

  int display_ddup_ram_t::init(const ::video::config_t &config, const std::string &display_name) {
    if (display_base_t::init(config, display_name) || dup.init(this)) {
      return -1;
    }

    initialized_at = std::chrono::steady_clock::now();
    return 0;
  }

  std::unique_ptr<avcodec_encode_device_t> display_ram_t::make_avcodec_encode_device(pix_fmt_e pix_fmt) {
    return std::make_unique<avcodec_encode_device_t>();
  }

}  // namespace platf::dxgi
