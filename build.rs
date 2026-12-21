use std::path::Path;
use std::{env, fs};

fn main() {
    shipped("assets/kinds", "kinds.rs");
    shipped("assets/forms", "forms.rs");
}

fn shipped(folder: &str, out: &str) {
    println!("cargo:rerun-if-changed={folder}");
    let mut files: Vec<_> = fs::read_dir(folder)
        .expect(folder)
        .map(|e| e.expect(folder).path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    let mut list = String::from("&[\n");
    for path in files {
        let name = path.file_name().expect("file name").to_string_lossy().into_owned();
        let absolute = fs::canonicalize(&path).expect(folder);
        list.push_str(&format!("    ({name:?}, include_str!({:?})),\n", absolute.to_string_lossy()));
    }
    list.push_str("]\n");
    fs::write(Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join(out), list).expect(out);
}
