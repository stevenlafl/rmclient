//! import <library dir> <file> [parent]: runs the library's import job (edit::import_files)
//! on one file, as the Import button does, and prints the new id. Used by
//! scripts/document-shot.sh imported.
fn main() -> anyhow::Result<()> {
    env_logger::init();
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() >= 3, "usage: import <library dir> <file> [parent]");
    let parent = a.get(3).cloned().unwrap_or_default();
    for r in rmclient::library::edit::import_files(std::path::Path::new(&a[1]), &[a[2].clone().into()], &parent) {
        println!("{}", r?);
    }
    Ok(())
}
