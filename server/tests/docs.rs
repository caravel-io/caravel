//! The reference of the server is complete and current.

use std::fs;
use std::path::Path;

use caravel_server::docs;

#[test]
fn everything_public_is_documented() {
    assert_eq!(docs::undocumented(), Vec::<String>::new());
}

#[test]
fn generated_files_are_current() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for (path, contents) in docs::generated() {
        assert!(
            fs::read_to_string(root.join(path)).is_ok_and(|c| c == contents),
            "{path} is out of date: run `cargo run --example gendocs_server`"
        );
    }
}
