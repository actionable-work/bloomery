{
  pkgs,
  runner,
}: let
  # Deliberately stop at compilation. Exercise the planner on invalid and
  # crate-only syntax without paying for a compiler per diagnostic.
  compiler = pkgs.writeShellScript "record-target" ''
    echo "$2" >> actual
    exit 1
  '';
in
  pkgs.runCommand "single-fallbacks" {
    passthru.bloomery = ["NIXLIB-GRAPH-DERIVATIONS-073" "NIXLIB-GRAPH-DERIVATIONS-081" "NIXLIB-GRAPH-DERIVATIONS-082" "NIXLIB-GRAPH-DERIVATIONS-083" "NIXLIB-GRAPH-DERIVATIONS-087"];
  } ''
    mkdir -p tests/{common,leaf,nested}
    echo '#[test] fn inner() {}' > tests/common/mod.rs
    echo 'mod child;' > tests/leaf.rs
    touch tests/leaf/child.rs
    echo 'mod child;' > tests/nested/mod.rs
    echo 'fn x() { crate :: elsewhere(); }' > tests/nested/child.rs
    function target() {
      echo "$2" > "tests/$1.rs"
      echo "Own test program for tests/$1.rs: $3" >> expected
      echo "tests/$1.rs" >> files
    }
    target test " " "invalid module name"
    target syntax 'fn (' 'cannot parse source'
    target attr '#![allow(unused)]' 'inner attribute'
    target entry 'fn main() {}' 'defines main'
    target macros 'macro_rules! sample { () => {} }' 'defines a root macro'
    target export '#[macro_export] macro_rules! m { () => {} }' 'uses macro_export'
    target alloc1 '#[global_allocator] static A: T = T;' 'uses global_allocator'
    target symbol '#[unsafe(no_mangle)] fn f() {}' 'uses no_mangle'
    target rename '#[unsafe(export_name="x")] fn f() {}' 'uses export_name'
    target external 'extern crate std;' 'uses extern crate'
    target env1 'const X: &str = env!("CARGO_CRATE_NAME");' 'uses CARGO_CRATE_NAME'
    target file1 'const X: &str = file!();' 'uses file! or include!'
    target inc 'include!("other");' 'uses file! or include!'
    target exe 'fn f() { std::env::current_exe(); }' 'uses current_exe'
    mkdir tests/shared
    echo 'pub fn f() { super::config::f(); }' > tests/shared/mod.rs
    target escape 'mod shared; mod config { pub fn f() {} }' 'uses crate:: outside shared helpers'
    target alias 'use crate as root;' 'aliases crate root'
    target group_alias 'use {std::io, {crate as root}};' 'aliases crate root'
    target self_alias 'extern crate self as root;' 'uses extern crate'
    target argv 'use std::env::args as argv;' 'uses process arguments'
    target os 'use std::env as e; fn f() { e::args_os(); }' 'uses process arguments'
    target executable 'use std::env::{current_exe as me};' 'uses current_exe'
    mkdir tests/{environment,glob,inner,registry_api}
    echo 'pub use std::env;' > tests/environment/mod.rs
    echo 'pub use std::env::*;' > tests/glob/mod.rs
    echo 'use std::env; pub mod n { use super::*; pub fn f() { env::args(); } }' > tests/inner/mod.rs
    echo 'pub use inventory;' > tests/registry_api/mod.rs
    target qualified 'mod environment; fn f() { environment::env::args(); }' 'uses process arguments'
    target imported_env 'mod environment; use environment::env; fn f() { env::args_os(); }' 'uses process arguments'
    target imported_all 'mod environment; use environment::*; fn f() { env::current_exe(); }' 'uses current_exe'
    target globbed 'mod glob; use glob::*; fn f() { args(); }' 'uses process arguments'
    echo 'pub fn limit() -> u32 { macro_rules! p { ($a:tt $b:tt) => { $a::$b::LIMIT } } p!(super config) }' > tests/parent_path.rs
    target shadow_fn 'fn args() -> u8 { 0 } fn me() -> String { use std::env::*; args().next().unwrap() }' 'uses process arguments'
    target shadow_param 'fn me(args: &[u8]) { { use std::env::*; args().next() } }' 'uses process arguments'
    target shadow_helper 'mod glob; fn args() {} fn me() { use glob::*; args(); }' 'uses process arguments'
    target shadow_macro 'fn args() {} fn me() { id!({ use std::env::*; args() }); }' 'uses process arguments'
    target parent_macro 'mod parent_path; mod config { pub const LIMIT: u32 = 99; }' 'passes crate root to macro'
    target inherited 'mod inner; fn f() { inner::n::f(); }' 'uses process arguments'
    target registered 'mod registry_api; registry_api::inventory::submit!();' 'uses startup or registration code'
    target reexport 'mod registry_api;' 'uses startup or registration code'
    target procfs 'const P: &str = "/proc/self/exe";' 'uses process executable'
    target section '#[unsafe(link_section=".init_array")] static S: u8 = 1;' 'uses startup or registration code'
    target used1 '#[used] static S: u8 = 1;' 'uses startup or registration code'
    target startup '#[ctor::ctor] fn init() {}' 'uses startup or registration code'
    target teardown '#[dtor] fn finish() {}' 'uses startup or registration code'
    target registry 'use inventory as i; i::submit!{X}' 'uses startup or registration code'
    target slice '#[linkme::distributed_slice(S)] static X: u8 = 1;' 'uses startup or registration code'
    target module1 'const P: &str = module_path!();' 'uses module_path!'
    target mac '#[macro_use] mod helper;' 'uses macro_use'
    target path1 '#[path="other"] mod m;' 'attributed helper declaration'
    ln -s leaf.rs tests/link.rs
    target link1 '#[path="link.rs"] mod m;' 'unstable helper path'
    target missing 'mod absent;' 'missing or ambiguous helper'
    target nested1 'mod wrapper { mod other; }' 'nested external module'
    target imported 'mod common;' 'shared helper contains tests'
    target parent 'mod nested;' 'uses crate:: outside shared helpers'
    target grouped 'use crate::{abc};' 'uses crate::'
    target changed 'mod leaf;' 'moving helper changes child resolution'
    target helper '#![allow(unused)]' 'inner attribute'
    target collision 'mod helper;' 'helper name collision'
    mkdir tests/deep
    dir=tests/deep
    for i in {1..65}; do
      echo "mod sub;" > "$dir/mod.rs"
      dir=$dir/sub
      mkdir "$dir"
    done
    touch "$dir/mod.rs"
    target depth "mod deep;" "helper nesting too deep"
    echo 'tests/unreadable.rs' >> files
    echo 'Own test program for tests/unreadable.rs: cannot read source' >> expected
    if RUSTC=${compiler} ${runner} 30 serial --single-program $(cat files) -- > log; then exit 1; fi
    grep '^Own test program' log > reasons
    diff -u expected reasons
    diff -u <(sort files) <(sort actual)
    touch "$out"
  ''
