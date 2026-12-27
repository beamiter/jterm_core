//! Compare exact filtering for sparse and dense matches with and without context.
use jterm_core::screen_replay::filter_archived_output;
use jterm_engine::archived_text::{ArchiveLink, ArchivedText};
use std::{fmt::Write, hint::black_box, time::Instant};

fn main() {
    let mut doc = ArchivedText::default();
    for n in 0..2048 {
        let token = if n % 509 == 0 { "目标" } else { "stdout" };
        writeln!(doc.text, "row={n:05} level=INFO {token} label=ok {n:06}").unwrap();
    }
    println!("query,context,output_bytes,median_wall_ns");
    for (query, context) in [
        ("目标", 0),
        ("目标", 3),
        ("INFO", 0),
        ("INFO", 3),
        ("01", 2),
        ("x", 1),
    ] {
        let run = || {
            filter_archived_output(
                black_box(&doc),
                black_box(query),
                false,
                true,
                false,
                context,
            )
            .unwrap()
        };
        let bytes = run().as_ref().unwrap_or(&doc).text.len();
        let mut samples = [0; 7];
        for sample in &mut samples {
            let start = Instant::now();
            for _ in 0..40 {
                black_box(run());
            }
            *sample = start.elapsed().as_nanos() / 40;
        }
        samples.sort_unstable();
        println!("{query},{context},{bytes},{}", samples[3]);
    }

    // A single large OSC 8 target can span many disjoint matching lines.
    let text = "keep\nother\n".repeat(1700);
    let annotated = ArchivedText {
        links: vec![ArchiveLink {
            bytes: 0..text.len(),
            target: format!("https://example.org/{}", "x".repeat(2028)),
        }],
        file_reference_blockers: std::iter::once(0..text.len()).collect(),
        text,
        ..Default::default()
    };
    let filtered = filter_archived_output(&annotated, "keep", false, true, false, 0)
        .unwrap()
        .unwrap();
    let target_bytes: usize = filtered.links.iter().map(|link| link.target.len()).sum();
    eprintln!(
        "{} links, {target_bytes} target bytes, {} blockers",
        filtered.links.len(),
        filtered.file_reference_blockers.len()
    );
}
