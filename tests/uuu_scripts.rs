//! rm_recover's uuu scripts (src/recover/uuu) against the ones rm_recover.exe embeds: the same
//! uuu_version, the same positional arguments in the same order, and the same commands. That
//! is everything uuu reads from a script (mfgtools libuuu/cmd.cpp parser_cmd_list_file, and
//! uuu/buildincmd.cpp for the arguments), so the two flash a tablet the same way.
//!
//! The exe's scripts are read from ../extracted/<version>/app/rm_recover.exe
//! (../scripts/extract.sh) by the addresses in docs/app/recovery-flash.md section 7; without it
//! only our own scripts' arguments are checked.
use rmclient::recover::store::SCRIPTS;

/// name, content VA, size (rm_recover 1.14.1, rust-embed table 0x140621740)
const EXE: [(&str, u64, usize); 5] = [
    ("flash-all-sdps.uuu", 0x140620fa2, 608),
    ("flash-all.uuu", 0x14062120f, 522),
    ("flash-imxbootx-fb.uuu", 0x14062142e, 232),
    ("flash-rm2.uuu", 0x140621523, 248),
    ("flash-rootfs.uuu", 0x14062162b, 262),
];

/// What uuu takes from a script: the uuu_version line, the arguments in the order their names
/// first appear after `@` or a space (buildincmd.cpp's regex `(@| )(_\S+)`, comments included),
/// and every other line longer than one character that does not start with `#`. Command words
/// are upper-cased as uuu does (cmd.cpp), and runs of spaces collapsed.
fn parsed(text: &str) -> (Option<String>, Vec<String>, Vec<String>) {
    // The regex, scanned left to right without overlaps as std::sregex_iterator does.
    let t = text.as_bytes();
    let mut args: Vec<String> = Vec::new();
    let mut i = 0;
    while i + 1 < t.len() {
        if (t[i] == b'@' || t[i] == b' ') && t[i + 1] == b'_' {
            let end = (i + 1..t.len()).find(|&j| t[j].is_ascii_whitespace()).unwrap_or(t.len());
            let a = text[i + 1..end].to_string();
            if !args.contains(&a) {
                args.push(a);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    let mut version = None;
    let mut cmds = Vec::new();
    for line in text.split('\n').map(|l| l.trim_end_matches('\r')) {
        if let Some(v) = line.strip_prefix("uuu_version") {
            version = Some(v.trim().to_string());
        } else if line.len() > 1 && !line.starts_with('#') {
            let words: Vec<&str> = line.split_whitespace().collect();
            let mut out = words.join(" ");
            if let Some(i) = out.find(": ") {
                let (head, rest) = out.split_at(i + 2);
                let (word, tail) = rest.split_once(' ').unwrap_or((rest, ""));
                out = format!("{head}{} {tail}", word.to_uppercase()).trim_end().to_string();
            }
            cmds.push(out);
        }
    }
    (version, args, cmds)
}

fn exe_scripts() -> Option<Vec<(String, String)>> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../extracted");
    let mut exes: Vec<_> = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path().join("app/rm_recover.exe")).filter(|p| p.exists()).collect();
    exes.sort();
    let b = std::fs::read(exes.last()?).ok()?;
    let u16_at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as u64;
    let pe = u32_at(0x3c) as usize;
    let base = u64::from_le_bytes(b[pe + 48..pe + 56].try_into().unwrap());
    let (n, opt) = (u16_at(pe + 6), u16_at(pe + 20));
    let read = |va: u64, len: usize| {
        (0..n).find_map(|i| {
            let s = pe + 24 + opt + 40 * i;
            let (sva, size, ptr) = (base + u32_at(s + 12), u32_at(s + 16), u32_at(s + 20) as usize);
            (sva <= va && va + len as u64 <= sva + size).then(|| b[ptr + (va - sva) as usize..][..len].to_vec())
        })
    };
    EXE.iter().map(|(name, va, len)| Some((name.to_string(), String::from_utf8(read(*va, *len)?).ok()?))).collect()
}

#[test]
fn our_scripts_take_the_arguments_rm_recover_passes() {
    let args = |name: &str| parsed(SCRIPTS.iter().find(|(n, _)| *n == name).unwrap().1).1;
    // docs/app/recovery-flash.md section 1: `-b <script> IMX IMG/* -raw2sparse`,
    // `root_a IMG/* -raw2sparse`, `IMX bootloader`.
    assert_eq!(args("flash-all-sdps.uuu"), ["_imxboot", "_wic", "_option"]);
    assert_eq!(args("flash-all.uuu"), ["_imxboot", "_wic", "_option"]);
    assert_eq!(args("flash-rootfs.uuu"), ["_part", "_img", "_option"]);
    assert_eq!(args("flash-imxbootx-fb.uuu"), ["_imxboot", "_partition"]);
    assert_eq!(args("flash-rm2.uuu"), ["_wic", "_option"]);
}

#[test]
fn our_scripts_do_what_rm_recover_exes_do() {
    let Some(theirs) = exe_scripts() else {
        eprintln!("skipped: no extracted rm_recover.exe (../scripts/extract.sh)");
        return;
    };
    for ((name, ours), (tname, text)) in SCRIPTS.iter().zip(&theirs) {
        assert_eq!(name, tname);
        assert_ne!(*ours, text.as_str(), "{name} is a copy of reMarkable's");
        assert_eq!(parsed(ours), parsed(text), "{name}");
    }
}
