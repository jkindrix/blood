use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

fn number(s: &[u8]) -> i64 {
    if s.is_empty() || s.len() > 9 || s[0] == b'0' {
        return 0;
    }
    let mut n = 0;
    for &b in s {
        if !b.is_ascii_digit() {
            return 0;
        }
        n = n * 10 + i64::from(b - b'0');
    }
    n
}

fn sort_windows(values: &mut [i64; 1024], mut remaining: i64, mut state: i64) -> ExitCode {
    let (mut sum, mut weighted, mut p95) = (0, 0, 0);
    while remaining > 0 {
        let len = remaining.min(values.len() as i64);
        let mut before = 0;
        for i in 0..len {
            state = state * 48271 % 2147483647;
            values[i as usize] = state % 10000;
            before += values[i as usize];
        }
        let mut gap = len / 2;
        while gap > 0 {
            for i in gap..len {
                let key = values[i as usize];
                let mut j = i;
                while j >= gap && values[(j - gap) as usize] > key {
                    values[j as usize] = values[(j - gap) as usize];
                    j -= gap;
                }
                values[j as usize] = key;
            }
            gap /= 2;
        }
        let mut after = 0;
        for i in 0..len {
            if i > 0 && values[(i - 1) as usize] > values[i as usize] {
                return ExitCode::FAILURE;
            }
            after += values[i as usize];
            weighted += (i + 1) * values[i as usize];
        }
        if before != after {
            return ExitCode::FAILURE;
        }
        sum += after;
        p95 += values[((95 * len - 1) / 100) as usize];
        remaining -= len;
    }
    println!("{sum}");
    println!("{weighted}");
    println!("{p95}");
    ExitCode::SUCCESS
}

fn simulate(count: i64, mut state: i64) -> ExitCode {
    let (mut pending, mut served, mut admitted, mut drops, mut wait) = (0, 0, 0, 0_i64, 0);
    for _ in 0..count {
        state = state * 48271 % 2147483647;
        let gap = state % 16;
        let service = (state / 16) % 14 + 1;
        let drained = gap.min(pending);
        served += drained;
        pending -= drained;
        if pending + service > 64 {
            drops += 1;
        } else {
            wait += pending;
            pending += service;
            admitted += service;
        }
    }
    if admitted != served + pending || pending > 64 {
        return ExitCode::FAILURE;
    }
    println!("{drops}");
    println!("{wait}");
    println!("{pending}");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() == 4 {
        let count = number(args[2].as_bytes());
        let seed = number(args[3].as_bytes());
        if count > 0 && seed > 0 {
            if args[1] == "sort" {
                return sort_windows(&mut [0; 1024], count, seed);
            }
            if args[1] == "queue" {
                return simulate(count, seed);
            }
        }
    }
    eprintln!("usage: workload {{sort|queue}} count seed");
    ExitCode::from(2)
}
