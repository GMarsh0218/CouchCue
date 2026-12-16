use std::{
    env,
    fmt::Write,
    fs, io,
    path::{Path, PathBuf},
};

fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, PathBuf)>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .unwrap()
            .to_str()
            .expect("UTF-8 asset name")
            .replace('\\', "/");
        println!("cargo:rerun-if-changed=../../dist/{rel}");
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect(root, &path, files)?;
        } else if kind.is_file() {
            files.push((rel, path.canonicalize()?));
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=../../dist");
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../dist");
    let mut files = Vec::new();
    if root.try_exists()? {
        collect(&root, &root, &mut files)?;
    }
    files.sort_unstable();
    let mut code = String::from("pub const EMBEDDED_DIST: &[(&str, &[u8])] = &[\n");
    for (rel, path) in files {
        let path = path.to_str().expect("UTF-8 asset path");
        writeln!(code, "    ({rel:?}, include_bytes!({path:?})),").unwrap();
    }
    code.push_str("];\n");
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("embedded_dist.rs"),
        code,
    )
}
