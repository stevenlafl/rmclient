//! Every community page sample in tests/data/page-samples.tsv, fetched by
//! scripts/fetch-page-samples.sh. The manifest's last column says what reMarkable.exe does
//! with each file, from the traced rules (docs/app/lines-format.md): `reads` or `refuses`.
//! rmclient must do the same. A version 6 page it reads must also write back byte for byte.
//! Without the samples this test skips, unless RMCLIENT_REQUIRE_SAMPLES=1.
//!
//! Every `refuses` is a hand-made file (hafacc/rmapi's fuzz seeds and quirk pages,
//! sleepybishop/remarkable_fuse's empty pages): no header blocks, corrupt tails, an Array block
//! with minVersion 1, a zero-padded version. Every page from a tablet reads.

use std::path::PathBuf;

use rmclient::{lines, lines_legacy};

struct Sample {
    repo: String,
    path: String,
    file: PathBuf,
    header: String,
    app_reads: bool,
}

fn samples() -> Vec<Sample> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data");
    let tsv = std::fs::read_to_string(root.join("page-samples.tsv")).unwrap();
    tsv.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert!(matches!(f[5], "reads" | "refuses"), "{l}");
            Sample {
                repo: f[0].into(),
                path: f[2].into(),
                file: root.join("samples").join(f[3]),
                header: f[4].into(),
                app_reads: f[5] == "reads",
            }
        })
        .collect()
}

fn read(b: &[u8]) -> anyhow::Result<()> {
    if lines_legacy::legacy_version(b).is_some() {
        // The app reads no further than the last layer, so trailing bytes are not an error.
        lines_legacy::read(b).map(|_| ())
    } else if b.starts_with(lines_legacy::NOTEBOOK_V1) || b.starts_with(lines_legacy::NOTEBOOK_V2) {
        lines_legacy::read_notebook(b).map(|_| ())
    } else {
        let f = lines::File::read(b)?;
        anyhow::ensure!(f.write() == b, "write back differs");
        Ok(())
    }
}

#[test]
fn every_sample_reads_or_is_refused_as_the_app_does() {
    let all = samples();
    let present: Vec<&Sample> = all.iter().filter(|s| s.file.exists()).collect();
    if present.is_empty() {
        assert!(std::env::var_os("RMCLIENT_REQUIRE_SAMPLES").is_none(), "run scripts/fetch-page-samples.sh");
        eprintln!("skipping: no samples (scripts/fetch-page-samples.sh)");
        return;
    }
    let mut failures = Vec::new();
    let mut counts = std::collections::BTreeMap::<(String, bool), usize>::new();
    for s in &present {
        let r = read(&std::fs::read(&s.file).unwrap());
        match (&r, s.app_reads) {
            (Ok(()), true) | (Err(_), false) => *counts.entry((s.header.clone(), s.app_reads)).or_default() += 1,
            (Ok(()), false) => failures.push(format!("{} {}: read, but the app refuses it", s.repo, s.path)),
            (Err(e), true) => failures.push(format!("{} {}: {e:#}", s.repo, s.path)),
        }
    }
    eprintln!("matched the app, by (header, app reads): {counts:#?}");
    assert!(failures.is_empty(), "{} of {} differ:\n{}", failures.len(), present.len(), failures.join("\n"));
    if std::env::var_os("RMCLIENT_REQUIRE_SAMPLES").is_some() {
        assert_eq!(present.len(), all.len(), "some samples are missing");
    }
}
