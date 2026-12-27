#![allow(dead_code)]
#[path = "base_history.rs"]
mod baseline;
mod command_history;
#[path = "base_review.rs"]
mod original_input;
mod review_input;
use command_history::{compacted_tail, read_recent_from, CommandHistoryRecord as Record};
use std::collections::HashSet;
use std::io::Cursor;

struct Generator(u64);
impl Generator {
    fn index(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 as usize % n
    }
}
fn append(src: &mut Vec<u8>, r: &mut Generator, case: usize, id: usize) {
    let words = [
        "A",
        "A",
        "B",
        "rg 'ab'",
        "a\u{301}",
        "a \\",
        "é",
        "\"",
        "shell status",
        " ls ",
        "🦊",
        "x",
        "foo",
        "α",
        "📁",
        "Ω",
    ];
    let mut command = words[r.index(words.len())].to_owned();
    if r.index(20) == 0 {
        command.push_str(&format!("{id}"));
    }
    let cwd = if r.index(3) == 0 {
        None
    } else {
        Some(format!("/project/{case}/{}", words[r.index(words.len())]))
    };
    let rec = Record {
        command,
        cwd,
        exit_code: (id % 8) as i32,
        end_time_ms: Some(id as u64),
    };
    let mut line = serde_json::to_string(&rec).unwrap();
    match r.index(24) {
        0 => line = serde_json::to_value(&rec).unwrap().to_string(),
        1 => {
            line = serde_json::to_string(&(&rec.command, &rec.cwd, rec.exit_code, rec.end_time_ms))
                .unwrap()
        }
        2 => {
            line.insert_str(1, "\"metadata\": [1,\"a\",true,null], ");
        }
        3 => {
            line.insert_str(1, "\"command\":\"Z\",");
        }
        4 => line = line.replace("A", "\\u0041"),
        5 => line = line.replace("command", "\\u0063ommand"),
        6 => line.push_str(" trailing"),
        7 => line.insert(0, ' '),
        8 => line.push('\r'),
        9 => line = line.replace(",\"", ", \""),
        10 => {
            let at = r.index(line.len());
            let mut b = line.into_bytes();
            b.truncate(at);
            src.extend_from_slice(&b);
            src.push(b'\n');
            return;
        }
        11 => line.clear(),
        12 => line = line.replace("exit_code", "state"),
        13 => line.push_str("        "),
        14 => {
            let at = r.index(line.len());
            let mut b = line.into_bytes();
            b[at] = 0xfe;
            src.extend_from_slice(&b);
            src.push(b'\n');
            return;
        }
        15 => line = line.replace("command\":", "command\" : "),
        16 => line = line.replace("end_time_ms", "age"),
        17 => {
            line.push_str(&" ".repeat(r.index(200)));
        }
        _ => {}
    }
    src.extend_from_slice(line.as_bytes());
    if r.index(22) != 0 {
        src.push(b'\n');
    }
}
fn reference(src: &[u8], limit: usize, maximum: usize) -> (Vec<Record>, Vec<u8>) {
    let mut records = vec![];
    let mut dedup = HashSet::new();
    let mut items = Vec::new();
    let mut start = 0;
    for line in src.split_inclusive(|&b| b == b'\n') {
        let offset = start;
        start += line.len();
        if line.len() > 1 << 20 || !line.ends_with(b"\n") {
            continue;
        }
        let Some(text) = std::str::from_utf8(line).ok() else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<Record>(text) else {
            continue;
        };
        if original_input::validate(&record.command).is_err() {
            continue;
        }
        if record.cwd.as_ref().is_some_and(|v| {
            v.len() > 16384
                || v.chars().any(char::is_control)
                || original_input::contains_visual_spoofing(v)
        }) {
            continue;
        }
        items.push((offset, line, record));
    }
    let mut compact = vec![];
    let mut stopped = false;
    for (i, (start, line, record)) in items.into_iter().rev().enumerate() {
        if i >= limit || compact.len() + line.len() > maximum {
            stopped = true;
        }
        if !stopped {
            compact.extend_from_slice(line);
        }
        if start >= src.len().saturating_sub(4 << 20)
            && records.len() < limit
            && dedup.insert(record.command.clone())
        {
            records.push(record);
        }
    }
    (records, compact)
}
fn main() {
    let mut samples = 0;
    let mut total = 0usize;
    for case in 0..8000 {
        let mut r = Generator((case as u64 + 1).wrapping_mul(0x9e3779b97f4a7c15));
        let mut src = Vec::new();
        for i in 0..1 + r.index(320) {
            append(&mut src, &mut r, case, i);
        }
        let limit = [0, 1, 2, 5, 8, 10, 12, 16, 150, 2000, usize::MAX][r.index(11)];
        let maximum = [0, 1, 40, 120, 2048, 8192, 1 << 20, 32 << 20][r.index(8)];
        if case % 64 == 0 {
            let extra = [
                16383,
                16384,
                16385,
                (1 << 20) - 1,
                1 << 20,
                (1 << 20) + 1,
                (4 << 20) - 1,
                4 << 20,
                (4 << 20) + 1,
            ][r.index(9)];
            let ch = if r.index(2) == 0 { b' ' } else { b'a' };
            src.resize(src.len() + extra, ch);
            src.push(b'\n');
        }
        let (records, compacted) = reference(&src, limit, maximum);
        let current = read_recent_from(&mut Cursor::new(&src), src.len() as u64, limit).unwrap();
        let old =
            baseline::read_recent_from(&mut Cursor::new(&src), src.len() as u64, limit).unwrap();
        assert!(
            current == records,
            "reference {case} {limit} {} {}",
            records.len(),
            current.len()
        );
        assert!(
            serde_json::to_vec(&current).unwrap() == serde_json::to_vec(&old).unwrap(),
            "old {case}"
        );
        let reduced =
            compacted_tail(&mut Cursor::new(&src), src.len() as u64, limit, maximum).unwrap();
        assert!(compacted == reduced, "compaction {case}");
        samples += 1;
        total += src.len();
        if samples % 500 == 0 {
            println!("{samples} {total}");
        }
    }
    println!("PASS {samples} {total}");
}
