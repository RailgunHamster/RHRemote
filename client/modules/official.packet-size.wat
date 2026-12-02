;; Keep native LAN discovery. A direct WAN or relay starts at 1024 bytes.
(module
  (func (export "rh_packet_size_v1")
    (param i32 i32 i32) (param $route i32) (param $ceiling i32) (result i32)
    local.get $route i32.const 2 i32.ge_u
    if (result i32) i32.const 1024 else i32.const 0 end))
