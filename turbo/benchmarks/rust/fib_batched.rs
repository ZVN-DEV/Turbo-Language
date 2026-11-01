// v8: identical recursive work and result-dependent round inputs to Turbo.
fn fib(n: i64) -> i64 {
    if n <= 1 { n } else { fib(n - 1) + fib(n - 2) }
}

fn parameter(name: &str, fallback: i64) -> i64 {
    std::env::var(name).ok().filter(|value| !value.is_empty())
        .map(|value| value.parse().unwrap()).unwrap_or(fallback)
}

fn main() {
    let size = parameter("TURBO_BENCH_SIZE", 40);
    let rounds = parameter("TURBO_BENCH_STEPS", 16);
    assert!((2..=40).contains(&size));
    assert!((1..=64).contains(&rounds));
    let mut checksum = 0_i64;
    for step in 0..rounds {
        let n = size - 2 + (checksum + step) % 3;
        checksum = (checksum * 65599 + fib(n)) % 1_000_000_007;
    }
    println!("{checksum}\n{rounds}\n{size}");
}
