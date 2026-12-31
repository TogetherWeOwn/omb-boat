fn main() {
    println!("cargo:rustc-link-lib=sqlite3");
    // The process tests open SQLite directly without linking the replay library.
    println!("cargo:rustc-link-arg-tests=-lsqlite3");
}
