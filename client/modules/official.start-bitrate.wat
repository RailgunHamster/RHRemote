;; Start budget for auto bitrate, Mbps. Integer arithmetic matches the legacy clients.
(module
  (func (export "rh_start_bitrate_v1")
    (param $width i32) (param $height i32) (param $fps i32)
    (param $route i32) (param $ceiling i32) (result i32)
    (local $nominal i64)
    local.get $width i64.extend_i32_u local.get $height i64.extend_i32_u i64.mul
    local.get $fps i64.extend_i32_u i64.mul i64.const 25 i64.mul
    i64.const 62207999 i64.add i64.const 62208000 i64.div_u local.set $nominal
    local.get $nominal i64.eqz if i32.const 1 return end
    local.get $nominal local.get $ceiling i64.extend_i32_u i64.gt_u
    if (result i32) local.get $ceiling else local.get $nominal i32.wrap_i64 end))
