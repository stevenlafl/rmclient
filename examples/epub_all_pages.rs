//! Imports each book into <out dir> and renders every page at thumbnail size, listing the
//! pages that fail by reason. Usage: epub_all_pages <out dir> <book.epub>...
//! RMCLIENT_CONFIG_HOME should point at a scratch config with the Windows fonts folder set.
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let dir = std::path::Path::new(&a[1]);
    for book in &a[2..] {
        let out = dir.join(std::path::Path::new(book).file_stem().unwrap());
        std::fs::create_dir_all(&out)?;
        let id = rmclient::library::edit::import_epub(&out, std::path::Path::new(book), "", "")?;
        let n = rmclient::scene::Doc::open(&out, &id).pages.len() as i32;
        let mut errs = std::collections::BTreeMap::<String, Vec<i32>>::new();
        for p in 0..n {
            if let Err(e) = rmclient::epub::pages::render(&out, &id, p, (384, 512)) {
                let k = format!("{e:#}");
                let k = k.split(": not drawn yet: ").last().unwrap_or(&k).to_string();
                errs.entry(k).or_default().push(p);
            }
        }
        println!("{}: {n} pages", out.display());
        for (k, v) in errs { println!("  {} pages: {k} (e.g. {:?})", v.len(), &v[..v.len().min(5)]); }
    }
    Ok(())
}
