//! How long the real list takes to read, how much memory it needs, and a million searches:
//! `cargo run --release -p resellermail-countries --example measure -- DIRECTORY`

#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::{hint::black_box, net::IpAddr, path::Path, time::Instant};

use resellermail_countries::Countries;

/// In kB, as the kernel counts it.
fn memory(name: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|line| line.starts_with(name)).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

fn main() {
    let directory = std::env::args().nth(1).unwrap();
    let before = memory("VmRSS");
    let start = Instant::now();
    let countries = Countries::open(Path::new(&directory)).unwrap();
    println!("read in {:?}", start.elapsed());
    println!(
        "memory {} kB, at most {} kB",
        memory("VmRSS") - before,
        memory("VmHWM") - before
    );
    // Spread over all addresses by a multiplication, the same in each run.
    let addresses: Vec<IpAddr> = (0..1_000_000_u32)
        .map(|n| {
            let mixed = n.wrapping_mul(2_654_435_761);
            if n % 2 == 0 {
                IpAddr::from(mixed.to_be_bytes())
            } else {
                IpAddr::from(((0x2000_u128 << 112) | (u128::from(mixed) << 93)).to_be_bytes())
            }
        })
        .collect();
    let start = Instant::now();
    let found = addresses
        .iter()
        .filter(|a| black_box(countries.of(**a)).is_some())
        .count();
    println!(
        "1000000 searches in {:?}, {found} with a country",
        start.elapsed()
    );
}
