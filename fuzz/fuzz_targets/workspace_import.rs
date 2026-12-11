#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| eviq::fuzz_workspace_import(input));
