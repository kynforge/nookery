//! `fetch` against a test HTTP server on 127.0.0.1, which only this test talks to. Plain http
//! is allowed for loopback under the development rules only; no test reaches a real host
//! (the redirect test's `example.invalid` is refused before anything connects).

use nookery_win::fetch::{self, Error, Rules};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const DEV: Rules = Rules {
    loopback_http: true,
};
const RELEASE: Rules = Rules {
    loopback_http: false,
};
const WAIT: Duration = Duration::from_secs(10);

/// The test server: answers by path, and counts the requests it got.
struct Server {
    port: u16,
    requests: Arc<AtomicUsize>,
    agent: Arc<std::sync::Mutex<Vec<String>>>,
}

fn body() -> Vec<u8> {
    (0..100_000u32).map(|i| (i % 251) as u8).collect()
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    fetch::sha256(bytes)
}

impl Server {
    fn start() -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(AtomicUsize::new(0));
        let agent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (count, seen) = (requests.clone(), agent.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                let seen = seen.clone();
                std::thread::spawn(move || serve(stream, port, &seen));
            }
        });
        Server {
            port,
            requests,
            agent,
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }
}

fn serve(stream: TcpStream, port: u16, seen: &std::sync::Mutex<Vec<String>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut first = String::new();
    if reader.read_line(&mut first).is_err() {
        return;
    }
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        headers.push(line.trim_end().to_owned());
    }
    seen.lock().unwrap().extend(headers);
    let path = first.split(' ').nth(1).unwrap_or("/").to_owned();
    let mut out = stream;
    let send = |out: &mut TcpStream, status: &str, extra: &str, body: &[u8]| {
        let _ = write!(
            out,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
            body.len()
        );
        let _ = out.write_all(body);
    };
    match path.as_str() {
        "/good" => send(&mut out, "200 OK", "", &body()),
        "/missing" => send(&mut out, "404 Not Found", "", b"no"),
        "/to-http" => send(
            &mut out,
            "302 Found",
            "Location: http://example.invalid/good\r\n",
            b"",
        ),
        "/to-good" => send(
            &mut out,
            "302 Found",
            &format!("Location: http://127.0.0.1:{port}/good\r\n"),
            b"",
        ),
        // GitHub's shape: /latest/download/<file> to the tagged release by a relative link,
        // then to the asset host by a long signed one.
        "/releases/latest/download/nookery-feed.json" => send(
            &mut out,
            "302 Found",
            "Location: /releases/download/v9.9.9/nookery-feed.json\r\n",
            b"",
        ),
        "/releases/download/v9.9.9/nookery-feed.json" => send(
            &mut out,
            "302 Found",
            &format!(
                "Location: http://127.0.0.1:{port}/asset?sig={}\r\n",
                "x".repeat(3000)
            ),
            b"",
        ),
        p if p.starts_with("/asset?sig=") && p.len() > 3000 => {
            send(&mut out, "200 OK", "", &body())
        }
        "/slow" => {
            std::thread::sleep(Duration::from_secs(20));
            send(&mut out, "200 OK", "", b"late");
        }
        // No Content-Length: the size is only found by reading.
        "/endless" => {
            let _ = write!(out, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            let chunk = [7u8; 8192];
            for _ in 0..1000 {
                if out.write_all(&chunk).is_err() {
                    return;
                }
            }
        }
        _ => send(&mut out, "404 Not Found", "", b""),
    }
}

fn part(dir: &Path) -> std::path::PathBuf {
    dir.join("Nookery-Setup-9.9.9.exe.part")
}

#[test]
fn a_good_file_with_its_hash_is_written_whole() {
    let server = Server::start();
    let dir = tempfile::tempdir().unwrap();
    let want = body();
    fetch::download(
        &server.url("/good"),
        DEV,
        want.len() as u64,
        &sha(&want),
        WAIT,
        &part(dir.path()),
    )
    .unwrap();
    assert_eq!(std::fs::read(part(dir.path())).unwrap(), want);
    // Only the User-Agent says who asks: no cookies, no ids.
    let headers = server.agent.lock().unwrap().join("\n").to_lowercase();
    assert!(
        headers.contains(&format!(
            "user-agent: nookery/{}",
            env!("CARGO_PKG_VERSION")
        )),
        "{headers}"
    );
    assert!(!headers.contains("cookie"), "{headers}");
}

#[test]
fn a_wrong_hash_leaves_no_file() {
    let server = Server::start();
    let dir = tempfile::tempdir().unwrap();
    let want = body();
    let got = fetch::download(
        &server.url("/good"),
        DEV,
        want.len() as u64,
        &[0u8; 32],
        WAIT,
        &part(dir.path()),
    );
    assert_eq!(got, Err(Error::WrongHash));
    assert!(!part(dir.path()).exists());
}

#[test]
fn a_wrong_size_leaves_no_file() {
    let server = Server::start();
    let dir = tempfile::tempdir().unwrap();
    let want = body();
    let got = fetch::download(
        &server.url("/good"),
        DEV,
        want.len() as u64 + 1,
        &sha(&want),
        WAIT,
        &part(dir.path()),
    );
    assert_eq!(got, Err(Error::WrongSize));
    assert!(!part(dir.path()).exists());
}

#[test]
fn over_size_stops_and_leaves_no_file() {
    let server = Server::start();
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let got = fetch::download(
        &server.url("/endless"),
        DEV,
        50_000,
        &[0u8; 32],
        WAIT,
        &part(dir.path()),
    );
    assert_eq!(got, Err(Error::TooBig));
    assert!(!part(dir.path()).exists());
    assert!(started.elapsed() < WAIT);
    // `get` stops at its cap too.
    assert_eq!(
        fetch::get(&server.url("/endless"), DEV, 64 * 1024, WAIT),
        Err(Error::TooBig)
    );
}

#[test]
fn a_redirect_to_another_hosts_http_is_refused() {
    let server = Server::start();
    assert_eq!(
        fetch::get(&server.url("/to-http"), DEV, 1 << 20, WAIT),
        Err(Error::NotHttps)
    );
    // One on the same loopback server is followed.
    assert_eq!(
        fetch::get(&server.url("/to-good"), DEV, 1 << 20, WAIT).unwrap(),
        body()
    );
}

#[test]
fn a_github_style_chain_with_a_long_signed_link_is_followed() {
    let server = Server::start();
    assert_eq!(
        fetch::get(
            &server.url("/releases/latest/download/nookery-feed.json"),
            DEV,
            1 << 20,
            WAIT
        )
        .unwrap(),
        body()
    );
    assert_eq!(server.requests.load(Ordering::SeqCst), 3);
}

#[test]
fn release_rules_refuse_http_without_connecting() {
    let server = Server::start();
    assert_eq!(
        fetch::get(&server.url("/good"), RELEASE, 1 << 20, WAIT),
        Err(Error::NotHttps)
    );
    assert_eq!(
        fetch::get("ftp://127.0.0.1/x", DEV, 1 << 20, WAIT),
        Err(Error::NotHttps)
    );
    assert_eq!(fetch::get("", DEV, 1 << 20, WAIT), Err(Error::NotHttps));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(server.requests.load(Ordering::SeqCst), 0);
}

#[test]
fn a_404_is_an_error_with_its_status() {
    let server = Server::start();
    let got = fetch::get(&server.url("/missing"), DEV, 1 << 20, WAIT);
    assert_eq!(got, Err(Error::Status(404)));
    assert_eq!(Error::Status(404).code(), 404);
}

#[test]
fn a_slow_server_times_out() {
    let server = Server::start();
    let started = Instant::now();
    let got = fetch::get(&server.url("/slow"), DEV, 1 << 20, Duration::from_secs(1));
    assert_eq!(got, Err(Error::Win32(12002)), "ERROR_WINHTTP_TIMEOUT");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[test]
fn the_sha256_of_nothing_is_the_known_one() {
    let h = fetch::sha256(b"");
    assert_eq!(
        h[..4],
        [0xe3, 0xb0, 0xc4, 0x42],
        "e3b0c442… is SHA-256 of empty input"
    );
}

#[test]
fn an_unsigned_file_has_no_signer_and_fails_closed_once_a_signer_is_pinned() {
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("plain.exe");
    std::fs::write(&f, b"MZ not really").unwrap();
    assert_eq!(fetch::signer_with(&f, OFFLINE), Ok(None));
    assert_eq!(
        fetch::verify_signature_with(&f, Some(&[7; 32]), OFFLINE),
        Err(Error::WrongSigner)
    );
}

#[test]
fn with_no_signer_pinned_the_signature_is_not_checked() {
    // Today's releases are unsigned: nothing is pinned.
    assert_eq!(fetch::SIGNER_SHA256, None);
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("plain.exe");
    std::fs::write(&f, b"MZ not really").unwrap();
    assert_eq!(fetch::verify_signature(&f, None), Ok(()));
    // Even a file whose signature is broken: the feed's size and SHA-256 are what count then.
    if let Some(signed) = signed_file() {
        let copy = dir.path().join("changed.exe");
        std::fs::write(&copy, broken(signed)).unwrap();
        assert_eq!(fetch::verify_signature(&copy, None), Ok(()));
    }
}

/// Revocation isn't checked online here: these tests make no network call.
const OFFLINE: fetch::Revocation = fetch::Revocation::Offline;

/// A file with an embedded signature: Git for Windows' `git-bash.exe` if it's here.
fn signed_file() -> Option<&'static Path> {
    [r"C:\Program Files\Git\git-bash.exe"]
        .into_iter()
        .map(Path::new)
        .find(|p| p.is_file())
}

/// `signed`'s bytes with one changed, so its signature no longer verifies.
fn broken(signed: &Path) -> Vec<u8> {
    let mut bytes = std::fs::read(signed).unwrap();
    let mid = bytes.len() / 3;
    bytes[mid] ^= 0xFF;
    bytes
}

/// Needs a file with an embedded signature (see `signed_file`).
#[test]
fn a_signed_file_passes_only_against_its_own_certificate_and_a_changed_copy_fails() {
    let Some(signed) = signed_file() else {
        eprintln!("no embedded-signed file to try: skipped");
        return;
    };
    let thumbprint = fetch::signer_with(signed, OFFLINE)
        .unwrap()
        .expect("signed");
    assert_ne!(thumbprint, [0; 32]);
    assert_eq!(
        fetch::verify_signature_with(signed, Some(&thumbprint), OFFLINE),
        Ok(())
    );
    // Another certificate's thumbprint: a mismatch fails closed.
    let mut other = thumbprint;
    other[0] ^= 1;
    assert_eq!(
        fetch::verify_signature_with(signed, Some(&other), OFFLINE),
        Err(Error::WrongSigner)
    );

    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("changed.exe");
    std::fs::write(&copy, broken(signed)).unwrap();
    assert!(
        fetch::signer_with(&copy, OFFLINE).is_err(),
        "a broken signature is an error"
    );
    assert!(fetch::verify_signature_with(&copy, Some(&thumbprint), OFFLINE).is_err());
}
