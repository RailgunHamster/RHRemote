;; With the route permission, limit relay starts to 2 Mbps. Never raise a user's cap.
(module
  (func (export "rh_start_bitrate_v1")
    (param $width i32) (param $height i32) (param $fps i32)
    (param $route i32) (param $limit i32) (result i32)
    local.get $route i32.const 3 i32.eq
    local.get $limit i32.const 2 i32.gt_u i32.and
    if (result i32) i32.const 2 else local.get $limit end))
