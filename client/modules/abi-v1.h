/* Compile to wasm32 without a runtime or imports. Export the function for the
 * selected service. The interpreter provides no process, network or WASI APIs.
 * Geometry and route are zero when their corresponding permission is absent. */
#ifndef RHREMOTE_MODULE_ABI_V1_H
#define RHREMOTE_MODULE_ABI_V1_H
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* route: 0 unknown/withheld, 1 LAN, 2 remote direct, 3 relay.
 * Bitrate is in Mbps (inclusive range 1..ceiling).
 * Packet size is in bytes (1024..ceiling), or zero to retain native selection. */
int32_t rh_start_bitrate_v1(int32_t width, int32_t height, int32_t fps, int32_t route, int32_t ceiling);
int32_t rh_packet_size_v1(int32_t width, int32_t height, int32_t fps, int32_t route, int32_t ceiling);
#ifdef __cplusplus
}
#endif
#endif
