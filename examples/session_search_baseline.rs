//! Repeat cached searches on a synthetic catalog. No discovery or user files.
//! Run the same example in both checkouts and compare the full --verify output
//! before comparing timings. The timer excludes catalog creation and indexing.
use jterm_core::agent_sessions::{
    AgentSession, SessionCatalog, SessionProvider, SessionQuery, SessionSearchIndex, SessionStatus,
};
use std::{hint::black_box, time::Instant};

fn catalog() -> SessionCatalog {
    let sessions = (0..2048)
        .map(|i| AgentSession {
            id: format!("session-{i:04}"),
            provider: if i % 4 == 0 {
                SessionProvider::Claude
            } else {
                SessionProvider::Codex
            },
            title: format!("Repair renderer {i}"),
            cwd: format!("/work/project-{}/src", i % 16).into(),
            updated_at_ms: i,
            status: SessionStatus::Idle,
            preview: format!(
                "{} 项目修复 日志-{} e\u{301} 🚀",
                "context ".repeat(200),
                i % 7
            ),
            branch: (i % 2 == 0).then(|| "topic".to_owned()),
            source: "/public/fixture.jsonl".into(),
            archived: false,
        })
        .collect();
    SessionCatalog {
        sessions,
        ..Default::default()
    }
}

#[cfg(target_os = "linux")]
fn cpu_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the kernel writes a timespec into a valid local pointer.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) },
        0
    );
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

#[cfg(not(target_os = "linux"))]
fn cpu_ns() -> u64 {
    // Only wall time is reported on other platforms.
    0
}

fn main() {
    let verify = std::env::args().nth(1).as_deref() == Some("--verify");
    let index = SessionSearchIndex::new(&catalog());
    let cases = [
        ("empty", ""),
        ("title", "renderer"),
        ("id", "session-0345"),
        ("preview", "项目修复"),
        ("absent", "unmatched"),
        ("compound", "renderer project-3"),
        ("filter-last", "日志-2 provider:claude"),
        ("filter-first", "provider:claude 日志-2"),
        ("negative", "项目修复 -日志-2"),
        ("unicode", "e\u{301} 🚀"),
    ];
    if !verify {
        println!("case,sample,rows,wall_ns,thread_cpu_ns");
    }
    for (case, text) in cases {
        let query = SessionQuery {
            text,
            ..Default::default()
        };
        assert!(SessionSearchIndex::query_error(text).is_none());
        let reference = index.query(&query);
        if verify {
            println!("{case} {reference:?}");
            continue;
        }
        for sample in 0..10 {
            let start = Instant::now();
            let cpu = cpu_ns();
            let rows = black_box(index.query(black_box(&query)));
            let elapsed_cpu = cpu_ns() - cpu;
            let elapsed = start.elapsed().as_nanos();
            assert_eq!(rows, reference);
            println!("{case},{sample},{},{elapsed},{elapsed_cpu}", rows.len());
        }
    }
}
