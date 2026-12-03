#![no_main]
use fastproof_tm_import::{Format, ParseOptions, ParseLimits, parse};

libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let Some((&sel, rest)) = data.split_first() else {
        return;
    };
    let formats = Format::ALL;
    let format = formats[sel as usize % formats.len()];
    let opts = ParseOptions {
        limits: ParseLimits {
            max_bytes: 1024 * 1024,
            ..ParseLimits::default()
        },
        ..ParseOptions::default()
    };
    let mut n = 0usize;
    let _ = parse(format, rest, &opts, &mut |_item| {
        n += 1;
        n < 100_000
    });
});
