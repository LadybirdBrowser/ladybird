;; Calls that a host function suspends, and what they do once they resume.
(module
  (tag $error (import "host" "error") (param i32))
  ;; Suspends the call it is in, and returns what the call resumes with.
  (func $suspend (import "host" "suspend") (param i32) (result i32))
  (func $plain (import "host" "plain") (param i32) (result i32))
  (func $suspend_with_many (import "host" "suspend_with_many")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32) (result i32))
  (func $suspend_with_wide (import "host" "suspend_with_wide")
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
    (param i32 i32 i32 i32 i32 i32 i32 i32 i32 i32 i32)
    (result i32))
  (memory 1)
  (memory $shared (export "shared") 1 2 shared)

  (func $once (export "once") (param i32) (result i32)
    (i32.add (call $suspend (local.get 0)) (i32.const 1)))

  ;; Suspends `count` times, and returns the sum of what it resumed with.
  (func (export "sum") (param $count i32) (result i32)
    (local $sum i32)
    (block $done
      (loop $next
        (br_if $done (i32.eqz (local.get $count)))
        (local.set $sum (i32.add (local.get $sum) (call $suspend (local.get $count))))
        (local.set $count (i32.sub (local.get $count) (i32.const 1)))
        (br $next)))
    (local.get $sum))

  (func (export "double") (param i32) (result i32)
    (i32.mul (local.get 0) (i32.const 2)))

  ;; Suspends `depth` calls deep, and adds one to what it resumed with in each of them.
  (func $deep (export "deep") (param $depth i32) (result i32)
    (if (result i32) (i32.eqz (local.get $depth))
      (then (call $suspend (i32.const 0)))
      (else (i32.add (call $deep (i32.sub (local.get $depth) (i32.const 1))) (i32.const 1)))))

  ;; Returns what an exception the call resumes with carries, or -1 if it resumes with a value.
  (func (export "catch") (result i32)
    (block $caught (result i32)
      (try_table (catch $error $caught)
        (drop (call $suspend (i32.const 0))))
      (i32.const -1)))

  (func $trap_after_resuming (export "trap_after_resuming") (result i32)
    (drop (call $suspend (i32.const 0)))
    (unreachable))

  (func $recurse_forever (export "recurse_forever") (result i32)
    (call $recurse_forever))

  ;; Calls itself `depth` times, and returns how many times it did.
  (func $descend (export "descend") (param $depth i32) (result i32)
    (if (result i32) (i32.eqz (local.get $depth))
      (then (i32.const 0))
      (else (i32.add (call $descend (i32.sub (local.get $depth) (i32.const 1))) (i32.const 1)))))

  (func (export "call_plain") (param i32) (result i32)
    (call $plain (local.get 0)))

  ;; Passes more arguments than a host call keeps on the stack.
  (func (export "suspend_with_many") (result i32)
    (call $suspend_with_many
      (i32.const 1) (i32.const 2) (i32.const 3) (i32.const 4) (i32.const 5)
      (i32.const 6) (i32.const 7) (i32.const 8) (i32.const 9) (i32.const 10)))

  ;; Passes more arguments than a call from compiled code into the runtime keeps on the stack.
  (func (export "suspend_with_wide") (result i32)
    (call $suspend_with_wide
      (i32.const 1) (i32.const 2) (i32.const 3) (i32.const 4) (i32.const 5) (i32.const 6)
      (i32.const 7) (i32.const 8) (i32.const 9) (i32.const 10) (i32.const 11) (i32.const 12)
      (i32.const 13) (i32.const 14) (i32.const 15) (i32.const 16) (i32.const 17) (i32.const 18)
      (i32.const 19) (i32.const 20) (i32.const 21) (i32.const 22) (i32.const 23) (i32.const 24)
      (i32.const 25) (i32.const 26) (i32.const 27) (i32.const 28) (i32.const 29) (i32.const 30)
      (i32.const 31) (i32.const 32) (i32.const 33)))

  ;; Stores `value` at `address`, suspends, and returns what is at `address` once it resumes.
  (func (export "remember") (param $address i32) (param $value i32) (result i32)
    (i32.store (local.get $address) (local.get $value))
    (drop (call $suspend (local.get $address)))
    (i32.load (local.get $address)))

  ;; Throws an exception and catches it, then suspends with what it carried.
  (func (export "throw_and_catch") (param i32) (result i32)
    (call $suspend
      (block $caught (result i32)
        (try_table (catch $error $caught)
          (throw $error (local.get 0)))
        (unreachable))))

  ;; Grows the memory by `pages`, then suspends with what growing it returned.
  (func (export "grow") (param $pages i32) (result i32)
    (call $suspend (memory.grow (local.get $pages))))

  ;; Grows the shared memory by `pages`, then suspends with what growing it returned.
  (func (export "grow_shared") (param $pages i32) (result i32)
    (call $suspend (memory.grow $shared (local.get $pages))))

  ;; Wakes one waiter on the word at `address` of the shared memory, then suspends with how many it woke.
  (func (export "notify") (param $address i32) (result i32)
    (call $suspend (memory.atomic.notify $shared (local.get $address) (i32.const 1))))

  ;; The three below call a function that suspends, which can run in another tier than they do.
  (func (export "call_once") (param i32) (result i32)
    (i32.add (call $once (local.get 0)) (i32.const 100)))

  (func (export "call_trap_after_resuming") (result i32)
    (call $trap_after_resuming))

  ;; Returns what an exception that `once` ends with carries, or what `once` returns.
  (func (export "catch_from_once") (param i32) (result i32)
    (block $caught (result i32)
      (try_table (result i32) (catch $error $caught)
        (call $once (local.get 0)))))

  ;; Takes more values than a call into compiled code keeps on the stack, and suspends.
  (func (export "wide")
    (param i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64)
    (param i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64)
    (param i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64 i64)
    (param i64 i64 i64 i64 i64 i64 i64 i64 i64 i64)
    (result i32)
    (call $suspend (i32.const 0)))

  ;; Calls `plain`, suspends, and then returns `value`, which its frame keeps until then.
  (func (export "keep") (param $value i64) (result i64)
    (drop (call $plain (i32.const 0)))
    (drop (call $suspend (i32.const 0)))
    (local.get $value))

  ;; Suspends, and then loads from past the end of the memory.
  (func (export "fault_after_resuming") (result i32)
    (drop (call $suspend (i32.const 0)))
    (i32.load (i32.const -4)))
)
