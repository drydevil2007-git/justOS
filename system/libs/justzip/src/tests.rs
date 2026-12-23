use crate::*;

static TEXT: &[u8] = include_bytes!("../tests/data/text.bin");

#[test]
fn gzip_and_zlib() {
    assert_eq!(gunzip(include_bytes!("../tests/data/text.gz")).unwrap(), TEXT);
    assert_eq!(gunzip(include_bytes!("../tests/data/stored.gz")).unwrap(), TEXT);
    assert_eq!(gunzip(include_bytes!("../tests/data/rnd.gz")).unwrap().len(), 70000);
    assert_eq!(zlib(include_bytes!("../tests/data/text.zlib")).unwrap(), TEXT);
    let mut bad = include_bytes!("../tests/data/text.gz").to_vec();
    let n = bad.len();
    bad[n - 9] ^= 0x55;
    assert!(gunzip(&bad).is_none());
}

#[test]
fn tar_gz() {
    let t = untar(&gunzip(include_bytes!("../tests/data/app.tar.gz")).unwrap()).unwrap();
    let names: alloc::vec::Vec<&str> = t.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"app/bin/tool"));
    assert!(names.iter().any(|n| n.ends_with("/long.txt") && n.len() > 120));
    let tool = t.iter().find(|e| e.name == "app/bin/tool").unwrap();
    assert_eq!(tool.data.len(), 5000);
    assert_eq!(tool.mode, 0o755);
    let link = t.iter().find(|e| e.name == "app/bin/link").unwrap();
    assert_eq!(link.link.as_deref(), Some("tool"));
}

#[test]
fn zip() {
    let z = unzip(include_bytes!("../tests/data/app.zip")).unwrap();
    assert_eq!(z.len(), 3);
    assert_eq!(z[0].name, "pkg/tool.exe");
    assert_eq!(z[0].data.len(), 9000);
    assert_eq!(&z[1].data[..], &TEXT[..5000]);
    assert!(z[2].dir);
}

#[test]
fn ar() {
    let a = unar(include_bytes!("../tests/data/pkg.deb")).unwrap();
    let names: alloc::vec::Vec<&str> = a.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["debian-binary", "control.tar.gz", "data.tar.gz"]);
    assert_eq!(&a[2].data[..], &TEXT[..1001]);
    assert!(unar(b"not an archive").is_none());
}

#[test]
fn xz_streams() {
    assert_eq!(unxz(include_bytes!("../tests/data/text.xz")).unwrap(), TEXT);
    // Several LZMA2 chunks (and stored ones, for the random part) with
    // lc=1 lp=2 pb=0 and CRC32, padding, then a second stream without check.
    let big = unxz(include_bytes!("../tests/data/big.xz")).unwrap();
    let n = TEXT.len();
    assert_eq!(big.len(), n * 46 + 70000);
    for i in 0..40 {
        assert_eq!(&big[i * n..(i + 1) * n], TEXT);
    }
    assert_eq!(&big[big.len() - 6 * n..], &TEXT.repeat(6)[..]);
    let mut bad = include_bytes!("../tests/data/text.xz").to_vec();
    bad[200] ^= 0x10;
    assert!(unxz(&bad).is_none());
    assert!(unxz(TEXT).is_none());
}
