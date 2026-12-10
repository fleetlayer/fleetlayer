#![no_main]

libfuzzer_sys::fuzz_target!(|bytes: &[u8]| fleetlayer_plane::attestation::fuzz::key_description(bytes));
