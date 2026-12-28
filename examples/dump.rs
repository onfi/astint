//! Prints the syntax tree. cargo run --example dump <file>
fn main() {
    let f = std::env::args().nth(1).expect("pass a file");
    let src = std::fs::read(&f).unwrap();
    let ty = astint::FileType::from_path(f.as_ref()).expect("unsupported extension");
    match astint::parse(&src, ty) {
        Ok(t) => print!("{}", t.dump()),
        Err(e) => eprintln!("{}: {}", e.offset, e.message),
    }
}
