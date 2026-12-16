;; A WebAssembly plugin for Phorge, in WebAssembly text format (Phorge
;; also loads compiled .wasm files, e.g. built from Rust or AssemblyScript).
;; See crates/phorge-app/src/wasm.rs for the ABI.
(module
  (import "phorge" "log" (func $log (param i32 i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 4096))
  (global $count (mut i32) (i32.const 0))

  ;; ev_render
  (data (i32.const 0) "render:counter")
  ;; ev_inc
  (data (i32.const 16) "click:counter:inc")
  ;; ev_reset
  (data (i32.const 48) "click:counter:reset")
  ;; ev_todo
  (data (i32.const 80) "command:todo")
  ;; ev_hello
  (data (i32.const 96) "command:hello")
  ;; log_reset
  (data (i32.const 112) "counter reset")
  ;; ans_todo
  (data (i32.const 128) "{\"replace_selection\":\"// TODO: \"}")
  ;; ans_hello
  (data (i32.const 176) "{\"notify\":\"Hello from WebAssembly\"}")
  ;; r_pre
  (data (i32.const 224) "{\"items\":[{\"type\":\"heading\",\"text\":\"WebAssembly counter\"},{\"type\":\"text\",\"text\":\"Clicked ")
  ;; r_post
  (data (i32.const 320) " times\"},{\"type\":\"button\",\"label\":\"+1\",\"action\":\"inc\"},{\"type\":\"button\",\"label\":\"Reset\",\"action\":\"reset\"},{\"type\":\"separator\"},{\"type\":\"code\",\"text\":\"State lives in the module; edit plugin.wat to change it.\"}]}")

  ;; Phorge allocates once per call: reset the bump allocator each time.
  (func (export "alloc") (param $len i32) (result i32)
    (local $p i32)
    (global.set $heap (i32.const 4096))
    (local.set $p (global.get $heap))
    (global.set $heap (i32.add (global.get $heap) (local.get $len)))
    (local.get $p))

  (func $eq (param $a i32) (param $al i32) (param $b i32) (param $bl i32) (result i32)
    (local $i i32)
    (if (i32.ne (local.get $al) (local.get $bl)) (then (return (i32.const 0))))
    (block $done
      (loop $next
        (br_if $done (i32.ge_u (local.get $i) (local.get $al)))
        (if (i32.ne (i32.load8_u (i32.add (local.get $a) (local.get $i)))
                    (i32.load8_u (i32.add (local.get $b) (local.get $i))))
          (then (return (i32.const 0))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $next)))
    (i32.const 1))

  ;; Copies bytes; returns the end of the copy.
  (func $copy (param $dst i32) (param $src i32) (param $len i32) (result i32)
    (local $i i32)
    (block $done
      (loop $next
        (br_if $done (i32.ge_u (local.get $i) (local.get $len)))
        (i32.store8 (i32.add (local.get $dst) (local.get $i))
                    (i32.load8_u (i32.add (local.get $src) (local.get $i))))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $next)))
    (i32.add (local.get $dst) (local.get $len)))

  ;; Writes n in decimal; returns the end.
  (func $num (param $dst i32) (param $n i32) (result i32)
    (local $p i32)
    ;; digits go backwards into a scratch area at 3072..3088
    (local.set $p (i32.const 3088))
    (loop $digit
      (local.set $p (i32.sub (local.get $p) (i32.const 1)))
      (i32.store8 (local.get $p) (i32.add (i32.const 48) (i32.rem_u (local.get $n) (i32.const 10))))
      (local.set $n (i32.div_u (local.get $n) (i32.const 10)))
      (br_if $digit (i32.ne (local.get $n) (i32.const 0))))
    (call $copy (local.get $dst) (local.get $p) (i32.sub (i32.const 3088) (local.get $p))))

  (func $pack (param $ptr i32) (param $len i32) (result i64)
    (i64.or (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
            (i64.extend_i32_u (local.get $len))))

  (func (export "call") (param $ev i32) (param $evl i32) (param $in i32) (param $inl i32) (result i64)
    (local $out i32) (local $p i32)
    (if (call $eq (local.get $ev) (local.get $evl) (i32.const 0) (i32.const 14))
      (then
        (local.set $out (global.get $heap))
        (local.set $p (call $copy (local.get $out) (i32.const 224) (i32.const 89)))
        (local.set $p (call $num (local.get $p) (global.get $count)))
        (local.set $p (call $copy (local.get $p) (i32.const 320) (i32.const 210)))
        (global.set $heap (local.get $p))
        (return (call $pack (local.get $out) (i32.sub (local.get $p) (local.get $out))))))
    (if (call $eq (local.get $ev) (local.get $evl) (i32.const 16) (i32.const 17))
      (then
        (global.set $count (i32.add (global.get $count) (i32.const 1)))
        (return (i64.const 0))))
    (if (call $eq (local.get $ev) (local.get $evl) (i32.const 48) (i32.const 19))
      (then
        (global.set $count (i32.const 0))
        (call $log (i32.const 112) (i32.const 13))
        (return (i64.const 0))))
    (if (call $eq (local.get $ev) (local.get $evl) (i32.const 80) (i32.const 12))
      (then (return (call $pack (i32.const 128) (i32.const 33)))))
    (if (call $eq (local.get $ev) (local.get $evl) (i32.const 96) (i32.const 13))
      (then (return (call $pack (i32.const 176) (i32.const 35)))))
    (i64.const 0))
)
