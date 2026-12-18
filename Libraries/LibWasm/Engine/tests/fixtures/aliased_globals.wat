(module
  (import "m" "a" (global $a (mut i32)))
  (import "m" "b" (global $b (mut i32)))

  (func (export "read_after_write") (result i32)
    (global.set $b (i32.add (global.get $a) (i32.const 7)))
    (global.get $a))

  (func (export "sum") (result i32)
    (local $i i32) (local $sum i32)
    (loop $again
      (global.set $b (local.get $i))
      (local.set $sum (i32.add (local.get $sum) (global.get $a)))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br_if $again (i32.lt_u (local.get $i) (i32.const 10))))
    (local.get $sum)))
