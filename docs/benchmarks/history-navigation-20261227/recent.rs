#![allow(dead_code)]
mod command_history;
mod operation_clock;
mod review_input;
use command_history::{read_recent_from, CommandHistoryRecord as Record};
use operation_clock::OperationClock;
use std::hint::black_box;
use std::io::Cursor;

fn dataset(name: &str) -> Vec<u8> {
    let mut src = Vec::new();
    let (limit, span) = match name {
        "escaped_unique" | "escaped_one" | "tiny_quotes" | "short_utf8" | "long"
        | "escaped_utf8" | "long_repeat" => (2600, 2600),
        "short" => (150, 100),
        "unique" => (2600, 2600),
        "natural" => (18000, 2300),
        "repeat" => (52000, 10),
        "quoted" => (45000, 17),
        "utf8" => (48000, 25),
        "tiny" => (50000, 37),
        "common" => (20000, 2100),
        "paths" => (4500, 1600),
        "invalid" => (20000, 1100),
        "mixed" => (16000, 2500),
        _ => unreachable!(),
    };
    for i in 0..limit {
        let id = i % span;
        let command = match name {
            "escaped_unique" => format!("echo \"{id} '{}'\"", "quote=\\\"value\\\" ".repeat(20)),
            "escaped_one" => format!(
                "echo \"{} '{}'\"",
                if i == 2599 { 2598 } else { i },
                "quote=\\\"value\\\" ".repeat(20)
            ),
            "tiny_quotes" => format!("echo \"{id}\""),
            "short_utf8" => format!("测试_{id}"),
            "long" => format!("echo {id} {}", "abcdefghijklmnopqrstuvwxyz ".repeat(50)),
            "long_repeat" => format!(
                "echo {} {}",
                id % 80,
                "abcdefghijklmnopqrstuvwxyz ".repeat(50)
            ),
            "escaped_utf8" => format!("echo 中英切换 '{id}' \"Unicode 示例\""),
            "tiny" => format!("cmd {id}"),
            "natural" => {
                if id % 5 == 1 {
                    format!("cargo test --lib -- test_{i}")
                } else {
                    [
                        "ls",
                        "pwd",
                        "cargo test",
                        "rg sample src",
                        "cargo check",
                        "git status",
                        "git diff",
                        "cd src",
                        "cat Cargo.toml",
                    ][i % 9]
                        .to_owned()
                }
            }
            "utf8" => format!("echo 部署示例_{id} 一段汉字和🙂"),
            "quoted" => format!("echo \"JSON \\\"hello\\\" {id}\""),
            "common" => format!("rg source_{id}"),
            "mixed" if i % 7 == 0 => format!("printf '%s' \"item {id}\""),
            _ => format!("cargo test --lib -- suite_{id}"),
        };
        let cwd = match name {
            "tiny" => None,
            "paths" => Some(format!("/projects/{}", "data/".repeat(220))),
            _ => Some("/projects/workspace/sample/src".into()),
        };
        let r = Record {
            command,
            cwd,
            exit_code: (i % 4) as i32,
            end_time_ms: Some(1798000000000 + i as u64),
        };
        if name == "invalid" && i % 5 == 0 {
            src.extend_from_slice(b"{\"command\":\"unfinished entry\",\"cwd\":{},\n");
            continue;
        }
        if name == "mixed" && i % 3 == 0 {
            let v = serde_json::to_value(&r).unwrap();
            serde_json::to_writer(&mut src, &v).unwrap();
        } else {
            serde_json::to_writer(&mut src, &r).unwrap();
        }
        src.push(b'\n');
    }
    src
}
fn recent(src: &[u8], n: usize) -> Vec<Record> {
    read_recent_from(&mut Cursor::new(src), src.len() as u64, n).unwrap()
}
fn checksum(text: &[u8]) -> u64 {
    text.iter().fold(0u64, |acc, &byte| {
        acc.wrapping_mul(31).wrapping_add(byte as u64)
    })
}
fn main() {
    println!("case,bytes,limit,rows,signature,reps,wall,cpu");
    for name in [
        "short",
        "unique",
        "natural",
        "repeat",
        "quoted",
        "utf8",
        "tiny",
        "common",
        "paths",
        "invalid",
        "mixed",
        "escaped_unique",
        "escaped_one",
        "tiny_quotes",
        "short_utf8",
        "long",
        "long_repeat",
        "escaped_utf8",
    ] {
        let src = dataset(name);
        for n in [5, 100, 2000] {
            let expected = recent(&src, n);
            let hash = checksum(&serde_json::to_vec(&expected).unwrap());
            let reps = if n == 5 {
                400
            } else if expected.len() == n && n == 100 {
                20
            } else if name == "short" {
                20
            } else {
                2
            };
            let clk = OperationClock::start();
            for _ in 0..reps {
                black_box(recent(black_box(&src), n));
            }
            let (wall, cpu) = clk.finish();
            println!(
                "{name},{},{n},{},{hash},{reps},{wall},{cpu}",
                src.len(),
                expected.len()
            );
        }
    }
}
