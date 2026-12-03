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

/// The five scripts rm_recover.exe embeds (rust-embed table 0x140621740), by the names its steps
/// use. These are rmclient's own (src/recover/uuu, NOTICE), written to issue the same uuu
/// commands with the same positional arguments as reMarkable's; tests/uuu_scripts.rs checks
/// that against rm_recover.exe when it is extracted.
pub const SCRIPTS: [(&str, &str); 5] = [
    ("flash-all-sdps.uuu", include_str!("uuu/flash-all-sdps.uuu")),
    ("flash-all.uuu", include_str!("uuu/flash-all.uuu")),
    ("flash-imxbootx-fb.uuu", include_str!("uuu/flash-imxbootx-fb.uuu")),
    ("flash-rm2.uuu", include_str!("uuu/flash-rm2.uuu")),
    ("flash-rootfs.uuu", include_str!("uuu/flash-rootfs.uuu")),
];

/// FUN_1402f7190: each script into `<artifacts>/uuu-scripts`, skipped when already there
/// (download.rs:164, 170, 172). The logged hash is the SHA-256 of our script, where the exe logs
/// its own.
pub fn install_scripts(tracer: &Tracer, dir: &Path) -> Result<PathBuf> {
    let target = dir.join("uuu-scripts");
    std::fs::create_dir_all(&target)?;
    for (name, text) in SCRIPTS {
        let sum = hex::encode(Sha256::digest(text.as_bytes()));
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
        std::fs::write(&t, text)?;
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
