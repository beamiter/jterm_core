//! Run `cargo run --locked --release --example workflow_picker`.
//! Compare wall times and visible row order with the same Rust toolchain.
use jterm_core::workflows::{PickerPolicy, Workflow, WorkflowPicker};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    hint::black_box,
    time::Instant,
};

fn library(bytes: usize) -> Vec<Workflow> {
    (0..1024)
        .map(|i| {
            let rare = i % 64 == 0;
            let description = if rare {
                "Deploy service 备份"
            } else {
                "Compile frontend assets"
            };
            let suffix = if rare { " --zone" } else { "" };
            Workflow {
                name: format!("build-{i:04}"),
                description: description.into(),
                tags: vec!["ops".into(), format!("app-{}", i % 20)],
                command: format!("make {}{suffix}", "data".repeat(bytes / 4)),
                shell: None,
                args: Vec::new(),
                source_path: None,
            }
        })
        .collect()
}

fn measure(picker: &mut WorkflowPicker, bytes: usize, query: &str, undo: bool) {
    let mut samples = [0; 21];
    let mut expected = None;
    for round in 0..=samples.len() {
        // Move both result slots away from the timed query.
        picker.set_query("🟢");
        picker.set_query("");
        if undo {
            picker.set_query(query);
            picker.push_query_text("z");
        }
        let start = Instant::now();
        if undo {
            assert!(picker.backspace());
        } else {
            picker.set_query(black_box(query));
        }
        let elapsed = start.elapsed().as_nanos();
        let mut hash = DefaultHasher::new();
        let rows = picker.filtered();
        for entry in &rows {
            entry.name.hash(&mut hash);
        }
        let result = (rows.len(), hash.finish());
        if round == 0 {
            expected = Some(result);
        } else {
            assert_eq!(expected, Some(result));
            samples[round - 1] = elapsed;
        }
    }
    samples.sort_unstable();
    let (hits, order) = expected.unwrap();
    let median = samples[samples.len() / 2];
    println!("{bytes},{query},{undo},{hits},{median},{order:016x}");
}

fn main() {
    println!("padding_bytes,query,undo,visible,median_wall_ns,order_hash");
    for bytes in [0, 1024, 8192] {
        let mut picker = WorkflowPicker::new(library(bytes), PickerPolicy::new(15, bytes != 0));
        let queries: &[&str] = match bytes {
            0 => &["zz", "备份", "dply", "ops", "build", "a", "aa", "os"],
            1024 => &[
                "zone", "备份", "zzt", "DATA", "ops", "data", "a", "aa", "da", "at", "ad", "tt",
                "dd", "dt",
            ],
            _ => &["zone", "tools"],
        };
        for query in queries {
            measure(&mut picker, bytes, query, false);
        }
        if bytes == 1024 {
            measure(&mut picker, bytes, "ops", true);
        }
    }
}
