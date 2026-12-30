//! Opt-in CPU measurements. Keep machine-dependent timings out of assertions.
//! Run with the release profile and a single test thread.

use super::{EditorEvent, Vim9ProjectFile, Vim9ProjectSnapshot, Vim9RenderFrame};
use serde_json::Value;
use std::hint::black_box;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

const ROUNDS: usize = 7;

fn cpu_time() -> Duration {
    let mut stamp = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: stamp is valid writable storage for this synchronous clock read.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut stamp) };
    assert_eq!(status, 0);
    Duration::new(stamp.tv_sec as u64, stamp.tv_nsec as u32)
}

fn cpu_us<T>(iterations: usize, mut operation: impl FnMut() -> T) -> f64 {
    let start = cpu_time();
    for _ in 0..iterations {
        black_box(operation());
    }
    (cpu_time() - start).as_secs_f64() * 1_000_000.0 / iterations as f64
}

fn median(mut samples: [f64; ROUNDS]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[ROUNDS / 2]
}

fn replay(bytes: &[u8], previous: Option<&Vim9RenderFrame>, typed: bool) -> Vim9RenderFrame {
    let event = if typed {
        EditorEvent::decode(bytes).unwrap()
    } else {
        EditorEvent::from(serde_json::from_slice::<Value>(bytes).unwrap())
    };
    match event {
        EditorEvent::Render(Ok(frame)) if frame.valid() => frame,
        EditorEvent::RenderDelta {
            delta: Some(delta), ..
        } => delta.apply(previous.unwrap()).unwrap(),
        _ => panic!("expected a valid paint sample"),
    }
}

#[test]
#[ignore = "requires Vim 9, Python 3, a PTY and loopback sockets"]
fn real_vim9_wire_decode() {
    let output = Command::new("python3")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "runtime/vim9/benchmark_serialization.py",
            "--decoder-frames",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut previous = None;
    let samples: Vec<_> = output
        .stdout
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    assert_eq!(samples.len(), 6);
    for (index, bytes) in samples.into_iter().enumerate() {
        let decode = |typed| replay(bytes, previous.as_ref(), typed);
        let frame = decode(true);
        assert_eq!(frame, decode(false));
        assert_eq!(frame.windows.len(), 1 + index / 3);
        let mut times = [[0.0; 2]; ROUNDS];
        for (round, pair) in times.iter_mut().enumerate() {
            for step in 0..2 {
                let method = (round + step) % 2;
                pair[method] = cpu_us(16, || decode(method == 1));
            }
        }
        println!(
            "windows={} sample={} bytes={} value_cpu_us={:.2} typed_cpu_us={:.2}",
            frame.windows.len(),
            ["keyframe", "cursor", "two_rows"][index % 3],
            bytes.len(),
            median(times.map(|pair| pair[0])),
            median(times.map(|pair| pair[1])),
        );
        previous = Some(frame);
    }
}

fn large_project_files(directory: impl Fn(usize) -> String) -> Vec<Vim9ProjectFile> {
    (0..20_000)
        .map(|index| {
            let filename = match index % 10 {
                0 => "src/main.rs".to_owned(),
                1 => "src/commands/mod.rs".to_owned(),
                2 => "文档/数据表.md".to_owned(),
                3 => format!("tests/commands/test_{index}.py"),
                _ => format!("src/runtime/worker_{index}.rs"),
            };
            let relative = format!("{}/{filename}", directory(index));
            Vim9ProjectFile {
                path: Path::new("/project").join(&relative),
                relative,
            }
        })
        .collect()
}

#[test]
#[ignore = "20,000-file Quick Open CPU measurement with distinct prefixes"]
fn distinct_prefix_project_picker() {
    // Put the entire index inside the scoring window for both "worke"
    // and "worker" so that adjacent paths cannot reuse its bound.
    let files = large_project_files(|index| format!("workspace_{index:05}/module"));
    measure_picker(
        files,
        &[
            "worke",
            "worker",
            "WoRkEr",
            "worker_19999",
            "workspace/mod",
            "worker_99999",
            "worker_19999.rs",
            "workspace_00004/",
            "workspace_0000x",
            "module/worker_",
            "workspace_0000400",
            "wk",
            "wK",
            "ww",
            "rs",
            ".rs",
            ".RS",
            ".rS",
            ".md",
            ".MD",
            ".py",
            "w1",
        ],
    );
}

#[test]
#[ignore = "20,000-file in-memory Quick Open CPU measurement"]
fn large_project_picker() {
    let files = large_project_files(|index| format!("workspace/module_{index:05}"));
    measure_picker(
        files,
        &[
            "a",
            "rs",
            "RS",
            ".rs",
            ".RS",
            ".rS",
            "md",
            ".md",
            ".MD",
            ".py",
            "ww",
            "main.rs",
            "commands",
            "src/cmd",
            "module",
            "runtime",
            "数据",
            "no-hit",
            "worker",
            "workspace/mod",
            "world",
            "worker_19999",
            "wk",
            "wkr",
            "worke",
            "WoRkEr",
            "sss",
            "workspace",
            "数据表",
            "数据表.md",
            "文档/数表",
        ],
    );
}

fn multilingual_files(directory: impl Fn(usize) -> String) -> Vec<Vim9ProjectFile> {
    (0..20_000)
        .map(|index| {
            let filename = match index % 5 {
                0 => "数据导出/数据报表.rs",
                1 => "用户管理/导出数据表.md",
                2 => "数据处理/导入数据表.rs",
                3 => "工具/数据转换器.rs",
                _ => "文档/数据导出说明.md",
            };
            let relative = format!("{}/{filename}", directory(index));
            Vim9ProjectFile {
                path: Path::new("/project").join(&relative),
                relative,
            }
        })
        .collect()
}

#[test]
#[ignore = "20,000-file Quick Open CPU measurement with distinct UTF-8 suffixes"]
fn distinct_suffix_project_picker() {
    // Put the file index after the first possible match. Each suffix
    // starting at 数 now differs even for otherwise identical filenames.
    let files = multilingual_files(|index| format!("工作区/模块/数{index:05}"));
    measure_picker(
        files,
        &[
            "数据表",
            "数表r",
            "数据数据",
            "数出报表",
            "数据Z表",
            "数不知道表",
            "数据工",
        ],
    );
}

#[test]
#[ignore = "20,000-file Quick Open CPU measurement with varying Unicode predecessors"]
fn repeated_suffix_project_picker() {
    for count in [1, 2, 3, 4, 5, 8, 12, 32] {
        let files = (0..20_000)
            .map(|index| {
                let before = char::from_u32(0x4e00 + index % count).unwrap();
                let relative = format!("项目/代码_{index:05}/清单A/{before}文.rs");
                Vim9ProjectFile {
                    path: Path::new("/project").join(&relative),
                    relative,
                }
            })
            .collect();
        println!("predecessors={count}");
        measure_picker(files, &["文.RS", "文r"]);
    }
}

#[test]
#[ignore = "20,000-file Quick Open CPU measurement with varying basename reuse"]
fn varying_basename_project_picker() {
    for count in [1, 8, 32, 20_000] {
        let files = (0..20_000)
            .map(|index| {
                let relative = format!(
                    "工作区/模块_{index:05}/资料/数据_{:05}_报表.rs",
                    index % count
                );
                Vim9ProjectFile {
                    path: Path::new("/project").join(&relative),
                    relative,
                }
            })
            .collect();
        println!("basenames={count}");
        measure_picker(files, &["数据表", "模块_", "表.RS", "数据工", "rs"]);
    }
}

#[test]
#[ignore = "20,000-file multilingual Quick Open CPU measurement"]
fn multilingual_project_picker() {
    let files = multilingual_files(|index| format!("工作区/模块_{index:05}"));
    measure_picker(
        files,
        &[
            "数据",
            "数据表",
            "数表r",
            "数据数据",
            "导出数表",
            "工作区",
            "表.RS",
            ".RS",
            ".MD",
            "工作区模块数表",
            "数出报表",
            "数据Z表",
            "工作层数表",
            "数不知道表",
            "数据工",
            "数户",
            "工作区数表",
            "模块_",
            "模块_002",
            "工作区/模块",
            "文",
            "表",
            "据",
            "模",
            "一",
            "😃",
            "rs",
            "no-hit",
        ],
    );
}

fn measure_picker(files: Vec<Vim9ProjectFile>, queries: &[&str]) {
    let snapshot = Vim9ProjectSnapshot {
        files: Arc::new(files),
        ..Default::default()
    };
    for &query in queries {
        let rank = || snapshot.matches(black_box(query), 24);
        let expected = rank();
        let expected_len = match query {
            "no-hit" | "数据Z表" | "工作层数表" | "数不知道表" | "数据工" | "数户" | "一"
            | "😃" => 0,
            "worker_99999" | "workspace_0000x" | "workspace_0000400" => 0,
            "worker_19999" | "worker_19999.rs" | "workspace_00004/" => 1,
            _ => 24,
        };
        assert_eq!(expected.len(), expected_len, "{query}");
        let samples = std::array::from_fn(|_| cpu_us(4, rank));
        assert_eq!(expected, rank());
        println!("query={query} picker_cpu_us={:.2}", median(samples));
    }
}
