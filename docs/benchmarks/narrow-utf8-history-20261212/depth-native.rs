use jterm_engine::terminal::Terminal;
fn main()->Result<(),Box<dyn std::error::Error>> {
 let a:Vec<String>=std::env::args().collect();let p=std::fs::read(&a[1])?;
 let repeats:usize=a[2].parse()?;let limit:usize=a[3].parse()?;
 let mut t=Terminal::new(40,120)?;t.enable_grapheme_clusters();t.set_history_row_limit(limit);
 let mut total=0;for _ in 0..repeats {for part in p.chunks(4096){t.feed(part)?;total+=part.len();println!("{},{}",total,t.history_rows());}}
 assert_eq!(t.unsupported_count(),0);Ok(())
}
