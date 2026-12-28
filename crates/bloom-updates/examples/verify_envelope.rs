//! Checks an envelope that `scripts/generate-update-manifest.py` wrote. The script's own test runs
//! this as its verifier: `verify_envelope --verify-update-envelope <file> <key id> <key as hex>`.

use std::process::ExitCode;

use bloom_updates::{TrustedKey, verify};

fn main() -> ExitCode {
    let mut arguments: Vec<String> = std::env::args().skip(1).collect();
    if arguments.first().is_some_and(|first| first == "--verify-update-envelope") { arguments.remove(0); }
    let [file, id, hex] = <[String; 3]>::try_from(arguments).expect("a file, a key id and a hex key");
    let byte = |index: usize| u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).expect("hex");
    let keys = [TrustedKey { id: id.leak(), key: std::array::from_fn(byte) }];
    match verify(&std::fs::read(file).expect("a readable file"), &keys) {
        Ok(_) => ExitCode::SUCCESS,
        Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
    }
}
