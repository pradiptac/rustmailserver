//! The migrations are compiled in. Without this, Cargo would not notice a new
//! file and the program would silently leave out the migration.

fn main() {
    println!("cargo:rerun-if-changed=../../migrations");
}
