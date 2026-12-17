//! \`CurlFetcher\` against a local server, and \`createrepomddeps\` filling its cache from it.
use gbs_rs::depanneur::repomd::{createrepomddeps, md5_hex, CurlFetcher, Fetcher};
use std::path::Path;
use std::process::{Child, Command, Stdio};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve(root: &Path, port: u16) -> Server {
    let child = Command::new("python3")
        .args([
            "-m",
            "http.server",
            &port.to_string(),
            "--bind",
            "127.0.0.1",
        ])
        .current_dir(root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("python3");
    for _ in 0..50 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Server(child)
}

const PRIMARY: &str = r#"<?xml version="1.0"?><metadata xmlns:rpm="r" packages="1"><package type="rpm"><name>foo</name><arch>x86_64</arch><version epoch="0" ver="1.0" rel="2"/><time file="11" build="22"/><location href="x86_64/foo-1.0-2.x86_64.rpm"/><format><rpm:provides><rpm:entry name="foo" flags="EQ" ver="1.0" rel="2"/></rpm:provides><rpm:requires><rpm:entry name="bar" flags="GE" epoch="1" ver="2"/><rpm:entry name="rpmlib(X)"/></rpm:requires></format></package></metadata>"#;

#[test]
fn downloads_metadata_into_the_url_cache() {
    let root = tempfile::tempdir().expect("tmp");
    let repo = root.path().join("repo/repodata");
    std::fs::create_dir_all(&repo).expect("mkdir");
    std::fs::write(repo.join("primary.xml"), PRIMARY).expect("primary");
    std::fs::write(
        repo.join("repomd.xml"),
        format!(r#"<repomd><data type="primary"><location href="repodata/primary.xml"/><size>{}</size></data></repomd>"#, PRIMARY.len()),
    )
    .expect("repomd");
    let port = 20000 + (std::process::id() % 20000) as u16;
    let _srv = serve(root.path(), port);
    let url = format!("http://127.0.0.1:{port}/repo");
    let cache = tempfile::tempdir().expect("cache");
    let out = createrepomddeps(&url, cache.path(), &CurlFetcher).expect("fetch and parse");
    assert_eq!(
        out,
        format!(
            "F:foo.x86_64-22/11/0: {url}/x86_64/foo-1.0-2.x86_64.rpm\nP:foo.x86_64-22/11/0: foo = 1.0-2\nR:foo.x86_64-22/11/0: bar >= 1:2\nI:foo.x86_64-22/11/0: foo-1.0-2 22-x86_64\n"
        )
    );
    assert!(cache
        .path()
        .join(md5_hex(&url))
        .join("repodata/primary.xml")
        .exists());
}

#[test]
fn missing_file_reports_failure_and_leaves_no_partial_file() {
    let root = tempfile::tempdir().expect("tmp");
    let port = 20000 + ((std::process::id() + 7) % 20000) as u16;
    let _srv = serve(root.path(), port);
    let dir = tempfile::tempdir().expect("dir");
    let err = CurlFetcher.download(dir.path(), &format!("http://127.0.0.1:{port}/nope.xml"));
    assert!(err.is_err());
    assert_eq!(std::fs::read_dir(dir.path()).expect("ls").count(), 0);
}
