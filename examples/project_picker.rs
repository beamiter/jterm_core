//! Replay Quick Open on a fixed set of NUL-separated UTF-8 paths.
//! git ls-tree -rz --name-only HEAD | cargo run --release --example project_picker -- md rs
use jterm_core::vim9::{Vim9ProjectFile, Vim9ProjectSnapshot};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    io::{self, Read},
    path::Path,
    sync::Arc,
    time::Instant,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut queries = std::env::args_os().skip(1).peekable();
    if queries.peek().is_none() {
        return Err("provide one or more Quick Open queries as arguments".into());
    }
    let mut input = String::new();
    const MAX_BYTES: usize = 16 * 1024 * 1024;
    io::stdin()
        .take(MAX_BYTES as u64 + 1)
        .read_to_string(&mut input)?;
    if input.len() > MAX_BYTES || !input.ends_with('\0') {
        return Err("expected a NUL-terminated path list of at most 16 MiB".into());
    }
    let mut files = Vec::new();
    for relative in input.split_terminator('\0') {
        if relative.is_empty() || files.len() == 20_000 {
            return Err("expected at most 20,000 nonempty paths".into());
        }
        files.push(Vim9ProjectFile {
            path: Path::new("/project").join(relative),
            relative: relative.to_owned(),
        });
    }
    let snapshot = Vim9ProjectSnapshot {
        files: Arc::new(files),
        ..Default::default()
    };
    println!("files\tquery\thits\torder_hash\tmedian_wall_ns");
    for query in queries {
        let query = query.into_string().map_err(|_| "expected a UTF-8 query")?;
        let run = || snapshot.matches(black_box(&query), 24);
        let expected = run();
        let mut hash = DefaultHasher::new();
        for row in &expected {
            row.relative.hash(&mut hash);
        }
        let mut samples = [0; 41];
        for sample in &mut samples {
            let start = Instant::now();
            let rows = run();
            *sample = start.elapsed().as_nanos();
            assert_eq!(rows, expected);
        }
        samples.sort_unstable();
        println!(
            "{}\t{query:?}\t{}\t{:016x}\t{}",
            snapshot.files.len(),
            expected.len(),
            hash.finish(),
            samples[samples.len() / 2]
        );
    }
    Ok(())
}
