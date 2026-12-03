//! rm_recover's artifacts folder, bucket downloads and uuu scripts (docs/app/recovery-flash.md
//! section 7, docs/app/recovery.md, Downloads).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

use super::trace::{self, DOWNLOAD, Level, PUBLIC_ACCESS, Tracer};

/// The public bucket. RM_RECOVER_BUCKET replaces it, for tests against a local server.
pub fn bucket() -> String {
    std::env::var("RM_RECOVER_BUCKET").unwrap_or_else(|_| "https://device-recovery.cloud.remarkable.com".into())
}

/// The release of rm_recover.exe whose behaviour this copies, with a prerelease tag naming
/// rmclient, as reMarkable's own builds carry one (`1.14.1-runneradmin`).
pub const VERSION: &str = "1.14.1-rmclient";

/// FUN_14015e110: `<temp dir>/reMarkable/data`, else `<current dir>/data`, whichever can be
/// created first. std::env::temp_dir is $TMPDIR, else /tmp.
pub fn artifacts_dir() -> Result<PathBuf> {
    let mut c = vec![std::env::temp_dir().join("reMarkable").join("data")];
    if let Ok(d) = std::env::current_dir() {
        c.push(d.join("data"));
    }
    c.into_iter().find(|p| std::fs::create_dir_all(p).is_ok()).context("No writable paths to store artifacts in")
}

/// The `Artifacts dir:` listing (FUN_14015e900): one line per entry, then `SUM:` of the sizes.
/// The entry line's three fields are name, size and kind here; the app's first and third
/// fields were not traced.
pub fn listing(dir: &Path) -> String {
    let mut s = format!("Artifacts dir: {}\n", dir.display());
    let mut total = 0u64;
    let mut entries: Vec<_> = std::fs::read_dir(dir).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(m) = e.metadata() else { continue };
        total += m.len();
        let kind = if m.is_dir() { "dir" } else { "file" };
        s.push_str(&format!("{} {} {kind}\n", e.file_name().to_string_lossy(), m.len()));
    }
    s.push_str(&format!("SUM: {total}\n"));
    s
}

/// `artifacts --clear`: delete everything in the artifacts folder, keeping the folder.
pub fn clear(dir: &Path) -> Result<()> {
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        if p.is_dir() { std::fs::remove_dir_all(&p)? } else { std::fs::remove_file(&p)? }
    }
    Ok(())
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().user_agent(format!("rm_recover/{VERSION}")).build()?)
}

/// GET of a small text object, trimmed (`host/release-latest`, `device/release-latest`).
pub async fn text(path: &str) -> Result<String> {
    let r = client()?.get(format!("{}/{path}", bucket())).send().await?.error_for_status()?;
    Ok(r.text().await?.trim().to_string())
}

/// FUN_1402f8f50: GET an object into `dir`, named as the object.
pub async fn download(tracer: &Tracer, path: &str, dir: &Path) -> Result<PathBuf> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut r = client()?.get(format!("{}/{path}", bucket())).send().await?.error_for_status()?;
    let len = r.content_length();
    tracer.event(Level::Debug, PUBLIC_ACCESS, &format!("Need to download {name}: {len:?}"), &[]);
    let target = dir.join(name);
    // Written beside and renamed, so a cut download never looks complete (rmclient's choice).
    let part = dir.join(format!(".{name}.part"));
    let mut f = tokio::fs::File::create(&part).await?;
    let mut got = 0u64;
    while let Some(chunk) = r.chunk().await? {
        got += chunk.len() as u64;
        f.write_all(&chunk).await?;
    }
    f.flush().await?;
    drop(f);
    if let Some(len) = len
        && got != len
    {
        bail!("{name}: got {got} of {len} bytes");
    }
    tokio::fs::rename(&part, &target).await?;
    Ok(target)
}

/// The host triple in the uuu object path.
pub fn host_triple() -> String {
    format!("{}-unknown-linux-gnu", std::env::consts::ARCH)
}

/// uuu: `--uuu` as given, else `host/<version>/<triple>-public/bin/uuu` into the artifacts
/// folder. Which version the app puts in the path was not traced; rmclient uses
/// `host/release-latest`, for which a Linux uuu is published (1.14.2, x86_64).
pub async fn uuu(tracer: &Tracer, over: Option<&str>, dir: &Path) -> Result<PathBuf> {
    if let Some(p) = over {
        tracer.event(Level::Debug, trace::RECOVERY, &format!("Will use uuu from override: {p}"), &[]);
        return Ok(PathBuf::from(p));
    }
    let v = text("host/release-latest").await?;
    let path = format!("host/{v}/{}-public/bin/uuu", host_triple());
    tracer.event(
        Level::Debug,
        PUBLIC_ACCESS,
        &format!("uuu to be downloaded from site: {} path: {path}", bucket()),
        &[],
    );
    let p = download(tracer, &path, dir).await?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755))?;
    Ok(p)
}

/// The five scripts rm_recover.exe embeds (rust-embed table 0x140621740), by name and SHA-256.
/// They are reMarkable's, so they are not in this repo: client/scripts/extract-uuu-scripts.py
/// copies them out of rm_recover.exe into the folder this reads (RM_RECOVER_SCRIPTS, else
/// `uuu-scripts` beside the binary).
pub const SCRIPTS: [(&str, &str); 5] = [
    ("flash-all-sdps.uuu", "70745c2283f72bad54e748f6eff7310ce887f866d447c1ebe629a4e9a2ba62d5"),
    ("flash-all.uuu", "191ae51d2cac2e0cb356da7f2bbf18664809bece7f80779210e6e073036f3afd"),
    ("flash-imxbootx-fb.uuu", "3e48dba5dcebe4a666f11843f0a1d0b46a8007b931e95a552819683fc899b9e6"),
    ("flash-rm2.uuu", "91b2d6770c11bcd8123ec29c5eea87e17c9a767c3ae1f567e4f212de2e3b9d3f"),
    ("flash-rootfs.uuu", "564cce0135149956544377bfe8ab2933f6adce3104e7d6aede6d23df242fe4ba"),
];

pub fn scripts_source() -> PathBuf {
    std::env::var_os("RM_RECOVER_SCRIPTS").map(PathBuf::from).unwrap_or_else(|| {
        let exe = std::env::current_exe().unwrap_or_default();
        exe.parent().unwrap_or(Path::new(".")).join("uuu-scripts")
    })
}

/// FUN_1402f7190: each script into `<artifacts>/uuu-scripts`, skipped when already there
/// (download.rs:164, 170, 172). The source copy must match its SHA-256.
pub fn install_scripts(tracer: &Tracer, dir: &Path) -> Result<PathBuf> {
    let target = dir.join("uuu-scripts");
    std::fs::create_dir_all(&target)?;
    let src = scripts_source();
    for (name, sum) in SCRIPTS {
        tracer.event(
            Level::Debug,
            DOWNLOAD,
            &format!("Filename: {name} hash: {sum} target folder: {}", target.display()),
            &[],
        );
        let t = target.join(name);
        if t.exists() {
            tracer.event(Level::Debug, DOWNLOAD, &format!("target {} exist, skipping extraction", t.display()), &[]);
            continue;
        }
        tracer.event(
            Level::Debug,
            DOWNLOAD,
            &format!("target {} missing - here should we extract the uuu script file <>...", t.display()),
            &[],
        );
        let b = std::fs::read(src.join(name))
            .with_context(|| format!("{name} not in {} (client/scripts/extract-uuu-scripts.py)", src.display()))?;
        let got = hex::encode(Sha256::digest(&b));
        if got != sum {
            bail!("{name}: SHA-256 {got}, expected {sum}");
        }
        std::fs::write(&t, b)?;
    }
    Ok(target)
}

/// The image kind's files (FUN_1402f54f0): restore takes the root filesystem image, reset the
/// whole-disk image and its block map; both the -imx-boot bootloader.
pub fn image_files(reset: bool) -> &'static [&'static str] {
    if reset { &[".wic.zst", ".wic.bmap", "-imx-boot"] } else { &[".ext4.verity.gz", "-imx-boot"] }
}

pub fn image_path(version: &str, product: &str, suffix: &str) -> String {
    let n = format!("remarkable-production-image-{version}-{product}-public");
    format!("device/{version}/public/{product}/{n}/{n}{suffix}")
}

/// Downloads the files for `product`, returning (image, imx-boot).
pub async fn images(tracer: &Tracer, reset: bool, product: &str, dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let version = text("device/release-latest").await?;
    let mut got = Vec::new();
    for suffix in image_files(reset) {
        let p = download(tracer, &image_path(&version, product, suffix), dir).await;
        if *suffix == ".wic.bmap" {
            trace::print(&format!("bmap-download, {:?}\n", p.as_ref().map(|_| ()).map_err(|e| e.to_string())));
        }
        got.push(p?);
    }
    let imx = got.pop().expect("-imx-boot is last");
    Ok((got.swap_remove(0), imx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_paths_match_the_bucket() {
        assert_eq!(
            image_path("3.28.0.172", "chiappa", "-imx-boot"),
            "device/3.28.0.172/public/chiappa/remarkable-production-image-3.28.0.172-chiappa-public/remarkable-production-image-3.28.0.172-chiappa-public-imx-boot"
        );
        assert_eq!(image_files(true), [".wic.zst", ".wic.bmap", "-imx-boot"]);
    }
}
