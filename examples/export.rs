//! export <library dir> <id> pdf|png|svg <folder> [page...]: runs the document export
//! (rmclient::export::export_pages) as the Export dialog does, and prints the files written.
fn main() -> anyhow::Result<()> {
    env_logger::init();
    let a: Vec<String> = std::env::args().collect();
    anyhow::ensure!(a.len() >= 5, "usage: export <library dir> <id> pdf|png|svg <folder> [page...]");
    let dir = std::path::Path::new(&a[1]);
    let format = match a[3].as_str() {
        "png" => rmclient::export::Format::Png,
        "svg" => rmclient::export::Format::Svg,
        "pdf" => rmclient::export::Format::Pdf,
        f => anyhow::bail!("unknown format {f}"),
    };
    let pages: Vec<usize> = a[5..].iter().map(|p| p.parse()).collect::<Result<_, _>>()?;
    let e = rmclient::library::load(dir).into_iter().find(|e| e.id == a[2]).ok_or_else(|| anyhow::anyhow!("no entry {}", a[2]))?;
    let doc = rmclient::scene::Doc::open(dir, &a[2]);
    let landscape = rmclient::export::is_landscape(dir, &a[2]);
    if format == rmclient::export::Format::Pdf {
        let out = std::path::Path::new(&a[4]).join(format!("{}.pdf", e.name));
        std::fs::write(&out, rmclient::export::pdf_document(&doc, landscape, (!pages.is_empty()).then_some(&pages[..]), false, &mut |_| true)?)?;
        println!("{}", out.display());
        return Ok(());
    }
    let out = rmclient::export::export_pages(&doc, &e.name, landscape, format, (!pages.is_empty()).then_some(&pages[..]), std::path::Path::new(&a[4]), &mut |_| true)?;
    for p in out {
        println!("{}", p.display());
    }
    Ok(())
}
