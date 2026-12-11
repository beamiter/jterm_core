fn main() {
    println!("parser {} terminal {}", std::mem::size_of::<jterm_engine::parser::Parser>(), std::mem::size_of::<jterm_engine::terminal::Terminal>());
}
