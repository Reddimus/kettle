#![no_main]
//! `alacritty_terminal::grid::cold::fuzzing::decode`: see its documentation
//! for what it checks.

libfuzzer_sys::fuzz_target!(|data: &[u8]| alacritty_terminal::grid::cold::fuzzing::decode(data));
